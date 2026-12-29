use crc_protocol::{
    FinishedObservation, InstanceState, MemberReleaseState, MergeMethod, PerStep, RepoReviewRequest, RepoSource,
    ReviewRequestCiState, Task, TaskPhase, TaskStep, is_pool_terminal, release_state_of,
};

use super::pipeline_support::*;
use crate::testing::fakes::{Harness, Op};
use crate::testing::fixtures::{NOW, RECENT_START, code_status};

const RESTACK_REQUESTED_AT: &str = "2026-08-20T09:00:00.000Z";

fn with_forge(tasks: impl IntoIterator<Item = Task>, snapshot: Vec<RepoReviewRequest>, approved: &[&str]) -> Harness {
    Harness::new(tasks).with(|world| {
        world.snapshot = snapshot;
        for id in approved {
            world.forge_approved_at.insert(id.to_string(), HUMAN_APPROVED_AT.into());
        }
    })
}

fn onto(id: &str, target_branch: &str) -> RepoReviewRequest {
    RepoReviewRequest { target_branch: target_branch.into(), ..pull_request(id) }
}

fn owing_restack(task: Task) -> Task {
    Task { restack: restack(RESTACK_REQUESTED_AT, true), ..task }
}

#[tokio::test]
async fn stacks_an_approved_task_on_a_blocked_one_below_it_retargets_then_rebases_through_the_forge() {
    let harness = with_forge(
        [approved_candidate("13", 1), revoked_candidate("12", 0)],
        vec![pull_request("12"), pull_request("13")],
        &["13"],
    );
    harness.tick().await;

    assert_eq!(harness.task("task-12").phase, TaskPhase::WaitingApproval);
    assert_eq!(retargeted(&harness), pairs(&[("13", "feature-12")]));
    assert!(merged(&harness).is_empty());

    edit_item(&harness, "13", |item| {
        item.target_branch = "feature-12".into();
        item.needs_rebase = true;
    });
    harness.tick().await;

    assert_eq!(rebased(&harness), ["13"]);
    assert!(spawns(&harness).is_empty());
    assert_eq!(harness.task("task-13").approval.unwrap().rebasing_from.as_deref(), Some("head-13"));
}

#[tokio::test]
async fn never_merges_a_stacked_task_into_its_parents_branch_and_records_what_it_was_verified_on() {
    let harness = with_forge(
        [revoked_candidate("12", 0), approved_candidate("13", 1)],
        vec![pull_request("12"), onto("13", "feature-12")],
        &["13"],
    );
    harness.tick().await;

    let upper = harness.task("task-13");
    assert!(merged(&harness).is_empty());
    assert_eq!(upper.phase, TaskPhase::WaitingRelease);
    assert_eq!(upper.release_candidate.unwrap().verified, verified("head-13", "head-12"));
}

#[tokio::test]
async fn leaves_a_stale_stacked_task_alone_while_the_task_below_it_is_still_waiting_on_ci() {
    let lower = RepoReviewRequest { ci_state: ReviewRequestCiState::Running, ..pull_request("12") };
    let harness =
        with_forge([candidate_task("12", 0), approved_candidate("13", 1)], vec![lower, pull_request("13")], &["13"]);
    harness.tick().await;

    assert!(retargeted(&harness).is_empty());
    assert!(rebased(&harness).is_empty());
    assert_eq!(harness.task("task-13").phase, TaskPhase::WaitingRelease);
}

#[tokio::test]
async fn restacks_onto_main_and_waits_for_ci_when_something_else_landed_after_the_parent() {
    let mut task = approved_candidate("13", 0);
    task.release_candidate.as_mut().unwrap().landing = landing("merge-of-12", "head-13", None);
    let harness = with_forge([task], vec![RepoReviewRequest { needs_rebase: true, ..pull_request("13") }], &["13"])
        .with(|world| world.main_tip_sha = "someone-elses-commit".into());
    harness.tick().await;

    assert!(merged(&harness).is_empty());
    assert_eq!(rebased(&harness), ["13"]);
    assert_eq!(harness.only_task().phase, TaskPhase::Rebasing);
}

#[tokio::test]
async fn keeps_a_task_whose_approval_was_withdrawn_in_the_stack_blocking_the_tasks_above_it() {
    let harness = with_forge(
        [revoked_candidate("12", 0), approved_candidate("13", 1)],
        vec![pull_request("12"), onto("13", "feature-12")],
        &["12", "13"],
    );
    ticks(&harness, 2).await;

    let bottom = harness.task("task-12");
    assert!(merged(&harness).is_empty());
    assert!(bottom.release_candidate.is_some());
    assert_eq!(bottom.phase, TaskPhase::WaitingApproval);
}

#[tokio::test]
async fn blocks_the_stack_behind_a_failed_task() {
    let bottom = Task { phase: TaskPhase::Failed, ..candidate_task("12", 0) };
    let harness = with_forge([bottom, approved_candidate("13", 1)], vec![onto("13", "feature-12")], &["13"]);
    harness.tick().await;

    let upper = harness.task("task-13");
    assert!(merged(&harness).is_empty());
    assert_eq!(upper.phase, TaskPhase::WaitingRelease);
    assert_eq!(release_state_of(&upper), MemberReleaseState::Blocked);
    assert!(is_pool_terminal(&harness.deps.store.list().iter().collect::<Vec<_>>()));
}

#[tokio::test]
async fn sends_a_restack_agent_after_a_task_below_was_removed_naming_the_branch_whose_commits_must_go() {
    let harness = with_forge([owing_restack(candidate_task("13", 0))], vec![onto("13", "feature-12")], &[]);
    harness.tick().await;
    assert_eq!(retargeted(&harness), pairs(&[("13", "main")]));

    edit_item(&harness, "13", |item| item.target_branch = "main".into());
    harness.tick().await;

    assert_eq!(spawns(&harness), [("task-13".to_string(), TaskStep::Rebase)]);
    let prompt = first_prompt(&harness);
    assert!(prompt.starts_with("Pull request #13 at "));
    assert!(prompt.contains("has been restacked"));
    assert!(prompt.contains("their branches: `feature-12`"));
    assert!(prompt.contains("onto `origin/main`"));
}

#[tokio::test]
async fn moves_a_task_removed_from_the_stack_back_onto_main_before_restacking_it() {
    let harness = with_forge([owing_restack(reviewed_task("13"))], vec![onto("13", "feature-12")], &[]);
    harness.tick().await;

    assert_eq!(retargeted(&harness), pairs(&[("13", "main")]));
}

#[tokio::test]
async fn restacks_bottom_up_a_task_above_one_still_awaiting_its_own_restack_waits_its_turn() {
    let harness = with_forge(
        [owing_restack(candidate_task("13", 0)), owing_restack(candidate_task("14", 1))],
        vec![pull_request("13"), onto("14", "feature-13")],
        &[],
    );
    harness.tick().await;

    assert_eq!(spawns(&harness), [("task-13".to_string(), TaskStep::Rebase)]);
    assert!(first_prompt(&harness).contains("#13"));
    assert_eq!(harness.task("task-14").phase, TaskPhase::WaitingRelease);
}

#[tokio::test]
async fn does_not_treat_a_releasing_task_that_lands_while_still_owing_a_restack_as_settled_for_the_task_above_it() {
    let mut lower = owing_restack(approved_candidate("13", 0));
    let slot = lower.release_candidate.as_mut().unwrap();
    slot.landing = landing("main-tip", "head-13", None);
    slot.releasing = releasing();
    let mut upper = owing_restack(approved_candidate("14", 1));
    upper.release_candidate.as_mut().unwrap().releasing = releasing();
    let harness = with_forge([lower, upper], stacked_pull_requests(&["13", "14"]), &[]);
    harness.tick().await;

    assert!(spawns(&harness).is_empty());
    assert_eq!(harness.task("task-14").phase, TaskPhase::WaitingRelease);
    assert_eq!(merged(&harness), ["13"]);
    assert_eq!(releasing_of(&harness, ["14"]), [releasing()]);
}

fn finishing_restack(requested_at: &str) -> Harness {
    let mut agent = running(TaskStep::Rebase);
    agent.attempts[0].head_sha_before = Some("head-13".into());
    agent.attempts[0].finished_observation =
        Some(FinishedObservation { head_sha: "abc123".into(), observed_at: RECENT_START.into() });
    let task = Task {
        restack: restack(requested_at, true),
        phase: agent.phase,
        active_container_id: agent.active_container_id,
        active_step: agent.active_step,
        attempts: agent.attempts,
        attempts_by_step: PerStep { implement: 1, rebase: 1, ..PerStep::default() },
        ..candidate_task("13", 0)
    };
    let harness = with_agent([task], InstanceState::Finished).with(|world| {
        world.snapshot = vec![RepoReviewRequest { ci_state: ReviewRequestCiState::Pending, ..pull_request("13") }];
    });
    report_code(&harness, code_status(Some(linked("13", "feature-13"))));
    harness
}

#[tokio::test]
async fn clears_the_pending_restack_once_the_rebase_agent_finishes() {
    let harness = finishing_restack(RESTACK_REQUESTED_AT);
    harness.tick().await;

    assert_eq!(harness.only_task().restack, None);
    assert_eq!(harness.only_task().active_container_id, None);
}

#[tokio::test]
async fn keeps_a_restack_requested_after_the_finishing_rebase_agent_had_already_started() {
    let harness = finishing_restack(NOW);
    harness.tick().await;

    assert_eq!(harness.only_task().restack.unwrap().exclude_branches, ["feature-12"]);
    assert_eq!(harness.only_task().active_container_id, None);
}

#[tokio::test]
async fn requires_a_restack_of_the_remaining_stack_after_a_squash_merge_rewrites_the_parents_commits() {
    for repo_source in [RepoSource::Gitlab, RepoSource::Github] {
        let harness = with_forge(
            chain(&["12", "13"]).into_iter().map(|task| Task { repo_source, ..task }),
            vec![pull_request("12"), onto("13", "feature-12")],
            &["12", "13"],
        )
        .with(|world| world.config_file.merge_method = Some(MergeMethod::Squash));
        harness.tick().await;

        assert_eq!(merged(&harness), ["12"]);
        assert_eq!(harness.task("task-13").restack, restack(NOW, repo_source == RepoSource::Gitlab));
    }
}

fn squash_with_one_left_above_the_slice() -> Harness {
    simulated(
        [approved_candidate("12", 0), candidate_task("13", 1)],
        vec![approved_pull_request("12"), onto("13", "feature-12")],
    )
    .with(|world| world.config_file.merge_method = Some(MergeMethod::Squash))
}

#[tokio::test]
async fn lets_the_forge_rebase_a_non_conflicting_github_squash_member_left_above_the_slice_without_an_agent() {
    let harness = squash_with_one_left_above_the_slice();
    harness.tick().await;
    assert_eq!(merged(&harness), ["12"]);
    assert!(!harness.task("task-13").restack.unwrap().agent_required);

    harness.tick().await;
    assert_eq!(retargeted(&harness), pairs(&[("13", "main")]));

    edit_item(&harness, "13", |item| item.needs_rebase = true);
    harness.tick().await;
    assert_eq!(rebased(&harness), ["13"]);
    assert_eq!(harness.task("task-13").phase, TaskPhase::Rebasing);

    edit_item(&harness, "13", |item| {
        item.needs_rebase = false;
        item.head_sha = "head-13-rebased".into();
        item.ci_state = ReviewRequestCiState::Running;
    });
    harness.tick().await;

    assert_eq!(harness.task("task-13").restack, None);
    assert_eq!(harness.task("task-13").forge_rebase, None);
    assert!(spawns(&harness).is_empty());
}

#[tokio::test]
async fn gives_a_conflicting_github_squash_member_left_above_the_slice_the_restack_prompt_naming_the_merged_branch() {
    let harness = squash_with_one_left_above_the_slice().with(|world| world.simulated = conflicting());
    ticks(&harness, 3).await;

    assert_eq!(merged(&harness), ["12"]);
    assert!(rebased(&harness).is_empty());
    assert_eq!(spawns(&harness), [("task-13".to_string(), TaskStep::Rebase)]);
    assert!(first_prompt(&harness).contains("has been restacked"));
    assert!(first_prompt(&harness).contains("their branches: `feature-12`"));
}

#[tokio::test]
async fn records_a_failed_content_comparison_after_a_merge_on_the_member_that_got_no_landing_not_on_the_merged_task() {
    let harness = simulated(chain(&["12", "13"]), stacked_pull_requests(&["12", "13"]));
    harness.fail(Op::HaveSameTree, "compare failed with 502");
    harness.tick().await;

    let bottom = harness.task("task-12");
    assert_eq!(merged(&harness), ["12"]);
    assert_eq!(bottom.phase, TaskPhase::CheckingClosure);
    assert_eq!(bottom.error, None);
    assert_eq!(bottom.consecutive_errors, 0);
    assert_eq!(harness.task("task-13").error.as_deref(), Some("compare failed with 502"));
    assert_eq!(landing_of(&harness, "13"), None);
    assert_eq!(releasing_of(&harness, ["13"]), [releasing_now()]);
}

#[tokio::test]
async fn leaves_the_stack_out_of_the_picture_for_tasks_in_other_repositories() {
    let other =
        Task { repo_full_name: "acme/gadgets".into(), approval: Some(approval_at("13")), ..reviewed_task("13") };
    let harness =
        with_forge([revoked_candidate("12", 0), other], vec![pull_request("12"), pull_request("13")], &["13"]);
    harness.tick().await;

    assert_eq!(merged(&harness), ["13"]);
}
