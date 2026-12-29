use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RepoSource {
    Github,
    Gitlab,
}

impl RepoSource {
    pub fn as_str(self) -> &'static str {
        match self {
            RepoSource::Github => "github",
            RepoSource::Gitlab => "gitlab",
        }
    }
}

impl std::fmt::Display for RepoSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoRef {
    pub repo_source: RepoSource,
    pub repo_full_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Repo {
    pub full_name: String,
    pub description: Option<String>,
    pub private: bool,
    pub default_branch: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkItemKind {
    Issue,
    WorkItem,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoWorkItem {
    pub id: String,
    pub reference: String,
    pub title: String,
    pub url: String,
    pub body: Option<String>,
    pub kind: WorkItemKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReviewRequestState {
    Open,
    Merged,
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReviewRequestCiState {
    None,
    Pending,
    Running,
    Success,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewRequestKind {
    PullRequest,
    MergeRequest,
}

impl ReviewRequestKind {
    pub fn noun(self) -> &'static str {
        match self {
            ReviewRequestKind::PullRequest => "pull request",
            ReviewRequestKind::MergeRequest => "merge request",
        }
    }

    pub fn source(self) -> RepoSource {
        match self {
            ReviewRequestKind::PullRequest => RepoSource::Github,
            ReviewRequestKind::MergeRequest => RepoSource::Gitlab,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoReviewRequest {
    pub id: String,
    pub reference: String,
    pub title: String,
    pub url: String,
    pub body: Option<String>,
    pub kind: ReviewRequestKind,
    pub state: ReviewRequestState,
    pub source_branch: String,
    pub target_branch: String,
    pub from_fork: bool,
    pub head_sha: String,
    pub ci_state: ReviewRequestCiState,
    pub has_conflicts: bool,
    pub needs_rebase: bool,
    pub merge_state_known: bool,
    pub rebase_in_progress: bool,
    pub rebase_error: Option<String>,
    pub human_approved_at: Option<String>,
    pub has_unresolved_comments: bool,
    pub has_placeholder_comment: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachableReviewRequest {
    pub review_request: RepoReviewRequest,
    pub work_items: Vec<RepoWorkItem>,
    pub unusable_reason: Option<String>,
}
