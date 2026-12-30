use crc_protocol::{ClosureNotice, Task, TaskAttempt, TaskPhase, TaskStep};
use crc_ui_tests::app::with_app;
use crc_ui_tests::fixtures::{CREATED_AT, make_attempt, make_task};
use crc_ui_tests::page::Find;
use serde_json::json;

#[test]
fn shows_what_each_implement_agent_was_told_about_closing_the_issue_and_nothing_for_an_attempt_never_told() {
    let told = |closes_work_item| TaskAttempt {
        closure_notice: Some(ClosureNotice { closes_work_item, sent_at: "2026-01-01T00:09:00.000Z".into() }),
        ..make_attempt(TaskStep::Implement)
    };
    let task = Task {
        attempts: vec![told(true), make_attempt(TaskStep::Review), told(false)],
        ..make_task("c", TaskPhase::WaitingCi, CREATED_AT)
    };
    with_app([("/api/tasks/c", json!(task))], async |app| {
        let page = app.open("/tasks/c").await;
        let attempt = |number: &str| page.css("li").with_text(number);
        attempt("#1").appears().await;

        let closes = attempt("#1").exact_text("Told: closes issue");
        assert!(closes.is_visible().await);
        let title = closes.attribute("title").await.unwrap();
        assert!(title.contains("its PR/MR will close the issue when merged") && title.contains("2026"), "{title}");

        assert_eq!(attempt("#2").text("Told:").count().await, 0);

        let leaves_open = attempt("#3").exact_text("Told: leaves issue open");
        assert!(leaves_open.is_visible().await);
        let title = leaves_open.attribute("title").await.unwrap();
        assert!(title.contains("its PR/MR will not close the issue when merged"), "{title}");
    });
}
