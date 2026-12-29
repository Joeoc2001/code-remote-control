use std::sync::Arc;

use anyhow::Context;
use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use crc_protocol::{RepoRef, RepoSource};
use serde_json::{Value, json};

use super::{ApiResult, OrFail, QueryParams, check_repo};
use crate::app::App;

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/api/github/repos", get(list_github_repos))
        .route("/api/gitlab/repos", get(list_gitlab_repos))
        .route("/api/repo-work-items", get(list_work_items))
        .route("/api/repo-review-requests", get(list_review_requests))
        .with_state(app)
}

async fn list_github_repos(State(app): State<Arc<App>>) -> ApiResult<Json<Value>> {
    let repos = app
        .deps
        .forges
        .list_repos(RepoSource::Github)
        .await
        .and_then(|repos| repos.context("GitHub is not configured"))
        .or_fail("Failed to fetch GitHub repositories")?;
    Ok(Json(json!({ "repos": repos })))
}

async fn list_gitlab_repos(State(app): State<Arc<App>>) -> ApiResult<Json<Value>> {
    let repos = app.deps.forges.list_repos(RepoSource::Gitlab).await.or_fail("Failed to fetch GitLab repositories")?;
    let configured = repos.is_some();
    Ok(Json(json!({ "repos": repos.unwrap_or_default(), "configured": configured })))
}

async fn list_work_items(
    State(app): State<Arc<App>>,
    QueryParams(repo): QueryParams<RepoRef>,
) -> ApiResult<Json<Value>> {
    check_repo(&repo)?;
    let forge = app.deps.forges.get(repo.repo_source);
    let items = forge.list_work_items(&repo.repo_full_name).await.or_fail("Failed to fetch repository work items")?;
    Ok(Json(json!({ "items": items })))
}

async fn list_review_requests(
    State(app): State<Arc<App>>,
    QueryParams(repo): QueryParams<RepoRef>,
) -> ApiResult<Json<Value>> {
    check_repo(&repo)?;
    let forge = app.deps.forges.get(repo.repo_source);
    let items =
        forge.list_review_requests(&repo.repo_full_name).await.or_fail("Failed to fetch repository review requests")?;
    Ok(Json(json!({ "items": items })))
}
