use axum::http::StatusCode;
use crc_protocol::InstanceState;
use crc_ui_tests::app::{App, with_app};
use crc_ui_tests::fixtures::{CREATED_AT, make_container, make_statuses};
use crc_ui_tests::page::{Element, Find, Page, Role};
use crc_ui_tests::stub::{ApiRequest, Reply};
use crc_ui_tests::until;
use serde_json::json;

const STATUSES: &str = "/api/containers/statuses";
const ABORTED: &str = "text=/timed out|abort/i";

fn with_home_page(test: impl AsyncFnOnce(&App, &Page)) {
    let container = make_container("listed", CREATED_AT, "running");
    let stubs = [
        (STATUSES, json!({ &container.id: make_statuses(InstanceState::Working, None) })),
        ("/api/containers", json!([container])),
    ];
    with_app(stubs, async |app| {
        let page = app.page().await;
        let shorten_time_outs = "
            const timeout = AbortSignal.timeout.bind(AbortSignal);
            AbortSignal.timeout = (ms) => timeout(Math.min(ms, 1000));";
        page.add_init_script(shorten_time_outs).await;
        page.goto("/").await;
        page.exact_text("Working").appears().await;
        test(app, &page).await;
        assert_eq!(page.errors(), Vec::<String>::new());
    });
}

async fn delete_all(page: &Page) -> Element {
    page.button("Delete All").click().await;
    let dialog = page.all(Role::Dialog);
    dialog.button("Delete All").click().await;
    dialog
}

fn shows_when_deleting(reply: fn() -> Reply, shown: fn(&Element) -> Element) {
    with_home_page(async |app, page| {
        app.serve_with(
            "/api/containers",
            move |request: ApiRequest| {
                if request.method == "DELETE" { reply() } else { Reply::Stubbed }
            },
        );
        shown(&delete_all(page).await).appears().await;
    });
}

#[test]
fn shows_the_servers_reason() {
    shows_when_deleting(
        || Reply::error(StatusCode::UNAUTHORIZED, "Unauthorized"),
        |dialog| dialog.text("Unauthorized"),
    );
}

#[test]
fn shows_the_status_of_a_failure_that_gives_no_reason() {
    shows_when_deleting(
        || Reply::Html(StatusCode::BAD_GATEWAY, "<h1>Bad gateway</h1>"),
        |dialog| dialog.text("The server answered with status 502"),
    );
}

#[test]
fn shows_each_removal_that_failed() {
    shows_when_deleting(
        || {
            let errors = json!([{ "id": "abc", "error": "in use" }, { "id": "def", "error": "busy" }]);
            Reply::Json(StatusCode::MULTI_STATUS, json!({ "removed": 1, "errors": errors }))
        },
        |dialog| dialog.text("Failed to delete 2 containers: abc: in use; def: busy"),
    );
}

#[test]
fn shows_the_browsers_reason_when_the_connection_fails() {
    with_home_page(async |_, page| {
        page.refuse_connections("DELETE", "/api/containers").await;
        delete_all(page).await.css("text=/fetch|load|connect/i").appears().await;
    });
}

#[test]
fn shows_that_the_request_timed_out() {
    shows_when_deleting(|| Reply::Never, |dialog| dialog.css(ABORTED));
}

#[test]
fn gives_up_on_a_reply_whose_body_stalls() {
    shows_when_deleting(|| Reply::Stalled, |dialog| dialog.css(ABORTED));
}

#[test]
fn keeps_a_polled_status_while_requests_time_out_and_drops_it_once_the_server_refuses() {
    with_home_page(async |app, page| {
        let badge = page.exact_text("Working");
        app.set_hung(STATUSES, true);
        until("two polls to time out", || page.failed("GET", STATUSES) == 2).await;
        assert!(badge.is_visible().await);

        app.serve_with(STATUSES, |_| Reply::error(StatusCode::INTERNAL_SERVER_ERROR, "broken"));
        app.set_hung(STATUSES, false);
        badge.disappears().await;
    });
}
