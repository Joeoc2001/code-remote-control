use crc_protocol::{Task, TaskPhase, TaskStep};

use crate::testing::fakes::{Harness, Op};
use crate::testing::fixtures::{linked_task, review_request, task};

#[tokio::test]
async fn spawns_an_implement_agent_for_a_fresh_task_and_persists_the_attempt() {
    let harness = Harness::new([task()]);
    harness.tick().await;

    let created = harness.read(|world| world.created.clone());
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].config_name, "default");
    assert!(created[0].prompt.contains("#7"));
    assert!(created[0].prompt.contains("open a pull/merge request"));
    assert_eq!(created[0].spawn.step, TaskStep::Implement);
    assert_eq!(created[0].spawn.head_sha_before, None);

    let spawned = harness.only_task();
    assert_eq!(spawned.phase, TaskPhase::AgentRunning);
    assert_eq!(spawned.active_step, Some(TaskStep::Implement));
    assert!(spawned.active_container_id.is_some());
    assert_eq!(spawned.attempts_by_step.implement, 1);
    assert!(!harness.task_broadcasts().is_empty());
}

#[tokio::test]
async fn spawns_a_review_agent_recording_the_head_sha_it_is_reviewing() {
    let harness = Harness::new([Task { phase: TaskPhase::WaitingCi, ..linked_task() }]).with(|world| {
        world.snapshot = vec![crc_protocol::RepoReviewRequest { head_sha: "def456".into(), ..review_request() }];
    });
    harness.tick().await;

    let reviewed = harness.only_task();
    assert!(harness.read(|world| world.created[0].prompt.contains("Review pull request #12")));
    assert_eq!(reviewed.active_step, Some(TaskStep::Review));
    assert_eq!(reviewed.attempts[0].head_sha_before.as_deref(), Some("def456"));
    assert_eq!(reviewed.attempts[0].diff_hash_before.as_deref(), Some("diff-hash-1"));
    assert_eq!(harness.read(|world| world.diff_hash_fetches.clone()), ["12"]);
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
}

#[tokio::test]
async fn discards_the_container_instead_of_resurrecting_a_task_deleted_during_spawn() {
    let harness = Harness::new([task()]);
    harness.during(Op::CreateContainer, |deps| deps.store.remove("task-1"));
    harness.tick().await;

    assert!(harness.deps.store.list().is_empty());
    assert_eq!(harness.read(|world| world.removed.clone()), ["abcd000000000000"]);
}
