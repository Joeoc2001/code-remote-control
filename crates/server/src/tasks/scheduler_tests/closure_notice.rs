use crc_protocol::{
    ClosureNotice, FinishedObservation, InstanceState, RepoReviewRequest, RepoSource, ReviewRequestCiState, Task,
    TaskPhase, TaskStep,
};

use super::pipeline_support::*;
use crate::tasks::scheduler::{MAX_CONSECUTIVE_ERRORS, STALL_POKE_INTERVAL_MS};
use crate::testing::fakes::{Harness, Op};
use crate::testing::fixtures::{
    CONTAINER_ID, CONTAINER_NAME, NOW, code_status, instance_status, linked_ref, review_request, work_item,
};

fn implementing(references: &[&str]) -> Harness {
    implementing_as(implementing_task(), references)
}

fn implementing_as(task: Task, references: &[&str]) -> Harness {
    let harness = with_agent([task], InstanceState::Finished).with(|world| {
        world.closing_references = references.iter().map(|reference| reference.to_string()).collect();
        world.snapshot = vec![RepoReviewRequest { ci_state: ReviewRequestCiState::Pending, ..review_request() }];
    });
    report_code(&harness, code_status(Some(linked_ref())));
    harness
}

fn pokes(harness: &Harness) -> Vec<(String, String)> {
    harness.read(|world| world.pokes.clone())
}

fn closing_fetches(harness: &Harness) -> Vec<(String, String)> {
    harness.read(|world| world.closing_reference_fetches.clone())
}

fn notice(closes_work_item: bool) -> Option<ClosureNotice> {
    Some(ClosureNotice { closes_work_item, sent_at: NOW.into() })
}

fn observed(head_sha: &str) -> Option<FinishedObservation> {
    Some(FinishedObservation { head_sha: head_sha.into(), observed_at: NOW.into() })
}

#[tokio::test]
async fn tells_the_agent_once_that_its_pr_will_close_the_issue_when_the_forge_lists_it_and_keeps_the_container() {
    let harness = implementing(&["#3", "#7"]);
    harness.tick().await;
    assert!(pokes(&harness).is_empty());
    assert!(closing_fetches(&harness).is_empty());

    harness.tick().await;

    assert_eq!(closing_fetches(&harness), pairs(&[("acme/widgets", "12")]));
    let sent = pokes(&harness);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0, CONTAINER_ID);
    assert!(sent[0].1.starts_with(
        "According to GitHub, pull request #12 at https://github.com/acme/widgets/pull/12 is currently set to close #7 when merged."
    ));
    assert!(!sent[0].1.contains(['\r', '\n']));
    assert!(removed(&harness).is_empty());
    let task = harness.only_task();
    assert_eq!(task.active_container_id.as_deref(), Some(CONTAINER_ID));
    assert_eq!(task.phase, TaskPhase::AgentRunning);
    assert_eq!(task.attempts[0].finished_at, None);
    assert_eq!(task.attempts[0].finished_observation, None);
    assert_eq!(task.attempts[0].closure_notice, notice(true));
    assert_eq!(task.attempts[0].poke_count, 0);
}

#[tokio::test]
async fn tells_the_agent_its_pr_will_not_close_the_issue_when_the_forge_does_not_list_it() {
    let harness = implementing(&["#3", "#70"]);
    ticks(&harness, 2).await;

    let sent = pokes(&harness);
    assert_eq!(sent.len(), 1);
    assert!(sent[0].1.starts_with(
        "According to GitHub, pull request #12 at https://github.com/acme/widgets/pull/12 will not close #7 when merged."
    ));
    assert!(!sent[0].1.contains(['\r', '\n']));
    assert!(removed(&harness).is_empty());
    assert_eq!(harness.only_task().attempts[0].closure_notice, notice(false));
}

#[tokio::test]
async fn words_the_notice_for_gitlab_on_a_gitlab_task() {
    let harness = implementing_as(Task { repo_source: RepoSource::Gitlab, ..implementing_task() }, &["#7"]);
    let mut opened = linked("45", "feature");
    opened.url = "https://gitlab.com/acme/widgets/-/merge_requests/45".into();
    report_code(&harness, code_status(Some(opened)));
    ticks(&harness, 2).await;

    assert_eq!(closing_fetches(&harness), pairs(&[("acme/widgets", "45")]));
    assert!(pokes(&harness)[0].1.starts_with(
        "According to GitLab, merge request !45 at https://gitlab.com/acme/widgets/-/merge_requests/45 is currently set to close #7 when merged."
    ));
}

#[tokio::test]
async fn finishes_the_attempt_normally_once_the_agent_has_settled_again_without_a_second_notice() {
    let harness = implementing(&["#7"]);
    ticks(&harness, 2).await;
    assert_eq!(pokes(&harness).len(), 1);

    harness.tick().await;
    assert!(removed(&harness).is_empty());
    assert_eq!(harness.only_task().attempts[0].finished_observation, observed("abc123"));

    harness.tick().await;

    let task = harness.only_task();
    assert_eq!(removed(&harness), [CONTAINER_ID]);
    assert_eq!(pokes(&harness).len(), 1);
    assert_eq!(closing_fetches(&harness).len(), 1);
    assert_eq!(task.active_container_id, None);
    assert!(task.attempts[0].finished_at.is_some());
    assert_eq!(task.attempts[0].error, None);
    assert_eq!(task.review_request, Some(linked_ref()));
    assert_eq!(task.attempts[0].closure_notice, notice(true));
}

#[tokio::test]
async fn waits_while_the_agent_works_on_the_notice_then_settles_on_the_head_it_pushed() {
    let harness = implementing(&[]);
    ticks(&harness, 2).await;
    assert_eq!(pokes(&harness).len(), 1);

    report_state(&harness, InstanceState::Working);
    ticks(&harness, 3).await;
    assert!(removed(&harness).is_empty());
    assert_eq!(harness.only_task().attempts[0].finished_observation, None);

    report_state(&harness, InstanceState::Finished);
    harness.edit(|world| world.code_status.get_mut(CONTAINER_NAME).unwrap().head_sha = "def456".into());
    harness.tick().await;
    assert!(removed(&harness).is_empty());
    assert_eq!(harness.only_task().attempts[0].finished_observation, observed("def456"));

    harness.tick().await;

    assert_eq!(removed(&harness), [CONTAINER_ID]);
    assert_eq!(pokes(&harness).len(), 1);
    assert_eq!(closing_fetches(&harness).len(), 1);
    assert!(harness.only_task().attempts[0].finished_at.is_some());
}

#[tokio::test]
async fn sends_no_notice_to_a_finished_agent_of_another_step() {
    for step in [TaskStep::FixCi, TaskStep::Rebase, TaskStep::AddressComments, TaskStep::Review] {
        let mut task = running(step);
        task.attempts[0].head_sha_before = Some("abc123".into());
        let harness = implementing_as(task, &["#7"]);
        ticks(&harness, 2).await;

        assert!(pokes(&harness).is_empty(), "{step}");
        assert!(closing_fetches(&harness).is_empty(), "{step}");
        assert_eq!(removed(&harness), [CONTAINER_ID], "{step}");
        assert_eq!(harness.only_task().attempts[0].closure_notice, None, "{step}");
    }
}

#[tokio::test]
async fn sends_no_notice_to_a_finished_create_issue_agent() {
    let harness = implementing_as(unlinked_text_task(TaskStep::CreateIssue), &["#7"]);
    let mut status = code_status(None);
    status.created_issue_url = Some(work_item().url);
    report_code(&harness, status);
    harness.edit(|world| world.work_items = vec![work_item()]);
    ticks(&harness, 2).await;

    assert!(pokes(&harness).is_empty());
    assert!(closing_fetches(&harness).is_empty());
    assert_eq!(removed(&harness), [CONTAINER_ID]);
}

#[tokio::test]
async fn holds_the_attempt_without_a_notice_when_the_agent_opened_no_pr_mr() {
    let harness = implementing(&["#7"]);
    report_code(&harness, code_status(None));
    ticks(&harness, 2).await;

    let task = harness.only_task();
    assert!(pokes(&harness).is_empty());
    assert!(closing_fetches(&harness).is_empty());
    assert_eq!(task.phase, TaskPhase::Failed);
    assert!(task.error.unwrap().contains("Implement agent finished without opening a PR/MR"));
    assert_eq!(task.attempts[0].closure_notice, None);
    assert!(removed(&harness).is_empty());
}

#[tokio::test]
async fn holds_the_attempt_without_a_notice_when_the_agent_did_not_report_is_material() {
    let harness = implementing(&["#7"]);
    harness.edit(|world| world.code_status.get_mut(CONTAINER_NAME).unwrap().is_material_change = None);
    ticks(&harness, 2).await;

    let task = harness.only_task();
    assert!(pokes(&harness).is_empty());
    assert!(closing_fetches(&harness).is_empty());
    assert_eq!(task.phase, TaskPhase::Failed);
    assert!(task.error.unwrap().contains("without writing true/false"));
    assert_eq!(task.attempts[0].closure_notice, None);
}

#[tokio::test]
async fn records_a_task_error_and_keeps_the_attempt_active_when_the_forge_cannot_report_closing_links_then_retries() {
    let harness = implementing(&["#7"]);
    harness.fail(Op::GetClosingReferences, "GitLab API error: 500");
    ticks(&harness, 2).await;

    let task = harness.only_task();
    assert!(pokes(&harness).is_empty());
    assert!(removed(&harness).is_empty());
    assert_eq!(task.error.as_deref(), Some("GitLab API error: 500"));
    assert_eq!(task.consecutive_errors, 1);
    assert_eq!(task.phase, TaskPhase::AgentRunning);
    assert_eq!(task.active_container_id.as_deref(), Some(CONTAINER_ID));
    assert_eq!(task.attempts[0].finished_at, None);
    assert_eq!(task.attempts[0].closure_notice, None);

    harness.recover(Op::GetClosingReferences);
    harness.tick().await;

    let task = harness.only_task();
    assert_eq!(pokes(&harness).len(), 1);
    assert_eq!(task.error, None);
    assert_eq!(task.consecutive_errors, 0);
    assert_eq!(task.attempts[0].closure_notice, notice(true));
}

#[tokio::test]
async fn holds_the_container_after_repeated_forge_errors_instead_of_finishing_without_a_notice() {
    let harness = implementing(&[]);
    harness.fail(Op::GetClosingReferences, "GitLab API error: 500");
    ticks(&harness, 1 + MAX_CONSECUTIVE_ERRORS as usize).await;

    let task = harness.only_task();
    assert!(pokes(&harness).is_empty());
    assert!(removed(&harness).is_empty());
    assert_eq!(task.phase, TaskPhase::Failed);
    assert!(task.error.unwrap().contains("GitLab API error: 500; its container was kept"));
    assert_eq!(task.active_container_id.as_deref(), Some(CONTAINER_ID));
    assert_eq!(task.attempts[0].closure_notice, None);
}

#[tokio::test]
async fn does_not_record_the_notice_as_sent_when_the_poke_fails_and_sends_it_on_the_next_tick() {
    let harness = implementing(&["#7"]);
    harness.fail(Op::PokeAgent, "'tmux send-keys -t' exited with status 1");
    ticks(&harness, 2).await;

    let task = harness.only_task();
    assert_eq!(task.attempts[0].closure_notice, None);
    assert_eq!(task.consecutive_errors, 1);
    assert!(removed(&harness).is_empty());

    harness.recover(Op::PokeAgent);
    harness.tick().await;

    let task = harness.only_task();
    assert_eq!(pokes(&harness).len(), 1);
    assert_eq!(task.attempts[0].closure_notice, notice(true));
    assert_eq!(task.consecutive_errors, 0);
}

fn silent_since_before_the_stall_interval(notice_sent_at: Option<String>) -> Harness {
    let stale = minutes_ago(STALL_POKE_INTERVAL_MS / 60_000 + 5);
    let mut task = implementing_task();
    task.attempts[0].started_at = stale.clone();
    task.attempts[0].closure_notice =
        Some(ClosureNotice { closes_work_item: true, sent_at: notice_sent_at.unwrap_or_else(|| stale.clone()) });
    implementing_as(task, &[]).with(|world| {
        let status = instance_status(InstanceState::Working, Some(&stale));
        world.instance_status.insert(CONTAINER_NAME.into(), status);
    })
}

#[tokio::test]
async fn counts_the_notice_as_a_sign_of_life_so_the_agent_is_not_stall_poked_straight_after_it() {
    let harness = silent_since_before_the_stall_interval(Some(minutes_ago(1)));
    harness.tick().await;

    assert!(pokes(&harness).is_empty());
    assert_eq!(harness.only_task().attempts[0].poke_count, 0);
}

#[tokio::test]
async fn still_stall_pokes_an_agent_that_has_been_silent_for_the_whole_interval_since_the_notice() {
    let harness = silent_since_before_the_stall_interval(None);
    harness.tick().await;

    let sent = pokes(&harness);
    assert_eq!(sent.len(), 1);
    assert!(sent[0].1.contains("No activity has been recorded"));
    assert_eq!(harness.only_task().attempts[0].poke_count, 1);
}
