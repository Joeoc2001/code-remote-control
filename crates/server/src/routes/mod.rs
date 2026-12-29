use std::sync::Arc;

use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{DefaultBodyLimit, FromRequest, FromRequestParts, Query, Request};
use axum::middleware::{Next, from_fn};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::{Json, Router};
use crc_protocol::{ConfigByStep, RemovalError, RemovalErrors, RepoRef, TaskConfigChoice};
use http::StatusCode;
use serde_json::json;

use crate::app::App;
use crate::tasks::new_task::resolve_task_config;
use crate::validation::repo_name_error;

mod config_templates;
mod containers;
mod forges;
mod quick_prompts;
mod tasks;
mod watched_repos;

const JSON_BODY_LIMIT_BYTES: usize = 100 * 1024;
const MAX_BATCH_SIZE: usize = 25;

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .merge(tasks::router(app.clone()))
        .merge(quick_prompts::router(app.clone()))
        .merge(watched_repos::router(app.clone()))
        .merge(config_templates::router(app.clone()))
        .merge(containers::router(app.clone()))
        .merge(forges::router(app))
        .route("/api/", any(unknown_path))
        .route("/api/{*path}", any(unknown_path))
        .method_not_allowed_fallback(unknown_path)
        .layer(DefaultBodyLimit::max(JSON_BODY_LIMIT_BYTES))
        .route_layer(from_fn(finish_after_disconnect))
}

async fn finish_after_disconnect(request: Request, next: Next) -> ApiResult {
    tokio::spawn(next.run(request)).await.map_err(anyhow::Error::from).or_fail("Internal server error")
}

async fn unknown_path() -> ApiError {
    not_found("Not found")
}

#[derive(Debug)]
struct ApiError(StatusCode, String);

type ApiResult<T = Response> = Result<T, ApiError>;

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

fn bad_request(error: impl Into<String>) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, error.into())
}

fn not_found(error: impl Into<String>) -> ApiError {
    ApiError(StatusCode::NOT_FOUND, error.into())
}

fn conflict(error: impl Into<String>) -> ApiError {
    ApiError(StatusCode::CONFLICT, error.into())
}

trait OrFail<T> {
    fn or_fail(self, error: &str) -> ApiResult<T>;
}

impl<T> OrFail<T> for anyhow::Result<T> {
    fn or_fail(self, error: &str) -> ApiResult<T> {
        self.map_err(|cause| {
            eprintln!("{error}: {cause:?}");
            ApiError(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
        })
    }
}

#[derive(FromRequest)]
#[from_request(via(Json), rejection(ApiError))]
struct JsonBody<T>(T);

impl From<JsonRejection> for ApiError {
    fn from(rejection: JsonRejection) -> Self {
        ApiError(rejection.status(), rejection.body_text())
    }
}

#[derive(FromRequestParts)]
#[from_request(via(Query), rejection(ApiError))]
struct QueryParams<T>(T);

impl From<QueryRejection> for ApiError {
    fn from(rejection: QueryRejection) -> Self {
        ApiError(rejection.status(), rejection.body_text())
    }
}

fn check_repo(repo: &RepoRef) -> ApiResult<()> {
    repo_name_error(repo).map_or(Ok(()), |error| Err(bad_request(error)))
}

fn trimmed_text<'a>(field: &str, text: &'a str) -> ApiResult<&'a str> {
    let trimmed = text.trim();
    if trimmed.is_empty() { Err(bad_request(format!("{field} must be a non-empty string"))) } else { Ok(trimmed) }
}

fn check_batch(field: &str, items: &[String], what: &str) -> ApiResult<()> {
    if items.is_empty() || items.iter().any(|item| item.trim().is_empty()) {
        return Err(bad_request(format!("{field} must contain at least one non-empty string and no empty ones")));
    }
    if items.len() > MAX_BATCH_SIZE {
        return Err(bad_request(format!("Cannot create more than {MAX_BATCH_SIZE} {what} at once")));
    }
    Ok(())
}

fn removal_reply(attempted: usize, errors: Vec<RemovalError>) -> Response {
    if errors.is_empty() {
        return StatusCode::NO_CONTENT.into_response();
    }
    eprintln!("Some removals failed: {errors:?}");
    (StatusCode::MULTI_STATUS, Json(RemovalErrors { removed: attempted - errors.len(), errors })).into_response()
}

async fn resolve_config(app: &App, choice: &TaskConfigChoice, failure: &str) -> ApiResult<ConfigByStep> {
    let configs = app.deps.agents.load_configurations().await.or_fail(failure)?;
    resolve_task_config(choice, &configs.names(), &app.templates).map_err(bad_request)
}

#[cfg(test)]
mod tests;
