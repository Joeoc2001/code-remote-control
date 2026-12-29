use chrono::TimeDelta;
use crc_protocol::time::{Instant, iso, parse_iso};
use crc_protocol::{
    PerStep, RELEASE_COOLDOWN_MS, RepoReviewRequest, RepoWorkItem, ReviewRequestCiState, ReviewRequestState, Task,
    TaskAttempt, TaskPhase, TaskReviewRequestRef, TaskStage, TaskStep,
};

use crate::tasks::resume::resume_task;
use crate::tasks::scheduler::{CLOSURE_GRACE_MS, MAX_CONSECUTIVE_ERRORS};
use crate::testing::fakes::{Harness, Op};
use crate::testing::fixtures::{NOW, TASK_CREATED_AT, attempt, linked_ref, linked_task, review_request};

use super::agent_world::{HarnessViews, assert_in_order, error_of, open_issue};

const MERGED_AT: &str = "2026-08-20T11:55:00.000Z";

fn after_grace() -> Instant {
    parse_iso(MERGED_AT).unwrap() + TimeDelta::milliseconds(CLOSURE_GRACE_MS)
}

fn within_grace() -> Instant {
    after_grace() - TimeDelta::milliseconds(1)
}

fn ended(step: TaskStep, container: &str, finished_at: &str) -> TaskAttempt {
    TaskAttempt { container_id: Some(container.into()), finished_at: Some(finished_at.into()), ..attempt(step) }
}

fn checking_task() -> Task {
    Task {
        phase: TaskPhase::CheckingClosure,
        merged_at: Some(MERGED_AT.into()),
        last_reviewed_sha: Some("abc123".into()),
        last_reviewed_diff_hash: Some("diff-hash-1".into()),
        attempts_by_step: PerStep { implement: 1, fix_ci: 3, review: 1, ..PerStep::default() },
        attempts: vec![
            ended(TaskStep::Implement, "1000000000000000", "2026-08-20T10:30:00.000Z"),
            ended(TaskStep::FixCi, "2000000000000000", "2026-08-20T10:40:00.000Z"),
            ended(TaskStep::FixCi, "3000000000000000", "2026-08-20T10:50:00.000Z"),
            ended(TaskStep::FixCi, "4000000000000000", "2026-08-20T11:00:00.000Z"),
            ended(TaskStep::Review, "5000000000000000", "2026-08-20T11:10:00.000Z"),
        ],
        consecutive_errors: 1,
        error: Some("transient".into()),
        ..linked_task()
    }
}

fn healthy_checking_task() -> Task {
    Task { consecutive_errors: 0, error: None, ..checking_task() }
}

fn checking(task: Task, now: Instant, work_items: Vec<RepoWorkItem>) -> Harness {
    Harness::new([task]).with(|world| {
        world.now = now;
        world.work_items = work_items;
    })
}

fn stage(id: &str, branch: &str) -> TaskStage {
    TaskStage {
        review_request: TaskReviewRequestRef {
            id: id.into(),
            url: format!("https://github.com/acme/widgets/pull/{id}"),
            source_branch: branch.into(),
        },
        started_at: "2026-08-20T08:00:00.000Z".into(),
        merged_at: "2026-08-20T09:00:00.000Z".into(),
        first_attempt_index: 0,
        attempt_count: 0,
    }
}

#[tokio::test]
async fn moves_a_merged_task_to_checking_closure_then_to_merged_once_its_issue_is_closed() {
    let approved = RepoReviewRequest { human_approved_at: Some("2026-08-20T10:00:00.000Z".into()), ..review_request() };
    let harness = Harness::new([Task { last_reviewed_sha: Some("abc123".into()), ..linked_task() }]).with(|world| {
        world.snapshot = vec![approved];
        world.work_items = vec![open_issue()];
    });
    harness.tick().await;
    harness.tick_after_cooldown().await;
    let merged = |harness: &Harness| harness.read(|world| world.merged.clone());
    assert_eq!(merged(&harness), ["12"]);
    assert_eq!(harness.only_task().phase, TaskPhase::CheckingClosure);
    let after_cooldown = parse_iso(NOW).unwrap() + TimeDelta::milliseconds(RELEASE_COOLDOWN_MS);
    assert_eq!(harness.only_task().merged_at, Some(iso(after_cooldown)));

    harness.edit(|world| world.work_items.clear());
    harness.tick().await;
    assert_eq!(harness.only_task().phase, TaskPhase::Merged);
    assert_eq!(merged(&harness), ["12"]);
    assert!(harness.created_steps().is_empty());
    assert!(harness.only_task().completed_stages.is_empty());
    assert_eq!(Harness::in_dir(harness.state_dir, []).only_task().phase, TaskPhase::Merged);
}

#[tokio::test]
async fn finishes_a_task_whose_issue_closed_even_while_still_inside_the_grace_period() {
    let other = RepoWorkItem { id: "8".into(), url: "https://github.com/acme/widgets/issues/8".into(), ..open_issue() };
    let harness = checking(checking_task(), within_grace(), vec![other]);
    harness.tick().await;

    let task = harness.only_task();
    assert_eq!(task.phase, TaskPhase::Merged);
    assert_eq!(task.error, None);
    assert_eq!(task.consecutive_errors, 0);
}

#[tokio::test]
async fn waits_without_starting_a_stage_while_the_issue_is_still_open_inside_the_grace_period() {
    let harness = checking(healthy_checking_task(), within_grace(), vec![open_issue()]);
    harness.tick().await;

    let task = harness.only_task();
    assert_eq!(task.phase, TaskPhase::CheckingClosure);
    assert_eq!(task.merged_at.as_deref(), Some(MERGED_AT));
    assert!(task.completed_stages.is_empty());
    assert!(harness.created_steps().is_empty());
    assert!(harness.task_broadcasts().is_empty());
}

#[tokio::test]
async fn starts_a_new_stage_with_reset_limits_once_the_grace_period_passes_with_the_issue_still_open() {
    let harness = checking(checking_task(), after_grace(), vec![open_issue()]);
    harness.tick().await;

    let completed = TaskStage {
        review_request: linked_ref(),
        started_at: TASK_CREATED_AT.into(),
        merged_at: MERGED_AT.into(),
        first_attempt_index: 0,
        attempt_count: 5,
    };
    let task = harness.only_task();
    assert_eq!(task.phase, TaskPhase::Spawning);
    assert_eq!(task.completed_stages, [completed]);
    assert_eq!(task.review_request, None);
    assert_eq!(task.last_reviewed_sha, None);
    assert_eq!(task.last_reviewed_diff_hash, None);
    assert_eq!(task.merged_at, None);
    assert_eq!(task.stage_started_at, iso(after_grace()));
    assert_eq!(task.attempts_by_step, PerStep::default());
    assert_eq!(task.consecutive_errors, 0);
    assert_eq!(task.error, None);
    assert_eq!(task.work_item.unwrap().body.as_deref(), Some("Remaining: the widget export"));
    assert_eq!(task.attempts.len(), 5);
    assert!(harness.created_steps().is_empty());

    harness.tick().await;
    assert_eq!(harness.created_steps(), [TaskStep::Implement]);
    let prompt = &harness.created_prompts()[0];
    assert!(prompt.contains("Address issue #7"));
    assert!(prompt.contains(
        "Earlier pull/merge requests for this issue (https://github.com/acme/widgets/pull/12) have already been merged but did not close it"
    ));
    assert!(prompt.contains("`Closes #7`"));
    assert_eq!(harness.only_task().phase, TaskPhase::AgentRunning);
    assert_eq!(harness.only_task().attempts.len(), 6);
    assert_eq!(harness.only_task().attempts_by_step.implement, 1);
    assert_eq!(Harness::in_dir(harness.state_dir, []).only_task().completed_stages, task.completed_stages);
}

#[tokio::test]
async fn lets_a_new_stage_spawn_fix_ci_again_after_the_previous_stage_used_up_its_cap() {
    let harness = checking(checking_task(), after_grace(), vec![open_issue()]);
    harness.tick().await;
    harness.deps.store.update("task-1", |task| {
        task.attempts.push(ended(TaskStep::Implement, "6000000000000000", &iso(after_grace())));
        task.attempts_by_step.implement = 1;
        task.review_request = Some(stage("13", "stage-2").review_request);
    });
    harness.edit(|world| {
        world.snapshot = vec![RepoReviewRequest {
            id: "13".into(),
            reference: "#13".into(),
            ci_state: ReviewRequestCiState::Failed,
            ..review_request()
        }];
    });
    harness.tick().await;

    assert_eq!(harness.created_steps(), [TaskStep::FixCi]);
    assert!(harness.created_prompts()[0].contains("#13"));
    assert_eq!(harness.only_task().phase, TaskPhase::AgentRunning);
}

#[tokio::test]
async fn follows_the_same_path_when_the_pr_was_merged_outside_the_app() {
    let harness = Harness::new([linked_task()]).with(|world| {
        let merged = RepoReviewRequest { state: ReviewRequestState::Merged, ..review_request() };
        world.single_items.insert("12".into(), merged);
        world.work_items = vec![open_issue()];
    });
    harness.tick().await;
    assert_eq!(harness.only_task().phase, TaskPhase::CheckingClosure);
    assert_eq!(harness.only_task().merged_at.as_deref(), Some(NOW));

    harness.advance(TimeDelta::milliseconds(CLOSURE_GRACE_MS));
    harness.tick().await;
    let task = harness.only_task();
    assert_eq!(task.phase, TaskPhase::Spawning);
    assert_eq!(task.completed_stages.len(), 1);
    assert_eq!(task.completed_stages[0].merged_at, NOW);
    assert!(harness.read(|world| world.merged.is_empty()));
}

#[tokio::test]
async fn skips_create_issue_in_the_second_stage_of_a_text_task() {
    let text = Task {
        source_text: Some("Add a widget dashboard".into()),
        created_issue_url: Some("https://github.com/acme/widgets/issues/7".into()),
        attempts_by_step: PerStep { create_issue: 1, implement: 1, ..PerStep::default() },
        attempts: vec![
            ended(TaskStep::CreateIssue, "1000000000000000", "2026-08-20T10:10:00.000Z"),
            ended(TaskStep::Implement, "2000000000000000", "2026-08-20T10:30:00.000Z"),
        ],
        ..checking_task()
    };
    let harness = checking(text, after_grace(), vec![open_issue()]);
    harness.ticks(2).await;

    assert_eq!(harness.created_steps(), [TaskStep::Implement]);
    assert_eq!(harness.only_task().completed_stages[0].attempt_count, 2);
}

#[tokio::test]
async fn records_the_attempt_slice_of_each_stage_after_the_first() {
    let second = Task {
        completed_stages: vec![TaskStage { attempt_count: 2, ..stage("11", "first") }],
        stage_started_at: "2026-08-20T09:02:00.000Z".into(),
        ..checking_task()
    };
    let harness = checking(second, after_grace(), vec![open_issue()]);
    harness.ticks(2).await;

    let stages = harness.only_task().completed_stages;
    assert_eq!(stages.len(), 2);
    assert_eq!(
        stages[1],
        TaskStage {
            review_request: linked_ref(),
            started_at: "2026-08-20T09:02:00.000Z".into(),
            merged_at: MERGED_AT.into(),
            first_attempt_index: 2,
            attempt_count: 3,
        }
    );
    assert!(
        harness.created_prompts()[0]
            .contains("(https://github.com/acme/widgets/pull/11, https://github.com/acme/widgets/pull/12)")
    );
}

#[tokio::test]
async fn keeps_starting_new_stages_however_many_have_already_merged() {
    let earlier = (0..10).map(|index| stage(&index.to_string(), "b")).collect();
    let harness = checking(Task { completed_stages: earlier, ..checking_task() }, after_grace(), vec![open_issue()]);
    harness.tick().await;

    let task = harness.only_task();
    assert_eq!(task.phase, TaskPhase::Spawning);
    assert_eq!(task.completed_stages.len(), 11);
    assert_eq!(task.error, None);
}

#[tokio::test]
async fn records_a_forge_error_during_the_closure_check_as_a_task_error_and_keeps_checking() {
    let harness = checking(healthy_checking_task(), after_grace(), Vec::new());
    harness.fail(Op::ListWorkItems, "forge is down");
    harness.tick().await;
    let task = harness.only_task();
    assert_eq!(task.phase, TaskPhase::CheckingClosure);
    assert_eq!(task.consecutive_errors, 1);
    assert!(error_of(&task).contains("forge is down"));

    harness.recover(Op::ListWorkItems);
    harness.tick().await;
    let task = harness.only_task();
    assert_eq!(task.phase, TaskPhase::Merged);
    assert_eq!(task.error, None);
    assert_eq!(task.consecutive_errors, 0);
}

#[tokio::test]
async fn fails_the_task_after_repeated_forge_errors_during_the_closure_check() {
    let harness = checking(healthy_checking_task(), after_grace(), Vec::new());
    harness.fail(Op::ListWorkItems, "forge is down");
    harness.ticks(MAX_CONSECUTIVE_ERRORS as usize).await;

    assert_eq!(harness.only_task().phase, TaskPhase::Failed);
    assert_in_order(error_of(&harness.only_task()), &["consecutive errors", "forge is down"]);
}

#[tokio::test]
async fn does_not_check_closure_for_a_paused_task_and_resumes_it_into_checking_closure() {
    let paused = Task { phase: TaskPhase::Paused, ..checking_task() };
    let harness = checking(paused, after_grace(), vec![open_issue()]);
    harness.tick().await;
    assert_eq!(harness.only_task().phase, TaskPhase::Paused);
    assert!(harness.only_task().completed_stages.is_empty());

    resume_task(&harness.deps, "task-1", false).await.unwrap();
    assert_eq!(harness.only_task().phase, TaskPhase::CheckingClosure);
    assert_eq!(harness.only_task().merged_at.as_deref(), Some(MERGED_AT));

    harness.tick().await;
    assert_eq!(harness.only_task().phase, TaskPhase::Spawning);
    assert_eq!(harness.only_task().completed_stages.len(), 1);
}

#[tokio::test]
async fn matches_the_issue_url_regardless_of_scheme_host_casing_and_trailing_slashes() {
    let url = "http://GitHub.com/acme/widgets/issues/7/";
    let harness = checking(checking_task(), after_grace(), vec![RepoWorkItem { url: url.into(), ..open_issue() }]);
    harness.tick().await;

    assert_eq!(harness.only_task().phase, TaskPhase::Spawning);
    assert_eq!(harness.only_task().work_item.unwrap().url, url);
}
