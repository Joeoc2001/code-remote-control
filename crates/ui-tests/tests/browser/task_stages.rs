use crc_protocol::{Task, TaskAttempt, TaskPhase, TaskStage, TaskStep};
use crc_ui_tests::app::{App, with_app};
use crc_ui_tests::fixtures::{CREATED_AT, make_attempt, make_review_request_ref, make_task};
use crc_ui_tests::page::Find;
use serde_json::json;

const LOG: &str = "/api/tasks/s/attempts/1/log";

fn with_staged_tasks(test: impl AsyncFnOnce(&App)) {
    let at = |step, started_at: &str, finished_at: &str| TaskAttempt {
        started_at: started_at.into(),
        finished_at: Some(finished_at.into()),
        ..make_attempt(step)
    };
    let second_stage = Task {
        review_request: Some(make_review_request_ref("13", "stage-2")),
        attempts: vec![
            at(TaskStep::Implement, CREATED_AT, "2026-01-01T00:10:00.000Z"),
            at(TaskStep::Review, "2026-01-01T00:20:00.000Z", "2026-01-01T00:25:00.000Z"),
            at(TaskStep::Implement, "2026-01-01T02:00:00.000Z", "2026-01-01T02:10:00.000Z"),
        ],
        completed_stages: vec![TaskStage {
            review_request: make_review_request_ref("11", "stage-1"),
            started_at: CREATED_AT.into(),
            merged_at: "2026-01-01T01:00:00.000Z".into(),
            first_attempt_index: 0,
            attempt_count: 2,
        }],
        stage_started_at: "2026-01-01T01:02:00.000Z".into(),
        ..make_task("s", TaskPhase::WaitingCi, CREATED_AT)
    };
    let checking = Task {
        review_request: Some(make_review_request_ref("21", "c")),
        merged_at: Some("2026-01-02T01:00:00.000Z".into()),
        ..make_task("c", TaskPhase::CheckingClosure, "2026-01-02T00:00:00.000Z")
    };
    let stubs = [
        ("/api/tasks/s", json!(second_stage)),
        ("/api/tasks", json!([second_stage, checking])),
        (LOG, json!({ "log": "stage one review log" })),
    ];
    with_app(stubs, test);
}

#[test]
fn shows_previous_stages_collapsed_above_the_task_with_only_the_current_stages_attempts_listed() {
    with_staged_tasks(async |app| {
        let page = app.open("/tasks/s").await;
        let previous = page.css("details").with_text("Previous stages (1)");
        previous.appears().await;
        assert_eq!(previous.attribute("open").await, None);
        assert!(!page.heading("Stage 1").is_visible().await);
        let title = page.heading("#s Task s").bounds().await;
        assert!(previous.bounds().await.y < title.y, "previous stages should sit above the task header");

        let numbers = "li > div > span:first-child";
        let current = page.css("section").with_text("Stage 2 attempts");
        assert_eq!(current.css(numbers).contents().await, ["#3"]);

        previous.css("summary").click().await;
        page.heading("Stage 1").appears().await;
        let merged = previous.link("PR/MR #11").attribute("href").await;
        assert_eq!(merged.as_deref(), Some("https://example.test/pull/11"));
        assert_eq!(previous.css(numbers).contents().await, ["#1", "#2"]);

        previous.css("li").nth(1).button("Show log").click().await;
        previous.text("stage one review log").appears().await;
        assert_eq!(page.sent_paths_containing("/attempts/"), [LOG]);
    });
}

#[test]
fn labels_stage_numbers_and_the_closure_check_on_the_task_list() {
    with_staged_tasks(async |app| {
        let page = app.open("/tasks").await;
        page.css("article h3").first().appears().await;
        assert!(page.css("article").with_text("Task s").exact_text("Stage 2").is_visible().await);

        let checking = page.css("article").with_text("Task c");
        assert!(checking.exact_text("Checking issue").is_visible().await);
        assert_eq!(checking.css("text=/^Stage \\d/").count().await, 0);
    });
}
