use crc_protocol::{
    AgentHealth, AgentKind, ContainerCodeStatus, ContainerHealth, ContainerState, ContainerStatuses, ForgeProvider,
    GpuHealth, InstanceState, InstanceStatus, ManagedContainer, PerStep, QuickPrompt, Repo, RepoSource, RepoWorkItem,
    Task, TaskAttempt, TaskPhase, TaskReviewRequestRef, TaskStep, WorkItemKind,
};
use serde_json::{Value, json};

pub const CREATED_AT: &str = "2026-01-01T00:00:00.000Z";

pub fn make_container(id: &str, created_at: &str, status: &str) -> ManagedContainer {
    let container = if status == "running" { ContainerState::Running } else { ContainerState::Stopped };
    ManagedContainer {
        id: id.into(),
        name: format!("crc-{id}"),
        config_name: "default".into(),
        agent: AgentKind::Claude,
        repo_name: "example/repo".into(),
        status: status.into(),
        health: ContainerHealth { container, agent: AgentHealth::Unknown, gpu: GpuHealth::None },
        created_at: created_at.into(),
    }
}

pub fn make_code_status(task_description: Option<&str>) -> ContainerCodeStatus {
    ContainerCodeStatus {
        branch: "main".into(),
        commit_sha: "0000000".into(),
        head_sha: "0000000".into(),
        org_name: None,
        repo_name: None,
        provider: ForgeProvider::Github,
        current_task_description: task_description.map(str::to_string),
        created_issue_url: None,
        is_material_change: None,
        review_request: None,
        pipeline: None,
        warnings: Vec::new(),
        updated_at: CREATED_AT.into(),
    }
}

pub fn make_instance_status(state: InstanceState) -> InstanceStatus {
    InstanceStatus { state, pending_tasks: None, updated_at: None, last_activity_at: None }
}

pub fn make_statuses(state: InstanceState, task_description: Option<&str>) -> ContainerStatuses {
    ContainerStatuses {
        instance_status: Some(make_instance_status(state)),
        code_status: Some(make_code_status(task_description)),
    }
}

pub fn container_page_stubs(container: &ManagedContainer, statuses: &ContainerStatuses) -> Vec<(String, Value)> {
    let path = format!("/api/containers/{}", container.id);
    vec![
        (format!("{path}/code-status"), json!(statuses.code_status)),
        (format!("{path}/instance-status"), json!(statuses.instance_status)),
        (path, json!(container)),
    ]
}

pub fn all_steps(config_name: &str) -> PerStep<String> {
    PerStep::from_fn(|_| config_name.to_string())
}

pub fn make_work_item(id: &str) -> RepoWorkItem {
    RepoWorkItem {
        id: id.into(),
        reference: format!("#{id}"),
        title: format!("Issue {id}"),
        url: format!("https://github.com/example/repo/issues/{id}"),
        body: None,
        kind: WorkItemKind::Issue,
    }
}

pub fn make_task(id: &str, phase: TaskPhase, created_at: &str) -> Task {
    Task {
        id: id.into(),
        repo_full_name: "example/repo".into(),
        repo_source: RepoSource::Github,
        work_item: Some(RepoWorkItem {
            title: format!("Task {id}"),
            url: format!("https://example.test/issues/{id}"),
            ..make_work_item(id)
        }),
        source_text: None,
        quick_prompt_id: None,
        watched_repo_id: None,
        created_issue_url: None,
        config_by_step: all_steps("default"),
        phase,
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
        attempts_by_step: PerStep { implement: 1, ..PerStep::default() },
        attempts: Vec::new(),
        completed_stages: Vec::new(),
        stage_started_at: created_at.into(),
        merged_at: None,
        consecutive_errors: 0,
        error: None,
        created_at: created_at.into(),
        updated_at: created_at.into(),
    }
}

pub fn make_attempt(step: TaskStep) -> TaskAttempt {
    TaskAttempt {
        step,
        container_id: None,
        head_sha_before: None,
        diff_hash_before: None,
        started_at: CREATED_AT.into(),
        finished_at: Some("2026-01-01T00:10:00.000Z".into()),
        finished_observation: None,
        error: None,
        poke_count: 0,
        last_poked_at: None,
        resumed_at: None,
        is_material: None,
        closure_notice: None,
    }
}

pub fn make_review_request_ref(id: &str, source_branch: &str) -> TaskReviewRequestRef {
    TaskReviewRequestRef {
        id: id.into(),
        url: format!("https://example.test/pull/{id}"),
        source_branch: source_branch.into(),
    }
}

pub fn make_prompt(id: &str, text: &str) -> QuickPrompt {
    QuickPrompt {
        id: id.into(),
        repo_source: RepoSource::Github,
        repo_full_name: "example/repo".into(),
        text: text.into(),
        created_at: CREATED_AT.into(),
        perpetual: false,
        config_by_step: None,
        review_request_ids: Vec::new(),
        last_launched_at: None,
        error: None,
    }
}

pub fn github_repos(names: &[&str]) -> (&'static str, Value) {
    let repo = |name: &&str| Repo {
        full_name: name.to_string(),
        description: None,
        private: false,
        default_branch: Some("main".into()),
    };
    ("/api/github/repos", json!({ "repos": names.iter().map(repo).collect::<Vec<_>>() }))
}

pub fn configs(configs: &[(&str, AgentKind)]) -> (&'static str, Value) {
    let configurations: Vec<Value> =
        configs.iter().map(|(name, agent)| json!({ "name": name, "agent": agent })).collect();
    ("/api/configs", json!({ "configurations": configurations }))
}
