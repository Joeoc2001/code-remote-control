use chrono::TimeDelta;
use crc_protocol::time::{from_ms, iso, parse_iso, parse_ms};
use crc_protocol::{
    ContainerCodeStatus, FinishedObservation, InstanceState, InstanceStatus, PendingTask, PendingTaskKind,
    RepoReviewRequest, ReviewRequestCiState, Task, TaskAttempt, TaskPhase, TaskStep,
};

use crate::tasks::scheduler::{ATTEMPT_MAX_LIFETIME_MS, MAX_CONSECUTIVE_ERRORS, STALL_POKE_INTERVAL_MS};
use crate::testing::fakes::{Harness, Op};
use crate::testing::fixtures::{
    CONTAINER_ID, NOW, RECENT_START, active_task, code_status, instance_status, linked_ref, review_request,
};

use super::agent_world::{
    HarnessViews, agent_reporting, error_of, finished_agent, host_agent, implementing_task, minutes_ago, only_attempt,
    opened_pr, report_code, report_status, unreachable_agent,
};

fn failed_ci() -> RepoReviewRequest {
    RepoReviewRequest { ci_state: ReviewRequestCiState::Failed, ..review_request() }
}

fn assert_left_running(harness: &Harness) {
    let task = harness.only_task();
    assert!(harness.removed().is_empty());
    assert_eq!(task.active_container_id.as_deref(), Some(CONTAINER_ID));
    assert_eq!(task.phase, TaskPhase::AgentRunning);
}

fn assert_held(harness: &Harness) {
    let task = harness.only_task();
    assert!(harness.removed().is_empty());
    assert_eq!(task.active_container_id.as_deref(), Some(CONTAINER_ID));
    assert_eq!(task.phase, TaskPhase::Failed);
}

#[tokio::test]
async fn leaves_a_still_working_agent_alone() {
    let harness = agent_reporting(active_task(), instance_status(InstanceState::Working, Some(RECENT_START)));
    harness.tick().await;
    assert!(harness.created_steps().is_empty());
    assert_left_running(&harness);
}

#[tokio::test]
async fn leaves_an_agent_that_is_waiting_on_the_user_alone() {
    let harness = agent_reporting(active_task(), instance_status(InstanceState::Waiting, Some(RECENT_START)));
    harness.tick().await;
    assert_left_running(&harness);
}

#[tokio::test]
async fn leaves_an_agent_waiting_on_its_background_agents_alone() {
    let harness = agent_reporting(active_task(), instance_status(InstanceState::AwaitingBackground, Some(NOW)));
    harness.ticks(2).await;
    assert_left_running(&harness);
    assert_eq!(harness.only_task().attempts[1].finished_at, None);
}

#[tokio::test]
async fn waits_for_a_second_consecutive_finished_tick_before_tearing_the_container_down() {
    let harness = finished_agent(active_task(), code_status(None));
    harness.tick().await;
    assert_left_running(&harness);
    assert_eq!(
        harness.only_task().attempts[1].finished_observation,
        Some(FinishedObservation { head_sha: "abc123".into(), observed_at: NOW.into() })
    );

    harness.tick().await;
    assert_eq!(harness.removed(), [CONTAINER_ID]);
    assert_eq!(harness.only_task().active_container_id, None);
}

#[tokio::test]
async fn restarts_the_confirmation_when_the_agent_goes_back_to_work_between_ticks() {
    let harness = finished_agent(active_task(), code_status(None));
    harness.tick().await;
    assert!(harness.only_task().attempts[1].finished_observation.is_some());

    harness.edit(|world| report_status(world, instance_status(InstanceState::Working, Some(NOW))));
    harness.tick().await;
    assert_eq!(harness.only_task().attempts[1].finished_observation, None);
    assert!(harness.removed().is_empty());

    harness.edit(|world| report_status(world, instance_status(InstanceState::Finished, Some(NOW))));
    harness.tick().await;
    assert!(harness.removed().is_empty());

    harness.tick().await;
    assert_eq!(harness.removed(), [CONTAINER_ID]);
}

#[tokio::test]
async fn restarts_the_confirmation_when_the_head_moves_between_finished_ticks() {
    let harness = finished_agent(active_task(), code_status(None));
    let observed_head = || harness.only_task().attempts[1].finished_observation.clone().unwrap().head_sha;
    harness.tick().await;
    assert_eq!(observed_head(), "abc123");

    harness.edit(|world| {
        report_code(world, ContainerCodeStatus { head_sha: "pushed456".into(), ..code_status(None) });
    });
    harness.tick().await;
    assert!(harness.removed().is_empty());
    assert_eq!(observed_head(), "pushed456");

    harness.tick().await;
    assert_eq!(harness.removed(), [CONTAINER_ID]);
}

#[tokio::test]
async fn tears_down_a_finished_agent_captures_the_pr_link_and_log_tail_and_settles_for_a_tick() {
    let harness = finished_agent(Task { review_request: None, ..active_task() }, opened_pr())
        .with(|world| world.snapshot = vec![failed_ci()]);
    harness.ticks(2).await;

    let task = harness.only_task();
    assert_eq!(harness.removed(), [CONTAINER_ID]);
    assert_eq!(task.review_request, Some(linked_ref()));
    assert_eq!(harness.attempt_log(1).as_deref(), Some("captured log tail"));
    assert_eq!(task.active_container_id, None);
    assert_eq!(task.active_step, None);
    assert!(task.attempts[1].finished_at.is_some());
    assert_eq!(task.attempts[1].error, None);
    assert!(harness.created_steps().is_empty());

    harness.tick().await;
    assert_eq!(harness.created_steps().len(), 1);
    assert!(harness.created_prompts()[0].contains("failing CI"));
}

#[tokio::test]
async fn copies_head_sha_before_and_diff_hash_before_into_the_reviewed_state_when_a_review_attempt_completes() {
    let mut reviewing = only_attempt(TaskStep::Review);
    reviewing.attempts[0].head_sha_before = Some("def456".into());
    reviewing.attempts[0].diff_hash_before = Some("diff-hash-1".into());
    let harness = finished_agent(reviewing, code_status(None));
    harness.ticks(2).await;

    assert_eq!(harness.only_task().last_reviewed_sha.as_deref(), Some("def456"));
    assert_eq!(harness.only_task().last_reviewed_diff_hash.as_deref(), Some("diff-hash-1"));
}

fn long_running(started_at: String) -> Task {
    let mut task = only_attempt(TaskStep::FixCi);
    task.attempts[0].started_at = started_at;
    task
}

fn started_before_the_limit_by(ms: i64) -> String {
    iso(parse_iso(NOW).unwrap() - TimeDelta::milliseconds(ATTEMPT_MAX_LIFETIME_MS + ms))
}

fn awaiting_background_since(updated_at: String) -> InstanceStatus {
    let pending = |id: &str, kind, label: &str| PendingTask { id: id.into(), kind, label: label.into() };
    InstanceStatus {
        pending_tasks: Some(vec![
            pending("bq17zaptz", PendingTaskKind::Shell, "Wait for CI"),
            pending("agent-a1b", PendingTaskKind::Agent, "Review the diff"),
        ]),
        ..instance_status(InstanceState::AwaitingBackground, Some(&updated_at))
    }
}

fn working(updated_at: String, last_activity_at: String) -> InstanceStatus {
    InstanceStatus {
        last_activity_at: Some(last_activity_at),
        ..instance_status(InstanceState::Working, Some(&updated_at))
    }
}

#[tokio::test]
async fn pokes_an_agent_that_has_been_awaiting_background_work_for_30_minutes_and_records_the_poke() {
    let harness = agent_reporting(long_running(minutes_ago(180)), awaiting_background_since(minutes_ago(31)));
    harness.tick().await;

    let pokes = harness.read(|world| world.pokes.clone());
    assert_eq!(pokes.len(), 1);
    assert_eq!(pokes[0].0, CONTAINER_ID);
    assert!(pokes[0].1.contains("waiting on background work for over 30 minutes"));
    assert!(pokes[0].1.contains(r#"shell "Wait for CI", agent "Review the diff""#));
    assert!(pokes[0].1.contains("Stop any that are hung"));
    let task = harness.only_task();
    assert_eq!(task.attempts[0].poke_count, 1);
    assert_eq!(task.attempts[0].last_poked_at.as_deref(), Some(NOW));
    assert_eq!(task.error, None);
    assert_left_running(&harness);
    assert_eq!(harness.task_broadcasts().last().unwrap().attempts[0].poke_count, 1);
    assert_eq!(Harness::in_dir(harness.state_dir, []).only_task().attempts[0].poke_count, 1);
}

#[tokio::test]
async fn does_not_poke_an_agent_that_started_awaiting_background_work_under_30_minutes_ago() {
    let harness = agent_reporting(long_running(minutes_ago(180)), awaiting_background_since(minutes_ago(29)));
    harness.tick().await;

    assert!(harness.poke_messages().is_empty());
    assert_eq!(harness.only_task().attempts[0].poke_count, 0);
    assert_left_running(&harness);
}

#[tokio::test]
async fn does_not_poke_again_until_30_minutes_after_the_last_poke() {
    let mut poked = long_running(minutes_ago(180));
    poked.attempts[0].poke_count = 2;
    poked.attempts[0].last_poked_at = Some(minutes_ago(29));
    let harness = agent_reporting(poked, awaiting_background_since(minutes_ago(120)));
    harness.tick().await;

    assert!(harness.poke_messages().is_empty());
    assert_eq!(harness.only_task().attempts[0].poke_count, 2);
    assert_eq!(harness.only_task().attempts[0].last_poked_at, Some(minutes_ago(29)));

    harness.advance(TimeDelta::minutes(1));
    harness.tick().await;

    assert_eq!(harness.poke_messages().len(), 1);
    assert_eq!(harness.only_task().attempts[0].poke_count, 3);
    assert_eq!(harness.only_task().attempts[0].last_poked_at, Some(minutes_ago(-1)));
}

#[tokio::test]
async fn does_not_poke_a_busy_working_agent_whose_state_last_changed_hours_ago() {
    let harness = agent_reporting(long_running(minutes_ago(23 * 60)), working(minutes_ago(22 * 60), minutes_ago(2)));
    harness.tick().await;

    assert!(harness.poke_messages().is_empty());
    assert_eq!(harness.only_task().attempts[0].error, None);
    assert_left_running(&harness);
}

#[tokio::test]
async fn pokes_a_working_agent_that_has_recorded_no_activity_for_30_minutes() {
    let harness = agent_reporting(long_running(minutes_ago(180)), working(minutes_ago(170), minutes_ago(30)));
    harness.tick().await;

    let pokes = harness.poke_messages();
    assert_eq!(pokes.len(), 1);
    assert!(pokes[0].contains("No activity has been recorded in this session for over 30 minutes"));
    assert!(pokes[0].contains("interrupt it and retry it in the background"));
    assert_eq!(harness.only_task().attempts[0].poke_count, 1);
    assert_left_running(&harness);
}

#[tokio::test]
async fn uses_the_state_change_time_as_the_activity_of_an_agent_whose_metadata_server_predates_the_heartbeat() {
    let legacy = serde_json::json!({ "state": "working", "updatedAt": minutes_ago(5) });
    let harness = agent_reporting(long_running(minutes_ago(180)), serde_json::from_value(legacy).unwrap());
    harness.tick().await;
    assert!(harness.poke_messages().is_empty());
}

#[tokio::test]
async fn never_pokes_or_fails_an_agent_that_is_waiting_on_the_user_however_long_it_has_been_alive() {
    let started_at = started_before_the_limit_by(60 * 60_000);
    let status = instance_status(InstanceState::Waiting, Some(&started_at));
    let harness = agent_reporting(long_running(started_at), status);
    harness.tick().await;

    assert!(harness.poke_messages().is_empty());
    assert_left_running(&harness);
    assert_eq!(harness.only_task().attempts[0].finished_at, None);
    assert_eq!(harness.only_task().attempts[0].error, None);
}

#[tokio::test]
async fn does_not_poke_a_freshly_started_agent_whose_metadata_server_is_not_up_yet() {
    let harness = unreachable_agent(long_running(minutes_ago(10)));
    harness.tick().await;
    assert!(harness.poke_messages().is_empty());
    assert_left_running(&harness);
}

#[tokio::test]
async fn fails_the_task_but_holds_its_container_once_the_attempt_has_been_alive_for_24_hours() {
    let mut poked = long_running(started_before_the_limit_by(60_000));
    poked.attempts[0].poke_count = 47;
    poked.attempts[0].last_poked_at = Some(minutes_ago(40));
    let harness = agent_reporting(poked, awaiting_background_since(minutes_ago(45)));
    harness.tick().await;

    let task = harness.only_task();
    assert!(harness.poke_messages().is_empty());
    assert_held(&harness);
    assert_eq!(task.active_step, Some(TaskStep::FixCi));
    assert_eq!(task.attempts[0].finished_at, None);
    let reason = "Attempt still not finished after 24 hours (poked 47 times); its container was kept";
    assert!(task.attempts[0].error.as_ref().unwrap().starts_with(reason));
    assert!(error_of(&task).starts_with(reason));
    assert_eq!(harness.attempt_log(0).as_deref(), Some("captured log tail"));
    assert!(harness.created_steps().is_empty());

    harness.events();
    harness.tick().await;
    assert!(harness.poke_messages().is_empty());
    assert!(harness.created_steps().is_empty());
    assert!(harness.events().is_empty());
    assert_held(&harness);
}

#[tokio::test]
async fn holds_a_busy_working_agent_once_the_attempt_has_been_alive_for_24_hours() {
    let mut poked = long_running(started_before_the_limit_by(0));
    poked.attempts[0].poke_count = 1;
    let harness = agent_reporting(poked, working(minutes_ago(600), minutes_ago(1)));
    harness.tick().await;

    assert_held(&harness);
    assert!(error_of(&harness.only_task()).contains("not finished after 24 hours (poked 1 time)"));
}

#[tokio::test]
async fn does_not_hold_an_attempt_that_is_a_minute_short_of_24_hours_old() {
    let started_at = started_before_the_limit_by(-60_000);
    let harness = agent_reporting(long_running(started_at), working(minutes_ago(600), minutes_ago(1)));
    harness.tick().await;

    assert_left_running(&harness);
    assert_eq!(harness.only_task().attempts[0].error, None);
}

#[tokio::test]
async fn still_records_a_pr_the_agent_opened_right_before_the_24_hour_limit() {
    let started_at = started_before_the_limit_by(60_000);
    let mut implementing = implementing_task();
    implementing.attempts[0].started_at = started_at.clone();
    let harness = agent_reporting(implementing, instance_status(InstanceState::Working, Some(&started_at)))
        .with(|world| report_code(world, opened_pr()));
    harness.tick().await;

    assert_held(&harness);
    assert_eq!(harness.only_task().review_request.unwrap().id, "12");
}

const POKE_FAILURE: &str = "'tmux send-keys -t' exited with status 1";

fn agent_that_cannot_be_poked() -> Harness {
    let status = instance_status(InstanceState::AwaitingBackground, Some(&minutes_ago(60)));
    let harness = agent_reporting(long_running(minutes_ago(180)), status);
    harness.fail(Op::PokeAgent, POKE_FAILURE);
    harness
}

#[tokio::test]
async fn counts_a_failed_poke_as_a_task_error_and_holds_the_container_after_repeated_failures() {
    let harness = agent_that_cannot_be_poked();
    harness.tick().await;

    let task = harness.only_task();
    assert_eq!(task.consecutive_errors, 1);
    assert!(error_of(&task).contains(POKE_FAILURE));
    assert_eq!(task.attempts[0].poke_count, 0);
    assert_eq!(task.attempts[0].last_poked_at, None);
    assert_left_running(&harness);

    harness.ticks(MAX_CONSECUTIVE_ERRORS as usize - 1).await;

    assert_held(&harness);
    assert!(error_of(&harness.only_task()).contains(&format!(
        "Failed after 5 consecutive errors, most recently: {POKE_FAILURE}; its container was kept"
    )));
}

#[tokio::test]
async fn clears_the_task_error_once_a_poke_succeeds_after_a_failed_one() {
    let harness = agent_that_cannot_be_poked();
    harness.tick().await;
    assert_eq!(harness.only_task().consecutive_errors, 1);
    assert!(harness.only_task().error.is_some());

    harness.recover(Op::PokeAgent);
    harness.tick().await;

    assert_eq!(harness.poke_messages().len(), 1);
    assert_left_running(&harness);
    let reloaded = Harness::in_dir(harness.state_dir, []).only_task();
    assert_eq!(reloaded.attempts[0].poke_count, 1);
    assert_eq!(reloaded.consecutive_errors, 0);
    assert_eq!(reloaded.error, None);
}

fn reach_the_lifetime_limit(harness: &Harness) {
    let started_ms = parse_ms(&harness.only_task().attempts[0].started_at).unwrap();
    harness.edit(|world| world.now = from_ms(started_ms + ATTEMPT_MAX_LIFETIME_MS));
}

#[tokio::test]
async fn pokes_an_agent_whose_metadata_server_is_unreachable_and_holds_it_at_24_hours() {
    let harness = unreachable_agent(long_running(minutes_ago(31)));
    harness.tick().await;

    assert_eq!(harness.poke_messages().len(), 1);
    assert!(harness.poke_messages()[0].contains("No activity has been recorded"));
    assert_eq!(harness.only_task().attempts[0].poke_count, 1);
    assert_left_running(&harness);

    reach_the_lifetime_limit(&harness);
    harness.tick().await;

    assert_eq!(harness.poke_messages().len(), 1);
    assert_held(&harness);
    assert!(
        error_of(&harness.only_task()).contains("not finished after 24 hours (poked 1 time); its container was kept")
    );
}

#[tokio::test]
async fn pokes_an_agent_that_never_wrote_a_status_file_and_holds_it_at_24_hours() {
    let harness = agent_reporting(long_running(minutes_ago(31)), instance_status(InstanceState::Working, None));
    harness.tick().await;
    assert_eq!(harness.poke_messages().len(), 1);
    assert_eq!(harness.only_task().attempts[0].poke_count, 1);

    reach_the_lifetime_limit(&harness);
    harness.tick().await;
    assert_held(&harness);
    assert!(error_of(&harness.only_task()).contains("not finished after 24 hours"));
}

#[tokio::test]
async fn keeps_poking_every_30_minutes_until_the_attempt_reaches_24_hours() {
    let harness = agent_reporting(long_running(NOW.into()), awaiting_background_since(NOW.into()));
    for _ in 0..ATTEMPT_MAX_LIFETIME_MS / 30_000 {
        harness.tick().await;
        harness.advance(TimeDelta::seconds(30));
    }

    let expected_pokes = ATTEMPT_MAX_LIFETIME_MS / STALL_POKE_INTERVAL_MS - 1;
    assert_eq!(harness.poke_messages().len() as i64, expected_pokes);
    assert_eq!(i64::from(harness.only_task().attempts[0].poke_count), expected_pokes);
    assert_left_running(&harness);

    harness.tick().await;

    assert_eq!(harness.poke_messages().len() as i64, expected_pokes);
    assert_held(&harness);
    assert!(
        error_of(&harness.only_task()).contains(&format!("not finished after 24 hours (poked {expected_pokes} times)"))
    );
}

#[tokio::test]
async fn records_the_attempt_as_failed_and_re_evaluates_when_the_container_vanished() {
    let harness = Harness::new([active_task()]).with(|world| world.snapshot = vec![failed_ci()]);
    harness.tick().await;

    let task = harness.only_task();
    assert!(task.attempts[1].error.as_ref().unwrap().contains("disappeared"));
    assert_eq!(harness.created_steps().len(), 1);
    assert_eq!(task.active_step, Some(TaskStep::FixCi));
    assert_eq!(task.attempts_by_step.fix_ci, 2);
}

#[tokio::test]
async fn captures_the_log_and_removes_an_exited_container_before_re_evaluating() {
    let harness = Harness::new([active_task()]).with(|world| {
        host_agent(world, "exited");
        world.snapshot = vec![failed_ci()];
    });
    harness.tick().await;

    assert_eq!(harness.removed(), [CONTAINER_ID]);
    assert_eq!(harness.attempt_log(1).as_deref(), Some("captured log tail"));
    let error = harness.only_task().attempts[1].error.clone().unwrap();
    assert!(error.contains("stopped unexpectedly (status: exited)"));
    assert_eq!(harness.created_steps().len(), 1);
}

#[tokio::test]
async fn treats_a_transient_container_inspect_error_as_an_error_not_a_vanished_agent() {
    let harness = Harness::new([active_task()]);
    harness.fail(Op::GetContainer, "docker daemon hiccup");
    harness.tick().await;

    let task = harness.only_task();
    assert_left_running(&harness);
    assert_eq!(task.attempts[1].finished_at, None);
    assert_eq!(task.consecutive_errors, 1);
    assert!(error_of(&task).contains("docker daemon hiccup"));
    assert!(harness.created_steps().is_empty());
}

#[tokio::test]
async fn fails_a_task_whose_implement_agent_finished_without_opening_a_pr_holding_its_container() {
    let harness = finished_agent(implementing_task(), code_status(None));
    harness.tick().await;
    assert_left_running(&harness);

    harness.tick().await;
    assert_held(&harness);
    let TaskAttempt { finished_at, error, .. } = harness.only_task().attempts[0].clone();
    assert!(error_of(&harness.only_task()).contains("finished without opening a PR/MR; its container was kept"));
    assert_eq!(harness.only_task().review_request, None);
    assert_eq!(harness.only_task().active_step, Some(TaskStep::Implement));
    assert_eq!(finished_at, None);
    assert!(error.unwrap().contains("without opening a PR/MR"));
    assert_eq!(harness.attempt_log(0).as_deref(), Some("captured log tail"));
    assert!(harness.created_steps().is_empty());

    harness.tick().await;
    assert_held(&harness);
    assert!(harness.created_steps().is_empty());
}

#[tokio::test]
async fn still_tears_down_a_finished_agent_for_a_step_without_a_container_side_deliverable() {
    let mut reviewing = only_attempt(TaskStep::Review);
    reviewing.attempts[0].head_sha_before = Some("abc123".into());
    reviewing.attempts[0].diff_hash_before = Some("diff-hash-1".into());
    let harness = finished_agent(reviewing, code_status(None)).with(|world| {
        world.snapshot = vec![RepoReviewRequest { ci_state: ReviewRequestCiState::Pending, ..review_request() }];
    });
    harness.ticks(2).await;

    let task = harness.only_task();
    assert_eq!(harness.removed(), [CONTAINER_ID]);
    assert_eq!(task.active_container_id, None);
    assert_eq!(task.attempts[0].error, None);
    assert!(task.attempts[0].finished_at.is_some());
    assert_eq!(task.phase, TaskPhase::AgentRunning);
}
