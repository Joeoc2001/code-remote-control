use std::fs::File;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::json;

use super::*;

const OUTPUT_FILE: &str = "/tmp/claude-0/-workspace/s1/tasks/bq17zaptz.output";

fn transcript(entries: &[Value]) -> String {
    entries.iter().map(|entry| format!("{entry}\n")).collect()
}

fn pending(entries: &[Value]) -> Vec<BackgroundTask> {
    pending_background_tasks(&transcript(entries), None).unwrap()
}

fn failure(entries: &[Value]) -> String {
    format!("{:#}", pending_background_tasks(&transcript(entries), None).unwrap_err())
}

fn tool_use(id: &str, name: &str, input: Value) -> Value {
    json!({
        "type": "assistant",
        "message": { "role": "assistant", "content": [{ "type": "tool_use", "id": id, "name": name, "input": input }] },
    })
}

fn launched(id: &str, content: &str, result: Value) -> Value {
    json!({
        "type": "user",
        "message": {
            "role": "user",
            "content": [{ "tool_use_id": format!("toolu_{id}"), "type": "tool_result", "content": content }],
        },
        "toolUseResult": result,
    })
}

fn bash_launch(id: &str, output_file: Option<&str>) -> Value {
    let note = output_file.map_or(String::new(), |file| {
        format!(" Output is being written to: {file}. You will be notified when it completes.")
    });
    launched(
        id,
        &format!("Command running in background with ID: {id}.{note}"),
        json!({ "stdout": "", "stderr": "", "interrupted": false, "isImage": false, "backgroundTaskId": id }),
    )
}

fn agent_launch(id: &str) -> Value {
    launched(
        id,
        "launched",
        json!({ "status": "async_launched", "isAsync": true, "agentId": id, "description": "Investigate auth bug" }),
    )
}

fn remote_launch(id: &str) -> Value {
    launched(id, "launched", json!({ "status": "remote_launched", "taskId": id, "description": "Remote work" }))
}

fn monitor_launch(id: &str, persistent: bool, timestamp: Option<&str>) -> Value {
    let mut entry =
        launched(id, "Monitor started", json!({ "taskId": id, "timeoutMs": 60000, "persistent": persistent }));
    if let Some(timestamp) = timestamp {
        entry["timestamp"] = timestamp.into();
    }
    entry
}

fn task(id: &str, kind: PendingTaskKind, label: &str) -> BackgroundTask {
    BackgroundTask { id: id.into(), kind, label: label.into(), command: None, output_file: None, expires_at: None }
}

fn hold_open(file: &Path) -> Child {
    let output = File::create(file).unwrap();
    Command::new("sleep").arg("60").stdin(Stdio::null()).stdout(output).stderr(Stdio::null()).spawn().unwrap()
}

fn release(mut child: Child) {
    child.kill().unwrap();
    child.wait().unwrap();
}

fn is_eventually_held(file: &Path) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if is_held_open_by_any_process(file).unwrap() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

#[test]
fn records_the_output_file_named_in_a_background_bash_launch() {
    let tasks = pending(&[bash_launch("bq17zaptz", Some(OUTPUT_FILE))]);
    assert_eq!(tasks[0].output_file.as_deref(), Some(OUTPUT_FILE));

    let mut structured = bash_launch("bq17zaptz", None);
    structured["message"]["content"][0]["content"] =
        json!([{ "type": "text", "text": format!("Output is being written to: {OUTPUT_FILE}.") }]);
    assert_eq!(pending(&[structured])[0].output_file.as_deref(), Some(OUTPUT_FILE));
}

#[test]
fn reads_an_output_file_name_as_the_old_pattern_did() {
    let named = |rest: &str| named_output_file(&format!("ID: 1. Output is being written to: {rest}"));
    assert_eq!(named("/a.output").as_deref(), Some("/a.output"));
    assert_eq!(named("/a.outputs/b.output\nnext").as_deref(), Some("/a.outputs/b.output"));
    assert_eq!(named("/a.output.output").as_deref(), Some("/a.output"));
    assert_eq!(named(".output"), None);
    assert_eq!(named("/a b.output"), None);
}

#[test]
fn records_no_output_file_for_launches_that_do_not_name_one() {
    let tasks = pending(&[bash_launch("bq17zaptz", None), agent_launch("agent-a1b"), remote_launch("remote-7")]);
    assert_eq!(tasks.len(), 3);
    assert!(tasks.iter().all(|task| task.output_file.is_none()));
}

#[test]
fn labels_a_background_shell_with_the_description_and_command_of_the_bash_call_that_launched_it() {
    let input = json!({ "command": "gh pr checks 7", "description": "Wait for the PR checks to pass" });
    let tasks = pending(&[tool_use("toolu_bq17zaptz", "Bash", input), bash_launch("bq17zaptz", Some(OUTPUT_FILE))]);
    let expected = BackgroundTask {
        command: Some("gh pr checks 7".into()),
        output_file: Some(OUTPUT_FILE.into()),
        ..task("bq17zaptz", PendingTaskKind::Shell, "Wait for the PR checks to pass")
    };
    assert_eq!(tasks, [expected]);
}

#[test]
fn labels_a_background_shell_launched_without_a_description_by_its_command() {
    let input = json!({ "command": "npm run dev", "run_in_background": true });
    let tasks = pending(&[tool_use("toolu_bq17zaptz", "Bash", input), bash_launch("bq17zaptz", None)]);
    let expected = BackgroundTask {
        command: Some("npm run dev".into()),
        ..task("bq17zaptz", PendingTaskKind::Shell, "npm run dev")
    };
    assert_eq!(tasks, [expected]);
}

#[test]
fn falls_back_to_the_task_id_when_the_launching_call_is_not_in_the_transcript() {
    assert_eq!(pending(&[bash_launch("bq17zaptz", None)]), [task("bq17zaptz", PendingTaskKind::Shell, "bq17zaptz")]);
}

#[test]
fn labels_a_background_agent_with_the_description_of_the_agent_call_that_launched_it() {
    let input = json!({ "description": "Review the diff", "prompt": "..." });
    let tasks = pending(&[tool_use("toolu_agent-a1b", "Agent", input), agent_launch("agent-a1b")]);
    assert_eq!(tasks, [task("agent-a1b", PendingTaskKind::Agent, "Review the diff")]);
}

#[test]
fn labels_a_remote_agent_from_its_launch_result() {
    assert_eq!(pending(&[remote_launch("remote-7")]), [task("remote-7", PendingTaskKind::Remote, "Remote work")]);
}

#[test]
fn labels_a_monitor_with_the_description_and_command_of_the_monitor_call_that_started_it() {
    let input = json!({ "command": "tail -f build.log", "description": "Watch the build log", "timeout_ms": 60000 });
    let launch = monitor_launch("bmd7gpnov", false, Some("2026-12-22T10:00:00.000Z"));
    let expected = BackgroundTask {
        command: Some("tail -f build.log".into()),
        expires_at: Some(parse_ms("2026-12-22T10:01:00.000Z").unwrap()),
        ..task("bmd7gpnov", PendingTaskKind::Monitor, "Watch the build log")
    };
    assert_eq!(pending(&[tool_use("toolu_bmd7gpnov", "Monitor", input), launch]), [expected]);
}

#[test]
fn records_no_command_for_a_monitor_that_watches_a_websocket() {
    let input = json!({ "ws": "ws://localhost:8080/events", "description": "Watch deploy events" });
    let tasks = pending(&[tool_use("toolu_bmd7gpnov", "Monitor", input), monitor_launch("bmd7gpnov", false, None)]);
    assert_eq!(tasks, [task("bmd7gpnov", PendingTaskKind::Monitor, "Watch deploy events")]);
}

#[test]
fn gives_a_persistent_monitor_no_deadline() {
    let tasks = pending(&[monitor_launch("bmd7gpnov", true, Some("2026-12-22T10:00:00.000Z"))]);
    assert_eq!(tasks[0].expires_at, None);
}

#[test]
fn gives_a_monitor_launch_with_no_timestamp_no_deadline() {
    assert_eq!(pending(&[monitor_launch("bmd7gpnov", false, None)])[0].expires_at, None);
}

#[test]
fn fails_loudly_on_a_monitor_launch_whose_timestamp_is_not_a_time() {
    let error = failure(&[monitor_launch("bmd7gpnov", false, Some("soon"))]);
    assert_eq!(error, "transcript line 1: invalid monitor launch timestamp 'soon'");
}

#[test]
fn does_not_mistake_a_remote_agent_launch_which_also_carries_a_task_id_for_a_monitor() {
    let mut launch = remote_launch("remote-7");
    launch["toolUseResult"]["timeoutMs"] = 60000.into();
    assert_eq!(pending(&[launch]), [task("remote-7", PendingTaskKind::Remote, "Remote work")]);
}

#[test]
fn fails_loudly_on_a_malformed_known_record() {
    let mut nameless_agent = agent_launch("agent-a1b");
    nameless_agent["toolUseResult"].as_object_mut().unwrap().remove("agentId");
    let mut numbered_shell = bash_launch("bq17zaptz", None);
    numbered_shell["toolUseResult"]["backgroundTaskId"] = 7.into();
    let anonymous_call = json!({ "type": "assistant", "message": { "content": [{ "type": "tool_use" }] } });

    for (entry, expected) in [
        (json!({ "type": "user" }), "malformed User record: missing field `message`"),
        (anonymous_call, "malformed Assistant record"),
        (json!({ "type": "user", "timestamp": 7 }), "malformed User record: timestamp is 7"),
        (nameless_agent, "malformed background task launch: missing field `agentId`"),
        (numbered_shell, "malformed background task launch: invalid type"),
    ] {
        let error = failure(&[bash_launch("ok", None), entry]);
        assert!(error.starts_with(&format!("transcript line 2: {expected}")), "{error}");
    }
}

#[test]
fn ignores_record_types_it_does_not_know_and_records_without_a_type() {
    let tasks = pending(&[
        json!({ "type": "api-request-blob", "message": 7, "timestamp": 7 }),
        json!({ "message": 7 }),
        json!([1]),
        agent_launch("agent-a1b"),
    ]);
    assert_eq!(tasks.len(), 1);
}

#[test]
fn does_not_track_an_async_launch_that_names_a_task_instead_of_an_agent() {
    let workflow = launched("w1", "launched", json!({ "status": "async_launched", "taskId": "w1" }));
    assert_eq!(pending(&[workflow]), []);
}

#[test]
fn sees_a_file_a_running_process_writes_to_until_that_process_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("task.output");
    let child = hold_open(&file);
    assert!(is_eventually_held(&file));
    let link = dir.path().join("link.output");
    std::os::unix::fs::symlink(&file, &link).unwrap();
    assert!(is_held_open_by_any_process(&link).unwrap());

    release(child);
    assert!(!is_held_open_by_any_process(&file).unwrap());
}

#[test]
fn does_not_see_a_file_nobody_holds_open_whether_or_not_it_exists() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("task.output");
    assert!(!is_held_open_by_any_process(&file).unwrap());

    std::fs::write(&file, "done\n").unwrap();
    assert!(!is_held_open_by_any_process(&file).unwrap());
}

#[test]
fn reads_the_marker_the_session_script_writes_under_the_run_directory() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("crc-session-started-at"), "2026-09-07T10:05:00Z\n").unwrap();
    let expected = parse_ms("2026-09-07T10:05:00Z").unwrap();
    assert_eq!(read_session_started_at(dir.path()).unwrap(), Some(expected));
}

#[test]
fn defaults_to_run_when_no_run_directory_is_configured() {
    let marker = Path::new(super::super::DEFAULT_RUN_DIR).join(SESSION_STARTED_AT_FILE);
    assert_eq!(marker, Path::new("/run/crc-session-started-at"));
}

#[test]
fn reports_no_session_start_when_the_marker_is_missing() {
    assert_eq!(read_session_started_at(tempfile::tempdir().unwrap().path()).unwrap(), None);
}

#[test]
fn fails_loudly_when_the_marker_is_not_a_timestamp() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("crc-session-started-at"), "garbage").unwrap();
    let error = read_session_started_at(dir.path()).unwrap_err().to_string();
    assert!(error.ends_with("does not hold a timestamp: 'garbage'"), "{error}");
}

#[test]
fn clears_a_labelled_shell_through_the_queue_operation_and_queued_command_entries_of_its_notification() {
    let text = "<task-notification>\n<task-id>bq17zaptz</task-id>\n<status>completed</status>\n</task-notification>";
    let queued = json!({ "type": "queue-operation", "operation": "enqueue", "content": text });
    let delivered = json!({ "type": "attachment", "attachment": { "type": "queued_command", "prompt": text } });
    let call = tool_use("toolu_bq17zaptz", "Bash", json!({ "command": "npm test", "description": "Run the tests" }));
    let launch = bash_launch("bq17zaptz", Some(OUTPUT_FILE));

    assert_eq!(pending(&[call.clone(), launch.clone()]).len(), 1);
    for ending in [queued, delivered] {
        assert_eq!(pending(&[call.clone(), launch.clone(), ending]), []);
    }
}
