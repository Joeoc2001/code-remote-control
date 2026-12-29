use std::ops::{Index, IndexMut};

use indexmap::IndexMap;
use serde::{Deserialize, Deserializer, Serialize};

use crate::forge::{RepoRef, RepoSource, RepoWorkItem};

fn nullable<'de, T: Deserialize<'de>, D: Deserializer<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    Option::deserialize(deserializer)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStep {
    CreateIssue,
    Implement,
    FixCi,
    Rebase,
    Review,
    AddressComments,
}

pub const TASK_STEPS: [TaskStep; 6] = [
    TaskStep::CreateIssue,
    TaskStep::Implement,
    TaskStep::FixCi,
    TaskStep::Rebase,
    TaskStep::Review,
    TaskStep::AddressComments,
];

impl TaskStep {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskStep::CreateIssue => "create_issue",
            TaskStep::Implement => "implement",
            TaskStep::FixCi => "fix_ci",
            TaskStep::Rebase => "rebase",
            TaskStep::Review => "review",
            TaskStep::AddressComments => "address_comments",
        }
    }

    pub fn parse(name: &str) -> Option<TaskStep> {
        TASK_STEPS.into_iter().find(|step| step.as_str() == name)
    }
}

impl std::fmt::Display for TaskStep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PerStep<T: Default> {
    pub create_issue: T,
    pub implement: T,
    pub fix_ci: T,
    pub rebase: T,
    pub review: T,
    pub address_comments: T,
}

impl<T: Default> PerStep<T> {
    pub fn from_fn(mut value: impl FnMut(TaskStep) -> T) -> Self {
        PerStep {
            create_issue: value(TaskStep::CreateIssue),
            implement: value(TaskStep::Implement),
            fix_ci: value(TaskStep::FixCi),
            rebase: value(TaskStep::Rebase),
            review: value(TaskStep::Review),
            address_comments: value(TaskStep::AddressComments),
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (TaskStep, &T)> {
        TASK_STEPS.into_iter().map(|step| (step, &self[step]))
    }
}

impl<T: Default> Index<TaskStep> for PerStep<T> {
    type Output = T;

    fn index(&self, step: TaskStep) -> &T {
        match step {
            TaskStep::CreateIssue => &self.create_issue,
            TaskStep::Implement => &self.implement,
            TaskStep::FixCi => &self.fix_ci,
            TaskStep::Rebase => &self.rebase,
            TaskStep::Review => &self.review,
            TaskStep::AddressComments => &self.address_comments,
        }
    }
}

impl<T: Default> IndexMut<TaskStep> for PerStep<T> {
    fn index_mut(&mut self, step: TaskStep) -> &mut T {
        match step {
            TaskStep::CreateIssue => &mut self.create_issue,
            TaskStep::Implement => &mut self.implement,
            TaskStep::FixCi => &mut self.fix_ci,
            TaskStep::Rebase => &mut self.rebase,
            TaskStep::Review => &mut self.review,
            TaskStep::AddressComments => &mut self.address_comments,
        }
    }
}

pub type ConfigByStep = PerStep<String>;
pub type PartialConfigByStep = IndexMap<TaskStep, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskPhase {
    Spawning,
    AgentRunning,
    WaitingCi,
    Rebasing,
    WaitingApproval,
    WaitingRelease,
    Merging,
    CheckingClosure,
    Merged,
    Failed,
    Paused,
}

impl TaskPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskPhase::Spawning => "spawning",
            TaskPhase::AgentRunning => "agent_running",
            TaskPhase::WaitingCi => "waiting_ci",
            TaskPhase::Rebasing => "rebasing",
            TaskPhase::WaitingApproval => "waiting_approval",
            TaskPhase::WaitingRelease => "waiting_release",
            TaskPhase::Merging => "merging",
            TaskPhase::CheckingClosure => "checking_closure",
            TaskPhase::Merged => "merged",
            TaskPhase::Failed => "failed",
            TaskPhase::Paused => "paused",
        }
    }
}

impl std::fmt::Display for TaskPhase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FinishedObservation {
    pub head_sha: String,
    pub observed_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClosureNotice {
    pub closes_work_item: bool,
    pub sent_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskAttempt {
    pub step: TaskStep,
    pub container_id: Option<String>,
    pub head_sha_before: Option<String>,
    pub diff_hash_before: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub finished_observation: Option<FinishedObservation>,
    pub error: Option<String>,
    #[serde(default)]
    pub poke_count: u32,
    pub last_poked_at: Option<String>,
    pub resumed_at: Option<String>,
    pub is_material: Option<bool>,
    pub closure_notice: Option<ClosureNotice>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskApproval {
    pub approved_at: String,
    pub head_sha: String,
    #[serde(deserialize_with = "nullable")]
    pub diff_hash: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub carries_to: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub rebasing_from: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseCandidateVerification {
    pub head_sha: String,
    #[serde(deserialize_with = "nullable")]
    pub parent_head_sha: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseCandidateLanding {
    pub main_sha: String,
    pub head_sha: String,
    pub refused_head_sha: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseCandidateReleasing {
    pub started_at: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseState {
    #[default]
    Pending,
    Releasable,
    AwaitingApproval,
    Blocked,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseCandidate {
    pub entered_at: String,
    #[serde(default)]
    pub state: ReleaseState,
    #[serde(deserialize_with = "nullable")]
    pub verified: Option<ReleaseCandidateVerification>,
    #[serde(deserialize_with = "nullable")]
    pub landing: Option<ReleaseCandidateLanding>,
    pub releasing: Option<ReleaseCandidateReleasing>,
}

fn restack_agent_required_before_it_was_recorded() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskRestack {
    pub exclude_branches: Vec<String>,
    pub requested_at: String,
    #[serde(default = "restack_agent_required_before_it_was_recorded")]
    pub agent_required: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskForgeRebase {
    pub head_sha: String,
    pub requested_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskReviewRequestRef {
    pub id: String,
    pub url: String,
    pub source_branch: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskStage {
    pub review_request: TaskReviewRequestRef,
    pub started_at: String,
    pub merged_at: String,
    pub first_attempt_index: usize,
    pub attempt_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub id: String,
    pub repo_full_name: String,
    pub repo_source: RepoSource,
    pub work_item: Option<RepoWorkItem>,
    pub source_text: Option<String>,
    pub quick_prompt_id: Option<String>,
    pub watched_repo_id: Option<String>,
    pub created_issue_url: Option<String>,
    pub config_by_step: ConfigByStep,
    pub phase: TaskPhase,
    pub review_request: Option<TaskReviewRequestRef>,
    pub last_reviewed_sha: Option<String>,
    pub last_reviewed_diff_hash: Option<String>,
    pub approval: Option<TaskApproval>,
    pub approval_cancelled_at: Option<String>,
    pub release_candidate: Option<ReleaseCandidate>,
    pub restack: Option<TaskRestack>,
    pub forge_rebase: Option<TaskForgeRebase>,
    pub active_container_id: Option<String>,
    pub active_step: Option<TaskStep>,
    pub attempts_by_step: PerStep<u32>,
    pub attempts: Vec<TaskAttempt>,
    #[serde(default)]
    pub completed_stages: Vec<TaskStage>,
    #[serde(default)]
    pub stage_started_at: String,
    pub merged_at: Option<String>,
    pub consecutive_errors: u32,
    pub error: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl Task {
    pub fn repo(&self) -> RepoRef {
        RepoRef { repo_source: self.repo_source, repo_full_name: self.repo_full_name.clone() }
    }

    pub fn is_in(&self, repo: &RepoRef) -> bool {
        self.repo_source == repo.repo_source && self.repo_full_name == repo.repo_full_name
    }

    pub fn is_live(&self) -> bool {
        !matches!(self.phase, TaskPhase::Merged | TaskPhase::Failed)
    }

    pub fn is_schedulable(&self) -> bool {
        self.is_live() && self.phase != TaskPhase::Paused
    }

    pub fn is_releasing(&self) -> bool {
        self.release_candidate.as_ref().is_some_and(|candidate| candidate.releasing.is_some())
    }

    pub fn current_stage_first_attempt_index(&self) -> usize {
        self.completed_stages.last().map_or(0, |last| last.first_attempt_index + last.attempt_count)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigTemplate {
    pub id: String,
    pub name: String,
    pub config_by_step: ConfigByStep,
    pub built_in: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveConfigTemplateRequest {
    pub name: String,
    pub config_by_step: ConfigByStep,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickPrompt {
    pub id: String,
    pub repo_source: RepoSource,
    pub repo_full_name: String,
    pub text: String,
    pub created_at: String,
    #[serde(default)]
    pub perpetual: bool,
    pub config_by_step: Option<ConfigByStep>,
    #[serde(default)]
    pub review_request_ids: Vec<String>,
    pub last_launched_at: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchedRepo {
    pub id: String,
    pub repo_source: RepoSource,
    pub repo_full_name: String,
    pub created_at: String,
    pub config_by_step: ConfigByStep,
    pub paused: bool,
    pub seen_review_request_ids: Vec<String>,
    pub pending_since: IndexMap<String, String>,
    #[serde(deserialize_with = "nullable")]
    pub last_checked_at: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskConfigChoice {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_by_step: Option<PartialConfigByStep>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkItemError {
    pub work_item_id: String,
    pub error: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreateTasksResponse {
    pub tasks: Vec<Task>,
    pub errors: Vec<WorkItemError>,
}
