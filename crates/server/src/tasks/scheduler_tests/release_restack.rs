use std::sync::Arc;

use crc_protocol::{
    MergeMethod, RepoReviewRequest, RepoSource, ReviewRequestCiState, Task, TaskApproval, TaskPhase, TaskStep,
};
use parking_lot::Mutex;

use super::pipeline_support::*;
use crate::testing::fakes::{Harness, Op, SimulatedForge};

fn landed_candidate(id: &str, main_sha: &str) -> Task {
    let mut task = approved_candidate(id, 0);
    let slot = task.release_candidate.as_mut().unwrap();
    slot.landing = landing(main_sha, &format!("head-{id}"), None);
    slot.releasing = releasing();
    task
}

fn squashing(harness: Harness) -> Harness {
    harness.with(|world| world.config_file.merge_method = Some(MergeMethod::Squash))
}

fn behind(id: &str) -> Vec<RepoReviewRequest> {
    vec![RepoReviewRequest { needs_rebase: true, ..approved_pull_request(id) }]
}

fn chain_with(ids: &[&str], forge: SimulatedForge) -> Harness {
    squashing(simulated(chain(ids), stacked_pull_requests(ids))).with(|world| world.simulated = Some(forge))
}

fn assert_hands_restack_to_agent(harness: &Harness) {
    assert_eq!(spawns(harness), [("task-13".to_string(), TaskStep::Rebase)]);
    assert!(first_prompt(harness).contains("has been restacked"));
    assert!(first_prompt(harness).contains("their branches: `feature-12`"));
}

#[tokio::test]
async fn keeps_the_landing_after_a_first_refused_merge_remembering_the_refused_head_and_rebases_where_it_cannot_restack()
 {
    let harness = Harness::new([landed_candidate("13", "main-tip")]).with(|world| world.snapshot = behind("13"));
    harness.fail(Op::Merge, "branch is not up to date");
    harness.tick().await;
    assert_eq!(harness.only_task().error.as_deref(), Some("branch is not up to date"));
    assert_eq!(landing_of(&harness, "13"), landing("main-tip", "head-13", Some("head-13")));

    harness.tick().await;
    assert_eq!(rebased(&harness), ["13"]);
    assert!(restacked(&harness).is_empty());
}

#[tokio::test]
async fn retries_the_merge_of_an_up_to_date_squash_member_at_the_same_head_after_a_failed_merge_call_without_restacking_it()
 {
    let harness = squashing(Harness::new([landed_candidate("13", "main-tip")]))
        .with(|world| world.snapshot = vec![approved_pull_request("13")]);
    harness.fail(Op::Merge, "502 Bad Gateway");
    harness.tick().await;
    assert_eq!(harness.only_task().error.as_deref(), Some("502 Bad Gateway"));
    assert_eq!(landing_of(&harness, "13"), landing("main-tip", "head-13", Some("head-13")));

    harness.recover(Op::Merge);
    harness.tick().await;

    assert_eq!(merged(&harness), ["13"]);
    assert!(restacked(&harness).is_empty());
    assert!(rebased(&harness).is_empty());
    assert!(spawns(&harness).is_empty());
}

#[tokio::test]
async fn restacks_a_squash_member_once_after_the_forge_refused_its_merge_then_merges_it_without_a_rebase_or_a_ci_wait()
{
    let harness = squashing(simulated([landed_candidate("13", "main-tip")], behind("13"))).with(|world| {
        world.simulated = Some(SimulatedForge { refuses_merge: |item| item.needs_rebase, ..SimulatedForge::default() });
    });
    harness.tick().await;
    assert_eq!(harness.only_task().error.as_deref(), Some("branch is not up to date"));
    assert!(restacked(&harness).is_empty());

    harness.tick().await;
    let task = harness.only_task();
    assert_eq!(restacked(&harness), [restack_of("13", "head-13", "main-tip")]);
    assert_eq!(landing_of(&harness, "13"), landing("main-tip", "restack-1-of-13", Some("head-13")));
    assert_eq!(task.last_reviewed_sha.as_deref(), Some("restack-1-of-13"));
    assert_eq!(task.approval.unwrap().carries_to.as_deref(), Some("restack-1-of-13"));
    assert_eq!(task.phase, TaskPhase::Rebasing);
    assert_eq!(task.error, None);
    assert_eq!(harness.read(|world| world.snapshot[0].ci_state), ReviewRequestCiState::Running);

    harness.tick().await;
    assert_eq!(harness.only_task().approval, Some(approval(HUMAN_APPROVED_AT, "restack-1-of-13")));
    harness.tick().await;

    assert_eq!(merged(&harness), ["13"]);
    assert_eq!(restacked(&harness).len(), 1);
    assert!(rebased(&harness).is_empty());
    assert!(spawns(&harness).is_empty());
    assert!(harness.read(|world| world.diff_hash_fetches.is_empty()));
}

#[tokio::test]
async fn drops_the_landing_when_the_forge_also_refuses_the_restacked_head_then_waits_for_ci_as_before() {
    let harness = squashing(simulated([landed_candidate("13", "main-tip")], behind("13"))).with(|world| {
        world.simulated = Some(SimulatedForge {
            refuses_merge: |item| item.needs_rebase || item.ci_state != ReviewRequestCiState::Success,
            ..SimulatedForge::default()
        });
    });
    ticks(&harness, 4).await;

    assert_eq!(restacked(&harness), [restack_of("13", "head-13", "main-tip")]);
    assert_eq!(harness.only_task().error.as_deref(), Some("branch is not up to date"));
    assert_eq!(landing_of(&harness, "13"), None);
    assert!(merged(&harness).is_empty());

    ticks(&harness, 2).await;

    assert_eq!(harness.only_task().phase, TaskPhase::WaitingCi);
    assert_eq!(harness.only_task().error, None);
    assert!(merged(&harness).is_empty());
    assert_eq!(restacked(&harness).len(), 1);
    assert_eq!(releasing_of(&harness, ["13"]), [releasing()]);

    edit_item(&harness, "13", |item| item.ci_state = ReviewRequestCiState::Success);
    harness.tick().await;

    assert_eq!(merged(&harness), ["13"]);
    assert!(rebased(&harness).is_empty());
    assert!(spawns(&harness).is_empty());
}

#[tokio::test]
async fn releases_a_github_squash_chain_whose_members_all_conflict_after_each_merge_in_one_tick_with_no_agents_forge_rebases_or_ci_wait()
 {
    let ids = ["12", "13", "14"];
    let harness = chain_with(&ids, conflicting().unwrap());
    harness.tick().await;

    assert_eq!(merged(&harness), ids);
    assert_eq!(
        restacked(&harness),
        [restack_of("13", "head-13", "merge-of-12"), restack_of("14", "head-14", "merge-of-13")]
    );
    assert!(rebased(&harness).is_empty());
    assert!(spawns(&harness).is_empty());
    assert!(approved(&harness).is_empty());
    assert!(harness.read(|world| world.diff_hash_fetches.is_empty()));
    assert_eq!(phases_of(&harness, ids), [TaskPhase::CheckingClosure; 3]);
    assert_eq!(errors_of(&harness, ids), [const { None }; 3]);
}

#[tokio::test]
async fn re_approves_a_restacked_head_on_the_forge_when_the_push_dismissed_the_approval_still_within_the_tick() {
    let harness =
        chain_with(&["12", "13"], SimulatedForge { restack_dismisses_approval: true, ..conflicting().unwrap() });
    harness.tick().await;

    assert_eq!(approved(&harness), pairs(&[("13", "restack-1-of-13")]));
    assert_eq!(merged(&harness), ["12", "13"]);
    assert!(unapproved(&harness).is_empty());
    assert!(spawns(&harness).is_empty());
}

#[tokio::test]
async fn continues_a_restacked_release_on_the_following_ticks_while_the_forge_has_not_recomputed_mergeability_restacking_only_once()
 {
    let ids = ["12", "13", "14"];
    let harness = chain_with(&ids, SimulatedForge { settles_restacks: false, ..conflicting().unwrap() });
    ticks(&harness, 2).await;

    let first = restack_of("13", "head-13", "merge-of-12");
    assert_eq!(merged(&harness), ["12"]);
    assert_eq!(restacked(&harness), std::slice::from_ref(&first));
    assert_eq!(harness.task("task-13").phase, TaskPhase::WaitingCi);
    assert_eq!(harness.task("task-13").restack, None);

    settle(&harness, "13");
    ticks(&harness, 2).await;

    let both = [first, restack_of("14", "head-14", "merge-of-13")];
    assert_eq!(merged(&harness), ["12", "13"]);
    assert_eq!(restacked(&harness), both);

    settle(&harness, "14");
    ticks(&harness, 2).await;

    assert_eq!(merged(&harness), ids);
    assert_eq!(restacked(&harness), both);
    assert!(rebased(&harness).is_empty());
    assert!(spawns(&harness).is_empty());
}

#[tokio::test]
async fn records_a_failed_restack_on_the_member_and_leaves_its_landing_and_branch_alone() {
    let harness = chain_with(&["12", "13"], conflicting().unwrap());
    harness.fail(Op::RestackOnto, "#13 moved while it was being restacked");
    harness.tick().await;

    let upper = harness.task("task-13");
    assert_eq!(merged(&harness), ["12"]);
    assert_eq!(upper.error.as_deref(), Some("#13 moved while it was being restacked"));
    assert_eq!(landing_of(&harness, "13"), landing("merge-of-12", "head-13", None));
    assert_eq!(upper.last_reviewed_sha.as_deref(), Some("head-13"));
    assert_eq!(harness.read(|world| world.snapshot[0].head_sha.clone()), "head-13");
}

#[tokio::test]
async fn hands_a_conflicting_member_to_a_rebase_agent_instead_of_restacking_it_unless_merge_method_is_squash() {
    for merge_method in [Some(MergeMethod::Merge), Some(MergeMethod::Rebase), None] {
        let harness = chain_with(&["12", "13"], conflicting().unwrap())
            .with(|world| world.config_file.merge_method = merge_method);
        ticks(&harness, 2).await;

        assert_eq!(merged(&harness), ["12"]);
        assert!(restacked(&harness).is_empty());
        assert_eq!(harness.task("task-13").restack, None);
        assert_eq!(spawns(&harness), [("task-13".to_string(), TaskStep::Rebase)]);
        assert!(first_prompt(&harness).starts_with("Rebase pull request #13"));
    }
}

#[tokio::test]
async fn hands_a_conflicting_gitlab_squash_member_to_the_restack_agent_never_restacking_it_server_side() {
    let tasks = chain(&["12", "13"]).into_iter().map(|task| Task { repo_source: RepoSource::Gitlab, ..task });
    let harness =
        squashing(simulated(tasks, stacked_pull_requests(&["12", "13"]))).with(|world| world.simulated = conflicting());
    ticks(&harness, 2).await;

    assert_eq!(merged(&harness), ["12"]);
    assert!(restacked(&harness).is_empty());
    assert_hands_restack_to_agent(&harness);
}

fn rebuilt_by_agent(head_sha: &str) -> Harness {
    let task = Task { repo_source: RepoSource::Gitlab, ..landed_candidate("13", "merge-of-12") };
    squashing(Harness::new([task])).with(|world| {
        world.snapshot = vec![RepoReviewRequest {
            head_sha: head_sha.into(),
            ci_state: ReviewRequestCiState::Running,
            ..approved_pull_request("13")
        }];
        world.main_tip_sha = "merge-of-12".into();
    })
}

#[tokio::test]
async fn merges_a_gitlab_squash_member_the_restack_agent_rebuilt_with_an_identical_tree_without_waiting_for_its_ci() {
    let harness = rebuilt_by_agent("agent-restacked-13").with(|world| {
        world.trees.insert("agent-restacked-13".into(), "head-13".into());
    });
    harness.tick().await;
    assert_eq!(harness.only_task().last_reviewed_sha.as_deref(), Some("agent-restacked-13"));
    harness.tick().await;
    assert_eq!(
        harness.only_task().approval,
        Some(TaskApproval { head_sha: "agent-restacked-13".into(), ..approval_at("13") })
    );
    harness.tick().await;

    assert_eq!(merged(&harness), ["13"]);
    assert!(spawns(&harness).is_empty());
    assert!(rebased(&harness).is_empty());
    assert!(restacked(&harness).is_empty());
}

#[tokio::test]
async fn waits_for_ci_on_a_member_whose_head_moved_to_a_different_tree_after_it_was_verified() {
    let harness = rebuilt_by_agent("agent-changed-13");
    ticks(&harness, 3).await;

    assert!(merged(&harness).is_empty());
    assert_eq!(harness.only_task().phase, TaskPhase::WaitingCi);
    assert_eq!(harness.read(|world| world.tree_comparisons[0].clone()), ("head-13".into(), "agent-changed-13".into()));
}

#[tokio::test]
async fn sends_a_conflicting_github_squash_member_whose_landing_was_lost_to_someone_elses_commit_to_the_restack_agent()
{
    let task = Task { restack: restack(&minutes_ago(1), false), ..landed_candidate("13", "merge-of-12") };
    let harness = squashing(Harness::new([task])).with(|world| {
        world.snapshot = vec![RepoReviewRequest { has_conflicts: true, ..behind("13").remove(0) }];
        world.main_tip_sha = "someone-elses-commit".into();
    });
    harness.tick().await;

    assert!(restacked(&harness).is_empty());
    assert!(merged(&harness).is_empty());
    assert_hands_restack_to_agent(&harness);
    assert_eq!(releasing_of(&harness, ["13"]), [releasing()]);
}

fn verified_on_an_older_parent() -> [Task; 2] {
    let mut bottom = approved_candidate("12", 0);
    bottom.release_candidate.as_mut().unwrap().releasing = releasing();
    let mut upper = approved_candidate("13", 1);
    let slot = upper.release_candidate.as_mut().unwrap();
    slot.verified = verified("head-13", "older-head");
    slot.releasing = releasing();
    [bottom, upper]
}

#[tokio::test]
async fn hands_a_landing_to_a_member_verified_on_an_older_head_of_the_one_below_it_that_had_the_same_tree() {
    let harness = simulated(verified_on_an_older_parent(), stacked_pull_requests(&["12", "13"])).with(|world| {
        world.snapshot[1].merge_state_known = false;
        world.trees.insert("older-head".into(), "head-12".into());
    });
    let landings = Arc::new(Mutex::new(Vec::new()));
    let seen = landings.clone();
    harness.during(Op::Retarget, move |deps| {
        seen.lock().push(deps.store.get("task-13").unwrap().release_candidate.unwrap().landing);
    });
    harness.tick().await;

    assert_eq!(*landings.lock(), [landing("merge-of-12", "head-13", None)]);
    assert_eq!(
        harness.read(|world| world.tree_comparisons.clone()),
        pairs(&[("older-head", "head-12"), ("merge-of-12", "head-12")])
    );
    assert_eq!(merged(&harness), ["12", "13"]);
    assert!(rebased(&harness).is_empty());
    assert!(spawns(&harness).is_empty());
}

#[tokio::test]
async fn does_not_hand_a_landing_over_when_the_merge_left_the_main_branch_with_other_content_than_the_merged_head() {
    let harness = simulated(chain(&["12", "13"]), stacked_pull_requests(&["12", "13"]))
        .with(|world| world.merge_changes_tree = true);
    harness.tick().await;

    assert_eq!(merged(&harness), ["12"]);
    assert_eq!(harness.read(|world| world.tree_comparisons.clone()), pairs(&[("merge-of-12", "head-12")]));
    assert_eq!(landing_of(&harness, "13"), None);
    assert_eq!(releasing_of(&harness, ["13"]), [releasing_now()]);
}

#[tokio::test]
async fn does_not_hand_a_landing_to_a_member_still_sitting_on_an_older_head_of_the_one_below_it() {
    let harness = Harness::new(verified_on_an_older_parent()).with(|world| {
        world.snapshot = stacked_pull_requests(&["12", "13"]);
        world.snapshot[1].needs_rebase = true;
    });
    harness.tick().await;

    assert_eq!(merged(&harness), ["12"]);
    assert_eq!(rebased(&harness), ["13"]);
    assert_eq!(landing_of(&harness, "13"), None);
    assert_eq!(releasing_of(&harness, ["13"]), [releasing()]);
}
