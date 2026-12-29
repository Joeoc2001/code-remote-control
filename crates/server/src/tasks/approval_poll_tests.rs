use chrono::TimeDelta;
use crc_protocol::{
    ReleaseCandidate, ReleaseState, RepoSource, Task, TaskApproval, TaskPhase, TaskReviewRequestRef, TaskStep,
};

use crate::forge::ReviewRequestApproval;
use crate::tasks::approval_poll::{APPROVAL_POLL_INTERVAL_MS, run_approval_poll};
use crate::testing::fakes::{Harness, Op};
use crate::testing::fixtures::{CONTAINER_ID, NOW, attempt, linked_task, task};

fn forge_approval() -> ReviewRequestApproval {
    ReviewRequestApproval {
        id: "12".into(),
        reference: "#12".into(),
        head_sha: "abc123".into(),
        from_fork: false,
        human_approved_at: Some("2026-08-20T11:55:00.000Z".into()),
    }
}

fn harness(tasks: impl IntoIterator<Item = Task>, approvals: Vec<ReviewRequestApproval>) -> Harness {
    let harness = Harness::new(tasks).with(|world| {
        world.approvals = approvals;
        world.diff_hash = Some("diff-of-12".into());
    });
    harness.events();
    harness
}

async fn poll(harness: &Harness) {
    run_approval_poll(&harness.deps).await.unwrap();
}

fn waiting() -> Task {
    Task { phase: TaskPhase::WaitingCi, ..linked_task() }
}

fn recorded() -> Option<TaskApproval> {
    Some(TaskApproval {
        approved_at: NOW.into(),
        head_sha: "abc123".into(),
        diff_hash: Some("diff-of-12".into()),
        carries_to: None,
        rebasing_from: None,
    })
}

fn entered() -> Option<ReleaseCandidate> {
    Some(ReleaseCandidate {
        entered_at: NOW.into(),
        state: ReleaseState::Pending,
        verified: None,
        landing: None,
        releasing: None,
    })
}

fn fixing_ci() -> Task {
    Task {
        phase: TaskPhase::AgentRunning,
        active_container_id: Some(CONTAINER_ID.into()),
        active_step: Some(TaskStep::FixCi),
        attempts: vec![attempt(TaskStep::FixCi)],
        ..linked_task()
    }
}

fn diff_hash_fetches(harness: &Harness) -> Vec<String> {
    harness.read(|world| world.diff_hash_fetches.clone())
}

fn assert_unrecorded(harness: &Harness) {
    assert_eq!(harness.only_task().approval, None);
    assert_eq!(harness.only_task().release_candidate, None);
}

#[test]
fn runs_on_its_own_30_second_interval() {
    assert_eq!(APPROVAL_POLL_INTERVAL_MS, 30_000);
}

#[tokio::test]
async fn records_an_approval_and_enters_the_release_candidate_pool_while_the_task_is_busy() {
    for busy in [
        waiting(),
        Task { phase: TaskPhase::Rebasing, ..linked_task() },
        linked_task(),
        fixing_ci(),
        Task { phase: TaskPhase::Paused, ..linked_task() },
        Task { phase: TaskPhase::Failed, error: Some("Step 'fix_ci' hit its spawn cap".into()), ..linked_task() },
    ] {
        let harness = harness([busy.clone()], vec![forge_approval()]);
        poll(&harness).await;

        let stored = harness.only_task();
        let expected =
            Task { approval: recorded(), release_candidate: entered(), updated_at: stored.updated_at.clone(), ..busy };
        assert_eq!(stored, expected);
        assert_eq!(harness.task_broadcasts(), [stored]);
        assert_eq!(
            harness.read(|world| world.approval_listings.clone()),
            [(RepoSource::Github, "acme/widgets".to_string(), vec!["12".to_string()])]
        );
    }
}

#[tokio::test]
async fn records_nothing_while_no_human_has_approved() {
    let unapproved = ReviewRequestApproval { human_approved_at: None, ..forge_approval() };
    let harness = harness([waiting()], vec![unapproved]);
    poll(&harness).await;

    assert_unrecorded(&harness);
    assert!(diff_hash_fetches(&harness).is_empty());
    assert!(harness.events().is_empty());
}

#[tokio::test]
async fn records_nothing_when_the_approval_predates_the_last_cancellation_and_records_a_later_one() {
    let cancelled = Task { approval_cancelled_at: Some("2026-08-20T11:58:00.000Z".into()), ..waiting() };
    let harness = harness([cancelled], vec![forge_approval()]);
    poll(&harness).await;

    assert_unrecorded(&harness);
    assert!(harness.events().is_empty());

    harness.edit(|world| world.approvals[0].human_approved_at = Some("2026-08-20T11:59:00.000Z".into()));
    poll(&harness).await;

    assert_eq!(harness.only_task().approval, recorded());
}

#[tokio::test]
async fn does_not_resurrect_an_approval_cancelled_while_the_forge_was_being_asked() {
    for op in [Op::ListApprovals, Op::GetDiffHash] {
        let harness = harness([waiting()], vec![forge_approval()]);
        harness.during(op, |deps| {
            deps.store.update("task-1", |task| task.approval_cancelled_at = Some(NOW.into()));
        });
        poll(&harness).await;

        assert_unrecorded(&harness);
    }
}

#[tokio::test]
async fn skips_a_task_deleted_between_the_fetch_and_the_write() {
    let harness = harness([waiting()], vec![forge_approval()]);
    harness.during(Op::GetDiffHash, |deps| deps.store.remove("task-1"));
    poll(&harness).await;

    assert_eq!(diff_hash_fetches(&harness), ["12"]);
    assert!(harness.deps.store.list().is_empty());
    assert!(harness.task_broadcasts().is_empty());
}

#[tokio::test]
async fn skips_a_task_that_merged_between_the_fetch_and_the_write() {
    let harness = harness([waiting()], vec![forge_approval()]);
    harness.during(Op::GetDiffHash, |deps| {
        deps.store.update("task-1", |task| task.phase = TaskPhase::CheckingClosure);
    });
    poll(&harness).await;

    assert_unrecorded(&harness);
}

#[tokio::test]
async fn does_not_enter_a_merged_pr_mr_into_the_pool_while_its_task_is_paused_before_the_closure_check() {
    let harness = harness(
        [Task { phase: TaskPhase::Paused, merged_at: Some(NOW.into()), ..linked_task() }],
        vec![forge_approval()],
    );
    poll(&harness).await;

    assert_unrecorded(&harness);
}

#[tokio::test]
async fn neither_enters_the_pool_twice_nor_restarts_the_cooldown_on_repeat_polls() {
    let harness = harness([waiting()], vec![forge_approval()]);
    poll(&harness).await;
    harness.advance(TimeDelta::minutes(1));
    poll(&harness).await;
    poll(&harness).await;

    assert_eq!(harness.only_task().approval, recorded());
    assert_eq!(harness.only_task().release_candidate, entered());
    assert_eq!(harness.task_broadcasts().len(), 1);
    assert_eq!(diff_hash_fetches(&harness), ["12"]);
}

#[tokio::test]
async fn keeps_the_approval_time_and_the_pool_slot_when_the_forge_still_approves_a_head_that_moved() {
    let harness = harness([waiting()], vec![forge_approval()]);
    poll(&harness).await;
    harness.advance(TimeDelta::minutes(1));
    harness.edit(|world| world.approvals[0].head_sha = "def456".into());
    poll(&harness).await;

    let moved = recorded().map(|approval| TaskApproval { head_sha: "def456".into(), ..approval });
    assert_eq!(harness.only_task().approval, moved);
    assert_eq!(harness.only_task().release_candidate, entered());
}

#[tokio::test]
async fn leaves_alone_an_approval_whose_carried_or_rebasing_head_already_covers_the_forges_head() {
    let older = TaskApproval {
        approved_at: "2026-08-20T11:00:00.000Z".into(),
        head_sha: "older".into(),
        diff_hash: Some("diff-older".into()),
        carries_to: None,
        rebasing_from: None,
    };
    for approval in [
        TaskApproval { carries_to: Some("abc123".into()), ..older.clone() },
        TaskApproval { rebasing_from: Some("abc123".into()), ..older },
    ] {
        let harness = harness([Task { approval: Some(approval.clone()), ..waiting() }], vec![forge_approval()]);
        poll(&harness).await;

        assert_eq!(harness.only_task().approval, Some(approval));
        assert!(harness.events().is_empty());
    }
}

fn from_fork() -> ReviewRequestApproval {
    ReviewRequestApproval { from_fork: true, ..forge_approval() }
}

#[tokio::test]
async fn fails_an_idle_task_whose_approved_pr_mr_comes_from_a_fork_without_entering_the_pool() {
    let harness = harness([waiting()], vec![from_fork()]);
    poll(&harness).await;

    let task = harness.only_task();
    assert_eq!(task.phase, TaskPhase::Failed);
    assert_eq!(
        task.error.as_deref(),
        Some(
            "#12 comes from a fork, so its branch cannot be stacked with the other release candidates — merge it by hand"
        )
    );
    assert_unrecorded(&harness);
    assert!(diff_hash_fetches(&harness).is_empty());
    assert_eq!(harness.task_broadcasts().len(), 1);
}

#[tokio::test]
async fn leaves_a_fork_pr_mr_for_the_pipeline_to_fail_while_an_agent_is_working_on_it() {
    let harness = harness([fixing_ci()], vec![from_fork()]);
    poll(&harness).await;

    assert_eq!(harness.only_task().phase, TaskPhase::AgentRunning);
    assert_unrecorded(&harness);
    assert!(harness.events().is_empty());
}

#[tokio::test]
async fn asks_each_forge_only_about_the_pr_mrs_of_tasks_that_have_one_and_have_not_merged() {
    let holding = |id: &str, phase, review_request_id: &str| Task {
        id: id.into(),
        phase,
        review_request: Some(TaskReviewRequestRef {
            id: review_request_id.into(),
            url: "u".into(),
            source_branch: "b".into(),
        }),
        ..linked_task()
    };
    let harness = harness(
        [
            holding("open", TaskPhase::WaitingCi, "12"),
            holding("second", TaskPhase::WaitingApproval, "13"),
            Task { id: "unlinked".into(), ..task() },
            holding("merged", TaskPhase::Merged, "8"),
            holding("closing", TaskPhase::CheckingClosure, "9"),
            Task {
                repo_source: RepoSource::Gitlab,
                repo_full_name: "acme/gadgets".into(),
                ..holding("gitlab", TaskPhase::WaitingCi, "5")
            },
            Task { id: "unlinked-elsewhere".into(), repo_full_name: "acme/empty".into(), ..task() },
        ],
        Vec::new(),
    );
    poll(&harness).await;

    assert_eq!(
        harness.read(|world| world.approval_listings.clone()),
        [
            (RepoSource::Github, "acme/widgets".to_string(), vec!["12".to_string(), "13".to_string()]),
            (RepoSource::Gitlab, "acme/gadgets".to_string(), vec!["5".to_string()]),
        ]
    );
}

#[tokio::test]
async fn reports_a_forge_failure_after_still_polling_the_other_repositories() {
    let harness = harness(
        [
            Task { id: "a".into(), ..waiting() },
            Task { id: "b".into(), repo_full_name: "acme/gadgets".into(), ..waiting() },
        ],
        Vec::new(),
    );
    harness.fail(Op::ListApprovals, "GitHub API error: 502 Bad Gateway");

    let failure = run_approval_poll(&harness.deps).await.unwrap_err();

    assert_eq!(failure.to_string(), "Approval poll failed for 2 of 2 repositories");
    assert_eq!(harness.read(|world| world.approval_listings.len()), 2);
    for id in ["a", "b"] {
        assert_eq!(harness.task(id).error, None);
        assert_eq!(harness.task(id).consecutive_errors, 0);
    }
}
