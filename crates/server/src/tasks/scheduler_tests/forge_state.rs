use chrono::TimeDelta;
use crc_protocol::time::{iso, parse_iso};
use crc_protocol::{
    PerStep, RELEASE_COOLDOWN_MS, RepoReviewRequest, RepoSource, ReviewRequestCiState, ReviewRequestKind,
    ReviewRequestState, Task, TaskForgeRebase, TaskPhase, TaskStep,
};

use crate::tasks::decide::{FORGE_REBASE_TIMEOUT_MS, PER_STEP_SPAWN_CAP};
use crate::testing::fakes::Harness;
use crate::testing::fixtures::{NOW, linked_task, review_request};

use super::agent_world::{HarnessViews, error_of};

fn merge_request() -> RepoReviewRequest {
    RepoReviewRequest { kind: ReviewRequestKind::MergeRequest, ..review_request() }
}

fn behind() -> RepoReviewRequest {
    RepoReviewRequest { needs_rebase: true, ..merge_request() }
}

fn gitlab_task() -> Task {
    Task { repo_source: RepoSource::Gitlab, ..linked_task() }
}

fn reviewed_task() -> Task {
    Task { last_reviewed_sha: Some("abc123".into()), ..linked_task() }
}

fn listing(task: Task, listed: RepoReviewRequest) -> Harness {
    Harness::new([task]).with(|world| world.snapshot = vec![listed])
}

fn requested_now(head_sha: &str) -> Option<TaskForgeRebase> {
    Some(TaskForgeRebase { head_sha: head_sha.into(), requested_at: NOW.into() })
}

fn relist(harness: &Harness, listed: RepoReviewRequest) {
    harness.edit(|world| world.snapshot = vec![listed]);
}

fn rebased(harness: &Harness) -> Vec<String> {
    harness.read(|world| world.rebased.clone())
}

fn merged(harness: &Harness) -> Vec<String> {
    harness.read(|world| world.merged.clone())
}

#[tokio::test]
async fn waits_while_ci_runs() {
    let harness = listing(
        Task { phase: TaskPhase::AgentRunning, ..linked_task() },
        RepoReviewRequest { ci_state: ReviewRequestCiState::Running, ..review_request() },
    );
    harness.tick().await;
    assert_eq!(harness.only_task().phase, TaskPhase::WaitingCi);
    assert!(harness.created_steps().is_empty());
}

fn unlisted(state: ReviewRequestState) -> Harness {
    Harness::new([linked_task()]).with(|world| {
        world.single_items.insert("12".into(), RepoReviewRequest { state, ..review_request() });
    })
}

#[tokio::test]
async fn fetches_the_pr_directly_when_it_is_absent_from_the_open_items_snapshot() {
    let harness = unlisted(ReviewRequestState::Merged);
    harness.tick().await;
    assert_eq!(harness.read(|world| world.single_fetches.clone()), ["12"]);
    assert_eq!(harness.only_task().phase, TaskPhase::CheckingClosure);
}

#[tokio::test]
async fn fails_the_task_when_its_pr_was_closed_without_merging() {
    let harness = unlisted(ReviewRequestState::Closed);
    harness.tick().await;
    assert_eq!(harness.only_task().phase, TaskPhase::Failed);
    assert!(error_of(&harness.only_task()).contains("closed"));
}

#[tokio::test]
async fn rebases_via_the_forge_api_for_a_gitlab_task_that_is_behind_without_conflicts() {
    let harness = listing(gitlab_task(), behind());
    harness.tick().await;

    assert_eq!(rebased(&harness), ["12"]);
    assert_eq!(harness.only_task().phase, TaskPhase::Rebasing);
    assert_eq!(harness.only_task().forge_rebase, requested_now("abc123"));
    assert!(harness.created_steps().is_empty());
    assert_eq!(Harness::in_dir(harness.state_dir, []).only_task().forge_rebase, requested_now("abc123"));
}

#[tokio::test]
async fn asks_the_forge_to_rebase_a_head_once_however_many_ticks_the_head_stays_put() {
    let harness = listing(gitlab_task(), behind());
    for _ in 0..5 {
        harness.tick().await;
        assert_eq!(harness.only_task().phase, TaskPhase::Rebasing);
        harness.advance(TimeDelta::seconds(30));
    }

    assert_eq!(rebased(&harness), ["12"]);
    assert_eq!(harness.only_task().forge_rebase, requested_now("abc123"));
    assert!(harness.created_steps().is_empty());
    assert_eq!(harness.task_broadcasts().len(), 1);
}

#[tokio::test]
async fn sends_a_rebase_agent_when_the_forge_reports_that_the_requested_rebase_failed() {
    let harness = listing(gitlab_task(), behind());
    harness.tick().await;

    relist(&harness, RepoReviewRequest { rebase_in_progress: true, ..behind() });
    harness.tick().await;
    assert!(harness.created_steps().is_empty());
    assert_eq!(harness.only_task().phase, TaskPhase::Rebasing);

    relist(&harness, RepoReviewRequest { rebase_error: Some("Rebase failed".into()), ..behind() });
    harness.tick().await;
    assert_eq!(rebased(&harness), ["12"]);
    assert_eq!(harness.created_steps(), [TaskStep::Rebase]);
    let task = harness.only_task();
    assert_eq!(task.attempts.last().unwrap().head_sha_before.as_deref(), Some("abc123"));
    assert_eq!(task.phase, TaskPhase::AgentRunning);
}

#[tokio::test]
async fn sends_a_rebase_agent_when_a_requested_forge_rebase_has_not_moved_the_head_within_the_timeout() {
    let harness = listing(gitlab_task(), behind());
    harness.tick().await;
    harness.advance(TimeDelta::milliseconds(FORGE_REBASE_TIMEOUT_MS - 1));
    harness.tick().await;
    assert!(harness.created_steps().is_empty());

    harness.advance(TimeDelta::milliseconds(1));
    harness.tick().await;
    assert_eq!(rebased(&harness), ["12"]);
    assert_eq!(harness.created_steps(), [TaskStep::Rebase]);
}

#[tokio::test]
async fn fails_the_task_loudly_when_neither_the_forge_nor_the_rebase_agents_can_move_the_head() {
    let exhausted = Task {
        forge_rebase: requested_now("abc123"),
        attempts_by_step: PerStep { implement: 1, rebase: PER_STEP_SPAWN_CAP, ..PerStep::default() },
        ..gitlab_task()
    };
    let harness = listing(exhausted, RepoReviewRequest { rebase_error: Some("Rebase failed".into()), ..behind() });
    harness.tick().await;

    assert_eq!(harness.only_task().phase, TaskPhase::Failed);
    assert!(error_of(&harness.only_task()).contains("Step 'rebase' hit its spawn cap"));
    assert!(rebased(&harness).is_empty());
}

#[tokio::test]
async fn forgets_the_request_once_the_head_moves_and_asks_again_when_the_new_head_falls_behind() {
    let reviewed = Task {
        last_reviewed_sha: Some("abc123".into()),
        last_reviewed_diff_hash: Some("diff-hash-1".into()),
        ..gitlab_task()
    };
    let harness = listing(reviewed, behind());
    harness.tick().await;
    relist(
        &harness,
        RepoReviewRequest { head_sha: "rebased789".into(), ci_state: ReviewRequestCiState::Running, ..merge_request() },
    );
    harness.tick().await;
    assert_eq!(harness.only_task().forge_rebase, None);
    assert_eq!(harness.only_task().phase, TaskPhase::WaitingCi);

    let requested_at = parse_iso(NOW).unwrap() + TimeDelta::milliseconds(2 * FORGE_REBASE_TIMEOUT_MS);
    harness.edit(|world| world.now = requested_at);
    relist(&harness, RepoReviewRequest { head_sha: "rebased789".into(), ..behind() });
    harness.tick().await;
    assert_eq!(rebased(&harness), ["12", "12"]);
    assert_eq!(
        harness.only_task().forge_rebase,
        Some(TaskForgeRebase { head_sha: "rebased789".into(), requested_at: iso(requested_at) })
    );
    assert!(harness.created_steps().is_empty());
}

#[tokio::test]
async fn forgets_the_request_when_the_head_no_longer_needs_a_rebase_so_a_later_one_goes_to_the_forge_again() {
    let harness = listing(Task { last_reviewed_sha: Some("abc123".into()), ..gitlab_task() }, behind());
    harness.tick().await;
    relist(&harness, merge_request());
    harness.tick().await;
    assert_eq!(harness.only_task().forge_rebase, None);

    harness.advance(TimeDelta::milliseconds(2 * FORGE_REBASE_TIMEOUT_MS));
    relist(&harness, behind());
    harness.tick().await;
    assert_eq!(rebased(&harness), ["12", "12"]);
    assert!(harness.created_steps().is_empty());
}

#[tokio::test]
async fn keeps_the_request_while_the_forge_has_not_yet_computed_whether_the_head_is_behind() {
    let harness = listing(gitlab_task(), behind());
    harness.tick().await;
    relist(&harness, RepoReviewRequest { merge_state_known: false, ..merge_request() });
    harness.tick().await;
    assert_eq!(harness.only_task().forge_rebase, requested_now("abc123"));

    relist(&harness, behind());
    harness.tick().await;
    assert_eq!(rebased(&harness), ["12"]);
}

#[tokio::test]
async fn merges_an_approved_reviewed_comment_free_pr() {
    let approved = RepoReviewRequest { human_approved_at: Some("2026-08-20T10:00:00.000Z".into()), ..review_request() };
    let harness = listing(reviewed_task(), approved);
    harness.tick().await;
    assert!(merged(&harness).is_empty());
    assert_eq!(harness.only_task().phase, TaskPhase::WaitingRelease);

    harness.tick_after_cooldown().await;
    assert_eq!(merged(&harness), ["12"]);
    assert_eq!(harness.only_task().phase, TaskPhase::CheckingClosure);
    let after_cooldown = parse_iso(NOW).unwrap() + TimeDelta::milliseconds(RELEASE_COOLDOWN_MS);
    assert_eq!(harness.only_task().merged_at, Some(iso(after_cooldown)));
}

#[tokio::test]
async fn holds_in_waiting_approval_until_a_human_approves() {
    let harness = listing(reviewed_task(), review_request());
    harness.tick().await;
    assert_eq!(harness.only_task().phase, TaskPhase::WaitingApproval);
    assert!(merged(&harness).is_empty());
    assert!(harness.created_steps().is_empty());
}
