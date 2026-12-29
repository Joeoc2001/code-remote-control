use crc_protocol::time::{Instant, iso};
use crc_protocol::{
    ConfigByStep, PartialConfigByStep, PerStep, RepoRef, RepoWorkItem, TASK_STEPS, Task, TaskPhase,
    TaskReviewRequestRef, TaskStep,
};
use serde_json::Value;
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

pub fn as_js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_string(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => {
            let joined: Vec<String> = items
                .iter()
                .map(|item| if item.is_null() { String::new() } else { as_js_string(Some(item)) })
                .collect();
            joined.join(",")
        }
        Some(Value::Object(_)) => "[object Object]".to_string(),
        Some(scalar @ (Value::Null | Value::Bool(_) | Value::Number(_))) => scalar.to_string(),
    }
}

fn known_config<'a>(value: &'a Value, config_names: &[String]) -> Option<&'a str> {
    value.as_str().filter(|name| config_names.iter().any(|known| known == name))
}

pub fn parse_config_by_step(
    config_by_step: Option<&Value>,
    config_names: &[String],
) -> Result<PartialConfigByStep, String> {
    let Some(value) = config_by_step else { return Ok(PartialConfigByStep::new()) };
    let Value::Object(entries) = value else {
        return Err("configByStep must be an object mapping steps to configuration names".to_string());
    };
    entries
        .iter()
        .map(|(step, config_name)| {
            let parsed = TaskStep::parse(step).ok_or_else(|| format!("Unknown task step '{step}' in configByStep"))?;
            let name = known_config(config_name, config_names).ok_or_else(|| {
                format!("Configuration '{}' for step '{step}' not found", as_js_string(Some(config_name)))
            })?;
            Ok((parsed, name.to_string()))
        })
        .collect()
}

pub fn parse_complete_config_by_step(
    config_by_step: Option<&Value>,
    config_names: &[String],
) -> Result<ConfigByStep, String> {
    if config_by_step.is_none() {
        return Err("configByStep is required".to_string());
    }
    let parsed = parse_config_by_step(config_by_step, config_names)?;
    match TASK_STEPS.into_iter().find(|step| !parsed.contains_key(step)) {
        Some(missing) => Err(format!("configByStep is missing step '{missing}'")),
        None => Ok(ConfigByStep::from_fn(|step| parsed[&step].clone())),
    }
}

pub fn find_missing_config(config_by_step: &ConfigByStep, config_names: &[String]) -> Option<String> {
    config_by_step
        .iter()
        .find(|(_, name)| !config_names.contains(name))
        .map(|(step, name)| format!("Configuration '{name}' for step '{step}' not found"))
}

pub fn resolve_task_config(
    body: &Value,
    config_names: &[String],
    templates: &ConfigTemplateStore,
) -> Result<ConfigByStep, String> {
    let (template_id, config_name, config_by_step) =
        (body.get("templateId"), body.get("configName"), body.get("configByStep"));
    match (template_id, config_name) {
        (Some(_), Some(_)) | (None, None) => Err("Provide exactly one of templateId or configName".to_string()),
        (None, Some(config_name)) => {
            let default = known_config(config_name, config_names)
                .ok_or_else(|| format!("Configuration '{}' not found", as_js_string(Some(config_name))))?;
            let overrides = parse_config_by_step(config_by_step, config_names)?;
            Ok(ConfigByStep::from_fn(|step| overrides.get(&step).map_or(default, String::as_str).to_string()))
        }
        (Some(template_id), None) => {
            if config_by_step.is_some() {
                return Err("configByStep cannot be combined with templateId".to_string());
            }
            let template = template_id
                .as_str()
                .and_then(|id| find_template(templates, config_names, id))
                .ok_or_else(|| format!("Configuration template '{}' not found", as_js_string(Some(template_id))))?;
            match find_missing_config(&template.config_by_step, config_names) {
                Some(missing) => Err(missing),
                None => Ok(template.config_by_step),
            }
        }
    }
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
