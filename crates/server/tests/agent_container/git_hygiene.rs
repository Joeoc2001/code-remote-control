use std::time::{Duration, Instant};

use chrono::{SecondsFormat, TimeDelta, Utc};
use serde_json::{Value, json};

use crate::support::Running;
use crate::support::git::{GitSandbox, Repo};
use crate::support::transcript::*;

const SHELL: &str = "bq17zaptz";
const MONITOR: &str = "bmd7gpnov";
const AGENT: &str = "agent-a1b";
const SHELLS_RUNNING: &str = "background shells are still running";

fn payload(transcript_path: &str) -> Value {
    json!({ "session_id": "s1", "transcript_path": transcript_path })
}

fn repeated(transcript_path: &str) -> Value {
    with(payload(transcript_path), "stop_hook_active", true)
}

fn agent_task(id: &str) -> Value {
    json!({ "id": id, "kind": "agent", "label": "Implement the fix" })
}

fn github_stub(bucket: &str, state: &str, before_checks: &str) -> String {
    let checks = json!([{ "bucket": bucket, "name": "ci", "state": state }]);
    format!(
        r#"#!/bin/bash
if [ "$1 $2" = "pr view" ]; then echo '{{"number":7,"url":"https://github.com/example/repo/pull/7","title":"Fix","state":"OPEN"}}'; exit 0; fi
if [ "$1 $2" = "pr checks" ]; then
  {before_checks}
  echo '{checks}'
  exit 0
fi
exit 0
"#
    )
}

struct LiveShell {
    _process: Running,
    entries: [Value; 2],
}

fn live_shell(sandbox: &GitSandbox, task_id: &str, command: &str, description: &str) -> LiveShell {
    let output = format!("{task_id}.output");
    LiveShell {
        _process: Running::holding_open(&sandbox.files.path(&output)),
        entries: [
            bash_tool_use(task_id, command, description),
            shell_launch(task_id, Some(&sandbox.files.text_path(&output))),
        ],
    }
}

fn dev_server(sandbox: &GitSandbox) -> LiveShell {
    live_shell(sandbox, SHELL, "npm run dev", "Serve the app")
}

fn dev_server_task() -> Value {
    json!({ "id": SHELL, "kind": "shell", "label": "Serve the app" })
}

fn watched_monitor(launched_ago: TimeDelta, timeout_ms: u64) -> [Value; 3] {
    let launched_at = (Utc::now() - launched_ago).to_rfc3339_opts(SecondsFormat::Millis, true);
    let input = json!({ "command": "tail -f build.log", "description": "Watch the build log", "timeout_ms": 600_000 });
    [
        tool_use(MONITOR, "Monitor", input),
        with(monitor_launch(MONITOR, timeout_ms, false), "timestamp", launched_at),
        monitor_event(MONITOR),
    ]
}

#[test]
fn reports_awaiting_background_while_a_background_agent_is_still_running() {
    let sandbox = GitSandbox::new(Repo::Pushed);
    let stop = sandbox.stop(&payload(&sandbox.write_transcript(&[agent_launch(AGENT)])));

    assert_eq!(stop.state(), "awaiting-background");
    assert!(stop.status["updatedAt"].is_string());
    assert_eq!(stop.decision, None);
}

#[test]
fn reports_a_dirty_worktree_while_a_background_agent_is_still_running_then_waits_on_the_agent() {
    let sandbox = GitSandbox::new(Repo::PushedAndDirty);
    let transcript = sandbox.write_transcript(&[agent_launch(AGENT)]);

    let first = sandbox.stop(&payload(&transcript));
    assert_eq!(first.state(), "working");
    first.blocked_over("uncommitted");
    first.mentions("end your turn again to wait for them");

    let repeat = sandbox.stop(&repeated(&transcript));
    assert_eq!(repeat.decision, None);
    assert_eq!(repeat.state(), "awaiting-background");
    assert_eq!(repeat.pending(), &json!([agent_task(AGENT)]));
}

#[test]
fn reports_finished_once_every_background_agent_has_notified() {
    let sandbox = GitSandbox::new(Repo::Pushed);
    let stop = sandbox.stop(&payload(&sandbox.write_transcript(&[agent_launch(AGENT), completed(AGENT)])));

    assert_eq!(stop.state(), "finished");
    assert_eq!(stop.decision, None);
}

#[test]
fn reports_finished_for_a_clean_pushed_worktree_with_no_background_work_at_all() {
    let sandbox = GitSandbox::new(Repo::Pushed);
    let prompt = json!({ "type": "user", "message": { "role": "user", "content": "do the thing" } });

    assert_eq!(sandbox.stop(&payload(&sandbox.write_transcript(&[prompt]))).state(), "finished");
}

#[test]
fn reports_finished_when_the_payload_carries_no_transcript_at_all() {
    assert_eq!(GitSandbox::new(Repo::Pushed).stop(&json!({ "session_id": "s1" })).state(), "finished");
}

#[test]
fn still_blocks_the_stop_and_reports_working_for_a_dirty_worktree_with_no_background_work() {
    let sandbox = GitSandbox::new(Repo::PushedAndDirty);
    let stop = sandbox.stop(&payload(&sandbox.write_transcript(&[completed(AGENT)])));

    assert_eq!(stop.state(), "working");
    stop.blocked_over("uncommitted");
}

#[test]
fn still_blocks_the_stop_and_reports_working_for_unpushed_commits_with_no_background_work() {
    let stop = GitSandbox::new(Repo::Local).stop(&json!({ "session_id": "s1" }));

    assert_eq!(stop.state(), "working");
    stop.blocked_over("unpushed");
}

#[test]
fn reports_finished_outside_a_git_worktree() {
    assert_eq!(GitSandbox::new(Repo::None).stop(&json!({ "session_id": "s1" })).state(), "finished");
}

#[test]
fn names_the_tasks_it_is_waiting_on_in_the_status_file() {
    let sandbox = GitSandbox::new(Repo::Pushed);
    let transcript = sandbox.write_transcript(&[agent_launch(AGENT), agent_launch("agent-c3d")]);

    let stop = sandbox.stop(&payload(&transcript));

    assert_eq!(stop.state(), "awaiting-background");
    assert_eq!(stop.decision, None);
    assert_eq!(stop.pending(), &json!([agent_task(AGENT), agent_task("agent-c3d")]));
}

#[test]
fn reports_awaiting_background_on_a_monitor_still_running_at_the_end_of_a_turn_without_challenging_it() {
    let sandbox = GitSandbox::new(Repo::Pushed);
    let transcript = sandbox.write_transcript(&watched_monitor(TimeDelta::zero(), 600_000));

    let stop = sandbox.stop(&payload(&transcript));

    assert_eq!(stop.decision, None);
    assert_eq!(stop.state(), "awaiting-background");
    assert_eq!(stop.pending(), &json!([{ "id": MONITOR, "kind": "monitor", "label": "Watch the build log" }]));
}

#[test]
fn reports_finished_once_a_monitors_source_has_ended() {
    let sandbox = GitSandbox::new(Repo::Pushed);
    let monitor = watched_monitor(TimeDelta::zero(), 600_000);
    let transcript = sandbox.write_transcript(&[&monitor[..], &[completed(MONITOR)]].concat());

    assert_eq!(sandbox.stop(&payload(&transcript)).state(), "finished");
}

#[test]
fn reports_finished_once_a_monitor_has_expired() {
    let sandbox = GitSandbox::new(Repo::Pushed);
    let transcript = sandbox.write_transcript(&watched_monitor(TimeDelta::seconds(61), 60_000));

    assert_eq!(sandbox.stop(&payload(&transcript)).state(), "finished");
}

#[test]
fn blocks_the_first_stop_while_a_background_shell_is_still_running_and_names_it() {
    let sandbox = GitSandbox::new(Repo::Pushed);
    let shell = live_shell(&sandbox, SHELL, "until test -f /tmp/done; do sleep 5; done", "Wait for the CI run");

    let stop = sandbox.stop(&payload(&sandbox.write_transcript(&shell.entries)));

    assert_eq!(stop.state(), "working");
    stop.blocked_over(SHELLS_RUNNING);
    stop.mentions("- bq17zaptz: until test -f /tmp/done; do sleep 5; done (Wait for the CI run)");
    stop.mentions("Stop each shell you are no longer waiting on");
    stop.mentions("end your turn again");
    assert!(!stop.reason().contains("TaskStop"));
}

#[test]
fn accepts_a_repeated_stop_with_the_same_shells_and_reports_awaiting_background_on_them() {
    let sandbox = GitSandbox::new(Repo::Pushed);
    let shell = dev_server(&sandbox);
    let transcript = sandbox.write_transcript(&shell.entries);

    sandbox.stop(&payload(&transcript)).blocked_over(SHELLS_RUNNING);
    let repeat = sandbox.stop(&repeated(&transcript));

    assert_eq!(repeat.decision, None);
    assert_eq!(repeat.state(), "awaiting-background");
    assert_eq!(repeat.pending(), &json!([dev_server_task()]));
}

#[test]
fn challenges_again_when_another_shell_is_left_running_after_the_first_challenge() {
    let sandbox = GitSandbox::new(Repo::Pushed);
    let first = dev_server(&sandbox);
    let second = live_shell(&sandbox, "bnew0000", "sleep infinity", "Wait forever");
    sandbox.stop(&payload(&sandbox.write_transcript(&first.entries)));

    let transcript = sandbox.write_transcript(&[&first.entries[..], &second.entries].concat());
    let repeat = sandbox.stop(&repeated(&transcript));

    repeat.blocked_over("- bq17zaptz: npm run dev (Serve the app)");
    repeat.mentions("- bnew0000: sleep infinity (Wait forever)");
}

#[test]
fn challenges_the_same_shells_again_at_the_end_of_a_later_turn() {
    let sandbox = GitSandbox::new(Repo::Pushed);
    let shell = dev_server(&sandbox);
    let transcript = sandbox.write_transcript(&shell.entries);
    sandbox.stop(&payload(&transcript));
    sandbox.stop(&repeated(&transcript));

    let next_turn = sandbox.stop(&payload(&transcript));

    next_turn.blocked_over(SHELLS_RUNNING);
    assert_eq!(next_turn.state(), "working");
}

#[test]
fn names_a_shell_by_its_command_alone_when_it_was_launched_without_a_description() {
    let sandbox = GitSandbox::new(Repo::Pushed);
    let shell = dev_server(&sandbox);
    let undescribed = tool_use(SHELL, "Bash", json!({ "command": "npm run dev", "run_in_background": true }));
    let transcript = sandbox.write_transcript(&[undescribed, shell.entries[1].clone()]);

    sandbox.stop(&payload(&transcript)).blocked_over("- bq17zaptz: npm run dev\n");
}

#[test]
fn challenges_only_the_shells_when_shells_and_agents_are_both_pending_then_waits_on_both() {
    let sandbox = GitSandbox::new(Repo::Pushed);
    let shell = dev_server(&sandbox);
    let transcript = sandbox.write_transcript(&[&shell.entries[..], &[agent_launch(AGENT)]].concat());

    let first = sandbox.stop(&payload(&transcript));
    first.blocked_over(SHELL);
    assert!(!first.reason().contains(AGENT));

    let repeat = sandbox.stop(&repeated(&transcript));
    assert_eq!(repeat.decision, None);
    assert_eq!(repeat.pending(), &json!([dev_server_task(), agent_task(AGENT)]));
}

#[test]
fn reports_a_dirty_worktree_first_then_challenges_the_shells_then_waits_on_them() {
    let sandbox = GitSandbox::new(Repo::PushedAndDirty);
    let shell = dev_server(&sandbox);
    let transcript = sandbox.write_transcript(&shell.entries);

    sandbox.stop(&payload(&transcript)).blocked_over("uncommitted");
    sandbox.stop(&repeated(&transcript)).blocked_over(SHELLS_RUNNING);
    let third = sandbox.stop(&repeated(&transcript));

    assert_eq!(third.decision, None);
    assert_eq!(third.state(), "awaiting-background");
}

#[test]
fn remembers_the_ci_watched_commit_across_a_shell_challenge() {
    let sandbox = GitSandbox::new(Repo::Pushed);
    let head = sandbox.git(&["rev-parse", "HEAD"]);
    sandbox.files.write("crc-git-hygiene-s1.json", json!({ "watchedHead": head }).to_string());
    let shell = dev_server(&sandbox);

    sandbox.stop(&payload(&sandbox.write_transcript(&shell.entries))).blocked_over(SHELLS_RUNNING);

    let fingerprint: Value = serde_json::from_str(&sandbox.files.read("crc-git-hygiene-s1.json").unwrap()).unwrap();
    assert_eq!(fingerprint["watchedHead"], head);
}

#[test]
fn reports_finished_once_the_commands_process_is_gone_even_without_a_notification() {
    let sandbox = GitSandbox::new(Repo::Pushed);
    let LiveShell { _process, entries } = dev_server(&sandbox);
    drop(_process);

    assert_eq!(sandbox.stop(&payload(&sandbox.write_transcript(&entries))).state(), "finished");
}

#[test]
fn reports_finished_after_the_agent_stopped_the_command_with_task_stop() {
    let sandbox = GitSandbox::new(Repo::Pushed);
    let shell = dev_server(&sandbox);
    let stopped = [&shell.entries[..], &[task_stop(json!({ "task_id": SHELL }))]].concat();

    assert_eq!(sandbox.stop(&payload(&sandbox.write_transcript(&stopped))).state(), "finished");
}

#[test]
fn still_nags_about_a_dirty_worktree_once_the_stuck_command_no_longer_counts() {
    let sandbox = GitSandbox::new(Repo::PushedAndDirty);
    let never_written = sandbox.files.text_path("bq17zaptz.output");
    let transcript = sandbox.write_transcript(&[shell_launch(SHELL, Some(&never_written))]);

    let stop = sandbox.stop(&payload(&transcript));

    assert_eq!(stop.state(), "working");
    stop.blocked_over("uncommitted");
}

fn state_with_agent_launched_at(timestamp: &str) -> String {
    let sandbox = GitSandbox::new(Repo::Pushed);
    sandbox.files.write("crc-session-started-at", "2026-09-07T10:05:00Z\n");
    let transcript = sandbox.write_transcript(&[with(agent_launch(AGENT), "timestamp", timestamp)]);
    sandbox.stop(&payload(&transcript)).state().to_string()
}

#[test]
fn ignores_background_work_launched_by_a_claude_process_that_predates_this_session() {
    assert_eq!(state_with_agent_launched_at("2026-09-07T10:00:00.000Z"), "finished");
}

#[test]
fn keeps_waiting_on_background_work_launched_after_this_session_started() {
    assert_eq!(state_with_agent_launched_at("2026-09-07T10:05:02.000Z"), "awaiting-background");
}

#[test]
fn reports_working_before_it_starts_polling_replacing_a_stale_awaiting_background() {
    let sandbox = GitSandbox::new(Repo::Pushed);
    let snapshot = sandbox.files.text_path("status-during-checks.json");
    let take_snapshot = format!(r#"cat "$CRC_INSTANCE_STATUS_PATH" > "{snapshot}""#);
    sandbox.stub("gh", &github_stub("pass", "SUCCESS", &take_snapshot));
    let stale = json!([{ "id": SHELL, "kind": "shell", "label": "Wait" }]);
    sandbox.files.write_status(
        &json!({ "state": "awaiting-background", "pendingTasks": stale, "updatedAt": "2026-09-07T10:00:00.000Z" }),
    );

    let stop = sandbox.stop_with(&json!({ "session_id": "s1" }), &[], &[("CRC_CI_WATCH_TIMEOUT_MS", "5000")]);

    let during: Value = serde_json::from_str(&sandbox.files.read("status-during-checks.json").unwrap()).unwrap();
    assert_eq!(during["state"], "working");
    assert_eq!(stop.state(), "finished");
    assert_eq!(stop.decision, None);
}

#[test]
fn gives_up_at_the_watch_deadline_rather_than_sleeping_a_whole_poll_interval_past_it() {
    let sandbox = GitSandbox::new(Repo::Pushed);
    sandbox.stub("gh", &github_stub("pending", "IN_PROGRESS", ":"));

    let started_at = Instant::now();
    let stop = sandbox.stop_with(&json!({ "session_id": "s1" }), &[], &[("CRC_CI_WATCH_TIMEOUT_MS", "1500")]);

    assert!(started_at.elapsed() < Duration::from_secs(15), "the hook overran its watch deadline");
    assert_eq!(stop.state(), "finished");
}

#[test]
fn blocks_the_stop_and_reports_working_when_the_checks_fail() {
    let sandbox = GitSandbox::new(Repo::Pushed);
    sandbox.stub("gh", &github_stub("fail", "FAILURE", ":"));

    let stop = sandbox.stop_with(&json!({ "session_id": "s1" }), &[], &[("CRC_CI_WATCH_TIMEOUT_MS", "5000")]);

    assert_eq!(stop.state(), "working");
    stop.blocked_over("PR checks finished with failures");
}
