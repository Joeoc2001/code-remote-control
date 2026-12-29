use chrono::TimeDelta;
use crc_protocol::time::parse_iso;
use crc_protocol::{
    ContainerCodeStatus, InstanceState, RepoReviewRequest, ReviewRequestCiState, Task, TaskAttempt, TaskPhase,
    TaskReviewRequestRef, TaskStep,
};

use super::pipeline_support::*;
use crate::forge::ReviewRequestApproval;
use crate::tasks::approval_poll::run_approval_poll;
use crate::tasks::resume::resume_task;
use crate::tasks::scheduler::ATTEMPT_MAX_LIFETIME_MS;
use crate::testing::fakes::{Harness, Op};
use crate::testing::fixtures::{
    CONTAINER_ID, NOW, RECENT_START, active_container, code_status, linked_ref, linked_task, repo, review_request,
};

fn implementing() -> Harness {
    let harness = with_agent([implementing_task()], InstanceState::Working);
    report_code(&harness, code_status(Some(linked_ref())));
    harness
}

fn own_ref() -> TaskReviewRequestRef {
    linked("13", "own")
}

fn mentioning() -> RepoReviewRequest {
    RepoReviewRequest { body: Some("Closes #7".into()), ..review_request() }
}

fn answer_with(harness: &Harness, item: RepoReviewRequest) {
    harness.edit(|world| {
        world.single_items.insert(item.id.clone(), item);
    });
}

fn from_prompt(harness: &Harness) -> String {
    let prompt = harness.deps.quick_prompts.add(&repo(), "Prompt");
    edit(harness, "task-1", |task| task.quick_prompt_id = Some(prompt.id.clone()));
    prompt.id
}

async fn poll_approval(harness: &Harness) {
    harness.edit(|world| {
        world.approvals = vec![ReviewRequestApproval {
            id: "12".into(),
            reference: "#12".into(),
            head_sha: "abc123".into(),
            from_fork: false,
            human_approved_at: Some(NOW.into()),
        }];
    });
    run_approval_poll(&harness.deps).await.unwrap();
    assert!(harness.task("task-1").release_candidate.is_some());
}

fn lose_container(harness: &Harness, stopped: bool) {
    harness.edit(|world| {
        world.containers.clear();
        if stopped {
            world.containers.insert(CONTAINER_ID.into(), active_container("exited"));
        }
    });
}

#[tokio::test]
async fn captures_the_link_and_leaves_the_agent_running() {
    let harness = implementing();
    harness.tick().await;

    let task = harness.only_task();
    assert_eq!(task.review_request, Some(linked_ref()));
    assert_eq!(task.phase, TaskPhase::AgentRunning);
    assert_eq!(task.active_container_id.as_deref(), Some(CONTAINER_ID));
    assert_eq!(task.attempts[0].is_material, None);
    assert_eq!(harness.task_broadcasts().pop().unwrap().review_request, Some(linked_ref()));
    assert!(removed(&harness).is_empty());
}

#[tokio::test]
async fn does_not_treat_an_unreachable_metadata_server_as_a_task_error() {
    let harness = implementing().with(|world| world.code_status.clear());
    harness.tick().await;

    assert_eq!(harness.only_task().review_request, None);
    assert_eq!(harness.only_task().consecutive_errors, 0);
}

#[tokio::test]
async fn ignores_a_pr_mr_that_is_no_longer_open() {
    let harness = implementing();
    let mut status: ContainerCodeStatus = code_status(Some(linked_ref()));
    status.review_request.as_mut().unwrap().state = "MERGED".into();
    report_code(&harness, status);
    harness.tick().await;

    assert_eq!(harness.only_task().review_request, None);
}

#[tokio::test]
async fn ignores_a_pr_mr_another_task_already_holds() {
    let harness = implementing();
    harness.deps.store.insert(Task { id: "holder".into(), phase: TaskPhase::Paused, ..linked_task() });
    harness.tick().await;

    assert_eq!(harness.task("task-1").review_request, None);
}

#[tokio::test]
async fn does_not_resurrect_a_task_deleted_while_its_container_was_being_asked() {
    let harness = implementing();
    harness.during(Op::FetchCodeStatus, |deps| deps.store.remove("task-1"));
    harness.tick().await;

    assert!(harness.deps.store.list().is_empty());
}

#[tokio::test]
async fn replaces_a_link_captured_mid_attempt_with_the_one_the_agent_finished_on() {
    let harness = implementing();
    let prompt = from_prompt(&harness);
    harness.tick().await;
    assert_eq!(harness.prompt(&prompt).review_request_ids, ["12"]);

    finish_on(&harness, Some(own_ref())).await;

    assert_eq!(harness.only_task().review_request, Some(own_ref()));
    assert_eq!(harness.prompt(&prompt).review_request_ids, ["13"]);
}

#[tokio::test]
async fn drops_a_link_captured_mid_attempt_when_the_agent_finishes_without_a_pr_mr() {
    let harness = implementing();
    let prompt = from_prompt(&harness);
    harness.tick().await;
    assert_eq!(harness.only_task().review_request, Some(linked_ref()));

    finish_on(&harness, None).await;

    let task = harness.only_task();
    assert_eq!(task.review_request, None);
    assert_eq!(task.phase, TaskPhase::Failed);
    assert!(task.error.unwrap().contains("finished without opening a PR/MR"));
    assert_eq!(task.active_container_id.as_deref(), Some(CONTAINER_ID));
    assert!(harness.prompt(&prompt).review_request_ids.is_empty());
    assert!(harness.read(|world| world.pokes.is_empty()));
}

#[tokio::test]
async fn keeps_the_link_the_agent_finished_on_when_its_container_reports_none_after_the_closure_notice() {
    let harness = implementing();
    finish_on(&harness, Some(linked_ref())).await;
    assert!(harness.only_task().attempts[0].closure_notice.is_some());
    finish_on(&harness, None).await;

    let task = harness.only_task();
    assert_eq!(task.review_request, Some(linked_ref()));
    assert_eq!(task.active_container_id, None);
    assert_eq!(task.error, None);
}

#[tokio::test]
async fn sends_a_new_closure_notice_when_the_agent_finishes_on_a_different_pr_mr_after_the_first_notice() {
    let harness = implementing();
    finish_on(&harness, Some(linked_ref())).await;
    assert_eq!(harness.read(|world| world.pokes.len()), 1);

    finish_on(&harness, Some(own_ref())).await;

    let task = harness.only_task();
    let pokes = harness.read(|world| world.pokes.clone());
    assert_eq!(task.review_request, Some(own_ref()));
    assert_eq!(pokes.len(), 2);
    assert!(pokes[1].1.contains(&own_ref().url));
    assert!(task.attempts[0].closure_notice.is_some());
    assert_eq!(task.active_container_id.as_deref(), Some(CONTAINER_ID));

    finish_on(&harness, Some(own_ref())).await;

    assert_eq!(harness.read(|world| world.pokes.len()), 2);
    assert_eq!(harness.only_task().active_container_id, None);
}

#[tokio::test]
async fn drops_a_link_captured_mid_attempt_when_the_attempt_outlives_its_lifetime_without_a_pr_mr() {
    let harness = implementing();
    harness.tick().await;
    report_code(&harness, code_status(None));
    tick_at(&harness, parse_iso(RECENT_START).unwrap() + TimeDelta::milliseconds(ATTEMPT_MAX_LIFETIME_MS)).await;

    let task = harness.only_task();
    assert_eq!(task.phase, TaskPhase::Failed);
    assert!(task.error.unwrap().contains("still not finished after 24 hours"));
    assert_eq!(task.review_request, None);
}

#[tokio::test]
async fn leaves_the_release_candidates_when_an_approved_mid_attempt_link_is_cleared_or_replaced() {
    for finished_on in [None, Some(own_ref())] {
        let harness = implementing();
        let neighbour = |id: &str, number: &str, entered_at: &str| {
            let mut slot = candidate(0);
            slot.entered_at = entered_at.into();
            Task {
                id: id.into(),
                phase: TaskPhase::Paused,
                review_request: Some(linked(number, id)),
                release_candidate: Some(slot),
                ..linked_task()
            }
        };
        harness.deps.store.insert(neighbour("below", "20", "2026-08-20T09:00:00.000Z"));
        harness.tick().await;
        poll_approval(&harness).await;
        harness.deps.store.insert(neighbour("above", "21", "2026-08-20T13:00:00.000Z"));

        finish_on(&harness, finished_on.clone()).await;

        let task = harness.task("task-1");
        assert_eq!(task.review_request, finished_on);
        assert_eq!(task.approval, None);
        assert_eq!(task.release_candidate, None);
        assert_eq!(task.restack, None);
        assert_eq!(harness.task("above").restack.unwrap().exclude_branches, ["feature"]);
        assert_eq!(harness.task("below").restack, None);
        assert!(harness.task_broadcasts().iter().any(|task| task.id == "above" && task.restack.is_some()));
    }
}

#[tokio::test]
async fn continues_with_a_pr_mr_that_mentions_the_work_item_when_the_container_disappears_or_stops() {
    for (stopped, error) in [(false, "disappeared unexpectedly"), (true, "stopped unexpectedly")] {
        let item = RepoReviewRequest { ci_state: ReviewRequestCiState::Running, ..mentioning() };
        let harness = implementing().with(|world| world.snapshot = vec![item.clone()]);
        answer_with(&harness, item);
        harness.tick().await;
        lose_container(&harness, stopped);
        harness.tick().await;

        let task = harness.only_task();
        assert_eq!(task.review_request, Some(linked_ref()));
        assert_eq!(task.phase, TaskPhase::WaitingCi);
        assert!(task.attempts[0].error.as_ref().unwrap().contains(error));
    }
}

#[tokio::test]
async fn drops_a_pr_mr_that_does_not_mention_the_work_item_and_fails_when_the_container_disappears_or_stops() {
    for stopped in [false, true] {
        let harness = implementing();
        answer_with(&harness, review_request());
        harness.tick().await;
        poll_approval(&harness).await;
        lose_container(&harness, stopped);
        harness.tick().await;

        let task = harness.only_task();
        assert_eq!(task.review_request, None);
        assert_eq!(task.release_candidate, None);
        assert_eq!(task.phase, TaskPhase::Failed);
        assert!(task.error.unwrap().contains("did not open a PR/MR"));
    }
}

#[tokio::test]
async fn keeps_the_attempt_open_until_the_forge_can_say_whether_a_lost_containers_link_is_corroborated() {
    let harness = implementing();
    harness.fail(Op::GetReviewRequest, "forge is down");
    harness.tick().await;
    lose_container(&harness, false);
    harness.tick().await;

    let task = harness.only_task();
    assert_eq!(task.review_request, Some(linked_ref()));
    assert_eq!(task.active_container_id.as_deref(), Some(CONTAINER_ID));
    assert_eq!(task.error.as_deref(), Some("forge is down"));

    harness.recover(Op::GetReviewRequest);
    answer_with(&harness, review_request());
    harness.tick().await;
    assert_eq!(harness.only_task().review_request, None);
    assert_eq!(harness.only_task().phase, TaskPhase::Failed);
}

async fn stopped_with_approved_link(phase: TaskPhase, item: RepoReviewRequest) -> (Harness, String) {
    let harness = implementing();
    answer_with(&harness, item);
    let prompt = from_prompt(&harness);
    harness.tick().await;
    poll_approval(&harness).await;
    edit(&harness, "task-1", |task| task.phase = phase);
    (harness, prompt)
}

#[tokio::test]
async fn drops_an_uncorroborated_link_when_a_stopped_tasks_container_is_discarded_on_resume() {
    for phase in [TaskPhase::Paused, TaskPhase::Failed] {
        let (harness, prompt) = stopped_with_approved_link(phase, review_request()).await;
        resume_task(&harness.deps, "task-1", true).await.unwrap();

        let task = harness.only_task();
        assert_eq!(removed(&harness), [CONTAINER_ID]);
        assert_eq!(task.review_request, None);
        assert_eq!(task.approval, None);
        assert_eq!(task.release_candidate, None);
        assert!(harness.prompt(&prompt).review_request_ids.is_empty());
        assert_eq!(task.phase, TaskPhase::Spawning);

        harness.tick().await;
        assert!(merged(&harness).is_empty());
        if phase == TaskPhase::Failed {
            assert_eq!(spawns(&harness), [("task-1".to_string(), TaskStep::Implement)]);
        } else {
            let task = harness.only_task();
            assert_eq!(task.phase, TaskPhase::Failed);
            assert!(task.error.unwrap().contains("did not open a PR/MR"));
        }
    }
}

#[tokio::test]
async fn keeps_a_link_that_mentions_the_work_item_when_a_stopped_tasks_container_is_discarded_on_resume() {
    for phase in [TaskPhase::Paused, TaskPhase::Failed] {
        let (harness, prompt) = stopped_with_approved_link(phase, mentioning()).await;
        resume_task(&harness.deps, "task-1", true).await.unwrap();

        let task = harness.only_task();
        assert_eq!(removed(&harness), [CONTAINER_ID]);
        assert_eq!(task.review_request, Some(linked_ref()));
        assert!(task.approval.is_some());
        assert!(task.release_candidate.is_some());
        assert_eq!(harness.prompt(&prompt).review_request_ids, ["12"]);
        assert_eq!(task.phase, TaskPhase::Spawning);
    }
}

#[tokio::test]
async fn keeps_a_confirmed_link_on_discard_without_asking_the_forge() {
    let harness = implementing();
    finish_on(&harness, Some(linked_ref())).await;
    assert!(harness.only_task().attempts[0].closure_notice.is_some());
    edit(&harness, "task-1", |task| task.phase = TaskPhase::Paused);

    resume_task(&harness.deps, "task-1", true).await.unwrap();

    assert!(harness.read(|world| world.single_fetches.is_empty()));
    assert_eq!(removed(&harness), [CONTAINER_ID]);
    assert_eq!(harness.only_task().review_request, Some(linked_ref()));
}

#[tokio::test]
async fn refuses_to_discard_the_container_while_the_forge_cannot_say_whether_its_link_is_corroborated() {
    let harness = implementing();
    harness.fail(Op::GetReviewRequest, "forge is down");
    harness.tick().await;
    edit(&harness, "task-1", |task| task.phase = TaskPhase::Paused);
    let before = harness.only_task();

    let refusal = resume_task(&harness.deps, "task-1", true).await.unwrap_err();

    assert_eq!(refusal.to_string(), "forge is down");
    assert!(removed(&harness).is_empty());
    assert_eq!(harness.only_task(), before);
}

#[tokio::test]
async fn does_not_discard_the_container_of_a_task_that_was_deleted_while_the_forge_was_being_asked() {
    let harness = implementing();
    answer_with(&harness, review_request());
    harness.tick().await;
    edit(&harness, "task-1", |task| task.phase = TaskPhase::Paused);
    harness.during(Op::GetReviewRequest, |deps| deps.store.remove("task-1"));

    let refusal = resume_task(&harness.deps, "task-1", true).await.unwrap_err();

    assert!(refusal.to_string().contains("changed while its agent container was being discarded"));
    assert!(removed(&harness).is_empty());
    assert!(harness.deps.store.list().is_empty());
}

#[tokio::test]
async fn leaves_a_newer_attempt_alone_when_it_started_while_the_old_container_was_being_removed() {
    let (harness, prompt) = stopped_with_approved_link(TaskPhase::Failed, review_request()).await;
    harness.during(Op::RemoveContainer, |deps| {
        deps.store.update("task-1", |task| {
            task.attempts.push(TaskAttempt { container_id: Some("newer".into()), ..task.attempts[0].clone() });
            task.active_container_id = Some("newer".into());
            task.phase = TaskPhase::AgentRunning;
        });
    });

    let refusal = resume_task(&harness.deps, "task-1", true).await.unwrap_err();

    assert!(refusal.to_string().contains("changed while its agent container was being discarded"));
    let task = harness.only_task();
    assert_eq!(task.phase, TaskPhase::AgentRunning);
    assert_eq!(task.active_container_id.as_deref(), Some("newer"));
    assert_eq!(task.attempts[1].finished_at, None);
    assert_eq!(task.review_request, Some(linked_ref()));
    assert_eq!(harness.prompt(&prompt).review_request_ids, ["12"]);
}

#[tokio::test]
async fn refuses_a_discard_when_the_task_was_resumed_while_its_container_was_being_removed() {
    let (harness, _) = stopped_with_approved_link(TaskPhase::Paused, review_request()).await;
    harness.during(Op::RemoveContainer, |deps| {
        deps.store.update("task-1", |task| task.phase = TaskPhase::AgentRunning);
    });

    let refusal = resume_task(&harness.deps, "task-1", true).await.unwrap_err();

    assert!(refusal.to_string().contains("changed while its agent container was being discarded"));
    let task = harness.only_task();
    assert_eq!(task.phase, TaskPhase::AgentRunning);
    assert_eq!(task.active_container_id.as_deref(), Some(CONTAINER_ID));
    assert_eq!(task.review_request, Some(linked_ref()));
}

#[tokio::test]
async fn lets_the_approval_poll_cover_the_pr_mr_while_the_implement_agent_is_still_running() {
    let harness = implementing();
    harness.tick().await;
    poll_approval(&harness).await;

    let task = harness.only_task();
    assert_eq!(task.approval.unwrap().head_sha, "abc123");
    assert_eq!(task.phase, TaskPhase::AgentRunning);
    harness.tick().await;
    assert!(merged(&harness).is_empty());
    assert_eq!(harness.only_task().active_container_id.as_deref(), Some(CONTAINER_ID));
}
