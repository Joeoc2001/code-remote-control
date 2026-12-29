use crc_protocol::time::iso;
use crc_protocol::{
    ClosureNotice, InstanceState, RepoReviewRequest, RepoSource, ReviewRequestCiState, ReviewRequestKind, Task,
    TaskApproval, TaskPhase, TaskStep,
};

use super::pipeline_support::*;
use crate::forge::ReviewRequestApproval;
use crate::tasks::approval::withdraw_approval;
use crate::tasks::approval_poll::run_approval_poll;
use crate::tasks::scheduler::HELD_CONTAINER_SUFFIX;
use crate::testing::fakes::{Harness, Op};
use crate::testing::fixtures::{
    CONTAINER_ID, CONTAINER_NAME, NOW, RECENT_START, code_status, linked_ref, linked_task, review_request, task,
    text_task, work_item,
};

const APPROVED_AT: &str = "2026-08-20T11:00:00.000Z";
const PUSHING_STEPS: [TaskStep; 4] =
    [TaskStep::Implement, TaskStep::Rebase, TaskStep::FixCi, TaskStep::AddressComments];

fn stored_approval() -> TaskApproval {
    approval(APPROVED_AT, "abc123")
}

fn carried_to(head_sha: &str) -> TaskApproval {
    TaskApproval { carries_to: Some(head_sha.into()), ..stored_approval() }
}

fn recorded_now(head_sha: &str) -> TaskApproval {
    approval(NOW, head_sha)
}

fn at_head(head_sha: &str) -> RepoReviewRequest {
    RepoReviewRequest { head_sha: head_sha.into(), ..review_request() }
}

fn pending() -> RepoReviewRequest {
    RepoReviewRequest { ci_state: ReviewRequestCiState::Pending, ..review_request() }
}

fn human_approved(approved_at: &str) -> RepoReviewRequest {
    RepoReviewRequest { human_approved_at: Some(approved_at.into()), ..review_request() }
}

fn merge_request(head_sha: &str) -> RepoReviewRequest {
    RepoReviewRequest { kind: ReviewRequestKind::MergeRequest, ..at_head(head_sha) }
}

fn show(harness: &Harness, item: RepoReviewRequest) {
    harness.edit(|world| world.snapshot = vec![item]);
}

fn agent_in(step: TaskStep) -> Task {
    let mut task = running(step);
    task.attempts[0].head_sha_before = Some("abc123".into());
    task.attempts[0].closure_notice =
        (step == TaskStep::Implement).then(|| ClosureNotice { closes_work_item: true, sent_at: RECENT_START.into() });
    task.approval = Some(stored_approval());
    task
}

fn finishing(task: Task, is_material: Option<bool>) -> Harness {
    let harness = with_agent([task], InstanceState::Finished);
    let mut status = code_status(Some(linked_ref()));
    status.is_material_change = is_material;
    report_code(&harness, status);
    show(&harness, pending());
    harness
}

fn push_head(harness: &Harness, head_sha: &str) {
    harness.edit(|world| world.code_status.get_mut(CONTAINER_NAME).unwrap().head_sha = head_sha.into());
}

fn reviewed_with(approval: Option<TaskApproval>, head_sha: &str) -> Task {
    Task {
        last_reviewed_sha: Some(head_sha.into()),
        last_reviewed_diff_hash: Some("diff-hash-1".into()),
        approval,
        ..linked_task()
    }
}

fn on_gitlab(task: Task) -> Task {
    Task { repo_source: RepoSource::Gitlab, ..task }
}

fn assert_waits_for_a_human(harness: &Harness) {
    let task = harness.only_task();
    assert!(merged(harness).is_empty());
    assert!(approved(harness).is_empty());
    assert_eq!(task.approval, None);
    assert_eq!(task.phase, TaskPhase::WaitingApproval);
}

#[tokio::test]
async fn records_what_a_finished_agent_reported_in_is_material_on_its_attempt() {
    for step in PUSHING_STEPS {
        let harness = finishing(agent_in(step), Some(true));
        ticks(&harness, 2).await;

        let task = harness.only_task();
        assert_eq!(removed(&harness), [CONTAINER_ID], "{step}");
        assert_eq!(task.attempts[0].error, None, "{step}");
        assert_eq!(task.attempts[0].is_material, Some(true), "{step}");
    }
}

#[tokio::test]
async fn holds_the_agent_when_it_finished_without_writing_is_material() {
    for step in PUSHING_STEPS {
        let harness = finishing(agent_in(step), None);
        ticks(&harness, 2).await;

        let task = harness.only_task();
        assert_eq!(task.phase, TaskPhase::Failed, "{step}");
        assert_eq!(
            task.error,
            Some(format!("Agent finished without writing true/false to /run/crc-is-material{HELD_CONTAINER_SUFFIX}"))
        );
        assert!(removed(&harness).is_empty());
        assert_eq!(task.active_container_id.as_deref(), Some(CONTAINER_ID));
        assert_eq!(task.attempts[0].finished_at, None);
        assert_eq!(task.attempts[0].is_material, None);
        assert_eq!(task.approval, Some(stored_approval()));
    }
}

#[tokio::test]
async fn neither_asks_a_review_or_create_issue_agent_for_is_material_nor_records_one() {
    for step in [TaskStep::Review, TaskStep::CreateIssue] {
        let mut task = agent_in(step);
        if step == TaskStep::CreateIssue {
            task.work_item = None;
            task.source_text = Some("Add widgets".into());
            task.review_request = None;
        }
        let harness = finishing(task, None);
        let mut status = code_status(None);
        status.created_issue_url = Some(work_item().url);
        status.is_material_change = Some(true);
        report_code(&harness, status);
        ticks(&harness, 2).await;

        let task = harness.only_task();
        assert_eq!(removed(&harness), [CONTAINER_ID], "{step}");
        assert_eq!(task.attempts[0].error, None);
        assert_eq!(task.attempts[0].is_material, None);
        assert_eq!(task.approval, Some(stored_approval()));
    }
}

#[tokio::test]
async fn cancels_the_stored_approval_and_withdraws_crcs_approval_on_the_forge_when_an_agent_reports_a_material_change()
{
    let harness = finishing(agent_in(TaskStep::AddressComments), Some(true));
    ticks(&harness, 2).await;

    assert_eq!(harness.only_task().approval, None);
    assert_eq!(unapproved(&harness), ["12"]);
}

#[tokio::test]
async fn keeps_the_agents_container_and_the_approval_when_withdrawing_the_forge_approval_fails() {
    let error = "GitHub API error (using GITHUB_MERGE_TOKEN): 403 Forbidden";
    let harness = finishing(agent_in(TaskStep::AddressComments), Some(true));
    harness.fail(Op::Unapprove, error);
    ticks(&harness, 2).await;

    let task = harness.only_task();
    assert_eq!(task.error.as_deref(), Some(error));
    assert!(removed(&harness).is_empty());
    assert_eq!(task.active_container_id.as_deref(), Some(CONTAINER_ID));
    assert_eq!(task.approval, Some(stored_approval()));
}

#[tokio::test]
async fn does_not_merge_a_material_change_on_the_strength_of_crcs_own_earlier_re_approval() {
    let mut task = agent_in(TaskStep::AddressComments);
    task.last_reviewed_sha = Some("abc123".into());
    task.last_reviewed_diff_hash = Some("diff-hash-1".into());
    task.attempts_by_step.review = 1;
    task.attempts[0].head_sha_before = None;
    let harness = finishing(task, Some(true)).with(|world| {
        world.forge_approved_at.insert("12".into(), HUMAN_APPROVED_AT.into());
    });
    ticks(&harness, 2).await;
    assert_eq!(harness.only_task().active_container_id, None);

    show(&harness, review_request());
    harness.tick().await;

    assert_eq!(unapproved(&harness), ["12"]);
    assert_waits_for_a_human(&harness);
}

#[tokio::test]
async fn does_not_merge_after_a_manual_revoke_that_follows_crc_re_approving_and_the_merge_being_refused() {
    let harness = Harness::new([reviewed_with(Some(carried_to("rebased789")), "rebased789")]);
    show(&harness, at_head("rebased789"));
    harness.fail(Op::Merge, "merge refused");

    harness.tick().await;
    assert_eq!(approved(&harness), pairs(&[("12", "rebased789")]));
    harness.tick().await;
    assert_eq!(harness.only_task().error.as_deref(), Some("merge refused"));

    harness.recover(Op::Merge);
    withdraw_approval(&harness.deps, "task-1").await.unwrap();
    harness.tick().await;

    let task = harness.only_task();
    assert_eq!(unapproved(&harness), ["12"]);
    assert!(merged(&harness).is_empty());
    assert_eq!(task.approval, None);
    assert_eq!(task.phase, TaskPhase::WaitingApproval);
}

#[tokio::test]
async fn clears_the_approval_once_the_pr_mr_has_merged() {
    let harness = Harness::new([reviewed_with(Some(stored_approval()), "abc123")]);
    show(&harness, human_approved(HUMAN_APPROVED_AT));
    harness.tick().await;

    let task = harness.only_task();
    assert_eq!(merged(&harness), ["12"]);
    assert_eq!(task.phase, TaskPhase::CheckingClosure);
    assert_eq!(task.approval, None);
}

#[tokio::test]
async fn carries_the_stored_approval_onto_exactly_the_head_a_non_material_change_pushed() {
    let harness = finishing(agent_in(TaskStep::Rebase), Some(false));
    push_head(&harness, "nitfix456");
    ticks(&harness, 2).await;

    assert_eq!(harness.only_task().approval, Some(carried_to("nitfix456")));
}

#[tokio::test]
async fn carries_the_approval_onto_the_full_sha_the_forge_reports_not_the_short_sha_the_container_displays() {
    let approved_sha = "0123456789abcdef0123456789abcdef01234567";
    let pushed_sha = "89abcdef0123456789abcdef0123456789abcdef";
    let mut task = agent_in(TaskStep::Rebase);
    task.attempts[0].head_sha_before = Some(approved_sha.into());
    task.approval = Some(approval(APPROVED_AT, approved_sha));
    let harness = finishing(task, Some(false));
    push_head(&harness, pushed_sha);
    harness.edit(|world| world.code_status.get_mut(CONTAINER_NAME).unwrap().commit_sha = pushed_sha[..7].into());
    ticks(&harness, 2).await;
    assert_eq!(harness.only_task().approval.unwrap().carries_to.as_deref(), Some(pushed_sha));

    edit(&harness, "task-1", |task| {
        task.last_reviewed_sha = Some(pushed_sha.into());
        task.last_reviewed_diff_hash = Some("diff-hash-2".into());
    });
    show(&harness, at_head(pushed_sha));
    ticks(&harness, 2).await;

    assert_eq!(approved(&harness), pairs(&[("12", pushed_sha)]));
    assert_eq!(merged(&harness), ["12"]);
}

#[tokio::test]
async fn does_not_carry_the_approval_onto_an_outside_push_that_lands_after_a_non_material_change() {
    let harness = finishing(agent_in(TaskStep::AddressComments), Some(false));
    push_head(&harness, "nitfix456");
    ticks(&harness, 2).await;
    let task = harness.only_task();
    assert_eq!(task.active_container_id, None);
    assert_eq!(task.approval, Some(carried_to("nitfix456")));

    edit(&harness, "task-1", |task| {
        task.last_reviewed_sha = Some("outside999".into());
        task.last_reviewed_diff_hash = Some("diff-hash-3".into());
    });
    show(&harness, at_head("outside999"));
    harness.tick().await;

    assert_waits_for_a_human(&harness);
}

#[tokio::test]
async fn carries_a_carried_over_approval_through_a_further_non_material_change() {
    let mut task = agent_in(TaskStep::FixCi);
    task.attempts[0].head_sha_before = Some("nitfix456".into());
    task.approval = Some(carried_to("nitfix456"));
    let harness = finishing(task, Some(false));
    push_head(&harness, "cifix789");
    ticks(&harness, 2).await;

    assert_eq!(harness.only_task().approval, Some(carried_to("cifix789")));
}

#[tokio::test]
async fn keeps_the_approval_pinned_when_a_non_material_agent_started_from_a_head_nobody_approved() {
    for step in [TaskStep::AddressComments, TaskStep::FixCi] {
        let mut task = agent_in(step);
        task.last_reviewed_sha = Some("pushed789".into());
        task.last_reviewed_diff_hash = Some("diff-hash-2".into());
        task.attempts[0].head_sha_before = Some("pushed789".into());
        let harness = finishing(task, Some(false));
        ticks(&harness, 2).await;
        let task = harness.only_task();
        assert_eq!(task.active_container_id, None);
        assert_eq!(task.approval, Some(stored_approval()));

        edit(&harness, "task-1", |task| task.last_reviewed_sha = Some("nitfix999".into()));
        show(&harness, at_head("nitfix999"));
        harness.tick().await;

        assert_waits_for_a_human(&harness);
    }
}

#[tokio::test]
async fn keeps_the_approval_pinned_across_a_forge_rebase_of_a_head_nobody_approved() {
    let task = Task {
        last_reviewed_diff_hash: Some("diff-hash-2".into()),
        ..on_gitlab(reviewed_with(Some(stored_approval()), "pushed789"))
    };
    let harness = Harness::new([task]).with(|world| world.diff_hash = Some("diff-hash-2".into()));
    show(&harness, RepoReviewRequest { needs_rebase: true, ..merge_request("pushed789") });
    harness.tick().await;
    assert_eq!(rebased(&harness), ["12"]);
    assert_eq!(harness.only_task().approval, Some(stored_approval()));

    show(&harness, merge_request("rebased789"));
    harness.tick().await;
    assert_eq!(harness.only_task().last_reviewed_sha.as_deref(), Some("rebased789"));
    harness.tick().await;

    assert_waits_for_a_human(&harness);
}

#[tokio::test]
async fn does_not_re_record_an_approval_another_human_left_on_the_forge_once_a_material_change_cancelled_it() {
    let task = Task { last_reviewed_sha: Some("abc123".into()), ..agent_in(TaskStep::AddressComments) };
    let harness = finishing(task, Some(true));
    ticks(&harness, 2).await;
    assert_eq!(harness.only_task().approval, None);
    assert_eq!(harness.only_task().approval_cancelled_at.as_deref(), Some(NOW));

    show(&harness, human_approved(APPROVED_AT));
    harness.tick().await;
    assert_waits_for_a_human(&harness);

    show(&harness, human_approved("2026-08-20T12:05:00.000Z"));
    harness.tick().await;
    harness.tick_after_cooldown().await;

    assert_eq!(merged(&harness), ["12"]);
}

#[tokio::test]
async fn does_not_record_a_forge_approval_crc_had_not_stored_yet_once_a_material_change_lands() {
    let task = Task { last_reviewed_sha: Some("abc123".into()), approval: None, ..agent_in(TaskStep::FixCi) };
    let harness = finishing(task, Some(true));
    ticks(&harness, 2).await;
    assert_eq!(harness.only_task().approval_cancelled_at.as_deref(), Some(NOW));
    assert!(unapproved(&harness).is_empty());

    show(&harness, human_approved(APPROVED_AT));
    harness.tick().await;

    assert_waits_for_a_human(&harness);
}

#[tokio::test]
async fn does_not_re_record_an_approval_another_human_left_on_the_forge_after_a_manual_revoke() {
    let harness = Harness::new([reviewed_with(Some(stored_approval()), "abc123")]);
    show(&harness, human_approved(APPROVED_AT));

    withdraw_approval(&harness.deps, "task-1").await.unwrap();
    harness.tick().await;

    assert_waits_for_a_human(&harness);
}

async fn poll_sees_approval(harness: &Harness, head_sha: &str) {
    harness.edit(|world| {
        world.approvals = vec![ReviewRequestApproval {
            id: "12".into(),
            reference: "#12".into(),
            head_sha: head_sha.into(),
            from_fork: false,
            human_approved_at: Some(minutes_ago(1)),
        }];
    });
    run_approval_poll(&harness.deps).await.unwrap();
}

#[tokio::test]
async fn withdraws_an_approval_the_poll_recorded_mid_attempt_when_the_agent_reports_a_material_change_keeping_the_pool_slot()
 {
    let harness = finishing(Task { approval: None, ..agent_in(TaskStep::FixCi) }, Some(true));

    poll_sees_approval(&harness, "abc123").await;
    assert_eq!(harness.only_task().approval, Some(recorded_now("abc123")));
    assert_eq!(harness.only_task().phase, TaskPhase::AgentRunning);
    ticks(&harness, 2).await;

    let task = harness.only_task();
    assert_eq!(task.approval, None);
    assert_eq!(task.approval_cancelled_at.as_deref(), Some(NOW));
    assert_eq!(unapproved(&harness), ["12"]);
    assert_eq!(task.release_candidate.unwrap().entered_at, NOW);

    poll_sees_approval(&harness, "abc123").await;
    assert_eq!(harness.only_task().approval, None);
}

#[tokio::test]
async fn carries_an_approval_the_poll_recorded_mid_attempt_across_a_non_material_change() {
    let harness = finishing(Task { approval: None, ..agent_in(TaskStep::FixCi) }, Some(false));
    push_head(&harness, "cifix789");

    poll_sees_approval(&harness, "abc123").await;
    ticks(&harness, 2).await;

    let task = harness.only_task();
    assert_eq!(task.approval, Some(TaskApproval { carries_to: Some("cifix789".into()), ..recorded_now("abc123") }));
    assert!(unapproved(&harness).is_empty());
    assert!(task.release_candidate.is_some());
}

#[tokio::test]
async fn puts_the_is_material_instruction_in_every_prompt_for_a_step_that_pushes_code_and_in_no_other() {
    let cases = [
        (TaskStep::Implement, task(), None),
        (
            TaskStep::FixCi,
            linked_task(),
            Some(RepoReviewRequest { ci_state: ReviewRequestCiState::Failed, ..review_request() }),
        ),
        (TaskStep::Rebase, linked_task(), Some(RepoReviewRequest { has_conflicts: true, ..review_request() })),
        (TaskStep::Review, linked_task(), Some(review_request())),
        (
            TaskStep::AddressComments,
            Task { last_reviewed_sha: Some("abc123".into()), ..linked_task() },
            Some(RepoReviewRequest { has_unresolved_comments: true, ..review_request() }),
        ),
        (TaskStep::CreateIssue, text_task(), None),
    ];
    for (step, task, item) in cases {
        let harness = Harness::new([task]).with(|world| world.snapshot.extend(item));
        harness.tick().await;

        assert_eq!(spawns(&harness), [("task-1".to_string(), step)]);
        let asks =
            first_prompt(&harness).contains("write `true` or `false` (and nothing else) to /run/crc-is-material");
        assert_eq!(asks, PUSHING_STEPS.contains(&step), "{step}");
    }
}

#[tokio::test]
async fn records_a_human_approval_the_first_time_it_sees_one_and_holds_the_merge_for_the_cooldown() {
    let harness = Harness::new([reviewed_with(None, "abc123")]);
    show(&harness, human_approved(HUMAN_APPROVED_AT));
    harness.tick().await;

    let task = harness.only_task();
    assert_eq!(task.approval, Some(recorded_now("abc123")));
    assert_eq!(task.release_candidate.unwrap().entered_at, NOW);
    assert_eq!(task.phase, TaskPhase::WaitingRelease);
    assert!(merged(&harness).is_empty());

    harness.tick_after_cooldown().await;

    let task = harness.only_task();
    assert_eq!(approval_when_merging(&harness), Some(recorded_now("abc123")));
    assert_eq!(task.approval, None);
    assert!(approved(&harness).is_empty());
    assert_eq!(merged(&harness), ["12"]);
    assert_eq!(task.phase, TaskPhase::CheckingClosure);
}

#[tokio::test]
async fn keeps_the_recorded_approval_when_the_merge_is_refused_and_merges_on_the_next_tick() {
    let harness = Harness::new([reviewed_with(None, "abc123")]);
    show(&harness, human_approved(HUMAN_APPROVED_AT));
    harness.fail(Op::Merge, "merge refused");
    harness.tick().await;
    harness.tick_after_cooldown().await;

    let task = harness.only_task();
    assert_eq!(task.error.as_deref(), Some("merge refused"));
    assert_eq!(task.phase, TaskPhase::Merging);
    assert_eq!(task.approval, Some(recorded_now("abc123")));

    harness.recover(Op::Merge);
    harness.tick().await;

    assert_eq!(merged(&harness), ["12"]);
    assert_eq!(harness.only_task().phase, TaskPhase::CheckingClosure);
}

#[tokio::test]
async fn re_approves_on_the_forge_at_the_new_head_and_merges_when_the_forge_reset_a_stored_approval() {
    let harness = Harness::new([on_gitlab(reviewed_with(Some(carried_to("rebased789")), "rebased789"))]);
    show(&harness, merge_request("rebased789"));
    harness.tick().await;

    assert_eq!(approved(&harness), pairs(&[("12", "rebased789")]));
    assert!(merged(&harness).is_empty());

    harness.tick().await;

    assert_eq!(merged(&harness), ["12"]);
    assert_eq!(approval_when_merging(&harness), Some(approval(APPROVED_AT, "rebased789")));
    assert_eq!(harness.only_task().approval, None);
    assert_eq!(harness.only_task().phase, TaskPhase::CheckingClosure);
}

#[tokio::test]
async fn does_not_merge_or_pin_the_approval_when_re_approving_on_the_forge_fails() {
    let error = "GitLab API error (using GITLAB_MERGE_TOKEN): 401 Unauthorized";
    let harness = Harness::new([on_gitlab(reviewed_with(Some(carried_to("rebased789")), "rebased789"))]);
    show(&harness, merge_request("rebased789"));
    harness.fail(Op::Approve, error);
    harness.tick().await;

    let task = harness.only_task();
    assert!(merged(&harness).is_empty());
    assert_eq!(task.error.as_deref(), Some(error));
    assert_eq!(task.consecutive_errors, 1);
    assert_eq!(task.approval, Some(carried_to("rebased789")));
}

#[tokio::test]
async fn revokes_a_stored_approval_and_waits_for_a_human_after_an_unexplained_push_changed_the_diff() {
    let harness = Harness::new([Task {
        last_reviewed_diff_hash: Some("diff-hash-2".into()),
        ..reviewed_with(Some(stored_approval()), "pushed789")
    }]);
    show(&harness, at_head("pushed789"));
    harness.tick().await;

    assert_waits_for_a_human(&harness);
    assert_eq!(unapproved(&harness), ["12"]);
}

#[tokio::test]
async fn records_the_approval_and_merges_once_a_gitlab_rebase_settles_with_the_forge_still_approving() {
    let mut task = on_gitlab(reviewed_with(None, "abc123"));
    task.attempts_by_step.review = 1;
    let harness = Harness::new([task]);
    let still_approved =
        RepoReviewRequest { human_approved_at: Some(HUMAN_APPROVED_AT.into()), ..merge_request("abc123") };
    show(&harness, RepoReviewRequest { needs_rebase: true, ..still_approved.clone() });
    harness.tick().await;
    assert_eq!(rebased(&harness), ["12"]);
    assert_eq!(harness.only_task().approval, None);

    show(&harness, still_approved);
    harness.tick().await;
    harness.tick_after_cooldown().await;

    assert_eq!(merged(&harness), ["12"]);
    assert_eq!(approval_when_merging(&harness), Some(recorded_now("abc123")));
    assert_eq!(harness.only_task().approval, None);
}

#[tokio::test]
async fn carries_a_recorded_approval_across_a_forge_rebase_whose_new_head_the_forge_no_longer_approves() {
    let mut task = on_gitlab(reviewed_with(Some(stored_approval()), "abc123"));
    task.attempts_by_step.review = 1;
    let harness = Harness::new([task]).with(|world| world.diff_hash = Some("diff-hash-2".into()));
    let running = |head_sha| RepoReviewRequest { ci_state: ReviewRequestCiState::Running, ..merge_request(head_sha) };
    show(
        &harness,
        RepoReviewRequest {
            human_approved_at: Some(HUMAN_APPROVED_AT.into()),
            needs_rebase: true,
            ..merge_request("abc123")
        },
    );
    harness.tick().await;
    let rebasing = TaskApproval { rebasing_from: Some("abc123".into()), ..stored_approval() };
    assert_eq!(rebased(&harness), ["12"]);
    assert_eq!(harness.only_task().approval, Some(rebasing.clone()));

    show(&harness, running("abc123"));
    harness.tick().await;
    assert_eq!(harness.only_task().approval, Some(rebasing));

    show(&harness, running("rebased789"));
    harness.tick().await;
    assert_eq!(harness.only_task().phase, TaskPhase::WaitingCi);
    assert_eq!(harness.only_task().approval, Some(carried_to("rebased789")));

    show(&harness, merge_request("rebased789"));
    harness.tick().await;
    assert_eq!(spawns(&harness), [("task-1".to_string(), TaskStep::Review)]);
    assert!(merged(&harness).is_empty());

    edit(&harness, "task-1", |task| {
        task.attempts.last_mut().unwrap().finished_at = Some(NOW.into());
        task.active_container_id = None;
        task.active_step = None;
        task.last_reviewed_sha = Some("rebased789".into());
        task.last_reviewed_diff_hash = Some("diff-hash-2".into());
    });
    ticks(&harness, 2).await;

    assert_eq!(harness.only_task().phase, TaskPhase::CheckingClosure);
    assert_eq!(approved(&harness), pairs(&[("12", "rebased789")]));
    assert_eq!(merged(&harness), ["12"]);
    assert_eq!(
        approval_when_merging(&harness),
        Some(TaskApproval { diff_hash: Some("diff-hash-2".into()), ..approval(APPROVED_AT, "rebased789") })
    );
    assert_eq!(harness.only_task().approval, None);
}

#[tokio::test]
async fn does_not_carry_the_approval_onto_an_outside_push_that_lands_after_a_forge_rebase_settled() {
    let harness = Harness::new([on_gitlab(reviewed_with(Some(stored_approval()), "abc123"))])
        .with(|world| world.diff_hash = Some("diff-hash-2".into()));
    show(&harness, RepoReviewRequest { needs_rebase: true, ..merge_request("abc123") });
    harness.tick().await;
    assert_eq!(rebased(&harness), ["12"]);

    show(&harness, RepoReviewRequest { ci_state: ReviewRequestCiState::Running, ..merge_request("rebased789") });
    harness.tick().await;
    assert_eq!(harness.only_task().approval, Some(carried_to("rebased789")));

    edit(&harness, "task-1", |task| {
        task.last_reviewed_sha = Some("outside999".into());
        task.last_reviewed_diff_hash = Some("diff-hash-3".into());
    });
    show(&harness, merge_request("outside999"));
    harness.tick().await;

    assert_waits_for_a_human(&harness);
}

#[tokio::test]
async fn clears_the_approval_when_a_new_stage_starts() {
    let harness = Harness::new([Task {
        phase: TaskPhase::CheckingClosure,
        merged_at: Some(iso(minutes_after(-60))),
        approval: Some(stored_approval()),
        ..linked_task()
    }])
    .with(|world| world.work_items = vec![work_item()]);
    harness.tick().await;

    let task = harness.only_task();
    assert_eq!(task.completed_stages.len(), 1);
    assert_eq!(task.approval, None);
}
