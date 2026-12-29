use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::TimeDelta;
use crc_protocol::time::{iso, parse_iso};
use crc_protocol::{
    ContainerCodeStatus, FinishedObservation, InstanceState, MergeMethod, PerStep, ReleaseCandidate, ReleaseState,
    RepoReviewRequest, RepoWorkItem, ReviewRequestCiState, ReviewRequestState, Task, TaskApproval, TaskPhase,
    TaskReviewRequestRef, TaskStep,
};

use crate::agents::{TaskContainer, TaskSpawn};
use crate::tasks::Deps;
use crate::tasks::resume::resume_task;
use crate::tasks::scheduler::{ATTEMPT_MAX_LIFETIME_MS, CLOSURE_GRACE_MS, MAX_CONSECUTIVE_ERRORS};
use crate::testing::fakes::{Harness, Op};
use crate::testing::fixtures::{
    NOW, active_container, code_status, container, instance_status, linked_ref, linked_task, review_request, task,
    text_task,
};

use super::agent_world::{
    HarnessViews, agent_reporting, finished_agent, finished_attempt, host_agent, implementing_task, minutes_ago,
    only_attempt, open_issue, opened_pr, report_code, unreachable_agent,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UserAction {
    Pause,
    Delete,
    RevokeApproval,
}

impl UserAction {
    fn apply(self, deps: &Deps) {
        match self {
            UserAction::Pause => {
                assert!(deps.store.update_if("task-1", Task::is_live, |task| task.phase = TaskPhase::Paused));
            }
            UserAction::Delete => deps.store.remove("task-1"),
            UserAction::RevokeApproval => {
                let cancelled_at = deps.now_iso();
                deps.store.update("task-1", |task| {
                    task.approval = None;
                    task.approval_cancelled_at = Some(cancelled_at);
                });
            }
        }
    }

    fn assert_kept(self, harness: &Harness, scenario: &str) {
        let stored = harness.deps.store.get("task-1");
        match self {
            UserAction::Pause => assert_eq!(stored.unwrap().phase, TaskPhase::Paused, "{scenario}: pause lost"),
            UserAction::Delete => {
                assert_eq!(stored, None, "{scenario}: deleted task reappeared");
                let state = harness.state_dir.path();
                let saved = std::fs::read_to_string(state.join("tasks.json")).unwrap();
                assert!(!saved.contains(r#""id": "task-1""#), "{scenario}: deleted task was saved again");
                assert!(!state.join("task-logs/task-1").exists(), "{scenario}: deleted task's logs reappeared");
                let (created, removed) = harness.read(|world| (world.created.len(), world.removed.clone()));
                for index in 0..created {
                    let id = format!("abcd00000000000{index}");
                    assert!(removed.contains(&id), "{scenario}: the deleted task's new container was left running");
                }
            }
            UserAction::RevokeApproval => {
                let task = stored.unwrap();
                assert_eq!(task.approval, None, "{scenario}: approval came back");
                assert!(task.approval_cancelled_at.is_some(), "{scenario}: revocation forgotten");
            }
        }
    }
}

async fn act_during(op: Op, scenario: &str, build: impl Fn() -> Harness, action: UserAction) -> Harness {
    let harness = build();
    let acted = Arc::new(AtomicBool::new(false));
    let seen = acted.clone();
    harness.during(op, move |deps| {
        if !seen.swap(true, Ordering::SeqCst) {
            action.apply(deps);
        }
    });
    harness.tick().await;
    assert!(acted.load(Ordering::SeqCst), "{scenario} never reached {op:?}");
    action.assert_kept(&harness, scenario);
    harness
}

async fn assert_action_survives(op: Op, scenario: &str, build: impl Fn() -> Harness, action: UserAction) {
    let scenario = format!("{action:?} during {op:?}, {scenario}");
    let harness = act_during(op, &scenario, build, action).await;
    let created = harness.created_steps().len();
    for _ in 0..3 {
        harness.advance(TimeDelta::seconds(30));
        harness.tick().await;
        action.assert_kept(&harness, &scenario);
    }
    if action != UserAction::RevokeApproval {
        assert_eq!(harness.created_steps().len(), created, "{scenario}: another agent was started");
    }
    assert!(harness.read(|world| world.merged.is_empty()), "{scenario}: merged");
}

async fn assert_every_action_survives(op: Op, scenario: &str, build: impl Fn() -> Harness) {
    for action in [UserAction::Pause, UserAction::Delete, UserAction::RevokeApproval] {
        assert_action_survives(op, scenario, &build, action).await;
    }
}

async fn assert_pause_and_delete_survive(op: Op, scenario: &str, build: impl Fn() -> Harness) {
    for action in [UserAction::Pause, UserAction::Delete] {
        assert_action_survives(op, scenario, &build, action).await;
    }
}

fn approved(task: Task) -> Task {
    let approval = TaskApproval {
        approved_at: "2026-08-20T11:00:00.000Z".into(),
        head_sha: "abc123".into(),
        diff_hash: Some("diff-hash-1".into()),
        carries_to: None,
        rebasing_from: None,
    };
    Task { approval: Some(approval), last_reviewed_sha: Some("abc123".into()), ..task }
}

fn fixing_ci() -> Task {
    let mut task = approved(only_attempt(TaskStep::FixCi));
    task.attempts[0].head_sha_before = Some("abc123".into());
    task
}

fn implementing() -> Task {
    approved(implementing_task())
}

fn confirmed(mut task: Task) -> Task {
    task.attempts[0].finished_observation =
        Some(FinishedObservation { head_sha: "abc123".into(), observed_at: NOW.into() });
    task
}

fn one_error_from_failing(task: Task) -> Task {
    Task { consecutive_errors: MAX_CONSECUTIVE_ERRORS - 1, error: Some("earlier".into()), ..task }
}

fn outlived(mut task: Task) -> Task {
    task.attempts[0].started_at = iso(parse_iso(NOW).unwrap() - TimeDelta::milliseconds(ATTEMPT_MAX_LIFETIME_MS));
    task
}

fn working(task: Task) -> Harness {
    agent_reporting(task, instance_status(InstanceState::Working, Some(NOW)))
}

fn stalled() -> Harness {
    let mut task = fixing_ci();
    task.attempts[0].started_at = minutes_ago(180);
    agent_reporting(task, instance_status(InstanceState::Working, Some(&minutes_ago(60))))
}

fn exited(task: Task) -> Harness {
    Harness::new([task]).with(|world| {
        host_agent(world, "exited");
        world.single_items.insert("12".into(), review_request());
    })
}

fn listing(harness: Harness, listed: RepoReviewRequest) -> Harness {
    harness.with(|world| world.snapshot = vec![listed])
}

fn failing(harness: Harness, op: Op) -> Harness {
    harness.fail(op, "the operation failed");
    harness
}

fn finished_fixing_ci() -> Harness {
    listing(finished_agent(confirmed(fixing_ci()), code_status(None)), review_request())
}

fn finished_with_a_material_change() -> Harness {
    let code = ContainerCodeStatus { is_material_change: Some(true), ..code_status(None) };
    listing(finished_agent(confirmed(fixing_ci()), code), review_request())
}

fn finished_without_a_deliverable() -> Harness {
    finished_agent(confirmed(implementing()), code_status(None))
}

fn finished_implementing() -> Harness {
    listing(finished_agent(confirmed(implementing()), opened_pr()), review_request())
}

fn unfinishable() -> Harness {
    agent_reporting(one_error_from_failing(fixing_ci()), instance_status(InstanceState::Finished, Some(NOW)))
}

#[tokio::test]
async fn survives_get_container() {
    let op = Op::GetContainer;
    assert_every_action_survives(op, "still working", || working(fixing_ci())).await;
    assert_every_action_survives(op, "vanished", || listing(Harness::new([fixing_ci()]), review_request())).await;
    assert_every_action_survives(op, "exited", || listing(exited(fixing_ci()), review_request())).await;
    assert_every_action_survives(op, "restarting", || {
        Harness::new([fixing_ci()]).with(|world| host_agent(world, "restarting"))
    })
    .await;
    assert_every_action_survives(op, "inspection failing for the last time", || {
        failing(Harness::new([one_error_from_failing(fixing_ci())]), op)
    })
    .await;
}

#[tokio::test]
async fn survives_fetch_instance_status() {
    let op = Op::FetchInstanceStatus;
    assert_every_action_survives(op, "still working", || working(fixing_ci())).await;
    assert_every_action_survives(op, "finished", finished_fixing_ci).await;
    assert_every_action_survives(op, "finished without a PR", finished_without_a_deliverable).await;
    assert_every_action_survives(op, "stalled", stalled).await;
    assert_every_action_survives(op, "unreachable", || unreachable_agent(fixing_ci())).await;
    assert_every_action_survives(op, "outlived", || working(outlived(fixing_ci()))).await;
}

#[tokio::test]
async fn survives_fetch_code_status() {
    let op = Op::FetchCodeStatus;
    assert_every_action_survives(op, "first finished tick", || finished_agent(fixing_ci(), code_status(None))).await;
    assert_every_action_survives(op, "opened a PR", || finished_agent(implementing(), opened_pr())).await;
    assert_every_action_survives(op, "confirmed", finished_fixing_ci).await;
    assert_every_action_survives(op, "confirmed with a material change", finished_with_a_material_change).await;
    assert_every_action_survives(op, "confirmed without a PR", finished_without_a_deliverable).await;
    assert_every_action_survives(op, "looking for a provisional link", || {
        working(implementing()).with(|world| report_code(world, opened_pr()))
    })
    .await;
    assert_every_action_survives(op, "outlived", || {
        working(outlived(implementing())).with(|world| report_code(world, opened_pr()))
    })
    .await;
    assert_every_action_survives(op, "failing for the last time", unfinishable).await;
}

#[tokio::test]
async fn survives_poke_agent() {
    let op = Op::PokeAgent;
    assert_every_action_survives(op, "stalled", stalled).await;
    assert_every_action_survives(op, "closure notice", finished_implementing).await;
    assert_every_action_survives(op, "failing for the last time", || {
        let harness = failing(stalled(), op);
        harness.deps.store.update("task-1", |task| task.consecutive_errors = MAX_CONSECUTIVE_ERRORS - 1);
        harness
    })
    .await;
}

#[tokio::test]
async fn survives_get_container_log_tail() {
    let op = Op::GetContainerLogTail;
    assert_every_action_survives(op, "confirmed", finished_fixing_ci).await;
    assert_every_action_survives(op, "confirmed with a material change", finished_with_a_material_change).await;
    assert_every_action_survives(op, "log unavailable", || failing(finished_fixing_ci(), op)).await;
    assert_every_action_survives(op, "held without a PR", finished_without_a_deliverable).await;
    assert_every_action_survives(op, "held at the lifetime limit", || working(outlived(fixing_ci()))).await;
    assert_every_action_survives(op, "held after repeated errors", unfinishable).await;
    assert_every_action_survives(op, "exited", || listing(exited(fixing_ci()), review_request())).await;
}

fn beside_another_tasks_orphan(task: Task) -> Harness {
    Harness::new([task]).with(|world| {
        let orphan = container("0a0a0a0a0a0a0a0a", "crc-orphan-0a0a0a", "running");
        world.containers.insert(orphan.id.clone(), orphan.clone());
        world.task_containers = vec![
            TaskContainer { container: orphan, spawn: None },
            TaskContainer {
                container: active_container("running"),
                spawn: Some(TaskSpawn {
                    task_id: "task-1".into(),
                    step: TaskStep::Implement,
                    head_sha_before: None,
                    diff_hash_before: None,
                }),
            },
        ];
        host_agent(world, "running");
    })
}

#[tokio::test]
async fn survives_remove_container() {
    let op = Op::RemoveContainer;
    assert_every_action_survives(op, "confirmed", finished_fixing_ci).await;
    assert_every_action_survives(op, "removal failing", || failing(finished_fixing_ci(), op)).await;
    assert_every_action_survives(op, "exited", || listing(exited(fixing_ci()), review_request())).await;
    assert_every_action_survives(op, "exited while implementing", || exited(implementing())).await;
    assert_every_action_survives(op, "orphan removed before an adoption", || {
        beside_another_tasks_orphan(approved(task()))
    })
    .await;
    assert_every_action_survives(op, "orphan removed before a watched agent", || {
        beside_another_tasks_orphan(fixing_ci())
    })
    .await;
}

fn failed_ci() -> RepoReviewRequest {
    RepoReviewRequest { ci_state: ReviewRequestCiState::Failed, ..review_request() }
}

fn about_to_fix_ci() -> Harness {
    listing(Harness::new([approved(Task { phase: TaskPhase::WaitingCi, ..linked_task() })]), failed_ci())
}

fn candidate(entered_at: &str) -> Option<ReleaseCandidate> {
    Some(ReleaseCandidate {
        entered_at: entered_at.into(),
        state: ReleaseState::Pending,
        verified: None,
        landing: None,
        releasing: None,
    })
}

fn merged_outside_the_app_below_a_dependant() -> Harness {
    let bottom = Task {
        phase: TaskPhase::WaitingRelease,
        release_candidate: candidate("2026-08-20T11:00:00.000Z"),
        ..approved(linked_task())
    };
    let dependant = Task {
        id: "task-2".into(),
        review_request: Some(TaskReviewRequestRef { id: "13".into(), ..linked_ref() }),
        phase: TaskPhase::Paused,
        release_candidate: candidate("2026-08-20T11:10:00.000Z"),
        ..bottom.clone()
    };
    Harness::new([bottom, dependant]).with(|world| {
        world.config_file.merge_method = Some(MergeMethod::Squash);
        let merged = RepoReviewRequest { state: ReviewRequestState::Merged, ..review_request() };
        world.single_items.insert("12".into(), merged);
        world.work_items = vec![open_issue()];
    })
}

#[tokio::test]
async fn survives_load_configurations() {
    let op = Op::LoadConfigurations;
    assert_every_action_survives(op, "first agent", || Harness::new([approved(task())])).await;
    assert_every_action_survives(op, "fixing CI", about_to_fix_ci).await;
    assert_every_action_survives(op, "failing for the last time", || {
        failing(Harness::new([one_error_from_failing(approved(task()))]), op)
    })
    .await;
    assert_every_action_survives(op, "recording a merge", merged_outside_the_app_below_a_dependant).await;
}

#[tokio::test]
async fn a_pause_during_a_merge_record_still_records_the_merge_and_resumes_into_the_closure_check() {
    let build = merged_outside_the_app_below_a_dependant;
    let harness = act_during(Op::LoadConfigurations, "recording a merge", build, UserAction::Pause).await;

    let paused = harness.task("task-1");
    assert_eq!(paused.merged_at.as_deref(), Some(NOW));
    assert_eq!(paused.release_candidate, None);
    assert_eq!(harness.task("task-2").restack.unwrap().exclude_branches, ["feature"]);

    resume_task(&harness.deps, "task-1", false).await.unwrap();
    assert_eq!(harness.task("task-1").phase, TaskPhase::CheckingClosure);
}

#[tokio::test]
async fn starts_no_agent_when_the_task_is_paused_or_deleted_while_configurations_load() {
    for action in [UserAction::Pause, UserAction::Delete] {
        for build in [|| Harness::new([approved(task())]), about_to_fix_ci] {
            let harness = act_during(Op::LoadConfigurations, "about to spawn", build, action).await;
            assert!(harness.created_steps().is_empty(), "{action:?}");
        }
    }
}

#[tokio::test]
async fn survives_create_container() {
    let op = Op::CreateContainer;
    assert_every_action_survives(op, "first agent", || Harness::new([approved(task())])).await;
    assert_every_action_survives(op, "fixing CI", about_to_fix_ci).await;
    assert_every_action_survives(op, "failing for the last time", || {
        failing(Harness::new([one_error_from_failing(approved(task()))]), op)
    })
    .await;
}

fn issue_created() -> Harness {
    let created = Task {
        created_issue_url: Some(open_issue().url),
        attempts_by_step: PerStep { create_issue: 1, ..PerStep::default() },
        attempts: vec![finished_attempt(TaskStep::CreateIssue)],
        ..approved(text_task())
    };
    Harness::new([created])
}

fn checking_closure(work_items: Vec<RepoWorkItem>) -> Harness {
    let merged_at = parse_iso(NOW).unwrap() - TimeDelta::milliseconds(CLOSURE_GRACE_MS);
    let merged = Task { phase: TaskPhase::CheckingClosure, merged_at: Some(iso(merged_at)), ..linked_task() };
    Harness::new([merged]).with(|world| world.work_items = work_items)
}

#[tokio::test]
async fn survives_list_work_items() {
    let op = Op::ListWorkItems;
    assert_every_action_survives(op, "created issue found", || {
        issue_created().with(|world| world.work_items = vec![open_issue()])
    })
    .await;
    assert_every_action_survives(op, "created issue missing", issue_created).await;
    assert_every_action_survives(op, "created issue lookup failing", || failing(issue_created(), op)).await;
    assert_pause_and_delete_survive(op, "issue closed", || checking_closure(Vec::new())).await;
    assert_pause_and_delete_survive(op, "issue still open", || checking_closure(vec![open_issue()])).await;
    assert_pause_and_delete_survive(op, "closure check failing", || failing(checking_closure(Vec::new()), op)).await;
}

#[tokio::test]
async fn survives_get_closing_references() {
    let op = Op::GetClosingReferences;
    assert_every_action_survives(op, "PR closes nothing", finished_implementing).await;
    assert_every_action_survives(op, "PR closes the issue", || {
        finished_implementing().with(|world| world.closing_references = vec!["#7".into()])
    })
    .await;
    assert_every_action_survives(op, "failing for the last time", || {
        let harness = failing(finished_implementing(), op);
        harness.deps.store.update("task-1", |task| task.consecutive_errors = MAX_CONSECUTIVE_ERRORS - 1);
        harness
    })
    .await;
}
