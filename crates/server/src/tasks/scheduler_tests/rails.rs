use crc_protocol::{InstanceState, RepoReviewRequest, Task, TaskPhase, TaskReviewRequestRef};

use crate::tasks::scheduler::MAX_CONSECUTIVE_ERRORS;
use crate::testing::fakes::{Harness, Op};
use crate::testing::fixtures::{CONTAINER_ID, NOW, active_task, instance_status, linked_task, review_request, task};

use super::agent_world::{HarnessViews, agent_reporting, assert_in_order, error_of};

fn reviewed_task() -> Task {
    Task { last_reviewed_sha: Some("abc123".into()), ..linked_task() }
}

#[tokio::test]
async fn never_evaluates_paused_tasks() {
    let harness = Harness::new([Task { phase: TaskPhase::Paused, ..active_task() }]);
    harness.tick().await;

    assert_eq!(harness.only_task().error, None);
    assert!(harness.removed().is_empty());
    assert!(harness.created_steps().is_empty());
    assert!(harness.task_broadcasts().is_empty());
}

#[tokio::test]
async fn spawns_implement_agents_even_while_the_forge_is_down_since_they_need_no_forge_data() {
    let harness = Harness::new([task()]);
    harness.fail(Op::ListReviewRequests, "forge is down");
    harness.tick().await;

    assert_eq!(harness.created_steps().len(), 1);
    assert_eq!(harness.only_task().phase, TaskPhase::AgentRunning);
    assert_eq!(harness.only_task().error, None);
}

#[tokio::test]
async fn discards_the_container_instead_of_resurrecting_a_task_deleted_during_spawn() {
    let harness = Harness::new([task()]);
    harness.during(Op::CreateContainer, |deps| deps.store.remove("task-1"));
    harness.tick().await;

    assert_eq!(harness.created_steps().len(), 1);
    assert!(harness.deps.store.list().is_empty());
    assert_eq!(harness.removed(), ["abcd000000000000"]);
}

#[tokio::test]
async fn keeps_a_pause_that_landed_while_the_agent_container_was_being_created() {
    let harness = Harness::new([task()]);
    harness.during(Op::CreateContainer, |deps| {
        deps.store.update("task-1", |task| task.phase = TaskPhase::Paused);
    });
    harness.tick().await;

    let paused = harness.only_task();
    assert_eq!(paused.phase, TaskPhase::Paused);
    assert!(paused.active_container_id.is_some());
    assert_eq!(paused.attempts.len(), 1);
}

#[tokio::test]
async fn captures_the_active_attempts_log_and_holds_its_container_when_failing_a_task_on_repeated_errors() {
    let harness = agent_reporting(active_task(), instance_status(InstanceState::Finished, Some(NOW)));
    harness.ticks(MAX_CONSECUTIVE_ERRORS as usize - 1).await;
    assert_eq!(harness.only_task().phase, TaskPhase::AgentRunning);
    assert_eq!(harness.only_task().consecutive_errors, MAX_CONSECUTIVE_ERRORS - 1);

    harness.tick().await;
    let task = harness.only_task();
    assert_eq!(task.phase, TaskPhase::Failed);
    assert_in_order(
        error_of(&task),
        &["Failed after 5 consecutive errors", "No code status stubbed", "its container was kept"],
    );
    assert!(harness.removed().is_empty());
    assert_eq!(task.active_container_id.as_deref(), Some(CONTAINER_ID));
    assert_eq!(harness.attempt_log(1).as_deref(), Some("captured log tail"));
    assert_eq!(task.attempts[1].finished_at, None);
    assert!(task.attempts[1].error.as_ref().unwrap().contains("consecutive errors"));

    harness.tick().await;
    assert!(harness.removed().is_empty());
    assert_eq!(harness.only_task().consecutive_errors, MAX_CONSECUTIVE_ERRORS);
}

#[tokio::test]
async fn records_snapshot_errors_and_fails_the_task_after_repeated_failures() {
    let harness = Harness::new([linked_task()]);
    harness.fail(Op::ListReviewRequests, "forge is down");
    for errors in 1..MAX_CONSECUTIVE_ERRORS {
        harness.tick().await;
        let task = harness.only_task();
        assert_eq!(task.phase, TaskPhase::Spawning);
        assert_eq!(task.consecutive_errors, errors);
        assert!(error_of(&task).contains("forge is down"));
    }

    harness.tick().await;
    assert_eq!(harness.only_task().phase, TaskPhase::Failed);
    assert!(error_of(&harness.only_task()).contains("consecutive errors"));

    harness.tick().await;
    assert_eq!(harness.only_task().consecutive_errors, MAX_CONSECUTIVE_ERRORS);
}

#[tokio::test]
async fn clears_the_error_state_once_a_tick_succeeds_again() {
    let failing = Task { consecutive_errors: 2, error: Some("forge is down".into()), ..reviewed_task() };
    let harness = Harness::new([failing]).with(|world| world.snapshot = vec![review_request()]);
    harness.tick().await;

    let task = harness.only_task();
    assert_eq!(task.error, None);
    assert_eq!(task.consecutive_errors, 0);
    assert_eq!(task.phase, TaskPhase::WaitingApproval);
}

#[tokio::test]
async fn makes_one_snapshot_fetch_per_repository_per_tick() {
    let other = TaskReviewRequestRef {
        id: "13".into(),
        url: "https://github.com/acme/widgets/pull/13".into(),
        source_branch: "other".into(),
    };
    let harness = Harness::new([
        Task { id: "task-a".into(), ..reviewed_task() },
        Task { id: "task-b".into(), review_request: Some(other), ..reviewed_task() },
    ])
    .with(|world| {
        world.snapshot =
            vec![review_request(), RepoReviewRequest { id: "13".into(), reference: "#13".into(), ..review_request() }];
    });
    harness.tick().await;

    assert_eq!(harness.read(|world| world.review_request_listings.len()), 1);
    assert_eq!(harness.task("task-a").phase, TaskPhase::WaitingApproval);
    assert_eq!(harness.task("task-b").phase, TaskPhase::WaitingApproval);
}
