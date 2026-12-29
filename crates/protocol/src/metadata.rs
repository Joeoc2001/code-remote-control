use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ForgeProvider {
    Github,
    Gitlab,
    None,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewRequestStatus {
    pub id: String,
    pub title: String,
    pub url: String,
    pub state: String,
    pub is_draft: bool,
    pub source_branch: String,
    pub target_branch: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PipelineStatus {
    pub status: String,
    pub url: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InstanceState {
    Working,
    Waiting,
    AwaitingBackground,
    Finished,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PendingTaskKind {
    Shell,
    Monitor,
    Agent,
    Remote,
}

impl PendingTaskKind {
    pub fn as_str(self) -> &'static str {
        match self {
            PendingTaskKind::Shell => "shell",
            PendingTaskKind::Monitor => "monitor",
            PendingTaskKind::Agent => "agent",
            PendingTaskKind::Remote => "remote",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingTask {
    pub id: String,
    pub kind: PendingTaskKind,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceStatus {
    pub state: InstanceState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_tasks: Option<Vec<PendingTask>>,
    pub updated_at: Option<String>,
    pub last_activity_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContainerCodeStatus {
    pub branch: String,
    pub commit_sha: String,
    pub head_sha: String,
    pub org_name: Option<String>,
    pub repo_name: Option<String>,
    pub provider: ForgeProvider,
    pub current_task_description: Option<String>,
    pub created_issue_url: Option<String>,
    pub is_material_change: Option<bool>,
    pub review_request: Option<ReviewRequestStatus>,
    pub pipeline: Option<PipelineStatus>,
    #[serde(default)]
    pub warnings: Vec<String>,
    pub updated_at: String,
}
