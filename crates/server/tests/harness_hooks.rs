#![cfg(feature = "server")]

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use crc_protocol::{ClaudeOauth, ResolvedAgent, ResolvedEnvironmentConfig, ResolvedGeminiAuth};
use crc_server::harness::build_harness_setup;
use serde_json::{Value, json};
use tempfile::TempDir;

const INSTALLED_AGENT: &str = "/usr/local/bin/crc-agent";

fn injected(agent: ResolvedAgent, path: &str) -> Value {
    let config = ResolvedEnvironmentConfig { name: "default".into(), env: None, docker: None, agent };
    let setup = build_harness_setup(&config);
    let file = setup.files.iter().find(|file| file.path == path).unwrap();
    serde_json::from_slice(&file.content).unwrap()
}

fn claude_settings() -> Value {
    let oauth = ClaudeOauth {
        access_token: "token".into(),
        refresh_token: None,
        expires_at: None,
        scopes: None,
        subscription_type: None,
    };
    injected(ResolvedAgent::Claude { oauth, claude: None }, "root/.claude/settings.json")
}

fn antigravity_hooks() -> Value {
    let agent =
        ResolvedAgent::Antigravity { gemini: ResolvedGeminiAuth::ApiKey("gemini-key".into()), antigravity: None };
    injected(agent, "root/.gemini/config/hooks.json")["crc"].take()
}

fn commands(value: &Value) -> Vec<String> {
    match value {
        Value::Object(fields) => match fields.get("command") {
            Some(command) => vec![command.as_str().unwrap().to_string()],
            None => fields.values().flat_map(commands).collect(),
        },
        Value::Array(items) => items.iter().flat_map(commands).collect(),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => Vec::new(),
    }
}

struct Sandbox(TempDir);

impl Sandbox {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    fn run(&self, command: &str, payload: &Value) -> String {
        let arguments = command.strip_prefix(INSTALLED_AGENT).unwrap().split_whitespace();
        let mut child = Command::new(env!("CARGO_BIN_EXE_crc-agent"))
            .args(arguments)
            .current_dir(self.path())
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap())
            .env("HOME", self.path())
            .env("CRC_RUN_DIR", self.path())
            .env("CRC_INSTANCE_STATUS_PATH", self.path().join("status.json"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(payload.to_string().as_bytes()).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{command}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    }

    fn run_all(&self, hooks: &Value, event: &str, payload: &Value) -> Vec<Value> {
        let answers = commands(&hooks[event]).into_iter().map(|command| self.run(&command, payload));
        answers.map(|answer| serde_json::from_str(&answer).unwrap()).collect()
    }

    fn state(&self) -> String {
        let status: Value = serde_json::from_slice(&std::fs::read(self.path().join("status.json")).unwrap()).unwrap();
        status["state"].as_str().unwrap().to_string()
    }

    fn task_description(&self) -> String {
        std::fs::read_to_string(self.path().join("crc-current-task-description")).unwrap()
    }
}

#[test]
fn the_settings_template_matches_the_settings_the_server_injects() {
    let template: Value =
        serde_json::from_str(include_str!("../../../fixtures/claude-settings.template.json")).unwrap();
    assert_eq!(claude_settings(), template);
}

#[test]
fn every_tool_and_invocation_hook_command_run_for_real_answers_with_the_json_antigravity_requires() {
    let sandbox = Sandbox::new();
    let hooks = antigravity_hooks();
    let payload = json!({ "conversationId": "c1", "lastUserInput": "the task" });

    assert_eq!(sandbox.run_all(&hooks, "PreInvocation", &payload), [json!({}), json!({})]);
    assert_eq!(sandbox.state(), "working");
    assert_eq!(sandbox.task_description(), "the task\n");

    assert_eq!(sandbox.run_all(&hooks, "PreToolUse", &payload), [json!({ "decision": "allow" })]);
    assert_eq!(sandbox.state(), "waiting");

    assert_eq!(sandbox.run_all(&hooks, "PostToolUse", &payload), [json!({})]);
    assert_eq!(sandbox.state(), "working");
}

#[test]
fn every_claude_status_hook_command_run_for_real_records_its_state() {
    let sandbox = Sandbox::new();
    let hooks = claude_settings()["hooks"].take();
    let payload = json!({ "session_id": "s1", "prompt": "the task" });

    for (event, state) in [
        ("UserPromptSubmit", "working"),
        ("PreToolUse", "waiting"),
        ("PostToolUse", "working"),
        ("Notification", "waiting"),
        ("SessionEnd", "finished"),
    ] {
        let commands = commands(&hooks[event]);
        assert!(!commands.is_empty(), "{event}");
        for command in commands {
            sandbox.run(&command, &payload);
        }
        assert_eq!(sandbox.state(), state, "{event}");
    }
    assert_eq!(sandbox.task_description(), "the task\n");
}
