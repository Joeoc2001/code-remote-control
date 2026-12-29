use crc_protocol::time::parse_iso;
use crc_protocol::{
    ConfigByStep, PerStep, RepoReviewRequest, RepoSource, ReviewRequestCiState, Task, TaskAttempt, TaskPhase, TaskStep,
};

use crate::agents::TaskSpawn;
use crate::tasks::decide::{NIT_THREAD_REVIEW_LIMIT, REVIEW_CYCLE_CAP};
use crate::tasks::new_task::{TaskOrigin, make_new_task};
use crate::testing::fakes::Harness;
use crate::testing::fixtures::{NOW, attempt, linked_ref, linked_task, repo, review_request, task, work_item};

use super::agent_world::{HarnessViews, assert_in_order, error_of};

fn pushed_head() -> RepoReviewRequest {
    RepoReviewRequest { head_sha: "def456".into(), ..review_request() }
}

fn waiting_for_review() -> Task {
    Task { phase: TaskPhase::WaitingCi, ..linked_task() }
}

#[tokio::test]
async fn spawns_an_implement_agent_for_a_fresh_task_and_persists_the_attempt() {
    let harness = Harness::new([task()]);
    harness.tick().await;

    let created = harness.read(|world| world.created.clone());
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].config_name, "default");
    assert!(created[0].prompt.contains("#7"));
    assert!(created[0].prompt.contains("open a pull/merge request"));
    assert_eq!(
        created[0].spawn,
        TaskSpawn {
            task_id: "task-1".into(),
            step: TaskStep::Implement,
            head_sha_before: None,
            diff_hash_before: None
        }
    );

    let spawned = harness.only_task();
    assert_eq!(spawned.phase, TaskPhase::AgentRunning);
    assert_eq!(spawned.active_step, Some(TaskStep::Implement));
    assert!(spawned.active_container_id.is_some());
    assert_eq!(spawned.attempts_by_step.implement, 1);
    assert_eq!(spawned.attempts[0].head_sha_before, None);
    assert!(!harness.task_broadcasts().is_empty());

    let reloaded = Harness::in_dir(harness.state_dir, []);
    assert_eq!(reloaded.only_task().active_container_id, spawned.active_container_id);
}

#[tokio::test]
async fn spawns_a_review_agent_recording_the_head_sha_it_is_reviewing() {
    let harness = Harness::new([waiting_for_review()]).with(|world| world.snapshot = vec![pushed_head()]);
    harness.tick().await;

    let reviewed = harness.only_task();
    let prompts = harness.created_prompts();
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].contains("Review pull request #12"));
    assert_eq!(reviewed.active_step, Some(TaskStep::Review));
    assert_eq!(reviewed.attempts[0].head_sha_before.as_deref(), Some("def456"));
    assert_eq!(reviewed.attempts[0].diff_hash_before.as_deref(), Some("diff-hash-1"));
    assert_eq!(harness.read(|world| world.diff_hash_fetches.clone()), ["12"]);
}

#[tokio::test]
async fn goes_straight_to_reviewing_on_the_first_tick_of_a_task_attached_to_an_existing_pr() {
    let origin = TaskOrigin::AttachedReviewRequest { work_item: work_item(), review_request: linked_ref() };
    let attached = make_new_task(&repo(), task().config_by_step, origin, parse_iso(NOW).unwrap());
    let harness = Harness::new([attached]).with(|world| world.snapshot = vec![pushed_head()]);
    harness.tick().await;

    let prompts = harness.created_prompts();
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].contains("Review pull request #12"));
    assert!(!prompts[0].contains("open a pull/merge request"));
    let task = harness.only_task();
    assert_eq!(task.phase, TaskPhase::AgentRunning);
    assert_eq!(task.active_step, Some(TaskStep::Review));
    assert_eq!(task.attempts_by_step, PerStep { review: 1, ..PerStep::default() });
    assert_eq!(task.attempts[0].head_sha_before.as_deref(), Some("def456"));
    assert_eq!(task.review_request, Some(linked_ref()));
}

fn reviewed_task(attempts: Vec<TaskAttempt>) -> Task {
    let mut attempts_by_step = PerStep::default();
    for attempt in &attempts {
        attempts_by_step[attempt.step] += 1;
    }
    Task { last_reviewed_sha: Some("abc123".into()), attempts, attempts_by_step, ..waiting_for_review() }
}

fn review_cycles(count: usize, between: &[TaskAttempt]) -> Vec<TaskAttempt> {
    let mut attempts = vec![attempt(TaskStep::Implement)];
    for _ in 0..count {
        attempts.extend([attempt(TaskStep::Review), attempt(TaskStep::AddressComments)]);
        attempts.extend_from_slice(between);
    }
    attempts
}

async fn review_prompt_for(task: Task) -> String {
    let harness = Harness::new([task]).with(|world| world.snapshot = vec![pushed_head()]);
    harness.tick().await;
    assert_eq!(harness.only_task().active_step, Some(TaskStep::Review));
    let mut prompts = harness.created_prompts();
    assert_eq!(prompts.len(), 1);
    prompts.remove(0)
}

const NITS_AS_THREADS: &str = "also for each nit or minor suggestion";
const NITS_AS_COMMENT: &str = "Only open resolvable discussion threads";

#[tokio::test]
async fn tells_the_first_review_agent_to_leave_nits_as_resolvable_threads() {
    let prompt = review_prompt_for(waiting_for_review()).await;
    assert!(prompt.contains(NITS_AS_THREADS));
    assert!(prompt.contains("unresolved thread blocks the merge automation"));
    assert!(!prompt.contains(NITS_AS_COMMENT));
}

#[tokio::test]
async fn keeps_asking_for_nit_threads_while_under_the_nit_thread_review_limit() {
    let prompt = review_prompt_for(reviewed_task(review_cycles(NIT_THREAD_REVIEW_LIMIT - 1, &[]))).await;
    assert!(prompt.contains(NITS_AS_THREADS));
}

#[tokio::test]
async fn moves_nits_into_a_plain_comment_once_the_pr_has_had_the_nit_thread_review_limit_of_reviews() {
    let prompt = review_prompt_for(reviewed_task(review_cycles(NIT_THREAD_REVIEW_LIMIT, &[]))).await;
    assert!(prompt.contains(NITS_AS_COMMENT));
    assert!(prompt.contains("open threads for the must-fix items only"));
    assert!(prompt.contains("single plain comment"));
    assert!(!prompt.contains(NITS_AS_THREADS));
}

#[tokio::test]
async fn does_not_reset_the_review_count_after_interleaved_rebases() {
    let cycles = review_cycles(NIT_THREAD_REVIEW_LIMIT, &[attempt(TaskStep::Rebase)]);
    assert!(review_prompt_for(reviewed_task(cycles)).await.contains(NITS_AS_COMMENT));
}

#[tokio::test]
async fn does_not_count_errored_review_attempts() {
    let mut attempts = review_cycles(NIT_THREAD_REVIEW_LIMIT - 1, &[]);
    attempts
        .push(TaskAttempt { error: Some("Agent container exited unexpectedly".into()), ..attempt(TaskStep::Review) });
    assert!(review_prompt_for(reviewed_task(attempts)).await.contains(NITS_AS_THREADS));
}

#[tokio::test]
async fn counts_reviews_only_since_the_last_resume() {
    let resumed = Task {
        attempts_by_step: PerStep { address_comments: 1, ..PerStep::default() },
        ..reviewed_task(review_cycles(NIT_THREAD_REVIEW_LIMIT, &[]))
    };
    assert!(review_prompt_for(resumed).await.contains(NITS_AS_THREADS));
}

#[tokio::test]
async fn tells_the_rebase_agent_to_resolve_conflicts_and_then_fold_in_any_review_nits() {
    let harness = Harness::new([waiting_for_review()])
        .with(|world| world.snapshot = vec![RepoReviewRequest { has_conflicts: true, ..review_request() }]);
    harness.tick().await;

    assert_eq!(harness.only_task().active_step, Some(TaskStep::Rebase));
    let prompts = harness.created_prompts();
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].starts_with(
        "Rebase pull request #12 at https://github.com/acme/widgets/pull/12 onto its target branch `main`"
    ));
    for instruction in [
        "resolving any merge conflicts, and force-push the rebased branch",
        "if previous review left any nits or minor non-blocking suggestions on the pull request, address them too in separate commits on top of the rebase",
        "if no such suggestions were given, or a suggestion is contentious or would expand the scope of the change, leave it alone",
    ] {
        assert!(prompts[0].contains(instruction), "{instruction}");
    }
}

#[tokio::test]
async fn hands_every_spawned_agent_the_guidance_for_the_forge_it_is_posting_to() {
    let github = Harness::new([task()]);
    github.tick().await;
    assert!(github.created_prompts()[0].contains("gh pr create --body-file body.md"));
    assert!(!github.created_prompts()[0].contains("glab"));

    let gitlab = Harness::new([Task { repo_source: RepoSource::Gitlab, ..task() }]);
    gitlab.tick().await;
    assert!(gitlab.created_prompts()[0].contains(r#"glab mr create --description "$(cat body.md)""#));

    let review = review_prompt_for(waiting_for_review()).await;
    assert!(review.contains("never pass `@-`, `@` or `-` as the body value"));
}

#[tokio::test]
async fn fails_a_task_whose_pr_description_is_a_stdin_placeholder_without_spawning_an_agent() {
    let harness = Harness::new([waiting_for_review()]).with(|world| {
        world.snapshot = vec![RepoReviewRequest {
            body: Some("@-".into()),
            ci_state: ReviewRequestCiState::Failed,
            ..review_request()
        }];
    });
    harness.tick().await;

    assert!(harness.created_steps().is_empty());
    let task = harness.only_task();
    assert_eq!(task.phase, TaskPhase::Failed);
    assert!(error_of(&task).contains("stdin placeholder '@-'"));
    assert!(error_of(&task).contains("Fix it by hand, then resume the task."));
    assert_eq!(Harness::in_dir(harness.state_dir, []).only_task().phase, TaskPhase::Failed);
}

#[tokio::test]
async fn fails_a_task_whose_pr_carries_a_placeholder_comment() {
    let harness = Harness::new([Task { last_reviewed_sha: Some("abc123".into()), ..waiting_for_review() }]);
    harness.edit(|world| {
        world.snapshot = vec![RepoReviewRequest {
            has_placeholder_comment: true,
            has_unresolved_comments: true,
            ..review_request()
        }];
    });
    harness.tick().await;

    assert!(harness.created_steps().is_empty());
    assert_eq!(harness.only_task().phase, TaskPhase::Failed);
    assert!(error_of(&harness.only_task()).contains("comment whose whole body is a stdin placeholder"));
}

#[tokio::test]
async fn fails_a_task_ping_ponging_between_review_and_address_comments_naming_the_cycle() {
    let cycling = Task { phase: TaskPhase::AgentRunning, ..reviewed_task(review_cycles(REVIEW_CYCLE_CAP, &[])) };
    let harness = Harness::new([cycling]).with(|world| {
        world.snapshot = vec![RepoReviewRequest { has_unresolved_comments: true, ..review_request() }];
    });
    harness.tick().await;

    assert!(harness.created_steps().is_empty());
    let task = harness.only_task();
    assert_eq!(task.phase, TaskPhase::Failed);
    assert_in_order(error_of(&task), &["Review and comment-addressing cycled 3 times"]);
    assert!(!error_of(&task).contains("total spawn cap"));
}

#[tokio::test]
async fn uses_the_steps_configured_configuration_and_fails_loudly_on_an_unknown_one() {
    let config_by_step = ConfigByStep { implement: "missing-config".into(), ..task().config_by_step };
    let harness = Harness::new([Task { config_by_step, ..task() }]);
    harness.tick().await;

    assert!(harness.created_steps().is_empty());
    assert_eq!(harness.only_task().consecutive_errors, 1);
    assert!(error_of(&harness.only_task()).contains("missing-config"));
}
