use anyhow::{anyhow, bail};
use async_trait::async_trait;
use crc_protocol::time::{Instant, parse_ms};
use crc_protocol::{
    RepoReviewRequest, RepoSource, ReviewRequestCiState, ReviewRequestState, Task, TaskAttempt, TaskPhase, TaskStep,
};

use crate::forge::body::is_stdin_placeholder_body;
use crate::tasks::release_candidates::restack_needs_agent;

pub const PER_STEP_SPAWN_CAP: u32 = 3;
pub const TOTAL_SPAWN_CAP: u32 = 12;
pub const REVIEW_CYCLE_CAP: usize = 3;
pub const NIT_THREAD_REVIEW_LIMIT: usize = 2;
pub const FORGE_REBASE_TIMEOUT_MS: i64 = 5 * 60 * 1000;

const _: () = assert!(NIT_THREAD_REVIEW_LIMIT < REVIEW_CYCLE_CAP);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StackPosition {
    Standalone,
    Bottom,
    Stacked,
}

#[derive(Clone, Debug)]
pub struct StackContext {
    pub position: StackPosition,
    pub desired_base: Option<String>,
    pub parent_settled: bool,
    pub release_in_progress: bool,
    pub now: Instant,
}

impl StackContext {
    pub fn standalone(now: Instant) -> Self {
        StackContext {
            position: StackPosition::Standalone,
            desired_base: None,
            parent_settled: true,
            release_in_progress: false,
            now,
        }
    }
}

#[async_trait]
pub trait ForgeFacts: Send + Sync {
    async fn diff_hash(&self) -> anyhow::Result<Option<String>>;
    async fn main_tip_sha(&self) -> anyhow::Result<String>;
    async fn same_tree(&self, sha_a: &str, sha_b: &str) -> anyhow::Result<bool>;
    async fn merges_by_squash(&self) -> anyhow::Result<bool>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskDecision {
    Noop { phase: Option<TaskPhase> },
    WaitForParent,
    Spawn { step: TaskStep, head_sha_before: Option<String>, diff_hash_before: Option<String> },
    MarkReviewed { head_sha: String, diff_hash: String },
    ForgeRebase { head_sha: String },
    ForgeRestack { head_sha: String, onto_sha: String },
    Retarget { branch: String },
    RecordApproval { head_sha: String, diff_hash: Option<String> },
    PinApproval { head_sha: String, diff_hash: Option<String> },
    RevokeApproval,
    Merge,
    MarkMerged,
    Fail { reason: String },
}

impl TaskDecision {
    pub fn reached_approval_stage(&self) -> bool {
        match self {
            TaskDecision::Merge
            | TaskDecision::RecordApproval { .. }
            | TaskDecision::PinApproval { .. }
            | TaskDecision::RevokeApproval => true,
            TaskDecision::Noop { phase } => *phase == Some(TaskPhase::WaitingApproval),
            TaskDecision::WaitForParent
            | TaskDecision::Spawn { .. }
            | TaskDecision::MarkReviewed { .. }
            | TaskDecision::ForgeRebase { .. }
            | TaskDecision::ForgeRestack { .. }
            | TaskDecision::Retarget { .. }
            | TaskDecision::MarkMerged
            | TaskDecision::Fail { .. } => false,
        }
    }
}

fn total_attempts(task: &Task) -> u32 {
    task.attempts_by_step.iter().map(|(_, count)| count).sum()
}

fn attempts_since_resume(task: &Task) -> &[TaskAttempt] {
    let since = task.attempts.len().saturating_sub(total_attempts(task) as usize);
    &task.attempts[since..]
}

pub fn completed_reviews(task: &Task) -> usize {
    attempts_since_resume(task)
        .iter()
        .filter(|attempt| attempt.step == TaskStep::Review && attempt.error.is_none())
        .count()
}

fn trailing_review_cycles(task: &Task) -> usize {
    attempts_since_resume(task)
        .iter()
        .rev()
        .take_while(|attempt| matches!(attempt.step, TaskStep::Review | TaskStep::AddressComments))
        .filter(|attempt| attempt.step == TaskStep::AddressComments && attempt.error.is_none())
        .count()
}

fn is_in_approval_stage(task: &Task) -> bool {
    matches!(task.phase, TaskPhase::WaitingApproval | TaskPhase::WaitingRelease)
}

fn review_cycle_exhausted(task: &Task, step: TaskStep) -> bool {
    step == TaskStep::AddressComments && !is_in_approval_stage(task) && trailing_review_cycles(task) >= REVIEW_CYCLE_CAP
}

fn is_capped_per_step(step: TaskStep) -> bool {
    matches!(step, TaskStep::FixCi | TaskStep::Rebase)
}

fn spawn(task: &Task, step: TaskStep, head_sha_before: Option<&str>, diff_hash_before: Option<String>) -> TaskDecision {
    let reason = if total_attempts(task) >= TOTAL_SPAWN_CAP {
        format!("Task hit the total spawn cap of {TOTAL_SPAWN_CAP} agent attempts (next step would have been '{step}')")
    } else if is_capped_per_step(step) && task.attempts_by_step[step] >= PER_STEP_SPAWN_CAP {
        format!("Step '{step}' hit its spawn cap of {PER_STEP_SPAWN_CAP} attempts without the task advancing")
    } else if review_cycle_exhausted(task, step) {
        format!(
            "Review and comment-addressing cycled {REVIEW_CYCLE_CAP} times without the PR/MR becoming ready for approval — resolve the remaining threads by hand, then resume the task"
        )
    } else {
        return TaskDecision::Spawn { step, head_sha_before: head_sha_before.map(str::to_string), diff_hash_before };
    };
    TaskDecision::Fail { reason }
}

const fn wait_in(phase: TaskPhase) -> TaskDecision {
    TaskDecision::Noop { phase: Some(phase) }
}

fn wait_keeping_approval_stage(task: &Task, phase: TaskPhase) -> TaskDecision {
    wait_in(if is_in_approval_stage(task) { task.phase } else { phase })
}

fn timestamp_ms(timestamp: &str) -> anyhow::Result<i64> {
    parse_ms(timestamp).map_err(|err| anyhow!(err))
}

fn rebase_decision(
    task: &Task,
    review_request: &RepoReviewRequest,
    stack: &StackContext,
) -> anyhow::Result<Option<TaskDecision>> {
    if !review_request.merge_state_known {
        return Ok(None);
    }
    let head_sha = review_request.head_sha.as_str();
    let needs_agent = restack_needs_agent(task) || review_request.has_conflicts;
    if !needs_agent && !review_request.needs_rebase {
        return Ok(None);
    }
    if stack.release_in_progress && !task.is_releasing() {
        return Ok(Some(wait_keeping_approval_stage(task, TaskPhase::WaitingRelease)));
    }
    if !stack.parent_settled {
        return Ok(Some(TaskDecision::WaitForParent));
    }
    if task.restack.is_some() && stack.position == StackPosition::Stacked && task.is_releasing() {
        return Ok(Some(TaskDecision::WaitForParent));
    }
    let forge_can_rebase = task.release_candidate.is_some() || task.repo_source == RepoSource::Gitlab;
    let by_agent = || spawn(task, TaskStep::Rebase, Some(head_sha), None);
    if needs_agent || !forge_can_rebase {
        return Ok(Some(by_agent()));
    }
    let Some(requested) = task.forge_rebase.as_ref().filter(|requested| requested.head_sha == head_sha) else {
        return Ok(Some(TaskDecision::ForgeRebase { head_sha: head_sha.to_string() }));
    };
    if review_request.rebase_in_progress {
        return Ok(Some(wait_in(TaskPhase::Rebasing)));
    }
    let timed_out = stack.now.timestamp_millis() - timestamp_ms(&requested.requested_at)? >= FORGE_REBASE_TIMEOUT_MS;
    Ok(Some(if review_request.rebase_error.is_some() || timed_out { by_agent() } else { wait_in(TaskPhase::Rebasing) }))
}

enum LandingOutcome {
    Landed,
    Restack { onto_sha: String },
    None,
}

async fn landing_outcome(
    task: &Task,
    review_request: &RepoReviewRequest,
    stack: &StackContext,
    facts: &dyn ForgeFacts,
) -> anyhow::Result<LandingOutcome> {
    let landing = task.release_candidate.as_ref().and_then(|candidate| candidate.landing.as_ref());
    let Some(landing) = landing.filter(|_| stack.position == StackPosition::Bottom && task.is_releasing()) else {
        return Ok(LandingOutcome::None);
    };
    if !review_request.merge_state_known {
        return Ok(LandingOutcome::None);
    }
    let head_sha = &review_request.head_sha;
    if facts.main_tip_sha().await? != landing.main_sha {
        return Ok(LandingOutcome::None);
    }
    if landing.head_sha != *head_sha && !facts.same_tree(&landing.head_sha, head_sha).await? {
        return Ok(LandingOutcome::None);
    }
    let refused = landing.refused_head_sha.as_ref();
    let refused_while_behind = refused == Some(head_sha) && review_request.needs_rebase;
    if !review_request.has_conflicts && !refused_while_behind {
        return Ok(LandingOutcome::Landed);
    }
    let restack_spent = refused.is_some_and(|refused| refused != head_sha);
    if restack_spent || task.repo_source != RepoSource::Github || !facts.merges_by_squash().await? {
        return Ok(LandingOutcome::None);
    }
    Ok(LandingOutcome::Restack { onto_sha: landing.main_sha.clone() })
}

fn ci_and_rebase_decision(
    task: &Task,
    review_request: &RepoReviewRequest,
    stack: &StackContext,
) -> anyhow::Result<Option<TaskDecision>> {
    match review_request.ci_state {
        ReviewRequestCiState::Pending | ReviewRequestCiState::Running => {
            Ok(Some(rebase_decision(task, review_request, stack)?.unwrap_or(wait_in(TaskPhase::WaitingCi))))
        }
        ReviewRequestCiState::Failed => Ok(Some(spawn(task, TaskStep::FixCi, Some(&review_request.head_sha), None))),
        ReviewRequestCiState::None | ReviewRequestCiState::Success if !review_request.merge_state_known => {
            Ok(Some(wait_keeping_approval_stage(task, TaskPhase::WaitingCi)))
        }
        ReviewRequestCiState::None | ReviewRequestCiState::Success => rebase_decision(task, review_request, stack),
    }
}

pub fn unusable_body_reason(review_request: &RepoReviewRequest, may_be_empty: bool) -> Option<String> {
    let reference = &review_request.reference;
    let description = review_request.body.as_deref().unwrap_or_default().trim();
    if is_stdin_placeholder_body(description) {
        return Some(format!(
            "{reference}'s description is the stdin placeholder '{description}': an agent passed it to a command that does not read the body from stdin, so the real description was never posted"
        ));
    }
    if description.is_empty() && !may_be_empty {
        return Some(format!(
            "{reference} has an empty description: the agent that opened it never posted the body it wrote"
        ));
    }
    review_request.has_placeholder_comment.then(|| {
        format!(
            "{reference} has a comment whose whole body is a stdin placeholder ('@-'): an agent passed it to a command that does not read the body from stdin, so the real comment was never posted"
        )
    })
}

pub fn fork_cannot_stack_reason(reference: &str) -> String {
    format!(
        "{reference} comes from a fork, so its branch cannot be stacked with the other release candidates — merge it by hand"
    )
}

pub fn approved_since_last_cancellation(
    approval_cancelled_at: Option<&str>,
    human_approved_at: Option<&str>,
) -> anyhow::Result<bool> {
    match (human_approved_at, approval_cancelled_at) {
        (None, _) => Ok(false),
        (Some(_), None) => Ok(true),
        (Some(approved), Some(cancelled)) => Ok(timestamp_ms(approved)? > timestamp_ms(cancelled)?),
    }
}

fn approval_decision(task: &Task, review_request: &RepoReviewRequest) -> anyhow::Result<TaskDecision> {
    let head_sha = review_request.head_sha.clone();
    let diff_hash = task.last_reviewed_diff_hash.clone();
    let approval = task.approval.as_ref();
    let covers_head = approval.is_some_and(|approval| approval.head_sha == head_sha);
    if approved_since_last_cancellation(
        task.approval_cancelled_at.as_deref(),
        review_request.human_approved_at.as_deref(),
    )? {
        return Ok(if task.release_candidate.is_none() && review_request.from_fork {
            TaskDecision::Fail { reason: fork_cannot_stack_reason(&review_request.reference) }
        } else if covers_head {
            TaskDecision::Merge
        } else {
            TaskDecision::RecordApproval { head_sha, diff_hash }
        });
    }
    let Some(approval) = approval else { return Ok(wait_in(TaskPhase::WaitingApproval)) };
    if covers_head {
        return Ok(TaskDecision::RevokeApproval);
    }
    let carries_over = approval.carries_to.as_deref() == Some(head_sha.as_str())
        || (diff_hash.is_some() && diff_hash == approval.diff_hash);
    Ok(if carries_over { TaskDecision::PinApproval { head_sha, diff_hash } } else { TaskDecision::RevokeApproval })
}

fn failed_deliverable(task: &Task, step: TaskStep, failed: &str, unreported: &str) -> TaskDecision {
    let last_error =
        task.attempts.iter().rev().find(|attempt| attempt.step == step).and_then(|attempt| attempt.error.as_deref());
    TaskDecision::Fail {
        reason: match last_error.filter(|error| !error.is_empty()) {
            Some(error) => format!("{failed} (attempt failed: {error})"),
            None => unreported.to_string(),
        },
    }
}

fn decide_before_review_request(task: &Task) -> TaskDecision {
    let (step, failed, unreported) = if task.work_item.is_none() {
        (
            TaskStep::CreateIssue,
            "Issue-creation agent did not open an issue",
            "Issue-creation agent finished without reporting a created issue URL",
        )
    } else {
        (
            TaskStep::Implement,
            "Implement agent did not open a PR/MR",
            "Implement agent finished without opening a PR/MR",
        )
    };
    if task.attempts_by_step[step] == 0 {
        return spawn(task, step, None, None);
    }
    failed_deliverable(task, step, failed, unreported)
}

pub async fn decide(
    task: &Task,
    review_request: Option<&RepoReviewRequest>,
    stack: &StackContext,
    facts: &dyn ForgeFacts,
) -> anyhow::Result<TaskDecision> {
    if !task.is_schedulable() {
        return Ok(TaskDecision::Noop { phase: None });
    }
    if task.active_container_id.is_some() {
        bail!("decide() called for task {} while an agent container is active", task.id);
    }
    if task.phase == TaskPhase::CheckingClosure {
        bail!("decide() called for task {} while it is checking whether its work item closed", task.id);
    }
    if task.review_request.is_none() {
        if review_request.is_some() {
            let missing = if task.work_item.is_none() { "no work item yet" } else { "no linked PR/MR" };
            bail!("decide() received forge state for task {}, which has {missing}", task.id);
        }
        return Ok(decide_before_review_request(task));
    }
    let Some(review_request) = review_request else {
        bail!("decide() called for task {} without the forge state of its linked PR/MR", task.id);
    };

    match review_request.state {
        ReviewRequestState::Merged => return Ok(TaskDecision::MarkMerged),
        ReviewRequestState::Closed => {
            return Ok(TaskDecision::Fail {
                reason: format!("{} was closed without being merged", review_request.reference),
            });
        }
        ReviewRequestState::Open => {}
    }

    if let Some(unusable) = unusable_body_reason(review_request, task.watched_repo_id.is_some()) {
        return Ok(TaskDecision::Fail { reason: format!("{unusable}. Fix it by hand, then resume the task.") });
    }

    if let Some(desired_base) = stack.desired_base.as_ref().filter(|base| **base != review_request.target_branch) {
        return Ok(if stack.parent_settled {
            TaskDecision::Retarget { branch: desired_base.clone() }
        } else {
            TaskDecision::WaitForParent
        });
    }

    match landing_outcome(task, review_request, stack, facts).await? {
        LandingOutcome::Landed => {}
        LandingOutcome::Restack { onto_sha } => {
            return Ok(TaskDecision::ForgeRestack { head_sha: review_request.head_sha.clone(), onto_sha });
        }
        LandingOutcome::None => {
            if let Some(blocked) = ci_and_rebase_decision(task, review_request, stack)? {
                return Ok(blocked);
            }
        }
    }

    let head_sha = &review_request.head_sha;
    if task.last_reviewed_sha.as_ref() != Some(head_sha) {
        let diff_hash = facts.diff_hash().await?;
        return Ok(match diff_hash {
            Some(diff_hash) if task.last_reviewed_diff_hash.as_ref() == Some(&diff_hash) => {
                TaskDecision::MarkReviewed { head_sha: head_sha.clone(), diff_hash }
            }
            diff_hash => spawn(task, TaskStep::Review, Some(head_sha), diff_hash),
        });
    }

    if review_request.has_unresolved_comments {
        return Ok(spawn(task, TaskStep::AddressComments, Some(head_sha), None));
    }

    approval_decision(task, review_request)
}
