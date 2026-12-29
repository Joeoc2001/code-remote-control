use std::collections::HashSet;
use std::sync::Arc;

use anyhow::{Context, bail};
use async_trait::async_trait;
use crc_protocol::{
    MergeMethod, Repo, RepoReviewRequest, RepoWorkItem, ReviewRequestCiState, ReviewRequestKind, ReviewRequestState,
    WorkItemKind,
};
use futures_util::stream::{self, StreamExt, TryStreamExt};
use reqwest::header::{CONTENT_LENGTH, HeaderValue};
use reqwest::{Client, Method};
use serde::Deserialize;
use serde::de::{DeserializeOwned, IgnoredAny};
use serde_json::{Value, json};
use tokio::sync::OnceCell;

use super::body::is_stdin_placeholder_body;
use super::diff_hash::hash_diff_text;
use super::http::{
    ApiResponse, ForgeToken, ForgeTokens, LoadConfigurations, MAX_PAGES, PER_PAGE, Pages, REQUEST_TIMEOUT, RepoCache,
    collect_pages, encode_uri_component, non_empty, send,
};
use super::timestamp::latest_timestamp;
use super::{Forge, RestackTarget, ReviewRequestApproval};
use crate::clock::Clock;

const NAME: &str = "GitLab";
const DEFAULT_GITLAB_URL: &str = "https://gitlab.com";
const CONCURRENT_MERGE_REQUESTS: usize = 10;

#[derive(Deserialize)]
struct UserPayload {
    username: String,
}

#[derive(Deserialize)]
struct ProjectPayload {
    path_with_namespace: String,
    description: Option<String>,
    visibility: String,
    default_branch: Option<String>,
}

#[derive(Clone, Copy)]
enum ItemEndpoint {
    Issues,
    WorkItems,
}

impl ItemEndpoint {
    fn as_str(self) -> &'static str {
        match self {
            ItemEndpoint::Issues => "issues",
            ItemEndpoint::WorkItems => "work_items",
        }
    }

    fn kind(self) -> WorkItemKind {
        match self {
            ItemEndpoint::Issues => WorkItemKind::Issue,
            ItemEndpoint::WorkItems => WorkItemKind::WorkItem,
        }
    }
}

#[derive(Deserialize)]
struct ItemPayload {
    id: u64,
    iid: Option<u64>,
    title: String,
    web_url: String,
    description: Option<String>,
}

#[derive(Deserialize)]
struct Discussion {
    notes: Vec<DiscussionNote>,
}

#[derive(Deserialize)]
struct DiscussionNote {
    resolvable: bool,
    #[serde(default)]
    resolved: bool,
    system: bool,
    body: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct DiscussionSummary {
    has_unresolved_comments: bool,
    has_placeholder_comment: bool,
}

impl DiscussionSummary {
    fn including(self, discussions: &[Discussion]) -> Self {
        let notes = || discussions.iter().flat_map(|discussion| &discussion.notes);
        DiscussionSummary {
            has_unresolved_comments: self.has_unresolved_comments
                || notes().any(|note| note.resolvable && !note.resolved),
            has_placeholder_comment: self.has_placeholder_comment
                || notes().any(|note| !note.system && is_stdin_placeholder_body(&note.body)),
        }
    }
}

#[derive(Deserialize)]
struct ApprovalsPayload {
    approved_by: Vec<ApprovalPayload>,
}

#[derive(Deserialize)]
struct ApprovalPayload {
    user: UserPayload,
    approved_at: Option<String>,
}

struct Approval {
    username: String,
    approved_at: String,
}

#[derive(Deserialize)]
struct PipelinePayload {
    status: String,
}

#[derive(Deserialize)]
struct MergeRequestIid {
    iid: u64,
}

#[derive(Deserialize)]
struct MergeRequestListEntry {
    iid: u64,
    sha: String,
    source_project_id: Option<u64>,
    target_project_id: u64,
}

#[derive(Deserialize)]
struct MergeRequestTarget {
    target_project_id: Option<u64>,
}

#[derive(Deserialize)]
struct MergeRequestDetail {
    iid: u64,
    title: String,
    web_url: String,
    description: Option<String>,
    state: String,
    source_branch: String,
    target_branch: String,
    source_project_id: Option<u64>,
    target_project_id: u64,
    sha: String,
    has_conflicts: bool,
    diverged_commits_count: Option<u64>,
    rebase_in_progress: Option<bool>,
    merge_error: Option<String>,
    detailed_merge_status: Option<String>,
    merge_status: Option<String>,
    head_pipeline: Option<PipelinePayload>,
}

#[derive(Deserialize)]
struct ClosedIssue {
    iid: Option<u64>,
    project_id: Option<u64>,
}

#[derive(Clone, Deserialize)]
struct FileDiff {
    old_path: String,
    new_path: String,
    a_mode: String,
    b_mode: String,
    new_file: bool,
    renamed_file: bool,
    deleted_file: bool,
    diff: String,
}

#[derive(Deserialize)]
struct DefaultBranchPayload {
    default_branch: Option<String>,
}

#[derive(Deserialize)]
struct BranchPayload {
    commit: Option<BranchCommit>,
}

#[derive(Deserialize)]
struct BranchCommit {
    id: Option<String>,
}

#[derive(Deserialize)]
struct Comparison {
    diffs: Option<Vec<IgnoredAny>>,
    compare_timeout: Option<bool>,
}

#[derive(Deserialize)]
struct MergedPayload {
    merge_commit_sha: Option<String>,
    squash_commit_sha: Option<String>,
    sha: Option<String>,
}

fn map_ci_state(pipeline_status: Option<&str>) -> anyhow::Result<ReviewRequestCiState> {
    match pipeline_status {
        None => Ok(ReviewRequestCiState::None),
        Some("created" | "waiting_for_resource" | "waiting_for_callback" | "preparing" | "pending" | "scheduled") => {
            Ok(ReviewRequestCiState::Pending)
        }
        Some("running") => Ok(ReviewRequestCiState::Running),
        Some("success") => Ok(ReviewRequestCiState::Success),
        Some("failed" | "canceled" | "canceling") => Ok(ReviewRequestCiState::Failed),
        Some("skipped" | "manual") => Ok(ReviewRequestCiState::None),
        Some(unknown) => bail!("Unknown GitLab pipeline status: {unknown}"),
    }
}

fn map_state(state: &str) -> anyhow::Result<ReviewRequestState> {
    match state {
        "opened" | "locked" => Ok(ReviewRequestState::Open),
        "merged" => Ok(ReviewRequestState::Merged),
        "closed" => Ok(ReviewRequestState::Closed),
        unknown => bail!("Unknown GitLab merge request state: {unknown}"),
    }
}

fn map_merge_request(
    detail: MergeRequestDetail,
    discussions: DiscussionSummary,
    human_approved_at: Option<String>,
) -> anyhow::Result<RepoReviewRequest> {
    let merge_status = detail.detailed_merge_status.or(detail.merge_status);
    let merge_status = merge_status.as_deref().unwrap_or("unchecked");
    let pipeline_status = detail.head_pipeline.as_ref().map(|pipeline| pipeline.status.as_str());
    Ok(RepoReviewRequest {
        id: detail.iid.to_string(),
        reference: format!("!{}", detail.iid),
        title: detail.title,
        url: detail.web_url,
        body: detail.description,
        kind: ReviewRequestKind::MergeRequest,
        state: map_state(&detail.state)?,
        source_branch: detail.source_branch,
        target_branch: detail.target_branch,
        from_fork: detail.source_project_id != Some(detail.target_project_id),
        head_sha: detail.sha,
        ci_state: map_ci_state(pipeline_status)?,
        has_conflicts: detail.has_conflicts,
        needs_rebase: detail.diverged_commits_count.is_some_and(|count| count > 0),
        merge_state_known: !["checking", "unchecked", "preparing", "approvals_syncing"].contains(&merge_status),
        rebase_in_progress: detail.rebase_in_progress.unwrap_or(false),
        rebase_error: non_empty(detail.merge_error.map(|error| error.trim().to_string())),
        human_approved_at,
        has_unresolved_comments: discussions.has_unresolved_comments,
        has_placeholder_comment: discussions.has_placeholder_comment,
    })
}

fn hash_file_diffs(files: &[FileDiff]) -> Option<String> {
    if files.iter().any(|file| file.diff.is_empty()) {
        return None;
    }
    let mut canonical: Vec<String> = files
        .iter()
        .map(|file| {
            serde_json::to_string(&(
                &file.old_path,
                &file.new_path,
                &file.a_mode,
                &file.b_mode,
                file.new_file,
                file.renamed_file,
                file.deleted_file,
                &file.diff,
            ))
            .expect("strings and booleans always serialize")
        })
        .collect();
    canonical.sort_by_cached_key(|file| file.encode_utf16().collect::<Vec<u16>>());
    Some(hash_diff_text(&canonical.join("\n")))
}

struct Project<'a> {
    forge: &'a GitlabForge,
    url: String,
}

impl Project<'_> {
    async fn list_items(&self, endpoint: ItemEndpoint) -> anyhow::Result<Vec<RepoWorkItem>> {
        let endpoint_name = endpoint.as_str();
        let pages: Pages<ItemPayload> =
            self.forge.pages(&format!("{}/{endpoint_name}?state=opened&", self.url), "").await?;
        Ok(pages
            .items
            .into_iter()
            .map(|item| RepoWorkItem {
                id: format!("{endpoint_name}:{}", item.id),
                reference: item.iid.map_or_else(|| item.id.to_string(), |iid| format!("#{iid}")),
                title: item.title,
                url: item.web_url,
                body: item.description,
                kind: endpoint.kind(),
            })
            .collect())
    }

    async fn discussion_summary(&self, iid: u64) -> anyhow::Result<DiscussionSummary> {
        let mut summary = DiscussionSummary::default();
        for page in 1..=MAX_PAGES {
            let discussions: Vec<Discussion> = self
                .forge
                .get(&format!("{}/merge_requests/{iid}/discussions?per_page={PER_PAGE}&page={page}", self.url))
                .await?;
            summary = summary.including(&discussions);
            if discussions.len() < PER_PAGE || (summary.has_unresolved_comments && summary.has_placeholder_comment) {
                break;
            }
        }
        Ok(summary)
    }

    async fn approvals(&self, id: &str) -> anyhow::Result<Vec<Approval>> {
        let payload: ApprovalsPayload = self.forge.get(&format!("{}/merge_requests/{id}/approvals", self.url)).await?;
        payload
            .approved_by
            .into_iter()
            .map(|ApprovalPayload { user, approved_at }| {
                let approved_at = approved_at
                    .with_context(|| format!("GitLab did not report when {} approved !{id}", user.username))?;
                Ok(Approval { username: user.username, approved_at })
            })
            .collect()
    }

    async fn human_approved_at(&self, iid: u64) -> anyhow::Result<Option<String>> {
        let id = iid.to_string();
        let (approvals, agent_username) = tokio::try_join!(self.approvals(&id), self.forge.agent_username())?;
        latest_timestamp(
            approvals
                .into_iter()
                .filter(|approval| approval.username != *agent_username)
                .map(|approval| approval.approved_at)
                .collect(),
        )
    }

    async fn merge_request(&self, iid: u64) -> anyhow::Result<RepoReviewRequest> {
        let detail_url = format!(
            "{}/merge_requests/{iid}?include_diverged_commits_count=true&include_rebase_in_progress=true",
            self.url
        );
        let (detail, discussions, human_approved_at) = tokio::try_join!(
            self.forge.get::<MergeRequestDetail>(&detail_url),
            self.discussion_summary(iid),
            self.human_approved_at(iid),
        )?;
        map_merge_request(detail, discussions, human_approved_at)
    }

    async fn approval(&self, entry: MergeRequestListEntry) -> anyhow::Result<ReviewRequestApproval> {
        Ok(ReviewRequestApproval {
            id: entry.iid.to_string(),
            reference: format!("!{}", entry.iid),
            head_sha: entry.sha,
            from_fork: entry.source_project_id != Some(entry.target_project_id),
            human_approved_at: self.human_approved_at(entry.iid).await?,
        })
    }
}

pub struct GitlabForge {
    http: Client,
    tokens: ForgeTokens,
    load_configurations: LoadConfigurations,
    repos: RepoCache,
    pub(super) agent_username: OnceCell<String>,
    pub(super) merge_username: OnceCell<String>,
}

impl GitlabForge {
    pub fn new(
        http: Client,
        tokens: ForgeTokens,
        load_configurations: LoadConfigurations,
        clock: Arc<dyn Clock>,
    ) -> Self {
        GitlabForge {
            http,
            tokens,
            load_configurations,
            repos: RepoCache::new(clock),
            agent_username: OnceCell::new(),
            merge_username: OnceCell::new(),
        }
    }

    pub fn is_configured(&self) -> bool {
        !self.tokens.agent.value.is_empty()
    }

    pub async fn list_repos(&self) -> anyhow::Result<Vec<Repo>> {
        if let Some(repos) = self.repos.fresh() {
            return Ok(repos);
        }
        let url = format!("{}/projects?membership=true&", self.api().await?);
        let pages: Pages<ProjectPayload> = self.pages(&url, "&order_by=updated_at").await?;
        let repos: Vec<Repo> = pages
            .items
            .into_iter()
            .map(|project| Repo {
                full_name: project.path_with_namespace,
                description: project.description,
                private: project.visibility != "public",
                default_branch: project.default_branch,
            })
            .collect();
        self.repos.store(&repos);
        Ok(repos)
    }

    async fn api(&self) -> anyhow::Result<String> {
        let gitlab_url = non_empty((self.load_configurations)().await?.gitlab_url.clone());
        let gitlab_url = gitlab_url.as_deref().unwrap_or(DEFAULT_GITLAB_URL);
        Ok(format!("{}/api/v4", gitlab_url.trim_end_matches('/')))
    }

    async fn project(&self, repo: &str) -> anyhow::Result<Project<'_>> {
        let url = format!("{}/projects/{}", self.api().await?, encode_uri_component(repo));
        Ok(Project { forge: self, url })
    }

    async fn merge_request_url(&self, repo: &str, id: &str) -> anyhow::Result<String> {
        Ok(format!("{}/merge_requests/{id}", self.project(repo).await?.url))
    }

    async fn request(
        &self,
        token: &ForgeToken,
        method: Method,
        url: &str,
        body: Option<Value>,
    ) -> anyhow::Result<ApiResponse> {
        let mut private_token = HeaderValue::from_str(&token.value)
            .with_context(|| format!("{} is not a valid header value", token.env_name))?;
        private_token.set_sensitive(true);
        let sends_empty_body = body.is_none() && method != Method::GET;
        let mut request = self.http.request(method, url).header("PRIVATE-TOKEN", private_token);
        if let Some(body) = body {
            request = request.json(&body);
        }
        if sends_empty_body {
            request = request.header(CONTENT_LENGTH, 0);
        }
        let response = send(NAME, request, REQUEST_TIMEOUT).await?;
        if !response.status.is_success() {
            bail!("GitLab API error (using {}): {}: {}", token.env_name, response.status_line(), response.text);
        }
        Ok(response)
    }

    async fn get<T: DeserializeOwned>(&self, url: &str) -> anyhow::Result<T> {
        self.request(&self.tokens.agent, Method::GET, url, None).await?.json()
    }

    async fn pages<T: DeserializeOwned>(&self, before: &str, after: &str) -> anyhow::Result<Pages<T>> {
        collect_pages(|page| {
            let url = format!("{before}per_page={PER_PAGE}&page={page}{after}");
            async move { self.get(&url).await }
        })
        .await
    }

    async fn username(&self, token: &ForgeToken) -> anyhow::Result<String> {
        let url = format!("{}/user", self.api().await?);
        Ok(self.request(token, Method::GET, &url, None).await?.json::<UserPayload>()?.username)
    }

    async fn agent_username(&self) -> anyhow::Result<&String> {
        self.agent_username.get_or_try_init(|| self.username(&self.tokens.agent)).await
    }

    async fn merge_username(&self) -> anyhow::Result<&String> {
        self.merge_username.get_or_try_init(|| self.username(&self.tokens.merge)).await
    }
}

#[async_trait]
impl Forge for GitlabForge {
    async fn list_work_items(&self, repo: &str) -> anyhow::Result<Vec<RepoWorkItem>> {
        if !self.is_configured() {
            return Ok(Vec::new());
        }
        let project = self.project(repo).await?;
        let mut items = project.list_items(ItemEndpoint::Issues).await?;
        match project.list_items(ItemEndpoint::WorkItems).await {
            Ok(work_items) => items.extend(work_items),
            Err(err) => tracing::warn!("GitLab work items unavailable: {err:#}"),
        }
        let mut seen_urls = HashSet::new();
        items.retain(|item| seen_urls.insert(item.url.clone()));
        Ok(items)
    }

    async fn list_review_requests(&self, repo: &str) -> anyhow::Result<Vec<RepoReviewRequest>> {
        if !self.is_configured() {
            return Ok(Vec::new());
        }
        let project = self.project(repo).await?;
        let listing = format!("{}/merge_requests?state=opened&with_merge_status_recheck=true&", project.url);
        let pages: Pages<MergeRequestIid> = self.pages(&listing, "").await?;
        let fetches: Vec<_> = pages.items.iter().map(|entry| project.merge_request(entry.iid)).collect();
        stream::iter(fetches).buffered(CONCURRENT_MERGE_REQUESTS).try_collect().await
    }

    async fn list_approvals(&self, repo: &str, ids: &[String]) -> anyhow::Result<Vec<ReviewRequestApproval>> {
        if !self.is_configured() {
            return Ok(Vec::new());
        }
        let project = self.project(repo).await?;
        let wanted: HashSet<&String> = ids.iter().collect();
        let pages: Pages<MergeRequestListEntry> =
            self.pages(&format!("{}/merge_requests?state=opened&", project.url), "").await?;
        let fetches: Vec<_> = pages
            .items
            .into_iter()
            .filter(|entry| wanted.contains(&entry.iid.to_string()))
            .map(|entry| project.approval(entry))
            .collect();
        stream::iter(fetches).buffered(CONCURRENT_MERGE_REQUESTS).try_collect().await
    }

    async fn get_review_request(&self, repo: &str, id: &str) -> anyhow::Result<RepoReviewRequest> {
        let iid = id.parse().with_context(|| format!("GitLab merge request id {id:?} of {repo} is not a number"))?;
        self.project(repo).await?.merge_request(iid).await
    }

    async fn get_closing_work_item_references(&self, repo: &str, id: &str) -> anyhow::Result<Vec<String>> {
        let url = self.merge_request_url(repo, id).await?;
        let project_id = self
            .get::<MergeRequestTarget>(&url)
            .await?
            .target_project_id
            .with_context(|| format!("GitLab merge request {repo}!{id} reported no target project id"))?;
        let pages: Pages<ClosedIssue> = self.pages(&format!("{url}/closes_issues?"), "").await?;
        if pages.truncated {
            bail!("GitLab merge request {repo}!{id} closes more than {} issues", MAX_PAGES * PER_PAGE);
        }
        Ok(pages
            .items
            .into_iter()
            .filter(|issue| issue.project_id == Some(project_id))
            .filter_map(|issue| issue.iid)
            .map(|iid| format!("#{iid}"))
            .collect())
    }

    async fn get_diff_hash(&self, repo: &str, id: &str) -> anyhow::Result<Option<String>> {
        let url = self.merge_request_url(repo, id).await?;
        let pages: Pages<FileDiff> = self.pages(&format!("{url}/diffs?"), "").await?;
        if pages.truncated {
            let beyond: Vec<FileDiff> =
                self.get(&format!("{url}/diffs?per_page={PER_PAGE}&page={}", MAX_PAGES + 1)).await?;
            if !beyond.is_empty() {
                tracing::warn!(
                    "GitLab merge request {repo}!{id} has more than {} changed files; treating it as changed",
                    MAX_PAGES * PER_PAGE
                );
                return Ok(None);
            }
        }
        let hash = hash_file_diffs(&pages.items);
        if hash.is_none() {
            tracing::warn!(
                "GitLab merge request {repo}!{id} reported a file with no diff text; treating it as changed"
            );
        }
        Ok(hash)
    }

    async fn rebase(&self, repo: &str, id: &str) -> anyhow::Result<()> {
        let url = format!("{}/rebase", self.merge_request_url(repo, id).await?);
        self.request(&self.tokens.agent, Method::PUT, &url, None).await?;
        Ok(())
    }

    async fn approve(&self, repo: &str, id: &str, head_sha: &str) -> anyhow::Result<()> {
        let url = format!("{}/approve", self.merge_request_url(repo, id).await?);
        self.request(&self.tokens.merge, Method::POST, &url, Some(json!({ "sha": head_sha }))).await?;
        Ok(())
    }

    async fn unapprove(&self, repo: &str, id: &str) -> anyhow::Result<()> {
        let project = self.project(repo).await?;
        let (approvals, merge_username) = tokio::try_join!(project.approvals(id), self.merge_username())?;
        if approvals.iter().any(|approval| approval.username == *merge_username) {
            let url = format!("{}/merge_requests/{id}/unapprove", project.url);
            self.request(&self.tokens.merge, Method::POST, &url, None).await?;
        }
        Ok(())
    }

    async fn merge(&self, repo: &str, id: &str) -> anyhow::Result<String> {
        let squash = (self.load_configurations)().await?.merge_method == Some(MergeMethod::Squash);
        let url = format!("{}/merge", self.merge_request_url(repo, id).await?);
        let body = squash.then(|| json!({ "squash": true }));
        let merged: MergedPayload = self.request(&self.tokens.merge, Method::PUT, &url, body).await?.json()?;
        non_empty(merged.merge_commit_sha.or(merged.squash_commit_sha).or(merged.sha))
            .with_context(|| format!("GitLab merged {repo}!{id} without reporting the resulting commit sha"))
    }

    async fn retarget(&self, repo: &str, id: &str, branch: &str) -> anyhow::Result<()> {
        let url = self.merge_request_url(repo, id).await?;
        self.request(&self.tokens.agent, Method::PUT, &url, Some(json!({ "target_branch": branch }))).await?;
        Ok(())
    }

    async fn get_default_branch(&self, repo: &str) -> anyhow::Result<String> {
        let project: DefaultBranchPayload = self.get(&self.project(repo).await?.url).await?;
        non_empty(project.default_branch).with_context(|| format!("GitLab project {repo} reported no default branch"))
    }

    async fn get_branch_sha(&self, repo: &str, branch: &str) -> anyhow::Result<String> {
        let project = self.project(repo).await?;
        let payload: BranchPayload =
            self.get(&format!("{}/repository/branches/{}", project.url, encode_uri_component(branch))).await?;
        non_empty(payload.commit.and_then(|commit| commit.id))
            .with_context(|| format!("GitLab branch {repo}@{branch} reported no commit sha"))
    }

    async fn have_same_tree(&self, repo: &str, sha_a: &str, sha_b: &str) -> anyhow::Result<bool> {
        let project = self.project(repo).await?;
        let query = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs([("from", sha_a), ("to", sha_b), ("straight", "true")])
            .finish();
        let comparison: Comparison = self.get(&format!("{}/repository/compare?{query}", project.url)).await?;
        let Comparison { diffs: Some(diffs), compare_timeout: Some(timed_out) } = comparison else {
            bail!("GitLab comparison of {repo} {sha_a}..{sha_b} reported no diffs or compare_timeout");
        };
        Ok(diffs.is_empty() && !timed_out)
    }

    async fn restack_onto(&self, repo: &str, id: &str, target: RestackTarget<'_>) -> anyhow::Result<String> {
        let RestackTarget { head_sha, onto_sha } = target;
        bail!(
            "GitLab cannot restack {repo}!{id} from {head_sha} onto {onto_sha}: its API cannot create a commit from an existing tree"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mapped_with(
        overrides: Value,
        discussions: DiscussionSummary,
        human_approved_at: Option<&str>,
    ) -> RepoReviewRequest {
        let mut detail = json!({
            "iid": 34,
            "title": "Add widgets",
            "web_url": "https://gitlab.com/acme/widgets/-/merge_requests/34",
            "description": "body",
            "state": "opened",
            "source_branch": "feature/widgets",
            "target_branch": "main",
            "source_project_id": 5,
            "target_project_id": 5,
            "sha": "abc123",
            "has_conflicts": false,
            "diverged_commits_count": 0,
            "detailed_merge_status": "mergeable",
            "head_pipeline": { "status": "success" },
        });
        detail.as_object_mut().unwrap().extend(overrides.as_object().unwrap().clone());
        let detail = serde_json::from_value(detail).unwrap();
        map_merge_request(detail, discussions, human_approved_at.map(str::to_string)).unwrap()
    }

    fn mapped(overrides: Value) -> RepoReviewRequest {
        mapped_with(overrides, DiscussionSummary::default(), None)
    }

    #[test]
    fn maps_pipeline_statuses_to_ci_states() {
        for (status, expected) in [
            (None, ReviewRequestCiState::None),
            (Some("created"), ReviewRequestCiState::Pending),
            (Some("waiting_for_resource"), ReviewRequestCiState::Pending),
            (Some("waiting_for_callback"), ReviewRequestCiState::Pending),
            (Some("preparing"), ReviewRequestCiState::Pending),
            (Some("pending"), ReviewRequestCiState::Pending),
            (Some("scheduled"), ReviewRequestCiState::Pending),
            (Some("running"), ReviewRequestCiState::Running),
            (Some("success"), ReviewRequestCiState::Success),
            (Some("failed"), ReviewRequestCiState::Failed),
            (Some("canceled"), ReviewRequestCiState::Failed),
            (Some("canceling"), ReviewRequestCiState::Failed),
            (Some("skipped"), ReviewRequestCiState::None),
            (Some("manual"), ReviewRequestCiState::None),
        ] {
            assert_eq!(map_ci_state(status).unwrap(), expected, "{status:?}");
        }
    }

    #[test]
    fn throws_on_an_unknown_pipeline_status() {
        assert_eq!(
            map_ci_state(Some("something_new")).unwrap_err().to_string(),
            "Unknown GitLab pipeline status: something_new"
        );
    }

    #[test]
    fn maps_merge_request_states() {
        assert_eq!(map_state("opened").unwrap(), ReviewRequestState::Open);
        assert_eq!(map_state("locked").unwrap(), ReviewRequestState::Open);
        assert_eq!(map_state("merged").unwrap(), ReviewRequestState::Merged);
        assert_eq!(map_state("closed").unwrap(), ReviewRequestState::Closed);
    }

    #[test]
    fn throws_on_an_unknown_state() {
        assert_eq!(
            map_state("something_new").unwrap_err().to_string(),
            "Unknown GitLab merge request state: something_new"
        );
    }

    #[test]
    fn maps_a_clean_green_merge_request_keyed_off_its_iid() {
        let item = mapped_with(json!({}), DiscussionSummary::default(), Some("2026-03-01T12:00:00Z"));
        assert_eq!(
            serde_json::to_value(item).unwrap(),
            json!({
                "id": "34",
                "reference": "!34",
                "title": "Add widgets",
                "url": "https://gitlab.com/acme/widgets/-/merge_requests/34",
                "body": "body",
                "kind": "merge_request",
                "state": "open",
                "sourceBranch": "feature/widgets",
                "targetBranch": "main",
                "fromFork": false,
                "headSha": "abc123",
                "ciState": "success",
                "hasConflicts": false,
                "needsRebase": false,
                "mergeStateKnown": true,
                "rebaseInProgress": false,
                "rebaseError": null,
                "humanApprovedAt": "2026-03-01T12:00:00Z",
                "hasUnresolvedComments": false,
                "hasPlaceholderComment": false,
            })
        );
    }

    #[test]
    fn reports_a_rebase_gitlab_is_still_running() {
        let item = mapped(json!({ "rebase_in_progress": true }));
        assert!(item.rebase_in_progress);
        assert_eq!(item.rebase_error, None);
    }

    #[test]
    fn reports_the_error_a_failed_rebase_left_on_the_merge_request() {
        let error = "Rebase failed: Rebase locally, resolve all conflicts, then push the branch.";
        let item = mapped(json!({ "rebase_in_progress": false, "merge_error": error }));
        assert!(!item.rebase_in_progress);
        assert_eq!(item.rebase_error.as_deref(), Some(error));
    }

    #[test]
    fn treats_a_null_or_blank_merge_error_as_no_rebase_error() {
        assert_eq!(mapped(json!({ "merge_error": null })).rebase_error, None);
        assert_eq!(mapped(json!({ "merge_error": "  " })).rebase_error, None);
    }

    #[test]
    fn maps_the_source_branch_and_flags_merge_requests_from_forks() {
        let item = mapped(json!({ "source_branch": "fix/thing", "source_project_id": 6 }));
        assert_eq!(item.source_branch, "fix/thing");
        assert!(item.from_fork);
        assert!(mapped(json!({ "source_project_id": null })).from_fork);
    }

    #[test]
    fn flags_divergence_from_the_target_branch_as_needing_rebase() {
        assert!(mapped(json!({ "diverged_commits_count": 3 })).needs_rebase);
    }

    #[test]
    fn treats_an_unsettled_merge_status_as_unknown_never_as_clean() {
        for status in ["checking", "unchecked", "preparing", "approvals_syncing"] {
            assert!(!mapped(json!({ "detailed_merge_status": status })).merge_state_known, "{status}");
        }
    }

    #[test]
    fn falls_back_to_merge_status_when_detailed_merge_status_is_absent() {
        let status = |merge_status: Value| {
            mapped(json!({ "detailed_merge_status": null, "merge_status": merge_status })).merge_state_known
        };
        assert!(!status(json!("checking")));
        assert!(status(json!("can_be_merged")));
        assert!(!status(Value::Null));
    }

    #[test]
    fn treats_a_missing_pipeline_as_no_ci() {
        assert_eq!(mapped(json!({ "head_pipeline": null })).ci_state, ReviewRequestCiState::None);
    }

    #[test]
    fn passes_through_conflict_discussion_and_approval_state() {
        let unresolved = DiscussionSummary { has_unresolved_comments: true, has_placeholder_comment: false };
        let item = mapped_with(json!({ "has_conflicts": true }), unresolved, None);
        assert!(item.has_conflicts && item.has_unresolved_comments && !item.has_placeholder_comment);
        assert_eq!(item.human_approved_at, None);

        let placeholder = DiscussionSummary { has_unresolved_comments: false, has_placeholder_comment: true };
        assert!(mapped_with(json!({}), placeholder, None).has_placeholder_comment);
    }

    fn summarise(seed: DiscussionSummary, notes: Value) -> (bool, bool) {
        let summary = seed.including(&[Discussion { notes: serde_json::from_value(notes).unwrap() }]);
        (summary.has_unresolved_comments, summary.has_placeholder_comment)
    }

    fn note(resolvable: bool, resolved: bool, system: bool, body: &str) -> Value {
        json!({ "resolvable": resolvable, "resolved": resolved, "system": system, "body": body })
    }

    #[test]
    fn summarises_discussions() {
        let clean = DiscussionSummary::default();
        let plain = note(false, false, false, "looks good");
        for (case, notes, expected) in [
            ("clean", json!([note(true, true, false, "looks good")]), (false, false)),
            ("unresolved", json!([note(true, false, false, "looks good")]), (true, false)),
            ("placeholder", json!([plain, note(false, false, false, "@-")]), (false, true)),
            ("system note", json!([note(false, false, true, "-")]), (false, false)),
        ] {
            assert_eq!(summarise(clean, notes), expected, "{case}");
        }
        let flagged = DiscussionSummary { has_unresolved_comments: true, has_placeholder_comment: true };
        assert_eq!(summarise(flagged, json!([plain])), (true, true), "keeps flags raised by earlier pages");
    }

    fn widget() -> FileDiff {
        FileDiff {
            old_path: "src/widget.ts".into(),
            new_path: "src/widget.ts".into(),
            a_mode: "100644".into(),
            b_mode: "100644".into(),
            new_file: false,
            renamed_file: false,
            deleted_file: false,
            diff: "@@ -1,3 +1,4 @@\n context\n+added\n context\n".into(),
        }
    }

    fn readme() -> FileDiff {
        FileDiff {
            old_path: "README.md".into(),
            new_path: "README.md".into(),
            diff: "@@ -1 +1 @@\n-a\n+b\n".into(),
            ..widget()
        }
    }

    #[test]
    fn hashes_the_same_changes_to_the_same_value_regardless_of_the_order_they_arrive_in() {
        let hash = hash_file_diffs(&[widget(), readme()]);
        assert_eq!(hash, hash_file_diffs(&[readme(), widget()]));
        assert_eq!(hash.as_deref(), Some("52860c9cccbd1f8e5c1a2ac6472c3ed32cd28740d2d1f7cf5d9a1cb9a96e3f23"));
    }

    #[test]
    fn changes_when_any_part_of_the_change_set_changes() {
        let original = hash_file_diffs(&[widget()]);
        for (case, files) in [
            ("hunk", vec![FileDiff { diff: "@@ -1,3 +1,4 @@\n+something else\n".into(), ..widget() }]),
            ("rename", vec![FileDiff { new_path: "src/gadget.ts".into(), renamed_file: true, ..widget() }]),
            ("mode", vec![FileDiff { b_mode: "100755".into(), ..widget() }]),
            ("file joined", vec![widget(), readme()]),
            ("file left", vec![]),
        ] {
            assert_ne!(hash_file_diffs(&files), original, "{case}");
        }
    }

    #[test]
    fn keeps_path_and_diff_text_unambiguous_when_either_contains_the_separator() {
        assert_ne!(
            hash_file_diffs(&[FileDiff { new_path: "a".into(), diff: "b\nc".into(), ..widget() }]),
            hash_file_diffs(&[FileDiff { new_path: "a\nb".into(), diff: "c".into(), ..widget() }])
        );
    }

    #[test]
    fn refuses_to_hash_a_change_set_in_which_any_file_arrived_without_diff_text() {
        assert_eq!(hash_file_diffs(&[widget(), FileDiff { diff: String::new(), ..widget() }]), None);
    }
}
