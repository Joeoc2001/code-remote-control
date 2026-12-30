use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use crate::support::run;
use crate::support::session::{AWKWARD_PROMPT, Session, resume_prompt, start_session_script};

fn status(state: &str) -> Value {
    json!({ "state": state, "updatedAt": "2026-08-16T22:06:47.000Z" })
}

fn resumed() -> Session {
    Session::claude().transcripts(&["session.jsonl"])
}

fn assert_prompted_to_carry_on(session: &Session) {
    let started = session.start().succeeded();
    let argv = started.argv();
    assert_eq!(argv.len(), 2, "{argv:?}");
    assert_eq!(argv[0], "--continue");
    assert_ne!(argv[1], AWKWARD_PROMPT);
}

#[test]
fn is_valid_bash() {
    run("bash", &["-n", &start_session_script()], &[], "").succeeded();
}

#[test]
fn starts_a_bare_interactive_session_when_there_is_no_transcript_and_no_initial_prompt() {
    let started = Session::claude().start().succeeded();

    assert_eq!(started.tmux()[..6], ["new-session", "-d", "-s", "crc", "sh", "-c"]);
    assert!(started.tmux()[6].starts_with("claude ||"));
    assert!(started.argv().is_empty());
}

#[test]
fn replays_the_initial_prompt_when_there_is_no_transcript() {
    assert_eq!(Session::claude().prompt(AWKWARD_PROMPT).start().succeeded().argv(), [AWKWARD_PROMPT]);
}

#[test]
fn resumes_instead_of_replaying_the_initial_prompt_when_a_transcript_exists() {
    let session = Session::claude().transcripts(&["9f1c0f1e-0000-4000-8000-000000000000.jsonl"]);

    assert_prompted_to_carry_on(&session.prompt(AWKWARD_PROMPT));
}

#[test]
fn resumes_when_a_transcript_exists_and_no_initial_prompt_was_ever_set() {
    assert_eq!(resumed().start().succeeded().argv()[0], "--continue");
}

#[test]
fn passes_a_non_empty_resume_prompt_that_tells_the_agent_to_continue_the_task() {
    let prompt = resume_prompt();

    assert!(prompt.contains("restart"), "{prompt}");
    assert!(prompt.contains("continue"), "{prompt}");
}

#[test]
fn exports_the_resume_prompt_into_the_claude_process_so_hooks_can_recognise_it() {
    let started = resumed().start().succeeded();

    assert_eq!(started.resume_prompt_env.as_deref(), Some(started.argv()[1]));
}

#[test]
fn resumes_when_any_of_several_transcripts_exist() {
    let session = Session::claude().transcripts(&["a.jsonl", "b.jsonl", "c.jsonl"]);

    assert_eq!(session.start().argv()[0], "--continue");
}

#[test]
fn does_not_treat_the_memory_subdirectory_or_non_transcript_files_as_a_previous_session() {
    let session = Session {
        transcript_directories: vec!["memory"],
        ..Session::claude().transcripts(&["notes.md", "jsonl", ".jsonl.bak"])
    };

    assert_eq!(session.prompt("original task").start().succeeded().argv(), ["original task"]);
}

#[test]
fn does_not_resume_when_the_transcript_directory_is_empty() {
    assert_eq!(Session::claude().prompt("original task").start().argv(), ["original task"]);
}

#[test]
fn does_not_resume_when_the_transcript_directory_does_not_exist() {
    let session = Session { transcripts: None, ..Session::claude() };

    assert_eq!(session.prompt("original task").start().succeeded().argv(), ["original task"]);
}

#[test]
fn treats_an_empty_initial_prompt_as_no_initial_prompt() {
    let started = Session::claude().prompt("").start();

    started.says("interactive");
    assert!(started.argv().is_empty());
}

#[test]
fn creates_the_tmux_session_under_the_requested_name() {
    for session in [resumed(), Session::claude()] {
        let started = Session { args: vec!["custom"], ..session }.start();

        assert_eq!(started.tmux()[..4], ["new-session", "-d", "-s", "custom"]);
    }
}

#[test]
fn resumes_without_a_prompt_when_the_previous_task_already_finished() {
    let started = resumed().status(status("finished")).prompt(AWKWARD_PROMPT).start().succeeded();

    assert_eq!(started.argv(), ["--continue"]);
}

#[test]
fn prompts_the_agent_to_carry_on_when_the_previous_task_had_not_finished() {
    assert_prompted_to_carry_on(&resumed().status(status("working")));
}

#[test]
fn prompts_the_agent_to_carry_on_when_the_previous_session_was_left_waiting_on_the_user() {
    assert_prompted_to_carry_on(&resumed().status(status("waiting")));
}

#[test]
fn prompts_the_agent_to_carry_on_when_the_restart_killed_the_background_agents_it_was_waiting_on() {
    assert_prompted_to_carry_on(&resumed().status(status("awaiting-background")));
}

#[test]
fn prompts_the_agent_to_carry_on_when_there_is_no_instance_status_to_say_otherwise() {
    assert_prompted_to_carry_on(&resumed());
}

#[test]
fn still_replays_the_initial_prompt_on_a_first_start_that_inherited_a_finished_status() {
    let session = Session::claude().status(status("finished")).prompt(AWKWARD_PROMPT);

    assert_eq!(session.start().argv(), [AWKWARD_PROMPT]);
}

#[test]
fn records_when_the_claude_process_was_launched_so_hooks_can_ignore_older_transcript_entries() {
    for session in
        [Session::claude(), Session::claude().prompt("task"), resumed(), resumed().status(status("finished"))]
    {
        let before = Utc::now().timestamp();
        let started = session.start().succeeded();
        let after = Utc::now().timestamp();

        let recorded = started.started_at.unwrap();
        let started_at: DateTime<Utc> = recorded.trim_end().parse().unwrap();
        assert_eq!(started_at.format("%Y-%m-%dT%H:%M:%SZ\n").to_string(), recorded);
        assert!((before..=after).contains(&started_at.timestamp()), "{recorded} is not between {before} and {after}");
    }
}

#[test]
fn holds_the_terminal_open_with_the_exit_status_when_claude_fails_to_start() {
    resumed().env("CRC_TEST_AGENT_EXIT_STATUS", "7").start().succeeded().says("claude exited with status 7");
}

#[test]
fn fails_loudly_when_no_session_name_is_given() {
    Session { args: Vec::new(), ..Session::claude() }.start().refused_with("usage: start-agent-session.sh");
}

#[test]
fn reports_which_branch_it_took() {
    resumed().start().says("resuming");
    resumed().status(status("finished")).start().says("already finished");
    Session::claude().prompt("task").start().says("initial prompt");
    Session::claude().start().says("interactive");
}

#[test]
fn hands_the_initial_prompt_to_claude_as_a_single_unmangled_argument_under_real_tmux() {
    assert_eq!(Session::claude().prompt(AWKWARD_PROMPT).start_under_real_tmux().argv(), [AWKWARD_PROMPT]);
}

#[test]
fn hands_the_resume_prompt_to_claude_as_a_single_unmangled_argument_under_real_tmux() {
    assert_eq!(resumed().start_under_real_tmux().argv(), ["--continue", &resume_prompt()]);
}

#[test]
fn makes_the_resume_prompt_visible_to_hooks_running_inside_the_session_under_real_tmux() {
    assert_eq!(resumed().start_under_real_tmux().resume_prompt_env.unwrap(), resume_prompt());
}

#[test]
fn starts_claude_with_no_arguments_when_there_is_nothing_to_resume_or_replay_under_real_tmux() {
    assert!(Session::claude().start_under_real_tmux().argv().is_empty());
}
