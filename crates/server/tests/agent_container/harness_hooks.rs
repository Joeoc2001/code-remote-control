use crc_protocol::{ClaudeOauth, ResolvedAgent, ResolvedEnvironmentConfig, ResolvedGeminiAuth};
use crc_server::harness::build_harness_setup;
use serde_json::{Value, json};

use crate::support::{CRC_AGENT, INSTANCE_STATES, Sandbox, repo_file, run};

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

fn run_hook(sandbox: &Sandbox, command: &str, payload: &Value) -> String {
    let arguments: Vec<_> = command.strip_prefix(INSTALLED_AGENT).unwrap().split_whitespace().collect();
    let env = [("HOME", sandbox.text_path("")), ("CRC_RUN_DIR", sandbox.text_path("")), sandbox.status_env()];
    run(CRC_AGENT, &arguments, &env, &payload.to_string()).succeeded().stdout
}

fn run_all(sandbox: &Sandbox, hooks: &Value, event: &str, payload: &Value) -> Vec<Value> {
    let answers = commands(&hooks[event]).into_iter().map(|command| run_hook(sandbox, &command, payload));
    answers.map(|answer| serde_json::from_str(&answer).unwrap()).collect()
}

fn state(sandbox: &Sandbox) -> String {
    sandbox.status().unwrap()["state"].as_str().unwrap().to_string()
}

fn claude_commands(event: &str, matcher: Option<&str>) -> Vec<String> {
    let entries = claude_settings()["hooks"][event].as_array().unwrap().clone();
    entries.iter().filter(|entry| entry["matcher"].as_str() == matcher).flat_map(commands).collect()
}

fn states_written_by(event: &str, matcher: Option<&str>) -> Vec<String> {
    let commands = claude_commands(event, matcher);
    let state = |command: &String| {
        Some(command.strip_prefix(INSTALLED_AGENT)?.strip_prefix(" hook instance-status ")?.to_string())
    };
    commands.iter().filter_map(state).collect()
}

#[test]
fn the_settings_template_matches_the_settings_the_server_injects() {
    let template: Value = serde_json::from_str(&repo_file("fixtures/claude-settings.template.json")).unwrap();
    assert_eq!(claude_settings(), template);
}

#[test]
fn every_tool_and_invocation_hook_command_run_for_real_answers_with_the_json_antigravity_requires() {
    let sandbox = Sandbox::new();
    let hooks = antigravity_hooks();
    let payload = json!({ "conversationId": "c1", "lastUserInput": "the task" });

    assert_eq!(run_all(&sandbox, &hooks, "PreInvocation", &payload), [json!({}), json!({})]);
    assert_eq!(state(&sandbox), "working");
    assert_eq!(sandbox.description().unwrap(), "the task\n");

    assert_eq!(run_all(&sandbox, &hooks, "PreToolUse", &payload), [json!({ "decision": "allow" })]);
    assert_eq!(state(&sandbox), "waiting");

    assert_eq!(run_all(&sandbox, &hooks, "PostToolUse", &payload), [json!({})]);
    assert_eq!(state(&sandbox), "working");
}

#[test]
fn every_claude_status_hook_command_run_for_real_records_its_state() {
    let sandbox = Sandbox::new();
    let hooks = claude_settings()["hooks"].take();
    let payload = json!({ "session_id": "s1", "prompt": "the task" });

    for (event, expected) in [
        ("UserPromptSubmit", "working"),
        ("PreToolUse", "waiting"),
        ("PostToolUse", "working"),
        ("Notification", "waiting"),
        ("SessionEnd", "finished"),
    ] {
        let commands = commands(&hooks[event]);
        assert!(!commands.is_empty(), "{event}");
        for command in commands {
            run_hook(&sandbox, &command, &payload);
        }
        assert_eq!(state(&sandbox), expected, "{event}");
    }
    assert_eq!(sandbox.description().unwrap(), "the task\n");
}

#[test]
fn every_instance_status_hook_names_a_state_the_hook_accepts() {
    let hooks = commands(&claude_settings()["hooks"]);
    let states: Vec<_> = hooks.iter().filter_map(|command| command.split_once("instance-status ")).collect();

    assert!(!states.is_empty());
    for (_, state) in states {
        assert!(INSTANCE_STATES.contains(&state), "{state}");
    }
}

#[test]
fn a_submitted_prompt_marks_the_agent_as_working() {
    assert_eq!(states_written_by("UserPromptSubmit", None), ["working"]);
}

#[test]
fn asking_the_user_a_question_marks_the_agent_as_waiting() {
    assert_eq!(states_written_by("PreToolUse", Some("AskUserQuestion")), ["waiting"]);
}

#[test]
fn a_permission_prompt_marks_the_agent_as_waiting() {
    assert_eq!(states_written_by("Notification", Some("permission_prompt")), ["waiting"]);
}

#[test]
fn any_finished_tool_call_clears_the_wait_so_an_answered_question_resumes_as_working() {
    assert_eq!(states_written_by("PostToolUse", None), ["working"]);
}

#[test]
fn the_end_of_a_session_marks_the_agent_as_finished() {
    assert_eq!(states_written_by("SessionEnd", None), ["finished"]);
}

#[test]
fn the_end_of_a_turn_is_left_to_the_git_hygiene_hook() {
    assert_eq!(commands(&claude_settings()["hooks"]["Stop"]), [format!("{INSTALLED_AGENT} hook git-hygiene")]);
}

#[test]
fn no_hook_maps_the_post_turn_idle_notification_onto_a_state_which_would_clobber_finished() {
    assert!(!claude_settings()["hooks"].to_string().contains("idle_prompt"));
}
