use crate::forge::RepoRef;
use crate::task::{ReleaseState, Task, TaskApproval, TaskPhase};
use crate::time::{Instant, from_ms, iso, parse_ms};

pub const RELEASE_COOLDOWN_MS: i64 = 15 * 60 * 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberReleaseState {
    Pending,
    Releasable,
    AwaitingApproval,
    Blocked,
    Failed,
    Paused,
}

impl MemberReleaseState {
    pub fn as_str(self) -> &'static str {
        match self {
            MemberReleaseState::Pending => "pending",
            MemberReleaseState::Releasable => "releasable",
            MemberReleaseState::AwaitingApproval => "awaiting_approval",
            MemberReleaseState::Blocked => "blocked",
            MemberReleaseState::Failed => "failed",
            MemberReleaseState::Paused => "paused",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReleaseChainStatus {
    Releasing { slice_size: usize },
    NothingReleasable,
    WaitingForTerminal { slice_size: usize, task_ids: Vec<String> },
    CoolingDown { slice_size: usize, ready_at: String },
    Ready { slice_size: usize },
}

pub fn release_candidate_stack<'a>(tasks: impl IntoIterator<Item = &'a Task>, repo: &RepoRef) -> Vec<&'a Task> {
    let mut stack: Vec<(&str, &Task)> = tasks
        .into_iter()
        .filter(|task| task.is_in(repo))
        .filter_map(|task| task.release_candidate.as_ref().map(|candidate| (candidate.entered_at.as_str(), task)))
        .collect();
    stack.sort_by(|(entered_a, a), (entered_b, b)| {
        (entered_a, &a.created_at, &a.id).cmp(&(entered_b, &b.created_at, &b.id))
    });
    stack.into_iter().map(|(_, task)| task).collect()
}

pub fn release_cooldown_ends_at(approval: &TaskApproval) -> i64 {
    parse_ms(&approval.approved_at).expect("approvals carry a valid approvedAt") + RELEASE_COOLDOWN_MS
}

pub fn release_state_of(task: &Task) -> MemberReleaseState {
    let candidate = task.release_candidate.as_ref().expect("only a release candidate has a release state");
    match task.phase {
        TaskPhase::Failed => return MemberReleaseState::Failed,
        TaskPhase::Paused => return MemberReleaseState::Paused,
        TaskPhase::WaitingApproval | TaskPhase::WaitingRelease | TaskPhase::Merging => {}
        TaskPhase::Spawning
        | TaskPhase::AgentRunning
        | TaskPhase::WaitingCi
        | TaskPhase::Rebasing
        | TaskPhase::CheckingClosure
        | TaskPhase::Merged => return MemberReleaseState::Pending,
    }
    if task.active_container_id.is_some() {
        return MemberReleaseState::Pending;
    }
    match (candidate.state, task.approval.is_some()) {
        (ReleaseState::Releasable, true) => MemberReleaseState::Releasable,
        (ReleaseState::Releasable, false) | (ReleaseState::AwaitingApproval, false) => {
            MemberReleaseState::AwaitingApproval
        }
        (ReleaseState::AwaitingApproval, true) | (ReleaseState::Pending, _) => MemberReleaseState::Pending,
        (ReleaseState::Blocked, _) => MemberReleaseState::Blocked,
    }
}

pub fn release_slice<'a>(stack: &[&'a Task]) -> Vec<&'a Task> {
    if stack.iter().any(|task| task.is_releasing()) {
        return stack.iter().copied().take_while(|task| task.is_releasing()).collect();
    }
    stack.iter().copied().take_while(|task| release_state_of(task) == MemberReleaseState::Releasable).collect()
}

pub fn is_pool_terminal(stack: &[&Task]) -> bool {
    stack.iter().all(|task| release_state_of(task) != MemberReleaseState::Pending)
}

pub fn release_chain_status(stack: &[&Task], now: Instant) -> Option<ReleaseChainStatus> {
    if stack.is_empty() {
        return None;
    }
    let slice = release_slice(stack);
    let slice_size = slice.len();
    if stack.iter().any(|task| task.is_releasing()) {
        return Some(ReleaseChainStatus::Releasing { slice_size });
    }
    let approvals: Vec<i64> =
        slice.iter().filter_map(|task| task.approval.as_ref()).map(release_cooldown_ends_at).collect();
    let Some(ready_at) = approvals.into_iter().max() else {
        return Some(ReleaseChainStatus::NothingReleasable);
    };
    let task_ids: Vec<String> = stack
        .iter()
        .filter(|task| release_state_of(task) == MemberReleaseState::Pending)
        .map(|task| task.id.clone())
        .collect();
    if !task_ids.is_empty() {
        return Some(ReleaseChainStatus::WaitingForTerminal { slice_size, task_ids });
    }
    Some(if now.timestamp_millis() < ready_at {
        ReleaseChainStatus::CoolingDown { slice_size, ready_at: iso(from_ms(ready_at)) }
    } else {
        ReleaseChainStatus::Ready { slice_size }
    })
}
