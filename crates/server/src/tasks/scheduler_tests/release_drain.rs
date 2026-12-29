use chrono::TimeDelta;
use crc_protocol::{
    InstanceState, MergeMethod, ReleaseState, RepoReviewRequest, RepoSource, ReviewRequestCiState, Task, TaskApproval,
    TaskForgeRebase, TaskPhase, TaskStep,
};

use super::pipeline_support::*;
use crate::tasks::scheduler::MAX_CONSECUTIVE_ERRORS;
use crate::testing::fakes::{Harness, Op, SimulatedForge};
use crate::testing::fixtures::{NOW, code_status, instance_status};

fn part_of_a_release(id: &str, position: usize) -> Task {
    let mut task = approved_candidate(id, position);
    task.release_candidate.as_mut().unwrap().releasing = releasing();
    task
}

fn on_gitlab(tasks: Vec<Task>) -> Vec<Task> {
    tasks.into_iter().map(|task| Task { repo_source: RepoSource::Gitlab, ..task }).collect()
}

fn spawned(id: &str, step: TaskStep) -> [(String, TaskStep); 1] {
    [(format!("task-{id}"), step)]
}

fn slow(tasks: impl IntoIterator<Item = Task>, snapshot: Vec<RepoReviewRequest>) -> Harness {
    simulated(tasks, snapshot).with(|world| world.simulated = unsettled())
}

fn with_bystander(ids: &[&str]) -> Vec<RepoReviewRequest> {
    let mut snapshot = stacked_pull_requests(ids);
    snapshot.push(pull_request("20"));
    snapshot
}

#[tokio::test]
async fn releases_a_three_member_chain_in_one_tick_when_the_forge_reports_each_next_member_mergeable() {
    let ids = ["12", "13", "14"];
    let harness = simulated(chain(&ids), stacked_pull_requests(&ids));
    harness.tick().await;

    assert_eq!(merged(&harness), ids);
    assert_eq!(retargeted(&harness), pairs(&[("13", "main"), ("14", "main")]));
    assert!(rebased(&harness).is_empty());
    assert!(spawns(&harness).is_empty());
    assert_eq!(phases_of(&harness, ids), [TaskPhase::CheckingClosure; 3]);
    assert!(stack_ids(&harness).is_empty());
    assert_eq!(errors_of(&harness, ids), [const { None }; 3]);
}

#[tokio::test]
async fn continues_a_release_over_the_following_ticks_while_the_forge_has_not_recomputed_mergeability_without_waiting_for_ci_again()
 {
    let ids = ["12", "13", "14"];
    let harness = slow(chain(&ids), stacked_pull_requests(&ids));
    harness.tick().await;

    assert_eq!(merged(&harness), ["12"]);
    assert_eq!(retargeted(&harness), pairs(&[("13", "main")]));
    assert_eq!(landing_of(&harness, "13"), landing("merge-of-12", "head-13", None));
    assert_eq!(releasing_of(&harness, ["13", "14"]), [releasing_now(), releasing_now()]);

    harness.tick().await;
    assert_eq!(merged(&harness), ["12"]);

    let settle_stale = |id| {
        edit_item(&harness, id, |item| {
            item.merge_state_known = true;
            item.needs_rebase = true;
            item.ci_state = ReviewRequestCiState::Running;
        });
    };
    settle_stale("13");
    harness.tick().await;

    assert_eq!(merged(&harness), ["12", "13"]);
    assert_eq!(retargeted(&harness).last(), pairs(&[("14", "main")]).last());

    settle_stale("14");
    harness.tick().await;

    assert_eq!(merged(&harness), ids);
    assert!(rebased(&harness).is_empty());
    assert!(spawns(&harness).is_empty());
    assert_eq!(errors_of(&harness, ids), [const { None }; 3]);
}

#[tokio::test]
async fn holds_the_other_tasks_rebases_while_a_release_drains_then_rebases_them_once() {
    let mut tasks = chain(&["12", "13"]);
    tasks.push(reviewed_task("20"));
    let harness = slow(tasks, with_bystander(&["12", "13"]));
    harness.tick().await;
    assert_eq!(merged(&harness), ["12"]);

    edit_item(&harness, "20", |item| item.needs_rebase = true);
    harness.tick().await;
    settle(&harness, "13");
    harness.tick().await;

    assert_eq!(merged(&harness), ["12", "13"]);
    assert!(spawns(&harness).is_empty());
    assert!(rebased(&harness).is_empty());
    assert_eq!(harness.task("task-20").phase, TaskPhase::WaitingApproval);

    ticks(&harness, 2).await;

    assert_eq!(spawns(&harness), spawned("20", TaskStep::Rebase));
}

#[tokio::test]
async fn holds_a_gitlab_tasks_forge_rebase_while_a_release_drains() {
    let mut tasks = chain(&["12", "13"]);
    tasks.push(reviewed_task("20"));
    let harness = slow(on_gitlab(tasks), with_bystander(&["12", "13"]));
    harness.tick().await;
    edit_item(&harness, "20", |item| item.needs_rebase = true);
    harness.tick().await;

    assert_eq!(merged(&harness), ["12"]);
    assert!(rebased(&harness).is_empty());

    settle(&harness, "13");
    ticks(&harness, 2).await;

    assert_eq!(merged(&harness), ["12", "13"]);
    assert_eq!(rebased(&harness), ["20"]);
}

fn aborting(member: Task) -> [Task; 3] {
    [
        Task { phase: TaskPhase::Failed, error: Some("Step 'fix_ci' hit its spawn cap".into()), ..member.clone() },
        Task { phase: TaskPhase::Paused, ..member.clone() },
        Task { approval: None, approval_cancelled_at: Some(NOW.into()), ..member },
    ]
}

#[tokio::test]
async fn abandons_a_release_when_a_member_drops_out_lets_the_other_tasks_rebase_again_and_releases_the_slice_below_it()
{
    for top in aborting(part_of_a_release("14", 1)) {
        let harness = simulated([part_of_a_release("13", 0), top, reviewed_task("20")], with_bystander(&["13", "14"]));
        edit_item(&harness, "20", |item| item.needs_rebase = true);
        harness.tick().await;

        assert_eq!(releasing_of(&harness, ["14"]), [None]);
        assert_eq!(merged(&harness), ["13"]);
        assert_eq!(stack_ids(&harness), ["task-14"]);
        assert!(spawns(&harness).contains(&("task-20".into(), TaskStep::Rebase)));
    }
}

#[tokio::test]
async fn abandons_a_release_whose_bottom_member_drops_out_without_starting_another() {
    let releasable = |id, position| {
        let mut task = part_of_a_release(id, position);
        task.release_candidate.as_mut().unwrap().state = ReleaseState::Releasable;
        task
    };
    for bottom in aborting(releasable("13", 0)) {
        let harness = simulated([bottom, releasable("14", 1)], stacked_pull_requests(&["13", "14"]));
        ticks(&harness, 2).await;

        assert_eq!(releasing_of(&harness, ["13", "14"]), [None, None]);
        assert!(merged(&harness).is_empty());
    }
}

#[tokio::test]
async fn releases_a_gitlab_squash_chain_without_restack_agents_however_fast_the_forge_settles_each_retarget() {
    let ids = ["12", "13", "14"];
    for settles_retargets in [true, false] {
        let harness = simulated(on_gitlab(chain(&ids)), stacked_pull_requests(&ids)).with(|world| {
            world.config_file.merge_method = Some(MergeMethod::Squash);
            world.simulated = Some(SimulatedForge { settles_retargets, ..SimulatedForge::default() });
        });
        harness.tick().await;
        if !settles_retargets {
            assert_eq!(merged(&harness), ["12"]);
            assert_eq!(harness.task("task-13").restack.unwrap().exclude_branches, ["feature-12"]);
            settle(&harness, "13");
            harness.tick().await;
            assert_eq!(merged(&harness), ["12", "13"]);
            settle(&harness, "14");
            harness.tick().await;
        }

        assert_eq!(merged(&harness), ids);
        assert!(spawns(&harness).is_empty());
        assert!(rebased(&harness).is_empty());
        assert_eq!(errors_of(&harness, ids), [const { None }; 3]);
    }
}

#[tokio::test]
async fn sends_the_restack_agent_to_a_gitlab_squash_member_whose_landing_was_lost_keeping_it_in_the_release() {
    let mut task = part_of_a_release("13", 0);
    task.repo_source = RepoSource::Gitlab;
    task.restack = restack(&minutes_ago(1), true);
    task.release_candidate.as_mut().unwrap().landing = landing("merge-of-12", "head-13", None);
    let harness = Harness::new([task]).with(|world| {
        world.snapshot = stacked_pull_requests(&["13"]);
        world.main_tip_sha = "someone-elses-commit".into();
    });
    harness.tick().await;

    assert!(merged(&harness).is_empty());
    assert_eq!(spawns(&harness), spawned("13", TaskStep::Rebase));
    assert_eq!(releasing_of(&harness, ["13"]), [releasing()]);
}

#[tokio::test]
async fn ignores_a_landing_held_by_a_task_that_is_not_part_of_a_release() {
    let mut task = approved_candidate("13", 0);
    task.release_candidate.as_mut().unwrap().landing = landing("main-tip", "head-13", None);
    let harness = Harness::new([task]).with(|world| {
        world.snapshot = stacked_pull_requests(&["13"]);
        world.snapshot[0].ci_state = ReviewRequestCiState::Running;
    });
    harness.tick().await;

    assert!(merged(&harness).is_empty());
    assert_eq!(harness.only_task().phase, TaskPhase::WaitingCi);
}

#[tokio::test]
async fn fails_a_member_whose_merge_the_forge_keeps_refusing_aborting_the_release_and_freeing_held_rebases() {
    let mut tasks = chain(&["12", "13"]);
    tasks.push(reviewed_task("20"));
    let harness = Harness::new(tasks).with(|world| world.snapshot = with_bystander(&["12", "13"]));
    harness.fail(Op::Merge, "merge refused by branch protection");
    harness.tick().await;
    edit_item(&harness, "20", |item| item.needs_rebase = true);

    for failures in 1..MAX_CONSECUTIVE_ERRORS {
        assert_eq!(harness.task("task-12").consecutive_errors, failures);
        assert_eq!(releasing_of(&harness, ["12", "13"]), [releasing_now(), releasing_now()]);
        assert!(spawns(&harness).is_empty());
        harness.tick().await;
    }

    let bottom = harness.task("task-12");
    assert_eq!(bottom.phase, TaskPhase::Failed);
    assert!(bottom.error.unwrap().contains("merge refused by branch protection"));
    assert_eq!(harness.task("task-20").phase, TaskPhase::WaitingApproval);

    harness.tick().await;

    assert_eq!(releasing_of(&harness, ["13"]), [None]);
    assert_eq!(spawns(&harness), spawned("20", TaskStep::Rebase));
}

#[tokio::test]
async fn clears_the_errors_of_a_releasing_member_above_the_bottom_after_each_good_tick() {
    let harness = Harness::new([part_of_a_release("13", 0), part_of_a_release("14", 1)]).with(|world| {
        world.snapshot = stacked_pull_requests(&["13", "14"]);
        world.snapshot[0].ci_state = ReviewRequestCiState::Running;
    });
    for tick in 0..MAX_CONSECUTIVE_ERRORS * 2 {
        let failing = tick % 2 == 0;
        if failing {
            harness.fail(Op::ListReviewRequests, "forge unavailable");
        } else {
            harness.recover(Op::ListReviewRequests);
        }
        harness.tick().await;
        let top = harness.task("task-14");
        assert_eq!(top.consecutive_errors, u32::from(failing));
        assert_eq!(top.error.as_deref(), failing.then_some("forge unavailable"));
    }

    assert_eq!(harness.task("task-14").phase, TaskPhase::WaitingRelease);
    assert_eq!(releasing_of(&harness, ["13", "14"]), [releasing(), releasing()]);
    assert!(merged(&harness).is_empty());
}

#[tokio::test]
async fn aborts_a_release_whose_bottom_member_is_no_longer_part_of_it() {
    let harness = Harness::new([approved_candidate("13", 0), part_of_a_release("14", 1)]).with(|world| {
        world.snapshot = stacked_pull_requests(&["13", "14"]);
        world.snapshot[0].ci_state = ReviewRequestCiState::Running;
    });
    harness.tick().await;

    assert_eq!(releasing_of(&harness, ["13", "14"]), [None, None]);
    assert!(merged(&harness).is_empty());
}

#[tokio::test]
async fn re_verifies_a_releasing_member_whose_landing_was_lost_and_merges_it_without_a_second_cooldown() {
    let mut task = part_of_a_release("13", 0);
    task.approval = Some(TaskApproval { approved_at: minutes_ago(5), ..approval_at("13") });
    task.release_candidate.as_mut().unwrap().landing = landing("merge-of-12", "head-13", None);
    let harness = Harness::new([task]).with(|world| {
        world.snapshot = vec![RepoReviewRequest { needs_rebase: true, ..approved_pull_request("13") }];
        world.main_tip_sha = "someone-elses-commit".into();
    });
    harness.tick().await;

    assert_eq!(rebased(&harness), ["13"]);
    assert!(merged(&harness).is_empty());
    assert_eq!(releasing_of(&harness, ["13"]), [releasing()]);

    edit_item(&harness, "13", |item| {
        item.needs_rebase = false;
        item.head_sha = "head-13-on-main".into();
    });
    ticks(&harness, 2).await;

    assert_eq!(harness.only_task().approval, Some(approval(&minutes_ago(5), "head-13-on-main")));
    assert!(merged(&harness).is_empty());

    harness.tick().await;

    assert_eq!(merged(&harness), ["13"]);
    assert!(spawns(&harness).is_empty());
}

#[tokio::test]
async fn queues_a_task_approved_while_a_release_is_draining_for_the_next_chain() {
    let harness = slow(chain(&["12", "13"]), stacked_pull_requests(&["12", "13"]));
    harness.tick().await;
    assert_eq!(merged(&harness), ["12"]);

    harness.deps.store.insert(reviewed_task("15"));
    harness.edit(|world| world.snapshot.push(approved_pull_request("15")));
    tick_at(&harness, minutes_after(1)).await;

    assert_eq!(stack_ids(&harness), ["task-13", "task-15"]);
    assert_eq!(releasing_of(&harness, ["15"]), [None]);

    settle(&harness, "13");
    harness.tick().await;
    assert_eq!(merged(&harness), ["12", "13"]);

    for _ in 0..3 {
        settle(&harness, "15");
        harness.tick().await;
    }

    assert_eq!(merged(&harness), ["12", "13"]);
    assert_eq!(harness.task("task-15").phase, TaskPhase::WaitingRelease);
    assert_eq!(releasing_of(&harness, ["15"]), [None]);

    tick_at(&harness, minutes_after(16)).await;

    assert_eq!(merged(&harness), ["12", "13", "15"]);
}

#[tokio::test]
async fn keeps_the_original_approval_time_when_the_forge_still_approves_a_head_that_has_moved() {
    let older = TaskApproval {
        head_sha: "older-head".into(),
        diff_hash: Some("diff-hash-0".into()),
        ..approval(&minutes_ago(10), "older-head")
    };
    let harness = Harness::new([Task { approval: Some(older), ..candidate_task("12", 0) }])
        .with(|world| world.snapshot = stacked_pull_requests(&["12"]));
    harness.tick().await;

    assert_eq!(harness.only_task().approval, Some(approval(&minutes_ago(10), "head-12")));
    assert!(merged(&harness).is_empty());

    tick_at(&harness, minutes_after(5)).await;

    assert_eq!(merged(&harness), ["12"]);
}

#[tokio::test]
async fn resumes_a_release_from_the_stored_state_after_a_restart() {
    let before = slow(chain(&["12", "13"]), stacked_pull_requests(&["12", "13"]));
    before.tick().await;
    assert_eq!(merged(&before), ["12"]);

    let after = Harness::in_dir(before.state_dir, []).with(|world| {
        world.snapshot = vec![RepoReviewRequest { needs_rebase: true, ..approved_pull_request("13") }];
        world.main_tip_sha = "merge-of-12".into();
    });
    assert_eq!(releasing_of(&after, ["13"]), [releasing_now()]);
    after.tick().await;

    assert_eq!(merged(&after), ["13"]);
    assert!(rebased(&after).is_empty());
}

#[tokio::test]
async fn resumes_a_release_of_a_slice_after_a_restart_without_widening_it() {
    let before = slow(
        [approved_candidate("12", 0), approved_candidate("13", 1), revoked_candidate("14", 2)],
        stacked_pull_requests(&["12", "13", "14"]),
    );
    before.tick().await;
    assert_eq!(merged(&before), ["12"]);

    let after = Harness::in_dir(before.state_dir, []).with(|world| {
        world.snapshot = vec![
            RepoReviewRequest { needs_rebase: true, ..approved_pull_request("13") },
            RepoReviewRequest { target_branch: "feature-13".into(), ..approved_pull_request("14") },
        ];
        world.main_tip_sha = "merge-of-12".into();
        world.simulated = Some(SimulatedForge::default());
    });
    assert_eq!(releasing_of(&after, ["13", "14"]), [releasing_now(), None]);
    ticks(&after, 3).await;

    assert_eq!(merged(&after), ["13"]);
    assert!(rebased(&after).is_empty());
    assert_eq!(releasing_of(&after, ["14"]), [None]);
    assert_eq!(after.task("task-14").phase, TaskPhase::WaitingApproval);
    assert_eq!(retargeted(&after), pairs(&[("14", "main")]));
}

#[tokio::test]
async fn stops_re_requesting_a_silently_failing_forge_rebase_of_a_candidate_and_hands_it_to_a_rebase_agent() {
    let harness = simulated(on_gitlab(chain(&["12", "13"])), stacked_pull_requests(&["12", "13"]));
    edit_item(&harness, "13", |item| item.needs_rebase = true);
    for tick in 0..6 {
        tick_at(&harness, minutes_after(0) + TimeDelta::seconds(tick * 30)).await;
    }

    let stuck = harness.task("task-13");
    assert_eq!(rebased(&harness), ["13"]);
    assert_eq!(stuck.phase, TaskPhase::Rebasing);
    assert_eq!(stored_states(&harness, ["13"]), [ReleaseState::Pending]);
    assert_eq!(stuck.forge_rebase, Some(TaskForgeRebase { head_sha: "head-13".into(), requested_at: NOW.into() }));
    assert_eq!(stuck.approval.unwrap().rebasing_from.as_deref(), Some("head-13"));
    assert_eq!(harness.task("task-12").phase, TaskPhase::WaitingRelease);
    assert!(merged(&harness).is_empty());
    assert!(spawns(&harness).is_empty());

    edit_item(&harness, "13", |item| {
        item.rebase_error = Some("Rebase failed: Rebase locally, resolve all conflicts, then push the branch.".into());
    });
    harness.tick().await;

    assert_eq!(rebased(&harness), ["13"]);
    assert_eq!(spawns(&harness), spawned("13", TaskStep::Rebase));
    assert_eq!(harness.task("task-13").phase, TaskPhase::AgentRunning);

    harness.edit(|world| {
        let name = "crc-spawned-abcd000000000000";
        let mut status = code_status(Some(linked("13", "feature-13")));
        status.head_sha = "rebased-13".into();
        world.code_status.insert(name.into(), status);
        world.instance_status.insert(name.into(), instance_status(InstanceState::Finished, Some(NOW)));
    });
    ticks(&harness, 2).await;

    let stuck = harness.task("task-13");
    assert_eq!(stuck.active_container_id, None);
    assert_eq!(stuck.attempts.last().unwrap().error, None);
    assert_eq!(stuck.approval, Some(TaskApproval { carries_to: Some("rebased-13".into()), ..approval_at("13") }));

    edit_item(&harness, "13", |item| {
        item.head_sha = "rebased-13".into();
        item.needs_rebase = false;
        item.rebase_error = None;
    });
    ticks(&harness, 2).await;

    let stuck = harness.task("task-13");
    assert_eq!(stuck.forge_rebase, None);
    assert_eq!(rebased(&harness), ["13"]);
    assert_eq!(stuck.approval, Some(approval(HUMAN_APPROVED_AT, "rebased-13")));
    assert_eq!(stuck.phase, TaskPhase::WaitingRelease);
    assert!(merged(&harness).is_empty());

    harness.tick().await;

    assert_eq!(merged(&harness), ["12", "13"]);
    assert_eq!(spawns(&harness).len(), 1);
}
