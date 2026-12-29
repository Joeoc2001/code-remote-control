use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use crc_protocol::{
    AttachableReviewRequest, ConfigByStep, CreateTasksResponse, PartialConfigByStep, RepoRef, RepoReviewRequest,
    RepoWorkItem, ReviewRequestState, Task, TaskPhase, TaskReviewRequestRef, WorkItemError, release_candidate_stack,
    release_slice,
};
use futures_util::future::try_join;
use http::StatusCode;
use serde_json::{Value, json};

use super::{ApiError, ApiResult, JsonBody, OrFail, QueryParams, bad_request, conflict, is_falsy, not_found};
use crate::app::App;
use crate::forge::mentions::{mentioned_work_items, mentions};
use crate::tasks::Deps;
use crate::tasks::approval::withdraw_approval;
use crate::tasks::decide::unusable_body_reason;
use crate::tasks::new_task::{
    TaskOrigin, find_live_task_holding_review_request, find_live_task_holding_work_item, make_new_task,
    parse_config_by_step, resolve_task_config,
};
use crate::tasks::release_candidates::{leave_release_candidates, start_release};
use crate::tasks::resume::resume_task;
use crate::validation::parse_repo_fields;

const MAX_BULK_WORK_ITEMS: usize = 25;

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/api/tasks", get(list_tasks).post(create_tasks).delete(delete_merged_tasks))
        .route("/api/tasks/from-text", post(create_task_from_text))
        .route("/api/tasks/from-review-request", post(create_task_from_review_request))
        .route("/api/tasks/{id}", get(get_task).patch(update_task).delete(delete_task))
        .route("/api/tasks/{id}/attempts/{index}/log", get(get_attempt_log))
        .route("/api/attachable-review-requests", get(list_attachable_review_requests))
        .route("/api/release-candidates/release", post(release_now))
        .with_state(app)
}

fn task_not_found() -> ApiError {
    not_found("Task not found")
}

pub(super) fn stored(deps: &Deps, inserted: Task) -> Task {
    deps.store.get(&inserted.id).unwrap_or(inserted)
}

async fn list_tasks(State(app): State<Arc<App>>) -> Json<Vec<Task>> {
    Json(app.deps.store.list())
}

async fn get_task(State(app): State<Arc<App>>, Path(id): Path<String>) -> ApiResult<Json<Task>> {
    app.deps.store.get(&id).map(Json).ok_or_else(task_not_found)
}

async fn get_attempt_log(
    State(app): State<Arc<App>>,
    Path((id, index)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let task = app.deps.store.get(&id).ok_or_else(task_not_found)?;
    let index = index
        .parse::<usize>()
        .ok()
        .filter(|index| *index < task.attempts.len())
        .ok_or_else(|| not_found("Attempt not found"))?;
    let log = app.deps.store.read_attempt_log(&id, index).or_fail("Failed to read the captured log")?;
    let log = log.ok_or_else(|| not_found("No captured log for this attempt"))?;
    Ok(Json(json!({ "log": log })))
}

async fn resolve_config(app: &App, body: &Value, failure: &str) -> ApiResult<ConfigByStep> {
    let configs = app.deps.agents.load_configurations().await.or_fail(failure)?;
    resolve_task_config(body, &configs.names(), &app.templates).map_err(bad_request)
}

fn parse_work_item_ids(ids: &[Value]) -> ApiResult<Vec<String>> {
    let parsed: Option<Vec<String>> =
        ids.iter().map(|id| id.as_str().filter(|id| !id.is_empty()).map(str::to_string)).collect();
    let parsed = parsed
        .filter(|ids| !ids.is_empty())
        .ok_or_else(|| bad_request("workItemIds must contain at least one non-empty string"))?;
    if parsed.len() > MAX_BULK_WORK_ITEMS {
        return Err(bad_request(format!("Cannot create more than {MAX_BULK_WORK_ITEMS} tasks at once")));
    }
    Ok(parsed)
}

async fn create_tasks(State(app): State<Arc<App>>, JsonBody(body): JsonBody) -> ApiResult {
    const FAILED: &str = "Failed to create tasks";
    let deps = &app.deps;
    let ids = body.get("workItemIds").and_then(Value::as_array);
    let (false, Some(ids)) = (is_falsy(body.get("repoFullName")), ids) else {
        return Err(bad_request("repoFullName and workItemIds are required"));
    };
    let repo = parse_repo_fields(&body).map_err(bad_request)?;
    let ids = parse_work_item_ids(ids)?;
    let config_by_step = resolve_config(&app, &body, FAILED).await?;

    let open = deps.forges.get(repo.repo_source).list_work_items(&repo.repo_full_name).await.or_fail(FAILED)?;
    let open: HashMap<String, RepoWorkItem> = open.into_iter().map(|item| (item.id.clone(), item)).collect();
    let now = deps.now();
    let (created, errors) = deps.store.transact(|book| {
        let (mut created, mut errors) = (Vec::new(), Vec::new());
        for work_item_id in ids {
            let holder = find_live_task_holding_work_item(book.iter(), &repo, &work_item_id);
            let error = match (open.get(&work_item_id), holder) {
                (None, _) => "Work item not found among the repository's open items".to_string(),
                (Some(_), Some(holder)) => format!("Work item already has a live task ({})", holder.id),
                (Some(work_item), None) => {
                    let origin = TaskOrigin::WorkItem(work_item.clone());
                    let task = make_new_task(&repo, config_by_step.clone(), origin, now);
                    book.insert(task.clone());
                    created.push(task);
                    continue;
                }
            };
            errors.push(WorkItemError { work_item_id, error });
        }
        (created, errors)
    });

    let status = match (created.is_empty(), errors.is_empty()) {
        (true, _) => StatusCode::CONFLICT,
        (false, false) => StatusCode::MULTI_STATUS,
        (false, true) => StatusCode::CREATED,
    };
    let tasks = created.into_iter().map(|task| stored(deps, task)).collect();
    Ok((status, Json(CreateTasksResponse { tasks, errors })).into_response())
}

async fn create_task_from_text(State(app): State<Arc<App>>, JsonBody(body): JsonBody) -> ApiResult {
    let deps = &app.deps;
    let text = body.get("text").and_then(Value::as_str);
    let (false, Some(text)) = (is_falsy(body.get("repoFullName")), text) else {
        return Err(bad_request("repoFullName and text are required"));
    };
    let repo = parse_repo_fields(&body).map_err(bad_request)?;
    let source_text = text.trim().to_string();
    if source_text.is_empty() {
        return Err(bad_request("text must not be empty"));
    }
    let config_by_step = resolve_config(&app, &body, "Failed to create task from text").await?;

    let origin = TaskOrigin::Text { source_text, quick_prompt_id: None };
    let task = make_new_task(&repo, config_by_step, origin, deps.now());
    deps.store.insert(task.clone());
    Ok((StatusCode::CREATED, Json(stored(deps, task))).into_response())
}

async fn fetch_candidates(deps: &Deps, repo: &RepoRef) -> anyhow::Result<(Vec<RepoReviewRequest>, Vec<RepoWorkItem>)> {
    let forge = deps.forges.get(repo.repo_source);
    try_join(forge.list_review_requests(&repo.repo_full_name), forge.list_work_items(&repo.repo_full_name)).await
}

fn unattachable_reason(review_request: &RepoReviewRequest) -> Option<String> {
    if review_request.from_fork {
        let reference = &review_request.reference;
        return Some(format!("{reference} comes from a fork, so agents cannot push to its source branch"));
    }
    unusable_body_reason(review_request, false)
}

async fn list_attachable_review_requests(
    State(app): State<Arc<App>>,
    QueryParams(query): QueryParams,
) -> ApiResult<Json<Value>> {
    let repo = parse_repo_fields(&query).map_err(bad_request)?;
    let (review_requests, work_items) =
        fetch_candidates(&app.deps, &repo).await.or_fail("Failed to list attachable PRs/MRs")?;
    let tasks = app.deps.store.list();
    let items: Vec<AttachableReviewRequest> = review_requests
        .into_iter()
        .filter(|candidate| candidate.state == ReviewRequestState::Open)
        .filter(|candidate| find_live_task_holding_review_request(&tasks, &repo, &candidate.id, None).is_none())
        .map(|review_request| AttachableReviewRequest {
            work_items: mentioned_work_items(&review_request.title, review_request.body.as_deref(), &work_items)
                .into_iter()
                .filter(|work_item| find_live_task_holding_work_item(&tasks, &repo, &work_item.id).is_none())
                .cloned()
                .collect(),
            unusable_reason: unattachable_reason(&review_request),
            review_request,
        })
        .filter(|item| !item.work_items.is_empty())
        .collect();
    Ok(Json(json!({ "items": items })))
}

async fn create_task_from_review_request(State(app): State<Arc<App>>, JsonBody(body): JsonBody) -> ApiResult {
    const FAILED: &str = "Failed to create task from PR/MR";
    let deps = &app.deps;
    let review_request_id = body.get("reviewRequestId").and_then(Value::as_str);
    let work_item_id = body.get("workItemId").and_then(Value::as_str);
    let (false, Some(review_request_id), Some(work_item_id)) =
        (is_falsy(body.get("repoFullName")), review_request_id, work_item_id)
    else {
        return Err(bad_request("repoFullName, reviewRequestId, and workItemId are required"));
    };
    let repo = parse_repo_fields(&body).map_err(bad_request)?;
    let config_by_step = resolve_config(&app, &body, FAILED).await?;

    let (review_requests, work_items) = fetch_candidates(deps, &repo).await.or_fail(FAILED)?;
    let review_request = review_requests
        .into_iter()
        .find(|candidate| candidate.id == review_request_id && candidate.state == ReviewRequestState::Open)
        .ok_or_else(|| not_found("PR/MR not found among the repository's open PRs/MRs"))?;
    let work_item = work_items
        .into_iter()
        .find(|candidate| candidate.id == work_item_id)
        .ok_or_else(|| bad_request("Work item not found among the repository's open items"))?;
    if !mentions(&review_request.title, review_request.body.as_deref(), &work_item) {
        let error = format!("{} does not mention {}", review_request.reference, work_item.reference);
        return Err(bad_request(error));
    }
    if let Some(reason) = unattachable_reason(&review_request) {
        return Err(bad_request(reason));
    }

    let RepoReviewRequest { id, url, source_branch, .. } = review_request;
    let review_request = TaskReviewRequestRef { id, url, source_branch };
    let origin = TaskOrigin::AttachedReviewRequest { work_item, review_request };
    let task = make_new_task(&repo, config_by_step, origin, deps.now());
    deps.store.transact(|book| {
        if let Some(holder) = find_live_task_holding_review_request(book.iter(), &repo, review_request_id, None) {
            return Err(conflict(format!("PR/MR already has a live task ({})", holder.id)));
        }
        if let Some(holder) = find_live_task_holding_work_item(book.iter(), &repo, work_item_id) {
            return Err(conflict(format!("Work item already has a live task ({})", holder.id)));
        }
        book.insert(task.clone());
        Ok(())
    })?;
    Ok((StatusCode::CREATED, Json(stored(deps, task))).into_response())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PhaseChange {
    Keep,
    Pause,
    Resume { discard_container: bool },
}

struct TaskPatch {
    phase: PhaseChange,
    revoke_approval: bool,
    leave_release_candidates: bool,
}

fn require_release_candidate(task: &Task) -> ApiResult<()> {
    if task.release_candidate.is_none() {
        return Err(conflict("Task is not a release candidate"));
    }
    Ok(())
}

fn is_requested(body: &Value, field: &str, only_value: &str) -> ApiResult<bool> {
    match body.get(field) {
        None => Ok(false),
        Some(value) if value == only_value => Ok(true),
        Some(_) => Err(bad_request(format!("{field} must be '{only_value}'"))),
    }
}

impl TaskPatch {
    fn parse<'a>(body: &Value, task: &Task, tasks: impl IntoIterator<Item = &'a Task>) -> ApiResult<Self> {
        if ["phase", "configByStep", "approval", "releaseCandidate"].iter().all(|field| body.get(field).is_none()) {
            return Err(bad_request("Provide phase, configByStep, approval or releaseCandidate"));
        }
        let leave_release_candidates = is_requested(body, "releaseCandidate", "remove")?;
        if leave_release_candidates {
            require_release_candidate(task)?;
        }
        let revoke_approval = is_requested(body, "approval", "revoke")?;
        let phase = match body.get("phase") {
            None => PhaseChange::Keep,
            Some(phase) if phase == "paused" => PhaseChange::Pause,
            Some(phase) if phase == "resume" => PhaseChange::Resume { discard_container: false },
            Some(_) => return Err(bad_request("phase must be 'paused' or 'resume'")),
        };
        let discard_container = match body.get("discardContainer") {
            None => false,
            Some(Value::Bool(discard)) => *discard,
            Some(_) => return Err(bad_request("discardContainer must be a boolean")),
        };
        let phase = match (phase, discard_container) {
            (phase, false) => phase,
            (PhaseChange::Resume { .. }, true) => PhaseChange::Resume { discard_container },
            (PhaseChange::Keep | PhaseChange::Pause, true) => {
                return Err(bad_request("discardContainer requires phase 'resume'"));
            }
        };
        let patch = TaskPatch { phase, revoke_approval, leave_release_candidates };
        patch.check_applies_to(task, tasks)?;
        Ok(patch)
    }

    fn check_applies_to<'a>(&self, task: &Task, tasks: impl IntoIterator<Item = &'a Task>) -> ApiResult<()> {
        if self.leave_release_candidates {
            require_release_candidate(task)?;
        }
        match self.phase {
            PhaseChange::Keep => Ok(()),
            PhaseChange::Pause if task.is_live() => Ok(()),
            PhaseChange::Pause => Err(conflict(format!("Cannot pause a {} task", task.phase))),
            PhaseChange::Resume { discard_container: true } if task.active_container_id.is_none() => {
                Err(conflict("Task has no agent container to discard"))
            }
            PhaseChange::Resume { .. } if !matches!(task.phase, TaskPhase::Failed | TaskPhase::Paused) => {
                Err(conflict(format!("Cannot resume a task in phase '{}'", task.phase)))
            }
            PhaseChange::Resume { .. } => {
                let holder = task.review_request.as_ref().and_then(|linked| {
                    find_live_task_holding_review_request(tasks, &task.repo(), &linked.id, Some(&task.id))
                });
                holder.map_or(Ok(()), |holder| {
                    Err(conflict(format!("Another live task ({}) already holds this PR/MR", holder.id)))
                })
            }
        }
    }

    fn check_still_applies(&self, deps: &Deps, id: &str) -> ApiResult<()> {
        let tasks = deps.store.list();
        let task = tasks.iter().find(|task| task.id == id).ok_or_else(task_not_found)?;
        self.check_applies_to(task, &tasks)
    }
}

async fn parse_config_overrides(app: &App, body: &Value, failure: &str) -> ApiResult<PartialConfigByStep> {
    let Some(config_by_step) = body.get("configByStep") else { return Ok(PartialConfigByStep::new()) };
    let configs = app.deps.agents.load_configurations().await.or_fail(failure)?;
    parse_config_by_step(Some(config_by_step), &configs.names()).map_err(bad_request)
}

async fn update_task(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    JsonBody(body): JsonBody,
) -> ApiResult<Json<Task>> {
    const FAILED: &str = "Failed to update task";
    let deps = &app.deps;
    let tasks = deps.store.list();
    let task = tasks.iter().find(|task| task.id == id).ok_or_else(task_not_found)?;
    let patch = TaskPatch::parse(&body, task, &tasks)?;
    let config_overrides = parse_config_overrides(&app, &body, FAILED).await?;

    patch.check_still_applies(deps, &id)?;
    if patch.revoke_approval && deps.store.get(&id).is_some_and(|task| task.approval.is_some()) {
        withdraw_approval(deps, &id).await.or_fail(FAILED)?;
    }
    if patch.leave_release_candidates {
        patch.check_still_applies(deps, &id)?;
        withdraw_approval(deps, &id).await.or_fail(FAILED)?;
    }

    let now = deps.now();
    deps.store.transact(|book| {
        patch.check_applies_to(book.get(&id).ok_or_else(task_not_found)?, book.iter())?;
        if patch.leave_release_candidates {
            leave_release_candidates(book, &id, now);
        }
        let task = book.edit(&id).ok_or_else(task_not_found)?;
        if patch.leave_release_candidates && task.phase == TaskPhase::WaitingRelease {
            task.phase = TaskPhase::WaitingApproval;
        }
        for (step, config_name) in config_overrides {
            task.config_by_step[step] = config_name;
        }
        if patch.phase == PhaseChange::Pause {
            task.phase = TaskPhase::Paused;
        }
        Ok(())
    })?;
    if let PhaseChange::Resume { discard_container } = patch.phase {
        let resumed = resume_task(deps, &id, discard_container).await;
        if deps.store.get(&id).is_none() {
            return Err(task_not_found());
        }
        resumed.or_fail(FAILED)?;
    }
    deps.store.get(&id).map(Json).ok_or_else(task_not_found)
}

async fn release_now(State(app): State<Arc<App>>, JsonBody(body): JsonBody) -> ApiResult<Json<Vec<Task>>> {
    let deps = &app.deps;
    let repo = parse_repo_fields(&body).map_err(bad_request)?;
    let now = deps.now();
    let released = deps.store.transact(|book| {
        let stack = release_candidate_stack(book.iter(), &repo);
        if stack.iter().any(|task| task.is_releasing()) {
            return Err(conflict("A release is already in progress"));
        }
        let slice: Vec<String> = release_slice(&stack).into_iter().map(|task| task.id.clone()).collect();
        if slice.is_empty() {
            return Err(conflict("No release candidate is ready to release"));
        }
        start_release(book, &slice, now);
        Ok(slice)
    })?;
    Ok(Json(released.iter().filter_map(|id| deps.store.get(id)).collect()))
}

async fn remove_task(deps: &Deps, id: &str) -> anyhow::Result<()> {
    let mut removed_container = None;
    while let Some(task) = deps.store.get(id) {
        if task.active_container_id.is_some() && task.active_container_id != removed_container {
            removed_container = task.active_container_id;
            if let Some(container_id) = &removed_container {
                deps.agents.remove_container_if_present(container_id).await?;
            }
            continue;
        }
        let now = deps.now();
        deps.store.transact(|book| leave_release_candidates(book, id, now));
        deps.store.remove_if(id, |current| {
            current.release_candidate.is_none()
                && (current.active_container_id.is_none() || current.active_container_id == removed_container)
        });
    }
    Ok(())
}

async fn delete_task(State(app): State<Arc<App>>, Path(id): Path<String>) -> ApiResult<StatusCode> {
    app.deps.store.get(&id).ok_or_else(task_not_found)?;
    remove_task(&app.deps, &id).await.or_fail("Failed to delete task")?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_merged_tasks(State(app): State<Arc<App>>, QueryParams(query): QueryParams) -> ApiResult {
    if query.get("phase").and_then(Value::as_str) != Some("merged") {
        return Err(bad_request("phase=merged is required"));
    }
    let merged: Vec<Task> = app.deps.store.list().into_iter().filter(|task| task.phase == TaskPhase::Merged).collect();
    let mut errors = Vec::new();
    for task in &merged {
        if let Err(err) = remove_task(&app.deps, &task.id).await {
            errors.push(json!({ "id": task.id, "error": err.to_string() }));
        }
    }
    if errors.is_empty() {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    eprintln!("Some merged tasks failed to delete: {errors:?}");
    let removed = merged.len() - errors.len();
    Ok((StatusCode::MULTI_STATUS, Json(json!({ "removed": removed, "errors": errors }))).into_response())
}
