use crc_protocol::{Task, TaskForgeRebase, TaskPhase};
use crc_ui_tests::app::with_app;
use crc_ui_tests::fixtures::{CREATED_AT, make_task};
use crc_ui_tests::page::Find;
use serde_json::json;

#[test]
fn a_task_waiting_on_a_forge_rebase_is_labelled_as_rebasing_not_as_waiting_on_ci() {
    let forge_rebase =
        Some(TaskForgeRebase { head_sha: "abc123".into(), requested_at: "2026-01-02T00:05:00.000Z".into() });
    let rebasing = Task { forge_rebase, ..make_task("12", TaskPhase::Rebasing, "2026-01-02T00:00:00.000Z") };
    let waiting = make_task("13", TaskPhase::WaitingCi, CREATED_AT);
    with_app([("/api/tasks", json!([rebasing, waiting]))], async |app| {
        let page = app.open("/tasks").await;
        page.css("article h3").first().appears().await;
        let card = |title: &str| page.css("article").containing(page.css("h3").with_text(title));
        assert_eq!(card("#12 Task 12").exact_text("Rebasing").count().await, 1);
        assert_eq!(card("#12 Task 12").exact_text("Waiting on CI").count().await, 0);
        assert_eq!(card("#13 Task 13").exact_text("Waiting on CI").count().await, 1);
    });
}
