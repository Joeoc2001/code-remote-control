use std::collections::BTreeSet;

use crc_protocol::{ConfigFile, ResolvedEnvironmentConfig};
use serde_json::{Map, Value, json};

use super::antigravity::AuthMode;
use super::*;
use crate::testing::parity;

const CLAUDE_SETTINGS: &str = "root/.claude/settings.json";
const CLAUDE_CREDENTIALS: &str = "root/.claude/.credentials.json";
const ANTIGRAVITY_SETTINGS: &str = "root/.gemini/antigravity-cli/settings.json";
const ANTIGRAVITY_ONBOARDING: &str = "root/.gemini/antigravity-cli/cache/onboarding.json";
const ANTIGRAVITY_HOOKS: &str = "root/.gemini/config/hooks.json";
const ANTIGRAVITY_TOKEN: &str = "root/.gemini/antigravity-cli/antigravity-oauth-token";

fn resolved(configuration: Value) -> ResolvedEnvironmentConfig {
    let file = json!({ "git": { "email": "e", "username": "u" }, "configurations": [configuration] });
    ConfigFile::parse(file).unwrap().resolve().unwrap().configurations.remove(0)
}

fn claude_config() -> ResolvedEnvironmentConfig {
    resolved(json!({
        "name": "claude-default",
        "oauth": { "accessToken": "claude-token" },
        "claude": { "model": "opus", "permissions": { "allow": ["mcp__docs"], "deny": ["WebSearch"] } },
    }))
}

fn antigravity_config() -> ResolvedEnvironmentConfig {
    resolved(json!({
        "name": "gemini-default",
        "agent": "antigravity",
        "gemini": { "api_key": "gemini-key" },
        "antigravity": {
            "model": "gemini-3.1-pro",
            "permissions": { "allow": ["command(git *)"], "deny": ["command(rm -rf *)"] },
        },
    }))
}

fn gemini_oauth() -> Value {
    json!({
        "auth_method": "consumer",
        "user_tier": "g1-pro-tier",
        "token": {
            "access_token": "ya29.access",
            "refresh_token": "1//refresh",
            "token_type": "Bearer",
            "expiry": "2026-12-03T09:00:00Z",
        },
    })
}

fn subscription_config(oauth: Value) -> ResolvedEnvironmentConfig {
    resolved(json!({
        "name": "gemini-subscription",
        "agent": "antigravity",
        "gemini": { "oauth": oauth },
        "antigravity": { "model": "gemini-3.1-pro", "modelProvider": "gemini" },
    }))
}

fn paths(setup: &HarnessSetup) -> Vec<&str> {
    setup.files.iter().map(|file| file.path).collect()
}

fn file<'a>(setup: &'a HarnessSetup, path: &str) -> &'a HarnessFile {
    setup.files.iter().find(|file| file.path == path).unwrap_or_else(|| panic!("{path} is not injected"))
}

fn file_json(setup: &HarnessSetup, path: &str) -> Value {
    serde_json::from_slice(&file(setup, path).content).unwrap()
}

fn assert_contained_only_in(setup: &HarnessSetup, secret: &str, holder: Option<&str>) {
    for file in setup.files.iter().filter(|file| Some(file.path) != holder) {
        assert!(!String::from_utf8_lossy(&file.content).contains(secret), "{} contains {secret}", file.path);
    }
}

fn env(entries: &[(&str, &str)]) -> IndexMap<String, String> {
    entries.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect()
}

fn antigravity_settings(config: Value, auth_mode: AuthMode) -> Value {
    antigravity::build_settings(Some(config.as_object().unwrap()), auth_mode)
}

fn antigravity_events() -> Map<String, Value> {
    let hooks = antigravity::build_hooks();
    assert_eq!(hooks.as_object().unwrap().keys().collect::<Vec<_>>(), ["crc"]);
    hooks["crc"].as_object().unwrap().clone()
}

fn commands_of(event: &str) -> Vec<Value> {
    let entries = antigravity_events()[event].as_array().unwrap().clone();
    let hooks =
        |entry: Value| entry.get("hooks").map_or(vec![entry.clone()], |hooks| hooks.as_array().unwrap().clone());
    entries.into_iter().flat_map(hooks).collect()
}

fn command_lines(event: &str) -> Vec<String> {
    commands_of(event).iter().map(|hook| hook["command"].as_str().unwrap().to_string()).collect()
}

fn with_binary_hooks(text: &str) -> String {
    ["instance-status", "task-description", "git-hygiene"].iter().fold(text.to_string(), |text, hook| {
        text.replace(&format!("node /opt/crc/hooks/{hook}.js"), &format!("/usr/local/bin/crc-agent hook {hook}"))
    })
}

#[test]
fn matches_the_recorded_typescript_setups_except_for_the_hook_commands() {
    for case in parity("harness") {
        let setup = build_harness_setup(&resolved(case["args"][0].clone()));
        assert_eq!(json!(setup.env), case["output"]["env"], "{case}");
        let recorded = case["output"]["files"].as_array().unwrap();
        assert_eq!(setup.files.len(), recorded.len());
        for (file, recorded) in setup.files.iter().zip(recorded) {
            assert_eq!(file.path, recorded["path"]);
            assert_eq!(file.mode, recorded["mode"], "{}", file.path);
            let bytes: Vec<u8> = serde_json::from_value(recorded["content"]["data"].clone()).unwrap();
            let expected = with_binary_hooks(&String::from_utf8(bytes).unwrap());
            assert_eq!(String::from_utf8_lossy(&file.content), expected, "{}", file.path);
        }
    }
}

#[test]
fn injects_settings_credentials_and_the_onboarding_config() {
    let setup = build_harness_setup(&claude_config());
    assert_eq!(paths(&setup), [CLAUDE_SETTINGS, CLAUDE_CREDENTIALS, "root/.claude.json"]);
    assert_eq!(file_json(&setup, CLAUDE_CREDENTIALS), json!({ "claudeAiOauth": { "accessToken": "claude-token" } }));
    assert_eq!(file(&setup, CLAUDE_CREDENTIALS).mode, 0o600);
}

#[test]
fn merges_the_claude_block_into_settings_while_forcing_permissions_and_hooks() {
    let settings = file_json(&build_harness_setup(&claude_config()), CLAUDE_SETTINGS);
    assert_eq!(settings["model"], "opus");
    assert_eq!(settings["permissions"]["defaultMode"], "bypassPermissions");
    assert_eq!(settings["permissions"]["deny"], json!(["WebSearch"]));
    assert_eq!(
        settings["permissions"]["allow"],
        json!(["mcp__docs", "Bash", "Read", "Edit", "Write", "Glob", "Grep", "WebFetch", "WebSearch"])
    );
    assert_eq!(settings["hooks"], claude::build_hooks());
    assert_eq!(claude::build_settings(None)["hooks"], claude::build_hooks());
}

#[test]
fn passes_no_extra_environment_and_never_mentions_antigravity() {
    let setup = build_harness_setup(&claude_config());
    assert!(setup.env.is_empty());
    assert!(!paths(&setup).iter().any(|path| path.contains(".gemini")));
}

#[test]
fn injects_settings_a_completed_onboarding_record_and_the_hooks_file_and_no_claude_code_files() {
    let setup = build_harness_setup(&antigravity_config());
    assert_eq!(paths(&setup), [ANTIGRAVITY_SETTINGS, ANTIGRAVITY_ONBOARDING, ANTIGRAVITY_HOOKS]);
}

#[test]
fn leaves_settings_writable_because_the_cli_rewrites_its_own_settings_file() {
    assert_eq!(file(&build_harness_setup(&antigravity_config()), ANTIGRAVITY_SETTINGS).mode, 0o600);
}

#[test]
fn authenticates_with_the_gemini_api_key_through_the_environment_not_a_file() {
    let setup = build_harness_setup(&antigravity_config());
    assert_eq!(setup.env, env(&[("CRC_ANTIGRAVITY_AUTH", "api_key"), ("GEMINI_API_KEY", "gemini-key")]));
    assert_contained_only_in(&setup, "gemini-key", None);
}

#[test]
fn forces_the_api_key_provider_unattended_permissions_and_workspace_trust_over_the_antigravity_block() {
    let settings = antigravity_settings(
        json!({
            "modelProvider": "google",
            "toolPermission": "request-review",
            "trustedWorkspaces": ["/data"],
            "model": "gemini-3.1-pro",
        }),
        AuthMode::ApiKey,
    );
    assert_eq!(settings["modelProvider"], "gemini");
    assert_eq!(settings["toolPermission"], "always-proceed");
    assert_eq!(settings["trustedWorkspaces"], json!(["/data", "/workspace"]));
    assert_eq!(settings["model"], "gemini-3.1-pro");
}

#[test]
fn defaults_the_colour_scheme_to_dark_but_lets_the_antigravity_block_choose_another() {
    assert_eq!(antigravity::build_settings(None, AuthMode::ApiKey)["colorScheme"], "dark");
    let chosen = antigravity_settings(json!({ "colorScheme": "tokyo night" }), AuthMode::ApiKey);
    assert_eq!(chosen["colorScheme"], "tokyo night");
}

#[test]
fn adds_the_forced_allow_rules_to_the_configured_permissions_without_dropping_any() {
    let settings = file_json(&build_harness_setup(&antigravity_config()), ANTIGRAVITY_SETTINGS);
    assert_eq!(
        settings["permissions"]["allow"],
        json!(["command(git *)", "command(*)", "write_file(*)", "read_file(*)", "read_url(*)", "mcp(*)"])
    );
    assert_eq!(settings["permissions"]["deny"], json!(["command(rm -rf *)"]));
}

#[test]
fn does_not_list_workspace_twice_when_the_block_already_trusts_it() {
    let settings = antigravity_settings(json!({ "trustedWorkspaces": ["/workspace"] }), AuthMode::ApiKey);
    assert_eq!(settings["trustedWorkspaces"], json!(["/workspace"]));
}

#[test]
fn marks_onboarding_complete_for_the_kind_of_account_that_signs_in() {
    let mut project_sign_in = gemini_oauth();
    project_sign_in["auth_method"] = "gcp".into();
    project_sign_in["project_id"] = "acme-project".into();
    for (config, enterprise) in [
        (antigravity_config(), false),
        (subscription_config(gemini_oauth()), false),
        (subscription_config(project_sign_in), true),
    ] {
        assert_eq!(
            file_json(&build_harness_setup(&config), ANTIGRAVITY_ONBOARDING),
            json!({
                "consumerOnboardingComplete": true,
                "enterpriseOnboardingComplete": enterprise,
                "onboardingComplete": true,
            })
        );
    }
}

#[test]
fn writes_the_hooks_to_the_global_hooks_file_not_into_settings() {
    let setup = build_harness_setup(&antigravity_config());
    assert_eq!(file_json(&setup, ANTIGRAVITY_HOOKS), antigravity::build_hooks());
    assert_eq!(file_json(&setup, ANTIGRAVITY_SETTINGS).get("hooks"), None);
}

#[test]
fn injects_the_token_verbatim_where_the_cli_keeps_its_file_based_sign_in_readable_only_by_its_owner() {
    let setup = build_harness_setup(&subscription_config(gemini_oauth()));
    assert_eq!(file_json(&setup, ANTIGRAVITY_TOKEN), gemini_oauth());
    assert_eq!(file(&setup, ANTIGRAVITY_TOKEN).mode, 0o600);
}

#[test]
fn injects_the_same_settings_onboarding_and_hooks_files_as_an_api_key_container() {
    let setup = build_harness_setup(&subscription_config(gemini_oauth()));
    let api_key_setup = build_harness_setup(&antigravity_config());
    assert_eq!(paths(&setup), [paths(&api_key_setup), vec![ANTIGRAVITY_TOKEN]].concat());
    assert_eq!(file_json(&setup, ANTIGRAVITY_HOOKS), antigravity::build_hooks());
}

#[test]
fn passes_no_gemini_api_key_and_tells_the_start_script_to_check_the_sign_in_instead() {
    let setup = build_harness_setup(&subscription_config(gemini_oauth()));
    assert_eq!(setup.env, env(&[("CRC_ANTIGRAVITY_AUTH", "oauth")]));
}

#[test]
fn leaves_the_provider_unset_so_the_cli_bills_the_signed_in_account_even_when_the_block_names_one() {
    let settings = file_json(&build_harness_setup(&subscription_config(gemini_oauth())), ANTIGRAVITY_SETTINGS);
    assert_eq!(settings.get("modelProvider"), None);
    assert_eq!(antigravity_settings(json!({ "modelProvider": "gemini" }), AuthMode::Oauth).get("modelProvider"), None);
    assert_eq!(settings["model"], "gemini-3.1-pro");
}

#[test]
fn still_forces_unattended_permissions_and_workspace_trust() {
    let settings = file_json(&build_harness_setup(&subscription_config(gemini_oauth())), ANTIGRAVITY_SETTINGS);
    assert_eq!(settings["toolPermission"], "always-proceed");
    assert_eq!(settings["trustedWorkspaces"], json!(["/workspace"]));
    assert_eq!(
        settings["permissions"]["allow"],
        json!(["command(*)", "write_file(*)", "read_file(*)", "read_url(*)", "mcp(*)"])
    );
}

#[test]
fn keeps_the_token_out_of_every_other_file() {
    let setup = build_harness_setup(&subscription_config(gemini_oauth()));
    assert_contained_only_in(&setup, "1//refresh", Some(ANTIGRAVITY_TOKEN));
}

#[test]
fn an_api_key_container_gets_no_token_file() {
    assert!(!paths(&build_harness_setup(&antigravity_config())).contains(&ANTIGRAVITY_TOKEN));
}

#[test]
fn only_uses_events_antigravity_has() {
    let events: BTreeSet<String> = antigravity_events().keys().cloned().collect();
    assert_eq!(events.into_iter().collect::<Vec<_>>(), ["PostToolUse", "PreInvocation", "PreToolUse", "Stop"]);
}

#[test]
fn records_the_task_description_and_marks_working_before_each_model_invocation() {
    assert_eq!(
        command_lines("PreInvocation"),
        [
            "/usr/local/bin/crc-agent hook task-description --harness antigravity --event PreInvocation",
            "/usr/local/bin/crc-agent hook instance-status working --harness antigravity --event PreInvocation",
        ]
    );
}

#[test]
fn marks_waiting_when_the_agent_asks_the_user_a_question_or_for_a_permission() {
    let entries = antigravity_events()["PreToolUse"].clone();
    assert_eq!(entries.as_array().unwrap().len(), 1);
    assert_eq!(entries[0]["matcher"], "ask_question|ask_permission");
    assert_eq!(
        command_lines("PreToolUse"),
        ["/usr/local/bin/crc-agent hook instance-status waiting --harness antigravity --event PreToolUse"]
    );
}

#[test]
fn marks_working_after_every_tool_call_which_is_also_the_activity_heartbeat() {
    assert_eq!(antigravity_events()["PostToolUse"][0]["matcher"], "");
    assert_eq!(
        command_lines("PostToolUse"),
        ["/usr/local/bin/crc-agent hook instance-status working --harness antigravity --event PostToolUse"]
    );
}

#[test]
fn leaves_the_end_of_a_turn_to_the_git_hygiene_hook_with_the_same_long_timeout_claude_code_gets() {
    let command = "/usr/local/bin/crc-agent hook git-hygiene --harness antigravity";
    assert_eq!(antigravity_events()["Stop"], json!([{ "type": "command", "command": command, "timeout": 1230 }]));
    assert_eq!(claude::build_hooks()["Stop"][0]["hooks"][0]["timeout"], 1230);
}

#[test]
fn every_hook_command_selects_the_antigravity_adapter_and_names_a_hook_that_exists() {
    let commands: Vec<Value> = antigravity_events().keys().flat_map(|event| commands_of(event)).collect();
    assert_eq!(commands.len(), 5);
    for hook in commands {
        assert_eq!(hook["type"], "command");
        let line = hook["command"].as_str().unwrap();
        let arguments = line.strip_prefix("/usr/local/bin/crc-agent hook ").unwrap();
        let name = arguments.split(' ').next().unwrap();
        assert!(["instance-status", "task-description", "git-hygiene"].contains(&name), "{line}");
        assert!(arguments.contains("--harness antigravity"), "{line}");
    }
}

#[test]
fn no_claude_code_hook_command_selects_the_antigravity_adapter() {
    assert!(!claude::build_hooks().to_string().contains("--harness"));
}
