use crc_protocol::{
    ReleaseCandidate, ReleaseCandidateLanding, ReleaseCandidateReleasing, ReleaseCandidateVerification, ReleaseState,
    TaskApproval, TaskPhase, TaskRestack, TaskReviewRequestRef,
};

use super::*;
use crate::testing::fakes::Op;
use crate::testing::fixtures::linked_task;

const RELEASE_STARTED_AT: &str = "2026-08-20T11:30:00.000Z";

fn approval() -> TaskApproval {
    TaskApproval {
        approved_at: fixtures::NOW.into(),
        head_sha: "head".into(),
        diff_hash: None,
        carries_to: None,
        rebasing_from: None,
    }
}

fn releasing() -> Option<ReleaseCandidateReleasing> {
    Some(ReleaseCandidateReleasing { started_at: RELEASE_STARTED_AT.into() })
}

fn member(id: &str, minute: u32, state: ReleaseState) -> Task {
    Task {
        id: id.into(),
        phase: TaskPhase::WaitingRelease,
        review_request: Some(TaskReviewRequestRef {
            id: id.into(),
            url: format!("https://github.com/acme/widgets/pull/{id}"),
            source_branch: format!("feature-{id}"),
        }),
        approval: Some(approval()),
        release_candidate: Some(ReleaseCandidate {
            entered_at: format!("2026-08-20T11:0{minute}:00.000Z"),
            state,
            verified: None,
            landing: None,
            releasing: None,
        }),
        ..linked_task()
    }
}

fn candidate(id: &str, minute: u32) -> Task {
    let mut task = Task { approval: None, ..member(id, minute, ReleaseState::Releasable) };
    let candidate = task.release_candidate.as_mut().unwrap();
    candidate.verified = Some(ReleaseCandidateVerification { head_sha: format!("head-{id}"), parent_head_sha: None });
    candidate.landing = Some(ReleaseCandidateLanding {
        main_sha: "main-tip".into(),
        head_sha: format!("head-{id}"),
        refused_head_sha: None,
    });
    task
}

impl Api {
    async fn take_out(&self, id: &str) -> Reply {
        self.patch_task(id, json!({ "releaseCandidate": "remove" })).await
    }

    async fn release(&self) -> Reply {
        let body = json!({ "repoSource": "github", "repoFullName": "acme/widgets" });
        self.post("/api/release-candidates/release", body).await
    }

    fn restack_of(&self, id: &str) -> Option<Vec<String>> {
        self.harness.task(id).restack.map(|restack| restack.exclude_branches)
    }

    fn started_at(&self, id: &str) -> Option<String> {
        self.harness.task(id).release_candidate.and_then(|candidate| candidate.releasing).map(|run| run.started_at)
    }
}

fn branches(names: &[&str]) -> Option<Vec<String>> {
    Some(names.iter().map(|name| name.to_string()).collect())
}

#[tokio::test]
async fn takes_a_middle_task_out_withdraws_its_approval_and_flags_it_and_everything_above_it_for_a_restack() {
    let earlier = TaskRestack {
        exclude_branches: vec!["feature-9".into()],
        requested_at: "2026-08-20T09:00:00.000Z".into(),
        agent_required: true,
    };
    let api = Api::new([
        candidate("12", 0),
        Task { approval: Some(approval()), ..candidate("13", 1) },
        candidate("14", 2),
        Task { restack: Some(earlier), ..candidate("15", 3) },
    ]);
    let reply = api.take_out("13").await;
    let removed = api.harness.task("13");
    reply.assert(200, json!(removed));
    assert_eq!((&removed.release_candidate, &removed.approval), (&None, &None));
    assert_eq!(removed.approval_cancelled_at.as_deref(), Some(fixtures::NOW));
    assert_eq!(removed.phase, TaskPhase::WaitingApproval);
    assert_eq!(removed.restack.unwrap().requested_at, fixtures::NOW);
    assert_eq!(api.restack_of("13"), branches(&["feature-12"]));
    assert_eq!(api.harness.read(|world| world.unapproved.clone()), ["13"]);

    assert_eq!(api.restack_of("12"), None);
    assert!(api.harness.task("12").release_candidate.unwrap().landing.is_some());
    assert_eq!(api.restack_of("14"), branches(&["feature-13"]));
    assert_eq!(
        api.harness.task("14").release_candidate.unwrap(),
        ReleaseCandidate {
            entered_at: "2026-08-20T11:02:00.000Z".into(),
            state: ReleaseState::Pending,
            verified: None,
            landing: None,
            releasing: None,
        }
    );
    assert_eq!(api.restack_of("15"), branches(&["feature-9", "feature-13"]));
}

#[tokio::test]
async fn takes_the_tasks_above_a_removed_one_out_of_a_release_in_progress_leaving_the_ones_below_in_it() {
    let api = Api::new([("12", 0), ("13", 1), ("14", 2)].map(|(id, minute)| {
        let mut task = candidate(id, minute);
        task.release_candidate.as_mut().unwrap().releasing = releasing();
        task
    }));
    assert_eq!(api.take_out("13").await.status, 200);
    assert_eq!(api.started_at("12").as_deref(), Some(RELEASE_STARTED_AT));
    assert_eq!(api.harness.task("13").release_candidate, None);
    assert_eq!(api.started_at("14"), None);
}

#[tokio::test]
async fn needs_no_restack_of_the_bottom_task_itself_when_it_is_removed() {
    let api = Api::new([candidate("12", 0), candidate("13", 1)]);
    assert_eq!(api.take_out("12").await.status, 200);
    assert_eq!(api.restack_of("12"), None);
    assert_eq!(api.restack_of("13"), branches(&["feature-12"]));
}

#[tokio::test]
async fn leaves_tasks_in_other_repositories_untouched() {
    let elsewhere = Task { repo_full_name: "acme/gadgets".into(), ..candidate("13", 1) };
    let api = Api::new([candidate("12", 0), elsewhere]);
    assert_eq!(api.take_out("12").await.status, 200);
    assert_eq!(api.restack_of("13"), None);
}

#[tokio::test]
async fn refuses_to_remove_a_task_that_is_not_a_release_candidate() {
    let api = Api::new([linked_task()]);
    api.take_out("task-1").await.assert_error(409, "Task is not a release candidate");
}

#[tokio::test]
async fn rejects_any_other_release_candidate_value() {
    let api = Api::new([candidate("12", 0)]);
    api.patch_task("12", json!({ "releaseCandidate": "add" }))
        .await
        .assert_error(400, "releaseCandidate must be 'remove'");
}

#[tokio::test]
async fn flags_the_tasks_above_a_deleted_release_candidate_for_a_restack() {
    let api = Api::new([candidate("12", 0), candidate("13", 1)]);
    api.delete("/api/tasks/12").await.assert_no_content();
    assert_eq!(api.task_ids(), ["13"]);
    assert_eq!(api.restack_of("13"), branches(&["feature-12"]));
}

#[tokio::test]
async fn keeps_a_pause_that_landed_while_a_candidates_approval_was_being_withdrawn() {
    let api = Api::new([Task { approval: Some(approval()), ..candidate("12", 0) }, candidate("13", 1)]);
    api.harness.during(Op::Unapprove, |deps| {
        deps.store.update("12", |task| task.phase = TaskPhase::Paused);
    });
    assert_eq!(api.take_out("12").await.status, 200);
    let removed = api.harness.task("12");
    assert_eq!((removed.phase, removed.release_candidate, removed.approval), (TaskPhase::Paused, None, None));
}

#[tokio::test]
async fn sees_a_candidate_that_entered_the_stack_while_the_approval_was_being_withdrawn() {
    let api = Api::new([Task { approval: Some(approval()), ..candidate("12", 0) }]);
    api.harness.during(Op::Unapprove, |deps| deps.store.insert(candidate("13", 1)));
    assert_eq!(api.take_out("12").await.status, 200);
    assert_eq!(api.restack_of("13"), branches(&["feature-12"]));
}

#[tokio::test]
async fn stamps_exactly_the_slice_ignoring_its_cooldown_and_the_members_still_pending_above_it() {
    let api = Api::new([
        member("12", 0, ReleaseState::Releasable),
        member("13", 1, ReleaseState::Releasable),
        Task { phase: TaskPhase::WaitingApproval, approval: None, ..member("14", 2, ReleaseState::AwaitingApproval) },
        member("15", 3, ReleaseState::Releasable),
        Task { phase: TaskPhase::WaitingCi, ..member("16", 4, ReleaseState::Pending) },
        Task { repo_full_name: "acme/gadgets".into(), ..member("20", 0, ReleaseState::Releasable) },
    ]);
    api.release().await.assert(200, json!([api.harness.task("12"), api.harness.task("13")]));
    for id in ["12", "13"] {
        assert_eq!(api.started_at(id).as_deref(), Some(fixtures::NOW));
    }
    for id in ["14", "15", "16", "20"] {
        assert_eq!(api.started_at(id), None, "{id}");
    }
    assert_eq!(api.harness.task("12").phase, TaskPhase::WaitingRelease);
}

async fn assert_unreleasable(bottom: Task) {
    let api = Api::new([bottom, member("13", 1, ReleaseState::Releasable)]);
    api.release().await.assert_error(409, "No release candidate is ready to release");
    assert_eq!((api.started_at("12"), api.started_at("13")), (None, None));
}

macro_rules! unreleasable_bottoms {
    ($($name:ident: $bottom:expr,)*) => {
        $(#[tokio::test]
        async fn $name() {
            assert_unreleasable($bottom).await;
        })*
    };
}

unreleasable_bottoms! {
    refuses_when_the_bottom_member_awaits_approval: Task {
        phase: TaskPhase::WaitingApproval,
        approval: None,
        ..member("12", 0, ReleaseState::AwaitingApproval)
    },
    refuses_when_the_bottom_member_lost_its_approval_since_the_last_check:
        Task { approval: None, ..member("12", 0, ReleaseState::Releasable) },
    refuses_when_the_bottom_member_has_failed:
        Task { phase: TaskPhase::Failed, ..member("12", 0, ReleaseState::Releasable) },
    refuses_when_the_bottom_member_is_paused:
        Task { phase: TaskPhase::Paused, ..member("12", 0, ReleaseState::Releasable) },
    refuses_when_the_bottom_member_is_pending: member("12", 0, ReleaseState::Pending),
    refuses_when_the_bottom_member_has_an_agent_running: Task {
        phase: TaskPhase::AgentRunning,
        active_container_id: Some(fixtures::CONTAINER_ID.into()),
        ..member("12", 0, ReleaseState::Releasable)
    },
    refuses_when_the_bottom_member_is_waiting_on_ci_again:
        Task { phase: TaskPhase::WaitingCi, ..member("12", 0, ReleaseState::Releasable) },
    refuses_when_the_bottom_member_is_blocked: member("12", 0, ReleaseState::Blocked),
}

#[tokio::test]
async fn refuses_when_the_repository_has_no_release_candidates() {
    let elsewhere = Task { repo_full_name: "acme/gadgets".into(), ..member("20", 0, ReleaseState::Releasable) };
    let api = Api::new([elsewhere]);
    api.release().await.assert_error(409, "No release candidate is ready to release");
    assert_eq!(api.started_at("20"), None);
}

#[tokio::test]
async fn refuses_while_a_release_is_in_progress_without_widening_it() {
    let mut bottom = member("12", 0, ReleaseState::Releasable);
    bottom.release_candidate.as_mut().unwrap().releasing = releasing();
    let api = Api::new([bottom, member("13", 1, ReleaseState::Releasable)]);
    api.release().await.assert_error(409, "A release is already in progress");
    assert_eq!(api.started_at("12").as_deref(), Some(RELEASE_STARTED_AT));
    assert_eq!(api.started_at("13"), None);
}

async fn assert_rejected(body: Value, error: &str) {
    let api = Api::new([member("12", 0, ReleaseState::Releasable)]);
    api.post("/api/release-candidates/release", body).await.assert_error(400, error);
    assert_eq!(api.started_at("12"), None);
}

#[tokio::test]
async fn rejects_a_missing_repository() {
    assert_rejected(json!({}), "repoFullName is required").await;
}

#[tokio::test]
async fn rejects_an_unknown_forge() {
    let body = json!({ "repoSource": "bitbucket", "repoFullName": "acme/widgets" });
    assert_rejected(body, "repoSource must be 'github' or 'gitlab'").await;
}

#[tokio::test]
async fn rejects_a_malformed_repository_name() {
    let body = json!({ "repoSource": "github", "repoFullName": "widgets" });
    assert_rejected(body, "GitHub repoFullName must be in owner/repo format").await;
}
