use crc_protocol::{ManagedContainer, ReleaseCandidate, ReleaseState, Task, TaskApproval, TaskPhase};
use serde_json::json;

pub fn make_container(id: &str, created_at: &str) -> ManagedContainer {
    serde_json::from_value(json!({
        "id": id,
        "name": format!("crc-{id}"),
        "configName": "default",
        "agent": "claude",
        "repoName": "example/repo",
        "status": "running",
        "health": { "container": "running", "agent": "unknown", "gpu": "none" },
        "createdAt": created_at,
    }))
    .unwrap()
}

pub fn make_task(id: &str, phase: TaskPhase, created_at: &str) -> Task {
    serde_json::from_value(json!({
        "id": id,
        "repoFullName": "example/repo",
        "repoSource": "github",
        "workItem": {
            "id": id,
            "reference": format!("#{id}"),
            "title": format!("Task {id}"),
            "url": format!("https://example.test/issues/{id}"),
            "body": null,
            "kind": "issue",
        },
        "configByStep": {},
        "phase": phase,
        "attemptsByStep": {},
        "attempts": [],
        "consecutiveErrors": 0,
        "createdAt": created_at,
        "updatedAt": created_at,
    }))
    .unwrap()
}

pub fn approval_at(approved_at: &str) -> TaskApproval {
    TaskApproval {
        approved_at: approved_at.to_owned(),
        head_sha: "abc123".to_owned(),
        diff_hash: Some("diff-hash-1".to_owned()),
        carries_to: None,
        rebasing_from: None,
    }
}

pub fn candidate(id: &str, entered_at: &str) -> Task {
    Task {
        approval: Some(approval_at("2026-02-04T00:00:00.000Z")),
        release_candidate: Some(ReleaseCandidate {
            entered_at: entered_at.to_owned(),
            state: ReleaseState::Releasable,
            verified: None,
            landing: None,
            releasing: None,
        }),
        ..make_task(id, TaskPhase::WaitingRelease, "2026-01-01T00:00:00.000Z")
    }
}

pub fn in_state(mut task: Task, state: ReleaseState) -> Task {
    task.release_candidate.as_mut().unwrap().state = state;
    task
}

pub fn awaiting(task: Task) -> Task {
    let task = Task { phase: TaskPhase::WaitingApproval, approval: None, ..task };
    in_state(task, ReleaseState::AwaitingApproval)
}
