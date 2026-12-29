use crc_protocol::{
    AgentHealth, AgentKind, ContainerCodeStatus, ContainerHealth, ContainerState, ForgeProvider, GpuHealth,
    InstanceState, InstanceStatus, ManagedContainer, PerStep, RepoRef, RepoReviewRequest, RepoSource, RepoWorkItem,
    ReviewRequestCiState, ReviewRequestKind, ReviewRequestState, ReviewRequestStatus, Task, TaskAttempt, TaskPhase,
    TaskReviewRequestRef, TaskStep, WorkItemKind,
};

pub const NOW: &str = "2026-08-20T12:00:00.000Z";
pub const RECENT_START: &str = "2026-08-20T11:30:00.000Z";
pub const TASK_CREATED_AT: &str = "2026-08-20T10:00:00.000Z";
pub const CONTAINER_ID: &str = "c0ffee0000000000";
pub const CONTAINER_NAME: &str = "crc-test-c0ffee";

pub fn repo() -> RepoRef {
    RepoRef { repo_source: RepoSource::Github, repo_full_name: "acme/widgets".into() }
}

pub fn work_item() -> RepoWorkItem {
    RepoWorkItem {
        id: "7".into(),
        reference: "#7".into(),
        title: "Add widgets".into(),
        url: "https://github.com/acme/widgets/issues/7".into(),
        body: None,
        kind: WorkItemKind::Issue,
    }
}

pub fn task() -> Task {
    Task {
        id: "task-1".into(),
        repo_full_name: "acme/widgets".into(),
        repo_source: RepoSource::Github,
        work_item: Some(work_item()),
        source_text: None,
        quick_prompt_id: None,
        watched_repo_id: None,
        created_issue_url: None,
        config_by_step: PerStep::from_fn(|_| "default".into()),
        phase: TaskPhase::Spawning,
        review_request: None,
        last_reviewed_sha: None,
        last_reviewed_diff_hash: None,
        approval: None,
        approval_cancelled_at: None,
        release_candidate: None,
        restack: None,
        forge_rebase: None,
        active_container_id: None,
        active_step: None,
        attempts_by_step: PerStep::default(),
        attempts: Vec::new(),
        completed_stages: Vec::new(),
        stage_started_at: TASK_CREATED_AT.into(),
        merged_at: None,
        consecutive_errors: 0,
        error: None,
        created_at: TASK_CREATED_AT.into(),
        updated_at: TASK_CREATED_AT.into(),
    }
}

pub fn text_task() -> Task {
    Task { work_item: None, source_text: Some("Add a widget dashboard with usage charts".into()), ..task() }
}

pub fn linked_ref() -> TaskReviewRequestRef {
    TaskReviewRequestRef {
        id: "12".into(),
        url: "https://github.com/acme/widgets/pull/12".into(),
        source_branch: "feature".into(),
    }
}

pub fn linked_task() -> Task {
    Task {
        review_request: Some(linked_ref()),
        attempts_by_step: PerStep { implement: 1, ..PerStep::default() },
        ..task()
    }
}

pub fn watched_task() -> Task {
    Task {
        work_item: None,
        watched_repo_id: Some("watch-1".into()),
        attempts_by_step: PerStep::default(),
        ..linked_task()
    }
}

pub fn attempt(step: TaskStep) -> TaskAttempt {
    TaskAttempt {
        step,
        container_id: Some(CONTAINER_ID.into()),
        head_sha_before: None,
        diff_hash_before: None,
        started_at: TASK_CREATED_AT.into(),
        finished_at: None,
        finished_observation: None,
        error: None,
        poke_count: 0,
        last_poked_at: None,
        resumed_at: None,
        is_material: None,
        closure_notice: None,
    }
}

pub fn active_task() -> Task {
    Task {
        phase: TaskPhase::AgentRunning,
        active_container_id: Some(CONTAINER_ID.into()),
        active_step: Some(TaskStep::FixCi),
        attempts_by_step: PerStep { implement: 1, fix_ci: 1, ..PerStep::default() },
        attempts: vec![
            TaskAttempt {
                container_id: Some("0000000000000000".into()),
                finished_at: Some("2026-08-20T10:30:00.000Z".into()),
                ..attempt(TaskStep::Implement)
            },
            TaskAttempt { started_at: RECENT_START.into(), ..attempt(TaskStep::FixCi) },
        ],
        ..linked_task()
    }
}

pub fn review_request() -> RepoReviewRequest {
    RepoReviewRequest {
        id: "12".into(),
        reference: "#12".into(),
        title: "Add widgets".into(),
        url: "https://github.com/acme/widgets/pull/12".into(),
        body: Some("Adds widgets".into()),
        kind: ReviewRequestKind::PullRequest,
        state: ReviewRequestState::Open,
        source_branch: "feature".into(),
        target_branch: "main".into(),
        from_fork: false,
        head_sha: "abc123".into(),
        ci_state: ReviewRequestCiState::Success,
        has_conflicts: false,
        needs_rebase: false,
        merge_state_known: true,
        rebase_in_progress: false,
        rebase_error: None,
        human_approved_at: None,
        has_unresolved_comments: false,
        has_placeholder_comment: false,
    }
}

pub fn container(id: &str, name: &str, status: &str) -> ManagedContainer {
    ManagedContainer {
        id: id.into(),
        name: name.into(),
        config_name: "default".into(),
        agent: AgentKind::Claude,
        repo_name: "acme/widgets".into(),
        status: status.into(),
        health: ContainerHealth {
            container: ContainerState::Running,
            agent: AgentHealth::Healthy,
            gpu: GpuHealth::None,
        },
        created_at: RECENT_START.into(),
    }
}

pub fn active_container(status: &str) -> ManagedContainer {
    container(CONTAINER_ID, CONTAINER_NAME, status)
}

pub fn instance_status(state: InstanceState, updated_at: Option<&str>) -> InstanceStatus {
    InstanceStatus {
        state,
        pending_tasks: None,
        updated_at: updated_at.map(str::to_string),
        last_activity_at: updated_at.map(str::to_string),
    }
}

pub fn code_status(review_request: Option<TaskReviewRequestRef>) -> ContainerCodeStatus {
    ContainerCodeStatus {
        branch: "feature".into(),
        commit_sha: "abc123".into(),
        head_sha: "abc123".into(),
        org_name: Some("acme".into()),
        repo_name: Some("widgets".into()),
        provider: ForgeProvider::Github,
        current_task_description: None,
        created_issue_url: None,
        is_material_change: Some(false),
        review_request: review_request.map(|linked| ReviewRequestStatus {
            id: linked.id,
            title: "Add widgets".into(),
            url: linked.url,
            state: "OPEN".into(),
            is_draft: false,
            source_branch: linked.source_branch,
            target_branch: "main".into(),
        }),
        pipeline: None,
        warnings: Vec::new(),
        updated_at: NOW.into(),
    }
}
