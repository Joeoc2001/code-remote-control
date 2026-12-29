use std::sync::Arc;

use anyhow::Context;
use axum::extract::{Path, State};
use axum::response::IntoResponse;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use crc_protocol::time::iso;
use crc_protocol::{ConfigByStep, QuickPrompt, RepoRef};
use http::StatusCode;
use serde_json::Value;

use super::tasks::stored;
use super::{ApiError, ApiResult, JsonBody, OrFail, QueryParams, bad_request, conflict, not_found};
use crate::app::App;
use crate::tasks::new_task::{
    TaskOrigin, find_missing_config, find_unfinished_instance, make_new_task, parse_config_by_step, resolve_task_config,
};
use crate::validation::parse_repo_fields;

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

async fn list(State(app): State<Arc<App>>, QueryParams(query): QueryParams) -> ApiResult<Json<Vec<QuickPrompt>>> {
    let prompts = &app.deps.quick_prompts;
    if query.get("repoSource").is_none() && query.get("repoFullName").is_none() {
        return Ok(Json(prompts.list_all()));
    }
    let repo = parse_repo_fields(&query).map_err(bad_request)?;
    Ok(Json(prompts.list(&repo)))
}

async fn create(State(app): State<Arc<App>>, JsonBody(body): JsonBody) -> ApiResult {
    let prompts = &app.deps.quick_prompts;
    let repo = parse_repo_fields(&body).map_err(bad_request)?;
    let text = body
        .get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| bad_request("text must be a non-empty string"))?;
    if prompts.list(&repo).iter().any(|prompt| prompt.text == text) {
        return Err(conflict("This quick-prompt already exists for the repository"));
    }
    Ok((StatusCode::CREATED, Json(prompts.add(&repo, text))).into_response())
}

fn next_config(
    app: &App,
    body: &Value,
    prompt: &QuickPrompt,
    config_names: &[String],
) -> Result<Option<ConfigByStep>, String> {
    if body.get("templateId").is_some() || body.get("configName").is_some() {
        return resolve_task_config(body, config_names, &app.templates).map(Some);
    }
    let Some(config_by_step) = body.get("configByStep") else { return Ok(None) };
    let Some(mut merged) = prompt.config_by_step.clone() else {
        return Err("configName is required when the quick-prompt has no stored configuration".to_string());
    };
    for (step, name) in parse_config_by_step(Some(config_by_step), config_names)? {
        merged[step] = name;
    }
    Ok(Some(merged))
}

fn check_perpetual_config(config_by_step: Option<&ConfigByStep>, config_names: &[String]) -> Result<(), String> {
    let config_by_step = config_by_step.ok_or("configName is required to make a quick-prompt perpetual")?;
    find_missing_config(config_by_step, config_names).map_or(Ok(()), Err)
}

async fn update(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    JsonBody(body): JsonBody,
) -> ApiResult<Json<QuickPrompt>> {
    const FAILED: &str = "Failed to update quick-prompt";
    let prompts = &app.deps.quick_prompts;
    prompts.get(&id).ok_or_else(prompt_not_found)?;
    if ["perpetual", "templateId", "configName", "configByStep"].iter().all(|field| body.get(field).is_none()) {
        return Err(bad_request("Provide perpetual, templateId, configName or configByStep"));
    }
    let perpetual = match body.get("perpetual") {
        None => None,
        Some(Value::Bool(perpetual)) => Some(*perpetual),
        Some(_) => return Err(bad_request("perpetual must be a boolean")),
    };

    let config_names = app.deps.agents.load_configurations().await.or_fail(FAILED)?.names();
    let disappeared = || format!("Quick-prompt {id} disappeared while it was being updated");
    let prompt = prompts.get(&id).with_context(disappeared).or_fail(FAILED)?;
    let config_by_step = next_config(&app, &body, &prompt, &config_names).map_err(bad_request)?;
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

async fn launch(State(app): State<Arc<App>>, Path(id): Path<String>, JsonBody(body): JsonBody) -> ApiResult {
    const FAILED: &str = "Failed to launch quick-prompt";
    let deps = &app.deps;
    deps.quick_prompts.get(&id).ok_or_else(prompt_not_found)?;
    let config_names = deps.agents.load_configurations().await.or_fail(FAILED)?.names();
    let config_by_step = resolve_task_config(&body, &config_names, &app.templates).map_err(bad_request)?;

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
