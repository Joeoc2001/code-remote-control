use crc_protocol::{Task, TaskApproval, TaskAttempt, TaskPhase, TaskStep};
use crc_ui_tests::app::with_app;
use crc_ui_tests::fixtures::{CREATED_AT, make_attempt, make_review_request_ref, make_task};
use crc_ui_tests::page::Find;
use crc_ui_tests::stub::Reply;
use serde_json::json;

use crate::Recorded;

const SUMMARY: &str = "text=/^Approved in CRC since/";

fn approval() -> TaskApproval {
    TaskApproval {
        approved_at: "2026-01-01T02:00:00.000Z".into(),
        head_sha: "0123456789abcdef".into(),
        diff_hash: Some("diff-hash-1".into()),
        carries_to: None,
        rebasing_from: None,
    }
}

fn task_with(approval: Option<TaskApproval>) -> Task {
    Task { approval, ..make_task("a", TaskPhase::WaitingCi, CREATED_AT) }
}

fn approved_task() -> Task {
    let reporting = |step, is_material| TaskAttempt { is_material, ..make_attempt(step) };
    Task {
        attempts: vec![
            reporting(TaskStep::Implement, Some(true)),
            reporting(TaskStep::Review, None),
            reporting(TaskStep::Rebase, Some(false)),
        ],
        ..task_with(Some(approval()))
    }
}

#[test]
fn shows_each_attempts_is_material_report_and_nothing_for_an_attempt_that_made_none() {
    with_app([("/api/tasks/a", json!(approved_task()))], async |app| {
        let page = app.open("/tasks/a").await;
        let attempt = |number: &str| page.css("li").with_text(number);
        attempt("#1").appears().await;
        assert!(attempt("#1").exact_text("Material").is_visible().await);
        assert_eq!(attempt("#2").text("material").count().await, 0);
        assert!(attempt("#3").exact_text("Not material").is_visible().await);
    });
}

#[test]
fn shows_the_stored_approval_with_its_pinned_head_and_revokes_it_on_request() {
    with_app([("/api/tasks/a", json!(approved_task()))], async |app| {
        let recorded = Recorded::default();
        let patches = recorded.clone();
        app.serve_with("/api/tasks/a", move |request| {
            if request.method != "PATCH" {
                return Reply::Stubbed;
            }
            patches.record(&request);
            Reply::ok(Task { approval: None, ..approved_task() })
        });
        let page = app.open("/tasks/a").await;
        let summary = page.css(SUMMARY);
        summary.appears().await;
        let text = summary.inner_text().await;
        assert!(text.ends_with("(head 01234567)"), "{text}");

        page.button("Revoke approval").click().await;
        summary.disappears().await;
        assert_eq!(recorded.bodies("PATCH"), [json!({ "approval": "revoke" })]);
        assert_eq!(page.button("Revoke approval").count().await, 0);
    });
}

fn names_the_head_it_carries_over_to(approval: TaskApproval, expected: &str) {
    with_app([("/api/tasks/a", json!(task_with(Some(approval))))], async |app| {
        let page = app.open("/tasks/a").await;
        let summary = page.css(SUMMARY);
        summary.appears().await;
        let text = summary.inner_text().await;
        assert!(text.ends_with(expected), "{text}");
    });
}

#[test]
fn names_the_head_an_approval_carries_over_to() {
    let carried = TaskApproval { carries_to: Some("fedcba9876543210".into()), ..approval() };
    names_the_head_it_carries_over_to(carried, "(head 01234567, carries over to fedcba98)");
}

#[test]
fn names_the_forge_rebase_an_approval_carries_over_to() {
    let rebasing = TaskApproval { rebasing_from: Some("0123456789abcdef".into()), ..approval() };
    names_the_head_it_carries_over_to(rebasing, "(head 01234567, carries over to the head the forge rebase produces)");
}

fn shows_no_approval(task: Task, loaded: &str) {
    with_app([("/api/tasks/a", json!(task))], async |app| {
        let page = app.open("/tasks/a").await;
        page.text(loaded).first().appears().await;
        assert_eq!(page.text("Approved in CRC").count().await, 0);
        assert_eq!(page.button("Revoke approval").count().await, 0);
    });
}

#[test]
fn shows_no_approval_for_a_task_without_one() {
    let unapproved = Task { phase: TaskPhase::WaitingApproval, ..task_with(None) };
    shows_no_approval(unapproved, "No agents have been spawned yet.");
}

#[test]
fn shows_no_approval_or_revoke_button_once_the_pr_mr_has_merged() {
    let merged = Task {
        phase: TaskPhase::CheckingClosure,
        review_request: Some(make_review_request_ref("12", "feature")),
        merged_at: Some("2026-01-01T03:00:00.000Z".into()),
        attempts: vec![TaskAttempt { is_material: Some(true), ..make_attempt(TaskStep::Implement) }],
        ..task_with(None)
    };
    shows_no_approval(merged, "#1");
}
