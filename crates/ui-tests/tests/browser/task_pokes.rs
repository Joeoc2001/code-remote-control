use chrono::{SecondsFormat, TimeDelta, Utc};
use crc_protocol::{Task, TaskAttempt, TaskPhase, TaskStep};
use crc_ui_tests::app::with_app;
use crc_ui_tests::fixtures::{CREATED_AT, make_attempt, make_task};
use crc_ui_tests::page::Find;
use serde_json::json;

#[test]
fn shows_how_often_and_how_recently_a_stalled_attempt_was_poked_and_nothing_for_an_attempt_never_poked() {
    let last_poked_at = Utc::now() - TimeDelta::seconds(10 * 60 + 5);
    let poked = TaskAttempt {
        container_id: Some("c0ffee".into()),
        started_at: "2026-01-01T01:00:00.000Z".into(),
        finished_at: None,
        poke_count: 3,
        last_poked_at: Some(last_poked_at.to_rfc3339_opts(SecondsFormat::Millis, true)),
        ..make_attempt(TaskStep::FixCi)
    };
    let task = Task {
        active_container_id: Some("c0ffee".into()),
        active_step: Some(TaskStep::FixCi),
        attempts: vec![make_attempt(TaskStep::Implement), poked],
        ..make_task("p", TaskPhase::AgentRunning, CREATED_AT)
    };
    with_app([("/api/tasks/p", json!(task))], async |app| {
        let page = app.open("/tasks/p").await;
        let attempt = |number: &str| page.css("li").with_text(number);
        attempt("#1").appears().await;
        assert!(attempt("#2").exact_text("Poked 3× · last 10 min ago").is_visible().await);
        assert_eq!(attempt("#1").text("Poked").count().await, 0);
    });
}
