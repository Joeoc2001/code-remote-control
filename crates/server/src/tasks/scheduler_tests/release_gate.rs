use chrono::TimeDelta;
use crc_protocol::time::iso;
use crc_protocol::{
    InstanceState, MemberReleaseState, RELEASE_COOLDOWN_MS, ReleaseState, RepoReviewRequest, ReviewRequestCiState,
    Task, TaskApproval, TaskPhase, TaskStep, is_pool_terminal, release_candidate_stack, release_slice,
    release_state_of,
};
use std::sync::Arc;

use parking_lot::Mutex;

use super::pipeline_support::*;
use crate::forge::ReviewRequestApproval;
use crate::tasks::approval_poll::run_approval_poll;
use crate::tasks::release_candidates::start_release;
use crate::testing::fakes::{Harness, Op};
use crate::testing::fixtures::{CONTAINER_ID, CONTAINER_NAME, NOW, active_container, instance_status, repo};

const CAPPED: &str = "Step 'fix_ci' hit its spawn cap";

fn member_states<const N: usize>(harness: &Harness, ids: [&str; N]) -> [MemberReleaseState; N] {
    tasks_of(harness, ids).map(|task| release_state_of(&task))
}

fn slice_ids(harness: &Harness) -> Vec<String> {
    let tasks = harness.deps.store.list();
    release_slice(&release_candidate_stack(&tasks, &repo())).into_iter().map(|task| task.id.clone()).collect()
}

fn fixing_ci(task: Task) -> Task {
    let Task { phase, active_container_id, active_step, attempts, .. } = running(TaskStep::FixCi);
    Task { phase, active_container_id, active_step, attempts, ..task }
}

fn running_agent(harness: &Harness) {
    harness.edit(|world| {
        world.containers.insert(CONTAINER_ID.into(), active_container("running"));
        world.instance_status.insert(CONTAINER_NAME.into(), instance_status(InstanceState::Working, Some(NOW)));
    });
}

fn believed_releasable(mut task: Task) -> Task {
    task.release_candidate.as_mut().unwrap().state = ReleaseState::Releasable;
    task
}

fn with_ci(harness: &Harness, id: &str, ci_state: ReviewRequestCiState) {
    edit_item(harness, id, |item| item.ci_state = ci_state);
}

#[tokio::test]
async fn stacks_a_task_the_approval_poll_entered_while_it_was_still_waiting_on_ci_and_holds_the_chain_for_it() {
    let waiting = Task { phase: TaskPhase::WaitingCi, ..reviewed_task("13") };
    let mut snapshot = stacked_pull_requests(&["12"]);
    snapshot.push(RepoReviewRequest {
        ci_state: ReviewRequestCiState::Running,
        human_approved_at: Some(minutes_ago(1)),
        ..pull_request("13")
    });
    let harness = simulated([approved_candidate("12", 0), waiting], snapshot).with(|world| {
        world.approvals = vec![ReviewRequestApproval {
            id: "13".into(),
            reference: "#13".into(),
            head_sha: "head-13".into(),
            from_fork: false,
            human_approved_at: Some(minutes_ago(1)),
        }];
    });

    run_approval_poll(&harness.deps).await.unwrap();

    assert_eq!(harness.read(|world| world.approval_listings[0].2.clone()), ["12", "13"]);
    assert_eq!(harness.task("task-13").phase, TaskPhase::WaitingCi);
    assert_eq!(stack_ids(&harness), ["task-12", "task-13"]);

    harness.tick().await;
    assert_eq!(retargeted(&harness), pairs(&[("13", "feature-12")]));

    edit_item(&harness, "13", |item| item.needs_rebase = true);
    harness.tick().await;

    assert_eq!(rebased(&harness), ["13"]);
    assert_eq!(harness.task("task-13").approval.unwrap().rebasing_from.as_deref(), Some("head-13"));
    assert!(merged(&harness).is_empty());
    assert_eq!(harness.task("task-12").phase, TaskPhase::WaitingRelease);

    edit_item(&harness, "13", |item| {
        item.needs_rebase = false;
        item.ci_state = ReviewRequestCiState::Success;
        item.head_sha = "head-13-rebased".into();
    });
    ticks(&harness, 3).await;

    let waiting = harness.task("task-13");
    assert_eq!(waiting.approval, Some(approval(NOW, "head-13-rebased")));
    assert_eq!(waiting.phase, TaskPhase::WaitingRelease);
    assert!(merged(&harness).is_empty());
    assert!(spawns(&harness).is_empty());

    harness.tick_after_cooldown().await;
    assert_eq!(merged(&harness), ["12", "13"]);
}

fn approved_together() -> [Task; 3] {
    [("12", 0), ("13", 1), ("14", 2)]
        .map(|(id, minute)| Task { created_at: format!("2026-08-20T09:0{minute}:00.000Z"), ..reviewed_task(id) })
}

#[tokio::test]
async fn holds_several_tasks_approved_together_as_one_chain_instead_of_merging_the_first() {
    let harness = Harness::new(approved_together()).with(|world| {
        world.snapshot = ["12", "13", "14"].map(pull_request).to_vec();
        world.forge_approved_at = ["12", "13", "14"].map(|id| (id.into(), HUMAN_APPROVED_AT.into())).into();
    });
    harness.tick().await;

    let ids = ["12", "13", "14"];
    assert!(merged(&harness).is_empty());
    assert_eq!(phases_of(&harness, ids), [TaskPhase::WaitingRelease; 3]);
    assert_eq!(stack_ids(&harness), ["task-12", "task-13", "task-14"]);
    assert_eq!(tasks_of(&harness, ids).map(|task| task.approval.unwrap().approved_at), [NOW; 3]);
    assert_eq!(releasing_of(&harness, ids), [const { None }; 3]);
}

#[tokio::test]
async fn carries_three_tasks_approved_together_from_approval_to_merged_with_no_rebases_and_no_agents() {
    let harness = simulated(approved_together(), ["12", "13", "14"].map(approved_pull_request).to_vec());
    ticks(&harness, 4).await;

    let ids = ["12", "13", "14"];
    assert_eq!(retargeted(&harness), pairs(&[("13", "feature-12"), ("14", "feature-13")]));
    assert!(merged(&harness).is_empty());
    assert_eq!(phases_of(&harness, ids), [TaskPhase::WaitingRelease; 3]);

    harness.tick_after_cooldown().await;

    assert_eq!(merged(&harness), ids);
    assert_eq!(retargeted(&harness)[2..], pairs(&[("13", "main"), ("14", "main")]));
    assert!(rebased(&harness).is_empty());
    assert!(spawns(&harness).is_empty());
    assert_eq!(phases_of(&harness, ids), [TaskPhase::CheckingClosure; 3]);
    assert_eq!(errors_of(&harness, ids), [const { None }; 3]);
}

#[tokio::test]
async fn uses_a_cooldown_of_15_minutes_from_the_approval_merging_at_the_end_of_it_and_not_a_moment_before() {
    assert_eq!(RELEASE_COOLDOWN_MS, 15 * 60 * 1000);
    let harness = Harness::new([Task { approval: Some(just_approved("12")), ..candidate_task("12", 0) }])
        .with(|world| world.snapshot = stacked_pull_requests(&["12"]));
    harness.tick().await;
    tick_at(&harness, minutes_after(15) - TimeDelta::milliseconds(1)).await;

    assert!(merged(&harness).is_empty());
    assert_eq!(harness.only_task().phase, TaskPhase::WaitingRelease);
    assert_eq!(releasing_of(&harness, ["12"]), [None]);

    harness.tick_after_cooldown().await;

    assert_eq!(merged(&harness), ["12"]);
}

fn approved_later(id: &str, minutes: i64) -> Option<TaskApproval> {
    Some(TaskApproval { approved_at: iso(minutes_after(minutes)), ..approval_at(id) })
}

#[tokio::test]
async fn holds_an_earlier_approval_until_the_cooldown_of_one_given_ten_minutes_later_has_passed() {
    let first = Task { approval: Some(just_approved("12")), ..candidate_task("12", 0) };
    let second = Task { approval: approved_later("13", 10), ..candidate_task("13", 1) };
    let harness = simulated([first, second], stacked_pull_requests(&["12", "13"]));

    tick_at(&harness, minutes_after(16)).await;
    tick_at(&harness, minutes_after(25) - TimeDelta::milliseconds(1)).await;

    assert!(merged(&harness).is_empty());
    assert_eq!(phases_of(&harness, ["12", "13"]), [TaskPhase::WaitingRelease; 2]);

    tick_at(&harness, minutes_after(25)).await;

    assert_eq!(merged(&harness), ["12", "13"]);
}

#[tokio::test]
async fn does_not_release_the_chain_while_its_top_is_still_moving() {
    let top = approved_candidate("13", 1);
    let just_finished = believed_releasable(Task { phase: TaskPhase::AgentRunning, ..top.clone() });
    let success = pull_request("13").ci_state;
    for (name, top, ci_state, has_unresolved_comments) in [
        ("is waiting on CI", top.clone(), ReviewRequestCiState::Running, false),
        ("has failing CI being fixed", fixing_ci(top.clone()), ReviewRequestCiState::Failed, false),
        ("has unresolved comments still to address", top, success, true),
        ("has an agent container that just finished", just_finished, ReviewRequestCiState::Running, false),
    ] {
        let harness = simulated([approved_candidate("12", 0), top], stacked_pull_requests(&["12", "13"]));
        running_agent(&harness);
        edit_item(&harness, "13", |item| {
            item.ci_state = ci_state;
            item.has_unresolved_comments = has_unresolved_comments;
        });
        ticks(&harness, 2).await;

        assert!(merged(&harness).is_empty(), "{name}");
        assert_eq!(harness.task("task-12").phase, TaskPhase::WaitingRelease, "{name}");
        assert_eq!(releasing_of(&harness, ["12", "13"]), [None, None], "{name}");
        assert_eq!(
            member_states(&harness, ["12", "13"]),
            [MemberReleaseState::Releasable, MemberReleaseState::Pending],
            "{name}"
        );
    }
}

#[tokio::test]
async fn releases_only_the_members_below_a_settled_one_leaving_it_and_everything_above_it_in_the_pool() {
    let third = approved_candidate("14", 2);
    for (settled, state, retargets) in [
        (revoked_candidate("14", 2), MemberReleaseState::AwaitingApproval, true),
        (
            Task { phase: TaskPhase::Failed, error: Some(CAPPED.into()), ..third.clone() },
            MemberReleaseState::Failed,
            false,
        ),
        (Task { phase: TaskPhase::Paused, ..third }, MemberReleaseState::Paused, false),
    ] {
        let harness = simulated(
            [
                approved_candidate("12", 0),
                approved_candidate("13", 1),
                settled,
                Task { approval: Some(just_approved("15")), ..candidate_task("15", 3) },
            ],
            stacked_pull_requests(&["12", "13", "14", "15"]),
        );
        harness.tick().await;

        assert_eq!(merged(&harness), ["12", "13"], "{state:?}");
        assert_eq!(stack_ids(&harness), ["task-14", "task-15"]);
        assert_eq!(releasing_of(&harness, ["14", "15"]), [None, None]);
        let top = if retargets { MemberReleaseState::Releasable } else { MemberReleaseState::Blocked };
        assert_eq!(member_states(&harness, ["14", "15"]), [state, top]);
        let mut expected = pairs(&[("13", "main")]);
        assert_eq!(retargeted(&harness), expected);

        for _ in 0..3 {
            harness.tick_after_cooldown().await;
        }

        if retargets {
            expected.extend(pairs(&[("14", "main")]));
        }
        assert_eq!(merged(&harness), ["12", "13"]);
        assert_eq!(retargeted(&harness), expected);
        assert_eq!(releasing_of(&harness, ["14", "15"]), [None, None]);
        assert_eq!(member_states(&harness, ["14"]), [state]);
        assert!(spawns(&harness).is_empty());
    }
}

#[tokio::test]
async fn stamps_a_release_on_the_slice_alone_and_broadcasts_it_before_anything_merges() {
    let harness = Harness::new([approved_candidate("12", 0), approved_candidate("13", 1), revoked_candidate("14", 2)])
        .with(|world| world.snapshot = stacked_pull_requests(&["12", "13", "14"]));
    let stamped = Arc::new(Mutex::new(Vec::new()));
    let seen = stamped.clone();
    harness.during(Op::Merge, move |deps| {
        seen.lock().push(deps.store.list().iter().map(Task::is_releasing).collect::<Vec<_>>());
    });
    harness.tick().await;

    assert_eq!(*stamped.lock(), [[true, true, false]]);
    let broadcasts = harness.task_broadcasts();
    let stamp = broadcasts.iter().position(|task| task.id == "task-13" && task.is_releasing()).unwrap();
    let merging = broadcasts.iter().position(|task| task.phase == TaskPhase::Merging).unwrap();
    assert!(stamp < merging);
    assert_eq!(broadcasts[stamp].release_candidate.clone().unwrap().releasing, releasing_now());
    assert_eq!(merged(&harness), ["12"]);
}

#[tokio::test]
async fn releases_nothing_while_the_bottom_member_is_not_releasable_however_ready_the_members_above_it_are() {
    let harness = simulated(
        [revoked_candidate("12", 0), approved_candidate("13", 1), approved_candidate("14", 2)],
        stacked_pull_requests(&["12", "13", "14"]),
    );
    harness.tick().await;
    harness.tick_after_cooldown().await;

    let ids = ["12", "13", "14"];
    assert!(merged(&harness).is_empty());
    assert_eq!(releasing_of(&harness, ids), [const { None }; 3]);
    assert_eq!(
        member_states(&harness, ids),
        [MemberReleaseState::AwaitingApproval, MemberReleaseState::Releasable, MemberReleaseState::Releasable]
    );
    assert!(slice_ids(&harness).is_empty());
}

#[tokio::test]
async fn holds_the_slice_while_a_member_above_the_threshold_is_still_pending_then_releases_the_slice_alone() {
    let harness = simulated(
        [approved_candidate("12", 0), revoked_candidate("13", 1), approved_candidate("14", 2)],
        stacked_pull_requests(&["12", "13", "14"]),
    );
    with_ci(&harness, "14", ReviewRequestCiState::Running);
    harness.tick().await;
    harness.tick_after_cooldown().await;

    let ids = ["12", "13", "14"];
    assert!(merged(&harness).is_empty());
    assert_eq!(releasing_of(&harness, ids), [const { None }; 3]);
    assert_eq!(
        member_states(&harness, ids),
        [MemberReleaseState::Releasable, MemberReleaseState::AwaitingApproval, MemberReleaseState::Pending]
    );
    assert!(!is_pool_terminal(&harness.deps.store.list().iter().collect::<Vec<_>>()));

    with_ci(&harness, "14", ReviewRequestCiState::Success);
    harness.tick().await;

    assert_eq!(merged(&harness), ["12"]);
    assert_eq!(releasing_of(&harness, ["13", "14"]), [None, None]);
}

#[tokio::test]
async fn holds_the_slice_while_a_member_above_the_threshold_has_an_agent_running() {
    let harness = simulated(
        [approved_candidate("12", 0), believed_releasable(fixing_ci(approved_candidate("13", 1)))],
        stacked_pull_requests(&["12", "13"]),
    );
    running_agent(&harness);
    harness.tick().await;

    assert!(merged(&harness).is_empty());
    assert_eq!(releasing_of(&harness, ["12", "13"]), [None, None]);
    assert_eq!(stored_states(&harness, ["13"]), [ReleaseState::Pending]);
}

#[tokio::test]
async fn does_not_wait_for_the_cooldown_of_a_member_above_the_threshold() {
    let top = Task { approval: Some(just_approved("14")), ..candidate_task("14", 2) };
    let harness = simulated(
        [approved_candidate("12", 0), revoked_candidate("13", 1), top],
        stacked_pull_requests(&["12", "13", "14"]),
    );
    harness.tick().await;

    assert_eq!(merged(&harness), ["12"]);
    assert_eq!(releasing_of(&harness, ["13", "14"]), [None, None]);
}

#[tokio::test]
async fn waits_for_the_cooldown_of_every_member_of_the_slice_and_of_no_one_else() {
    let ids = ["12", "13", "14", "15"];
    let harness = simulated(
        [
            approved_candidate("12", 0),
            Task { approval: Some(just_approved("13")), ..candidate_task("13", 1) },
            revoked_candidate("14", 2),
            Task { approval: approved_later("15", 10), ..candidate_task("15", 3) },
        ],
        stacked_pull_requests(&ids),
    );
    harness.tick().await;
    tick_at(&harness, minutes_after(15) - TimeDelta::milliseconds(1)).await;

    assert!(merged(&harness).is_empty());
    assert_eq!(releasing_of(&harness, ids), [const { None }; 4]);

    harness.tick_after_cooldown().await;

    assert_eq!(merged(&harness), ["12", "13"]);
}

#[tokio::test]
async fn drains_a_release_started_by_hand_on_the_slice_without_its_cooldown_and_without_waiting_for_a_pending_member_above()
 {
    let ids = ["12", "13", "14"];
    let tasks = [("12", 0), ("13", 1), ("14", 2)]
        .map(|(id, position)| Task { approval: Some(just_approved(id)), ..candidate_task(id, position) });
    let harness = simulated(tasks, stacked_pull_requests(&ids));
    with_ci(&harness, "14", ReviewRequestCiState::Running);
    harness.tick().await;
    assert!(merged(&harness).is_empty());
    assert_eq!(
        member_states(&harness, ids),
        [MemberReleaseState::Releasable, MemberReleaseState::Releasable, MemberReleaseState::Pending]
    );

    let slice = slice_ids(&harness);
    assert_eq!(slice, ["task-12", "task-13"]);
    harness.deps.store.transact(|book| start_release(book, &slice, minutes_after(0)));
    harness.tick().await;

    assert_eq!(merged(&harness), ["12", "13"]);
    assert_eq!(releasing_of(&harness, ["14"]), [None]);
    assert_eq!(stack_ids(&harness), ["task-14"]);
}

#[tokio::test]
async fn records_each_members_release_state_every_tick() {
    let ids = ["12", "13", "14", "15", "16", "17"];
    let failed = Task { phase: TaskPhase::Failed, error: Some(CAPPED.into()), ..approved_candidate("12", 0) };
    let harness = simulated(
        [
            failed,
            approved_candidate("13", 1),
            approved_candidate("14", 2),
            approved_candidate("15", 3),
            revoked_candidate("16", 4),
            approved_candidate("17", 5),
        ],
        stacked_pull_requests(&ids),
    );
    edit_item(&harness, "13", |item| item.needs_rebase = true);
    with_ci(&harness, "17", ReviewRequestCiState::Running);
    harness.tick().await;

    assert_eq!(
        member_states(&harness, ids),
        [
            MemberReleaseState::Failed,
            MemberReleaseState::Blocked,
            MemberReleaseState::Blocked,
            MemberReleaseState::Releasable,
            MemberReleaseState::AwaitingApproval,
            MemberReleaseState::Pending,
        ]
    );
    assert_eq!(
        stored_states(&harness, ids),
        [
            ReleaseState::Pending,
            ReleaseState::Blocked,
            ReleaseState::Blocked,
            ReleaseState::Releasable,
            ReleaseState::AwaitingApproval,
            ReleaseState::Pending,
        ]
    );
    assert!(merged(&harness).is_empty());
    assert!(rebased(&harness).is_empty());
    assert!(spawns(&harness).is_empty());

    harness.events();
    harness.tick().await;
    let saved: Vec<String> = harness.task_broadcasts().into_iter().map(|task| task.id).collect();
    assert_eq!(saved, ["task-14", "task-15"], "only the members queued for release again are saved");
}

#[tokio::test]
async fn counts_a_member_waiting_on_a_parent_that_is_still_moving_as_pending_not_blocked() {
    let harness = simulated(chain(&["12", "13"]), stacked_pull_requests(&["12", "13"]));
    with_ci(&harness, "12", ReviewRequestCiState::Running);
    edit_item(&harness, "13", |item| item.needs_rebase = true);
    harness.tick().await;

    assert_eq!(stored_states(&harness, ["12", "13"]), [ReleaseState::Pending; 2]);
    assert_eq!(harness.task("task-13").phase, TaskPhase::WaitingRelease);
}

#[tokio::test]
async fn marks_every_evaluated_member_pending_when_the_forge_listing_fails() {
    let top = Task { approval: Some(just_approved("13")), ..candidate_task("13", 1) };
    let harness = simulated([approved_candidate("12", 0), top], stacked_pull_requests(&["12", "13"]));
    tick_at(&harness, minutes_after(-1)).await;
    assert_eq!(stored_states(&harness, ["12", "13"]), [ReleaseState::Releasable; 2]);

    harness.fail(Op::ListReviewRequests, "forge is down");
    harness.tick().await;

    assert_eq!(stored_states(&harness, ["12", "13"]), [ReleaseState::Pending; 2]);
    assert!(merged(&harness).is_empty());
}

#[tokio::test]
async fn leaves_a_member_paused_or_unapproved_after_it_was_found_ready_in_the_same_tick_out_of_the_release() {
    for paused in [true, false] {
        let unreviewed = Task { last_reviewed_sha: Some("older-head".into()), ..reviewed_task("20") };
        let mut snapshot = stacked_pull_requests(&["12", "13"]);
        snapshot.push(pull_request("20"));
        let harness = simulated([approved_candidate("12", 0), approved_candidate("13", 1), unreviewed], snapshot);
        harness.during(Op::GetDiffHash, move |deps| {
            if paused {
                deps.store.update("task-12", |task| task.phase = TaskPhase::Paused);
            } else {
                deps.store.update("task-13", |task| task.approval = None);
            }
        });
        harness.tick().await;

        assert_eq!(harness.read(|world| world.diff_hash_fetches.clone()), ["20"]);
        assert_eq!(releasing_of(&harness, ["13"]), [None]);
        if paused {
            assert!(merged(&harness).is_empty());
            assert_eq!(releasing_of(&harness, ["12"]), [None]);
        } else {
            assert_eq!(merged(&harness), ["12"]);
        }
    }
}
