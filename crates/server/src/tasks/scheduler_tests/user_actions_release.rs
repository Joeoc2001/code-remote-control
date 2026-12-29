use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crc_protocol::{MergeMethod, RepoReviewRequest, Task, TaskApproval, TaskPhase};

use super::pipeline_support::*;
use crate::forge::ReviewRequestApproval;
use crate::tasks::Deps;
use crate::tasks::approval_poll::run_approval_poll;
use crate::tasks::release_candidates::leave_release_candidates;
use crate::tasks::resume::resume_task;
use crate::testing::fakes::{Harness, Op};
use crate::testing::fixtures::{NOW, work_item};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UserAction {
    Pause,
    Delete,
    LeaveReleaseCandidates,
    RevokeApproval,
}

const USER_ACTIONS: [UserAction; 4] =
    [UserAction::Pause, UserAction::Delete, UserAction::LeaveReleaseCandidates, UserAction::RevokeApproval];

fn cancel_approval(task: &mut Task) {
    task.approval = None;
    task.approval_cancelled_at = Some(NOW.into());
}

impl UserAction {
    fn apply(self, deps: &Deps, id: &str) {
        let now = deps.now();
        match self {
            UserAction::Pause => {
                deps.store.update(id, |task| task.phase = TaskPhase::Paused);
            }
            UserAction::Delete => {
                deps.store.transact(|book| leave_release_candidates(book, id, now));
                deps.store.remove(id);
            }
            UserAction::LeaveReleaseCandidates => deps.store.transact(|book| {
                let task = book.edit(id).unwrap();
                cancel_approval(task);
                if task.phase == TaskPhase::WaitingRelease {
                    task.phase = TaskPhase::WaitingApproval;
                }
                leave_release_candidates(book, id, now);
            }),
            UserAction::RevokeApproval => {
                deps.store.update(id, cancel_approval);
            }
        }
    }

    fn assert_kept(self, harness: &Harness, id: &str, context: &str) {
        let task = harness.deps.store.get(id);
        if self == UserAction::Delete {
            assert_eq!(task, None, "{context}: the deleted task reappeared");
            return;
        }
        let task = task.unwrap_or_else(|| panic!("{context}: the task is gone"));
        match self {
            UserAction::Pause => assert_eq!(task.phase, TaskPhase::Paused, "{context}: the pause was lost"),
            UserAction::Delete => unreachable!(),
            UserAction::LeaveReleaseCandidates => {
                assert_eq!(task.release_candidate, None, "{context}: the task re-entered the release candidates");
                assert_eq!(task.approval, None, "{context}: the approval came back");
                assert_eq!(task.approval_cancelled_at.as_deref(), Some(NOW), "{context}");
            }
            UserAction::RevokeApproval => {
                assert_eq!(task.approval, None, "{context}: the approval came back");
                assert_eq!(task.approval_cancelled_at.as_deref(), Some(NOW), "{context}");
            }
        }
    }
}

struct Scenario {
    name: &'static str,
    op: Op,
    target: &'static str,
    build: fn() -> Harness,
}

fn chain_of_two() -> Harness {
    simulated(chain(&["12", "13"]), stacked_pull_requests(&["12", "13"]))
}

fn lone(task: Task, item: RepoReviewRequest) -> Harness {
    simulated([task], vec![item])
}

fn moved_past_approval(diff_hash: &str) -> Harness {
    let approval = Some(approval(HUMAN_APPROVED_AT, "older-head"));
    let task = Task { approval, last_reviewed_diff_hash: Some(diff_hash.into()), ..candidate_task("12", 0) };
    lone(task, pull_request("12"))
}

fn polled() -> Harness {
    simulated([candidate_task("12", 0)], vec![approved_pull_request("12")]).with(|world| {
        world.approvals = vec![ReviewRequestApproval {
            id: "12".into(),
            reference: "#12".into(),
            head_sha: "head-12".into(),
            from_fork: false,
            human_approved_at: Some(minutes_ago(5)),
        }];
    })
}

const SCENARIOS: [Scenario; 18] = [
    Scenario {
        name: "listing the open PRs/MRs",
        op: Op::ListReviewRequests,
        target: "12",
        build: || lone(approved_candidate("12", 0), approved_pull_request("12")),
    },
    Scenario {
        name: "fetching the next member of a release",
        op: Op::GetReviewRequest,
        target: "13",
        build: chain_of_two,
    },
    Scenario {
        name: "fetching a PR/MR missing from the listing",
        op: Op::GetReviewRequest,
        target: "12",
        build: || {
            Harness::new([approved_candidate("12", 0)]).with(|world| {
                world.single_items.insert("12".into(), approved_pull_request("12"));
            })
        },
    },
    Scenario {
        name: "hashing the diff of a head pushed since the last review",
        op: Op::GetDiffHash,
        target: "12",
        build: || {
            let task = Task { last_reviewed_sha: Some("older-head".into()), ..approved_candidate("12", 0) };
            lone(task, approved_pull_request("12"))
        },
    },
    Scenario { name: "hashing the diff of an approval the poll saw", op: Op::GetDiffHash, target: "12", build: polled },
    Scenario {
        name: "rebasing on the forge",
        op: Op::Rebase,
        target: "12",
        build: || {
            let stale = RepoReviewRequest { needs_rebase: true, ..approved_pull_request("12") };
            lone(approved_candidate("12", 0), stale)
        },
    },
    Scenario {
        name: "re-approving a carried head",
        op: Op::Approve,
        target: "12",
        build: || moved_past_approval("diff-hash-1"),
    },
    Scenario {
        name: "withdrawing an approval that no longer covers the head",
        op: Op::Unapprove,
        target: "12",
        build: || moved_past_approval("diff-hash-2"),
    },
    Scenario { name: "merging the member itself", op: Op::Merge, target: "12", build: chain_of_two },
    Scenario { name: "merging the member below", op: Op::Merge, target: "13", build: chain_of_two },
    Scenario { name: "retargeting the next member", op: Op::Retarget, target: "13", build: chain_of_two },
    Scenario {
        name: "looking up the default branch",
        op: Op::GetDefaultBranch,
        target: "12",
        build: || lone(approved_candidate("12", 0), approved_pull_request("12")),
    },
    Scenario { name: "reading the main tip", op: Op::GetBranchSha, target: "13", build: chain_of_two },
    Scenario { name: "comparing trees after the merge below", op: Op::HaveSameTree, target: "13", build: chain_of_two },
    Scenario { name: "comparing trees of a rebuilt head", op: Op::HaveSameTree, target: "13", build: rebuilt_member },
    Scenario {
        name: "restacking the next member",
        op: Op::RestackOnto,
        target: "13",
        build: || {
            chain_of_two().with(|world| {
                world.config_file.merge_method = Some(MergeMethod::Squash);
                world.simulated = conflicting();
            })
        },
    },
    Scenario { name: "listing approvals", op: Op::ListApprovals, target: "12", build: polled },
    Scenario {
        name: "listing approvals of a moved head",
        op: Op::ListApprovals,
        target: "12",
        build: || {
            polled().with(|world| {
                world.approvals[0].head_sha = "newer-head".into();
            })
        },
    },
];

fn rebuilt_member() -> Harness {
    let mut task = approved_candidate("13", 0);
    let slot = task.release_candidate.as_mut().unwrap();
    slot.landing = landing("main-tip", "older-head", None);
    slot.releasing = releasing();
    lone(task, approved_pull_request("13")).with(|world| {
        world.trees.insert("older-head".into(), "head-13".into());
    })
}

fn is_polled(op: Op) -> bool {
    op == Op::ListApprovals
}

async fn run_once(harness: &Harness, scenario: &Scenario) {
    if is_polled(scenario.op) || harness.read(|world| !world.approvals.is_empty()) {
        let _reported = run_approval_poll(&harness.deps).await;
    }
    harness.tick().await;
}

async fn keep_going(harness: &Harness, action: UserAction, id: &str, context: &str) {
    harness.edit(|world| world.now = minutes_after(60));
    for _ in 0..5 {
        harness.edit(|world| world.snapshot.iter_mut().for_each(|item| item.merge_state_known = true));
        run_approval_poll(&harness.deps).await.unwrap();
        harness.tick().await;
        action.assert_kept(harness, id, context);
    }
}

#[tokio::test]
async fn keeps_every_user_action_that_lands_during_a_forge_operation_whether_or_not_the_operation_succeeds() {
    for scenario in &SCENARIOS {
        for action in USER_ACTIONS {
            for fails in [false, true] {
                let context =
                    format!("{action:?} while {} (which {})", scenario.name, if fails { "fails" } else { "succeeds" });
                let harness = (scenario.build)();
                let id = format!("task-{}", scenario.target);
                let acted = Arc::new(AtomicBool::new(false));
                let (target, once) = (id.clone(), acted.clone());
                harness.during(scenario.op, move |deps| {
                    if !once.swap(true, Ordering::SeqCst) {
                        action.apply(deps, &target);
                    }
                });
                if fails {
                    harness.fail(scenario.op, "the forge is down");
                }

                run_once(&harness, scenario).await;
                assert!(acted.load(Ordering::SeqCst), "{context}: the operation never ran");
                action.assert_kept(&harness, &id, &context);
                harness.recover(scenario.op);
                keep_going(&harness, action, &id, &context).await;

                let was_already_merging = scenario.op == Op::Merge && scenario.target == "12" && !fails;
                let merges = merged(&harness).iter().filter(|merged| *merged == scenario.target).count();
                assert_eq!(merges, usize::from(was_already_merging), "{context}: merged {merges} times");
            }
        }
    }
}

#[tokio::test]
async fn the_same_forge_operations_end_in_a_merge_when_no_user_action_interrupts_them() {
    for scenario in SCENARIOS.iter().filter(|scenario| scenario.op != Op::Unapprove) {
        let harness = (scenario.build)();
        run_once(&harness, scenario).await;
        harness.edit(|world| world.now = minutes_after(60));
        for _ in 0..4 {
            harness.edit(|world| {
                for item in &mut world.snapshot {
                    item.merge_state_known = true;
                    item.needs_rebase = false;
                }
            });
            harness.tick().await;
        }
        assert!(merged(&harness).contains(&scenario.target.to_string()), "{}", scenario.name);
    }
}

#[tokio::test]
async fn does_not_start_the_next_stage_of_a_task_paused_while_its_pr_mr_was_merging() {
    let harness = lone(approved_candidate("12", 0), approved_pull_request("12"))
        .with(|world| world.work_items = vec![work_item()]);
    harness.during(Op::Merge, |deps| {
        deps.store.update("task-12", |task| task.phase = TaskPhase::Paused);
    });
    harness.tick().await;
    tick_at(&harness, minutes_after(60)).await;

    let paused = harness.task("task-12");
    assert_eq!(paused.phase, TaskPhase::Paused);
    assert_eq!(paused.merged_at.as_deref(), Some(NOW));
    assert_eq!(paused.release_candidate, None);
    assert!(paused.completed_stages.is_empty());
    assert!(spawns(&harness).is_empty());

    resume_task(&harness.deps, "task-12", false).await.unwrap();
    assert_eq!(harness.task("task-12").phase, TaskPhase::CheckingClosure);
}

#[tokio::test]
async fn neither_retargets_nor_rebases_a_task_paused_while_the_default_branch_was_looked_up() {
    for item in [
        RepoReviewRequest { needs_rebase: true, ..approved_pull_request("12") },
        RepoReviewRequest { target_branch: "elsewhere".into(), ..approved_pull_request("12") },
    ] {
        let harness = lone(approved_candidate("12", 0), item);
        harness.during(Op::GetDefaultBranch, |deps| UserAction::Pause.apply(deps, "task-12"));
        harness.tick().await;

        assert!(rebased(&harness).is_empty());
        assert!(retargeted(&harness).is_empty());
    }
}

#[tokio::test]
async fn never_takes_crcs_own_re_approval_for_a_human_one_when_a_revocation_landed_during_it() {
    let carried = TaskApproval { carries_to: Some("head-12".into()), ..approval(HUMAN_APPROVED_AT, "older-head") };
    let harness = lone(Task { approval: Some(carried), ..candidate_task("12", 0) }, pull_request("12"));
    harness.during(Op::Approve, |deps| {
        deps.store.update("task-12", |task| {
            task.approval = None;
            task.approval_cancelled_at = Some(minutes_ago(1));
        });
    });
    harness.fail(Op::Unapprove, "the forge is down");
    harness.tick().await;
    assert_eq!(harness.task("task-12").error.as_deref(), Some("the forge is down"));

    harness.recover(Op::Unapprove);
    for _ in 0..3 {
        tick_at(&harness, minutes_after(60)).await;
    }

    assert_eq!(harness.task("task-12").approval, None);
    assert!(merged(&harness).is_empty());
}
