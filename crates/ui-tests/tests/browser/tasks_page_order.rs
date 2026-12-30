use crc_protocol::{AppEvent, Task, TaskPhase};
use crc_ui_tests::app::{App, with_app};
use crc_ui_tests::fixtures::make_task;
use crc_ui_tests::page::{Element, Find};
use serde_json::json;

const PHASES: [TaskPhase; 6] = [
    TaskPhase::AgentRunning,
    TaskPhase::Failed,
    TaskPhase::Merged,
    TaskPhase::WaitingApproval,
    TaskPhase::WaitingCi,
    TaskPhase::Failed,
];

fn task(number: usize) -> Task {
    make_task(&number.to_string(), PHASES[number - 1], &format!("2026-01-0{number}T00:00:00.000Z"))
}

fn with_tasks(test: impl AsyncFnOnce(&App, &Element)) {
    let tasks: Vec<Task> = (1..=6).map(task).collect();
    with_app([("/api/tasks", json!(tasks))], async |app| {
        let page = app.open("/tasks").await;
        test(app, &page.css("article h3")).await;
    });
}

#[test]
fn lists_failed_tasks_then_tasks_needing_approval_then_the_rest_newest_first_within_each() {
    with_tasks(async |_, titles| {
        let expected = ["#6 Task 6", "#2 Task 2", "#4 Task 4", "#5 Task 5", "#3 Task 3", "#1 Task 1"];
        titles.come_to_read(&expected).await;
    });
}

#[test]
fn moves_a_task_into_its_new_group_when_a_task_updated_event_changes_its_phase() {
    with_tasks(async |app, titles| {
        titles.first().appears().await;
        let updated = |phase, number| AppEvent::TaskUpdated(Box::new(Task { phase, ..task(number) }));

        app.send(updated(TaskPhase::Failed, 1));
        let expected = ["#6 Task 6", "#2 Task 2", "#1 Task 1", "#4 Task 4", "#5 Task 5", "#3 Task 3"];
        titles.come_to_read(&expected).await;

        app.send(updated(TaskPhase::WaitingApproval, 5));
        let expected = ["#6 Task 6", "#2 Task 2", "#1 Task 1", "#5 Task 5", "#4 Task 4", "#3 Task 3"];
        titles.come_to_read(&expected).await;
    });
}
