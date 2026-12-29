use anyhow::{anyhow, bail};
use crc_protocol::{PerStep, Task, TaskPhase};

use crate::tasks::Deps;
use crate::tasks::review_request_link::{forget_in_quick_prompt, has_uncorroborated_link, take_review_request};

pub const DISCARDED_CONTAINER_ERROR: &str = "Agent container discarded on resume";

pub fn phase_after_merge(task: &Task) -> TaskPhase {
    if task.work_item.is_none() { TaskPhase::Merged } else { TaskPhase::CheckingClosure }
}

fn is_resumable(task: &Task) -> bool {
    matches!(task.phase, TaskPhase::Failed | TaskPhase::Paused)
}

async fn discard_container(deps: &Deps, task: &Task, container_id: &str) -> anyhow::Result<()> {
    let Some(attempt) = task.attempts.last() else {
        bail!("Task {} has an active container but no matching attempt record", task.id);
    };
    let uncorroborated = has_uncorroborated_link(deps, task, attempt).await?;
    let changed = || anyhow!("Task {} changed while its agent container was being discarded", task.id);
    let unchanged = deps
        .store
        .get(&task.id)
        .is_some_and(|now| now.active_container_id == task.active_container_id && now.phase == task.phase);
    if !unchanged {
        return Err(changed());
    }
    deps.agents.remove_container_if_present(container_id).await?;
    let (now, finished_at) = (deps.now(), deps.now_iso());
    let unlinked = deps.store.transact(|book| {
        let still_held = |task: &&Task| is_resumable(task) && task.active_container_id.as_deref() == Some(container_id);
        book.get(&task.id).filter(still_held).ok_or_else(changed)?;
        let unlinked = if uncorroborated { take_review_request(book, &task.id, now) } else { None };
        let task = book.edit(&task.id).ok_or_else(changed)?;
        if let Some(attempt) = task.attempts.last_mut() {
            attempt.finished_at = Some(finished_at);
            attempt.error.get_or_insert_with(|| DISCARDED_CONTAINER_ERROR.to_string());
        }
        task.active_container_id = None;
        task.active_step = None;
        anyhow::Ok(unlinked)
    })?;
    if let Some(unlinked) = unlinked {
        forget_in_quick_prompt(deps, &unlinked);
    }
    Ok(())
}

pub async fn resume_task(deps: &Deps, task_id: &str, discard: bool) -> anyhow::Result<()> {
    let Some(task) = deps.store.get(task_id) else { bail!("Task {task_id} no longer exists") };
    if !is_resumable(&task) {
        bail!("Cannot resume task {task_id} in phase '{}'", task.phase);
    }
    match &task.active_container_id {
        Some(container_id) => {
            if task.attempts.last().and_then(|attempt| attempt.container_id.as_ref()) != Some(container_id) {
                bail!("Task {task_id} has an active container but no matching attempt record");
            }
            if discard {
                discard_container(deps, &task, container_id).await?;
            }
        }
        None if discard => bail!("Task {task_id} has no agent container to discard"),
        None => {}
    }

    let resumed_at = deps.now_iso();
    let resumed = deps.store.update_if(task_id, is_resumable, |task| {
        if task.phase == TaskPhase::Failed {
            task.attempts_by_step = PerStep::default();
            task.error = None;
            task.consecutive_errors = 0;
        }
        if task.active_container_id.is_some() {
            if let Some(attempt) = task.attempts.last_mut() {
                attempt.error = None;
                attempt.resumed_at = Some(resumed_at);
            }
            task.phase = TaskPhase::AgentRunning;
        } else {
            task.phase = if task.merged_at.is_some() { phase_after_merge(task) } else { TaskPhase::Spawning };
        }
    });
    if !resumed {
        bail!("Task {task_id} changed while it was being resumed");
    }
    Ok(())
}
