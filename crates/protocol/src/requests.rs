use serde::{Deserialize, Serialize};

use crate::forge::RepoRef;
use crate::task::{ConfigByStep, PartialConfigByStep, TaskConfigChoice};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateContainerRequest {
    #[serde(flatten)]
    pub repo: RepoRef,
    pub config_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initial_prompt: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateContainersRequest {
    #[serde(flatten)]
    pub repo: RepoRef,
    pub config_name: String,
    pub prompts: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateTasksRequest {
    #[serde(flatten)]
    pub repo: RepoRef,
    pub work_item_ids: Vec<String>,
    #[serde(flatten)]
    pub config: TaskConfigChoice,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateTaskFromTextRequest {
    #[serde(flatten)]
    pub repo: RepoRef,
    pub text: String,
    #[serde(flatten)]
    pub config: TaskConfigChoice,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachTaskRequest {
    #[serde(flatten)]
    pub repo: RepoRef,
    pub review_request_id: String,
    pub work_item_id: String,
    #[serde(flatten)]
    pub config: TaskConfigChoice,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PhaseRequest {
    Paused,
    Resume,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalRequest {
    Revoke,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReleaseCandidateRequest {
    Remove,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<PhaseRequest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub discard_container: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval: Option<ApprovalRequest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_candidate: Option<ReleaseCandidateRequest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_by_step: Option<PartialConfigByStep>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateQuickPromptRequest {
    #[serde(flatten)]
    pub repo: RepoRef,
    pub text: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct QuickPromptPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub perpetual: Option<bool>,
    #[serde(flatten)]
    pub config: TaskConfigChoice,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WatchRepoRequest {
    #[serde(flatten)]
    pub repo: RepoRef,
    #[serde(flatten)]
    pub config: TaskConfigChoice,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WatchedRepoPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paused: Option<bool>,
    #[serde(flatten)]
    pub config: TaskConfigChoice,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveConfigTemplateRequest {
    pub name: String,
    pub config_by_step: ConfigByStep,
}
