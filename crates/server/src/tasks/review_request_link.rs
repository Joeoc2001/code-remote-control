use crc_protocol::time::Instant;
use crc_protocol::{
    ContainerCodeStatus, RepoReviewRequest, ReviewRequestStatus, Task, TaskAttempt, TaskReviewRequestRef, TaskStep,
};

use crate::forge::mentions::mentions;
use crate::tasks::Deps;
use crate::tasks::release_candidates::leave_release_candidates;
use crate::tasks::store::TaskBook;

pub fn references_review_request(task: &Task, review_request_id: &str) -> bool {
    task.review_request.as_ref().is_some_and(|linked| linked.id == review_request_id)
        || task.completed_stages.iter().any(|stage| stage.review_request.id == review_request_id)
}

pub fn mentions_work_item_of(review_request: &RepoReviewRequest, task: &Task) -> bool {
    task.work_item.as_ref().is_some_and(|item| mentions(&review_request.title, review_request.body.as_deref(), item))
}

fn patch_quick_prompt_review_requests(deps: &Deps, task: &Task, patch: impl FnOnce(&mut Vec<String>)) {
    let Some(prompt) = task.quick_prompt_id.as_ref().and_then(|id| deps.quick_prompts.get(id)) else { return };
    let mut review_request_ids = prompt.review_request_ids.clone();
    patch(&mut review_request_ids);
    if review_request_ids != prompt.review_request_ids {
        deps.quick_prompts.update(&prompt.id, |prompt| prompt.review_request_ids = review_request_ids);
    }
}

pub struct Unlinked {
    task: Task,
    review_request_id: String,
}

pub fn take_review_request(book: &mut TaskBook, task_id: &str, now: Instant) -> Option<Unlinked> {
    let task = book.get(task_id)?.clone();
    let review_request_id = task.review_request.as_ref()?.id.clone();
    leave_release_candidates(book, task_id, now);
    let edited = book.edit(task_id)?;
    edited.restack = None;
    edited.approval = None;
    edited.review_request = None;
    Some(Unlinked { task, review_request_id })
}

pub fn forget_in_quick_prompt(deps: &Deps, unlinked: &Unlinked) {
    patch_quick_prompt_review_requests(deps, &unlinked.task, |ids| ids.retain(|id| *id != unlinked.review_request_id));
}

pub fn unlink_review_request(deps: &Deps, task_id: &str) {
    let now = deps.now();
    if let Some(unlinked) = deps.store.transact(|book| take_review_request(book, task_id, now)) {
        forget_in_quick_prompt(deps, &unlinked);
    }
}

fn link_review_request(deps: &Deps, task_id: &str, found: &ReviewRequestStatus) {
    unlink_review_request(deps, task_id);
    let linked = TaskReviewRequestRef {
        id: found.id.clone(),
        url: found.url.clone(),
        source_branch: found.source_branch.clone(),
    };
    deps.store.update(task_id, |task| task.review_request = Some(linked));
    if let Some(task) = deps.store.get(task_id) {
        patch_quick_prompt_review_requests(deps, &task, |ids| {
            if !ids.contains(&found.id) {
                ids.push(found.id.clone());
            }
        });
    }
}

fn has_unconfirmed_link(task: &Task, attempt: &TaskAttempt) -> bool {
    attempt.step == TaskStep::Implement && attempt.closure_notice.is_none() && task.review_request.is_some()
}

pub fn capture_finished_attempt_link(
    deps: &Deps,
    task_id: &str,
    attempt_index: usize,
    code_status: &ContainerCodeStatus,
) {
    let Some(task) = deps.store.get(task_id) else { return };
    let attempt = &task.attempts[attempt_index];
    let Some(found) = &code_status.review_request else {
        if has_unconfirmed_link(&task, attempt) {
            unlink_review_request(deps, task_id);
        }
        return;
    };
    if let Some(linked) = &task.review_request
        && (linked.id == found.id || attempt.step != TaskStep::Implement)
    {
        return;
    }
    link_review_request(deps, task_id, found);
    deps.store.update(task_id, |task| task.attempts[attempt_index].closure_notice = None);
}

pub async fn has_uncorroborated_link(deps: &Deps, task: &Task, attempt: &TaskAttempt) -> anyhow::Result<bool> {
    let Some(linked) = task.review_request.as_ref().filter(|_| has_unconfirmed_link(task, attempt)) else {
        return Ok(false);
    };
    let review_request = deps.forge_of(task).get_review_request(&task.repo_full_name, &linked.id).await?;
    Ok(!mentions_work_item_of(&review_request, task))
}

pub fn capture_provisional_link(deps: &Deps, task_id: &str, code_status: &ContainerCodeStatus) -> bool {
    let Some(task) = deps.store.get(task_id) else { return false };
    let Some(found) = &code_status.review_request else { return false };
    if task.review_request.is_some() || !found.state.to_lowercase().starts_with("open") {
        return false;
    }
    let repo = task.repo();
    if deps.store.list().iter().any(|other| other.is_in(&repo) && references_review_request(other, &found.id)) {
        return false;
    }
    link_review_request(deps, task_id, found);
    true
}
