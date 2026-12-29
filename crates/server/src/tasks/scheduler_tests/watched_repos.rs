use chrono::TimeDelta;
use crc_protocol::time::iso;
use crc_protocol::{
    AppEvent, ConfigByStep, ContainerCodeStatus, InstanceState, RepoReviewRequest, ReviewRequestCiState,
    ReviewRequestState, Task, TaskPhase, TaskReviewRequestRef, TaskStage, TaskStep, WatchedRepo,
};

use super::pipeline_support::*;
use crate::tasks::Deps;
use crate::tasks::resume::resume_task;
use crate::tasks::watched_repos::WATCH_SETTLE_MS;
use crate::testing::fakes::{Harness, Op};
use crate::testing::fixtures::{
    CONTAINER_ID, NOW, RECENT_START, active_container, code_status, linked_ref, linked_task, repo, review_request,
    task, watched_task,
};

fn default_config() -> ConfigByStep {
    task().config_by_step
}

fn watch_named(harness: &Harness, repo_full_name: &str, seen: &[&str]) -> WatchedRepo {
    let mut watched = repo();
    watched.repo_full_name = repo_full_name.into();
    let seen = seen.iter().map(|id| id.to_string()).collect();
    harness.deps.watched_repos.add(&watched, default_config(), seen, NOW.into()).unwrap()
}

fn watch(harness: &Harness) -> WatchedRepo {
    watch_named(harness, "acme/widgets", &[])
}

fn watched_tasks(harness: &Harness) -> Vec<Task> {
    harness.deps.store.list().into_iter().filter(|task| task.watched_repo_id.is_some()).collect()
}

fn watched_ids(harness: &Harness) -> Vec<String> {
    watched_tasks(harness).into_iter().filter_map(|task| task.review_request).map(|linked| linked.id).collect()
}

async fn tick_after(harness: &Harness, ms: i64) {
    tick_at(harness, minutes_after(0) + TimeDelta::milliseconds(ms)).await;
}

async fn tick_until_settled(harness: &Harness) {
    tick_after(harness, 0).await;
    tick_after(harness, WATCH_SETTLE_MS).await;
}

fn newly_opened() -> RepoReviewRequest {
    RepoReviewRequest { body: None, ..review_request() }
}

fn with_candidate(tasks: impl IntoIterator<Item = Task>) -> Harness {
    Harness::new(tasks).with(|world| world.snapshot = vec![newly_opened()])
}

fn pending_ids(watched: &WatchedRepo) -> Vec<&String> {
    watched.pending_since.keys().collect()
}

#[tokio::test]
async fn spawns_exactly_one_task_once_a_new_pr_mr_has_settled_then_walks_it_to_merged() {
    let harness = with_candidate([]);
    let watched = watch(&harness);

    for elapsed in [0, 30_000, 60_000, WATCH_SETTLE_MS - 1] {
        tick_after(&harness, elapsed).await;
        assert!(harness.deps.store.list().is_empty());
        assert_eq!(harness.watch(&watched.id).pending_since, [("12".to_string(), NOW.to_string())].into());
    }

    tick_after(&harness, WATCH_SETTLE_MS).await;
    let task = harness.only_task();
    assert_eq!(task.review_request, Some(linked_ref()));
    assert_eq!(task.work_item, None);
    assert_eq!(task.source_text, None);
    assert_eq!(task.watched_repo_id.as_ref(), Some(&watched.id));
    assert_eq!(task.config_by_step, default_config());
    let stored = harness.watch(&watched.id);
    assert_eq!(stored.seen_review_request_ids, ["12"]);
    assert!(stored.pending_since.is_empty());
    assert_eq!(stored.last_checked_at, Some(iso(minutes_after(0) + TimeDelta::milliseconds(WATCH_SETTLE_MS))));
    let events = harness.events();
    assert!(events.iter().any(|event| matches!(event, AppEvent::TaskUpdated(updated) if updated.id == task.id)));
    let last_watch = events.into_iter().rev().find_map(|event| match event {
        AppEvent::WatchedRepoUpdated(watch) => Some(watch),
        _ => None,
    });
    assert_eq!(last_watch, Some(stored));

    tick_after(&harness, WATCH_SETTLE_MS + 30_000).await;
    assert_eq!(spawns(&harness), [(harness.only_task().id, TaskStep::Review)]);

    edit(&harness, &task.id, |task| {
        task.phase = TaskPhase::WaitingApproval;
        task.active_container_id = None;
        task.active_step = None;
    });
    harness.edit(|world| {
        world.snapshot.clear();
        world
            .single_items
            .insert("12".into(), RepoReviewRequest { state: ReviewRequestState::Merged, ..newly_opened() });
    });
    tick_after(&harness, WATCH_SETTLE_MS + 60_000).await;
    assert_eq!(harness.only_task().phase, TaskPhase::Merged);
    assert!(harness.watch(&watched.id).seen_review_request_ids.is_empty());
    assert!(harness.read(|world| world.closing_reference_fetches.is_empty()));
}

#[tokio::test]
async fn does_not_respawn_after_its_task_is_deleted() {
    let harness = with_candidate([]);
    watch(&harness);
    tick_until_settled(&harness).await;
    harness.deps.store.remove(&harness.only_task().id);
    tick_after(&harness, 10 * WATCH_SETTLE_MS).await;
    tick_after(&harness, 20 * WATCH_SETTLE_MS).await;

    assert!(harness.deps.store.list().is_empty());
}

#[tokio::test]
async fn ignores_prs_mrs_that_were_open_when_the_watch_was_created_and_forks() {
    let fork =
        RepoReviewRequest { id: "13".into(), from_fork: true, source_branch: "theirs".into(), ..review_request() };
    let harness = with_candidate([]).with(|world| world.snapshot.push(fork));
    let watched = watch_named(&harness, "acme/widgets", &["12", "closed-long-ago"]);
    tick_until_settled(&harness).await;

    assert!(harness.deps.store.list().is_empty());
    assert_eq!(harness.watch(&watched.id).seen_review_request_ids, ["12", "13"]);
}

#[tokio::test]
async fn forgets_a_pending_pr_mr_that_closes_before_it_settles() {
    let harness = with_candidate([]);
    let watched = watch(&harness);
    tick_after(&harness, 0).await;
    harness.edit(|world| world.snapshot.clear());
    tick_after(&harness, WATCH_SETTLE_MS).await;

    assert!(harness.watch(&watched.id).pending_since.is_empty());
    assert!(harness.deps.store.list().is_empty());
}

#[tokio::test]
async fn skips_a_paused_watch_and_picks_up_what_opened_meanwhile_once_unpaused() {
    let harness = with_candidate([]);
    let watched = watch(&harness);
    harness.deps.watched_repos.update(&watched.id, |watch| watch.paused = true).unwrap();
    tick_until_settled(&harness).await;
    assert!(harness.read(|world| world.review_request_listings.is_empty()));

    harness.deps.watched_repos.update(&watched.id, |watch| watch.paused = false).unwrap();
    tick_after(&harness, 2 * WATCH_SETTLE_MS).await;
    tick_after(&harness, 3 * WATCH_SETTLE_MS).await;
    assert_eq!(watched_tasks(&harness).len(), 1);
}

#[tokio::test]
async fn treats_a_pr_mr_held_by_any_task_as_handled_even_after_that_task_is_deleted() {
    let completed_stage = TaskStage {
        review_request: linked_ref(),
        started_at: RECENT_START.into(),
        merged_at: RECENT_START.into(),
        first_attempt_index: 0,
        attempt_count: 0,
    };
    for holder in [
        Task { phase: TaskPhase::Paused, ..linked_task() },
        Task { phase: TaskPhase::Failed, ..linked_task() },
        Task { phase: TaskPhase::Merged, merged_at: Some(NOW.into()), ..linked_task() },
        Task { phase: TaskPhase::Paused, completed_stages: vec![completed_stage], ..task() },
    ] {
        let harness = with_candidate([holder]);
        let watched = watch(&harness);
        tick_after(&harness, 0).await;
        assert_eq!(harness.watch(&watched.id).seen_review_request_ids, ["12"]);
        harness.deps.store.remove("task-1");
        tick_after(&harness, WATCH_SETTLE_MS).await;
        tick_after(&harness, 2 * WATCH_SETTLE_MS).await;
        assert!(harness.deps.store.list().is_empty());
    }
}

#[tokio::test]
async fn does_not_confuse_pr_mr_ids_across_repositories() {
    let elsewhere = Task { phase: TaskPhase::Paused, repo_full_name: "acme/gadgets".into(), ..linked_task() };
    let harness = with_candidate([elsewhere]);
    watch(&harness);
    tick_until_settled(&harness).await;

    assert_eq!(watched_tasks(&harness).len(), 1);
}

fn on_branch(branch: &str, review_request: Option<TaskReviewRequestRef>) -> ContainerCodeStatus {
    let mut status = code_status(review_request);
    status.branch = branch.into();
    status
}

fn implementing(task: Task) -> Harness {
    let harness = with_agent([task], InstanceState::Working).with(|world| world.snapshot = vec![newly_opened()]);
    report_code(&harness, on_branch("main", None));
    harness
}

fn closing_its_issue() -> RepoReviewRequest {
    RepoReviewRequest { body: Some("Closes #7".into()), ..review_request() }
}

#[tokio::test]
async fn is_recognised_as_an_implement_tasks_own_from_the_agents_pr_mr_link() {
    let harness = implementing(implementing_task()).with(|world| world.snapshot = vec![closing_its_issue()]);
    report_code(&harness, code_status(Some(linked_ref())));
    let watched = watch(&harness);
    tick_until_settled(&harness).await;
    tick_after(&harness, 2 * WATCH_SETTLE_MS).await;

    assert_eq!(harness.only_task().id, "task-1");
    assert_eq!(harness.only_task().review_request, Some(linked_ref()));
    assert_eq!(harness.watch(&watched.id).seen_review_request_ids, ["12"]);
}

#[tokio::test]
async fn is_linked_by_the_watcher_when_the_task_is_stopped_and_its_agent_is_not_evaluated() {
    for phase in [TaskPhase::Paused, TaskPhase::Failed] {
        let harness = implementing(Task { phase, ..implementing_task() });
        report_code(&harness, code_status(Some(linked_ref())));
        watch(&harness);
        tick_until_settled(&harness).await;

        assert_eq!(harness.only_task().id, "task-1");
        assert_eq!(harness.only_task().review_request, Some(linked_ref()));
    }
}

#[tokio::test]
async fn is_deferred_while_the_agent_has_the_source_branch_checked_out_but_no_pr_mr_link() {
    let harness = implementing(implementing_task());
    report_code(&harness, code_status(None));
    let watched = watch(&harness);
    tick_until_settled(&harness).await;
    assert!(watched_tasks(&harness).is_empty());
    assert_eq!(pending_ids(&harness.watch(&watched.id)), ["12"]);

    report_code(&harness, on_branch("main", None));
    tick_after(&harness, 2 * WATCH_SETTLE_MS).await;
    assert_eq!(watched_tasks(&harness).len(), 1);
}

#[tokio::test]
async fn is_deferred_when_the_agent_moved_on_to_it_after_another_pr_mr_was_linked() {
    let harness = implementing(Task { review_request: Some(linked("11", "earlier")), ..implementing_task() });
    report_code(&harness, on_branch("renamed-locally", Some(linked_ref())));
    watch(&harness);
    tick_until_settled(&harness).await;

    assert!(watched_tasks(&harness).is_empty());
}

#[tokio::test]
async fn is_deferred_while_the_agents_metadata_server_is_unreachable() {
    let harness = implementing(implementing_task()).with(|world| world.code_status.clear());
    let watched = watch(&harness);
    tick_until_settled(&harness).await;
    assert!(watched_tasks(&harness).is_empty());
    assert_eq!(harness.watch(&watched.id).error, None);

    report_code(&harness, on_branch("main", None));
    tick_after(&harness, 2 * WATCH_SETTLE_MS).await;
    assert_eq!(watched_tasks(&harness).len(), 1);
}

#[tokio::test]
async fn is_deferred_while_the_agents_container_restarts() {
    let harness = implementing(implementing_task()).with(|world| {
        world.containers.insert(CONTAINER_ID.into(), active_container("restarting"));
    });
    watch(&harness);
    tick_until_settled(&harness).await;

    assert!(watched_tasks(&harness).is_empty());
}

#[tokio::test]
async fn is_not_deferred_by_a_failed_task_whose_held_container_is_gone() {
    let harness =
        implementing(Task { phase: TaskPhase::Failed, ..implementing_task() }).with(|world| world.containers.clear());
    watch(&harness);
    tick_until_settled(&harness).await;

    assert_eq!(watched_tasks(&harness).len(), 1);
}

#[tokio::test]
async fn is_deferred_when_it_mentions_the_work_item_of_a_task_whose_container_died_unlinked() {
    let harness = implementing(implementing_task()).with(|world| {
        world.containers.clear();
        world.snapshot = vec![closing_its_issue()];
    });
    watch(&harness);
    tick_until_settled(&harness).await;
    assert_eq!(harness.only_task().id, "task-1");
    assert_eq!(harness.only_task().phase, TaskPhase::Failed);

    harness.deps.store.remove("task-1");
    tick_after(&harness, 2 * WATCH_SETTLE_MS).await;
    assert_eq!(watched_tasks(&harness).len(), 1);
}

#[tokio::test]
async fn is_deferred_while_a_task_in_the_repository_is_still_spawning_its_agent() {
    let harness = with_candidate([task()]);
    harness.fail(Op::CreateContainer, "docker is down");
    watch(&harness);
    tick_until_settled(&harness).await;

    assert_eq!(harness.only_task().id, "task-1");
    assert_eq!(harness.only_task().phase, TaskPhase::Spawning);
}

#[tokio::test]
async fn gets_its_own_task_after_all_when_the_agent_only_had_it_checked_out() {
    let harness = implementing(implementing_task());
    report_code(&harness, code_status(Some(linked_ref())));
    let watched = watch(&harness);
    tick_until_settled(&harness).await;
    assert_eq!(harness.task("task-1").review_request, Some(linked_ref()));
    assert!(harness.watch(&watched.id).seen_review_request_ids.is_empty());

    let own = linked("13", "own");
    harness.edit(|world| {
        world.snapshot.push(RepoReviewRequest {
            id: own.id.clone(),
            url: own.url.clone(),
            source_branch: own.source_branch.clone(),
            ..closing_its_issue()
        });
    });
    report_state(&harness, InstanceState::Finished);
    report_code(&harness, on_branch("own", Some(own)));
    for settles in 2..=4 {
        tick_after(&harness, settles * WATCH_SETTLE_MS).await;
    }

    assert_eq!(harness.task("task-1").review_request.unwrap().id, "13");
    assert_eq!(watched_ids(&harness), ["12"]);
}

#[tokio::test]
async fn gives_a_pr_mr_its_own_task_when_the_implement_agent_that_had_it_checked_out_ends_without_it() {
    for loses_its_container in [false, true] {
        let harness = implementing(implementing_task()).with(|world| {
            world.single_items.insert("12".into(), newly_opened());
        });
        report_code(&harness, code_status(Some(linked_ref())));
        watch(&harness);
        tick_until_settled(&harness).await;
        assert_eq!(harness.task("task-1").review_request, Some(linked_ref()));
        assert!(watched_tasks(&harness).is_empty());

        if loses_its_container {
            harness.edit(|world| world.containers.clear());
        } else {
            report_state(&harness, InstanceState::Finished);
            report_code(&harness, on_branch("own", None));
        }
        tick_after(&harness, 2 * WATCH_SETTLE_MS).await;
        tick_after(&harness, 3 * WATCH_SETTLE_MS).await;

        assert_eq!(harness.task("task-1").review_request, None);
        assert_eq!(harness.task("task-1").phase, TaskPhase::Failed);
        assert_eq!(watched_ids(&harness), ["12"]);
    }
}

#[tokio::test]
async fn does_not_spawn_when_the_watch_is_removed_or_paused_or_the_pr_mr_attached_during_the_checks() {
    let interferences: [fn(&Deps, &str); 3] = [
        |deps, id| assert!(deps.watched_repos.remove(id)),
        |deps, id| assert!(deps.watched_repos.update(id, |watch| watch.paused = true).is_some()),
        |deps, _| deps.store.insert(Task { phase: TaskPhase::Paused, ..linked_task() }),
    ];
    for interfere in interferences {
        let harness = with_candidate([]);
        let watched = watch(&harness);
        harness.during(Op::LoadConfigurations, move |deps| interfere(deps, &watched.id));
        tick_until_settled(&harness).await;
        assert!(watched_tasks(&harness).is_empty());
    }
}

#[tokio::test]
async fn records_a_forge_error_on_the_watch_keeps_checking_the_others_and_clears_it_on_recovery() {
    let harness = with_candidate([]).with(|world| world.list_error_for = Some("acme/broken".into()));
    let broken = watch_named(&harness, "acme/broken", &[]);
    watch(&harness);
    tick_until_settled(&harness).await;
    assert_eq!(harness.watch(&broken.id).error.as_deref(), Some("listing acme/broken failed"));
    assert_eq!(harness.watch(&broken.id).last_checked_at, None);
    assert_eq!(watched_tasks(&harness).len(), 1);

    harness.edit(|world| world.list_error_for = None);
    tick_after(&harness, 2 * WATCH_SETTLE_MS).await;
    assert_eq!(harness.watch(&broken.id).error, None);
}

#[tokio::test]
async fn records_a_missing_configuration_and_spawns_once_it_is_fixed() {
    let harness = with_candidate([]);
    let watched = watch(&harness);
    harness.deps.watched_repos.update(&watched.id, |watch| watch.config_by_step.review = "retired".into()).unwrap();
    tick_until_settled(&harness).await;
    assert!(harness.deps.store.list().is_empty());
    let error = harness.watch(&watched.id).error.unwrap();
    assert!(error.contains("Configuration 'retired' for step 'review' not found"), "{error}");

    harness.deps.watched_repos.update(&watched.id, |watch| watch.config_by_step = default_config()).unwrap();
    tick_after(&harness, 2 * WATCH_SETTLE_MS).await;
    assert_eq!(watched_tasks(&harness).len(), 1);
    assert_eq!(harness.watch(&watched.id).error, None);
}

#[tokio::test]
async fn shares_the_ticks_pr_mr_listing_with_the_tasks_in_the_repository() {
    let harness = Harness::new([Task { phase: TaskPhase::WaitingCi, ..watched_task() }]).with(|world| {
        world.snapshot = vec![RepoReviewRequest { ci_state: ReviewRequestCiState::Running, ..review_request() }];
    });
    watch(&harness);
    harness.tick().await;

    assert_eq!(harness.read(|world| world.review_request_listings.clone()), ["acme/widgets"]);
}

#[tokio::test]
async fn resumes_a_merged_watched_task_straight_to_merged_never_to_the_closure_check() {
    let harness = Harness::new([Task { phase: TaskPhase::Paused, merged_at: Some(NOW.into()), ..watched_task() }]);
    resume_task(&harness.deps, "task-1", false).await.unwrap();

    assert_eq!(harness.only_task().phase, TaskPhase::Merged);
}
