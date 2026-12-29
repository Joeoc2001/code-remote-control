use crc_protocol::time::{Instant, parse_iso};
use crc_protocol::{
    MemberReleaseState, RELEASE_COOLDOWN_MS, ReleaseChainStatus, Task, is_pool_terminal, release_chain_status,
    release_slice, release_state_of,
};
use serde_json::{Value, json};

const APPROVED_AT: &str = "2026-03-01T12:00:00.000Z";
const LATER: &str = "2026-03-01T12:10:00.000Z";

fn approval(approved_at: &str) -> Value {
    json!({
        "approvedAt": approved_at, "headSha": "abc123", "diffHash": "diff-hash-1", "carriesTo": null,
        "rebasingFrom": null,
    })
}

fn task(overrides: Value) -> Task {
    let mut task = json!({
        "id": "1", "repoFullName": "example/repo", "repoSource": "github", "configByStep": {}, "attemptsByStep": {},
        "attempts": [], "consecutiveErrors": 0, "phase": "waiting_release", "createdAt": "2026-01-01T00:00:00.000Z",
        "updatedAt": "2026-01-01T00:00:00.000Z",
    });
    for (key, value) in overrides.as_object().unwrap() {
        task[key] = value.clone();
    }
    serde_json::from_value(task).unwrap()
}

fn candidate(id: &str, state: &str, overrides: Value) -> Task {
    let mut fields = json!({
        "id": id,
        "approval": approval(APPROVED_AT),
        "releaseCandidate": {
            "enteredAt": format!("2026-02-0{id}T00:00:00.000Z"), "state": state, "verified": null, "landing": null,
            "releasing": null,
        },
    });
    for (key, value) in overrides.as_object().unwrap() {
        fields[key] = value.clone();
    }
    task(fields)
}

fn member(id: &str) -> Task {
    candidate(id, "releasable", json!({}))
}

fn awaiting(id: &str) -> Task {
    candidate(id, "awaiting_approval", json!({ "phase": "waiting_approval", "approval": null }))
}

fn releasing(id: &str, state: &str) -> Task {
    let candidate_fields = json!({
        "enteredAt": "2026-02-01T00:00:00.000Z", "state": state, "verified": null, "landing": null,
        "releasing": { "startedAt": APPROVED_AT },
    });
    candidate(id, state, json!({ "releaseCandidate": candidate_fields }))
}

fn state(phase: &str) -> MemberReleaseState {
    release_state_of(&candidate("1", "releasable", json!({ "phase": phase })))
}

fn slice(stack: &[Task]) -> Vec<String> {
    release_slice(&stack.iter().collect::<Vec<_>>()).iter().map(|task| task.id.clone()).collect()
}

fn terminal(stack: &[Task]) -> bool {
    is_pool_terminal(&stack.iter().collect::<Vec<_>>())
}

fn at(minutes: i64) -> Instant {
    parse_iso(APPROVED_AT).unwrap() + chrono::TimeDelta::minutes(minutes)
}

fn status(stack: &[Task], now: Instant) -> Option<ReleaseChainStatus> {
    release_chain_status(&stack.iter().collect::<Vec<_>>(), now)
}

#[test]
#[should_panic(expected = "only a release candidate has a release state")]
fn only_a_release_candidate_has_a_release_state() {
    release_state_of(&task(json!({ "phase": "waiting_ci" })));
}

#[test]
fn reads_failed_and_paused_from_the_phase_whatever_was_stored() {
    let held = candidate("1", "releasable", json!({ "phase": "failed", "activeContainerId": "held" }));
    assert_eq!(state("failed"), MemberReleaseState::Failed);
    assert_eq!(release_state_of(&held), MemberReleaseState::Failed);
    assert_eq!(state("paused"), MemberReleaseState::Paused);
}

#[test]
fn is_pending_while_an_agent_container_is_active_or_the_phase_shows_the_task_is_moving() {
    let active = candidate("1", "releasable", json!({ "activeContainerId": "c0ffee" }));
    assert_eq!(release_state_of(&active), MemberReleaseState::Pending);
    for phase in ["spawning", "agent_running", "waiting_ci", "checking_closure"] {
        assert_eq!(state(phase), MemberReleaseState::Pending, "{phase}");
    }
}

#[test]
fn keeps_the_stored_state_of_a_task_at_rest() {
    assert_eq!(state("waiting_release"), MemberReleaseState::Releasable);
    assert_eq!(state("merging"), MemberReleaseState::Releasable);
    assert_eq!(release_state_of(&candidate("1", "blocked", json!({}))), MemberReleaseState::Blocked);
    assert_eq!(release_state_of(&candidate("1", "pending", json!({}))), MemberReleaseState::Pending);
    assert_eq!(release_state_of(&awaiting("1")), MemberReleaseState::AwaitingApproval);
}

#[test]
fn downgrades_a_releasable_task_whose_approval_was_revoked_since_the_last_check() {
    let revoked = candidate("1", "releasable", json!({ "approval": null }));
    assert_eq!(release_state_of(&revoked), MemberReleaseState::AwaitingApproval);
}

#[test]
fn is_pending_once_an_approval_arrives_for_a_task_recorded_as_awaiting_one() {
    let approved = candidate("1", "awaiting_approval", json!({ "phase": "waiting_approval" }));
    assert_eq!(release_state_of(&approved), MemberReleaseState::Pending);
}

#[test]
fn the_slice_is_the_longest_releasable_run_from_the_bottom_of_the_stack() {
    assert!(slice(&[]).is_empty());
    assert_eq!(slice(&[member("1"), member("2"), member("3")]), ["1", "2", "3"]);
    assert_eq!(slice(&[member("1"), member("2"), awaiting("3")]), ["1", "2"]);
}

#[test]
fn the_slice_stops_at_the_first_member_that_is_not_releasable_however_ready_the_ones_above_it_are() {
    for second in [
        awaiting("2"),
        candidate("2", "blocked", json!({})),
        candidate("2", "pending", json!({})),
        candidate("2", "releasable", json!({ "phase": "failed" })),
        candidate("2", "releasable", json!({ "phase": "paused" })),
        candidate("2", "releasable", json!({ "phase": "agent_running", "activeContainerId": "c0ffee" })),
    ] {
        let state = release_state_of(&second).into_str();
        assert_eq!(slice(&[member("1"), second.clone(), member("3")]), ["1"], "{state}");
        assert!(slice(&[second, member("3")]).is_empty(), "{state}");
    }
}

#[test]
fn the_slice_is_the_releasing_members_while_a_release_is_in_progress_and_never_widens_to_others() {
    assert_eq!(slice(&[releasing("1", "pending"), releasing("2", "releasable"), member("3")]), ["1", "2"]);
    assert!(slice(&[member("1"), releasing("2", "releasable")]).is_empty());
}

#[test]
fn the_pool_is_terminal_when_no_member_is_pending() {
    assert!(terminal(&[]));
    assert!(terminal(&[
        member("1"),
        awaiting("2"),
        candidate("3", "blocked", json!({})),
        candidate("4", "pending", json!({ "phase": "failed" })),
        candidate("5", "pending", json!({ "phase": "paused" })),
    ]));
    assert!(!terminal(&[member("1"), candidate("2", "pending", json!({}))]));
    assert!(!terminal(&[member("1"), candidate("2", "releasable", json!({ "phase": "waiting_ci" }))]));
    assert!(!terminal(&[member("1"), candidate("2", "releasable", json!({ "activeContainerId": "c0ffee" }))]));
}

#[test]
fn uses_a_15_minute_cooldown() {
    assert_eq!(RELEASE_COOLDOWN_MS, 15 * 60 * 1000);
}

#[test]
fn has_no_status_for_an_empty_pool() {
    assert_eq!(status(&[], at(0)), None);
}

#[test]
fn cools_down_until_15_minutes_after_the_latest_approval_in_the_slice() {
    let stack = [member("1"), candidate("2", "releasable", json!({ "approval": approval(LATER) })), member("3")];
    let cooling = ReleaseChainStatus::CoolingDown { slice_size: 3, ready_at: "2026-03-01T12:25:00.000Z".into() };
    for now in [at(0), at(16), at(25) - chrono::TimeDelta::milliseconds(1)] {
        assert_eq!(status(&stack, now), Some(cooling.clone()));
    }
    assert_eq!(status(&stack, at(25)), Some(ReleaseChainStatus::Ready { slice_size: 3 }));
}

#[test]
fn ignores_the_cooldown_of_a_member_outside_the_slice() {
    let stack = [member("1"), awaiting("2"), candidate("3", "releasable", json!({ "approval": approval(LATER) }))];
    let cooling = ReleaseChainStatus::CoolingDown { slice_size: 1, ready_at: "2026-03-01T12:15:00.000Z".into() };
    assert_eq!(status(&stack, at(14)), Some(cooling));
    assert_eq!(status(&stack, at(15)), Some(ReleaseChainStatus::Ready { slice_size: 1 }));
}

#[test]
fn says_nothing_is_releasable_when_the_bottom_member_is_not_ahead_of_anything_else() {
    let stack = [awaiting("1"), member("2"), candidate("3", "pending", json!({}))];
    assert_eq!(status(&stack, at(0)), Some(ReleaseChainStatus::NothingReleasable));
    assert_eq!(status(&stack, at(60)), Some(ReleaseChainStatus::NothingReleasable));
}

#[test]
fn names_the_pending_members_holding_the_slice_ahead_of_its_cooldown() {
    let stack = [
        member("1"),
        candidate("2", "pending", json!({})),
        candidate("3", "releasable", json!({ "phase": "waiting_ci" })),
    ];
    let waiting = ReleaseChainStatus::WaitingForTerminal { slice_size: 1, task_ids: vec!["2".into(), "3".into()] };
    assert_eq!(status(&stack, at(0)), Some(waiting.clone()));
    assert_eq!(status(&stack, at(60)), Some(waiting));
}

#[test]
fn is_not_held_by_members_that_are_awaiting_approval_failed_paused_or_blocked() {
    let stack = [
        member("1"),
        awaiting("2"),
        candidate("3", "releasable", json!({ "phase": "failed" })),
        candidate("4", "releasable", json!({ "phase": "paused" })),
        candidate("5", "blocked", json!({})),
    ];
    assert_eq!(status(&stack, at(15)), Some(ReleaseChainStatus::Ready { slice_size: 1 }));
}

#[test]
fn reports_a_release_in_progress_whatever_else_is_true_of_the_chain() {
    let stack = [releasing("1", "pending"), awaiting("2")];
    assert_eq!(status(&stack, at(0)), Some(ReleaseChainStatus::Releasing { slice_size: 1 }));
}
