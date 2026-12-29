use std::sync::Arc;

use axum::extract::{Path, State};
use axum::response::IntoResponse;
use axum::routing::{get, patch};
use axum::{Json, Router};
use crc_protocol::{TaskConfigChoice, WatchRepoRequest, WatchedRepo, WatchedRepoPatch};
use http::StatusCode;

use super::{ApiError, ApiResult, JsonBody, bad_request, check_repo, conflict, not_found, resolve_config};
use crate::app::App;

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/api/watched-repos", get(list).post(create))
        .route("/api/watched-repos/{id}", patch(update).delete(remove))
        .with_state(app)
}

fn watch_not_found() -> ApiError {
    not_found("Watched repository not found")
}

async fn list(State(app): State<Arc<App>>) -> Json<Vec<WatchedRepo>> {
    Json(app.deps.watched_repos.list())
}

async fn create(State(app): State<Arc<App>>, JsonBody(request): JsonBody<WatchRepoRequest>) -> ApiResult {
    let deps = &app.deps;
    let WatchRepoRequest { repo, config } = request;
    check_repo(&repo)?;
    let config_by_step = resolve_config(&app, &config, "Failed to watch repository").await?;
    let name = &repo.repo_full_name;
    if deps.watched_repos.find_by_repo(&repo).is_some() {
        return Err(conflict(format!("{name} is already watched")));
    }

    let open = deps.forges.get(repo.repo_source).list_review_requests(name).await.map_err(|err| {
        eprintln!("Error listing open PRs/MRs of {name}: {err:?}");
        ApiError(StatusCode::BAD_GATEWAY, format!("Could not list the open PRs/MRs of {name}: {err}"))
    })?;
    let open_ids = open.into_iter().map(|review_request| review_request.id).collect();
    let watch = deps
        .watched_repos
        .add(&repo, config_by_step, open_ids, deps.now_iso())
        .map_err(|already_watched| conflict(already_watched.to_string()))?;
    Ok((StatusCode::CREATED, Json(watch)).into_response())
}

async fn update(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    JsonBody(WatchedRepoPatch { paused, config }): JsonBody<WatchedRepoPatch>,
) -> ApiResult<Json<WatchedRepo>> {
    let changes_config = config != TaskConfigChoice::default();
    if paused.is_none() && !changes_config {
        return Err(bad_request("Provide paused, templateId or configName"));
    }
    let config_by_step = match changes_config {
        true => Some(resolve_config(&app, &config, "Failed to update watched repository").await?),
        false => None,
    };

    let updated = app.deps.watched_repos.update(&id, |watch| {
        watch.error = None;
        if let Some(paused) = paused {
            watch.paused = paused;
        }
        if let Some(config_by_step) = config_by_step {
            watch.config_by_step = config_by_step;
        }
    });
    updated.map(Json).ok_or_else(watch_not_found)
}

async fn remove(State(app): State<Arc<App>>, Path(id): Path<String>) -> ApiResult<StatusCode> {
    if app.deps.watched_repos.remove(&id) { Ok(StatusCode::NO_CONTENT) } else { Err(watch_not_found()) }
}
