use std::sync::Arc;

use anyhow::Context;
use axum::extract::{Path, State};
use axum::response::IntoResponse;
use axum::routing::{get, put};
use axum::{Json, Router};
use crc_protocol::{ConfigTemplate, SaveConfigTemplateRequest};
use http::StatusCode;

use super::{ApiError, ApiResult, JsonBody, OrFail, bad_request, conflict, not_found, trimmed_text};
use crate::app::App;
use crate::tasks::config_templates::{is_built_in_template_id, list_templates};
use crate::tasks::new_task::check_configs_exist;

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/api/config-templates", get(list).post(create))
        .route("/api/config-templates/{id}", put(update).delete(remove))
        .with_state(app)
}

fn normalise_name(name: &str) -> String {
    name.trim().to_lowercase()
}

async fn checked_name(
    app: &App,
    request: &SaveConfigTemplateRequest,
    exclude_id: Option<&str>,
    failure: &str,
) -> ApiResult<String> {
    let name = trimmed_text("name", &request.name)?;
    let config_names = app.deps.agents.load_configurations().await.or_fail(failure)?.names();
    check_configs_exist(request.config_by_step.iter(), &config_names).map_err(bad_request)?;
    let clash = list_templates(&app.templates, &config_names).into_iter().find(|template| {
        Some(template.id.as_str()) != exclude_id && normalise_name(&template.name) == normalise_name(name)
    });
    match clash {
        Some(clash) => Err(conflict(format!("A template named '{}' already exists", clash.name))),
        None => Ok(name.to_string()),
    }
}

fn reject_built_in(id: &str) -> ApiResult<()> {
    if is_built_in_template_id(id) {
        return Err(ApiError(StatusCode::FORBIDDEN, "Built-in templates cannot be changed".to_string()));
    }
    Ok(())
}

fn template_not_found() -> ApiError {
    not_found("Configuration template not found")
}

async fn list(State(app): State<Arc<App>>) -> ApiResult<Json<Vec<ConfigTemplate>>> {
    let configs = app.deps.agents.load_configurations().await.or_fail("Failed to list configuration templates")?;
    Ok(Json(list_templates(&app.templates, &configs.names())))
}

async fn create(State(app): State<Arc<App>>, JsonBody(request): JsonBody<SaveConfigTemplateRequest>) -> ApiResult {
    let name = checked_name(&app, &request, None, "Failed to create configuration template").await?;
    Ok((StatusCode::CREATED, Json(app.templates.add(&name, request.config_by_step))).into_response())
}

async fn update(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    JsonBody(request): JsonBody<SaveConfigTemplateRequest>,
) -> ApiResult<Json<ConfigTemplate>> {
    const FAILED: &str = "Failed to update configuration template";
    reject_built_in(&id)?;
    app.templates.get(&id).ok_or_else(template_not_found)?;
    let name = checked_name(&app, &request, Some(&id), FAILED).await?;
    app.templates
        .update(&id, Some(&name), Some(request.config_by_step))
        .with_context(|| format!("Configuration template {id} disappeared while it was being updated"))
        .or_fail(FAILED)
        .map(Json)
}

async fn remove(State(app): State<Arc<App>>, Path(id): Path<String>) -> ApiResult<StatusCode> {
    reject_built_in(&id)?;
    app.templates.remove(&id).ok_or_else(template_not_found)?;
    Ok(StatusCode::NO_CONTENT)
}
