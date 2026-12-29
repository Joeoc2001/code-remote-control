use crc_protocol::ResolvedGeminiAuth;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};

use super::{
    GIT_HYGIENE_HOOK_TIMEOUT_SECONDS, HarnessSetup, WORKSPACE_DIR, hook_command, json_file, record, with_forced_entries,
};

const SETTINGS_PATH: &str = "root/.gemini/antigravity-cli/settings.json";
const ONBOARDING_PATH: &str = "root/.gemini/antigravity-cli/cache/onboarding.json";
const OAUTH_TOKEN_PATH: &str = "root/.gemini/antigravity-cli/antigravity-oauth-token";
const HOOKS_PATH: &str = "root/.gemini/config/hooks.json";
const AUTH_MODE_ENV: &str = "CRC_ANTIGRAVITY_AUTH";
const GCP_AUTH_METHOD: &str = "gcp";
const FORCED_ALLOWED_ACTIONS: [&str; 5] = ["command(*)", "write_file(*)", "read_file(*)", "read_url(*)", "mcp(*)"];
const QUESTION_TOOLS_MATCHER: &str = "ask_question|ask_permission";
const EVERY_TOOL_MATCHER: &str = "";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AuthMode {
    ApiKey,
    Oauth,
}

impl AuthMode {
    fn as_str(self) -> &'static str {
        match self {
            AuthMode::ApiKey => "api_key",
            AuthMode::Oauth => "oauth",
        }
    }
}

pub(super) fn build_hooks() -> Value {
    let command = |arguments: &str| json!({ "type": "command", "command": hook_command(arguments) });
    let instance_status =
        |state: &str, event: &str| command(&format!("instance-status {state} --harness antigravity --event {event}"));
    let mut git_hygiene = command("git-hygiene --harness antigravity");
    git_hygiene["timeout"] = GIT_HYGIENE_HOOK_TIMEOUT_SECONDS.into();

    json!({
        "crc": {
            "PreInvocation": [
                command("task-description --harness antigravity --event PreInvocation"),
                instance_status("working", "PreInvocation"),
            ],
            "PreToolUse": [
                { "matcher": QUESTION_TOOLS_MATCHER, "hooks": [instance_status("waiting", "PreToolUse")] },
            ],
            "PostToolUse": [
                { "matcher": EVERY_TOOL_MATCHER, "hooks": [instance_status("working", "PostToolUse")] },
            ],
            "Stop": [git_hygiene],
        },
    })
}

pub(super) fn build_settings(config: Option<&Map<String, Value>>, auth_mode: AuthMode) -> Value {
    let mut settings = Map::from_iter([("colorScheme".to_string(), Value::from("dark"))]);
    settings.extend(config.cloned().unwrap_or_default());
    settings.shift_remove("modelProvider");
    match auth_mode {
        AuthMode::ApiKey => {
            settings.insert("modelProvider".into(), "gemini".into());
        }
        AuthMode::Oauth => {}
    }
    let trusted_workspaces = with_forced_entries(settings.get("trustedWorkspaces"), &[WORKSPACE_DIR]);
    let mut permissions = record(settings.get("permissions"));
    let allow = with_forced_entries(permissions.get("allow"), &FORCED_ALLOWED_ACTIONS);
    permissions.insert("allow".into(), allow);
    settings.insert("toolPermission".into(), "always-proceed".into());
    settings.insert("trustedWorkspaces".into(), trusted_workspaces);
    settings.insert("permissions".into(), permissions.into());
    settings.into()
}

fn build_onboarding(enterprise: bool) -> Value {
    json!({
        "consumerOnboardingComplete": true,
        "enterpriseOnboardingComplete": enterprise,
        "onboardingComplete": true,
    })
}

pub(super) fn build_setup(gemini: &ResolvedGeminiAuth, config: Option<&Map<String, Value>>) -> HarnessSetup {
    let (auth_mode, enterprise) = match gemini {
        ResolvedGeminiAuth::ApiKey(_) => (AuthMode::ApiKey, false),
        ResolvedGeminiAuth::Oauth(oauth) => {
            (AuthMode::Oauth, oauth.get("auth_method").is_some_and(|method| method == GCP_AUTH_METHOD))
        }
    };
    let mut setup = HarnessSetup {
        files: vec![
            json_file(SETTINGS_PATH, &build_settings(config, auth_mode), 0o600),
            json_file(ONBOARDING_PATH, &build_onboarding(enterprise), 0o600),
            json_file(HOOKS_PATH, &build_hooks(), 0o444),
        ],
        env: IndexMap::from([(AUTH_MODE_ENV.to_string(), auth_mode.as_str().to_string())]),
    };
    match gemini {
        ResolvedGeminiAuth::ApiKey(api_key) => {
            setup.env.insert("GEMINI_API_KEY".into(), api_key.clone());
        }
        ResolvedGeminiAuth::Oauth(oauth) => {
            setup.files.push(json_file(OAUTH_TOKEN_PATH, &Value::Object(oauth.clone()), 0o600));
        }
    }
    setup
}
