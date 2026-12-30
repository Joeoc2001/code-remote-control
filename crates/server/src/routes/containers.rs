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
    ConfigSummary, ConfigSummaryFile, ContainerCodeStatus, ContainerStatuses, CreateContainerRequest,
    CreateContainersRequest, CreateContainersResponse, InstanceState, InstanceStatus, ManagedContainer, PromptError,
    RemovalError, ResolvedConfigFile, ResolvedEnvironmentConfig,
};
use futures_util::future::{join, join_all};
use futures_util::{Stream, StreamExt, stream};
use http::StatusCode;
use http::header::{CACHE_CONTROL, CONNECTION, CONTENT_TYPE};
use parking_lot::Mutex;
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::json;

use super::{
    ApiError, ApiResult, JsonBody, OrFail, QueryParams, bad_request, check_batch, check_repo, conflict, not_found,
    removal_reply,
};
use crate::agents::{CreateContainerOptions, LogLines, MetadataServerError};
use crate::app::App;
use crate::validation::is_valid_container_id;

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
        .route("/api/containers/statuses", get(get_statuses))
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

fn find_config<'a>(configs: &'a ResolvedConfigFile, name: &str) -> ApiResult<&'a ResolvedEnvironmentConfig> {
    configs.find(name).ok_or_else(|| bad_request(format!("Configuration '{name}' not found")))
}

async fn create_container(State(routes): Routes, JsonBody(request): JsonBody<CreateContainerRequest>) -> ApiResult {
    const FAILED: &str = "Failed to create container";
    let CreateContainerRequest { repo, config_name, initial_prompt } = request;
    check_repo(&repo)?;

    let agents = &routes.app.deps.agents;
    let configs = agents.load_configurations().await.or_fail(FAILED)?;
    let config = find_config(&configs, &config_name)?;
    let options = CreateContainerOptions { initial_prompt, pull_image: true, task: None };
    let container = agents.create_container(&configs, config, &repo, options).await.or_fail(FAILED)?;
    Ok((StatusCode::CREATED, Json(container)).into_response())
}

async fn create_containers(State(routes): Routes, JsonBody(request): JsonBody<CreateContainersRequest>) -> ApiResult {
    let CreateContainersRequest { repo, config_name, prompts } = request;
    check_repo(&repo)?;
    check_batch("prompts", &prompts, "containers")?;

    let agents = &routes.app.deps.agents;
    let configs = agents.load_configurations().await.or_fail("Failed to create containers")?;
    let config = find_config(&configs, &config_name)?;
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

fn or_log<T>(container: &ManagedContainer, fetched: anyhow::Result<T>) -> Option<T> {
    fetched.inspect_err(|err| eprintln!("Could not fetch a status of container {}: {err:?}", container.name)).ok()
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

    async fn code_status(&self, container: &ManagedContainer) -> anyhow::Result<ContainerCodeStatus> {
        let deps = &self.app.deps;
        if let Some(cached) = self.code_statuses.get(&container.id, deps.now()) {
            return Ok(cached);
        }
        let status = deps.agents.fetch_code_status(&container.name).await?;
        self.code_statuses.put(&container.id, status.clone(), deps.now());
        Ok(status)
    }

    async fn is_finished(&self, container: &ManagedContainer) -> bool {
        container.status == "running"
            && or_log(container, self.instance_status(container).await)
                .is_some_and(|status| status.state == InstanceState::Finished)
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

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum RemovalScope {
    #[default]
    All,
    Finished,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemovalQuery {
    #[serde(default)]
    scope: RemovalScope,
    #[serde(default, rename = "access_token")]
    _access_token: IgnoredAny,
}

async fn remove_containers(State(routes): Routes, QueryParams(query): QueryParams<RemovalQuery>) -> ApiResult {
    let containers = routes.app.host.list_containers().await.or_fail("Failed to remove all containers")?;
    let targets = match query.scope {
        RemovalScope::All => containers,
        RemovalScope::Finished => routes.finished_containers(containers).await,
    };

    let agents = &routes.app.deps.agents;
    let removals = targets.iter().map(|container| async {
        let failure = agents.remove_container(&container.id).await.err()?;
        Some(RemovalError { id: container.id.clone(), error: failure.to_string() })
    });
    let errors = join_all(removals).await.into_iter().flatten().collect();
    Ok(removal_reply(targets.len(), errors))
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

async fn get_statuses(State(routes): Routes) -> ApiResult<Json<HashMap<String, ContainerStatuses>>> {
    let containers = routes.app.host.list_containers().await.or_fail("Failed to fetch container statuses")?;
    let running = containers.into_iter().filter(|container| container.status == "running");
    let fetched = running.map(|container| async {
        let (instance_status, code_status) =
            join(routes.instance_status(&container), routes.code_status(&container)).await;
        let statuses = ContainerStatuses {
            instance_status: or_log(&container, instance_status),
            code_status: or_log(&container, code_status),
        };
        (container.id, statuses)
    });
    Ok(Json(join_all(fetched).await.into_iter().collect()))
}

async fn get_code_status(State(routes): Routes, Path(id): Path<String>) -> ApiResult<Json<ContainerCodeStatus>> {
    let container = find_running_container(&routes.app, &id).await?;
    let status = routes
        .code_status(&container)
        .await
        .map_err(|err| metadata_failure(err, "Failed to fetch container code status"))?;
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
