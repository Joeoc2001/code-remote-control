use crc_protocol::{RepoSource, RepoWorkItem, Task, TaskPhase, WorkItemKind};
use crc_ui_tests::app::{App, with_app};
use crc_ui_tests::fixtures::{CREATED_AT, make_review_request_ref, make_task};
use crc_ui_tests::page::{Element, Find, Role};
use serde_json::{Value, json};

fn text_task(id: &str, created_at: &str, created_issue_url: Option<&str>) -> Task {
    Task {
        work_item: None,
        source_text: Some(format!("Text task {id}")),
        created_issue_url: created_issue_url.map(str::to_string),
        ..make_task(id, TaskPhase::AgentRunning, created_at)
    }
}

fn gitlab_task(id: &str) -> Task {
    let task = make_task(id, TaskPhase::WaitingCi, "2026-01-02T00:00:00.000Z");
    let work_item = task.work_item.clone().map(|item| RepoWorkItem {
        url: format!("https://gitlab.example.test/work_items/{id}"),
        kind: WorkItemKind::WorkItem,
        ..item
    });
    Task { repo_source: RepoSource::Gitlab, work_item, ..task }
}

fn with_tasks(test: impl AsyncFnOnce(&App)) {
    let issue_task = Task {
        review_request: Some(make_review_request_ref("34", "feature")),
        ..make_task("12", TaskPhase::WaitingCi, "2026-01-04T00:00:00.000Z")
    };
    let tasks = json!([
        issue_task,
        make_task("13", TaskPhase::Merged, "2026-01-03T00:00:00.000Z"),
        gitlab_task("7"),
        text_task("pending", CREATED_AT, Some("https://example.test/issues/99")),
        text_task("bare", "2025-12-31T00:00:00.000Z", None),
    ]);
    with_app([("/api/tasks/12", json!(issue_task)), ("/api/tasks", tasks)], test);
}

async fn badges(within: &Element) -> Value {
    let describe = "links => links.map(link =>
        [link.textContent.trim(), link.getAttribute('href'), link.getAttribute('aria-label')])";
    within.css("a[target=_blank]").eval_all(describe).await
}

#[test]
fn task_cards_show_the_work_item_badge_before_the_pr_mr_badge() {
    with_tasks(async |app| {
        let page = app.open("/tasks").await;
        page.css("article h3").first().appears().await;
        for (title, expected) in [
            (
                "#12 Task 12",
                json!([
                    ["Issue #12", "https://example.test/issues/12", "Open Issue #12 (open)"],
                    ["PR/MR #34", "https://example.test/pull/34", "Open PR/MR #34 (open)"],
                ]),
            ),
            ("#13 Task 13", json!([["Issue #13", "https://example.test/issues/13", "Open Issue #13 (closed)"]])),
            (
                "#7 Task 7",
                json!([["Work item #7", "https://gitlab.example.test/work_items/7", "Open Work item #7 (open)"]]),
            ),
            ("Text task pending", json!([["Issue", "https://example.test/issues/99", "Open Issue (open)"]])),
            ("Text task bare", json!([])),
        ] {
            let card = page.css("article").containing(page.css("h3").with_text(title));
            assert_eq!(card.count().await, 1, "{title}");
            assert_eq!(badges(&card).await, expected, "{title}");
        }
    });
}

#[test]
fn clicking_the_badge_on_a_task_card_opens_the_issue_without_navigating_to_the_task() {
    with_tasks(async |app| {
        let page = app.page().await;
        page.answer_other_sites("https://example.test/**").await;
        page.goto("/tasks").await;
        let badge = page.exact_role(Role::Link, "Open Issue #12 (open)");
        let popup = page.expect_popup(badge.click()).await;
        popup.wait_for_load_state(None).await.unwrap();
        assert_eq!(popup.url(), "https://example.test/issues/12");
        assert_eq!(page.path(), "/tasks");
    });
}

#[test]
fn the_task_view_shows_the_work_item_badge_before_the_pr_mr_badge() {
    with_tasks(async |app| {
        let page = app.open("/tasks/12").await;
        let issue = page.exact_role(Role::Link, "Open Issue #12 (open)");
        issue.appears().await;
        let expected = json!([
            ["Issue #12", "https://example.test/issues/12", "Open Issue #12 (open)"],
            ["PR/MR #34", "https://example.test/pull/34", "Open PR/MR #34 (open)"],
        ]);
        assert_eq!(badges(&issue.css("xpath=..")).await, expected);
    });
}
