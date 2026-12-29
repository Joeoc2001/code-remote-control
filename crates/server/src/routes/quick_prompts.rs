use std::sync::Arc;

use anyhow::Context;
use axum::extract::{Path, State};
use axum::response::IntoResponse;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use crc_protocol::time::iso;
use crc_protocol::{
    ConfigByStep, CreateQuickPromptRequest, QuickPrompt, QuickPromptPatch, RepoRef, RepoSource, TaskConfigChoice,
};
use http::StatusCode;
use serde::Deserialize;

use super::tasks::stored;
use super::{
    ApiError, ApiResult, JsonBody, OrFail, QueryParams, bad_request, check_repo, conflict, not_found, resolve_config,
    trimmed_text,
};
use crate::app::App;
use crate::tasks::new_task::{
    TaskOrigin, check_configs_exist, find_unfinished_instance, make_new_task, resolve_task_config,
};

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/api/quick-prompts", get(list).post(create))
        .route("/api/quick-prompts/{id}", patch(update).delete(remove))
        .route("/api/quick-prompts/{id}/tasks", post(launch))
        .with_state(app)
}

fn prompt_not_found() -> ApiError {
    not_found("Quick-prompt not found")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListQuery {
    repo_source: Option<RepoSource>,
    repo_full_name: Option<String>,
}

async fn list(
    State(app): State<Arc<App>>,
    QueryParams(query): QueryParams<ListQuery>,
) -> ApiResult<Json<Vec<QuickPrompt>>> {
    let prompts = &app.deps.quick_prompts;
    match (query.repo_source, query.repo_full_name) {
        (None, None) => Ok(Json(prompts.list_all())),
        (Some(repo_source), Some(repo_full_name)) => {
            let repo = RepoRef { repo_source, repo_full_name };
            check_repo(&repo)?;
            Ok(Json(prompts.list(&repo)))
        }
        _ => Err(bad_request("Provide both repoSource and repoFullName, or neither")),
    }
}

async fn create(State(app): State<Arc<App>>, JsonBody(request): JsonBody<CreateQuickPromptRequest>) -> ApiResult {
    let prompts = &app.deps.quick_prompts;
    let repo = request.repo;
    check_repo(&repo)?;
    let text = trimmed_text("text", &request.text)?;
    if prompts.list(&repo).iter().any(|prompt| prompt.text == text) {
        return Err(conflict("This quick-prompt already exists for the repository"));
    }
    Ok((StatusCode::CREATED, Json(prompts.add(&repo, text))).into_response())
}

fn next_config(
    app: &App,
    choice: &TaskConfigChoice,
    prompt: &QuickPrompt,
    config_names: &[String],
) -> Result<Option<ConfigByStep>, String> {
    if choice.template_id.is_some() || choice.config_name.is_some() {
        return resolve_task_config(choice, config_names, &app.templates).map(Some);
    }
    let Some(overrides) = &choice.config_by_step else { return Ok(None) };
    let Some(mut merged) = prompt.config_by_step.clone() else {
        return Err("configName is required when the quick-prompt has no stored configuration".to_string());
    };
    check_configs_exist(overrides, config_names)?;
    for (step, name) in overrides {
        merged[*step] = name.clone();
    }
    Ok(Some(merged))
}

fn check_perpetual_config(config_by_step: Option<&ConfigByStep>, config_names: &[String]) -> Result<(), String> {
    let config_by_step = config_by_step.ok_or("configName is required to make a quick-prompt perpetual")?;
    check_configs_exist(config_by_step.iter(), config_names)
}

async fn update(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    JsonBody(QuickPromptPatch { perpetual, config }): JsonBody<QuickPromptPatch>,
) -> ApiResult<Json<QuickPrompt>> {
    const FAILED: &str = "Failed to update quick-prompt";
    let prompts = &app.deps.quick_prompts;
    prompts.get(&id).ok_or_else(prompt_not_found)?;
    if perpetual.is_none() && config == TaskConfigChoice::default() {
        return Err(bad_request("Provide perpetual, templateId, configName or configByStep"));
    }

    let config_names = app.deps.agents.load_configurations().await.or_fail(FAILED)?.names();
    let disappeared = || format!("Quick-prompt {id} disappeared while it was being updated");
    let prompt = prompts.get(&id).with_context(disappeared).or_fail(FAILED)?;
    let config_by_step = next_config(&app, &config, &prompt, &config_names).map_err(bad_request)?;
    if perpetual.unwrap_or(prompt.perpetual) {
        let effective = config_by_step.as_ref().or(prompt.config_by_step.as_ref());
        check_perpetual_config(effective, &config_names).map_err(bad_request)?;
    }

    let updated = prompts.update(&id, |prompt| {
        if let Some(perpetual) = perpetual {
            prompt.perpetual = perpetual;
        }
        if let Some(config_by_step) = config_by_step {
            prompt.config_by_step = Some(config_by_step);
        }
        prompt.error = None;
    });
    updated.with_context(disappeared).or_fail(FAILED).map(Json)
}

async fn launch(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    JsonBody(choice): JsonBody<TaskConfigChoice>,
) -> ApiResult {
    const FAILED: &str = "Failed to launch quick-prompt";
    let deps = &app.deps;
    deps.quick_prompts.get(&id).ok_or_else(prompt_not_found)?;
    let config_by_step = resolve_config(&app, &choice, FAILED).await?;

    let disappeared = || format!("Quick-prompt {id} disappeared while it was being launched");
    let prompt = deps.quick_prompts.get(&id).with_context(disappeared).or_fail(FAILED)?;
    let now = deps.now();
    let repo = RepoRef { repo_source: prompt.repo_source, repo_full_name: prompt.repo_full_name };
    let origin = TaskOrigin::Text { source_text: prompt.text, quick_prompt_id: Some(id.clone()) };
    let task = make_new_task(&repo, config_by_step.clone(), origin, now);
    deps.store.transact(|book| {
        if prompt.perpetual
            && let Some(unfinished) = find_unfinished_instance(book.iter(), &id)
        {
            return Err(conflict(format!(
                "This perpetual quick-prompt already has an unfinished task ({}, {}); resume or delete it first",
                unfinished.id, unfinished.phase
            )));
        }
        book.insert(task.clone());
        Ok(())
    })?;
    let updated = deps.quick_prompts.update(&id, |prompt| {
        prompt.config_by_step = Some(config_by_step);
        prompt.last_launched_at = Some(iso(now));
        prompt.error = None;
    });
    updated.with_context(disappeared).or_fail(FAILED)?;
    Ok((StatusCode::CREATED, Json(stored(deps, task))).into_response())
}

async fn remove(State(app): State<Arc<App>>, Path(id): Path<String>) -> ApiResult<StatusCode> {
    app.deps.quick_prompts.remove(&id).ok_or_else(prompt_not_found)?;
    Ok(StatusCode::NO_CONTENT)
}
