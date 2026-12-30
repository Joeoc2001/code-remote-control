use serde_json::{Value, json};

use crate::support::git::{GitSandbox, Repo, Stop};
use crate::support::transcript::agent_launch;
use crate::support::{Sandbox, agent_hook};

const ANTIGRAVITY: [&str; 2] = ["--harness", "antigravity"];
const CONVERSATION_ID: &str = "79ae2b51-61f8-4f51-b847-989d572b72b5";

fn stop(sandbox: &GitSandbox, overrides: Value) -> Stop {
    let brain = format!("/root/.gemini/antigravity-cli/brain/{CONVERSATION_ID}");
    let mut payload = json!({
        "artifactDirectoryPath": brain,
        "continuationActive": false,
        "conversationId": CONVERSATION_ID,
        "cwd": "/workspace",
        "executionNum": 0,
        "fullyIdle": true,
        "hookEventName": "Stop",
        "lastUserInput": "do the thing",
        "modelName": "gemini-3.1-pro-low",
        "terminationReason": "NO_TOOL_CALL",
        "transcriptPath": format!("{brain}/.system_generated/logs/transcript_full.jsonl"),
        "workspacePaths": ["/workspace"],
    });
    for (field, value) in overrides.as_object().unwrap() {
        payload[field] = value.clone();
    }
    sandbox.stop_with(&payload, &ANTIGRAVITY, &[])
}

fn continued_over(stop: &Stop, reason: &str) {
    assert_eq!(stop.verdict(), "continue");
    stop.mentions(reason);
}

#[test]
fn lets_the_turn_end_with_an_empty_json_reply_and_reports_finished_for_a_clean_pushed_worktree() {
    let stop = stop(&GitSandbox::new(Repo::Pushed), json!({}));

    assert_eq!(stop.stdout, "{}");
    assert_eq!(stop.state(), "finished");
}

#[test]
fn continues_the_turn_instead_of_blocking_it_when_the_worktree_is_dirty() {
    let stop = stop(&GitSandbox::new(Repo::PushedAndDirty), json!({}));

    assert_eq!(stop.decision, Some(json!({ "decision": "continue", "reason": stop.reason() })));
    stop.mentions("uncommitted local changes");
    assert_eq!(stop.state(), "working");
}

#[test]
fn continues_the_turn_for_unpushed_commits() {
    let sandbox = GitSandbox::new(Repo::Pushed);
    sandbox.git(&["commit", "--allow-empty", "-m", "local only"]);

    continued_over(&stop(&sandbox, json!({})), "unpushed local commits");
}

#[test]
fn nags_about_the_same_dirty_worktree_only_once_per_turn_then_lets_the_agent_stop() {
    let sandbox = GitSandbox::new(Repo::PushedAndDirty);

    let first = stop(&sandbox, json!({ "executionNum": 0 }));
    let second = stop(&sandbox, json!({ "executionNum": 1 }));

    assert_eq!(first.verdict(), "continue");
    assert_eq!(second.stdout, "{}");
    assert_eq!(second.state(), "finished");
}

#[test]
fn nags_again_within_the_same_turn_when_the_dirty_state_changed_after_the_first_nag() {
    let sandbox = GitSandbox::new(Repo::PushedAndDirty);

    stop(&sandbox, json!({ "executionNum": 0 }));
    sandbox.git(&["commit", "-am", "now committed but unpushed"]);

    continued_over(&stop(&sandbox, json!({ "executionNum": 1 })), "unpushed local commits");
}

#[test]
fn nags_again_about_the_same_dirty_worktree_at_the_end_of_a_later_turn() {
    let sandbox = GitSandbox::new(Repo::PushedAndDirty);

    stop(&sandbox, json!({ "executionNum": 0 }));
    stop(&sandbox, json!({ "executionNum": 1 }));
    let next_turn = stop(&sandbox, json!({ "executionNum": 0, "lastUserInput": "anything else?" }));

    assert_eq!(next_turn.verdict(), "continue");
}

#[test]
fn keeps_the_nag_fingerprint_per_conversation() {
    let sandbox = GitSandbox::new(Repo::PushedAndDirty);

    stop(&sandbox, json!({ "executionNum": 0 }));
    let other = stop(&sandbox, json!({ "executionNum": 1, "conversationId": "another-conversation" }));

    assert_eq!(other.verdict(), "continue");
    assert!(sandbox.holds(&format!("crc-git-hygiene-{CONVERSATION_ID}.json")));
    assert!(sandbox.holds("crc-git-hygiene-another-conversation.json"));
}

#[test]
fn reports_awaiting_background_without_a_task_list_while_antigravity_says_it_is_not_fully_idle() {
    let stop = stop(&GitSandbox::new(Repo::Pushed), json!({ "fullyIdle": false }));

    assert_eq!(stop.stdout, "{}");
    assert_eq!(stop.state(), "awaiting-background");
    assert_eq!(stop.pending(), &json!([]));
}

#[test]
fn reports_a_dirty_worktree_while_background_work_is_running_then_waits_on_the_background_work() {
    let sandbox = GitSandbox::new(Repo::PushedAndDirty);

    let first = stop(&sandbox, json!({ "fullyIdle": false, "executionNum": 0 }));
    let second = stop(&sandbox, json!({ "fullyIdle": false, "executionNum": 1 }));

    continued_over(&first, "background tasks that are still running");
    assert_eq!(second.stdout, "{}");
    assert_eq!(second.state(), "awaiting-background");
}

#[test]
fn does_not_look_for_claude_code_background_tasks_in_the_transcript_it_is_handed() {
    let sandbox = GitSandbox::new(Repo::Pushed);
    let transcript = sandbox.write_transcript(&[agent_launch("agent-a1b")]);

    let as_claude = sandbox.stop(&json!({ "session_id": "s1", "transcript_path": transcript }));
    let as_antigravity = stop(&sandbox, json!({ "transcriptPath": transcript }));

    assert_eq!(as_claude.state(), "awaiting-background");
    assert_eq!(as_antigravity.state(), "finished");
}

#[test]
fn hands_control_back_to_the_user_without_nagging_when_they_cancelled_the_turn() {
    let stop = stop(&GitSandbox::new(Repo::PushedAndDirty), json!({ "terminationReason": "USER_CANCELED" }));

    assert_eq!(stop.stdout, "{}");
    assert_eq!(stop.state(), "waiting");
}

#[test]
fn still_nags_about_a_dirty_worktree_when_the_turn_ended_on_a_model_error() {
    let error = json!({ "terminationReason": "ERROR", "error": "generating and executing: Error 400" });

    assert_eq!(stop(&GitSandbox::new(Repo::PushedAndDirty), error).verdict(), "continue");
}

#[test]
fn continues_the_turn_with_the_failure_when_the_pr_checks_fail() {
    let sandbox = GitSandbox::new(Repo::Pushed);
    sandbox.stub(
        "gh",
        r#"#!/bin/bash
if [ "$1 $2" = "pr view" ]; then echo '{"number":7,"url":"https://github.com/example/repo/pull/7","title":"Fix","state":"OPEN"}'; exit 0; fi
if [ "$1 $2" = "pr checks" ]; then echo '[{"bucket":"fail","name":"test","state":"FAILURE","link":""}]'; exit 0; fi
exit 0
"#,
    );

    let first = stop(&sandbox, json!({}));
    let second = stop(&sandbox, json!({ "executionNum": 1 }));

    continued_over(&first, "PR checks finished with failures for https://github.com/example/repo/pull/7");
    assert_eq!(first.state(), "working");
    assert_eq!(second.stdout, "{}");
    assert_eq!(second.state(), "finished");
}

#[test]
fn reports_finished_outside_a_git_worktree() {
    let stop = stop(&GitSandbox::new(Repo::None), json!({}));

    assert_eq!(stop.stdout, "{}");
    assert_eq!(stop.state(), "finished");
}

#[test]
fn a_claude_code_stop_is_still_blocked_not_continued_and_allowed_silently() {
    let payload = json!({ "session_id": "s1" });

    assert_eq!(GitSandbox::new(Repo::PushedAndDirty).stop(&payload).verdict(), "block");
    assert_eq!(GitSandbox::new(Repo::Pushed).stop(&payload).stdout, "");
}

#[test]
fn fails_loudly_when_started_for_an_unknown_harness() {
    agent_hook(&["git-hygiene", "--harness", "codex"], &[], "{}")
        .failed_with("--harness expects one of claude, antigravity, got 'codex'");
}

fn hook(sandbox: &Sandbox, args: &[&str], payload: Value, resume_prompt: Option<&str>) -> String {
    let mut env = vec![("CRC_RUN_DIR", sandbox.text_path("")), sandbox.status_env()];
    env.extend(resume_prompt.map(|prompt| ("CRC_RESUME_PROMPT", prompt.to_string())));
    agent_hook(args, &env, &payload.to_string()).succeeded().stdout
}

fn describe_task(sandbox: &Sandbox, payload: Value, resume_prompt: Option<&str>) -> Value {
    let args = [&["task-description"], &ANTIGRAVITY[..], &["--event", "PreInvocation"]].concat();
    serde_json::from_str(&hook(sandbox, &args, payload, resume_prompt)).unwrap()
}

fn set_status(sandbox: &Sandbox, state: &str, event: &str, payload: Value) -> Value {
    let args = [&["instance-status", state], &ANTIGRAVITY[..], &["--event", event]].concat();
    serde_json::from_str(&hook(sandbox, &args, payload, None)).unwrap()
}

#[test]
fn a_question_tool_is_allowed_to_run_and_marks_the_agent_as_waiting() {
    let sandbox = Sandbox::new();
    let question = json!({ "hookEventName": "PreToolUse", "toolCall": { "name": "ask_question", "args": {} } });

    assert_eq!(set_status(&sandbox, "waiting", "PreToolUse", question), json!({ "decision": "allow" }));
    assert_eq!(sandbox.status().unwrap()["state"], "waiting");
}

#[test]
fn a_finished_tool_call_answers_with_an_empty_object_and_marks_the_agent_as_working() {
    let sandbox = Sandbox::new();

    assert_eq!(set_status(&sandbox, "working", "PostToolUse", json!({ "hookEventName": "PostToolUse" })), json!({}));
    assert_eq!(sandbox.status().unwrap()["state"], "working");
}

#[test]
fn the_claude_code_form_of_the_status_hook_still_prints_nothing() {
    let sandbox = Sandbox::new();

    assert_eq!(hook(&sandbox, &["instance-status", "working"], json!({}), None), "");
    assert_eq!(sandbox.status().unwrap()["state"], "working");
}

#[test]
fn an_invalid_state_still_fails_loudly_under_antigravity() {
    agent_hook(&["instance-status", "idle", "--harness", "antigravity"], &[], "{}")
        .failed_with("expects one of working, waiting, awaiting-background, finished, got 'idle'");
}

#[test]
fn records_the_task_description_from_the_last_user_input_before_a_model_invocation() {
    let sandbox = Sandbox::new();
    let invocation = json!({
        "conversationId": CONVERSATION_ID,
        "hookEventName": "PreInvocation",
        "invocationNum": 0,
        "lastUserInput": "say hello\non two lines",
    });

    assert_eq!(describe_task(&sandbox, invocation, None), json!({}));
    assert_eq!(sandbox.description().unwrap(), "say hello on two lines\n");
}

#[test]
fn rewrites_the_same_description_on_every_invocation_of_a_turn() {
    let sandbox = Sandbox::new();
    for invocation in 0..3 {
        describe_task(&sandbox, json!({ "invocationNum": invocation, "lastUserInput": "the task" }), None);
    }

    assert_eq!(sandbox.description().unwrap(), "the task\n");
}

#[test]
fn does_not_record_the_resume_prompt_as_the_task_description() {
    let sandbox = Sandbox::new();
    let resume_prompt = "The container running this session was restarted";

    let answer = describe_task(&sandbox, json!({ "lastUserInput": resume_prompt }), Some(resume_prompt));

    assert_eq!(answer, json!({}));
    assert_eq!(sandbox.description(), None);
}

#[test]
fn ignores_the_claude_code_prompt_field_under_antigravity_and_the_antigravity_field_under_claude_code() {
    let sandbox = Sandbox::new();
    let claude = ["task-description"];

    hook(&sandbox, &["task-description", "--harness", "antigravity"], json!({ "prompt": "claude shaped" }), None);
    assert_eq!(sandbox.description(), None);

    assert_eq!(hook(&sandbox, &claude, json!({ "lastUserInput": "antigravity shaped" }), None), "");
    assert_eq!(sandbox.description(), None);

    assert_eq!(hook(&sandbox, &claude, json!({ "prompt": "claude shaped" }), None), "");
    assert_eq!(sandbox.description().unwrap(), "claude shaped\n");
}
