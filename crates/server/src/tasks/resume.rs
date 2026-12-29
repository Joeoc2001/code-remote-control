use anyhow::bail;
use crc_protocol::{PerStep, Task, TaskPhase};

use crate::tasks::Deps;
use crate::tasks::review_request_link::{has_uncorroborated_link, unlink_review_request};

pub const DISCARDED_CONTAINER_ERROR: &str = "Agent container discarded on resume";

pub fn phase_after_merge(task: &Task) -> TaskPhase {
    if task.work_item.is_none() { TaskPhase::Merged } else { TaskPhase::CheckingClosure }
}

async fn discard_container(deps: &Deps, task: &Task, container_id: &str) -> anyhow::Result<()> {
    let Some(attempt) = task.attempts.last() else {
        bail!("Task {} has an active container but no matching attempt record", task.id);
    };
    let uncorroborated = has_uncorroborated_link(deps, task, attempt).await?;
    let unchanged = deps
        .store
        .get(&task.id)
        .is_some_and(|now| now.active_container_id == task.active_container_id && now.phase == task.phase);
    if !unchanged {
        bail!("Task {} changed while its agent container was being discarded", task.id);
    }
    deps.agents.remove_container_if_present(container_id).await?;
    if uncorroborated {
        unlink_review_request(deps, &task.id);
    }
    let finished_at = deps.now_iso();
    deps.store.update(&task.id, |task| {
        if let Some(attempt) = task.attempts.last_mut() {
            attempt.finished_at = Some(finished_at);
            attempt.error.get_or_insert_with(|| DISCARDED_CONTAINER_ERROR.to_string());
        }
        task.active_container_id = None;
        task.active_step = None;
    });
    Ok(())
}

pub async fn resume_task(deps: &Deps, task_id: &str, discard: bool) -> anyhow::Result<()> {
    let Some(task) = deps.store.get(task_id) else { bail!("Task {task_id} no longer exists") };
    if !matches!(task.phase, TaskPhase::Failed | TaskPhase::Paused) {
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
    deps.store.update(task_id, |task| {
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
    Ok(())
}
