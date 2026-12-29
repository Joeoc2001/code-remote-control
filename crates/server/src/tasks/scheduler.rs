use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use anyhow::{Context, anyhow, bail};
use async_trait::async_trait;
use crc_protocol::prompts::{
    IS_MATERIAL_PATH, ReviewNitMode, build_closure_notice_prompt, build_create_issue_prompt, build_fix_ci_prompt,
    build_rebase_prompt, build_restack_prompt, build_review_comments_prompt, build_review_request_prompt,
    build_stall_poke_prompt, build_task_implement_prompt,
};
use crc_protocol::time::{Instant, iso, parse_ms};
use crc_protocol::{
    ClosureNotice, ContainerCodeStatus, FinishedObservation, InstanceState, InstanceStatus, ManagedContainer,
    MergeMethod, PerStep, QuickPrompt, ReleaseCandidateLanding, ReleaseCandidateVerification, ReleaseState, RepoRef,
    RepoReviewRequest, RepoSource, RepoWorkItem, Task, TaskApproval, TaskAttempt, TaskForgeRebase, TaskPhase,
    TaskReviewRequestRef, TaskStage, TaskStep, is_pool_terminal, release_cooldown_ends_at, release_slice,
};
use indexmap::IndexMap;
use tokio::sync::OnceCell;
use url::Url;

use crate::agents::{CreateContainerOptions, TaskContainer, TaskSpawn};
use crate::forge::{Forge, RestackTarget};
use crate::tasks::Deps;
use crate::tasks::approval::{approval_covers_head, withdraw_approval};
use crate::tasks::decide::{
    ForgeFacts, NIT_THREAD_REVIEW_LIMIT, StackContext, StackPosition, TaskDecision, completed_reviews, decide,
};
use crate::tasks::new_task::{TaskOrigin, find_missing_config, find_unfinished_instance, make_new_task};
use crate::tasks::release_candidates::{
    enter_release_candidates, require_restack, restack_needs_agent, source_branch, start_release,
};
use crate::tasks::resume::phase_after_merge;
use crate::tasks::review_request_link::{
    capture_finished_attempt_link, capture_provisional_link, has_uncorroborated_link, unlink_review_request,
};
use crate::tasks::store::TaskBook;
use crate::tasks::watched_repos::check_watched_repos;

pub const TASK_TICK_INTERVAL_MS: u64 = 30_000;
pub const STALL_POKE_INTERVAL_MS: i64 = 30 * 60 * 1000;
pub const ATTEMPT_MAX_LIFETIME_MS: i64 = 24 * 60 * 60 * 1000;
pub const MAX_CONSECUTIVE_ERRORS: u32 = 5;
pub const CLOSURE_GRACE_MS: i64 = 2 * 60 * 1000;
pub const HELD_CONTAINER_SUFFIX: &str =
    "; its container was kept so the agent can be inspected or prompted from the terminal";

fn timestamp_ms(timestamp: &str) -> anyhow::Result<i64> {
    parse_ms(timestamp).map_err(|err| anyhow!(err))
}

fn reports_materiality(step: TaskStep) -> bool {
    match step {
        TaskStep::Implement | TaskStep::Rebase | TaskStep::FixCi | TaskStep::AddressComments => true,
        TaskStep::CreateIssue | TaskStep::Review => false,
    }
}

fn is_awaiting_decision(task: &Task) -> bool {
    task.is_schedulable() && task.active_container_id.is_none()
}

fn has_error(task: &Task) -> bool {
    task.error.is_some() || task.consecutive_errors > 0
}

fn clear_error(task: &mut Task) {
    task.error = None;
    task.consecutive_errors = 0;
}

fn move_to(task: &mut Task, phase: TaskPhase) {
    if task.is_schedulable() {
        task.phase = phase;
    }
}

fn runs_in(task: &Task, container_id: &str) -> bool {
    task.active_container_id.as_deref() == Some(container_id)
}

fn update_running_attempt(
    deps: &Deps,
    task_id: &str,
    container_id: &str,
    change: impl FnOnce(&mut Task, usize),
) -> bool {
    deps.store.update_if(
        task_id,
        |task| runs_in(task, container_id) && !task.attempts.is_empty(),
        |task| {
            let index = task.attempts.len() - 1;
            change(task, index);
        },
    )
}

async fn record_task_error(deps: &Deps, task_id: &str, err: &anyhow::Error) {
    eprintln!("Task {task_id} error: {err:?}");
    let message = err.to_string();
    let recorded = deps.store.update(task_id, |task| {
        task.consecutive_errors += 1;
        task.error = Some(message.clone());
        if task.consecutive_errors < MAX_CONSECUTIVE_ERRORS {
            return None;
        }
        let reason = format!("Failed after {MAX_CONSECUTIVE_ERRORS} consecutive errors, most recently: {message}");
        if task.active_container_id.is_none() {
            move_to(task, TaskPhase::Failed);
            task.error = Some(reason);
            return None;
        }
        task.active_container_id.clone().map(|container_id| (container_id, reason))
    });
    if let Some(Some((container_id, reason))) = recorded {
        hold_attempt(deps, task_id, &container_id, format!("{reason}{HELD_CONTAINER_SUFFIX}")).await;
    }
}

async fn capture_attempt_log(deps: &Deps, task_id: &str, attempt_index: usize, container_id: &str) {
    let log = deps.agents.get_container_log_tail(container_id).await;
    if !deps.store.get(task_id).is_some_and(|task| runs_in(&task, container_id)) {
        return;
    }
    let captured = log.and_then(|log| deps.store.write_attempt_log(task_id, attempt_index, &log));
    if let Err(err) = captured {
        eprintln!("Task {task_id}: could not capture log tail of attempt {attempt_index}: {err:?}");
    }
}

async fn hold_attempt(deps: &Deps, task_id: &str, container_id: &str, reason: String) {
    let Some(task) = deps.store.get(task_id).filter(|task| runs_in(task, container_id)) else { return };
    capture_attempt_log(deps, task_id, task.attempts.len() - 1, container_id).await;
    update_running_attempt(deps, task_id, container_id, |task, index| {
        task.attempts[index].error = Some(reason.clone());
        task.error = Some(reason);
        move_to(task, TaskPhase::Failed);
    });
}

fn finish_attempt(task: &mut Task, index: usize, finished_at: String, error: Option<String>) {
    let attempt = &mut task.attempts[index];
    attempt.finished_at = Some(finished_at);
    attempt.error = error;
    if attempt.error.is_none() && attempt.step == TaskStep::Review {
        task.last_reviewed_sha = attempt.head_sha_before.clone();
        task.last_reviewed_diff_hash = attempt.diff_hash_before.clone();
    }
    task.active_container_id = None;
    task.active_step = None;
}

fn capture_container_links(
    deps: &Deps,
    task_id: &str,
    container_id: &str,
    attempt_index: usize,
    step: TaskStep,
    code_status: &ContainerCodeStatus,
) {
    if !deps.store.get(task_id).is_some_and(|task| runs_in(&task, container_id)) {
        return;
    }
    if step == TaskStep::CreateIssue {
        deps.store.update_if(
            task_id,
            |task| task.created_issue_url.is_none() && code_status.created_issue_url.is_some(),
            |task| task.created_issue_url = code_status.created_issue_url.clone(),
        );
        return;
    }
    capture_finished_attempt_link(deps, task_id, attempt_index, code_status);
    if reports_materiality(step) {
        deps.store.update(task_id, |task| task.attempts[attempt_index].is_material = code_status.is_material_change);
    }
}

fn missing_deliverable_reason(task: &Task, attempt: &TaskAttempt) -> Option<String> {
    if attempt.step == TaskStep::CreateIssue && task.created_issue_url.is_none() {
        return Some("Issue-creation agent finished without reporting a created issue URL".to_string());
    }
    if attempt.step == TaskStep::Implement && task.review_request.is_none() {
        return Some("Implement agent finished without opening a PR/MR".to_string());
    }
    (reports_materiality(attempt.step) && attempt.is_material.is_none())
        .then(|| format!("Agent finished without writing true/false to {IS_MATERIAL_PATH}"))
}

fn normalise_work_item_url(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    Some(format!("{}{}", parsed.host_str().unwrap_or_default(), parsed.path().trim_end_matches('/')))
}

fn fail_task(deps: &Deps, task_id: &str, reason: String) {
    deps.store.update_if(task_id, is_awaiting_decision, |task| {
        task.phase = TaskPhase::Failed;
        task.error = Some(reason);
    });
}

async fn find_open_work_item(forge: &dyn Forge, repo: &str, wanted: &str) -> anyhow::Result<Option<RepoWorkItem>> {
    let items = forge.list_work_items(repo).await?;
    Ok(items.into_iter().find(|item| normalise_work_item_url(&item.url).as_deref() == Some(wanted)))
}

async fn adopt_created_issue(deps: &Deps, task: &Task, created_issue_url: &str) -> anyhow::Result<()> {
    let Some(wanted) = normalise_work_item_url(created_issue_url) else {
        let reason = format!("Issue-creation agent reported '{created_issue_url}', which is not a URL");
        fail_task(deps, &task.id, reason);
        return Ok(());
    };
    match find_open_work_item(&*deps.forge_of(task), &task.repo_full_name, &wanted).await? {
        Some(item) => {
            deps.store.update(&task.id, |task| {
                task.work_item = Some(item);
                clear_error(task);
            });
        }
        None => fail_task(
            deps,
            &task.id,
            format!("Created issue {created_issue_url} is not among the repository's open work items"),
        ),
    }
    Ok(())
}

async fn merges_by_squash(deps: &Deps) -> anyhow::Result<bool> {
    Ok(deps.agents.load_configurations().await?.merge_method == Some(MergeMethod::Squash))
}

async fn mark_review_request_merged(deps: &Deps, task_id: &str) -> anyhow::Result<()> {
    let Some(task) = deps.store.get(task_id) else { return Ok(()) };
    let has_dependants = task.release_candidate.is_some() && deps.store.stack(&task.repo()).len() > 1;
    let restacks_dependants = has_dependants && merges_by_squash(deps).await?;
    let now = deps.now();
    deps.store.transact(|book| {
        let Some(task) = book.get(task_id) else { return };
        if restacks_dependants && task.release_candidate.is_some() {
            let (branch, agent_required) = (source_branch(task), task.repo_source == RepoSource::Gitlab);
            for dependant in book.stack_ids(&task.repo()).iter().filter(|id| *id != task_id) {
                if let Some(dependant) = book.edit(dependant) {
                    require_restack(dependant, vec![branch.clone()], now, agent_required);
                }
            }
        }
        if let Some(task) = book.edit(task_id) {
            let phase = phase_after_merge(task);
            move_to(task, phase);
            task.merged_at = Some(iso(now));
            task.approval = None;
            task.release_candidate = None;
            task.restack = None;
            clear_error(task);
        }
    });
    Ok(())
}

fn start_next_stage(task: &mut Task, review_request: TaskReviewRequestRef, work_item: RepoWorkItem, now: Instant) {
    let Some(merged_at) = task.merged_at.take() else { return };
    let first_attempt_index = task.current_stage_first_attempt_index();
    task.completed_stages.push(TaskStage {
        review_request,
        started_at: std::mem::replace(&mut task.stage_started_at, iso(now)),
        merged_at,
        first_attempt_index,
        attempt_count: task.attempts.len() - first_attempt_index,
    });
    task.work_item = Some(work_item);
    task.review_request = None;
    task.last_reviewed_sha = None;
    task.last_reviewed_diff_hash = None;
    task.approval = None;
    task.approval_cancelled_at = None;
    task.forge_rebase = None;
    task.attempts_by_step = PerStep::default();
    clear_error(task);
    task.phase = TaskPhase::Spawning;
}

async fn check_work_item_closure(deps: &Deps, task: &Task) -> anyhow::Result<()> {
    let (Some(work_item), Some(merged_at)) = (&task.work_item, &task.merged_at) else {
        bail!("Task {} is checking issue closure without a work item or merge time", task.id);
    };
    let wanted = normalise_work_item_url(&work_item.url)
        .with_context(|| format!("Task {}'s work item URL '{}' is not a URL", task.id, work_item.url))?;
    let open_item = find_open_work_item(&*deps.forge_of(task), &task.repo_full_name, &wanted).await?;
    let is_checking = |task: &Task| task.phase == TaskPhase::CheckingClosure;
    let Some(open_item) = open_item else {
        deps.store.update_if(&task.id, is_checking, |task| {
            task.phase = TaskPhase::Merged;
            clear_error(task);
        });
        return Ok(());
    };
    let now = deps.now();
    if now.timestamp_millis() - timestamp_ms(merged_at)? < CLOSURE_GRACE_MS {
        deps.store.update_if(&task.id, has_error, clear_error);
        return Ok(());
    }
    let Some(review_request) = task.review_request.clone() else {
        bail!("Task {} cannot start a new stage before its PR/MR has merged", task.id);
    };
    deps.store.update_if(&task.id, is_checking, |task| start_next_stage(task, review_request, open_item, now));
    Ok(())
}

fn latest_ms<'a>(timestamps: impl IntoIterator<Item = Option<&'a String>>) -> anyhow::Result<i64> {
    let parsed = timestamps.into_iter().flatten().map(|at| timestamp_ms(at)).collect::<anyhow::Result<Vec<_>>>()?;
    parsed.into_iter().max().context("no timestamp to compare")
}

fn is_settled(status: Option<&InstanceStatus>) -> bool {
    status.is_some_and(|status| matches!(status.state, InstanceState::Waiting | InstanceState::Finished))
}

fn is_stalled(attempt: &TaskAttempt, status: Option<&InstanceStatus>, now: Instant) -> anyhow::Result<bool> {
    if is_settled(status) {
        return Ok(false);
    }
    let last_sign_of_life = latest_ms([
        Some(&attempt.started_at),
        attempt.resumed_at.as_ref(),
        attempt.last_poked_at.as_ref(),
        attempt.closure_notice.as_ref().map(|notice| &notice.sent_at),
        status.and_then(|status| status.last_activity_at.as_ref().or(status.updated_at.as_ref())),
    ])?;
    Ok(now.timestamp_millis() - last_sign_of_life >= STALL_POKE_INTERVAL_MS)
}

fn has_outlived_lifetime(attempt: &TaskAttempt, status: Option<&InstanceStatus>, now: Instant) -> anyhow::Result<bool> {
    if is_settled(status) {
        return Ok(false);
    }
    let started = latest_ms([Some(&attempt.started_at), attempt.resumed_at.as_ref()])?;
    Ok(now.timestamp_millis() - started >= ATTEMPT_MAX_LIFETIME_MS)
}

fn pluralise(count: i64, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

async fn send_closure_notice(deps: &Deps, task: &Task, container_id: &str) -> anyhow::Result<()> {
    let (Some(work_item), Some(review_request)) = (&task.work_item, &task.review_request) else {
        bail!("Task {} finished an implement attempt without a work item and a PR/MR to compare", task.id);
    };
    let closing_references =
        deps.forge_of(task).get_closing_work_item_references(&task.repo_full_name, &review_request.id).await?;
    let closes_work_item = closing_references.contains(&work_item.reference);
    let prompt = build_closure_notice_prompt(
        task.repo_source,
        &review_request.id,
        &review_request.url,
        &work_item.reference,
        closes_work_item,
    );
    deps.agents.poke_agent(container_id, &prompt).await?;
    let sent_at = deps.now_iso();
    update_running_attempt(deps, &task.id, container_id, |task, index| {
        task.attempts[index].closure_notice = Some(ClosureNotice { closes_work_item, sent_at });
        task.attempts[index].finished_observation = None;
        clear_error(task);
    });
    Ok(())
}

async fn capture_link_while_running(deps: &Deps, task: &Task, attempt: &TaskAttempt, container: &ManagedContainer) {
    if attempt.step != TaskStep::Implement || task.review_request.is_some() {
        return;
    }
    match deps.agents.fetch_code_status(&container.name).await {
        Ok(code_status) => {
            if deps.store.get(&task.id).is_some_and(|task| runs_in(&task, &container.id)) {
                capture_provisional_link(deps, &task.id, &code_status);
            }
        }
        Err(err) => {
            eprintln!("Task {}: could not look for a PR/MR opened by the running agent: {err:?}", task.id);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AgentOutcome {
    Settle,
    Evaluate,
}

async fn lose_agent(
    deps: &Deps,
    task: &Task,
    attempt: &TaskAttempt,
    container_id: &str,
    stopped: Option<&ManagedContainer>,
) -> anyhow::Result<AgentOutcome> {
    let uncorroborated = has_uncorroborated_link(deps, task, attempt).await?;
    if !deps.store.get(&task.id).is_some_and(|task| runs_in(&task, container_id)) {
        return Ok(AgentOutcome::Settle);
    }
    if uncorroborated {
        unlink_review_request(deps, &task.id);
    }
    let error = match stopped {
        None => "Agent container disappeared unexpectedly".to_string(),
        Some(container) => {
            capture_attempt_log(deps, &task.id, task.attempts.len() - 1, container_id).await;
            deps.agents.remove_container(container_id).await?;
            format!("Agent container stopped unexpectedly (status: {})", container.status)
        }
    };
    let finished_at = deps.now_iso();
    let recorded = update_running_attempt(deps, &task.id, container_id, |task, index| {
        finish_attempt(task, index, finished_at, Some(error));
    });
    Ok(if recorded { AgentOutcome::Evaluate } else { AgentOutcome::Settle })
}

async fn evaluate_active_agent(deps: &Deps, task_id: &str) -> anyhow::Result<AgentOutcome> {
    let Some(task) = deps.store.get(task_id) else { return Ok(AgentOutcome::Settle) };
    let running = task.active_container_id.as_ref().zip(task.attempts.last());
    let Some((container_id, attempt)) =
        running.filter(|(container_id, attempt)| attempt.container_id.as_ref() == Some(container_id))
    else {
        bail!("Task {task_id} has an active container but no matching attempt record");
    };
    let attempt_index = task.attempts.len() - 1;

    let Some(container) = deps.agents.get_container(container_id).await? else {
        return lose_agent(deps, &task, attempt, container_id, None).await;
    };
    match container.status.as_str() {
        "running" => {}
        "restarting" => return Ok(AgentOutcome::Settle),
        _ => return lose_agent(deps, &task, attempt, container_id, Some(&container)).await,
    }

    let status = match deps.agents.fetch_instance_status(&container.name).await {
        Ok(status) => Some(status),
        Err(err) => {
            eprintln!("Task {task_id}: container metadata server unreachable, waiting: {err:?}");
            None
        }
    };

    let now = deps.now();
    if has_outlived_lifetime(attempt, status.as_ref(), now)? {
        match deps.agents.fetch_code_status(&container.name).await {
            Ok(code_status) => {
                capture_container_links(deps, task_id, container_id, attempt_index, attempt.step, &code_status)
            }
            Err(err) => {
                eprintln!("Task {task_id}: could not capture code status before failing the stalled attempt: {err:?}")
            }
        }
        let reason = format!(
            "Attempt still not finished after {} (poked {}){HELD_CONTAINER_SUFFIX}",
            pluralise(ATTEMPT_MAX_LIFETIME_MS / 3_600_000, "hour"),
            pluralise(attempt.poke_count.into(), "time"),
        );
        hold_attempt(deps, task_id, container_id, reason).await;
        return Ok(AgentOutcome::Settle);
    }

    if is_stalled(attempt, status.as_ref(), now)? {
        let pending = status
            .as_ref()
            .filter(|status| status.state == InstanceState::AwaitingBackground)
            .map(|status| status.pending_tasks.as_deref().unwrap_or_default());
        let prompt = build_stall_poke_prompt(pending, STALL_POKE_INTERVAL_MS / 60_000);
        deps.agents.poke_agent(container_id, &prompt).await?;
        update_running_attempt(deps, task_id, container_id, |task, index| {
            task.attempts[index].poke_count += 1;
            task.attempts[index].last_poked_at = Some(iso(now));
            clear_error(task);
        });
    }

    let Some(status) = status else { return Ok(AgentOutcome::Settle) };
    if status.state != InstanceState::Finished {
        if attempt.finished_observation.is_some() {
            update_running_attempt(deps, task_id, container_id, |task, index| {
                task.attempts[index].finished_observation = None;
            });
        }
        capture_link_while_running(deps, &task, attempt, &container).await;
        return Ok(AgentOutcome::Settle);
    }

    let code_status = deps.agents.fetch_code_status(&container.name).await?;
    let is_confirmed =
        attempt.finished_observation.as_ref().is_some_and(|observed| observed.head_sha == code_status.head_sha);
    if !is_confirmed {
        let observation = FinishedObservation { head_sha: code_status.head_sha.clone(), observed_at: deps.now_iso() };
        let recorded = update_running_attempt(deps, task_id, container_id, |task, index| {
            task.attempts[index].finished_observation = Some(observation);
        });
        if recorded && attempt.step == TaskStep::Implement {
            capture_provisional_link(deps, task_id, &code_status);
        }
        return Ok(AgentOutcome::Settle);
    }

    capture_container_links(deps, task_id, container_id, attempt_index, attempt.step, &code_status);
    settle_finished_agent(deps, task_id, container_id, attempt_index, &code_status.head_sha).await?;
    Ok(AgentOutcome::Settle)
}

async fn settle_finished_agent(
    deps: &Deps,
    task_id: &str,
    container_id: &str,
    attempt_index: usize,
    head_sha: &str,
) -> anyhow::Result<()> {
    let Some(task) = deps.store.get(task_id).filter(|task| runs_in(task, container_id)) else { return Ok(()) };
    let attempt = &task.attempts[attempt_index];
    if let Some(missing) = missing_deliverable_reason(&task, attempt) {
        hold_attempt(deps, task_id, container_id, format!("{missing}{HELD_CONTAINER_SUFFIX}")).await;
        return Ok(());
    }
    if attempt.step == TaskStep::Implement && attempt.closure_notice.is_none() {
        return send_closure_notice(deps, &task, container_id).await;
    }
    if attempt.is_material == Some(true) {
        withdraw_approval(deps, task_id).await?;
    }
    let log = deps.agents.get_container_log_tail(container_id).await?;
    if !deps.store.get(task_id).is_some_and(|task| runs_in(&task, container_id)) {
        return Ok(());
    }
    deps.store.write_attempt_log(task_id, attempt_index, &log)?;
    deps.agents.remove_container(container_id).await?;
    let finished_at = deps.now_iso();
    update_running_attempt(deps, task_id, container_id, |task, index| {
        finish_attempt(task, index, finished_at, None);
        let TaskAttempt { step, started_at, is_material, head_sha_before, .. } = &task.attempts[index];
        if *step == TaskStep::Rebase && task.restack.as_ref().is_some_and(|restack| *started_at >= restack.requested_at)
        {
            task.restack = None;
        }
        if *is_material == Some(false)
            && let Some(approval) = task
                .approval
                .as_mut()
                .filter(|approval| approval_covers_head(Some(approval), head_sha_before.as_deref()))
        {
            approval.carries_to = Some(head_sha.to_string());
            approval.rebasing_from = None;
        }
        clear_error(task);
    });
    Ok(())
}

fn build_step_prompt(
    step: TaskStep,
    task: &Task,
    review_request: Option<&RepoReviewRequest>,
) -> anyhow::Result<String> {
    let forge_state =
        || review_request.with_context(|| format!("Step '{step}' requires the forge state of the task's PR/MR"));
    Ok(match step {
        TaskStep::CreateIssue => {
            let text = task
                .source_text
                .as_ref()
                .with_context(|| format!("Task {} has no source text to create an issue from", task.id))?;
            build_create_issue_prompt(text, task.repo_source)
        }
        TaskStep::Implement => {
            let work_item =
                task.work_item.as_ref().with_context(|| format!("Task {} has no work item to implement", task.id))?;
            let merged: Vec<String> =
                task.completed_stages.iter().map(|stage| stage.review_request.url.clone()).collect();
            build_task_implement_prompt(work_item, task.repo_source, &merged)
        }
        TaskStep::Review => {
            let nits = if completed_reviews(task) < NIT_THREAD_REVIEW_LIMIT {
                ReviewNitMode::Threads
            } else {
                ReviewNitMode::Comment
            };
            build_review_request_prompt(forge_state()?, nits)
        }
        TaskStep::AddressComments => build_review_comments_prompt(forge_state()?),
        TaskStep::Rebase => match &task.restack {
            None => build_rebase_prompt(forge_state()?),
            Some(restack) => build_restack_prompt(forge_state()?, &restack.exclude_branches),
        },
        TaskStep::FixCi => build_fix_ci_prompt(forge_state()?),
    })
}

async fn spawn_agent(
    deps: &Deps,
    task: &Task,
    spawn: TaskSpawn,
    review_request: Option<&RepoReviewRequest>,
) -> anyhow::Result<()> {
    let config_name = &task.config_by_step[spawn.step];
    let configs = deps.agents.load_configurations().await?;
    let config = configs
        .find(config_name)
        .with_context(|| format!("Configuration '{config_name}' for step '{}' not found", spawn.step))?;
    let prompt = build_step_prompt(spawn.step, task, review_request)?;

    if task.phase != TaskPhase::Spawning {
        deps.store.update_if(&task.id, is_awaiting_decision, |task| task.phase = TaskPhase::Spawning);
    }
    if !deps.store.get(&task.id).is_some_and(|task| is_awaiting_decision(&task)) {
        return Ok(());
    }

    let options = CreateContainerOptions { initial_prompt: Some(prompt), pull_image: true, task: Some(spawn.clone()) };
    let container = deps.agents.create_container(&configs, config, &task.repo(), options).await?;
    if deps.store.get(&task.id).is_none() {
        return deps.agents.remove_container(&container.id).await;
    }
    record_spawned_agent(deps, container.id, spawn, deps.now_iso());
    Ok(())
}

fn record_spawned_agent(deps: &Deps, container_id: String, spawn: TaskSpawn, started_at: String) {
    let TaskSpawn { task_id, step, head_sha_before, diff_hash_before } = spawn;
    deps.store.update(&task_id, |task| {
        task.attempts.push(TaskAttempt {
            step,
            container_id: Some(container_id.clone()),
            head_sha_before,
            diff_hash_before,
            started_at,
            finished_at: None,
            finished_observation: None,
            error: None,
            poke_count: 0,
            last_poked_at: None,
            resumed_at: None,
            is_material: None,
            closure_notice: None,
        });
        task.attempts_by_step[step] += 1;
        task.active_container_id = Some(container_id);
        task.active_step = Some(step);
        move_to(task, TaskPhase::AgentRunning);
        clear_error(task);
    });
}

fn orphan_reason(container: &ManagedContainer, task: &Task, has_attempt: bool) -> Option<String> {
    if has_attempt {
        Some("its attempt already finished".to_string())
    } else if task.active_container_id.is_some() {
        Some(format!("task {} is running another agent", task.id))
    } else if !task.is_live() {
        Some(format!("task {} is {}", task.id, task.phase))
    } else if container.status == "created" {
        Some("it never started".to_string())
    } else {
        None
    }
}

async fn remove_orphaned_container(deps: &Deps, container: &ManagedContainer, reason: &str) {
    eprintln!("Removing orphaned agent container {}: {reason}", container.name);
    if let Err(err) = deps.agents.remove_container(&container.id).await {
        eprintln!("Failed to remove orphaned agent container {}: {err:?}", container.name);
    }
}

async fn reconcile_task_containers(deps: &Deps) -> anyhow::Result<()> {
    for TaskContainer { container, spawn } in deps.agents.list_task_containers().await? {
        let Some(spawn) = spawn else {
            remove_orphaned_container(deps, &container, "its task label is unreadable").await;
            continue;
        };
        let Some(task) = deps.store.get(&spawn.task_id) else {
            let reason = format!("task {} no longer exists", spawn.task_id);
            remove_orphaned_container(deps, &container, &reason).await;
            continue;
        };
        let has_attempt = task.attempts.iter().any(|attempt| attempt.container_id.as_ref() == Some(&container.id));
        if has_attempt && runs_in(&task, &container.id) {
            continue;
        }
        if let Some(reason) = orphan_reason(&container, &task, has_attempt) {
            remove_orphaned_container(deps, &container, &reason).await;
            continue;
        }
        eprintln!(
            "Task {}: adopting agent container {} for step '{}' whose spawn was not recorded",
            task.id, container.name, spawn.step
        );
        record_spawned_agent(deps, container.id, spawn, container.created_at);
    }
    Ok(())
}

fn adopt_rebased_head(deps: &Deps, task_id: &str, review_request: &RepoReviewRequest) {
    let head_sha = &review_request.head_sha;
    let rebased = |task: &Task| {
        task.approval
            .as_ref()
            .and_then(|approval| approval.rebasing_from.as_ref())
            .is_some_and(|rebasing_from| rebasing_from != head_sha)
    };
    deps.store.update_if(task_id, rebased, |task| {
        if let Some(approval) = &mut task.approval {
            approval.carries_to = Some(head_sha.clone());
            approval.rebasing_from = None;
        }
    });
}

fn settle_forge_rebase(deps: &Deps, task_id: &str, review_request: &RepoReviewRequest) {
    let settled = |task: &Task| {
        task.forge_rebase.as_ref().is_some_and(|rebase| {
            rebase.head_sha != review_request.head_sha
                || (review_request.merge_state_known && !review_request.needs_rebase)
        })
    };
    deps.store.update_if(task_id, settled, |task| {
        let Some(rebase) = task.forge_rebase.take() else { return };
        if task
            .restack
            .as_ref()
            .is_some_and(|restack| !restack.agent_required && restack.requested_at <= rebase.requested_at)
        {
            task.restack = None;
        }
    });
}

#[derive(Default)]
struct RepoPass {
    merge_ready: HashMap<String, RepoReviewRequest>,
    release_states: HashMap<String, ReleaseState>,
    settled_heads: HashMap<String, String>,
}

struct RepoForge {
    forge: Arc<dyn Forge>,
    repo: RepoRef,
    default_branch: OnceCell<String>,
}

impl RepoForge {
    fn new(deps: &Deps, repo: RepoRef) -> Self {
        RepoForge { forge: deps.forges.get(repo.repo_source), repo, default_branch: OnceCell::new() }
    }

    fn name(&self) -> &str {
        &self.repo.repo_full_name
    }

    async fn default_branch(&self) -> anyhow::Result<&String> {
        self.default_branch.get_or_try_init(|| self.forge.get_default_branch(self.name())).await
    }
}

struct TaskFacts<'a> {
    deps: &'a Deps,
    repo_forge: &'a RepoForge,
    task: &'a Task,
}

#[async_trait]
impl ForgeFacts for TaskFacts<'_> {
    async fn diff_hash(&self) -> anyhow::Result<Option<String>> {
        self.repo_forge.forge.get_diff_hash(self.repo_forge.name(), linked_review_request_id(self.task)?).await
    }

    async fn main_tip_sha(&self) -> anyhow::Result<String> {
        self.repo_forge.forge.get_branch_sha(self.repo_forge.name(), self.repo_forge.default_branch().await?).await
    }

    async fn same_tree(&self, sha_a: &str, sha_b: &str) -> anyhow::Result<bool> {
        self.repo_forge.forge.have_same_tree(self.repo_forge.name(), sha_a, sha_b).await
    }

    async fn merges_by_squash(&self) -> anyhow::Result<bool> {
        merges_by_squash(self.deps).await
    }
}

fn blocks_release(task: &Task) -> bool {
    !task.is_schedulable() || task.approval.is_none()
}

fn can_merge_now(task: &Task) -> bool {
    !blocks_release(task) && task.active_container_id.is_none()
}

fn abort_broken_release(deps: &Deps, repo: &RepoRef) {
    let stack = deps.store.stack(repo);
    let releasing: Vec<&Task> = stack.iter().filter(|task| task.is_releasing()).collect();
    if releasing.is_empty() || (stack[0].is_releasing() && !releasing.iter().any(|task| blocks_release(task))) {
        return;
    }
    deps.store.transact(|book| {
        for member in releasing {
            if let Some(candidate) = book.edit(&member.id).and_then(|task| task.release_candidate.as_mut()) {
                candidate.releasing = None;
            }
        }
    });
}

fn has_cooled_down(task: &Task, now: Instant) -> bool {
    task.approval.as_ref().is_some_and(|approval| now.timestamp_millis() >= release_cooldown_ends_at(approval))
}

fn start_release_if_ready(deps: &Deps, stack: &[Task], pass: &RepoPass) {
    let now = deps.now();
    let stack: Vec<&Task> = stack.iter().collect();
    let slice = release_slice(&stack);
    if slice.is_empty() || !is_pool_terminal(&stack) {
        return;
    }
    let ready = slice
        .iter()
        .all(|task| pass.merge_ready.contains_key(&task.id) && can_merge_now(task) && has_cooled_down(task, now));
    if ready {
        let member_ids: Vec<String> = slice.iter().map(|task| task.id.clone()).collect();
        deps.store.transact(|book| start_release(book, &member_ids, now));
    }
}

fn is_held_by_parent(deps: &Deps, task: &Task, pass: &RepoPass) -> bool {
    let stack = deps.store.stack(&task.repo());
    let parent = stack
        .iter()
        .position(|member| member.id == task.id)
        .and_then(|index| index.checked_sub(1))
        .map(|index| &stack[index]);
    parent.is_some_and(|parent| {
        !parent.is_schedulable() || pass.release_states.get(&parent.id) == Some(&ReleaseState::Blocked)
    })
}

fn evaluated_release_state(
    deps: &Deps,
    task: &Task,
    decision: &TaskDecision,
    stack: &StackContext,
    pass: &RepoPass,
) -> ReleaseState {
    if pass.merge_ready.contains_key(&task.id) {
        return ReleaseState::Releasable;
    }
    let reached_approval = decision.reached_approval_stage();
    if !stack.parent_settled {
        let waiting = reached_approval || *decision == TaskDecision::WaitForParent;
        return if waiting && is_held_by_parent(deps, task, pass) {
            ReleaseState::Blocked
        } else {
            ReleaseState::Pending
        };
    }
    let unapproved = matches!(decision, TaskDecision::RevokeApproval | TaskDecision::Noop { .. });
    if reached_approval && unapproved && !restack_needs_agent(task) {
        ReleaseState::AwaitingApproval
    } else {
        ReleaseState::Pending
    }
}

fn record_release_states(deps: &Deps, repo: &RepoRef, evaluated: &HashMap<String, ReleaseState>) {
    deps.store.transact(|book| {
        for id in book.stack_ids(repo) {
            let state = evaluated.get(&id).copied().unwrap_or_default();
            let changed =
                book.get(&id).and_then(|task| task.release_candidate.as_ref()).is_some_and(|c| c.state != state);
            if changed && let Some(candidate) = book.edit(&id).and_then(|task| task.release_candidate.as_mut()) {
                candidate.state = state;
            }
        }
    });
}

fn record_refused_landing(deps: &Deps, task_id: &str, head_sha: &str) {
    let has_landing = |task: &Task| task.release_candidate.as_ref().is_some_and(|c| c.landing.is_some());
    deps.store.update_if(task_id, has_landing, |task| {
        let Some(candidate) = &mut task.release_candidate else { return };
        candidate.landing = candidate
            .landing
            .take()
            .filter(|landing| landing.refused_head_sha.is_none())
            .map(|landing| ReleaseCandidateLanding { refused_head_sha: Some(head_sha.to_string()), ..landing });
    });
}

fn linked_review_request_id(task: &Task) -> anyhow::Result<&str> {
    let linked = task.review_request.as_ref().with_context(|| format!("Task {} has no linked PR/MR", task.id))?;
    Ok(&linked.id)
}

async fn holds_merged_content(
    repo_forge: &RepoForge,
    verified_parent_sha: &str,
    merged_head_sha: &str,
    merge_sha: &str,
) -> anyhow::Result<bool> {
    for sha in [verified_parent_sha, merge_sha] {
        if sha != merged_head_sha && !repo_forge.forge.have_same_tree(repo_forge.name(), sha, merged_head_sha).await? {
            return Ok(false);
        }
    }
    Ok(true)
}

async fn merge_review_request(
    deps: &Deps,
    repo_forge: &RepoForge,
    task_id: &str,
    review_request: &RepoReviewRequest,
) -> anyhow::Result<bool> {
    let started = deps.store.update_if(
        task_id,
        |task| can_merge_now(task) && task.is_releasing(),
        |task| task.phase = TaskPhase::Merging,
    );
    if !started {
        return Ok(false);
    }
    let merge_sha = match repo_forge.forge.merge(repo_forge.name(), &review_request.id).await {
        Ok(merge_sha) => merge_sha,
        Err(err) => {
            record_refused_landing(deps, task_id, &review_request.head_sha);
            return Err(err);
        }
    };
    let next = deps.store.stack(&repo_forge.repo).into_iter().skip_while(|task| task.id != task_id).nth(1);
    mark_review_request_merged(deps, task_id).await?;

    let Some(next) = next else { return Ok(true) };
    let verified = next.release_candidate.as_ref().and_then(|candidate| candidate.verified.as_ref());
    let Some((verified, parent_head_sha)) =
        verified.and_then(|verified| verified.parent_head_sha.as_ref().map(|parent| (verified, parent)))
    else {
        return Ok(true);
    };
    match holds_merged_content(repo_forge, parent_head_sha, &review_request.head_sha, &merge_sha).await {
        Ok(true) => {
            let still_verified = |task: &Task| {
                task.release_candidate.as_ref().is_some_and(|candidate| candidate.verified.as_ref() == Some(verified))
            };
            deps.store.update_if(&next.id, still_verified, |task| {
                if let Some(candidate) = &mut task.release_candidate {
                    candidate.landing = Some(ReleaseCandidateLanding {
                        main_sha: merge_sha,
                        head_sha: verified.head_sha.clone(),
                        refused_head_sha: None,
                    });
                }
            });
        }
        Ok(false) => {}
        Err(err) => record_task_error(deps, &next.id, &err).await,
    }
    Ok(true)
}

fn queue_for_release(book: &mut TaskBook, task_id: &str, now: Instant) {
    let Some(task) = book.edit(task_id) else { return };
    enter_release_candidates(task, now);
    move_to(task, TaskPhase::WaitingRelease);
    let (releasing, repo) = (task.is_releasing(), task.repo());
    let is_releasing_bottom = releasing && book.stack_ids(&repo).first().is_some_and(|bottom| bottom == task_id);
    if !is_releasing_bottom && let Some(task) = book.edit(task_id) {
        clear_error(task);
    }
}

fn is_undisturbed(live: Option<&Task>, seen: &Task) -> bool {
    live.is_some_and(|live| is_awaiting_decision(live) && live.approval_cancelled_at == seen.approval_cancelled_at)
}

async fn pin_approval(
    deps: &Deps,
    forge: &dyn Forge,
    task: &Task,
    head_sha: String,
    diff_hash: Option<String>,
) -> anyhow::Result<()> {
    let review_request_id = linked_review_request_id(task)?;
    forge.approve(&task.repo_full_name, review_request_id, &head_sha).await?;
    let now = deps.now();
    let was_revoked = deps.store.transact(|book| {
        let Some(live) = book.get(&task.id) else { return false };
        if live.approval.is_none() || live.approval_cancelled_at != task.approval_cancelled_at {
            if let Some(live) = book.edit(&task.id) {
                live.approval = None;
                live.approval_cancelled_at = Some(iso(now));
            }
            return true;
        }
        if let Some(approval) = book.edit(&task.id).and_then(|task| task.approval.as_mut()) {
            approval.head_sha = head_sha;
            approval.diff_hash = diff_hash;
            approval.carries_to = None;
            approval.rebasing_from = None;
        }
        queue_for_release(book, &task.id, now);
        false
    });
    if was_revoked {
        forge.unapprove(&task.repo_full_name, review_request_id).await?;
    }
    Ok(())
}

async fn execute_decision(
    deps: &Deps,
    forge: &dyn Forge,
    task: &Task,
    decision: TaskDecision,
    review_request: Option<&RepoReviewRequest>,
) -> anyhow::Result<()> {
    let (id, repo) = (task.id.as_str(), task.repo_full_name.as_str());
    match decision {
        TaskDecision::Noop { phase } => settle_in(deps, id, phase),
        TaskDecision::WaitForParent => settle_in(deps, id, Some(TaskPhase::WaitingRelease)),
        TaskDecision::MarkReviewed { head_sha, diff_hash } => {
            deps.store.update(id, |task| {
                task.last_reviewed_sha = Some(head_sha);
                task.last_reviewed_diff_hash = Some(diff_hash);
                clear_error(task);
            });
        }
        TaskDecision::MarkMerged => {
            if deps.store.get(id).is_some_and(|task| is_awaiting_decision(&task)) {
                mark_review_request_merged(deps, id).await?;
            }
        }
        TaskDecision::Retarget { branch } => {
            forge.retarget(repo, linked_review_request_id(task)?, &branch).await?;
            deps.store.update(id, |task| {
                move_to(task, TaskPhase::WaitingCi);
                clear_error(task);
            });
        }
        TaskDecision::Fail { reason } => fail_task(deps, id, reason),
        TaskDecision::ForgeRebase { head_sha } => {
            forge.rebase(repo, linked_review_request_id(task)?).await?;
            let requested_at = deps.now_iso();
            deps.store.update(id, |task| {
                if let Some(approval) =
                    task.approval.as_mut().filter(|approval| approval_covers_head(Some(approval), Some(&head_sha)))
                {
                    approval.carries_to = None;
                    approval.rebasing_from = Some(head_sha.clone());
                }
                task.forge_rebase = Some(TaskForgeRebase { head_sha, requested_at });
                move_to(task, TaskPhase::Rebasing);
                clear_error(task);
            });
        }
        TaskDecision::ForgeRestack { head_sha, onto_sha } => {
            let target = RestackTarget { head_sha: &head_sha, onto_sha: &onto_sha };
            let restacked_sha = forge.restack_onto(repo, linked_review_request_id(task)?, target).await?;
            deps.store.update(id, |task| record_forge_restack(task, head_sha, restacked_sha));
        }
        TaskDecision::RecordApproval { head_sha, diff_hash } => {
            let now = deps.now();
            deps.store.transact(|book| {
                if !is_undisturbed(book.get(id), task) {
                    return;
                }
                if let Some(task) = book.edit(id) {
                    let approved_at = task.approval.take().map_or_else(|| iso(now), |previous| previous.approved_at);
                    task.approval =
                        Some(TaskApproval { approved_at, head_sha, diff_hash, carries_to: None, rebasing_from: None });
                }
                queue_for_release(book, id, now);
            });
        }
        TaskDecision::PinApproval { head_sha, diff_hash } => {
            pin_approval(deps, forge, task, head_sha, diff_hash).await?;
        }
        TaskDecision::RevokeApproval => {
            withdraw_approval(deps, id).await?;
            deps.store.update_if(id, is_awaiting_decision, |task| {
                task.phase = TaskPhase::WaitingApproval;
                clear_error(task);
            });
        }
        TaskDecision::Merge => {
            let now = deps.now();
            deps.store.transact(|book| {
                if is_undisturbed(book.get(id), task) {
                    queue_for_release(book, id, now);
                }
            });
        }
        TaskDecision::Spawn { step, head_sha_before, diff_hash_before } => {
            let spawn = TaskSpawn { task_id: task.id.clone(), step, head_sha_before, diff_hash_before };
            spawn_agent(deps, task, spawn, review_request).await?;
        }
    }
    Ok(())
}

fn settle_in(deps: &Deps, task_id: &str, phase: Option<TaskPhase>) {
    let changes =
        |task: &Task| is_awaiting_decision(task) && (has_error(task) || phase.is_some_and(|phase| phase != task.phase));
    deps.store.update_if(task_id, changes, |task| {
        clear_error(task);
        task.phase = phase.unwrap_or(task.phase);
    });
}

fn record_forge_restack(task: &mut Task, head_sha: String, restacked_sha: String) {
    if task.last_reviewed_sha.as_ref() == Some(&head_sha) {
        task.last_reviewed_sha = Some(restacked_sha.clone());
    }
    if let Some(approval) =
        task.approval.as_mut().filter(|approval| approval_covers_head(Some(approval), Some(&head_sha)))
    {
        approval.carries_to = Some(restacked_sha.clone());
        approval.rebasing_from = None;
    }
    if let Some(landing) = task.release_candidate.as_mut().and_then(|candidate| candidate.landing.as_mut()) {
        landing.head_sha = restacked_sha;
        landing.refused_head_sha = Some(head_sha);
    }
    task.restack = None;
    move_to(task, TaskPhase::Rebasing);
    clear_error(task);
}

fn in_stack_order(deps: &Deps, repo: &RepoRef, group: &[String]) -> Vec<String> {
    let stack: Vec<String> = deps.store.stack(repo).into_iter().map(|task| task.id).collect();
    let mut ordered = group.to_vec();
    ordered.sort_by_key(|id| stack.iter().position(|member| member == id).unwrap_or(stack.len()));
    ordered
}

async fn stack_context_for(
    deps: &Deps,
    repo_forge: &RepoForge,
    task: &Task,
    settled_heads: &HashMap<String, String>,
) -> anyhow::Result<(StackContext, Option<String>)> {
    let now = deps.now();
    let candidates = deps.store.stack(&repo_forge.repo);
    let release_in_progress = candidates.iter().any(Task::is_releasing);
    let index = candidates.iter().position(|candidate| candidate.id == task.id);
    if let Some(parent) = index.and_then(|index| index.checked_sub(1)).map(|index| &candidates[index]) {
        let parent_head_sha = settled_heads.get(&parent.id).cloned();
        let stack = StackContext {
            position: StackPosition::Stacked,
            desired_base: Some(source_branch(parent)),
            parent_settled: parent_head_sha.is_some(),
            release_in_progress,
            now,
        };
        return Ok((stack, parent_head_sha));
    }
    if index.is_none() && task.restack.is_none() {
        return Ok((StackContext { release_in_progress, ..StackContext::standalone(now) }, None));
    }
    let stack = StackContext {
        position: if index.is_some() { StackPosition::Bottom } else { StackPosition::Standalone },
        desired_base: Some(repo_forge.default_branch().await?.clone()),
        parent_settled: true,
        release_in_progress,
        now,
    };
    Ok((stack, None))
}

fn record_verification(deps: &Deps, task_id: &str, head_sha: &str, parent_head_sha: Option<String>) {
    let verified = ReleaseCandidateVerification { head_sha: head_sha.to_string(), parent_head_sha };
    let differs = |task: &Task| {
        task.release_candidate.as_ref().is_some_and(|candidate| candidate.verified.as_ref() != Some(&verified))
    };
    deps.store.update_if(task_id, differs, |task| {
        if let Some(candidate) = &mut task.release_candidate {
            candidate.verified = Some(verified.clone());
        }
    });
}

fn is_landing_step(decision: &TaskDecision) -> bool {
    matches!(
        decision,
        TaskDecision::Retarget { .. }
            | TaskDecision::ForgeRestack { .. }
            | TaskDecision::MarkReviewed { .. }
            | TaskDecision::RecordApproval { .. }
            | TaskDecision::PinApproval { .. }
    )
}

async fn land_next_member(
    deps: &Deps,
    repo_forge: &RepoForge,
    task_id: &str,
) -> anyhow::Result<Option<RepoReviewRequest>> {
    let mut taken = HashSet::new();
    loop {
        let Some(task) = deps.store.get(task_id).filter(can_merge_now) else { return Ok(None) };
        let review_request =
            repo_forge.forge.get_review_request(repo_forge.name(), linked_review_request_id(&task)?).await?;
        let Some(task) = deps.store.get(task_id).filter(can_merge_now) else { return Ok(None) };
        let (stack, _) = stack_context_for(deps, repo_forge, &task, &HashMap::new()).await?;
        let Some(task) = deps.store.get(task_id).filter(can_merge_now) else { return Ok(None) };
        let facts = TaskFacts { deps, repo_forge, task: &task };
        let decision = decide(&task, Some(&review_request), &stack, &facts).await?;
        if decision == TaskDecision::Merge {
            return Ok(Some(review_request));
        }
        if !is_landing_step(&decision) || !taken.insert(std::mem::discriminant(&decision)) {
            return Ok(None);
        }
        execute_decision(deps, &*repo_forge.forge, &task, decision, Some(&review_request)).await?;
    }
}

async fn release_chain(deps: &Deps, repo_forge: &RepoForge, bottom_id: String, review_request: RepoReviewRequest) {
    let mut current = (bottom_id, review_request);
    loop {
        let (task_id, review_request) = &current;
        match merge_review_request(deps, repo_forge, task_id, review_request).await {
            Ok(true) => {}
            Ok(false) => return,
            Err(err) => return record_task_error(deps, task_id, &err).await,
        }
        let Some(next) = deps.store.stack(&repo_forge.repo).into_iter().next() else { return };
        let has_landed = next.release_candidate.as_ref().is_some_and(|candidate| candidate.landing.is_some());
        if !next.is_releasing() || !has_landed || !can_merge_now(&next) {
            return;
        }
        match land_next_member(deps, repo_forge, &next.id).await {
            Ok(Some(landed)) => current = (next.id, landed),
            Ok(None) => return,
            Err(err) => return record_task_error(deps, &next.id, &err).await,
        }
    }
}

async fn advance_release(deps: &Deps, repo_forge: &RepoForge, mut pass: RepoPass) {
    let stack = deps.store.stack(&repo_forge.repo);
    if !stack.iter().any(Task::is_releasing) {
        start_release_if_ready(deps, &stack, &pass);
    }
    let Some(bottom) = deps.store.stack(&repo_forge.repo).into_iter().next() else { return };
    if bottom.is_releasing()
        && can_merge_now(&bottom)
        && let Some(review_request) = pass.merge_ready.remove(&bottom.id)
    {
        release_chain(deps, repo_forge, bottom.id, review_request).await;
    }
}

#[derive(Default)]
pub struct TickLookups {
    snapshots: HashMap<RepoRef, Vec<RepoReviewRequest>>,
    config_names: Option<Vec<String>>,
}

impl TickLookups {
    pub async fn open_review_requests(
        &mut self,
        deps: &Deps,
        repo: &RepoRef,
    ) -> anyhow::Result<Vec<RepoReviewRequest>> {
        if let Some(cached) = self.snapshots.get(repo) {
            return Ok(cached.clone());
        }
        let snapshot = deps.forges.get(repo.repo_source).list_review_requests(&repo.repo_full_name).await?;
        self.snapshots.insert(repo.clone(), snapshot.clone());
        Ok(snapshot)
    }

    pub async fn config_names(&mut self, deps: &Deps) -> anyhow::Result<Vec<String>> {
        if let Some(cached) = &self.config_names {
            return Ok(cached.clone());
        }
        let names = deps.agents.load_configurations().await?.names();
        self.config_names = Some(names.clone());
        Ok(names)
    }
}

async fn relaunch_perpetual_prompt(deps: &Deps, prompt: &QuickPrompt, lookups: &mut TickLookups) -> anyhow::Result<()> {
    let is_unfinished = || find_unfinished_instance(&deps.store.list(), &prompt.id).is_some();
    if is_unfinished() {
        return Ok(());
    }
    let repo = RepoRef { repo_source: prompt.repo_source, repo_full_name: prompt.repo_full_name.clone() };

    if !prompt.review_request_ids.is_empty() {
        let open = lookups.open_review_requests(deps, &repo).await?;
        let mut still_open = prompt.review_request_ids.clone();
        still_open.retain(|id| open.iter().any(|item| item.id == *id));
        if !still_open.is_empty() {
            if still_open.len() != prompt.review_request_ids.len() {
                deps.quick_prompts.update(&prompt.id, |prompt| prompt.review_request_ids = still_open);
            }
            return Ok(());
        }
    }

    let names = lookups.config_names(deps).await?;
    let Some(current) = deps.quick_prompts.get(&prompt.id).filter(|current| current.perpetual) else {
        return Ok(());
    };
    if is_unfinished() {
        return Ok(());
    }
    let config_by_step = current.config_by_step.context("Perpetual quick-prompt has no stored configuration")?;
    if let Some(missing) = find_missing_config(config_by_step.iter(), &names) {
        bail!("{missing}; choose another configuration for this quick-prompt");
    }

    let now = deps.now();
    let origin = TaskOrigin::Text { source_text: current.text, quick_prompt_id: Some(current.id) };
    deps.store.insert(make_new_task(&repo, config_by_step, origin, now));
    deps.quick_prompts.update(&prompt.id, |prompt| {
        prompt.review_request_ids = Vec::new();
        prompt.last_launched_at = Some(iso(now));
        prompt.error = None;
    });
    Ok(())
}

async fn relaunch_perpetual_prompts(deps: &Deps, lookups: &mut TickLookups) {
    for prompt in deps.quick_prompts.list_all().into_iter().filter(|prompt| prompt.perpetual) {
        let error = match relaunch_perpetual_prompt(deps, &prompt, lookups).await {
            Ok(()) => None,
            Err(err) => {
                eprintln!("Quick-prompt {}: could not relaunch: {err:?}", prompt.id);
                Some(err.to_string())
            }
        };
        if deps.quick_prompts.get(&prompt.id).is_some_and(|current| current.error != error) {
            deps.quick_prompts.update(&prompt.id, |prompt| prompt.error = error);
        }
    }
}

async fn advance_unlinked_task(deps: &Deps, task_id: &str) -> anyhow::Result<()> {
    let Some(task) = deps.store.get(task_id).filter(is_awaiting_decision) else { return Ok(()) };
    if task.work_item.is_none()
        && let Some(created_issue_url) = &task.created_issue_url
    {
        adopt_created_issue(deps, &task, created_issue_url).await?;
    }
    let Some(task) = deps.store.get(task_id).filter(is_awaiting_decision) else { return Ok(()) };
    let repo_forge = RepoForge::new(deps, task.repo());
    let facts = TaskFacts { deps, repo_forge: &repo_forge, task: &task };
    let decision = decide(&task, None, &StackContext::standalone(deps.now()), &facts).await?;
    execute_decision(deps, &*repo_forge.forge, &task, decision, None).await
}

async fn advance_linked_task(
    deps: &Deps,
    repo_forge: &RepoForge,
    task_id: &str,
    snapshot: &[RepoReviewRequest],
    pass: &mut RepoPass,
) -> anyhow::Result<()> {
    let Some(linked) = deps.store.get(task_id).and_then(|task| task.review_request) else { return Ok(()) };
    let review_request = match snapshot.iter().find(|item| item.id == linked.id) {
        Some(listed) => listed.clone(),
        None => repo_forge.forge.get_review_request(repo_forge.name(), &linked.id).await?,
    };
    if !deps.store.get(task_id).is_some_and(|task| is_awaiting_decision(&task)) {
        return Ok(());
    }
    adopt_rebased_head(deps, task_id, &review_request);
    settle_forge_rebase(deps, task_id, &review_request);

    let Some(task) = deps.store.get(task_id) else { return Ok(()) };
    let (stack, parent_head_sha) = stack_context_for(deps, repo_forge, &task, &pass.settled_heads).await?;
    let Some(task) = deps.store.get(task_id).filter(is_awaiting_decision) else { return Ok(()) };
    let facts = TaskFacts { deps, repo_forge, task: &task };
    let decision = decide(&task, Some(&review_request), &stack, &facts).await?;
    if !restack_needs_agent(&task) && decision.reached_approval_stage() {
        pass.settled_heads.insert(task.id.clone(), review_request.head_sha.clone());
        if stack.parent_settled {
            record_verification(deps, task_id, &review_request.head_sha, parent_head_sha);
        }
    }
    execute_decision(deps, &*repo_forge.forge, &task, decision.clone(), Some(&review_request)).await?;

    let Some(task) = deps.store.get(task_id) else { return Ok(()) };
    if decision == TaskDecision::Merge && stack.parent_settled && (!restack_needs_agent(&task) || task.is_releasing()) {
        pass.merge_ready.insert(task.id.clone(), review_request);
    }
    let state = evaluated_release_state(deps, &task, &decision, &stack, pass);
    pass.release_states.insert(task.id, state);
    Ok(())
}

async fn advance_repository(deps: &Deps, repo: &RepoRef, group: &[String], lookups: &mut TickLookups) {
    let snapshot = match lookups.open_review_requests(deps, repo).await {
        Ok(snapshot) => snapshot,
        Err(err) => {
            record_release_states(deps, repo, &HashMap::new());
            for task_id in group {
                record_task_error(deps, task_id, &err).await;
            }
            return;
        }
    };
    let repo_forge = RepoForge::new(deps, repo.clone());
    let mut pass = RepoPass::default();
    abort_broken_release(deps, repo);
    for task_id in in_stack_order(deps, repo, group) {
        if let Err(err) = advance_linked_task(deps, &repo_forge, &task_id, &snapshot, &mut pass).await {
            record_task_error(deps, &task_id, &err).await;
        }
    }
    record_release_states(deps, repo, &pass.release_states);
    advance_release(deps, &repo_forge, pass).await;
}

pub async fn run_task_scheduler_tick(deps: &Deps) -> anyhow::Result<()> {
    reconcile_task_containers(deps).await?;

    let mut to_evaluate = Vec::new();
    for Task { id, .. } in deps.store.list().into_iter().filter(Task::is_schedulable) {
        let Some(task) = deps.store.get(&id).filter(Task::is_schedulable) else { continue };
        if task.active_container_id.is_some() {
            let outcome = match evaluate_active_agent(deps, &id).await {
                Ok(outcome) => outcome,
                Err(err) => {
                    record_task_error(deps, &id, &err).await;
                    AgentOutcome::Settle
                }
            };
            if outcome == AgentOutcome::Settle {
                continue;
            }
        }
        if let Some(task) = deps.store.get(&id).filter(is_awaiting_decision) {
            to_evaluate.push(task);
        }
    }

    let (checking_closure, to_decide): (Vec<Task>, Vec<Task>) =
        to_evaluate.into_iter().partition(|task| task.phase == TaskPhase::CheckingClosure);
    for task in checking_closure {
        if let Err(err) = check_work_item_closure(deps, &task).await {
            record_task_error(deps, &task.id, &err).await;
        }
    }

    let (linked, unlinked): (Vec<Task>, Vec<Task>) =
        to_decide.into_iter().partition(|task| task.review_request.is_some());
    for task in unlinked {
        if let Err(err) = advance_unlinked_task(deps, &task.id).await {
            record_task_error(deps, &task.id, &err).await;
        }
    }

    let mut groups: IndexMap<RepoRef, Vec<String>> = IndexMap::new();
    for task in linked {
        groups.entry(task.repo()).or_default().push(task.id);
    }
    let mut lookups = TickLookups::default();
    for (repo, group) in &groups {
        advance_repository(deps, repo, group, &mut lookups).await;
    }

    relaunch_perpetual_prompts(deps, &mut lookups).await;
    check_watched_repos(deps, &mut lookups).await;
    Ok(())
}
