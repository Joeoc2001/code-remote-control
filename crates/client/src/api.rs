use std::fmt::Display;

use crc_protocol::{
    AttachableReviewRequest, ConfigSummary, ConfigSummaryFile, ConfigTemplate, ContainerCodeStatus,
    CreateContainerRequest, CreateContainersRequest, CreateContainersResponse, CreateTasksResponse, InstanceStatus,
    ManagedContainer, QuickPrompt, RepoRef, RepoReviewRequest, RepoSource, RepoWorkItem, SaveConfigTemplateRequest,
    Task, TaskConfigChoice, WatchedRepo,
};
use js_sys::{JsString, encode_uri_component};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{AbortSignal, Headers, RequestInit, Response, UrlSearchParams};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiError {
    name: String,
    pub message: String,
    pub unanswered: bool,
    pub not_found: bool,
}

impl ApiError {
    fn new(message: impl Into<String>) -> Self {
        ApiError { name: "Error".to_owned(), message: message.into(), unanswered: false, not_found: false }
    }
}

impl Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.name, self.message)
    }
}

impl From<JsValue> for ApiError {
    fn from(thrown: JsValue) -> Self {
        match thrown.dyn_into::<js_sys::Error>() {
            Ok(error) => {
                ApiError { name: error.name().into(), unanswered: true, ..ApiError::new(String::from(error.message())) }
            }
            Err(value) => ApiError { unanswered: true, ..ApiError::new(String::from(JsString::from(value))) },
        }
    }
}

impl From<serde_json::Error> for ApiError {
    fn from(error: serde_json::Error) -> Self {
        ApiError { name: "SyntaxError".to_owned(), ..ApiError::new(error.to_string()) }
    }
}

pub type Result<T> = std::result::Result<T, ApiError>;

const READ_TIMEOUT_MS: u32 = 10_000;
const FORGE_READ_TIMEOUT_MS: u32 = 60_000;
const WRITE_TIMEOUT_MS: u32 = 300_000;

const MULTI_STATUS: u16 = 207;
const NOT_FOUND: u16 = 404;
const CONFLICT: u16 = 409;

struct Reply {
    status: u16,
    ok: bool,
    body: String,
}

#[derive(Deserialize)]
struct ErrorBody {
    error: Option<String>,
}

impl Reply {
    fn json<T: DeserializeOwned>(&self) -> Result<T> {
        Ok(serde_json::from_str(&self.body)?)
    }

    fn or_fail(self, message: &str) -> Result<Self> {
        if self.ok { Ok(self) } else { Err(ApiError { not_found: self.status == NOT_FOUND, ..ApiError::new(message) }) }
    }

    fn server_error(&self, fallback: &str) -> ApiError {
        let reported = serde_json::from_str::<ErrorBody>(&self.body).ok().and_then(|body| body.error);
        ApiError {
            not_found: self.status == NOT_FOUND,
            ..ApiError::new(reported.unwrap_or_else(|| fallback.to_owned()))
        }
    }

    fn or_server_error(self, fallback: &str) -> Result<Self> {
        if self.ok { Ok(self) } else { Err(self.server_error(fallback)) }
    }
}

async fn request(method: &str, path: &str, body: Option<String>, timeout_ms: u32) -> Result<Reply> {
    let init = RequestInit::new();
    init.set_method(method);
    init.set_signal(Some(&AbortSignal::timeout_with_u32(timeout_ms)));
    if let Some(body) = body {
        let headers = Headers::new()?;
        headers.set("Content-Type", "application/json")?;
        init.set_headers(&headers);
        init.set_body(&body.into());
    }
    let window = web_sys::window().expect("the client runs in a browser window");
    let response: Response =
        JsFuture::from(window.fetch_with_str_and_init(&format!("/api{path}"), &init)).await?.unchecked_into();
    let body = JsFuture::from(response.text()?).await?;
    Ok(Reply { status: response.status(), ok: response.ok(), body: body.as_string().unwrap_or_default() })
}

async fn get(path: &str) -> Result<Reply> {
    request("GET", path, None, READ_TIMEOUT_MS).await
}

async fn get_from_forge(path: &str) -> Result<Reply> {
    request("GET", path, None, FORGE_READ_TIMEOUT_MS).await
}

async fn delete(path: &str) -> Result<Reply> {
    request("DELETE", path, None, WRITE_TIMEOUT_MS).await
}

async fn send(method: &str, path: &str, body: &impl Serialize) -> Result<Reply> {
    request(method, path, Some(serde_json::to_string(body)?), WRITE_TIMEOUT_MS).await
}

fn encoded(segment: &str) -> String {
    encode_uri_component(segment).into()
}

fn repo_query(repo: &RepoRef) -> String {
    let params = UrlSearchParams::new().expect("an empty query is valid");
    params.append("repoFullName", &repo.repo_full_name);
    params.append("repoSource", repo.repo_source.as_str());
    params.to_string().into()
}

#[derive(Deserialize)]
struct Items<T> {
    items: Vec<T>,
}

pub async fn fetch_containers() -> Result<Vec<ManagedContainer>> {
    get("/containers").await?.or_fail("Failed to fetch containers")?.json()
}

pub async fn fetch_container(id: &str) -> Result<ManagedContainer> {
    get(&format!("/containers/{id}")).await?.or_fail("Failed to fetch container")?.json()
}

pub async fn create_container(config_name: String, repo: RepoRef) -> Result<ManagedContainer> {
    let request = CreateContainerRequest {
        config_name,
        repo_full_name: repo.repo_full_name,
        repo_source: repo.repo_source,
        initial_prompt: None,
    };
    send("POST", "/containers", &request).await?.or_fail("Failed to create container")?.json()
}

pub async fn create_containers(
    config_name: String,
    repo: RepoRef,
    prompts: Vec<String>,
) -> Result<CreateContainersResponse> {
    let request = CreateContainersRequest {
        config_name,
        repo_full_name: repo.repo_full_name,
        repo_source: repo.repo_source,
        prompts,
    };
    send("POST", "/containers/many", &request).await?.or_fail("Failed to create containers")?.json()
}

pub async fn delete_container(id: &str) -> Result<()> {
    delete(&format!("/containers/{id}")).await?.or_fail("Failed to delete container").map(drop)
}

#[derive(Deserialize)]
struct BulkDeleteErrors {
    errors: Vec<BulkDeleteError>,
}

#[derive(Deserialize)]
struct BulkDeleteError {
    id: String,
    error: String,
}

fn bulk_delete_result(reply: Reply, what: &str) -> Result<()> {
    match reply.status {
        204 => Ok(()),
        MULTI_STATUS => {
            let BulkDeleteErrors { errors } = reply.json()?;
            let listed: Vec<String> = errors.iter().map(|failed| format!("{}: {}", failed.id, failed.error)).collect();
            Err(ApiError::new(format!("Failed to delete {} {what}: {}", errors.len(), listed.join("; "))))
        }
        _ => Err(ApiError::new(format!("Failed to delete {what}"))),
    }
}

pub async fn delete_all_containers() -> Result<()> {
    bulk_delete_result(delete("/containers").await?, "containers")
}

pub async fn delete_finished_containers() -> Result<()> {
    bulk_delete_result(delete("/containers?scope=finished").await?, "finished containers")
}

pub async fn delete_merged_tasks() -> Result<()> {
    bulk_delete_result(delete("/tasks?phase=merged").await?, "merged tasks")
}

pub async fn fetch_configs() -> Result<Vec<ConfigSummary>> {
    let file: ConfigSummaryFile = get("/configs").await?.or_fail("Failed to fetch configs")?.json()?;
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
        async { get_from_forge("/github/repos").await?.or_fail("Failed to fetch repos")?.json::<GitHubRepos>() },
        async { get_from_forge("/gitlab/repos").await?.or_fail("Failed to fetch GitLab repos")?.json::<GitLabRepos>() },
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
    let reply = get_from_forge(&format!("/repo-work-items?{}", repo_query(repo))).await?;
    let list: Items<RepoWorkItem> = reply.or_fail("Failed to fetch repository work items")?.json()?;
    Ok(list.items)
}

pub async fn fetch_repo_review_requests(repo: &RepoRef) -> Result<Vec<RepoReviewRequest>> {
    let reply = get_from_forge(&format!("/repo-review-requests?{}", repo_query(repo))).await?;
    let list: Items<RepoReviewRequest> = reply.or_fail("Failed to fetch repository review requests")?.json()?;
    Ok(list.items)
}

pub async fn fetch_attachable_review_requests(repo: &RepoRef) -> Result<Vec<AttachableReviewRequest>> {
    let reply = get_from_forge(&format!("/attachable-review-requests?{}", repo_query(repo))).await?;
    let list: Items<AttachableReviewRequest> = reply.or_server_error("Failed to fetch attachable PRs/MRs")?.json()?;
    Ok(list.items)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BuildInfo {
    build_id: String,
}

pub async fn fetch_build_id() -> Result<String> {
    let info: BuildInfo = get("/build-info").await?.or_fail("Failed to fetch build info")?.json()?;
    Ok(info.build_id)
}

pub async fn fetch_container_code_status(id: String) -> Result<ContainerCodeStatus> {
    get(&format!("/containers/{id}/code-status")).await?.or_fail("Failed to fetch container code status")?.json()
}

pub async fn fetch_container_instance_status(id: String) -> Result<InstanceStatus> {
    get(&format!("/containers/{id}/instance-status"))
        .await?
        .or_fail("Failed to fetch container instance status")?
        .json()
}

pub async fn fetch_tasks() -> Result<Vec<Task>> {
    get("/tasks").await?.or_fail("Failed to fetch tasks")?.json()
}

pub async fn fetch_task(id: &str) -> Result<Task> {
    get(&format!("/tasks/{id}")).await?.or_fail("Failed to fetch task")?.json()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ForRepo<T> {
    #[serde(flatten)]
    repo: RepoRef,
    #[serde(flatten)]
    request: T,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WorkItems {
    work_item_ids: Vec<String>,
    #[serde(flatten)]
    config: TaskConfigChoice,
}

pub async fn create_tasks(
    repo: RepoRef,
    work_item_ids: Vec<String>,
    config: TaskConfigChoice,
) -> Result<CreateTasksResponse> {
    let reply = send("POST", "/tasks", &ForRepo { repo, request: WorkItems { work_item_ids, config } }).await?;
    if reply.status == CONFLICT { reply.json() } else { reply.or_server_error("Failed to create tasks")?.json() }
}

#[derive(Serialize)]
struct SourceText {
    text: String,
    #[serde(flatten)]
    config: TaskConfigChoice,
}

pub async fn create_task_from_text(repo: RepoRef, text: String, config: TaskConfigChoice) -> Result<Task> {
    send("POST", "/tasks/from-text", &ForRepo { repo, request: SourceText { text, config } })
        .await?
        .or_server_error("Failed to create task from text")?
        .json()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Attachment {
    review_request_id: String,
    work_item_id: String,
    #[serde(flatten)]
    config: TaskConfigChoice,
}

pub async fn create_task_from_review_request(
    repo: RepoRef,
    review_request_id: String,
    work_item_id: String,
    config: TaskConfigChoice,
) -> Result<Task> {
    let request = ForRepo { repo, request: Attachment { review_request_id, work_item_id, config } };
    send("POST", "/tasks/from-review-request", &request)
        .await?
        .or_server_error("Failed to attach task to PR/MR")?
        .json()
}

pub async fn fetch_quick_prompts(repo: &RepoRef) -> Result<Vec<QuickPrompt>> {
    get(&format!("/quick-prompts?{}", repo_query(repo))).await?.or_fail("Failed to fetch quick-prompts")?.json()
}

pub async fn fetch_all_quick_prompts() -> Result<Vec<QuickPrompt>> {
    get("/quick-prompts").await?.or_fail("Failed to fetch quick-prompts")?.json()
}

#[derive(Serialize)]
struct PromptText {
    text: String,
}

pub async fn create_quick_prompt(repo: RepoRef, text: String) -> Result<QuickPrompt> {
    const FAILURE: &str = "Failed to save quick-prompt";
    let reply = send("POST", "/quick-prompts", &ForRepo { repo, request: PromptText { text } }).await?;
    if reply.status == CONFLICT { Err(reply.server_error(FAILURE)) } else { reply.or_fail(FAILURE)?.json() }
}

#[derive(Default, Serialize)]
pub struct QuickPromptPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub perpetual: Option<bool>,
    #[serde(flatten)]
    pub config: TaskConfigChoice,
}

pub async fn update_quick_prompt(id: &str, patch: QuickPromptPatch) -> Result<QuickPrompt> {
    send("PATCH", &format!("/quick-prompts/{}", encoded(id)), &patch)
        .await?
        .or_server_error("Failed to update quick-prompt")?
        .json()
}

pub async fn launch_quick_prompt(id: &str, config: TaskConfigChoice) -> Result<Task> {
    send("POST", &format!("/quick-prompts/{}/tasks", encoded(id)), &config)
        .await?
        .or_server_error("Failed to launch quick-prompt")?
        .json()
}

pub async fn delete_quick_prompt(id: &str) -> Result<()> {
    delete(&format!("/quick-prompts/{}", encoded(id))).await?.or_fail("Failed to remove quick-prompt").map(drop)
}

pub async fn fetch_config_templates() -> Result<Vec<ConfigTemplate>> {
    get("/config-templates").await?.or_server_error("Failed to fetch configuration templates")?.json()
}

pub async fn create_config_template(request: SaveConfigTemplateRequest) -> Result<ConfigTemplate> {
    send("POST", "/config-templates", &request)
        .await?
        .or_server_error("Failed to create configuration template")?
        .json()
}

pub async fn update_config_template(id: &str, request: SaveConfigTemplateRequest) -> Result<ConfigTemplate> {
    send("PUT", &format!("/config-templates/{}", encoded(id)), &request)
        .await?
        .or_server_error("Failed to update configuration template")?
        .json()
}

pub async fn delete_config_template(id: &str) -> Result<()> {
    delete(&format!("/config-templates/{}", encoded(id)))
        .await?
        .or_server_error("Failed to delete configuration template")
        .map(drop)
}

pub async fn fetch_watched_repos() -> Result<Vec<WatchedRepo>> {
    get("/watched-repos").await?.or_server_error("Failed to fetch watched repositories")?.json()
}

pub async fn create_watched_repo(repo: RepoRef, config: TaskConfigChoice) -> Result<WatchedRepo> {
    send("POST", "/watched-repos", &ForRepo { repo, request: config })
        .await?
        .or_server_error("Failed to watch repository")?
        .json()
}

#[derive(Default, Serialize)]
pub struct WatchedRepoPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paused: Option<bool>,
    #[serde(flatten)]
    pub config: TaskConfigChoice,
}

pub async fn update_watched_repo(id: &str, patch: WatchedRepoPatch) -> Result<WatchedRepo> {
    send("PATCH", &format!("/watched-repos/{}", encoded(id)), &patch)
        .await?
        .or_server_error("Failed to update watched repository")?
        .json()
}

pub async fn delete_watched_repo(id: &str) -> Result<()> {
    delete(&format!("/watched-repos/{}", encoded(id)))
        .await?
        .or_server_error("Failed to stop watching repository")
        .map(drop)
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
        TaskChange::Pause => r#"{"phase":"paused"}"#,
        TaskChange::Resume => r#"{"phase":"resume"}"#,
        TaskChange::DiscardAndResume => r#"{"phase":"resume","discardContainer":true}"#,
        TaskChange::RevokeApproval => r#"{"approval":"revoke"}"#,
        TaskChange::RemoveFromRelease => r#"{"releaseCandidate":"remove"}"#,
    };
    request("PATCH", &format!("/tasks/{id}"), Some(patch.to_owned()), WRITE_TIMEOUT_MS)
        .await?
        .or_fail("Failed to update task")?
        .json()
}

pub async fn release_candidates_now(repo: &RepoRef) -> Result<Vec<Task>> {
    send("POST", "/release-candidates/release", repo).await?.or_server_error("Failed to start the release")?.json()
}

pub async fn delete_task(id: &str) -> Result<()> {
    delete(&format!("/tasks/{id}")).await?.or_fail("Failed to delete task").map(drop)
}

#[derive(Deserialize)]
struct AttemptLog {
    log: String,
}

pub async fn fetch_task_attempt_log(id: &str, attempt_index: usize) -> Result<String> {
    let captured: AttemptLog = get(&format!("/tasks/{id}/attempts/{attempt_index}/log"))
        .await?
        .or_fail("Failed to fetch attempt log")?
        .json()?;
    Ok(captured.log)
}
