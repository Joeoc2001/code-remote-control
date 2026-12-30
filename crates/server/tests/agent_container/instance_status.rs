use std::os::unix::fs::MetadataExt;

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use crc_protocol::InstanceState;
use serde_json::{Value, json};

use crate::support::{Finished, INSTANCE_STATES, MetadataServer, Sandbox, agent_hook, repo_file};

const ACTIVITY_REFRESH: Duration = Duration::milliseconds(60_000);
const LONG_AGO: &str = "2026-08-30T10:00:00.000Z";
const EXPECTED_STATES: &str = "expects one of working, waiting, awaiting-background, finished";

fn hook(sandbox: &Sandbox, args: &[&str]) -> Finished {
    agent_hook(&[&["instance-status"], args].concat(), &[sandbox.status_env()], "{}")
}

fn inode(sandbox: &Sandbox) -> Option<u64> {
    std::fs::metadata(sandbox.path("crc-instance-status.json")).ok().map(|file| file.ino())
}

fn writes(sandbox: &Sandbox, state: &str) -> bool {
    let before = inode(sandbox);
    sandbox.hook_status(state);
    inode(sandbox) != before
}

fn iso(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn parse(time: &Value) -> DateTime<Utc> {
    time.as_str().unwrap().parse().unwrap()
}

#[test]
fn writes_each_state_with_the_times_of_its_change_and_last_activity() {
    for state in INSTANCE_STATES {
        let sandbox = Sandbox::new();
        assert!(writes(&sandbox, state));

        let status = sandbox.status().unwrap();
        let updated_at = &status["updatedAt"];
        assert_eq!(iso(parse(updated_at)), updated_at.as_str().unwrap());
        assert_eq!(status, json!({ "state": state, "updatedAt": updated_at, "lastActivityAt": updated_at }));
    }
}

#[test]
fn rejects_any_other_state_including_the_booleans_of_the_old_schema() {
    let sandbox = Sandbox::new();
    for bad in [&["finished!"][..], &["true"], &["false"], &[], &["idle_prompt"]] {
        hook(&sandbox, bad).failed_with(EXPECTED_STATES);
    }
    assert_eq!(sandbox.status(), None);
}

#[test]
fn skips_the_write_when_the_stored_state_already_matches() {
    let sandbox = Sandbox::new();
    sandbox.hook_status("waiting");
    let before = sandbox.status();

    assert!(!writes(&sandbox, "waiting"));
    assert_eq!(sandbox.status(), before);
}

#[test]
fn refreshes_last_activity_at_but_keeps_updated_at_once_the_stored_activity_is_stale() {
    let sandbox = Sandbox::new();
    let before = Utc::now();
    let stale = iso(before - ACTIVITY_REFRESH - Duration::seconds(1));
    sandbox.write_status(&json!({ "state": "working", "updatedAt": LONG_AGO, "lastActivityAt": stale }));

    assert!(writes(&sandbox, "working"));

    let status = sandbox.status().unwrap();
    assert_eq!(status["state"], "working");
    assert_eq!(status["updatedAt"], LONG_AGO);
    assert!(parse(&status["lastActivityAt"]).timestamp_millis() >= before.timestamp_millis());
}

#[test]
fn skips_the_write_while_the_stored_activity_is_still_fresh() {
    let sandbox = Sandbox::new();
    let fresh = iso(Utc::now() - ACTIVITY_REFRESH + Duration::seconds(30));
    let stored = json!({ "state": "working", "updatedAt": LONG_AGO, "lastActivityAt": fresh });
    sandbox.write_status(&stored);

    assert!(!writes(&sandbox, "working"));
    assert_eq!(sandbox.status().unwrap(), stored);
}

#[test]
fn moves_updated_at_forward_when_the_state_changes() {
    let sandbox = Sandbox::new();
    sandbox.write_status(&json!({ "state": "awaiting-background", "updatedAt": LONG_AGO, "lastActivityAt": LONG_AGO }));

    assert!(writes(&sandbox, "working"));

    let status = sandbox.status().unwrap();
    assert_ne!(status["updatedAt"], LONG_AGO);
    assert_eq!(status["updatedAt"], status["lastActivityAt"]);
}

#[test]
fn rewrites_the_file_atomically_when_the_state_changes() {
    let sandbox = Sandbox::new();
    sandbox.hook_status("waiting");

    assert!(writes(&sandbox, "working"));
    assert_eq!(sandbox.status().unwrap()["state"], "working");
}

#[test]
fn repairs_a_corrupt_status_file_instead_of_skipping_the_write() {
    let sandbox = Sandbox::new();
    sandbox.write("crc-instance-status.json", "not json at all");

    assert!(writes(&sandbox, "working"));
    assert_eq!(sandbox.status().unwrap()["state"], "working");
}

#[test]
fn leaves_no_staging_file_behind() {
    let sandbox = Sandbox::new();
    sandbox.hook_status("working");
    sandbox.hook_status("finished");

    let files: Vec<_> = std::fs::read_dir(sandbox.root()).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(files, ["crc-instance-status.json"]);
}

#[test]
fn writes_the_state_named_on_the_command_line() {
    let sandbox = Sandbox::new();
    hook(&sandbox, &["waiting"]).succeeded();

    assert_eq!(sandbox.status().unwrap()["state"], "waiting");
}

#[test]
fn reads_the_whole_hook_payload_so_a_harness_still_writing_it_never_sees_a_closed_pipe() {
    let sandbox = Sandbox::new();
    let payload = "x".repeat(1_000_000);

    agent_hook(&["instance-status", "working"], &[sandbox.status_env()], &payload).succeeded();
}

#[test]
fn exits_non_zero_when_the_command_line_names_an_unknown_state() {
    let sandbox = Sandbox::new();
    hook(&sandbox, &["confused"]).failed_with(&format!("{EXPECTED_STATES}, got 'confused'"));

    assert_eq!(sandbox.status(), None);
}

#[test]
fn accepts_exactly_the_states_the_shared_type_declares() {
    for state in INSTANCE_STATES {
        let declared: InstanceState = serde_json::from_value(json!(state)).unwrap();
        match declared {
            InstanceState::Working
            | InstanceState::Waiting
            | InstanceState::AwaitingBackground
            | InstanceState::Finished => assert_eq!(serde_json::to_value(declared).unwrap(), state),
        }
    }
}

#[test]
fn the_metadata_server_accepts_every_state_the_hook_writes() {
    let sandbox = Sandbox::new();
    let server = MetadataServer::start(&sandbox);
    for state in INSTANCE_STATES {
        sandbox.hook_status(state);
        assert_eq!(server.instance_status().unwrap()["state"], state);
    }
}

#[test]
fn the_session_script_treats_only_the_finished_state_as_a_finished_task() {
    let script = repo_file("docker/start-agent-session.sh");

    assert!(script.contains(r#"grep -q '"state"[[:space:]]*:[[:space:]]*"finished"'"#));
}
