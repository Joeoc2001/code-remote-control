use chrono::{Duration, SecondsFormat, Utc};
use serde_json::{Value, json};

use crate::support::transcript::*;
use crate::support::{Running, Sandbox, agent_hook};

const SHELL: &str = "bq17zaptz";
const MONITOR: &str = "bmd7gpnov";
const AGENT: &str = "agent-a1b";

fn try_read_pending(transcript_path: Option<&str>, since: Option<&str>) -> Result<Vec<Value>, String> {
    let sandbox = Sandbox::new();
    std::fs::create_dir(sandbox.path("workspace")).unwrap();
    if let Some(since) = since {
        sandbox.write("crc-session-started-at", format!("{since}\n"));
    }
    let mut payload = json!({ "session_id": "s1", "stop_hook_active": true });
    if let Some(path) = transcript_path {
        payload["transcript_path"] = path.into();
    }
    let env = [
        ("HOME", sandbox.text_path("")),
        ("CRC_WORKSPACE_DIR", sandbox.text_path("workspace")),
        ("CRC_RUN_DIR", sandbox.text_path("")),
        sandbox.status_env(),
    ];
    let stop = || {
        let result = agent_hook(&["git-hygiene"], &env, &payload.to_string());
        if result.status == 0 { Ok(result.stdout) } else { Err(result.stderr) }
    };
    let challenge = stop()?;
    if !challenge.is_empty() {
        assert_eq!(stop()?, "", "crc-agent challenged the same shells twice: {challenge}");
    }
    let pending = sandbox.status().unwrap()["pendingTasks"].take();
    Ok(if pending.is_null() { Vec::new() } else { pending.as_array().unwrap().clone() })
}

fn ids(tasks: Vec<Value>) -> Vec<String> {
    tasks.iter().map(|task| task["id"].as_str().unwrap().to_string()).collect()
}

fn read_ids(transcript_path: Option<&str>) -> Vec<String> {
    ids(try_read_pending(transcript_path, None).unwrap())
}

fn try_pending_in(text: &str, since: Option<&str>) -> Result<Vec<Value>, String> {
    let sandbox = Sandbox::new();
    sandbox.write("session.jsonl", text);
    try_read_pending(Some(&sandbox.text_path("session.jsonl")), since)
}

fn pending(entries: &[Value]) -> Vec<String> {
    ids(try_pending_in(&transcript(entries), None).unwrap())
}

fn pending_since(entries: &[Value], since: &str) -> Vec<String> {
    ids(try_pending_in(&transcript(entries), Some(since)).unwrap())
}

fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}

fn shell() -> Value {
    shell_launch(SHELL, None)
}

fn monitor() -> Value {
    monitor_launch(MONITOR, 60_000, false)
}

fn quoted(text: &str) -> Value {
    tool_result("read", text, json!({ "stdout": text, "stderr": "", "interrupted": false, "isImage": false }))
}

fn milliseconds_ago(milliseconds: i64) -> String {
    (Utc::now() - Duration::milliseconds(milliseconds)).to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[test]
fn reports_nothing_for_a_transcript_without_background_work() {
    let foreground =
        tool_result("fg", "ok", json!({ "stdout": "ok", "stderr": "", "interrupted": false, "isImage": false }));

    assert!(pending(&[foreground]).is_empty());
}

#[test]
fn reports_a_background_bash_command_that_has_not_notified_yet() {
    assert_eq!(pending(&[shell()]), [SHELL]);
}

#[test]
fn clears_a_background_bash_command_once_its_queued_notification_lands() {
    assert!(pending(&[shell(), completed(SHELL)]).is_empty());
}

#[test]
fn clears_a_background_task_from_the_notification_delivered_to_the_agent() {
    assert!(pending(&[shell(), delivered(&notification_text(SHELL, "completed"))]).is_empty());
}

#[test]
fn clears_a_background_task_from_a_notification_delivered_as_user_message_text() {
    assert!(pending(&[shell(), as_user_text(&notification_text(SHELL, "completed"))]).is_empty());
}

#[test]
fn reports_a_background_subagent_that_has_not_notified_yet() {
    assert_eq!(pending(&[agent_launch(AGENT)]), [AGENT]);
}

#[test]
fn clears_a_background_subagent_on_any_terminal_notification_status() {
    for status in ["completed", "failed", "killed", "blocked"] {
        let remaining = pending(&[agent_launch(AGENT), queued(&notification_text(AGENT, status))]);

        assert!(remaining.is_empty(), "status {status} should clear the task");
    }
}

#[test]
fn reports_a_remotely_launched_agent_that_has_not_notified_yet() {
    let launch = tool_result(
        "remote-7",
        "launched",
        json!({
            "status": "remote_launched",
            "taskId": "remote-7",
            "sessionUrl": "https://claude.ai/code/session",
            "description": "Remote work",
        }),
    );

    assert_eq!(pending(&[launch]), ["remote-7"]);
}

#[test]
fn tracks_several_background_tasks_independently() {
    let remaining = pending(&[shell(), agent_launch(AGENT), agent_launch("agent-c3d"), completed(AGENT)]);

    assert_eq!(sorted(remaining), ["agent-c3d", SHELL]);
}

#[test]
fn reports_a_task_relaunched_under_the_same_id_after_its_earlier_notification() {
    assert_eq!(pending(&[agent_launch(AGENT), completed(AGENT), agent_launch(AGENT)]), [AGENT]);
}

#[test]
fn ignores_a_notification_for_a_task_that_was_never_launched() {
    assert!(pending(&[completed("agent-zzz")]).is_empty());
}

#[test]
fn skips_blank_and_half_written_lines_instead_of_failing() {
    let text = format!("{}\n\n{{\"type\":\"user\",\"message\":{{\"rol", shell());

    assert_eq!(ids(try_pending_in(&text, None).unwrap()), [SHELL]);
}

#[test]
fn is_not_fooled_by_a_tool_result_quoting_notification_xml_for_a_pending_task() {
    assert_eq!(pending(&[agent_launch(AGENT), quoted(&notification_text(AGENT, "completed"))]), [AGENT]);
}

#[test]
fn is_not_fooled_by_the_agent_writing_notification_xml_into_a_file() {
    let input = json!({ "file_path": "/workspace/fixture.md", "content": notification_text(AGENT, "completed") });

    assert_eq!(pending(&[agent_launch(AGENT), tool_use("write", "Write", input)]), [AGENT]);
}

#[test]
fn is_not_fooled_by_transcript_prose_that_merely_mentions_a_task_id() {
    let prose = assistant(json!({ "type": "text", "text": "Task bq17zaptz completed, I think." }));

    assert_eq!(pending(&[shell(), prose]), [SHELL]);
}

#[test]
fn treats_a_task_stop_call_as_terminal_for_a_bash_task_that_never_notifies() {
    assert!(pending(&[shell(), task_stop(json!({ "task_id": SHELL }))]).is_empty());
}

#[test]
fn accepts_the_deprecated_shell_id_spelling_of_a_task_stop_call() {
    assert!(pending(&[shell(), task_stop(json!({ "shell_id": SHELL }))]).is_empty());
}

#[test]
fn only_clears_the_task_the_task_stop_call_names() {
    assert_eq!(pending(&[shell(), agent_launch(AGENT), task_stop(json!({ "task_id": AGENT }))]), [SHELL]);
}

#[test]
fn reports_a_task_relaunched_under_the_same_id_after_it_was_stopped() {
    assert_eq!(pending(&[shell(), task_stop(json!({ "task_id": SHELL })), shell()]), [SHELL]);
}

#[test]
fn ignores_a_task_stop_that_appears_in_a_tool_result_rather_than_a_tool_call() {
    let quoted = quoted(&json!({ "name": "TaskStop", "input": { "task_id": SHELL } }).to_string());

    assert_eq!(pending(&[shell(), quoted]), [SHELL]);
}

#[test]
fn reports_a_monitor_that_has_been_started() {
    assert_eq!(pending(&[monitor()]), [MONITOR]);
}

#[test]
fn keeps_a_monitor_pending_through_the_event_notifications_it_streams() {
    let first = monitor_event_text(MONITOR, "first");
    let second = monitor_event_text(MONITOR, "second");

    assert_eq!(pending(&[monitor(), queued(&first), delivered(&first), queued(&second)]), [MONITOR]);
}

#[test]
fn keeps_a_monitor_pending_through_an_event_line_that_contains_a_status_tag() {
    let event = monitor_event_text(MONITOR, "<status>healthy</status>");

    assert_eq!(pending(&[monitor(), queued(&event), delivered(&event)]), [MONITOR]);
}

#[test]
fn clears_a_monitor_once_the_notification_that_its_source_ended_lands() {
    let ended = notification_text(MONITOR, "completed");
    for notification in [queued(&ended), delivered(&ended), as_user_text(&ended)] {
        let remaining = pending(&[monitor(), monitor_event(MONITOR), notification.clone()]);

        assert!(remaining.is_empty(), "{notification} should clear the monitor");
    }
}

#[test]
fn clears_a_monitor_stopped_with_task_stop() {
    assert!(pending(&[monitor(), monitor_event(MONITOR), task_stop(json!({ "task_id": MONITOR }))]).is_empty());
}

#[test]
fn does_not_let_a_monitor_disturb_a_pending_shell_or_a_shell_disturb_a_monitor() {
    assert_eq!(sorted(pending(&[monitor(), shell(), monitor_event(MONITOR)])), [MONITOR, SHELL]);
    assert_eq!(pending(&[monitor(), shell(), completed(MONITOR)]), [SHELL]);
    assert_eq!(pending(&[monitor(), shell(), completed(SHELL)]), [MONITOR]);
}

#[test]
fn still_clears_a_shell_on_a_notification_that_carries_no_status() {
    assert!(pending(&[shell(), monitor_event(SHELL)]).is_empty());
}

#[test]
fn drops_launches_that_predate_the_current_session() {
    let entries = [
        with(shell_launch("old-bash", None), "timestamp", "2026-09-07T10:00:00.000Z"),
        with(agent_launch("old-agent"), "timestamp", "2026-09-07T10:00:01.000Z"),
        with(shell_launch("new-bash", None), "timestamp", "2026-09-07T10:05:00.500Z"),
    ];

    assert_eq!(pending_since(&entries, "2026-09-07T10:05:00Z"), ["new-bash"]);
}

#[test]
fn keeps_every_launch_when_no_session_start_is_known() {
    let launch = with(shell_launch("old-bash", None), "timestamp", "2026-09-07T10:00:00.000Z");

    assert_eq!(pending(&[launch]), ["old-bash"]);
}

#[test]
fn keeps_launches_whose_entries_carry_no_timestamp() {
    assert_eq!(pending_since(&[shell()], "2026-09-07T10:05:00Z"), [SHELL]);
}

#[test]
fn fails_loudly_on_a_session_start_that_is_not_a_timestamp() {
    let error = try_pending_in("", Some("yesterday")).unwrap_err();

    assert!(error.contains("does not hold a timestamp: 'yesterday'"), "{error}");
}

#[test]
fn falls_back_to_the_description_in_the_launch_result_for_an_agent() {
    let tasks = try_pending_in(&transcript(&[agent_launch(AGENT)]), None).unwrap();

    assert_eq!(tasks, [json!({ "id": AGENT, "kind": "agent", "label": "Implement the fix" })]);
}

#[test]
fn keeps_shells_and_agents_apart_when_both_are_pending() {
    let entries = [
        bash_tool_use(SHELL, "sleep infinity", "Wait forever"),
        shell(),
        tool_use(AGENT, "Agent", json!({ "description": "Review the diff", "prompt": "..." })),
        agent_launch(AGENT),
    ];

    assert_eq!(
        try_pending_in(&transcript(&entries), None).unwrap(),
        [
            json!({ "id": SHELL, "kind": "shell", "label": "Wait forever" }),
            json!({ "id": AGENT, "kind": "agent", "label": "Review the diff" }),
        ]
    );
}

#[test]
fn reports_a_background_bash_command_while_its_process_still_writes_to_the_output_file() {
    let sandbox = Sandbox::new();
    let _running = Running::holding_open(&sandbox.path("shell.output"));

    assert_eq!(pending(&[shell_launch(SHELL, Some(&sandbox.text_path("shell.output")))]), [SHELL]);
}

#[test]
fn drops_a_background_bash_command_whose_process_is_gone_even_though_it_never_notified() {
    let sandbox = Sandbox::new();
    drop(Running::holding_open(&sandbox.path("shell.output")));
    let launch = shell_launch(SHELL, Some(&sandbox.text_path("shell.output")));

    assert_eq!(pending(&[launch, agent_launch(AGENT)]), [AGENT]);
}

#[test]
fn keeps_a_monitor_whose_deadline_has_not_passed() {
    let launch = with(monitor_launch(MONITOR, 600_000, false), "timestamp", milliseconds_ago(0));

    assert_eq!(pending(&[launch]), [MONITOR]);
}

#[test]
fn drops_a_monitor_whose_deadline_has_passed_even_though_it_never_notified() {
    let launch = with(monitor_launch(MONITOR, 60_000, false), "timestamp", milliseconds_ago(61_000));

    assert_eq!(pending(&[launch, agent_launch(AGENT)]), [AGENT]);
}

#[test]
fn keeps_a_persistent_monitor_long_past_its_timeout() {
    let launch = with(monitor_launch(MONITOR, 60_000, true), "timestamp", milliseconds_ago(3_600_000));

    assert_eq!(pending(&[launch]), [MONITOR]);
}

#[test]
fn reports_nothing_when_the_hook_payload_carries_no_transcript_path() {
    assert!(read_ids(None).is_empty());
    assert!(read_ids(Some("")).is_empty());
}

#[test]
fn reports_nothing_when_the_transcript_file_does_not_exist() {
    assert!(read_ids(Some(&Sandbox::new().text_path("missing.jsonl"))).is_empty());
}

#[test]
fn fails_loudly_when_the_transcript_path_cannot_be_read() {
    let error = try_read_pending(Some(&Sandbox::new().text_path("")), None).unwrap_err();

    assert!(error.contains("Is a directory"), "{error}");
}
