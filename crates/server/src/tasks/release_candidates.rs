use crc_protocol::time::{Instant, iso};
use crc_protocol::{ReleaseCandidate, ReleaseCandidateReleasing, ReleaseState, Task, TaskRestack};
use indexmap::IndexSet;

use crate::tasks::store::TaskBook;

pub fn source_branch(task: &Task) -> String {
    let review_request =
        task.review_request.as_ref().unwrap_or_else(|| panic!("Release candidate {} has no linked PR/MR", task.id));
    review_request.source_branch.clone()
}

pub fn enter_release_candidates(task: &mut Task, now: Instant) {
    if task.release_candidate.is_some() {
        return;
    }
    source_branch(task);
    task.release_candidate = Some(ReleaseCandidate {
        entered_at: iso(now),
        state: ReleaseState::Pending,
        verified: None,
        landing: None,
        releasing: None,
    });
}

pub fn require_restack(task: &mut Task, exclude_branches: Vec<String>, now: Instant, agent_required: bool) {
    if exclude_branches.is_empty() {
        return;
    }
    let (already_excluded, already_required) =
        task.restack.take().map_or((Vec::new(), false), |restack| (restack.exclude_branches, restack.agent_required));
    let branches: IndexSet<String> = already_excluded.into_iter().chain(exclude_branches).collect();
    task.restack = Some(TaskRestack {
        exclude_branches: branches.into_iter().collect(),
        requested_at: iso(now),
        agent_required: agent_required || already_required,
    });
}

pub fn restack_needs_agent(task: &Task) -> bool {
    task.restack.as_ref().is_some_and(|restack| restack.agent_required)
}

pub fn leave_release_candidates(book: &mut TaskBook, id: &str, now: Instant) {
    let Some(leaving) = book.get(id).filter(|task| task.release_candidate.is_some()) else { return };
    let branch = source_branch(leaving);
    let stack = book.stack_ids(&leaving.repo());
    let index = stack.iter().position(|member| member == id).expect("a release candidate is in its own stack");
    let below = stack[..index]
        .iter()
        .map(|member| source_branch(book.get(member).expect("stack members are stored")))
        .collect();

    for member in &stack[index + 1..] {
        let dependant = book.edit(member).expect("stack members are stored");
        require_restack(dependant, vec![branch.clone()], now, true);
        let candidate = dependant.release_candidate.as_mut().expect("stack members are release candidates");
        candidate.state = ReleaseState::Pending;
        candidate.verified = None;
        candidate.landing = None;
        candidate.releasing = None;
    }
    let task = book.edit(id).expect("the leaving task is stored");
    task.release_candidate = None;
    require_restack(task, below, now, true);
}

pub fn start_release(book: &mut TaskBook, member_ids: &[String], now: Instant) {
    for id in member_ids {
        let candidate = book.edit(id).and_then(|task| task.release_candidate.as_mut());
        candidate.expect("only release candidates are released").releasing =
            Some(ReleaseCandidateReleasing { started_at: iso(now) });
    }
}
