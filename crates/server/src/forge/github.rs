use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, anyhow, bail};
use async_trait::async_trait;
use crc_protocol::{
    MergeMethod, Repo, RepoReviewRequest, RepoWorkItem, ReviewRequestCiState, ReviewRequestKind, ReviewRequestState,
    WorkItemKind,
};
use reqwest::header::{ACCEPT, CONTENT_LENGTH};
use reqwest::{Client, Method, StatusCode};
use serde::Deserialize;
use serde::de::{DeserializeOwned, IgnoredAny};
use serde_json::{Value, json};
use tokio::sync::OnceCell;

use super::body::is_stdin_placeholder_body;
use super::diff_hash::hash_diff_text;
use super::http::{
    ApiResponse, DIFF_TIMEOUT, ForgeToken, ForgeTokens, LoadConfigurations, MAX_PAGES, PER_PAGE, REQUEST_TIMEOUT,
    RepoCache, collect_pages, non_empty, send,
};
use super::timestamp::latest_timestamp;
use super::{Forge, RestackTarget, ReviewRequestApproval};
use crate::clock::Clock;
use crate::uri::encode_uri_component;

pub const GITHUB_API_BASE: &str = "https://api.github.com";

const NAME: &str = "GitHub";
const JSON_ACCEPT: &str = "application/vnd.github.v3+json";
const DIFF_ACCEPT: &str = "application/vnd.github.v3.diff";
const GRAPHQL_ACCEPT: &str = "application/vnd.github.merge-info-preview+json";
const CLOSING_ISSUES_PER_PAGE: usize = 100;

const VIEWER_QUERY: &str = "query { viewer { login } }";

const PULL_REQUEST_APPROVALS_QUERY: &str = "
query($owner: String!, $name: String!, $cursor: String) {
  repository(owner: $owner, name: $name) {
    pullRequests(states: OPEN, first: 100, after: $cursor) {
      pageInfo { hasNextPage endCursor }
      nodes {
        number
        isCrossRepository
        headRefOid
        latestOpinionatedReviews(first: 100) {
          nodes { state submittedAt author { login } }
        }
      }
    }
  }
}";

macro_rules! pull_request_fields {
    () => {
        "
  number
  title
  url
  body
  state
  headRefName
  baseRefName
  isCrossRepository
  headRefOid
  mergeable
  mergeStateStatus
  viewerCanUpdateBranch
  commits(last: 1) {
    nodes { commit { statusCheckRollup { state } } }
  }
  comments(last: 100) {
    nodes { body }
  }
  reviews(last: 100) {
    nodes { body }
  }
  reviewThreads(first: 100) {
    nodes {
      isResolved
      comments(first: 100) { nodes { body } }
    }
  }
  latestOpinionatedReviews(first: 100) {
    nodes { state submittedAt author { login } }
  }
"
    };
}

const PULL_REQUESTS_QUERY: &str = concat!(
    "
query($owner: String!, $name: String!, $cursor: String) {
  repository(owner: $owner, name: $name) {
    pullRequests(states: OPEN, first: 25, after: $cursor) {
      pageInfo { hasNextPage endCursor }
      nodes { ",
    pull_request_fields!(),
    " }
    }
  }
}"
);

const PULL_REQUEST_QUERY: &str = concat!(
    "
query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) { ",
    pull_request_fields!(),
    " }
  }
}"
);

const CLOSING_ISSUES_QUERY: &str = "
query($owner: String!, $name: String!, $number: Int!, $cursor: String) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      closingIssuesReferences(first: 100, after: $cursor) {
        pageInfo { hasNextPage endCursor }
        nodes { number repository { nameWithOwner } }
      }
    }
  }
}";

#[derive(Deserialize)]
struct RepoPayload {
    full_name: String,
    description: Option<String>,
    private: bool,
    default_branch: String,
}

#[derive(Deserialize)]
struct IssuePayload {
    number: u64,
    title: String,
    html_url: String,
    body: Option<String>,
    pull_request: Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct GraphqlErrors {
    errors: Option<Vec<GraphqlError>>,
}

#[derive(Deserialize)]
struct GraphqlError {
    message: String,
}

#[derive(Deserialize)]
struct GraphqlData<T> {
    data: Option<T>,
}

#[derive(Deserialize)]
struct ViewerData {
    viewer: Account,
}

#[derive(Deserialize)]
struct Account {
    login: String,
}

#[derive(Deserialize)]
struct Nodes<T> {
    nodes: Vec<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Connection<T> {
    page_info: PageInfo,
    nodes: Vec<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

#[derive(Deserialize)]
struct RepositoryData<T> {
    repository: Option<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PullRequests<T> {
    pull_requests: Connection<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SinglePullRequest<T> {
    pull_request: Option<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClosingIssues {
    closing_issues_references: Connection<ClosingIssue>,
}

#[derive(Deserialize)]
struct ClosingIssue {
    number: u64,
    repository: IssueRepository,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IssueRepository {
    name_with_owner: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApprovalNode {
    number: u64,
    is_cross_repository: bool,
    head_ref_oid: String,
    latest_opinionated_reviews: Nodes<OpinionatedReview>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PullRequestNode {
    number: u64,
    title: String,
    url: String,
    body: String,
    state: String,
    head_ref_name: String,
    base_ref_name: String,
    is_cross_repository: bool,
    head_ref_oid: String,
    mergeable: String,
    merge_state_status: String,
    viewer_can_update_branch: bool,
    commits: Nodes<CommitNode>,
    comments: Nodes<Comment>,
    reviews: Nodes<Comment>,
    review_threads: Nodes<ReviewThread>,
    latest_opinionated_reviews: Nodes<OpinionatedReview>,
}

#[derive(Deserialize)]
struct CommitNode {
    commit: RolledUpCommit,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RolledUpCommit {
    status_check_rollup: Option<StatusCheckRollup>,
}

#[derive(Deserialize)]
struct StatusCheckRollup {
    state: String,
}

#[derive(Deserialize)]
struct Comment {
    body: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewThread {
    is_resolved: bool,
    comments: Nodes<Comment>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpinionatedReview {
    state: String,
    submitted_at: Option<String>,
    author: Option<Account>,
}

#[derive(Deserialize)]
struct DefaultBranchPayload {
    default_branch: Option<String>,
}

#[derive(Deserialize)]
struct ShaPayload {
    sha: Option<String>,
}

#[derive(Deserialize)]
struct BranchPayload {
    commit: Option<ShaPayload>,
}

#[derive(Deserialize)]
struct CommitPayload {
    tree: Option<ShaPayload>,
}

#[derive(Deserialize)]
struct PullRequestPayload {
    title: Option<String>,
    head: Option<HeadPayload>,
}

#[derive(Deserialize)]
struct HeadPayload {
    #[serde(rename = "ref")]
    branch: Option<String>,
    sha: Option<String>,
}

#[derive(Deserialize)]
struct ReviewPayload {
    id: u64,
    state: String,
    user: Option<Account>,
}

struct PullRequestHead {
    title: String,
    branch: String,
}

fn map_ci_state(rollup_state: Option<&str>) -> anyhow::Result<ReviewRequestCiState> {
    match rollup_state {
        None => Ok(ReviewRequestCiState::None),
        Some("SUCCESS") => Ok(ReviewRequestCiState::Success),
        Some("FAILURE" | "ERROR") => Ok(ReviewRequestCiState::Failed),
        Some("EXPECTED" | "PENDING") => Ok(ReviewRequestCiState::Running),
        Some(unknown) => bail!("Unknown GitHub status check rollup state: {unknown}"),
    }
}

fn map_state(state: &str) -> anyhow::Result<ReviewRequestState> {
    match state {
        "OPEN" => Ok(ReviewRequestState::Open),
        "MERGED" => Ok(ReviewRequestState::Merged),
        "CLOSED" => Ok(ReviewRequestState::Closed),
        unknown => bail!("Unknown GitHub pull request state: {unknown}"),
    }
}

fn latest_human_approval_at(
    number: u64,
    reviews: Nodes<OpinionatedReview>,
    viewer_login: &str,
) -> anyhow::Result<Option<String>> {
    let mut approved_at = Vec::new();
    for review in reviews.nodes {
        let Some(author) = review.author else { continue };
        if review.state != "APPROVED" || author.login == viewer_login {
            continue;
        }
        approved_at.push(
            review.submitted_at.with_context(|| {
                format!("#{number} has an APPROVED review by {} without a submittedAt", author.login)
            })?,
        );
    }
    latest_timestamp(approved_at)
}

fn map_pull_request(node: PullRequestNode, viewer_login: &str) -> anyhow::Result<RepoReviewRequest> {
    let rollup = node.commits.nodes.first().and_then(|node| node.commit.status_check_rollup.as_ref());
    let has_placeholder_comment = node
        .comments
        .nodes
        .iter()
        .chain(&node.reviews.nodes)
        .chain(node.review_threads.nodes.iter().flat_map(|thread| &thread.comments.nodes))
        .any(|comment| is_stdin_placeholder_body(&comment.body));
    Ok(RepoReviewRequest {
        id: node.number.to_string(),
        reference: format!("#{}", node.number),
        title: node.title,
        url: node.url,
        body: Some(node.body).filter(|body| !body.is_empty()),
        kind: ReviewRequestKind::PullRequest,
        state: map_state(&node.state)?,
        source_branch: node.head_ref_name,
        target_branch: node.base_ref_name,
        from_fork: node.is_cross_repository,
        head_sha: node.head_ref_oid,
        ci_state: map_ci_state(rollup.map(|rollup| rollup.state.as_str()))?,
        has_conflicts: node.mergeable == "CONFLICTING",
        needs_rebase: node.merge_state_status == "BEHIND" || node.viewer_can_update_branch,
        merge_state_known: node.mergeable != "UNKNOWN" && node.merge_state_status != "UNKNOWN",
        rebase_in_progress: false,
        rebase_error: None,
        human_approved_at: latest_human_approval_at(node.number, node.latest_opinionated_reviews, viewer_login)?,
        has_unresolved_comments: node.review_threads.nodes.iter().any(|thread| !thread.is_resolved),
        has_placeholder_comment,
    })
}

fn owner_and_name(repo: &str) -> anyhow::Result<(&str, &str)> {
    repo.split_once('/').with_context(|| format!("GitHub repository {repo} is not in owner/repo format"))
}

fn pull_request_number(repo: &str, id: &str) -> anyhow::Result<u64> {
    id.parse().with_context(|| format!("GitHub pull request id {id:?} of {repo} is not a number"))
}

pub struct GithubForge {
    http: Client,
    api_base: String,
    tokens: ForgeTokens,
    load_configurations: LoadConfigurations,
    repos: RepoCache,
    pub(super) viewer_login: OnceCell<String>,
    pub(super) merge_login: OnceCell<String>,
}

impl GithubForge {
    pub fn new(
        http: Client,
        api_base: impl Into<String>,
        tokens: ForgeTokens,
        load_configurations: LoadConfigurations,
        clock: Arc<dyn Clock>,
    ) -> Self {
        GithubForge {
            http,
            api_base: api_base.into(),
            tokens,
            load_configurations,
            repos: RepoCache::new(clock),
            viewer_login: OnceCell::new(),
            merge_login: OnceCell::new(),
        }
    }

    pub async fn list_repos(&self) -> anyhow::Result<Vec<Repo>> {
        if let Some(repos) = self.repos.fresh() {
            return Ok(repos);
        }
        let pages = collect_pages(|page| {
            let path = format!("/user/repos?per_page={PER_PAGE}&page={page}&sort=updated");
            async move { self.list::<RepoPayload>(&path).await }
        })
        .await?;
        let repos: Vec<Repo> = pages
            .items
            .into_iter()
            .map(|repo| Repo {
                full_name: repo.full_name,
                description: repo.description,
                private: repo.private,
                default_branch: Some(repo.default_branch),
            })
            .collect();
        self.repos.store(&repos);
        Ok(repos)
    }

    async fn request(
        &self,
        token: &ForgeToken,
        method: Method,
        path: &str,
        accept: &str,
        body: Option<&Value>,
        timeout: Duration,
    ) -> anyhow::Result<ApiResponse> {
        let sends_empty_body = body.is_none() && method != Method::GET;
        let mut request = self
            .http
            .request(method, format!("{}{path}", self.api_base))
            .bearer_auth(&token.value)
            .header(ACCEPT, accept);
        if let Some(body) = body {
            request = request.json(body);
        }
        if sends_empty_body {
            request = request.header(CONTENT_LENGTH, 0);
        }
        send(NAME, request, timeout).await
    }

    async fn list<T: DeserializeOwned>(&self, path: &str) -> anyhow::Result<Vec<T>> {
        let response = self.request(&self.tokens.agent, Method::GET, path, JSON_ACCEPT, None, REQUEST_TIMEOUT).await?;
        if !response.status.is_success() {
            bail!("GitHub API error: {}", response.status_line());
        }
        response.json()
    }

    async fn rest(
        &self,
        token: &ForgeToken,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> anyhow::Result<ApiResponse> {
        let response = self.request(token, method, path, JSON_ACCEPT, body.as_ref(), REQUEST_TIMEOUT).await?;
        if !response.status.is_success() {
            bail!("GitHub API error (using {}): {}: {}", token.env_name, response.status_line(), response.text);
        }
        Ok(response)
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> anyhow::Result<T> {
        self.rest(&self.tokens.agent, Method::GET, path, None).await?.json()
    }

    async fn graphql<T: DeserializeOwned>(&self, query: &str, variables: Value) -> anyhow::Result<T> {
        let body = json!({ "query": query, "variables": variables });
        let response = self
            .request(&self.tokens.agent, Method::POST, "/graphql", GRAPHQL_ACCEPT, Some(&body), REQUEST_TIMEOUT)
            .await?;
        if !response.status.is_success() {
            bail!("GitHub API error: {}", response.status_line());
        }
        let errors = response.json::<GraphqlErrors>()?.errors.unwrap_or_default();
        if !errors.is_empty() {
            let messages: Vec<String> = errors.into_iter().map(|error| error.message).collect();
            bail!("GitHub GraphQL error: {}", messages.join("; "));
        }
        response
            .json::<GraphqlData<T>>()?
            .data
            .ok_or_else(|| anyhow!("GitHub GraphQL error: response contained no data"))
    }

    async fn viewer_login(&self) -> anyhow::Result<&String> {
        self.viewer_login
            .get_or_try_init(async || Ok(self.graphql::<ViewerData>(VIEWER_QUERY, json!({})).await?.viewer.login))
            .await
    }

    async fn merge_login(&self) -> anyhow::Result<&String> {
        self.merge_login
            .get_or_try_init(async || {
                let response = self.rest(&self.tokens.merge, Method::GET, "/user", None).await?;
                Ok(response.json::<Account>()?.login)
            })
            .await
    }

    async fn open_pull_requests<T: DeserializeOwned>(&self, query: &str, repo: &str) -> anyhow::Result<Vec<T>> {
        let (owner, name) = owner_and_name(repo)?;
        let mut pull_requests = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let variables = json!({ "owner": owner, "name": name, "cursor": cursor });
            let page = self
                .graphql::<RepositoryData<PullRequests<T>>>(query, variables)
                .await?
                .repository
                .with_context(|| format!("GitHub repository not found: {repo}"))?
                .pull_requests;
            pull_requests.extend(page.nodes);
            if !page.page_info.has_next_page {
                break;
            }
            cursor = page.page_info.end_cursor;
        }
        Ok(pull_requests)
    }

    async fn tree_sha(&self, repo: &str, sha: &str) -> anyhow::Result<String> {
        let commit: CommitPayload = self.get(&format!("/repos/{repo}/git/commits/{sha}")).await?;
        non_empty(commit.tree.and_then(|tree| tree.sha))
            .with_context(|| format!("GitHub commit {repo}@{sha} reported no tree sha"))
    }

    async fn require_head(&self, repo: &str, id: &str, target: RestackTarget<'_>) -> anyhow::Result<PullRequestHead> {
        let pull_request: PullRequestPayload = self.get(&format!("/repos/{repo}/pulls/{id}")).await?;
        let PullRequestPayload { title: Some(title), head: Some(HeadPayload { branch: Some(branch), sha: Some(sha) }) } =
            pull_request
        else {
            bail!("GitHub pull request {repo}#{id} reported no title, head branch or head sha");
        };
        let RestackTarget { head_sha, onto_sha } = target;
        if sha != head_sha {
            bail!("{repo}#{id} moved from {head_sha} to {sha} while it was being restacked onto {onto_sha}");
        }
        Ok(PullRequestHead { title, branch })
    }

    async fn reviews(&self, repo: &str, id: &str) -> anyhow::Result<Vec<ReviewPayload>> {
        let pages = collect_pages(|page| {
            let path = format!("/repos/{repo}/pulls/{id}/reviews?per_page={PER_PAGE}&page={page}");
            async move { self.get::<Vec<ReviewPayload>>(&path).await }
        })
        .await?;
        if pages.truncated {
            bail!("{repo}#{id} has more than {} reviews", MAX_PAGES * PER_PAGE);
        }
        Ok(pages.items)
    }
}

#[async_trait]
impl Forge for GithubForge {
    async fn list_work_items(&self, repo: &str) -> anyhow::Result<Vec<RepoWorkItem>> {
        let pages = collect_pages(|page| {
            let path = format!("/repos/{repo}/issues?state=open&per_page={PER_PAGE}&page={page}");
            async move { self.list::<IssuePayload>(&path).await }
        })
        .await?;
        Ok(pages
            .items
            .into_iter()
            .filter(|issue| issue.pull_request.is_none())
            .map(|issue| RepoWorkItem {
                id: issue.number.to_string(),
                reference: format!("#{}", issue.number),
                title: issue.title,
                url: issue.html_url,
                body: issue.body,
                kind: WorkItemKind::Issue,
            })
            .collect())
    }

    async fn list_review_requests(&self, repo: &str) -> anyhow::Result<Vec<RepoReviewRequest>> {
        let viewer_login = self.viewer_login().await?;
        self.open_pull_requests(PULL_REQUESTS_QUERY, repo)
            .await?
            .into_iter()
            .map(|node| map_pull_request(node, viewer_login))
            .collect()
    }

    async fn list_approvals(&self, repo: &str, ids: &[String]) -> anyhow::Result<Vec<ReviewRequestApproval>> {
        let viewer_login = self.viewer_login().await?;
        let wanted: HashSet<&String> = ids.iter().collect();
        self.open_pull_requests::<ApprovalNode>(PULL_REQUEST_APPROVALS_QUERY, repo)
            .await?
            .into_iter()
            .filter(|node| wanted.contains(&node.number.to_string()))
            .map(|node| {
                Ok(ReviewRequestApproval {
                    id: node.number.to_string(),
                    reference: format!("#{}", node.number),
                    head_sha: node.head_ref_oid,
                    from_fork: node.is_cross_repository,
                    human_approved_at: latest_human_approval_at(
                        node.number,
                        node.latest_opinionated_reviews,
                        viewer_login,
                    )?,
                })
            })
            .collect()
    }

    async fn get_review_request(&self, repo: &str, id: &str) -> anyhow::Result<RepoReviewRequest> {
        let (owner, name) = owner_and_name(repo)?;
        let number = pull_request_number(repo, id)?;
        let viewer_login = self.viewer_login().await?;
        let variables = json!({ "owner": owner, "name": name, "number": number });
        let node = self
            .graphql::<RepositoryData<SinglePullRequest<PullRequestNode>>>(PULL_REQUEST_QUERY, variables)
            .await?
            .repository
            .and_then(|repository| repository.pull_request)
            .with_context(|| format!("GitHub pull request not found: {repo}#{id}"))?;
        map_pull_request(node, viewer_login)
    }

    async fn get_closing_work_item_references(&self, repo: &str, id: &str) -> anyhow::Result<Vec<String>> {
        let (owner, name) = owner_and_name(repo)?;
        let number = pull_request_number(repo, id)?;
        let mut references = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let variables = json!({ "owner": owner, "name": name, "number": number, "cursor": cursor });
            let page = self
                .graphql::<RepositoryData<SinglePullRequest<ClosingIssues>>>(CLOSING_ISSUES_QUERY, variables)
                .await?
                .repository
                .and_then(|repository| repository.pull_request)
                .with_context(|| format!("GitHub pull request not found: {repo}#{id}"))?
                .closing_issues_references;
            references.extend(
                page.nodes
                    .iter()
                    .filter(|issue| issue.repository.name_with_owner.to_lowercase() == repo.to_lowercase())
                    .map(|issue| format!("#{}", issue.number)),
            );
            if !page.page_info.has_next_page {
                return Ok(references);
            }
            cursor = page.page_info.end_cursor;
        }
        bail!("{repo}#{id} closes more than {} issues", MAX_PAGES * CLOSING_ISSUES_PER_PAGE)
    }

    async fn get_diff_hash(&self, repo: &str, id: &str) -> anyhow::Result<Option<String>> {
        let path = format!("/repos/{repo}/pulls/{id}");
        let response = self.request(&self.tokens.agent, Method::GET, &path, DIFF_ACCEPT, None, DIFF_TIMEOUT).await?;
        if response.status == StatusCode::NOT_ACCEPTABLE {
            eprintln!(
                "GitHub refused to render the diff of {repo}#{id} ({}); treating it as changed",
                response.status_line()
            );
            return Ok(None);
        }
        if !response.status.is_success() {
            bail!("GitHub API error: {}: {}", response.status_line(), response.text);
        }
        Ok(Some(hash_diff_text(&response.text)))
    }

    async fn rebase(&self, repo: &str, id: &str) -> anyhow::Result<()> {
        let path = format!("/repos/{repo}/pulls/{id}/update-branch");
        self.rest(&self.tokens.agent, Method::PUT, &path, None).await?;
        Ok(())
    }

    async fn approve(&self, repo: &str, id: &str, head_sha: &str) -> anyhow::Result<()> {
        let path = format!("/repos/{repo}/pulls/{id}/reviews");
        let body = json!({ "commit_id": head_sha, "event": "APPROVE" });
        self.rest(&self.tokens.merge, Method::POST, &path, Some(body)).await?;
        Ok(())
    }

    async fn unapprove(&self, repo: &str, id: &str) -> anyhow::Result<()> {
        let (merge_login, reviews) = tokio::try_join!(self.merge_login(), self.reviews(repo, id))?;
        for review in reviews {
            if review.state != "APPROVED" || review.user.is_none_or(|user| user.login != *merge_login) {
                continue;
            }
            let path = format!("/repos/{repo}/pulls/{id}/reviews/{}/dismissals", review.id);
            let body = json!({ "message": "Approval revoked in Code Remote Control", "event": "DISMISS" });
            self.rest(&self.tokens.merge, Method::PUT, &path, Some(body)).await?;
        }
        Ok(())
    }

    async fn merge(&self, repo: &str, id: &str) -> anyhow::Result<String> {
        let merge_method = (self.load_configurations)().await?.merge_method.unwrap_or(MergeMethod::Merge);
        let path = format!("/repos/{repo}/pulls/{id}/merge");
        let body = json!({ "merge_method": merge_method });
        let merged: ShaPayload = self.rest(&self.tokens.merge, Method::PUT, &path, Some(body)).await?.json()?;
        non_empty(merged.sha)
            .with_context(|| format!("GitHub merged {repo}#{id} without reporting the resulting commit sha"))
    }

    async fn retarget(&self, repo: &str, id: &str, branch: &str) -> anyhow::Result<()> {
        let path = format!("/repos/{repo}/pulls/{id}");
        self.rest(&self.tokens.agent, Method::PATCH, &path, Some(json!({ "base": branch }))).await?;
        Ok(())
    }

    async fn get_default_branch(&self, repo: &str) -> anyhow::Result<String> {
        let repository: DefaultBranchPayload = self.get(&format!("/repos/{repo}")).await?;
        non_empty(repository.default_branch)
            .with_context(|| format!("GitHub repository {repo} reported no default branch"))
    }

    async fn get_branch_sha(&self, repo: &str, branch: &str) -> anyhow::Result<String> {
        let payload: BranchPayload =
            self.get(&format!("/repos/{repo}/branches/{}", encode_uri_component(branch))).await?;
        non_empty(payload.commit.and_then(|commit| commit.sha))
            .with_context(|| format!("GitHub branch {repo}@{branch} reported no commit sha"))
    }

    async fn have_same_tree(&self, repo: &str, sha_a: &str, sha_b: &str) -> anyhow::Result<bool> {
        let (tree_a, tree_b) = tokio::try_join!(self.tree_sha(repo, sha_a), self.tree_sha(repo, sha_b))?;
        Ok(tree_a == tree_b)
    }

    async fn restack_onto(&self, repo: &str, id: &str, target: RestackTarget<'_>) -> anyhow::Result<String> {
        let PullRequestHead { title, .. } = self.require_head(repo, id, target).await?;
        let tree = self.tree_sha(repo, target.head_sha).await?;
        let commit = json!({ "message": title, "tree": tree, "parents": [target.onto_sha] });
        let created: ShaPayload = self
            .rest(&self.tokens.agent, Method::POST, &format!("/repos/{repo}/git/commits"), Some(commit))
            .await?
            .json()?;
        let sha = non_empty(created.sha)
            .with_context(|| format!("GitHub created the restacked commit of {repo}#{id} without reporting its sha"))?;
        let PullRequestHead { branch, .. } = self.require_head(repo, id, target).await?;
        let branch: Vec<String> = branch.split('/').map(encode_uri_component).collect();
        let path = format!("/repos/{repo}/git/refs/heads/{}", branch.join("/"));
        self.rest(&self.tokens.agent, Method::PATCH, &path, Some(json!({ "sha": sha, "force": true }))).await?;
        Ok(sha)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GITHUB_MAX_QUERY_NODES: u64 = 500_000;

    fn node() -> Value {
        json!({
            "number": 12,
            "title": "Add widgets",
            "url": "https://github.com/acme/widgets/pull/12",
            "body": "body",
            "state": "OPEN",
            "headRefName": "feature/widgets",
            "baseRefName": "main",
            "isCrossRepository": false,
            "headRefOid": "abc123",
            "mergeable": "MERGEABLE",
            "mergeStateStatus": "CLEAN",
            "viewerCanUpdateBranch": false,
            "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "SUCCESS" } } }] },
            "comments": { "nodes": [] },
            "reviews": { "nodes": [] },
            "reviewThreads": { "nodes": [] },
            "latestOpinionatedReviews": { "nodes": [] },
        })
    }

    fn try_mapped(overrides: Value) -> anyhow::Result<RepoReviewRequest> {
        let mut node = node();
        node.as_object_mut().unwrap().extend(overrides.as_object().unwrap().clone());
        map_pull_request(serde_json::from_value(node).unwrap(), "bot-login")
    }

    fn mapped(overrides: Value) -> RepoReviewRequest {
        try_mapped(overrides).unwrap()
    }

    fn reviewed(reviews: Value) -> Value {
        json!({ "latestOpinionatedReviews": { "nodes": reviews } })
    }

    fn approval(login: &str, submitted_at: &str) -> Value {
        json!({ "state": "APPROVED", "submittedAt": submitted_at, "author": { "login": login } })
    }

    #[test]
    fn maps_rollup_states_to_ci_states() {
        for (rollup, expected) in [
            (None, ReviewRequestCiState::None),
            (Some("SUCCESS"), ReviewRequestCiState::Success),
            (Some("FAILURE"), ReviewRequestCiState::Failed),
            (Some("ERROR"), ReviewRequestCiState::Failed),
            (Some("PENDING"), ReviewRequestCiState::Running),
            (Some("EXPECTED"), ReviewRequestCiState::Running),
        ] {
            assert_eq!(map_ci_state(rollup).unwrap(), expected);
        }
    }

    #[test]
    fn throws_on_an_unknown_rollup_state() {
        assert_eq!(
            map_ci_state(Some("SOMETHING_NEW")).unwrap_err().to_string(),
            "Unknown GitHub status check rollup state: SOMETHING_NEW"
        );
    }

    #[test]
    fn maps_pull_request_states() {
        assert_eq!(map_state("OPEN").unwrap(), ReviewRequestState::Open);
        assert_eq!(map_state("MERGED").unwrap(), ReviewRequestState::Merged);
        assert_eq!(map_state("CLOSED").unwrap(), ReviewRequestState::Closed);
        assert_eq!(map_state("NEW").unwrap_err().to_string(), "Unknown GitHub pull request state: NEW");
    }

    #[test]
    fn maps_a_clean_green_reviewed_pull_request() {
        assert_eq!(
            serde_json::to_value(mapped(json!({}))).unwrap(),
            json!({
                "id": "12",
                "reference": "#12",
                "title": "Add widgets",
                "url": "https://github.com/acme/widgets/pull/12",
                "body": "body",
                "kind": "pull_request",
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
                "humanApprovedAt": null,
                "hasUnresolvedComments": false,
                "hasPlaceholderComment": false,
            })
        );
        assert_eq!(mapped(json!({ "body": "" })).body, None);
    }

    #[test]
    fn detects_conflicts_divergence_and_unresolved_threads() {
        let item = mapped(json!({
            "mergeable": "CONFLICTING",
            "mergeStateStatus": "DIRTY",
            "reviewThreads": { "nodes": [
                { "isResolved": true, "comments": { "nodes": [{ "body": "looks good" }] } },
                { "isResolved": false, "comments": { "nodes": [{ "body": "please rename this" }] } },
            ] },
        }));
        assert!(item.has_conflicts);
        assert!(!item.needs_rebase);
        assert!(item.has_unresolved_comments);
    }

    #[test]
    fn maps_the_head_branch_and_flags_pull_requests_from_forks() {
        let item = mapped(json!({ "headRefName": "fix/thing", "isCrossRepository": true }));
        assert_eq!(item.source_branch, "fix/thing");
        assert!(item.from_fork);
    }

    #[test]
    fn requests_the_head_branch_and_fork_flag_in_both_pull_request_queries() {
        for query in [PULL_REQUEST_QUERY, PULL_REQUESTS_QUERY] {
            assert!(query.contains("headRefName") && query.contains("isCrossRepository"));
        }
    }

    #[test]
    fn flags_a_pr_behind_its_base_branch_as_needing_rebase() {
        let item = mapped(json!({ "mergeStateStatus": "BEHIND" }));
        assert!(item.needs_rebase && !item.has_conflicts);
    }

    #[test]
    fn flags_a_behind_pr_as_needing_rebase_whatever_merge_state_it_reports() {
        for status in ["BLOCKED", "CLEAN"] {
            let item = mapped(json!({ "mergeStateStatus": status, "viewerCanUpdateBranch": true }));
            assert!(item.needs_rebase && !item.has_conflicts, "{status}");
        }
    }

    #[test]
    fn treats_unknown_mergeability_as_unsettled_never_as_clean() {
        assert!(!mapped(json!({ "mergeable": "UNKNOWN" })).merge_state_known);
        assert!(!mapped(json!({ "mergeStateStatus": "UNKNOWN" })).merge_state_known);
    }

    #[test]
    fn maps_a_missing_status_check_rollup_to_ci_state_none() {
        let item = mapped(json!({ "commits": { "nodes": [{ "commit": { "statusCheckRollup": null } }] } }));
        assert_eq!(item.ci_state, ReviewRequestCiState::None);
        assert_eq!(mapped(json!({ "commits": { "nodes": [] } })).ci_state, ReviewRequestCiState::None);
    }

    #[test]
    fn counts_an_approval_only_when_it_is_not_from_the_tokens_own_account() {
        let at = "2026-03-01T12:00:00Z";
        assert_eq!(mapped(reviewed(json!([approval("bot-login", at)]))).human_approved_at, None);

        let changes_requested = json!({
            "state": "CHANGES_REQUESTED", "submittedAt": "2026-03-01T13:00:00Z", "author": { "login": "reviewer" },
        });
        let human = mapped(reviewed(json!([changes_requested, approval("human", at)])));
        assert_eq!(human.human_approved_at.as_deref(), Some(at));

        let ghost = json!({ "state": "APPROVED", "submittedAt": at, "author": null });
        assert_eq!(mapped(reviewed(json!([ghost]))).human_approved_at, None);
    }

    #[test]
    fn rejects_a_human_approval_without_a_submission_time() {
        let undated = json!({ "state": "APPROVED", "submittedAt": null, "author": { "login": "alice" } });
        assert_eq!(
            try_mapped(reviewed(json!([undated]))).unwrap_err().to_string(),
            "#12 has an APPROVED review by alice without a submittedAt"
        );
    }

    #[test]
    fn reports_the_latest_of_several_human_approvals() {
        let item = mapped(reviewed(json!([
            approval("alice", "2026-03-01T12:00:00Z"),
            approval("bob", "2026-03-02T09:00:00Z"),
            approval("carol", "2026-03-01T18:00:00Z"),
        ])));
        assert_eq!(item.human_approved_at.as_deref(), Some("2026-03-02T09:00:00Z"));
    }

    #[test]
    fn flags_a_comment_whose_whole_body_is_a_stdin_placeholder_wherever_it_was_left() {
        for overrides in [
            json!({ "comments": { "nodes": [{ "body": "Looks good" }, { "body": "@-" }] } }),
            json!({ "reviews": { "nodes": [{ "body": "" }, { "body": "@-" }] } }),
            json!({ "reviewThreads": { "nodes": [
                { "isResolved": false, "comments": { "nodes": [{ "body": "rename this" }, { "body": "-" }] } },
            ] } }),
        ] {
            assert!(mapped(overrides.clone()).has_placeholder_comment, "{overrides}");
        }
    }

    #[test]
    fn does_not_mistake_an_approval_with_no_summary_text_for_a_placeholder() {
        assert!(!mapped(json!({ "reviews": { "nodes": [{ "body": "" }] } })).has_placeholder_comment);
    }

    #[test]
    fn leaves_real_comments_unflagged() {
        let item = mapped(json!({
            "comments": { "nodes": [{ "body": "Pass the body with `@-` only to `gh api`" }] },
            "reviewThreads": { "nodes": [
                { "isResolved": false, "comments": { "nodes": [{ "body": "- rename this\n- and this" }] } },
            ] },
        }));
        assert!(!item.has_placeholder_comment);
    }

    #[test]
    fn asks_only_for_what_an_approval_needs() {
        let query = PULL_REQUEST_APPROVALS_QUERY;
        for field in ["number", "headRefOid", "isCrossRepository", "latestOpinionatedReviews"] {
            assert!(query.contains(field), "{field}");
        }
        for field in ["reviewThreads", "comments", "statusCheckRollup", "mergeable", "body"] {
            assert!(!query.contains(field), "{field}");
        }
        assert!(query.contains("pullRequests(states: OPEN, first: 100,"));
        assert!(query.contains("latestOpinionatedReviews(first: 100)"));
    }

    fn page_size(arguments: &str) -> Option<u64> {
        arguments.split(',').find_map(|argument| {
            let (name, value) = argument.split_once(':')?;
            matches!(name.trim(), "first" | "last").then(|| value.trim().parse().unwrap())
        })
    }

    fn count_requested_nodes(query: &str) -> u64 {
        let (mut multipliers, mut pending, mut total) = (vec![1], 1, 0);
        let mut rest = query;
        while let Some(start) = rest.find(['(', '{', '}']) {
            let token = rest.as_bytes()[start];
            rest = &rest[start + 1..];
            match token {
                b'{' => {
                    multipliers.push(multipliers.last().unwrap() * pending);
                    pending = 1;
                }
                b'}' => {
                    multipliers.pop();
                }
                _ => {
                    let (arguments, after) = rest.split_once(')').unwrap();
                    rest = after;
                    if let Some(size) = page_size(arguments) {
                        pending = size;
                        total += multipliers.last().unwrap() * size;
                    }
                }
            }
        }
        total
    }

    #[test]
    fn counts_nested_connection_nodes_the_way_github_does() {
        assert_eq!(count_requested_nodes("query { a(first: 10) { nodes { b(last: 20) { nodes { c } } } } }"), 210);
    }

    #[test]
    fn keeps_every_query_within_githubs_node_limit() {
        for query in [PULL_REQUESTS_QUERY, PULL_REQUEST_QUERY, PULL_REQUEST_APPROVALS_QUERY] {
            assert!(count_requested_nodes(query) < GITHUB_MAX_QUERY_NODES, "{query}");
        }
    }

    #[test]
    fn keeps_the_approval_poll_far_cheaper_than_the_full_list() {
        assert!(count_requested_nodes(PULL_REQUEST_APPROVALS_QUERY) * 10 < count_requested_nodes(PULL_REQUESTS_QUERY));
    }
}
