use std::fmt::Display;

use crc_protocol::time::{Instant, iso};
use crc_protocol::{
    ConfigByStep, PerStep, RepoRef, RepoWorkItem, Task, TaskConfigChoice, TaskPhase, TaskReviewRequestRef,
};
use uuid::Uuid;

use crate::tasks::config_templates::{ConfigTemplateStore, find_template};

pub fn find_unfinished_instance<'a>(tasks: impl IntoIterator<Item = &'a Task>, quick_prompt_id: &str) -> Option<Task> {
    tasks
        .into_iter()
        .find(|task| task.quick_prompt_id.as_deref() == Some(quick_prompt_id) && task.phase != TaskPhase::Merged)
        .cloned()
}

pub fn find_live_task_holding_review_request<'a>(
    tasks: impl IntoIterator<Item = &'a Task>,
    repo: &RepoRef,
    review_request_id: &str,
    exclude_task_id: Option<&str>,
) -> Option<&'a Task> {
    tasks.into_iter().find(|task| {
        Some(task.id.as_str()) != exclude_task_id
            && task.is_live()
            && task.is_in(repo)
            && task.review_request.as_ref().is_some_and(|held| held.id == review_request_id)
    })
}

pub fn find_live_task_holding_work_item<'a>(
    tasks: impl IntoIterator<Item = &'a Task>,
    repo: &RepoRef,
    work_item_id: &str,
) -> Option<&'a Task> {
    tasks.into_iter().find(|task| {
        task.is_live() && task.is_in(repo) && task.work_item.as_ref().is_some_and(|held| held.id == work_item_id)
    })
}

pub fn find_missing_config<'a>(
    config_by_step: impl IntoIterator<Item = (impl Display, &'a String)>,
    config_names: &[String],
) -> Option<String> {
    config_by_step
        .into_iter()
        .find(|(_, name)| !config_names.contains(name))
        .map(|(step, name)| format!("Configuration '{name}' for step '{step}' not found"))
}

pub fn check_configs_exist<'a>(
    config_by_step: impl IntoIterator<Item = (impl Display, &'a String)>,
    config_names: &[String],
) -> Result<(), String> {
    find_missing_config(config_by_step, config_names).map_or(Ok(()), Err)
}

pub fn resolve_task_config(
    choice: &TaskConfigChoice,
    config_names: &[String],
    templates: &ConfigTemplateStore,
) -> Result<ConfigByStep, String> {
    let overrides = choice.config_by_step.as_ref();
    let resolved = match (&choice.template_id, &choice.config_name) {
        (Some(_), Some(_)) | (None, None) => {
            return Err("Provide exactly one of templateId or configName".to_string());
        }
        (None, Some(config_name)) if !config_names.contains(config_name) => {
            return Err(format!("Configuration '{config_name}' not found"));
        }
        (None, Some(config_name)) => ConfigByStep::from_fn(|step| {
            overrides.and_then(|overrides| overrides.get(&step)).unwrap_or(config_name).clone()
        }),
        (Some(_), None) if overrides.is_some() => {
            return Err("configByStep cannot be combined with templateId".to_string());
        }
        (Some(template_id), None) => {
            find_template(templates, config_names, template_id)
                .ok_or_else(|| format!("Configuration template '{template_id}' not found"))?
                .config_by_step
        }
    };
    check_configs_exist(resolved.iter(), config_names)?;
    Ok(resolved)
}

pub enum TaskOrigin {
    WorkItem(RepoWorkItem),
    AttachedReviewRequest { work_item: RepoWorkItem, review_request: TaskReviewRequestRef },
    WatchedReviewRequest { review_request: TaskReviewRequestRef, watched_repo_id: String },
    Text { source_text: String, quick_prompt_id: Option<String> },
}

pub fn make_new_task(repo: &RepoRef, config_by_step: ConfigByStep, origin: TaskOrigin, now: Instant) -> Task {
    let timestamp = iso(now);
    let mut task = Task {
        id: Uuid::new_v4().to_string(),
        repo_full_name: repo.repo_full_name.clone(),
        repo_source: repo.repo_source,
        work_item: None,
        source_text: None,
        quick_prompt_id: None,
        watched_repo_id: None,
        created_issue_url: None,
        config_by_step,
        phase: TaskPhase::Spawning,
        review_request: None,
        last_reviewed_sha: None,
        last_reviewed_diff_hash: None,
        approval: None,
        approval_cancelled_at: None,
        release_candidate: None,
        restack: None,
        forge_rebase: None,
        active_container_id: None,
        active_step: None,
        attempts_by_step: PerStep::default(),
        attempts: Vec::new(),
        completed_stages: Vec::new(),
        stage_started_at: timestamp.clone(),
        merged_at: None,
        consecutive_errors: 0,
        error: None,
        created_at: timestamp.clone(),
        updated_at: timestamp,
    };
    match origin {
        TaskOrigin::WorkItem(work_item) => task.work_item = Some(work_item),
        TaskOrigin::AttachedReviewRequest { work_item, review_request } => {
            task.work_item = Some(work_item);
            task.review_request = Some(review_request);
        }
        TaskOrigin::WatchedReviewRequest { review_request, watched_repo_id } => {
            task.review_request = Some(review_request);
            task.watched_repo_id = Some(watched_repo_id);
        }
        TaskOrigin::Text { source_text, quick_prompt_id } => {
            task.source_text = Some(source_text);
            task.quick_prompt_id = quick_prompt_id;
        }
    }
    task
}
