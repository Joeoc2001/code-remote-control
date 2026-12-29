use crc_protocol::ClaudeOauth;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};

use super::{
    GIT_HYGIENE_HOOK_TIMEOUT_SECONDS, HarnessSetup, WORKSPACE_DIR, hook_command, json_file, record, with_forced_entries,
};

const SETTINGS_PATH: &str = "root/.claude/settings.json";
const CREDENTIALS_PATH: &str = "root/.claude/.credentials.json";
const CONFIG_PATH: &str = "root/.claude.json";
const FORCED_ALLOWED_TOOLS: [&str; 8] = ["Bash", "Read", "Edit", "Write", "Glob", "Grep", "WebFetch", "WebSearch"];

pub(super) fn build_hooks() -> Value {
    let command = |arguments: &str| json!({ "type": "command", "command": hook_command(arguments) });
    let always = |arguments: &str| json!({ "hooks": [command(arguments)] });
    let matching = |matcher: &str, arguments: &str| json!({ "matcher": matcher, "hooks": [command(arguments)] });
    let mut git_hygiene = command("git-hygiene");
    git_hygiene["timeout"] = GIT_HYGIENE_HOOK_TIMEOUT_SECONDS.into();

    json!({
        "UserPromptSubmit": [always("task-description"), always("instance-status working")],
        "PreToolUse": [matching("AskUserQuestion", "instance-status waiting")],
        "Notification": [matching("permission_prompt", "instance-status waiting")],
        "PostToolUse": [always("instance-status working")],
        "Stop": [{ "hooks": [git_hygiene] }],
        "SessionEnd": [always("instance-status finished")],
    })
}

pub(super) fn build_settings(config: Option<&Map<String, Value>>) -> Value {
    let mut settings = config.cloned().unwrap_or_default();
    let mut permissions = record(settings.get("permissions"));
    let allow = with_forced_entries(permissions.get("allow"), &FORCED_ALLOWED_TOOLS);
    permissions.insert("defaultMode".into(), "bypassPermissions".into());
    permissions.insert("allow".into(), allow);
    settings.insert("permissions".into(), permissions.into());
    settings.insert("hooks".into(), build_hooks());
    settings.insert("skipDangerousModePermissionPrompt".into(), true.into());
    settings.into()
}

fn build_config() -> Value {
    json!({
        "hasCompletedOnboarding": true,
        "theme": "dark",
        "projects": {
            WORKSPACE_DIR: { "hasTrustDialogAccepted": true, "hasCompletedProjectOnboarding": true },
        },
    })
}

pub(super) fn build_setup(oauth: &ClaudeOauth, config: Option<&Map<String, Value>>) -> HarnessSetup {
    HarnessSetup {
        files: vec![
            json_file(SETTINGS_PATH, &build_settings(config), 0o444),
            json_file(CREDENTIALS_PATH, &json!({ "claudeAiOauth": oauth }), 0o600),
            json_file(CONFIG_PATH, &build_config(), 0o600),
        ],
        env: IndexMap::new(),
    }
}
