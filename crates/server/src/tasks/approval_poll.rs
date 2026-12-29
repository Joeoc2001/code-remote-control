use anyhow::bail;
use crc_protocol::time::iso;
use crc_protocol::{RepoRef, Task, TaskApproval, TaskPhase};
use indexmap::IndexSet;

use crate::forge::ReviewRequestApproval;
use crate::tasks::Deps;
use crate::tasks::approval::approval_covers_head;
use crate::tasks::decide::{approved_since_last_cancellation, fork_cannot_stack_reason};
use crate::tasks::release_candidates::enter_release_candidates;

pub const APPROVAL_POLL_INTERVAL_MS: u64 = 30_000;

struct Sighting {
    task_id: String,
    approval: ReviewRequestApproval,
    diff_hash: Option<String>,
}

fn is_polled(task: &Task) -> bool {
    task.review_request.is_some()
        && task.merged_at.is_none()
        && !matches!(task.phase, TaskPhase::Merged | TaskPhase::CheckingClosure)
}

fn is_unrecorded(task: &Task, approval: &ReviewRequestApproval) -> anyhow::Result<bool> {
    let is_linked = task.review_request.as_ref().is_some_and(|linked| linked.id == approval.id);
    Ok(is_polled(task)
        && is_linked
        && approved_since_last_cancellation(
            task.approval_cancelled_at.as_deref(),
            approval.human_approved_at.as_deref(),
        )?
        && !approval_covers_head(task.approval.as_ref(), Some(&approval.head_sha)))
}

fn is_fork_outside_stack(task: &Task, approval: &ReviewRequestApproval) -> bool {
    task.release_candidate.is_none() && approval.from_fork
}

fn is_idle(task: &Task) -> bool {
    task.active_container_id.is_none()
        && matches!(
            task.phase,
            TaskPhase::WaitingCi | TaskPhase::Rebasing | TaskPhase::WaitingApproval | TaskPhase::WaitingRelease
        )
}

fn record_sighting(deps: &Deps, sighting: Sighting) -> anyhow::Result<()> {
    let Sighting { task_id, approval, diff_hash } = sighting;
    let now = deps.now();
    deps.store.transact(|book| {
        let Some(task) = book.get(&task_id) else { return Ok(()) };
        if !is_unrecorded(task, &approval)? {
            return Ok(());
        }
        let cannot_stack = is_fork_outside_stack(task, &approval);
        if cannot_stack && !is_idle(task) {
            return Ok(());
        }
        let Some(task) = book.edit(&task_id) else { return Ok(()) };
        if cannot_stack {
            task.phase = TaskPhase::Failed;
            task.error = Some(fork_cannot_stack_reason(&approval.reference));
        } else {
            let approved_at = task.approval.take().map_or_else(|| iso(now), |previous| previous.approved_at);
            task.approval = Some(TaskApproval {
                approved_at,
                head_sha: approval.head_sha,
                diff_hash,
                carries_to: None,
                rebasing_from: None,
            });
            enter_release_candidates(task, now);
        }
        Ok(())
    })
}

async fn poll_repository(deps: &Deps, repo: &RepoRef) -> anyhow::Result<()> {
    let forge = deps.forges.get(repo.repo_source);
    let in_repo = || deps.store.list().into_iter().filter(|task| task.is_in(repo));
    let ids: Vec<String> =
        in_repo().filter(is_polled).filter_map(|task| task.review_request.map(|linked| linked.id)).collect();
    if ids.is_empty() {
        return Ok(());
    }

    let mut sightings = Vec::new();
    for approval in forge.list_approvals(&repo.repo_full_name, &ids).await? {
        for task in in_repo() {
            if !is_unrecorded(&task, &approval)? {
                continue;
            }
            let diff_hash = if is_fork_outside_stack(&task, &approval) {
                None
            } else {
                forge.get_diff_hash(&repo.repo_full_name, &approval.id).await?
            };
            sightings.push(Sighting { task_id: task.id, approval: approval.clone(), diff_hash });
        }
    }
    sightings.into_iter().try_for_each(|sighting| record_sighting(deps, sighting))
}

pub async fn run_approval_poll(deps: &Deps) -> anyhow::Result<()> {
    let repos: IndexSet<RepoRef> = deps.store.list().iter().filter(|task| is_polled(task)).map(Task::repo).collect();
    let mut failures = 0;
    for repo in &repos {
        if let Err(err) = poll_repository(deps, repo).await {
            eprintln!("Approval poll of {}:{} failed: {err:?}", repo.repo_source, repo.repo_full_name);
            failures += 1;
        }
    }
    if failures > 0 {
        bail!("Approval poll failed for {failures} of {} repositories", repos.len());
    }
    Ok(())
}
