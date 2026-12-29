use crc_protocol::{InstanceState, RepoReviewRequest, ReviewRequestCiState, Task, TaskAttempt, TaskPhase, TaskStep};

use crate::agents::{TaskContainer, TaskSpawn};
use crate::testing::fakes::{Harness, Op, WorldState};
use crate::testing::fixtures::{
    CONTAINER_ID, NOW, RECENT_START, active_container, active_task, attempt, container, instance_status, linked_task,
    review_request, task,
};

use super::agent_world::{HarnessViews, error_of, host_agent, only_attempt, report_status};

const ORPHAN_ID: &str = "0a0a0a0a0a0a0a0a";
const ORPHAN_NAME: &str = "crc-orphan-0a0a0a";

fn spawn_of(task_id: &str, step: TaskStep) -> Option<TaskSpawn> {
    Some(TaskSpawn { task_id: task_id.into(), step, head_sha_before: None, diff_hash_before: None })
}

fn list_container(world: &mut WorldState, listed: TaskContainer) {
    world.containers.insert(listed.container.id.clone(), listed.container.clone());
    world.task_containers.push(listed);
}

fn list_orphan(world: &mut WorldState, spawn: Option<TaskSpawn>, status: &str) {
    list_container(world, TaskContainer { container: container(ORPHAN_ID, ORPHAN_NAME, status), spawn });
}

fn beside_orphan(tasks: impl IntoIterator<Item = Task>, spawn: Option<TaskSpawn>, status: &str) -> Harness {
    Harness::new(tasks).with(|world| list_orphan(world, spawn, status))
}

#[tokio::test]
async fn adopts_a_running_container_whose_spawn_was_never_recorded_and_keeps_watching_it() {
    let spawn = TaskSpawn {
        task_id: "task-1".into(),
        step: TaskStep::Review,
        head_sha_before: Some("abc123".into()),
        diff_hash_before: Some("diff-hash-1".into()),
    };
    let harness = beside_orphan([linked_task()], Some(spawn), "running").with(|world| {
        world.snapshot = vec![review_request()];
        world.instance_status.insert(ORPHAN_NAME.into(), instance_status(InstanceState::Working, Some(NOW)));
    });
    harness.tick().await;

    let task = harness.only_task();
    assert!(harness.created_steps().is_empty());
    assert!(harness.removed().is_empty());
    assert_eq!(task.phase, TaskPhase::AgentRunning);
    assert_eq!(task.active_container_id.as_deref(), Some(ORPHAN_ID));
    assert_eq!(task.active_step, Some(TaskStep::Review));
    assert_eq!(task.attempts_by_step.review, 1);
    assert_eq!(
        task.attempts,
        [TaskAttempt {
            container_id: Some(ORPHAN_ID.into()),
            head_sha_before: Some("abc123".into()),
            diff_hash_before: Some("diff-hash-1".into()),
            started_at: RECENT_START.into(),
            ..attempt(TaskStep::Review)
        }]
    );
    let reloaded = Harness::in_dir(harness.state_dir, []).only_task();
    assert_eq!(reloaded.active_container_id.as_deref(), Some(ORPHAN_ID));
}

#[tokio::test]
async fn adopts_an_exited_container_so_the_attempt_is_counted_then_tears_it_down_as_usual() {
    let harness = beside_orphan([task()], spawn_of("task-1", TaskStep::Implement), "exited");
    harness.tick().await;

    let task = harness.only_task();
    assert_eq!(harness.removed(), [ORPHAN_ID]);
    assert_eq!(task.attempts[0].container_id.as_deref(), Some(ORPHAN_ID));
    assert!(task.attempts[0].error.as_ref().unwrap().contains("stopped unexpectedly"));
    assert_eq!(harness.attempt_log(0).as_deref(), Some("captured log tail"));
    assert_eq!(task.phase, TaskPhase::Failed);
    assert!(error_of(&task).contains("did not open a PR/MR"));
    assert!(harness.created_steps().is_empty());
}

#[tokio::test]
async fn removes_a_container_that_never_started_instead_of_adopting_it_so_the_attempt_is_not_counted() {
    let harness = beside_orphan([task()], spawn_of("task-1", TaskStep::Implement), "created");
    harness.tick().await;

    let task = harness.only_task();
    assert_eq!(harness.removed(), [ORPHAN_ID]);
    assert_eq!(harness.created_steps().len(), 1);
    assert_eq!(task.attempts.len(), 1);
    assert_ne!(task.attempts[0].container_id.as_deref(), Some(ORPHAN_ID));
    assert_eq!(task.attempts_by_step.implement, 1);
    assert_eq!(task.phase, TaskPhase::AgentRunning);
}

#[tokio::test]
async fn removes_a_container_whose_task_label_is_unreadable() {
    let harness = beside_orphan([task()], None, "running");
    harness.tick().await;

    assert_eq!(harness.removed(), [ORPHAN_ID]);
    assert_eq!(harness.created_steps().len(), 1);
    assert_ne!(harness.only_task().attempts[0].container_id.as_deref(), Some(ORPHAN_ID));
}

#[tokio::test]
async fn keeps_an_adopted_containers_task_paused() {
    let paused = Task { phase: TaskPhase::Paused, ..task() };
    let harness = beside_orphan([paused], spawn_of("task-1", TaskStep::Implement), "running");
    harness.tick().await;

    assert_eq!(harness.only_task().phase, TaskPhase::Paused);
    assert_eq!(harness.only_task().active_container_id.as_deref(), Some(ORPHAN_ID));
    assert!(harness.removed().is_empty());
}

fn list_active(world: &mut WorldState) {
    let spawn = spawn_of("task-1", TaskStep::FixCi);
    list_container(world, TaskContainer { container: active_container("running"), spawn });
}

#[tokio::test]
async fn leaves_a_tracked_active_container_alone() {
    let harness = Harness::new([active_task()]).with(|world| {
        list_active(world);
        report_status(world, instance_status(InstanceState::Working, Some(NOW)));
    });
    harness.tick().await;

    assert_eq!(harness.only_task().attempts.len(), 2);
    assert!(harness.removed().is_empty());
    assert!(harness.task_broadcasts().is_empty());
}

#[tokio::test]
async fn keeps_a_held_container_across_a_restart_while_its_failed_task_still_points_at_it() {
    let mut held = Task {
        phase: TaskPhase::Failed,
        error: Some("Attempt timed out; its container was kept".into()),
        ..only_attempt(TaskStep::FixCi)
    };
    held.attempts[0].error = Some("Attempt timed out".into());
    let harness = Harness::new([held]).with(list_active);
    harness.tick().await;

    assert!(harness.removed().is_empty());
    assert_eq!(harness.only_task().phase, TaskPhase::Failed);
    assert_eq!(harness.only_task().active_container_id.as_deref(), Some(CONTAINER_ID));
    assert!(harness.task_broadcasts().is_empty());
}

#[tokio::test]
async fn removes_a_container_whose_task_was_deleted() {
    let harness = beside_orphan([], spawn_of("gone", TaskStep::Implement), "running");
    harness.tick().await;
    assert_eq!(harness.removed(), [ORPHAN_ID]);
}

#[tokio::test]
async fn removes_a_container_left_behind_by_an_attempt_that_already_finished() {
    let finished = Task {
        phase: TaskPhase::WaitingCi,
        attempts: vec![TaskAttempt {
            container_id: Some(ORPHAN_ID.into()),
            finished_at: Some(RECENT_START.into()),
            ..attempt(TaskStep::Implement)
        }],
        ..linked_task()
    };
    let harness = beside_orphan([finished], spawn_of("task-1", TaskStep::Implement), "running").with(|world| {
        world.snapshot = vec![RepoReviewRequest { ci_state: ReviewRequestCiState::Running, ..review_request() }];
    });
    harness.tick().await;

    assert_eq!(harness.removed(), [ORPHAN_ID]);
    assert_eq!(harness.only_task().attempts.len(), 1);
    assert_eq!(harness.only_task().active_container_id, None);
}

#[tokio::test]
async fn removes_a_container_belonging_to_a_task_that_already_runs_another_agent() {
    let harness = beside_orphan([active_task()], spawn_of("task-1", TaskStep::FixCi), "running").with(|world| {
        host_agent(world, "running");
        report_status(world, instance_status(InstanceState::Working, Some(NOW)));
    });
    harness.tick().await;

    assert_eq!(harness.removed(), [ORPHAN_ID]);
    assert_eq!(harness.only_task().active_container_id.as_deref(), Some(CONTAINER_ID));
    assert_eq!(harness.only_task().attempts.len(), 2);
}

#[tokio::test]
async fn removes_a_container_belonging_to_a_finished_task() {
    let merged = Task { phase: TaskPhase::Merged, ..linked_task() };
    let harness = beside_orphan([merged], spawn_of("task-1", TaskStep::Review), "running");
    harness.tick().await;

    assert_eq!(harness.removed(), [ORPHAN_ID]);
    assert!(harness.only_task().attempts.is_empty());
    assert_eq!(harness.only_task().phase, TaskPhase::Merged);
}

#[tokio::test]
async fn keeps_scheduling_when_an_orphaned_container_cannot_be_removed() {
    let harness = beside_orphan([task()], spawn_of("gone", TaskStep::Implement), "running");
    harness.fail(Op::RemoveContainer, "docker is having a moment");
    harness.tick().await;

    assert_eq!(harness.created_steps().len(), 1);
    assert_eq!(harness.only_task().phase, TaskPhase::AgentRunning);
}
