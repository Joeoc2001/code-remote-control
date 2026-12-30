use crc_ui_tests::app::with_app;
use crc_ui_tests::fixtures::{CREATED_AT, make_container};
use crc_ui_tests::page::{Element, Find, Page, Role};
use crc_ui_tests::until;
use serde_json::json;

use crate::pause;

fn leave_while_held(
    path: &str,
    (method, api): (&str, &str),
    act: impl AsyncFnOnce(&Page),
    way_out: impl FnOnce(&Page) -> Element,
) {
    with_app([("/api/containers", json!([make_container("a", CREATED_AT, "exited")]))], async |app| {
        let held = app.hold(method, api);
        let page = app.page().await;
        page.goto_without_settling(path).await;
        act(&page).await;
        held.arrived().await;
        way_out(&page).click().await;
        page.until_path("/tasks").await;
        assert_eq!(page.finished(method, api), 0);
        held.release();
        until("the held request to finish", || page.finished(method, api) > 0).await;
        pause(200).await;
        assert_eq!(page.errors(), Vec::<String>::new());
    });
}

#[test]
fn the_containers_list_arrives_after_the_page_was_left() {
    leave_while_held(
        "/",
        ("GET", "/api/containers"),
        async |_| {},
        |page| page.exact_role(Role::Link, "Tasks").first(),
    );
}

#[test]
fn a_task_is_resumed_after_its_page_was_left() {
    let resume = async |page: &Page| page.exact_button("Resume").click().await;
    leave_while_held("/tasks/task-1", ("PATCH", "/api/tasks/task-1"), resume, |page| page.link("← All tasks"));
}
