use chrono::TimeDelta;
use crc_protocol::time::{Instant, iso, parse_iso};
use crc_protocol::{
    ContainerCodeStatus, InstanceState, PerStep, ReleaseCandidate, ReleaseCandidateLanding, ReleaseCandidateReleasing,
    ReleaseCandidateVerification, ReleaseState, RepoReviewRequest, Task, TaskApproval, TaskAttempt, TaskPhase,
    TaskRestack, TaskReviewRequestRef, TaskStep, release_candidate_stack,
};

use crate::testing::fakes::{Harness, SimulatedForge};
use crate::testing::fixtures::{
    CONTAINER_ID, CONTAINER_NAME, NOW, RECENT_START, active_container, attempt, code_status, instance_status,
    linked_task, repo, review_request,
};

pub const HUMAN_APPROVED_AT: &str = "2026-08-20T10:00:00.000Z";

pub fn minutes_after(minutes: i64) -> Instant {
    parse_iso(NOW).unwrap() + TimeDelta::minutes(minutes)
}

pub fn minutes_ago(minutes: i64) -> String {
    iso(minutes_after(-minutes))
}

pub async fn ticks(harness: &Harness, count: usize) {
    for _ in 0..count {
        harness.tick().await;
    }
}

pub async fn tick_at(harness: &Harness, now: Instant) {
    harness.edit(|world| world.now = now);
    harness.tick().await;
}

pub fn edit(harness: &Harness, id: &str, change: impl FnOnce(&mut Task)) {
    harness.deps.store.update(id, change).unwrap_or_else(|| panic!("task {id} is gone"));
}

pub fn edit_item(harness: &Harness, id: &str, change: impl FnOnce(&mut RepoReviewRequest)) {
    harness.edit(|world| change(world.open_item(id)));
}

pub fn settle(harness: &Harness, id: &str) {
    edit_item(harness, id, |item| item.merge_state_known = true);
}

pub fn merged(harness: &Harness) -> Vec<String> {
    harness.read(|world| world.merged.clone())
}

pub fn rebased(harness: &Harness) -> Vec<String> {
    harness.read(|world| world.rebased.clone())
}

pub fn removed(harness: &Harness) -> Vec<String> {
    harness.read(|world| world.removed.clone())
}

pub fn spawns(harness: &Harness) -> Vec<(String, TaskStep)> {
    harness
        .read(|world| world.created.iter().map(|created| (created.spawn.task_id.clone(), created.spawn.step)).collect())
}

pub fn first_prompt(harness: &Harness) -> String {
    harness.read(|world| world.created[0].prompt.clone())
}

pub fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    expected.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
}

pub fn retargeted(harness: &Harness) -> Vec<(String, String)> {
    harness.read(|world| world.retargeted.clone())
}

pub fn approved(harness: &Harness) -> Vec<(String, String)> {
    harness.read(|world| world.approved.clone())
}

pub fn unapproved(harness: &Harness) -> Vec<String> {
    harness.read(|world| world.unapproved.clone())
}

pub fn restacked(harness: &Harness) -> Vec<(String, String, String)> {
    harness.read(|world| world.restacked.clone())
}

pub fn restack_of(id: &str, head_sha: &str, onto_sha: &str) -> (String, String, String) {
    (id.into(), head_sha.into(), onto_sha.into())
}

pub fn tasks_of<const N: usize>(harness: &Harness, ids: [&str; N]) -> [Task; N] {
    ids.map(|id| harness.task(&format!("task-{id}")))
}

pub fn errors_of<const N: usize>(harness: &Harness, ids: [&str; N]) -> [Option<String>; N] {
    tasks_of(harness, ids).map(|task| task.error)
}

pub fn phases_of<const N: usize>(harness: &Harness, ids: [&str; N]) -> [TaskPhase; N] {
    tasks_of(harness, ids).map(|task| task.phase)
}

pub fn releasing_of<const N: usize>(harness: &Harness, ids: [&str; N]) -> [Option<ReleaseCandidateReleasing>; N] {
    tasks_of(harness, ids).map(|task| task.release_candidate.and_then(|candidate| candidate.releasing))
}

pub fn stored_states<const N: usize>(harness: &Harness, ids: [&str; N]) -> [ReleaseState; N] {
    tasks_of(harness, ids).map(|task| task.release_candidate.expect("still a release candidate").state)
}

pub fn landing_of(harness: &Harness, id: &str) -> Option<ReleaseCandidateLanding> {
    harness.task(&format!("task-{id}")).release_candidate.and_then(|candidate| candidate.landing)
}

pub fn stack_ids(harness: &Harness) -> Vec<String> {
    release_candidate_stack(&harness.deps.store.list(), &repo()).into_iter().map(|task| task.id.clone()).collect()
}

pub fn approval_when_merging(harness: &Harness) -> Option<TaskApproval> {
    let merging = harness.task_broadcasts().into_iter().rfind(|task| task.phase == TaskPhase::Merging);
    merging.expect("the task never entered the merging phase").approval
}

pub fn approval(approved_at: &str, head_sha: &str) -> TaskApproval {
    TaskApproval {
        approved_at: approved_at.into(),
        head_sha: head_sha.into(),
        diff_hash: Some("diff-hash-1".into()),
        carries_to: None,
        rebasing_from: None,
    }
}

pub fn linked(id: &str, source_branch: &str) -> TaskReviewRequestRef {
    TaskReviewRequestRef {
        id: id.into(),
        url: format!("https://github.com/acme/widgets/pull/{id}"),
        source_branch: source_branch.into(),
    }
}

pub fn pull_request(id: &str) -> RepoReviewRequest {
    RepoReviewRequest {
        id: id.into(),
        reference: format!("#{id}"),
        url: format!("https://github.com/acme/widgets/pull/{id}"),
        source_branch: format!("feature-{id}"),
        head_sha: format!("head-{id}"),
        ..review_request()
    }
}

pub fn approved_pull_request(id: &str) -> RepoReviewRequest {
    RepoReviewRequest { human_approved_at: Some(HUMAN_APPROVED_AT.into()), ..pull_request(id) }
}

pub fn stacked_pull_requests(ids: &[&str]) -> Vec<RepoReviewRequest> {
    let bases = std::iter::once("main".to_string()).chain(ids.iter().map(|id| format!("feature-{id}")));
    ids.iter()
        .zip(bases)
        .map(|(id, target_branch)| RepoReviewRequest { target_branch, ..approved_pull_request(id) })
        .collect()
}

pub fn reviewed_task(id: &str) -> Task {
    Task {
        id: format!("task-{id}"),
        review_request: Some(linked(id, &format!("feature-{id}"))),
        last_reviewed_sha: Some(format!("head-{id}")),
        last_reviewed_diff_hash: Some("diff-hash-1".into()),
        ..linked_task()
    }
}

pub fn candidate(position: usize) -> ReleaseCandidate {
    ReleaseCandidate {
        entered_at: format!("2026-08-20T11:0{position}:00.000Z"),
        state: ReleaseState::Pending,
        verified: None,
        landing: None,
        releasing: None,
    }
}

pub fn releasing() -> Option<ReleaseCandidateReleasing> {
    Some(ReleaseCandidateReleasing { started_at: minutes_ago(1) })
}

pub fn releasing_now() -> Option<ReleaseCandidateReleasing> {
    Some(ReleaseCandidateReleasing { started_at: NOW.into() })
}

pub fn landing(main_sha: &str, head_sha: &str, refused_head_sha: Option<&str>) -> Option<ReleaseCandidateLanding> {
    Some(ReleaseCandidateLanding {
        main_sha: main_sha.into(),
        head_sha: head_sha.into(),
        refused_head_sha: refused_head_sha.map(str::to_string),
    })
}

pub fn verified(head_sha: &str, parent_head_sha: &str) -> Option<ReleaseCandidateVerification> {
    Some(ReleaseCandidateVerification { head_sha: head_sha.into(), parent_head_sha: Some(parent_head_sha.to_string()) })
}

pub fn restack(requested_at: &str, agent_required: bool) -> Option<TaskRestack> {
    Some(TaskRestack { exclude_branches: vec!["feature-12".into()], requested_at: requested_at.into(), agent_required })
}

pub fn candidate_task(id: &str, position: usize) -> Task {
    Task { release_candidate: Some(candidate(position)), ..reviewed_task(id) }
}

pub fn approval_at(id: &str) -> TaskApproval {
    approval(HUMAN_APPROVED_AT, &format!("head-{id}"))
}

pub fn just_approved(id: &str) -> TaskApproval {
    TaskApproval { approved_at: NOW.into(), ..approval_at(id) }
}

pub fn approved_candidate(id: &str, position: usize) -> Task {
    Task { approval: Some(approval_at(id)), ..candidate_task(id, position) }
}

pub fn revoked_candidate(id: &str, position: usize) -> Task {
    Task { approval_cancelled_at: Some(NOW.into()), ..candidate_task(id, position) }
}

pub fn chain(ids: &[&str]) -> Vec<Task> {
    ids.iter().enumerate().map(|(position, id)| approved_candidate(id, position)).collect()
}

pub fn simulated(tasks: impl IntoIterator<Item = Task>, snapshot: Vec<RepoReviewRequest>) -> Harness {
    Harness::new(tasks).with(|world| {
        world.snapshot = snapshot;
        world.simulated = Some(SimulatedForge::default());
    })
}

pub fn unsettled() -> Option<SimulatedForge> {
    Some(SimulatedForge { settles_retargets: false, ..SimulatedForge::default() })
}

pub fn conflicting() -> Option<SimulatedForge> {
    Some(SimulatedForge { conflicts_after_merge: true, ..SimulatedForge::default() })
}

pub fn running(step: TaskStep) -> Task {
    let mut attempts_by_step = PerStep { implement: 1, ..PerStep::default() };
    attempts_by_step[step] = 1;
    Task {
        phase: TaskPhase::AgentRunning,
        active_container_id: Some(CONTAINER_ID.into()),
        active_step: Some(step),
        attempts_by_step,
        attempts: vec![TaskAttempt { started_at: RECENT_START.into(), ..attempt(step) }],
        ..linked_task()
    }
}

pub fn implementing_task() -> Task {
    Task {
        review_request: None,
        attempts_by_step: PerStep { implement: 1, ..PerStep::default() },
        ..running(TaskStep::Implement)
    }
}

pub fn report_state(harness: &Harness, state: InstanceState) {
    harness.edit(|world| {
        world.instance_status.insert(CONTAINER_NAME.into(), instance_status(state, Some(NOW)));
    });
}

pub fn report_code(harness: &Harness, status: ContainerCodeStatus) {
    harness.edit(|world| {
        world.code_status.insert(CONTAINER_NAME.into(), status);
    });
}

pub fn with_agent(tasks: impl IntoIterator<Item = Task>, state: InstanceState) -> Harness {
    let harness = Harness::new(tasks).with(|world| {
        world.containers.insert(CONTAINER_ID.into(), active_container("running"));
    });
    report_state(&harness, state);
    harness
}

pub async fn finish_on(harness: &Harness, review_request: Option<TaskReviewRequestRef>) {
    report_state(harness, InstanceState::Finished);
    report_code(harness, code_status(review_request));
    ticks(harness, 2).await;
}

pub fn unlinked_text_task(step: TaskStep) -> Task {
    Task {
        review_request: None,
        work_item: None,
        source_text: Some("Add widgets".into()),
        attempts_by_step: PerStep { create_issue: 1, ..PerStep::default() },
        ..running(step)
    }
}
