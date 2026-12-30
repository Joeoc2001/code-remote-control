use serde_json::{Value, json};

use crate::support::session::{AWKWARD_PROMPT, Session};

const SKIP: &str = "--dangerously-skip-permissions";
const PROMPT: &str = "--prompt-interactive";

fn workspace_conversation() -> Value {
    json!({ "/workspace": "c035e357-668a-4797-937a-a825c3348ad5" })
}

fn status(state: &str) -> Value {
    json!({ "state": state, "updatedAt": "2026-08-16T22:06:47.000Z" })
}

fn multi_line_prompt() -> String {
    format!("{AWKWARD_PROMPT}\nthen open a PR")
}

fn with_api_key() -> Session {
    Session::antigravity_without_auth().env("CRC_ANTIGRAVITY_AUTH", "api_key")
}

fn sign_in_fails(session: Session) -> Session {
    session.env("CRC_TEST_AGY_USAGE_EXIT_STATUS", "1")
}

#[test]
fn starts_a_bare_interactive_session_with_permissions_skipped_when_there_is_nothing_to_resume_or_replay() {
    let started = Session::antigravity().start().succeeded();

    assert_eq!(started.argv(), [SKIP]);
    started.says("interactive Antigravity session");
}

#[test]
fn seeds_a_new_interactive_session_with_the_initial_prompt() {
    let started = Session::antigravity().prompt(&multi_line_prompt()).start().succeeded();

    assert_eq!(started.argv(), [SKIP, PROMPT, &multi_line_prompt()]);
}

#[test]
fn resumes_the_workspaces_conversation_with_the_resume_prompt_instead_of_replaying_the_initial_prompt() {
    let session = Session::antigravity().last_conversations(workspace_conversation()).prompt(AWKWARD_PROMPT);
    let started = session.start().succeeded();

    let argv = started.argv();
    assert_eq!(argv.len(), 4);
    assert_eq!(argv[..3], [SKIP, "--continue", PROMPT]);
    assert!(argv[3].contains("restart"), "{}", argv[3]);
    assert_eq!(started.resume_prompt_env.as_deref(), Some(argv[3]));
    started.says("resuming");
}

#[test]
fn reopens_a_finished_conversation_without_prompting_the_agent() {
    let session = Session::antigravity().last_conversations(workspace_conversation()).status(status("finished"));
    let started = session.prompt("task").start();

    assert_eq!(started.argv(), [SKIP, "--continue"]);
    started.says("already finished");
}

#[test]
fn does_not_resume_when_the_only_recorded_conversations_belong_to_other_workspaces() {
    let elsewhere = json!({ "/workspace/nested": "a", "/other/workspace": "b" });
    let started = Session::antigravity().last_conversations(elsewhere).prompt("original task").start();

    assert_eq!(started.argv(), [SKIP, PROMPT, "original task"]);
}

#[test]
fn ignores_claude_code_transcripts_when_deciding_whether_to_resume() {
    let started = Session::antigravity().transcripts(&["session.jsonl"]).prompt("original task").start();

    assert_eq!(started.argv(), [SKIP, PROMPT, "original task"]);
}

#[test]
fn marks_the_instance_finished_once_agy_exits_cleanly_standing_in_for_a_session_end_hook() {
    let started = Session::antigravity().prompt("task").status(status("working")).start().succeeded();

    assert_eq!(started.instance_status.unwrap()["state"], "finished");
}

#[test]
fn holds_the_terminal_open_and_leaves_the_status_alone_when_agy_fails_to_start() {
    let session = Session::antigravity().prompt("task").status(status("working"));
    let started = session.env("CRC_TEST_AGENT_EXIT_STATUS", "7").start();

    started.says("agy exited with status 7");
    assert_eq!(started.instance_status.unwrap()["state"], "working");
}

#[test]
fn hands_a_multi_line_prompt_to_agy_as_a_single_unmangled_argument_under_real_tmux() {
    let started = Session::antigravity().prompt(&multi_line_prompt()).start_under_real_tmux();

    assert_eq!(started.argv(), [SKIP, PROMPT, &multi_line_prompt()]);
}

#[test]
fn checks_the_sign_in_with_agy_usage_before_launching_a_container_that_signs_in_with_google() {
    let session = Session::antigravity().prompt("task").env("CRC_TEST_AGY_USAGE_OUTPUT", "Plan: Google AI Pro");
    let started = session.start().succeeded();

    assert_eq!(started.usage_argv.as_ref().unwrap(), &["usage"]);
    started.says("Checking the Antigravity Google sign-in");
    started.says("Plan: Google AI Pro");
    assert_eq!(started.argv(), [SKIP, PROMPT, "task"]);
}

#[test]
fn exits_non_zero_without_starting_a_session_when_the_sign_in_cannot_be_verified_relaying_the_clis_message() {
    let message = "Error: Please sign in to view account usage.";
    let session = sign_in_fails(Session::antigravity().prompt("task")).env("CRC_TEST_AGY_USAGE_OUTPUT", message);
    let started = session.start();

    assert_eq!(started.output.status, 1);
    started.says(message);
    started.refused_with("Google sign-in could not be verified -- either the sign-in was rejected or Google could not be reached. If it was a network problem, restart this container once the network is back; only if the sign-in is missing, revoked or expired, capture a fresh gemini.oauth token");
    assert_eq!(started.started_at, None);
}

#[test]
fn refuses_to_resume_a_previous_conversation_when_the_sign_in_cannot_be_verified() {
    sign_in_fails(Session::antigravity().last_conversations(workspace_conversation()))
        .start()
        .refused_with("Google sign-in could not be verified");
}

#[test]
fn skips_the_sign_in_check_for_a_container_that_authenticates_with_a_gemini_api_key() {
    let started = sign_in_fails(with_api_key().env("GEMINI_API_KEY", "gemini-key").prompt("task")).start().succeeded();

    assert_eq!(started.usage_argv, None);
    assert!(!started.output.stdout.contains("Google sign-in"));
    assert_eq!(started.argv(), [SKIP, PROMPT, "task"]);
}

#[test]
fn still_checks_the_sign_in_when_a_google_sign_in_container_also_has_a_gemini_api_key_in_its_environment() {
    let started = sign_in_fails(Session::antigravity().env("GEMINI_API_KEY", "stray-key")).start();

    assert_eq!(started.output.status, 1);
    assert_eq!(started.usage_argv.as_ref().unwrap(), &["usage"]);
    started.refused_with("Google sign-in could not be verified");
}

#[test]
fn fails_loudly_when_an_api_key_container_has_no_gemini_api_key() {
    let started = with_api_key().start();

    started.refused_with("GEMINI_API_KEY must be set");
    assert_eq!(started.usage_argv, None);
}

#[test]
fn fails_loudly_when_the_container_does_not_say_how_antigravity_authenticates() {
    Session::antigravity_without_auth()
        .env("GEMINI_API_KEY", "gemini-key")
        .start()
        .refused_with("CRC_ANTIGRAVITY_AUTH must say how Antigravity authenticates");
}

#[test]
fn fails_loudly_for_an_authentication_mode_it_does_not_know() {
    let session = Session::antigravity_without_auth().env("CRC_ANTIGRAVITY_AUTH", "adc");
    let started = session.env("GEMINI_API_KEY", "gemini-key").start();

    started.refused_with("unknown CRC_ANTIGRAVITY_AUTH 'adc'");
    assert_eq!(started.usage_argv, None);
}

#[test]
fn never_runs_the_sign_in_check_for_a_claude_container() {
    let started = Session::claude().prompt("task").start().succeeded();

    assert_eq!(started.usage_argv, None);
    assert!(!started.output.stdout.contains("Google sign-in"));
}

#[test]
fn launches_claude_not_agy_for_a_claude_container_even_when_an_antigravity_conversation_exists() {
    let started = Session::claude().last_conversations(workspace_conversation()).prompt("task").start();

    assert_eq!(started.argv(), ["task"]);
    assert!(started.tmux()[6].starts_with(r#"claude "$CRC_INITIAL_PROMPT" ||"#));
}

#[test]
fn does_not_write_the_instance_status_itself_for_claude_whose_session_end_hook_does() {
    assert_eq!(Session::claude().prompt("task").start().succeeded().instance_status, None);
}

#[test]
fn fails_loudly_when_crc_agent_is_not_set() {
    Session { agent: None, ..Session::claude() }.start().refused_with("CRC_AGENT must name the agent harness");
}

#[test]
fn fails_loudly_for_an_agent_it_does_not_know() {
    Session { agent: Some("codex"), ..Session::claude() }.start().refused_with("unknown CRC_AGENT 'codex'");
}
