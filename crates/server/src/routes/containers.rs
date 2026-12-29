use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::TimeDelta;
use crc_protocol::time::Instant;
use crc_protocol::{
    ConfigSummary, ConfigSummaryFile, ContainerCodeStatus, CreateContainersResponse, InstanceState, InstanceStatus,
    ManagedContainer, PromptError, RepoRef, RepoSource, ResolvedConfigFile, ResolvedEnvironmentConfig,
};
use futures_util::future::join_all;
use futures_util::{Stream, StreamExt, stream};
use http::StatusCode;
use http::header::{CACHE_CONTROL, CONNECTION, CONTENT_TYPE};
use parking_lot::Mutex;
use serde_json::{Value, json};

use super::{ApiError, ApiResult, JsonBody, OrFail, QueryParams, bad_request, conflict, is_falsy, not_found};
use crate::agents::{CreateContainerOptions, LogLines, MetadataServerError};
use crate::app::App;
use crate::tasks::new_task::as_js_string;
use crate::validation::{is_valid_container_id, parse_repo_source, repo_name_error};

const MAX_BULK_PROMPTS: usize = 25;
const CODE_STATUS_CACHE_TTL: TimeDelta = TimeDelta::seconds(30);
const INSTANCE_STATUS_CACHE_TTL: TimeDelta = TimeDelta::seconds(2);

struct StatusCache<T> {
    ttl: TimeDelta,
    entries: Mutex<HashMap<String, (Instant, T)>>,
}

impl<T: Clone> StatusCache<T> {
    fn new(ttl: TimeDelta) -> Self {
        StatusCache { ttl, entries: Mutex::new(HashMap::new()) }
    }

    fn get(&self, id: &str, now: Instant) -> Option<T> {
        self.entries.lock().get(id).filter(|(expires_at, _)| *expires_at > now).map(|(_, status)| status.clone())
    }

    fn put(&self, id: &str, status: T, now: Instant) {
        let mut entries = self.entries.lock();
        entries.retain(|_, (expires_at, _)| *expires_at > now);
        entries.insert(id.to_string(), (now + self.ttl, status));
    }
}

struct ContainerRoutes {
    app: Arc<App>,
    code_statuses: StatusCache<ContainerCodeStatus>,
    instance_statuses: StatusCache<InstanceStatus>,
}

type Routes = State<Arc<ContainerRoutes>>;

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/api/containers", get(list_containers).post(create_container).delete(remove_containers))
        .route("/api/containers/many", post(create_containers))
        .route("/api/containers/{id}", get(get_container).delete(remove_container))
        .route("/api/containers/{id}/logs", get(stream_logs))
        .route("/api/containers/{id}/code-status", get(get_code_status))
        .route("/api/containers/{id}/instance-status", get(get_instance_status))
        .route("/api/configs", get(list_configs))
        .route("/api/build-info", get(get_build_info))
        .with_state(Arc::new(ContainerRoutes {
            app,
            code_statuses: StatusCache::new(CODE_STATUS_CACHE_TTL),
            instance_statuses: StatusCache::new(INSTANCE_STATUS_CACHE_TTL),
        }))
}

fn require_container_id(id: &str) -> ApiResult<()> {
    if is_valid_container_id(id) { Ok(()) } else { Err(bad_request("Invalid container ID")) }
}

async fn find_container(app: &App, id: &str) -> ApiResult<ManagedContainer> {
    require_container_id(id)?;
    let found = app.deps.agents.get_container(id).await.unwrap_or_else(|err| {
        eprintln!("Could not inspect container {id}, reporting it as not found: {err:?}");
        None
    });
    found.ok_or_else(|| not_found("Container not found"))
}

async fn find_running_container(app: &App, id: &str) -> ApiResult<ManagedContainer> {
    let container = find_container(app, id).await?;
    if container.status != "running" {
        return Err(conflict("Container is not running"));
    }
    Ok(container)
}

fn metadata_failure(err: anyhow::Error, error: &str) -> ApiError {
    if err.is::<MetadataServerError>() {
        return ApiError(StatusCode::BAD_GATEWAY, "Container metadata server returned an error".to_string());
    }
    eprintln!("{error}: {err:?}");
    ApiError(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}

async fn list_containers(State(routes): Routes) -> ApiResult<Json<Vec<ManagedContainer>>> {
    routes.app.host.list_containers().await.or_fail("Failed to list containers").map(Json)
}

async fn get_container(State(routes): Routes, Path(id): Path<String>) -> ApiResult<Json<ManagedContainer>> {
    find_container(&routes.app, &id).await.map(Json)
}

fn parse_target(body: &Value) -> ApiResult<RepoRef> {
    let repo_source = match body.get("repoSource") {
        None => RepoSource::Github,
        Some(source) => source
            .as_str()
            .and_then(parse_repo_source)
            .ok_or_else(|| bad_request("repoSource must be 'github' or 'gitlab'"))?,
    };
    let repo_full_name = as_js_string(body.get("repoFullName"));
    match repo_name_error(&repo_full_name, repo_source) {
        Some(error) => Err(bad_request(error)),
        None => Ok(RepoRef { repo_source, repo_full_name }),
    }
}

fn find_config<'a>(configs: &'a ResolvedConfigFile, body: &Value) -> ApiResult<&'a ResolvedEnvironmentConfig> {
    let name = body.get("configName");
    name.and_then(Value::as_str)
        .and_then(|name| configs.find(name))
        .ok_or_else(|| bad_request(format!("Configuration '{}' not found", as_js_string(name))))
}

async fn create_container(State(routes): Routes, JsonBody(body): JsonBody) -> ApiResult {
    const FAILED: &str = "Failed to create container";
    if is_falsy(body.get("configName")) || is_falsy(body.get("repoFullName")) {
        return Err(bad_request("configName and repoFullName are required"));
    }
    let repo = parse_target(&body)?;
    let initial_prompt = match body.get("initialPrompt") {
        None => None,
        Some(Value::String(prompt)) => Some(prompt.clone()),
        Some(_) => return Err(bad_request("initialPrompt must be a string")),
    };

    let agents = &routes.app.deps.agents;
    let configs = agents.load_configurations().await.or_fail(FAILED)?;
    let config = find_config(&configs, &body)?;
    let options = CreateContainerOptions { initial_prompt, pull_image: true, task: None };
    let container = agents.create_container(&configs, config, &repo, options).await.or_fail(FAILED)?;
    Ok((StatusCode::CREATED, Json(container)).into_response())
}

fn parse_prompts(prompts: &[Value]) -> ApiResult<Vec<String>> {
    let parsed: Option<Vec<String>> = prompts
        .iter()
        .map(|prompt| prompt.as_str().filter(|text| !text.trim().is_empty()).map(str::to_string))
        .collect();
    let parsed = parsed
        .filter(|prompts| !prompts.is_empty())
        .ok_or_else(|| bad_request("prompts must contain at least one non-empty string"))?;
    if parsed.len() > MAX_BULK_PROMPTS {
        return Err(bad_request(format!("Cannot create more than {MAX_BULK_PROMPTS} containers at once")));
    }
    Ok(parsed)
}

async fn create_containers(State(routes): Routes, JsonBody(body): JsonBody) -> ApiResult {
    let prompts = body.get("prompts").and_then(Value::as_array);
    let (false, false, Some(prompts)) = (is_falsy(body.get("configName")), is_falsy(body.get("repoFullName")), prompts)
    else {
        return Err(bad_request("configName, repoFullName, and prompts are required"));
    };
    let repo = parse_target(&body)?;
    let prompts = parse_prompts(prompts)?;

    let agents = &routes.app.deps.agents;
    let configs = agents.load_configurations().await.or_fail("Failed to create containers")?;
    let config = find_config(&configs, &body)?;
    if let Err(err) = routes.app.host.pull_latest_image().await {
        eprintln!("Failed to pull latest image, using locally available image: {err:?}");
    }

    let mut response = CreateContainersResponse { containers: Vec::new(), errors: Vec::new() };
    for prompt in prompts {
        let options = CreateContainerOptions { initial_prompt: Some(prompt.clone()), pull_image: false, task: None };
        match agents.create_container(&configs, config, &repo, options).await {
            Ok(container) => response.containers.push(container),
            Err(err) => response.errors.push(PromptError { prompt, error: err.to_string() }),
        }
    }
    let status = if response.errors.is_empty() { StatusCode::CREATED } else { StatusCode::MULTI_STATUS };
    Ok((status, Json(response)).into_response())
}

impl ContainerRoutes {
    async fn instance_status(&self, container: &ManagedContainer) -> anyhow::Result<InstanceStatus> {
        let deps = &self.app.deps;
        if let Some(cached) = self.instance_statuses.get(&container.id, deps.now()) {
            return Ok(cached);
        }
        let status = deps.agents.fetch_instance_status(&container.name).await?;
        self.instance_statuses.put(&container.id, status.clone(), deps.now());
        Ok(status)
    }

    async fn is_finished(&self, container: &ManagedContainer) -> bool {
        if container.status != "running" {
            return false;
        }
        match self.instance_status(container).await {
            Ok(status) => status.state == InstanceState::Finished,
            Err(err) => {
                eprintln!("Could not fetch instance status for container {}: {err:?}", container.name);
                false
            }
        }
    }

    async fn finished_containers(&self, containers: Vec<ManagedContainer>) -> Vec<ManagedContainer> {
        let held_by_tasks: HashSet<String> =
            self.app.deps.store.list().into_iter().filter_map(|task| task.active_container_id).collect();
        let candidates = containers.into_iter().filter(|container| !held_by_tasks.contains(&container.id));
        let checked =
            candidates.map(|container| async move { self.is_finished(&container).await.then_some(container) });
        join_all(checked).await.into_iter().flatten().collect()
    }
}

async fn remove_containers(State(routes): Routes, QueryParams(query): QueryParams) -> ApiResult {
    let only_finished = match query.get("scope") {
        None => false,
        Some(scope) if scope == "all" => false,
        Some(scope) if scope == "finished" => true,
        Some(_) => return Err(bad_request("scope must be 'all' or 'finished'")),
    };
    let containers = routes.app.host.list_containers().await.or_fail("Failed to remove all containers")?;
    let targets = if only_finished { routes.finished_containers(containers).await } else { containers };

    let agents = &routes.app.deps.agents;
    let removals = targets.iter().map(|container| async {
        let failure = agents.remove_container(&container.id).await.err()?;
        Some(json!({ "id": container.id, "error": failure.to_string() }))
    });
    let errors: Vec<Value> = join_all(removals).await.into_iter().flatten().collect();
    if errors.is_empty() {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    eprintln!("Some containers failed to remove: {errors:?}");
    let removed = targets.len() - errors.len();
    Ok((StatusCode::MULTI_STATUS, Json(json!({ "removed": removed, "errors": errors }))).into_response())
}

async fn remove_container(State(routes): Routes, Path(id): Path<String>) -> ApiResult<StatusCode> {
    require_container_id(&id)?;
    routes.app.deps.agents.remove_container(&id).await.or_fail("Failed to remove container")?;
    Ok(StatusCode::NO_CONTENT)
}

fn log_events(lines: LogLines) -> impl Stream<Item = Result<Bytes, Infallible>> {
    stream::unfold(Some(lines), |open| async {
        let mut lines = open?;
        match lines.next().await {
            Some(Ok(batch)) => {
                let events: String = batch.iter().map(|line| format!("data: {}\n\n", json!({ "log": line }))).collect();
                Some((Ok(Bytes::from(events)), Some(lines)))
            }
            Some(Err(err)) => {
                eprintln!("Container log stream failed: {err:?}");
                None
            }
            None => Some((Ok(Bytes::from_static(b"event: end\ndata: {}\n\n")), None)),
        }
    })
}

async fn stream_logs(State(routes): Routes, Path(id): Path<String>) -> ApiResult {
    require_container_id(&id)?;
    let lines = routes.app.host.open_log_lines(&id).await.or_fail("Failed to stream logs")?;
    let headers = [(CONTENT_TYPE, "text/event-stream"), (CACHE_CONTROL, "no-cache"), (CONNECTION, "keep-alive")];
    Ok((headers, Body::from_stream(log_events(lines))).into_response())
}

async fn get_code_status(State(routes): Routes, Path(id): Path<String>) -> ApiResult<Json<ContainerCodeStatus>> {
    let deps = &routes.app.deps;
    let container = find_running_container(&routes.app, &id).await?;
    if let Some(cached) = routes.code_statuses.get(&id, deps.now()) {
        return Ok(Json(cached));
    }
    let status = deps
        .agents
        .fetch_code_status(&container.name)
        .await
        .map_err(|err| metadata_failure(err, "Failed to fetch container code status"))?;
    routes.code_statuses.put(&id, status.clone(), deps.now());
    Ok(Json(status))
}

async fn get_instance_status(State(routes): Routes, Path(id): Path<String>) -> ApiResult<Json<InstanceStatus>> {
    let container = find_running_container(&routes.app, &id).await?;
    let status = routes
        .instance_status(&container)
        .await
        .map_err(|err| metadata_failure(err, "Failed to fetch container instance status"))?;
    Ok(Json(status))
}

async fn list_configs(State(routes): Routes) -> ApiResult<Json<ConfigSummaryFile>> {
    let configs = routes.app.deps.agents.load_configurations().await.or_fail("Failed to load configurations")?;
    let configurations = configs
        .configurations
        .iter()
        .map(|config| ConfigSummary { name: config.name.clone(), agent: config.agent.kind() })
        .collect();
    Ok(Json(ConfigSummaryFile { configurations }))
}

async fn get_build_info(State(routes): Routes) -> Response {
    Json(json!({ "buildId": routes.app.build_id })).into_response()
}
