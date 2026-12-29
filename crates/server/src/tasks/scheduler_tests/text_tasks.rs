use crc_protocol::{ContainerCodeStatus, PerStep, RepoWorkItem, Task, TaskPhase, TaskStep, WorkItemKind};

use crate::testing::fakes::Harness;
use crate::testing::fixtures::{CONTAINER_ID, code_status, text_task};

use super::agent_world::{HarnessViews, error_of, finished_agent, finished_attempt, only_attempt, opened_pr};

const ISSUE_URL: &str = "https://github.com/acme/widgets/issues/42";

fn created_issue() -> RepoWorkItem {
    RepoWorkItem {
        id: "42".into(),
        reference: "#42".into(),
        title: "Add a widget dashboard".into(),
        url: ISSUE_URL.into(),
        body: Some("Findings and plan".into()),
        kind: WorkItemKind::Issue,
    }
}

fn creating_issue() -> Task {
    let Task { work_item, source_text, .. } = text_task();
    Task {
        work_item,
        source_text,
        review_request: None,
        attempts_by_step: PerStep { create_issue: 1, ..PerStep::default() },
        ..only_attempt(TaskStep::CreateIssue)
    }
}

fn issue_reported(url: &str) -> Task {
    Task {
        created_issue_url: Some(url.into()),
        attempts_by_step: PerStep { create_issue: 1, ..PerStep::default() },
        attempts: vec![finished_attempt(TaskStep::CreateIssue)],
        ..text_task()
    }
}

fn reporting(url: &str, code: ContainerCodeStatus) -> ContainerCodeStatus {
    ContainerCodeStatus { created_issue_url: Some(url.into()), ..code }
}

#[tokio::test]
async fn spawns_a_create_issue_agent_whose_prompt_carries_the_pasted_text() {
    let harness = Harness::new([text_task()]);
    harness.tick().await;

    let prompts = harness.created_prompts();
    assert_eq!(prompts.len(), 1);
    for part in [
        "Explore the codebase and open an issue",
        "Add a widget dashboard with usage charts",
        "/run/crc-created-issue-url",
        "gh issue create --body-file body.md",
    ] {
        assert!(prompts[0].contains(part), "{part}");
    }
    let task = harness.only_task();
    assert_eq!(task.phase, TaskPhase::AgentRunning);
    assert_eq!(task.active_step, Some(TaskStep::CreateIssue));
    assert_eq!(task.attempts_by_step.create_issue, 1);
}

#[tokio::test]
async fn captures_the_reported_issue_url_adopts_the_work_item_and_moves_on_to_implement() {
    let harness = finished_agent(creating_issue(), reporting(ISSUE_URL, code_status(None)))
        .with(|world| world.work_items = vec![created_issue()]);
    harness.ticks(2).await;

    assert_eq!(harness.removed(), [CONTAINER_ID]);
    assert_eq!(harness.only_task().created_issue_url.as_deref(), Some(ISSUE_URL));
    assert_eq!(harness.only_task().attempts[0].error, None);
    assert!(harness.created_steps().is_empty());

    harness.tick().await;
    assert_eq!(harness.only_task().work_item, Some(created_issue()));
    assert_eq!(harness.only_task().active_step, Some(TaskStep::Implement));
    assert!(harness.created_prompts()[0].contains("#42"));
    assert!(harness.created_prompts()[0].contains("open a pull/merge request"));
}

#[tokio::test]
async fn fails_a_text_task_whose_create_issue_agent_finished_without_reporting_a_url_holding_its_container() {
    let harness = finished_agent(creating_issue(), code_status(None));
    harness.tick().await;
    assert_eq!(harness.only_task().phase, TaskPhase::AgentRunning);

    harness.tick().await;
    let task = harness.only_task();
    assert!(harness.created_steps().is_empty());
    assert_eq!(task.phase, TaskPhase::Failed);
    assert!(error_of(&task).contains("finished without reporting a created issue URL; its container was kept"));
    assert!(harness.removed().is_empty());
    assert_eq!(task.active_container_id.as_deref(), Some(CONTAINER_ID));
    assert_eq!(task.attempts[0].finished_at, None);
    assert_eq!(harness.attempt_log(0).as_deref(), Some("captured log tail"));
}

#[tokio::test]
async fn does_not_link_a_pr_that_a_create_issue_agent_happened_to_open() {
    let harness = finished_agent(creating_issue(), reporting(ISSUE_URL, opened_pr()));
    harness.ticks(2).await;

    assert_eq!(harness.removed(), [CONTAINER_ID]);
    assert_eq!(harness.only_task().created_issue_url.as_deref(), Some(ISSUE_URL));
    assert_eq!(harness.only_task().review_request, None);
}

#[tokio::test]
async fn matches_the_reported_issue_url_regardless_of_scheme_host_casing_and_trailing_slashes() {
    let harness = Harness::new([issue_reported("http://GitHub.com/acme/widgets/issues/42/")])
        .with(|world| world.work_items = vec![created_issue()]);
    harness.tick().await;

    assert_eq!(harness.only_task().work_item, Some(created_issue()));
    assert_eq!(harness.only_task().active_step, Some(TaskStep::Implement));
}

#[tokio::test]
async fn fails_when_the_reported_issue_url_is_not_a_url_at_all() {
    let harness = Harness::new([issue_reported("issue 42")]).with(|world| world.work_items = vec![created_issue()]);
    harness.tick().await;

    assert!(harness.created_steps().is_empty());
    assert_eq!(harness.only_task().phase, TaskPhase::Failed);
    assert!(error_of(&harness.only_task()).contains("reported 'issue 42', which is not a URL"));
}

#[tokio::test]
async fn fails_when_the_reported_issue_is_not_among_the_repositorys_open_work_items() {
    let harness = Harness::new([issue_reported(ISSUE_URL)]);
    harness.tick().await;

    assert!(harness.created_steps().is_empty());
    assert_eq!(harness.only_task().phase, TaskPhase::Failed);
    assert!(error_of(&harness.only_task()).contains("not among the repository's open work items"));
}
