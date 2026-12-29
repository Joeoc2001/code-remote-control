use chrono::TimeDelta;
use crc_protocol::time::{iso, parse_iso};
use crc_protocol::{
    ContainerCodeStatus, FinishedObservation, InstanceState, InstanceStatus, PendingTask, PendingTaskKind,
    RepoReviewRequest, ReviewRequestCiState, Task, TaskPhase, TaskStep,
};

use crate::tasks::resume::{DISCARDED_CONTAINER_ERROR, resume_task};
use crate::tasks::scheduler::{ATTEMPT_MAX_LIFETIME_MS, STALL_POKE_INTERVAL_MS};
use crate::testing::fakes::Harness;
use crate::testing::fixtures::{
    CONTAINER_ID, NOW, RECENT_START, active_task, code_status, instance_status, linked_task, review_request,
};

use super::agent_world::{
    HarnessViews, agent_reporting, assert_in_order, error_of, finished_agent, implementing_task, minutes_ago,
    only_attempt, opened_pr, report_status, unreachable_agent,
};

const NO_PR_ERROR: &str = "Implement agent finished without opening a PR/MR; its container was kept";

fn held_implement_task(started_at: &str) -> Task {
    let mut task = implementing_task();
    task.phase = TaskPhase::Failed;
    task.error = Some(NO_PR_ERROR.into());
    task.attempts[0].started_at = started_at.into();
    task.attempts[0].error = Some(NO_PR_ERROR.into());
    task.attempts[0].finished_observation =
        Some(FinishedObservation { head_sha: "abc123".into(), observed_at: NOW.into() });
    task
}

fn before_the_lifetime_limit(extra: TimeDelta) -> String {
    iso(parse_iso(NOW).unwrap() - TimeDelta::milliseconds(ATTEMPT_MAX_LIFETIME_MS) - extra)
}

fn agent_that_opened_a_pr_since(task: Task) -> Harness {
    let code = ContainerCodeStatus { head_sha: "def456".into(), ..opened_pr() };
    finished_agent(task, code).with(|world| {
        world.snapshot = vec![RepoReviewRequest { ci_state: ReviewRequestCiState::Failed, ..review_request() }];
    })
}

async fn assert_advances_to_fixing_ci(harness: &Harness) {
    harness.ticks(2).await;
    assert!(harness.removed().is_empty());
    let pokes = harness.poke_messages();
    assert_eq!(pokes.len(), 1);
    assert_in_order(&pokes[0], &["pull request #12 ", " will not close #7 when merged"]);

    harness.ticks(2).await;
    let task = harness.only_task();
    assert_eq!(harness.removed(), [CONTAINER_ID]);
    assert_eq!(harness.poke_messages().len(), 1);
    assert_eq!(task.review_request.unwrap().id, "12");
    assert_eq!(task.active_container_id, None);
    assert!(task.attempts[0].finished_at.is_some());
    assert_eq!(task.attempts[0].error, None);
    assert_eq!(task.phase, TaskPhase::AgentRunning);

    harness.tick().await;
    assert_eq!(harness.created_steps(), [TaskStep::FixCi]);
}

fn assert_held_for_the_missing_pr(harness: &Harness) {
    let task = harness.only_task();
    assert_eq!(task.phase, TaskPhase::Failed);
    assert!(error_of(&task).contains("without opening a PR/MR; its container was kept"));
    assert!(!error_of(&task).contains("not finished after"));
    assert_eq!(task.active_container_id.as_deref(), Some(CONTAINER_ID));
    assert!(harness.removed().is_empty());
    assert!(harness.created_steps().is_empty());
}

#[tokio::test]
async fn re_monitors_the_kept_container_on_retry_and_advances_once_the_agent_has_opened_a_pr() {
    let harness = agent_that_opened_a_pr_since(held_implement_task(RECENT_START));
    resume_task(&harness.deps, "task-1", false).await.unwrap();

    let resumed = harness.only_task();
    assert_eq!(resumed.phase, TaskPhase::AgentRunning);
    assert_eq!(resumed.active_container_id.as_deref(), Some(CONTAINER_ID));
    assert_eq!(resumed.error, None);
    assert_eq!(resumed.attempts[0].error, None);
    assert_eq!(resumed.attempts_by_step.implement, 0);
    assert!(harness.removed().is_empty());

    assert_advances_to_fixing_ci(&harness).await;
}

#[tokio::test]
async fn holds_the_container_again_on_the_next_tick_when_a_retried_agent_still_has_no_pr() {
    let harness = finished_agent(held_implement_task(RECENT_START), code_status(None));
    resume_task(&harness.deps, "task-1", false).await.unwrap();
    assert_eq!(harness.only_task().phase, TaskPhase::AgentRunning);

    harness.tick().await;
    assert_held_for_the_missing_pr(&harness);
}

fn finished_long_ago(harness: Harness) -> Harness {
    let finished_at = before_the_lifetime_limit(TimeDelta::minutes(1));
    harness.with(|world| report_status(world, instance_status(InstanceState::Finished, Some(&finished_at))))
}

#[tokio::test]
async fn advances_a_retried_finished_agent_even_when_it_started_longer_ago_than_the_attempt_lifetime() {
    let held = held_implement_task(&before_the_lifetime_limit(TimeDelta::hours(5)));
    let harness = finished_long_ago(agent_that_opened_a_pr_since(held));
    resume_task(&harness.deps, "task-1", false).await.unwrap();
    assert_advances_to_fixing_ci(&harness).await;
}

#[tokio::test]
async fn reports_the_missing_deliverable_not_the_lifetime_limit_when_a_stale_finished_agent_is_retried_unchanged() {
    let held = held_implement_task(&before_the_lifetime_limit(TimeDelta::hours(5)));
    let harness = finished_long_ago(finished_agent(held, code_status(None)));
    resume_task(&harness.deps, "task-1", false).await.unwrap();
    harness.tick().await;
    assert_held_for_the_missing_pr(&harness);
}

#[tokio::test]
async fn gives_a_retried_24_hour_attempt_a_fresh_window_when_its_container_is_kept() {
    let held_error = "Attempt still not finished after 24 hours (poked 47 times)";
    let mut held = only_attempt(TaskStep::FixCi);
    held.phase = TaskPhase::Failed;
    held.error = Some(held_error.into());
    held.attempts[0].started_at = before_the_lifetime_limit(TimeDelta::hours(1));
    held.attempts[0].error = Some(held_error.into());
    held.attempts[0].poke_count = 47;
    held.attempts[0].last_poked_at = Some(minutes_ago(70));
    let pending = PendingTask { id: "bq17zaptz".into(), kind: PendingTaskKind::Shell, label: "Wait for CI".into() };
    let status = InstanceStatus {
        pending_tasks: Some(vec![pending]),
        ..instance_status(InstanceState::AwaitingBackground, Some(&minutes_ago(80)))
    };
    let harness = agent_reporting(held, status);
    resume_task(&harness.deps, "task-1", false).await.unwrap();

    let resumed = harness.only_task();
    assert_eq!(resumed.attempts[0].resumed_at.as_deref(), Some(NOW));
    assert_eq!(resumed.attempts[0].error, None);
    assert_eq!(resumed.attempts[0].poke_count, 47);

    harness.tick().await;
    assert_eq!(harness.only_task().phase, TaskPhase::AgentRunning);
    assert_eq!(harness.only_task().attempts[0].error, None);
    assert!(harness.poke_messages().is_empty());

    harness.advance(TimeDelta::milliseconds(STALL_POKE_INTERVAL_MS));
    harness.tick().await;
    assert_eq!(harness.poke_messages().len(), 1);
    assert_eq!(harness.only_task().attempts[0].poke_count, 48);
    assert_eq!(harness.only_task().phase, TaskPhase::AgentRunning);

    harness.advance(TimeDelta::milliseconds(ATTEMPT_MAX_LIFETIME_MS - STALL_POKE_INTERVAL_MS));
    harness.tick().await;
    let task = harness.only_task();
    assert_eq!(task.phase, TaskPhase::Failed);
    assert_eq!(task.active_container_id.as_deref(), Some(CONTAINER_ID));
    assert!(error_of(&task).contains("not finished after 24 hours (poked 48 times); its container was kept"));
    assert!(harness.removed().is_empty());
}

#[tokio::test]
async fn does_not_mark_an_attempt_as_resumed_when_its_container_is_discarded() {
    let mut held = only_attempt(TaskStep::FixCi);
    held.phase = TaskPhase::Failed;
    held.error = Some("Attempt still not finished after 24 hours (poked 47 times)".into());
    held.attempts[0].started_at = minutes_ago(25 * 60);
    let harness = unreachable_agent(held);
    resume_task(&harness.deps, "task-1", true).await.unwrap();

    assert_eq!(harness.only_task().attempts[0].resumed_at, None);
    assert_eq!(harness.removed(), [CONTAINER_ID]);
}

#[tokio::test]
async fn removes_the_kept_container_on_discard_closes_the_attempt_and_spawns_a_fresh_agent_next_tick() {
    let harness = unreachable_agent(held_implement_task(RECENT_START));
    resume_task(&harness.deps, "task-1", true).await.unwrap();

    let resumed = harness.only_task();
    assert_eq!(harness.removed(), [CONTAINER_ID]);
    assert_eq!(resumed.attempts[0].resumed_at, None);
    assert_eq!(resumed.phase, TaskPhase::Spawning);
    assert_eq!(resumed.active_container_id, None);
    assert_eq!(resumed.active_step, None);
    assert_eq!(resumed.error, None);
    assert_eq!(resumed.attempts[0].finished_at.as_deref(), Some(NOW));
    assert!(resumed.attempts[0].error.as_ref().unwrap().contains("without opening a PR/MR"));
    assert_eq!(resumed.attempts_by_step.implement, 0);

    harness.tick().await;
    assert_eq!(harness.created_steps(), [TaskStep::Implement]);
    assert_eq!(harness.only_task().attempts.len(), 2);
    assert_eq!(harness.only_task().phase, TaskPhase::AgentRunning);
}

#[tokio::test]
async fn records_why_a_paused_agents_container_went_away_when_it_is_discarded_on_resume() {
    let harness = unreachable_agent(Task { phase: TaskPhase::Paused, ..active_task() });
    resume_task(&harness.deps, "task-1", true).await.unwrap();

    let task = harness.only_task();
    assert_eq!(harness.removed(), [CONTAINER_ID]);
    assert_eq!(task.phase, TaskPhase::Spawning);
    assert_eq!(task.attempts[1].error.as_deref(), Some(DISCARDED_CONTAINER_ERROR));
    assert_eq!(task.attempts_by_step.fix_ci, 1);
}

#[tokio::test]
async fn refuses_to_discard_when_the_task_has_no_container() {
    let harness = Harness::new([Task { phase: TaskPhase::Failed, error: Some("boom".into()), ..linked_task() }]);
    let refusal = resume_task(&harness.deps, "task-1", true).await.unwrap_err();
    assert!(refusal.to_string().contains("no agent container to discard"));
    assert_eq!(harness.only_task().phase, TaskPhase::Failed);
}

#[tokio::test]
async fn refuses_to_resume_a_task_that_is_neither_failed_nor_paused() {
    let harness = Harness::new([Task { phase: TaskPhase::WaitingCi, ..linked_task() }]);
    let refusal = resume_task(&harness.deps, "task-1", false).await.unwrap_err();
    assert!(refusal.to_string().contains("Cannot resume task"));
}
