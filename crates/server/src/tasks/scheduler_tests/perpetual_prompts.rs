use crc_protocol::{
    AppEvent, ConfigByStep, PerStep, QuickPrompt, RepoRef, RepoReviewRequest, RepoSource, ReviewRequestCiState, Task,
    TaskPhase, TaskReviewRequestRef, TaskStage, TaskStep,
};

use crate::testing::fakes::{Harness, Op};
use crate::testing::fixtures::{active_task, linked_ref, linked_task, repo, review_request, task, work_item};

use super::agent_world::{HarnessViews, finished_agent, opened_pr};
use crate::testing::fixtures::NOW;

const PROMPT_TEXT: &str = "Keep the dependencies up to date";
const MERGED_AT: &str = "2026-08-20T11:00:00.000Z";

fn config() -> ConfigByStep {
    task().config_by_step
}

fn retired_config() -> ConfigByStep {
    ConfigByStep { review: "retired".into(), ..config() }
}

fn listed(id: &str) -> RepoReviewRequest {
    RepoReviewRequest { id: id.into(), ..review_request() }
}

fn add_prompt_in(harness: &Harness, repo: &RepoRef, review_request_ids: &[&str]) -> String {
    let added = harness.deps.quick_prompts.add(repo, PROMPT_TEXT);
    harness.deps.quick_prompts.update(&added.id, |prompt| {
        prompt.perpetual = true;
        prompt.config_by_step = Some(config());
        prompt.review_request_ids = review_request_ids.iter().map(|id| id.to_string()).collect();
    });
    harness.events();
    added.id
}

fn add_prompt(harness: &Harness, review_request_ids: &[&str]) -> String {
    add_prompt_in(harness, &repo(), review_request_ids)
}

fn instance(id: &str, prompt_id: &str) -> Task {
    Task {
        id: id.into(),
        source_text: Some(PROMPT_TEXT.into()),
        quick_prompt_id: Some(prompt_id.into()),
        phase: TaskPhase::Merged,
        merged_at: Some(MERGED_AT.into()),
        ..linked_task()
    }
}

fn instances_of(harness: &Harness, prompt_id: &str) -> Vec<Task> {
    let mut tasks = harness.deps.store.list();
    tasks.retain(|task| task.quick_prompt_id.as_deref() == Some(prompt_id));
    tasks
}

fn relaunched(harness: &Harness, prompt_id: &str) -> Vec<Task> {
    let mut tasks = instances_of(harness, prompt_id);
    tasks.retain(|task| task.phase != TaskPhase::Merged);
    tasks
}

fn prompt_broadcasts(events: Vec<AppEvent>) -> Vec<QuickPrompt> {
    events
        .into_iter()
        .filter_map(|event| match event {
            AppEvent::QuickPromptUpdated(prompt) => Some(prompt),
            _ => None,
        })
        .collect()
}

fn merged_stage(id: &str, source_branch: &str, merged_at: &str) -> TaskStage {
    TaskStage {
        review_request: TaskReviewRequestRef {
            id: id.into(),
            url: format!("https://github.com/acme/widgets/pull/{id}"),
            source_branch: source_branch.into(),
        },
        started_at: "2026-08-20T10:00:00.000Z".into(),
        merged_at: merged_at.into(),
        first_attempt_index: 0,
        attempt_count: 0,
    }
}

#[tokio::test]
async fn relaunches_a_perpetual_prompt_as_a_brand_new_task_once_its_last_instance_has_merged() {
    let harness = Harness::new([]);
    let prompt = add_prompt(&harness, &["12"]);
    harness.deps.store.insert(instance("instance-1", &prompt));
    harness.tick().await;

    let launched = relaunched(&harness, &prompt);
    assert_eq!(launched.len(), 1);
    let task = &launched[0];
    assert_ne!(task.id, "instance-1");
    assert_eq!(task.phase, TaskPhase::Spawning);
    assert_eq!(task.source_text.as_deref(), Some(PROMPT_TEXT));
    assert_eq!(task.work_item, None);
    assert_eq!(task.review_request, None);
    assert!(task.completed_stages.is_empty());
    assert!(task.attempts.is_empty());
    assert_eq!(task.repo(), repo());
    assert_eq!(task.config_by_step, config());
    assert_eq!(task.created_at, NOW);
    assert_eq!(harness.task("instance-1").phase, TaskPhase::Merged);

    let events = harness.events();
    assert!(events.iter().any(|event| matches!(event, AppEvent::TaskUpdated(updated) if updated.id == task.id)));
    let stored = harness.prompt(&prompt);
    assert_eq!(stored.last_launched_at.as_deref(), Some(NOW));
    assert!(stored.review_request_ids.is_empty());
    assert_eq!(stored.error, None);
    assert_eq!(prompt_broadcasts(events).last(), Some(&stored));
    assert!(harness.created_steps().is_empty());

    harness.tick().await;
    let created = harness.read(|world| world.created.clone());
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].spawn.task_id, task.id);
    assert_eq!(created[0].spawn.step, TaskStep::CreateIssue);
    assert!(created[0].prompt.contains(PROMPT_TEXT));
}

#[tokio::test]
async fn relaunches_on_the_tick_in_which_the_last_instances_issue_closes_after_every_stage() {
    let harness = Harness::new([]);
    let prompt = add_prompt(&harness, &["11", "12"]);
    harness.deps.store.insert(Task {
        phase: TaskPhase::CheckingClosure,
        merged_at: Some("2026-08-20T11:59:00.000Z".into()),
        completed_stages: vec![merged_stage("11", "first", "2026-08-20T10:30:00.000Z")],
        ..instance("instance-1", &prompt)
    });
    harness.tick().await;

    assert_eq!(harness.task("instance-1").phase, TaskPhase::Merged);
    assert_eq!(relaunched(&harness, &prompt).len(), 1);
    assert_eq!(harness.read(|world| world.review_request_listings.clone()), ["acme/widgets"]);
}

async fn assert_not_relaunched_beside(live: impl FnOnce(Task) -> Task) {
    let harness = Harness::new([]).with(|world| world.work_items = vec![work_item()]);
    let prompt = add_prompt(&harness, &[]);
    harness.deps.store.insert(instance("instance-1", &prompt));
    harness.deps.store.insert(live(instance("instance-2", &prompt)));
    harness.ticks(2).await;

    let ids: Vec<String> = instances_of(&harness, &prompt).into_iter().map(|task| task.id).collect();
    assert_eq!(ids, ["instance-1", "instance-2"]);
    assert_eq!(harness.prompt(&prompt).last_launched_at, None);
}

#[tokio::test]
async fn does_not_relaunch_while_the_last_instance_is_checking_issue_closure() {
    let merged_at = Some("2026-08-20T11:59:00.000Z".to_string());
    assert_not_relaunched_beside(|task| Task { phase: TaskPhase::CheckingClosure, merged_at, ..task }).await;
}

#[tokio::test]
async fn does_not_relaunch_while_the_last_instance_is_spawning_a_further_stage() {
    assert_not_relaunched_beside(|task| Task {
        phase: TaskPhase::Spawning,
        review_request: None,
        merged_at: None,
        completed_stages: vec![merged_stage("12", "feature", MERGED_AT)],
        ..task
    })
    .await;
}

#[tokio::test]
async fn does_not_relaunch_while_the_last_instance_is_paused() {
    assert_not_relaunched_beside(|task| Task { phase: TaskPhase::Paused, ..task }).await;
}

#[tokio::test]
async fn does_not_relaunch_while_the_last_instance_is_failed() {
    let error = Some("Something broke".to_string());
    assert_not_relaunched_beside(|task| Task { phase: TaskPhase::Failed, error, ..task }).await;
}

#[tokio::test]
async fn does_not_relaunch_while_a_pr_opened_from_the_prompt_is_still_open_even_after_its_task_was_deleted() {
    let harness = Harness::new([]).with(|world| world.snapshot = vec![listed("12")]);
    let prompt = add_prompt(&harness, &["12"]);
    harness.deps.store.insert(Task { phase: TaskPhase::Failed, ..instance("instance-1", &prompt) });
    harness.deps.store.remove("instance-1");
    harness.ticks(2).await;

    assert!(instances_of(&harness, &prompt).is_empty());
    assert_eq!(harness.prompt(&prompt).review_request_ids, ["12"]);
    assert!(prompt_broadcasts(harness.events()).is_empty());

    harness.edit(|world| world.snapshot.clear());
    harness.tick().await;
    assert_eq!(relaunched(&harness, &prompt).len(), 1);
    assert!(harness.prompt(&prompt).review_request_ids.is_empty());
}

#[tokio::test]
async fn prunes_tracked_pr_ids_that_are_no_longer_open_while_another_one_still_blocks_the_relaunch() {
    let harness = Harness::new([]).with(|world| world.snapshot = vec![listed("13")]);
    let prompt = add_prompt(&harness, &["11", "13"]);
    harness.tick().await;

    assert!(instances_of(&harness, &prompt).is_empty());
    assert_eq!(harness.prompt(&prompt).review_request_ids, ["13"]);
    assert_eq!(prompt_broadcasts(harness.events()).last().unwrap().review_request_ids, ["13"]);
}

#[tokio::test]
async fn launches_the_first_instance_of_a_newly_perpetual_prompt_that_has_no_tasks() {
    let harness = Harness::new([]);
    let prompt = add_prompt(&harness, &[]);
    harness.tick().await;

    assert_eq!(relaunched(&harness, &prompt).len(), 1);
    assert!(harness.read(|world| world.review_request_listings.is_empty()));
}

#[tokio::test]
async fn creates_exactly_one_instance_per_prompt_however_many_ticks_run() {
    let harness = Harness::new([]);
    let prompts = [add_prompt(&harness, &[]), add_prompt(&harness, &[])];
    harness.ticks(3).await;
    for prompt in prompts {
        assert_eq!(instances_of(&harness, &prompt).len(), 1);
    }
}

#[tokio::test]
async fn never_relaunches_a_prompt_that_is_not_perpetual() {
    let harness = Harness::new([]);
    let prompt = add_prompt(&harness, &[]);
    harness.deps.quick_prompts.update(&prompt, |prompt| prompt.perpetual = false);
    harness.deps.store.insert(instance("instance-1", &prompt));
    harness.tick().await;
    assert!(relaunched(&harness, &prompt).is_empty());
}

#[tokio::test]
async fn records_an_error_instead_of_relaunching_when_a_stored_configuration_no_longer_exists() {
    let harness = Harness::new([]);
    let prompt = add_prompt(&harness, &[]);
    harness.deps.quick_prompts.update(&prompt, |prompt| prompt.config_by_step = Some(retired_config()));
    harness.events();
    harness.ticks(2).await;

    assert!(instances_of(&harness, &prompt).is_empty());
    let stored = harness.prompt(&prompt);
    let error = stored.error.as_deref().unwrap();
    assert!(error.contains("Configuration 'retired' for step 'review' not found"));
    assert_eq!(stored.last_launched_at, None);
    assert_eq!(prompt_broadcasts(harness.events()), [stored]);

    harness.deps.quick_prompts.update(&prompt, |prompt| prompt.config_by_step = Some(config()));
    harness.tick().await;
    assert_eq!(relaunched(&harness, &prompt).len(), 1);
    assert_eq!(harness.prompt(&prompt).error, None);
}

#[tokio::test]
async fn keeps_relaunching_other_prompts_when_one_prompts_forge_listing_fails() {
    let harness = Harness::new([]).with(|world| world.list_error_for = Some("acme/broken".into()));
    let broken_repo = RepoRef { repo_source: RepoSource::Github, repo_full_name: "acme/broken".into() };
    let broken = add_prompt_in(&harness, &broken_repo, &["5"]);
    let healthy = add_prompt(&harness, &["6"]);
    harness.tick().await;

    assert!(instances_of(&harness, &broken).is_empty());
    assert_eq!(harness.prompt(&broken).error.as_deref(), Some("listing acme/broken failed"));
    assert_eq!(relaunched(&harness, &healthy).len(), 1);
}

#[tokio::test]
async fn clears_a_recorded_error_once_a_later_pass_succeeds_while_the_pr_is_still_open() {
    let harness = Harness::new([]).with(|world| {
        world.list_error_for = Some("acme/widgets".into());
        world.snapshot = vec![listed("12")];
    });
    let prompt = add_prompt(&harness, &["12"]);
    harness.tick().await;
    assert_eq!(harness.prompt(&prompt).error.as_deref(), Some("listing acme/widgets failed"));

    harness.edit(|world| world.list_error_for = None);
    harness.tick().await;
    let stored = harness.prompt(&prompt);
    assert_eq!(stored.error, None);
    assert_eq!(stored.review_request_ids, ["12"]);
    assert_eq!(prompt_broadcasts(harness.events()).last(), Some(&stored));
    assert!(instances_of(&harness, &prompt).is_empty());
}

#[tokio::test]
async fn relaunches_with_the_configuration_stored_while_the_pr_listing_was_in_flight() {
    let harness = Harness::new([]);
    let prompt = add_prompt(&harness, &["12"]);
    harness.deps.quick_prompts.update(&prompt, |prompt| prompt.config_by_step = Some(retired_config()));
    let id = prompt.clone();
    harness.during(Op::ListReviewRequests, move |deps| {
        deps.quick_prompts.update(&id, |prompt| prompt.config_by_step = Some(config()));
    });
    harness.tick().await;

    let launched = relaunched(&harness, &prompt);
    assert_eq!(launched.len(), 1);
    assert_eq!(launched[0].config_by_step, config());
    assert_eq!(harness.prompt(&prompt).error, None);
}

#[tokio::test]
async fn does_not_relaunch_when_the_prompt_stops_being_perpetual_while_the_pr_listing_is_in_flight() {
    let harness = Harness::new([]);
    let prompt = add_prompt(&harness, &["12"]);
    let id = prompt.clone();
    harness.during(Op::ListReviewRequests, move |deps| {
        deps.quick_prompts.update(&id, |prompt| prompt.perpetual = false);
    });
    harness.tick().await;
    assert!(instances_of(&harness, &prompt).is_empty());
}

#[tokio::test]
async fn reuses_the_ticks_open_pr_listing_for_a_repository_instead_of_fetching_it_again() {
    let other = Task {
        id: "other-task".into(),
        phase: TaskPhase::WaitingCi,
        last_reviewed_sha: Some("abc123".into()),
        ..linked_task()
    };
    let harness = Harness::new([other]).with(|world| {
        world.snapshot = vec![RepoReviewRequest { ci_state: ReviewRequestCiState::Pending, ..listed("12") }];
    });
    let prompt = add_prompt(&harness, &["12"]);
    harness.tick().await;

    assert_eq!(harness.read(|world| world.review_request_listings.clone()), ["acme/widgets"]);
    assert!(instances_of(&harness, &prompt).is_empty());
}

fn implementing_beside_an_earlier_attempt(quick_prompt_id: &str) -> Task {
    let mut task = Task {
        review_request: None,
        active_step: Some(TaskStep::Implement),
        quick_prompt_id: Some(quick_prompt_id.into()),
        attempts_by_step: PerStep { implement: 1, fix_ci: 1, ..PerStep::default() },
        ..active_task()
    };
    task.attempts[1].step = TaskStep::Implement;
    task
}

#[tokio::test]
async fn records_the_pr_an_instance_opens_on_its_quick_prompt_so_the_guard_survives_task_deletion() {
    let harness = finished_agent(implementing_beside_an_earlier_attempt("unset"), opened_pr()).with(|world| {
        world.snapshot = vec![RepoReviewRequest { ci_state: ReviewRequestCiState::Pending, ..review_request() }];
    });
    let prompt = add_prompt(&harness, &["4"]);
    harness.deps.store.update("task-1", |task| task.quick_prompt_id = Some(prompt.clone()));
    harness.ticks(2).await;

    assert_eq!(harness.task("task-1").review_request, Some(linked_ref()));
    assert_eq!(harness.prompt(&prompt).review_request_ids, ["4", "12"]);
    let broadcast = prompt_broadcasts(harness.events());
    assert!(broadcast.iter().any(|prompt| prompt.review_request_ids.contains(&"12".to_string())));

    harness.deps.store.remove("task-1");
    harness.tick().await;
    assert!(instances_of(&harness, &prompt).is_empty());
    assert_eq!(harness.prompt(&prompt).review_request_ids, ["12"]);
}

#[tokio::test]
async fn links_the_pr_without_failing_when_the_tasks_quick_prompt_was_deleted() {
    let orphaned = Task { review_request: None, quick_prompt_id: Some("deleted-prompt".into()), ..active_task() };
    let harness = finished_agent(orphaned, opened_pr());
    harness.ticks(2).await;

    assert_eq!(harness.only_task().review_request, Some(linked_ref()));
    assert_eq!(harness.only_task().error, None);
    assert!(prompt_broadcasts(harness.events()).is_empty());
}
