use std::sync::Arc;

use async_trait::async_trait;
use crc_protocol::AppEvent;
use crc_server::agents::LogLines;
use crc_ui_tests::app::{App, with_app, with_app_streaming};
use crc_ui_tests::fixtures::{CREATED_AT, make_container};
use crc_ui_tests::page::{Find, Page};
use crc_ui_tests::stub::{Connection, Handshakes, Streams};
use crc_ui_tests::until;
use futures_util::{StreamExt, stream};
use parking_lot::Mutex;
use serde_json::json;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::{NO_STUBS, pause};

const BANNER: &str = "Connection lost — reconnecting...";
const CONTAINERS: &str = "/api/containers";
const CONTAINER_ID: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

async fn open(app: &App, path: &str) -> Page {
    let page = app.open(path).await;
    until("the connection", || app.connects() == 1).await;
    page
}

#[test]
fn is_a_websocket_and_stays_the_same_one_across_route_changes() {
    with_app(NO_STUBS, async |app| {
        let page = open(app, "/").await;
        for (path, api) in [("/tasks", "/api/tasks"), ("/quick-prompts", "/api/quick-prompts"), ("/", CONTAINERS)] {
            page.finishing("GET", api, page.css(&format!("header a[href='{path}']")).first().click()).await;
            page.until_path(path).await;
        }
        page.css("main").test_id("spinner").disappears().await;
        app.send(AppEvent::ContainerUpdated(make_container("delivered-live", CREATED_AT, "exited")));
        page.text("delivered-live").first().appears().await;
        assert_eq!(app.connects(), 1);
        assert_eq!(page.sockets_opened(), 1);
    });
}

#[test]
fn shows_a_spinner_until_the_containers_have_loaded() {
    with_app(NO_STUBS, async |app| {
        let held = app.hold("GET", CONTAINERS);
        let page = app.page().await;
        page.goto_without_settling("/").await;
        let spinner = page.css("main").test_id("spinner");
        spinner.appears().await;
        held.release();
        spinner.disappears().await;
    });
}

#[test]
fn shows_the_banner_while_the_server_is_unreachable_then_refetches() {
    with_app(NO_STUBS, async |app| {
        let page = open(app, "/").await;
        let banner = page.text(BANNER);
        assert_eq!(banner.count().await, 0);
        app.set_reachable(false);
        banner.appears().await;
        let fetches_while_down = page.finished("GET", CONTAINERS);
        app.set_reachable(true);
        banner.disappears().await;
        until("the refetch", || page.finished("GET", CONTAINERS) > fetches_while_down).await;
    });
}

#[test]
fn refetches_after_a_short_drop_instead_of_missing_what_changed_meanwhile() {
    with_app(NO_STUBS, async |app| {
        let page = open(app, "/").await;
        app.send(AppEvent::ContainerUpdated(make_container("before-drop", CREATED_AT, "exited")));
        page.text("before-drop").first().appears().await;
        let fetches_before = page.finished("GET", CONTAINERS);

        app.set_reachable(false);
        until("the disconnect", || app.count(Connection::Disconnected) == 1).await;
        app.respond(CONTAINERS, json!([make_container("during-drop", CREATED_AT, "exited")]));
        app.set_reachable(true);
        page.text("during-drop").first().appears().await;
        until("the reconnect", || app.connects() == 2).await;
        assert!(page.finished("GET", CONTAINERS) > fetches_before);
        assert_eq!(page.text("before-drop").count().await, 0);
    });
}

#[test]
fn offers_to_reload_the_page_while_the_server_is_unreachable() {
    with_app(NO_STUBS, async |app| {
        let page = open(app, "/").await;
        app.set_reachable(false);
        let reload = page.button("Reload");
        reload.appears().await;
        app.set_handshakes(Handshakes::Refused);
        app.set_reachable(true);
        page.expect_reload(reload.click()).await;
    });
}

#[test]
fn stops_retrying_and_says_so_when_the_server_refuses_the_credentials() {
    with_app(NO_STUBS, async |app| {
        let page = open(app, "/").await;
        app.set_authorized(false);
        app.drop_connections();
        page.text("The server refused the connection").appears().await;
        let refusals = app.count(Connection::Refused);
        assert!(refusals > 0);
        pause(3000).await;
        assert_eq!(app.count(Connection::Refused), refusals);

        page.return_to().await;
        pause(1500).await;
        assert_eq!(app.count(Connection::Refused), refusals);
    });
}

type Log = UnboundedSender<anyhow::Result<Vec<String>>>;

#[derive(Default)]
struct Logs(Mutex<Vec<Log>>);

impl Logs {
    fn opened(&self) -> usize {
        self.0.lock().len()
    }

    fn open(&self) -> Option<Log> {
        self.0.lock().iter().find(|log| !log.is_closed()).cloned()
    }
}

#[async_trait]
impl Streams for Logs {
    async fn open_log_lines(&self, _container_id: &str) -> anyhow::Result<LogLines> {
        let (sender, receiver) = unbounded_channel();
        self.0.lock().push(sender);
        let lines = |mut receiver: tokio::sync::mpsc::UnboundedReceiver<_>| async move {
            Some((receiver.recv().await?, receiver))
        };
        Ok(stream::unfold(receiver, lines).boxed())
    }
}

fn print(logs: &Logs, lines: &[&str]) {
    let lines = lines.iter().map(|line| line.to_string()).collect();
    logs.open().expect("a log is open").send(Ok(lines)).unwrap();
}

#[test]
fn carries_container_logs_starting_them_afresh_after_a_reconnect() {
    let logs = Arc::new(Logs::default());
    with_app_streaming(NO_STUBS, logs.clone(), async |app| {
        let page = open(app, &format!("/logs/{CONTAINER_ID}")).await;
        until("the log stream", || logs.open().is_some()).await;
        print(&logs, &["\u{1b}[31mfirst line\u{1b}[0m", "second line"]);
        page.exact_text("first line").appears().await;
        page.text("second line").appears().await;

        let opened = logs.opened();
        app.restart().await;
        until("the log stream to be reopened", || logs.opened() == opened + 1).await;
        assert_eq!(logs.0.lock().iter().filter(|log| !log.is_closed()).count(), 1);
        print(&logs, &["after restart"]);
        page.text("after restart").appears().await;
        assert_eq!(page.text("second line").count().await, 0);

        logs.0.lock().clear();
        page.text("Disconnected").appears().await;
    });
}
