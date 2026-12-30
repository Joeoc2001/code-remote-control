use axum::http::StatusCode;
use crc_protocol::{
    CreateTaskFromTextRequest, CreateTasksRequest, CreateTasksResponse, Task, TaskPhase, WorkItemError,
};
use crc_ui_tests::app::with_app;
use crc_ui_tests::fixtures::{CREATED_AT, github_repos, make_task, make_work_item};
use crc_ui_tests::page::{Element, Find, Page, Role};
use crc_ui_tests::stub::{ApiRequest, Reply};
use serde_json::json;

use crate::Recorded;

fn create_from_text(request: &ApiRequest) -> Reply {
    let CreateTaskFromTextRequest { text, .. } = request.body();
    let task = make_task(&format!("text-{}", text.len()), TaskPhase::Spawning, CREATED_AT);
    Reply::created(Task { work_item: None, source_text: Some(text), ..task })
}

fn create_from_work_items(request: &ApiRequest, failing: Option<&str>) -> Reply {
    let CreateTasksRequest { work_item_ids, .. } = request.body();
    let (failed, created): (Vec<_>, Vec<_>) = work_item_ids.into_iter().partition(|id| Some(id.as_str()) == failing);
    let create = |id: String| Task {
        work_item: Some(make_work_item(&id)),
        ..make_task(&format!("wi-{id}"), TaskPhase::Spawning, CREATED_AT)
    };
    let refuse =
        |id: String| WorkItemError { error: format!("Work item already has a live task ({id})"), work_item_id: id };
    let status = if failed.is_empty() { StatusCode::CREATED } else { StatusCode::MULTI_STATUS };
    let response = CreateTasksResponse {
        tasks: created.into_iter().map(create).collect(),
        errors: failed.into_iter().map(refuse).collect(),
    };
    Reply::Json(status, json!(response))
}

fn with_modal(work_items: &[&str], failing: Option<&'static str>, test: impl AsyncFnOnce(&Page, &Recorded)) {
    with_app([github_repos(&["example/repo", "example/other"])], async |app| {
        let items: Vec<_> = work_items.iter().map(|id| make_work_item(id)).collect();
        app.serve_with("/api/repo-work-items", move |_| Reply::ok(json!({ "items": items })));
        let recorded = Recorded::default();
        let creates = recorded.clone();
        app.serve_with("/api/tasks", move |request| {
            if request.method != "POST" {
                return Reply::Stubbed;
            }
            creates.record(&request);
            match request.segment(2) {
                Some("from-text") => create_from_text(&request),
                None => create_from_work_items(&request, failing),
                Some(other) => panic!("unexpected POST to {other}"),
            }
        });
        let page = app.open("/tasks").await;
        page.button("New Task").click().await;
        page.button("example/repo").click().await;
        test(&page, &recorded).await;
    });
}

fn heading(page: &Page) -> Element {
    page.heading("New Task")
}

fn text_area(page: &Page) -> Element {
    page.placeholder("Describe the feature or fix...")
}

async fn create_from_pasted_text(page: &Page, text: &str) {
    page.button("From pasted text").click().await;
    text_area(page).fill(text).await;
    page.exact_button("Create Task").click().await;
    page.all(Role::Status).appears().await;
}

#[test]
fn creates_from_pasted_text_repeatedly_keeping_the_text_repository_and_configuration() {
    with_modal(&[], None, async |page, recorded| {
        page.button("From pasted text").click().await;
        page.combobox("Configuration").select_label("Custom (one-off)…").await;
        page.button("▸ Customise per step").click().await;
        page.combobox("Create issue").appears().await;
        assert_eq!(page.exact_button("Cancel").count().await, 1);

        let text = "Add dark mode\nwith a toggle in the header";
        text_area(page).fill(text).await;
        let create = page.exact_button("Create Task");
        create.click().await;

        let notice = page.all(Role::Status);
        notice.appears().await;
        assert_eq!(notice.content().await, "Created task for \"Add dark mode\"");
        assert!(heading(page).is_visible().await);
        assert_eq!(text_area(page).value().await, text);
        assert!(page.combobox("Create issue").is_visible().await);
        assert_eq!(page.exact_button("Cancel").count().await, 0);
        assert_eq!(page.exact_button("Close").count().await, 1);

        text_area(page).fill("Add light mode").await;
        create.click().await;
        notice.come_to_read(&["Created task for \"Add light mode\""]).await;

        let request = |text: &str| {
            json!({
                "repoFullName": "example/repo",
                "repoSource": "github",
                "text": text,
                "configName": "default",
                "configByStep": {},
            })
        };
        assert_eq!(recorded.bodies("POST"), [request(text), request("Add light mode")]);

        page.button("From work items").click().await;
        notice.disappears().await;
    });
}

#[test]
fn truncates_a_long_first_line_in_the_confirmation() {
    with_modal(&[], None, async |page, _| {
        create_from_pasted_text(page, &"x".repeat(80)).await;
        let expected = format!("Created task for \"{}…\"", "x".repeat(60));
        assert_eq!(page.all(Role::Status).content().await, expected);
    });
}

#[test]
fn drops_created_work_items_keeps_unticked_ones_unticked_and_returns_to_loading_once_all_are_used() {
    with_modal(&["1", "2", "3"], None, async |page, recorded| {
        page.button("Load Open Work Items").click().await;
        let second = page.checkbox("#2 Issue 2");
        second.uncheck().await;
        page.text("2 of 3 selected").appears().await;

        page.button("Create 2 Tasks").click().await;
        let notice = page.all(Role::Status);
        notice.appears().await;
        assert_eq!(notice.content().await, "Created 2 tasks");
        assert!(heading(page).is_visible().await);
        page.text("0 of 1 selected").appears().await;
        assert_eq!(page.all(Role::Checkbox).count().await, 1);
        assert!(!second.is_checked().await);
        assert!(page.button("Create 0 Tasks").is_disabled().await);

        second.check().await;
        page.button("Create 1 Task").click().await;
        notice.come_to_read(&["Created 1 task"]).await;
        page.button("Load Open Work Items").appears().await;

        let created: Vec<_> = recorded.bodies("POST").iter().map(|body| body["workItemIds"].clone()).collect();
        assert_eq!(created, [json!(["1", "3"]), json!(["2"])]);
    });
}

#[test]
fn keeps_failed_work_items_listed_with_the_error_after_a_partial_failure() {
    with_modal(&["1", "2"], Some("2"), async |page, _| {
        page.button("Load Open Work Items").click().await;
        page.button("Create 2 Tasks").click().await;
        page.text("Created 1 tasks; 1 failed: Work item already has a live task (2)").appears().await;
        assert_eq!(page.all(Role::Status).content().await, "Created 1 task");
        page.text("1 of 1 selected").appears().await;
        assert_eq!(page.checkbox("#1 Issue 1").count().await, 0);
        assert!(page.checkbox("#2 Issue 2").is_checked().await);
        assert!(heading(page).is_visible().await);
    });
}

#[test]
fn clears_the_confirmation_when_the_repository_changes() {
    with_modal(&[], None, async |page, _| {
        create_from_pasted_text(page, "Something").await;
        page.button("example/other").click().await;
        page.all(Role::Status).disappears().await;
    });
}

fn closes_after_creating(close: impl AsyncFnOnce(&Page)) {
    with_modal(&[], None, async |page, _| {
        create_from_pasted_text(page, "Something").await;
        close(page).await;
        heading(page).disappears().await;
    });
}

#[test]
fn closes_with_escape_after_creating() {
    closes_after_creating(async |page| page.press("Escape").await);
}

#[test]
fn closes_with_the_x_button_after_creating() {
    closes_after_creating(async |page| page.button("×").click().await);
}

#[test]
fn closes_with_the_backdrop_after_creating() {
    closes_after_creating(async |page| page.click_at(2.0, 2.0).await);
}

#[test]
fn closes_with_the_footer_close_button_after_creating() {
    closes_after_creating(async |page| page.exact_button("Close").click().await);
}
