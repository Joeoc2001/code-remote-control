use std::collections::HashMap;
use std::fmt::Display;

use crc_protocol::{
    ApprovalRequest, AttachTaskRequest, AttachableReviewRequest, ConfigSummary, ConfigSummaryFile, ConfigTemplate,
    ContainerCodeStatus, ContainerStatuses, CreateContainerRequest, CreateContainersRequest, CreateContainersResponse,
    CreateQuickPromptRequest, CreateTaskFromTextRequest, CreateTasksRequest, CreateTasksResponse, InstanceStatus,
    ManagedContainer, PhaseRequest, QuickPrompt, QuickPromptPatch, ReleaseCandidateRequest, RemovalErrors, RepoRef,
    RepoReviewRequest, RepoSource, RepoWorkItem, SaveConfigTemplateRequest, Task, TaskConfigChoice, TaskPatch,
    WatchRepoRequest, WatchedRepo, WatchedRepoPatch,
};
use gloo_net::http::{Method, Request, RequestBuilder, Response};
use js_sys::encode_uri_component;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use web_sys::AbortSignal;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiError {
    pub message: String,
    pub unanswered: bool,
    pub not_found: bool,
}

impl ApiError {
    fn new(message: impl Into<String>) -> Self {
        ApiError { message: message.into(), unanswered: false, not_found: false }
    }
}

impl Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<gloo_net::Error> for ApiError {
    fn from(error: gloo_net::Error) -> Self {
        match error {
            gloo_net::Error::JsError(thrown) => ApiError { unanswered: true, ..ApiError::new(thrown.message) },
            other => ApiError::new(other.to_string()),
        }
    }
}

pub type Result<T> = std::result::Result<T, ApiError>;

const READ_TIMEOUT_MS: u32 = 10_000;
const FORGE_READ_TIMEOUT_MS: u32 = 60_000;
const WRITE_TIMEOUT_MS: u32 = 300_000;

const MULTI_STATUS: u16 = 207;
const NOT_FOUND: u16 = 404;
const CONFLICT: u16 = 409;

#[derive(Deserialize)]
struct ErrorBody {
    error: String,
}

fn request(method: Method, path: &str, timeout_ms: u32) -> RequestBuilder {
    let deadline = AbortSignal::timeout_with_u32(timeout_ms);
    RequestBuilder::new(&format!("/api{path}")).method(method).abort_signal(Some(&deadline))
}

async fn answered(response: Response) -> Result<Response> {
    if response.ok() {
        return Ok(response);
    }
    let status = response.status();
    let message = match response.json::<ErrorBody>().await {
        Ok(body) => body.error,
        Err(gloo_net::Error::SerdeError(_)) => format!("The server answered with status {status}"),
        Err(error) => return Err(error.into()),
    };
    Err(ApiError { not_found: status == NOT_FOUND, ..ApiError::new(message) })
}

async fn exchange<R>(request: Request, read: impl AsyncFnOnce(Response) -> Result<R>) -> Result<R> {
    let kept_so_webkit_can_abort_the_body = web_sys::Request::from(request);
    let response = Request::from(Clone::clone(&kept_so_webkit_can_abort_the_body)).send().await?;
    let result = read(response).await;
    drop(kept_so_webkit_can_abort_the_body);
    result
}

async fn answered_json<T: DeserializeOwned>(response: Response) -> Result<T> {
    Ok(answered(response).await?.json().await?)
}

async fn get<T: DeserializeOwned>(path: &str) -> Result<T> {
    exchange(request(Method::GET, path, READ_TIMEOUT_MS).build()?, answered_json).await
}

async fn get_from_forge<T: DeserializeOwned>(path: &str) -> Result<T> {
    exchange(request(Method::GET, path, FORGE_READ_TIMEOUT_MS).build()?, answered_json).await
}

async fn get_items<T: DeserializeOwned>(path: &str, repo: &RepoRef) -> Result<Vec<T>> {
    let request = request(Method::GET, path, FORGE_READ_TIMEOUT_MS).query(repo_query(repo)).build()?;
    let list: Items<T> = exchange(request, answered_json).await?;
    Ok(list.items)
}

async fn send<T: DeserializeOwned>(method: Method, path: &str, body: &impl Serialize) -> Result<T> {
    exchange(request(method, path, WRITE_TIMEOUT_MS).json(body)?, answered_json).await
}

async fn delete(path: &str) -> Result<()> {
    let request = request(Method::DELETE, path, WRITE_TIMEOUT_MS).build()?;
    exchange(request, async |response| answered(response).await.map(drop)).await
}

async fn delete_many(path: &str, filter: Option<(&str, &str)>, what: &str) -> Result<()> {
    let request = request(Method::DELETE, path, WRITE_TIMEOUT_MS).query(filter).build()?;
    exchange(request, async |response| {
        let response = answered(response).await?;
        if response.status() != MULTI_STATUS {
            return Ok(());
        }
        let RemovalErrors { errors, .. } = response.json().await?;
        let listed: Vec<String> = errors.iter().map(|failed| format!("{}: {}", failed.id, failed.error)).collect();
        Err(ApiError::new(format!("Failed to delete {} {what}: {}", errors.len(), listed.join("; "))))
    })
    .await
}

fn encoded(segment: &str) -> String {
    encode_uri_component(segment).into()
}

fn repo_query(repo: &RepoRef) -> [(&'static str, &str); 2] {
    [("repoFullName", &repo.repo_full_name), ("repoSource", repo.repo_source.into_str())]
}

#[derive(Deserialize)]
struct Items<T> {
    items: Vec<T>,
}

pub async fn fetch_containers() -> Result<Vec<ManagedContainer>> {
    get("/containers").await
}

pub async fn fetch_container_statuses() -> Result<HashMap<String, ContainerStatuses>> {
    get("/containers/statuses").await
}

pub async fn fetch_container(id: &str) -> Result<ManagedContainer> {
    get(&format!("/containers/{id}")).await
}

pub async fn create_container(config_name: String, repo: RepoRef) -> Result<ManagedContainer> {
    let request = CreateContainerRequest { repo, config_name, initial_prompt: None };
    send(Method::POST, "/containers", &request).await
}

pub async fn create_containers(
    config_name: String,
    repo: RepoRef,
    prompts: Vec<String>,
) -> Result<CreateContainersResponse> {
    let request = CreateContainersRequest { repo, config_name, prompts };
    send(Method::POST, "/containers/many", &request).await
}

pub async fn delete_container(id: &str) -> Result<()> {
    delete(&format!("/containers/{id}")).await
}

pub async fn delete_all_containers() -> Result<()> {
    delete_many("/containers", None, "containers").await
}

pub async fn delete_finished_containers() -> Result<()> {
    delete_many("/containers", Some(("scope", "finished")), "finished containers").await
}

pub async fn delete_merged_tasks() -> Result<()> {
    delete_many("/tasks", Some(("phase", "merged")), "merged tasks").await
}

pub async fn fetch_configs() -> Result<Vec<ConfigSummary>> {
    let file: ConfigSummaryFile = get("/configs").await?;
    Ok(file.configurations)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListedRepo {
    full_name: String,
    description: Option<String>,
}

#[derive(Deserialize)]
struct GitHubRepos {
    repos: Vec<ListedRepo>,
}

#[derive(Deserialize)]
struct GitLabRepos {
    repos: Vec<ListedRepo>,
    configured: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoEntry {
    pub repo: RepoRef,
    pub description: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoList {
    pub entries: Vec<RepoEntry>,
    pub gitlab_configured: bool,
}

pub async fn fetch_repos() -> Result<RepoList> {
    let (github, gitlab) = futures::try_join!(
        get_from_forge::<GitHubRepos>("/github/repos"),
        get_from_forge::<GitLabRepos>("/gitlab/repos"),
    )?;
    let entries = |source: RepoSource, repos: Vec<ListedRepo>| {
        repos.into_iter().map(move |listed| RepoEntry {
            repo: RepoRef { repo_source: source, repo_full_name: listed.full_name },
            description: listed.description,
        })
    };
    Ok(RepoList {
        entries: entries(RepoSource::Github, github.repos).chain(entries(RepoSource::Gitlab, gitlab.repos)).collect(),
        gitlab_configured: gitlab.configured,
    })
}

pub async fn fetch_repo_work_items(repo: &RepoRef) -> Result<Vec<RepoWorkItem>> {
    get_items("/repo-work-items", repo).await
}

pub async fn fetch_repo_review_requests(repo: &RepoRef) -> Result<Vec<RepoReviewRequest>> {
    get_items("/repo-review-requests", repo).await
}

pub async fn fetch_attachable_review_requests(repo: &RepoRef) -> Result<Vec<AttachableReviewRequest>> {
    get_items("/attachable-review-requests", repo).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BuildInfo {
    build_id: String,
}

pub async fn fetch_build_id() -> Result<String> {
    let info: BuildInfo = get("/build-info").await?;
    Ok(info.build_id)
}

pub async fn fetch_container_code_status(id: String) -> Result<ContainerCodeStatus> {
    get(&format!("/containers/{id}/code-status")).await
}

pub async fn fetch_container_instance_status(id: String) -> Result<InstanceStatus> {
    get(&format!("/containers/{id}/instance-status")).await
}

pub async fn fetch_tasks() -> Result<Vec<Task>> {
    get("/tasks").await
}

pub async fn fetch_task(id: &str) -> Result<Task> {
    get(&format!("/tasks/{id}")).await
}

pub async fn create_tasks(
    repo: RepoRef,
    work_item_ids: Vec<String>,
    config: TaskConfigChoice,
) -> Result<CreateTasksResponse> {
    let request =
        request(Method::POST, "/tasks", WRITE_TIMEOUT_MS).json(&CreateTasksRequest { repo, work_item_ids, config })?;
    exchange(request, async |response| {
        if response.status() == CONFLICT { Ok(response.json().await?) } else { answered_json(response).await }
    })
    .await
}

pub async fn create_task_from_text(repo: RepoRef, text: String, config: TaskConfigChoice) -> Result<Task> {
    send(Method::POST, "/tasks/from-text", &CreateTaskFromTextRequest { repo, text, config }).await
}

pub async fn create_task_from_review_request(
    repo: RepoRef,
    review_request_id: String,
    work_item_id: String,
    config: TaskConfigChoice,
) -> Result<Task> {
    let request = AttachTaskRequest { repo, review_request_id, work_item_id, config };
    send(Method::POST, "/tasks/from-review-request", &request).await
}

pub async fn fetch_quick_prompts(repo: &RepoRef) -> Result<Vec<QuickPrompt>> {
    let request = request(Method::GET, "/quick-prompts", READ_TIMEOUT_MS).query(repo_query(repo)).build()?;
    exchange(request, answered_json).await
}

pub async fn fetch_all_quick_prompts() -> Result<Vec<QuickPrompt>> {
    get("/quick-prompts").await
}

pub async fn create_quick_prompt(repo: RepoRef, text: String) -> Result<QuickPrompt> {
    send(Method::POST, "/quick-prompts", &CreateQuickPromptRequest { repo, text }).await
}

pub async fn update_quick_prompt(id: &str, patch: QuickPromptPatch) -> Result<QuickPrompt> {
    send(Method::PATCH, &format!("/quick-prompts/{}", encoded(id)), &patch).await
}

pub async fn launch_quick_prompt(id: &str, config: TaskConfigChoice) -> Result<Task> {
    send(Method::POST, &format!("/quick-prompts/{}/tasks", encoded(id)), &config).await
}

pub async fn delete_quick_prompt(id: &str) -> Result<()> {
    delete(&format!("/quick-prompts/{}", encoded(id))).await
}

pub async fn fetch_config_templates() -> Result<Vec<ConfigTemplate>> {
    get("/config-templates").await
}

pub async fn create_config_template(request: SaveConfigTemplateRequest) -> Result<ConfigTemplate> {
    send(Method::POST, "/config-templates", &request).await
}

pub async fn update_config_template(id: &str, request: SaveConfigTemplateRequest) -> Result<ConfigTemplate> {
    send(Method::PUT, &format!("/config-templates/{}", encoded(id)), &request).await
}

pub async fn delete_config_template(id: &str) -> Result<()> {
    delete(&format!("/config-templates/{}", encoded(id))).await
}

pub async fn fetch_watched_repos() -> Result<Vec<WatchedRepo>> {
    get("/watched-repos").await
}

pub async fn create_watched_repo(repo: RepoRef, config: TaskConfigChoice) -> Result<WatchedRepo> {
    send(Method::POST, "/watched-repos", &WatchRepoRequest { repo, config }).await
}

pub async fn update_watched_repo(id: &str, patch: WatchedRepoPatch) -> Result<WatchedRepo> {
    send(Method::PATCH, &format!("/watched-repos/{}", encoded(id)), &patch).await
}

pub async fn delete_watched_repo(id: &str) -> Result<()> {
    delete(&format!("/watched-repos/{}", encoded(id))).await
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskChange {
    Pause,
    Resume,
    DiscardAndResume,
    RevokeApproval,
    RemoveFromRelease,
}

pub async fn update_task(id: &str, change: TaskChange) -> Result<Task> {
    let patch = match change {
        TaskChange::Pause => TaskPatch { phase: Some(PhaseRequest::Paused), ..TaskPatch::default() },
        TaskChange::Resume => TaskPatch { phase: Some(PhaseRequest::Resume), ..TaskPatch::default() },
        TaskChange::DiscardAndResume => {
            TaskPatch { phase: Some(PhaseRequest::Resume), discard_container: Some(true), ..TaskPatch::default() }
        }
        TaskChange::RevokeApproval => TaskPatch { approval: Some(ApprovalRequest::Revoke), ..TaskPatch::default() },
        TaskChange::RemoveFromRelease => {
            TaskPatch { release_candidate: Some(ReleaseCandidateRequest::Remove), ..TaskPatch::default() }
        }
    };
    send(Method::PATCH, &format!("/tasks/{id}"), &patch).await
}

pub async fn release_candidates_now(repo: &RepoRef) -> Result<Vec<Task>> {
    send(Method::POST, "/release-candidates/release", repo).await
}

pub async fn delete_task(id: &str) -> Result<()> {
    delete(&format!("/tasks/{id}")).await
}

#[derive(Deserialize)]
struct AttemptLog {
    log: String,
}

pub async fn fetch_task_attempt_log(id: &str, attempt_index: usize) -> Result<String> {
    let captured: AttemptLog = get(&format!("/tasks/{id}/attempts/{attempt_index}/log")).await?;
    Ok(captured.log)
}
