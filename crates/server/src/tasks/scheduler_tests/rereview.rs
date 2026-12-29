use crc_protocol::{
    InstanceState, PerStep, RepoReviewRequest, RepoSource, ReviewRequestKind, Task, TaskPhase, TaskStep,
};

use crate::testing::fakes::Harness;
use crate::testing::fixtures::{NOW, code_status, instance_status, linked_task, review_request};

use super::agent_world::HarnessViews;

const SPAWNED_NAME: &str = "crc-spawned-abcd000000000000";

fn reviewed_task() -> Task {
    Task {
        last_reviewed_sha: Some("abc123".into()),
        last_reviewed_diff_hash: Some("diff-hash-1".into()),
        attempts_by_step: PerStep { implement: 1, review: 1, ..PerStep::default() },
        ..linked_task()
    }
}

fn head(head_sha: &str) -> RepoReviewRequest {
    RepoReviewRequest { head_sha: head_sha.into(), ..review_request() }
}

fn listing(task: Task, listed: RepoReviewRequest, diff_hash: Option<&str>) -> Harness {
    Harness::new([task]).with(|world| {
        world.snapshot = vec![listed];
        world.diff_hash = diff_hash.map(str::to_string);
    })
}

fn diff_hash_fetches(harness: &Harness) -> Vec<String> {
    harness.read(|world| world.diff_hash_fetches.clone())
}

#[tokio::test]
async fn carries_the_reviewed_state_across_a_clean_gitlab_rebase_instead_of_spawning_a_review() {
    let merge_request = |listed| RepoReviewRequest { kind: ReviewRequestKind::MergeRequest, ..listed };
    let behind = merge_request(RepoReviewRequest { needs_rebase: true, ..review_request() });
    let gitlab = Task { repo_source: RepoSource::Gitlab, ..reviewed_task() };
    let harness = listing(gitlab, behind, Some("diff-hash-1"));
    harness.tick().await;
    assert_eq!(harness.read(|world| world.rebased.clone()), ["12"]);
    assert!(diff_hash_fetches(&harness).is_empty());

    harness.edit(|world| world.snapshot = vec![merge_request(head("rebased789"))]);
    harness.tick().await;
    assert!(harness.created_steps().is_empty());
    assert_eq!(diff_hash_fetches(&harness), ["12"]);
    assert_eq!(harness.only_task().last_reviewed_sha.as_deref(), Some("rebased789"));
    assert_eq!(harness.only_task().last_reviewed_diff_hash.as_deref(), Some("diff-hash-1"));

    harness.tick().await;
    assert!(harness.created_steps().is_empty());
    assert_eq!(diff_hash_fetches(&harness), ["12"]);
    assert_eq!(harness.only_task().phase, TaskPhase::WaitingApproval);
}

#[tokio::test]
async fn spawns_a_review_when_the_rewritten_head_carries_a_different_diff() {
    let harness = listing(reviewed_task(), head("pushed789"), Some("diff-hash-2"));
    harness.tick().await;

    assert_eq!(harness.created_steps(), [TaskStep::Review]);
    assert!(harness.created_prompts()[0].contains("Review pull request #12"));
    let task = harness.only_task();
    assert_eq!(task.attempts[0].head_sha_before.as_deref(), Some("pushed789"));
    assert_eq!(task.attempts[0].diff_hash_before.as_deref(), Some("diff-hash-2"));
    assert_eq!(task.last_reviewed_sha.as_deref(), Some("abc123"));
}

#[tokio::test]
async fn reviews_the_rewritten_head_when_the_forge_cannot_hash_its_diff() {
    let harness = listing(reviewed_task(), head("rebased789"), None);
    harness.tick().await;

    let task = harness.only_task();
    assert_eq!(harness.created_steps().len(), 1);
    assert_eq!(task.attempts[0].diff_hash_before, None);
    assert_eq!(task.error, None);
    assert_eq!(task.consecutive_errors, 0);
}

#[tokio::test]
async fn does_not_mark_an_unhashable_diff_reviewed_just_because_the_last_one_was_unhashable_too() {
    let unhashed = Task { last_reviewed_diff_hash: None, ..reviewed_task() };
    let harness = listing(unhashed, head("rebased789"), None);
    harness.tick().await;

    assert_eq!(harness.created_steps().len(), 1);
    assert_eq!(harness.only_task().last_reviewed_sha.as_deref(), Some("abc123"));
}

#[tokio::test]
async fn does_not_fetch_the_diff_while_the_head_sha_still_matches_the_reviewed_one() {
    let harness = listing(reviewed_task(), review_request(), Some("diff-hash-1"));
    harness.tick().await;

    assert!(diff_hash_fetches(&harness).is_empty());
    assert_eq!(harness.only_task().phase, TaskPhase::WaitingApproval);
}

#[tokio::test]
async fn reviews_once_then_skips_the_review_a_later_clean_rebase_would_have_triggered() {
    let unreviewed = Task { phase: TaskPhase::WaitingCi, ..linked_task() };
    let harness = listing(unreviewed, head("abc123"), Some("diff-hash-1")).with(|world| {
        world.instance_status.insert(SPAWNED_NAME.into(), instance_status(InstanceState::Finished, Some(NOW)));
        world.code_status.insert(SPAWNED_NAME.into(), code_status(None));
    });
    harness.tick().await;
    assert_eq!(harness.created_steps(), [TaskStep::Review]);
    assert_eq!(harness.only_task().active_step, Some(TaskStep::Review));

    harness.ticks(2).await;
    assert_eq!(harness.only_task().active_container_id, None);
    assert_eq!(harness.only_task().last_reviewed_sha.as_deref(), Some("abc123"));
    assert_eq!(harness.only_task().last_reviewed_diff_hash.as_deref(), Some("diff-hash-1"));

    harness.edit(|world| world.snapshot = vec![head("rebased789")]);
    harness.tick().await;
    assert_eq!(harness.created_steps().len(), 1);
    assert_eq!(harness.only_task().attempts_by_step.review, 1);
    assert_eq!(harness.only_task().last_reviewed_sha.as_deref(), Some("rebased789"));

    harness.tick().await;
    assert_eq!(harness.created_steps().len(), 1);
    assert_eq!(harness.only_task().phase, TaskPhase::WaitingApproval);
}
