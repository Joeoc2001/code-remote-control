use std::time::{Duration, Instant};

use crc_protocol::{AppEvent, InstanceState, ManagedContainer};
use crc_ui_tests::app::{App, with_app};
use crc_ui_tests::fixtures::{CREATED_AT, make_container, make_statuses};
use crc_ui_tests::page::{Find, Role};
use crc_ui_tests::stub::Connection::{Connected, Disconnected};
use crc_ui_tests::stub::Handshakes;
use crc_ui_tests::{until, until_within};
use serde_json::{Map, Value, json};

use crate::{NO_STUBS, pause};

const STALE: &str = "Couldn't refresh this page";
const STATUSES: &str = "/api/containers/statuses";
const TASK: &str = "/api/tasks/task-1";

fn loaded_container() -> [(&'static str, Value); 1] {
    [("/api/containers", json!([make_container("already-loaded", CREATED_AT, "exited")]))]
}

fn running() -> Vec<ManagedContainer> {
    (0..17).map(|index| make_container(&format!("running-{index}"), CREATED_AT, "running")).collect()
}

fn many_running() -> [(&'static str, Value); 2] {
    let status = |container: ManagedContainer| (container.id, json!(make_statuses(InstanceState::Working, None)));
    let statuses: Map<String, Value> = running().into_iter().map(status).collect();
    [("/api/containers", json!(running())), (STATUSES, json!(statuses))]
}

async fn connections(app: &App, count: usize) {
    until(&format!("connection {count}"), || app.connects() == count).await;
}

#[test]
fn keeps_a_healthy_connection_however_long_nothing_happens() {
    with_app(NO_STUBS, async |app| {
        let _page = app.open("/").await;
        connections(app, 1).await;
        pause(28_000).await;
        assert_eq!(app.events(), [Connected]);
    });
}

#[test]
fn opens_one_fresh_connection_on_returning_to_the_page_which_carries_what_happens_next() {
    with_app(loaded_container(), async |app| {
        let page = app.open("/").await;
        connections(app, 1).await;
        page.set_hidden(true).await;
        pause(500).await;
        assert_eq!(page.sockets_opened(), 1);
        app.respond("/api/containers", [make_container("changed-meanwhile", CREATED_AT, "exited")]);
        page.set_hidden(false).await;
        until_within(Duration::from_millis(900), "the fresh connection", || app.connects() == 2).await;
        page.text("changed-meanwhile").first().appears().await;
        app.send(AppEvent::ContainerUpdated(make_container("delivered-live", CREATED_AT, "exited")));
        page.text("delivered-live").first().appears().await;
        pause(2500).await;
        assert_eq!(page.sockets_opened(), 2);
        assert_eq!((app.count(Connected), app.count(Disconnected), app.events().len()), (2, 1, 3));
        assert_eq!(page.text("Connection lost").count().await, 0);
    });
}

#[test]
fn offers_to_reload_a_page_that_was_working_when_no_handshake_completes_after_its_time_in_the_background() {
    with_app(loaded_container(), async |app| {
        let page = app.open("/").await;
        connections(app, 1).await;
        page.set_hidden(true).await;
        app.set_handshakes(Handshakes::Hanging);
        app.drop_connections();
        pause(10_000).await;
        page.set_hidden(false).await;
        let reload = page.button("Reload");
        reload.appears().await;
        assert!(page.text("already-loaded").first().is_visible().await);

        app.set_handshakes(Handshakes::Answered);
        page.expect_reload(reload.click()).await;
        connections(app, 2).await;
        reload.disappears().await;
    });
}

fn keeps_on_screen(path: &str, api: &str, content: &str) {
    with_app(loaded_container(), async |app| {
        let page = app.open(path).await;
        let loaded = page.text(content).first();
        loaded.appears().await;
        app.set_failing(api, true);
        app.drop_connections();
        page.text(STALE).appears().await;
        assert!(loaded.is_visible().await);
        assert_eq!(page.button("Retry").count().await, 0);
        app.set_failing(api, false);
        page.text(STALE).disappears().await;
        assert!(loaded.is_visible().await);
    });
}

#[test]
fn keeps_the_containers_on_screen_when_a_refetch_fails_and_retries() {
    keeps_on_screen("/", "/api/containers", "already-loaded");
}

#[test]
fn keeps_the_tasks_on_screen_when_a_refetch_fails_and_retries() {
    keeps_on_screen("/tasks", "/api/tasks", "No tasks yet");
}

#[test]
fn keeps_a_task_on_screen_when_a_refetch_fails_and_retries() {
    keeps_on_screen("/tasks/task-1", TASK, "Task task-1");
}

#[test]
fn keeps_the_quick_prompts_on_screen_when_a_refetch_fails_and_retries() {
    keeps_on_screen("/quick-prompts", "/api/quick-prompts", "No quick-prompts yet");
}

#[test]
fn keeps_the_watched_repos_on_screen_when_a_refetch_fails_and_retries() {
    keeps_on_screen("/watched-repos", "/api/watched-repos", "No watched repositories yet");
}

#[test]
fn shows_the_error_page_when_nothing_has_loaded_yet_until_a_retry_succeeds() {
    with_app(loaded_container(), async |app| {
        app.set_failing("/api/containers", true);
        let page = app.page().await;
        page.goto_without_settling("/").await;
        until("the first load and the one on connecting to fail", || page.finished("GET", "/api/containers") == 2)
            .await;
        page.text("Failed to load containers").appears().await;
        app.set_failing("/api/containers", false);
        page.button("Retry").click().await;
        page.text("already-loaded").first().appears().await;
    });
}

#[test]
fn leaves_a_task_that_was_deleted_while_the_page_was_disconnected() {
    with_app(NO_STUBS, async |app| {
        let page = app.open("/tasks/task-1").await;
        page.text("Task task-1").first().appears().await;
        app.set_reachable(false);
        app.set_missing(TASK, true);
        app.set_reachable(true);
        page.until_path("/tasks").await;
        page.text("No tasks yet").appears().await;
        let requests = page.sent("GET", TASK);
        pause(6000).await;
        assert_eq!(page.sent("GET", TASK), requests);
    });
}

#[test]
fn shows_an_error_for_a_task_that_was_already_gone_when_the_page_opened() {
    with_app(NO_STUBS, async |app| {
        app.set_missing(TASK, true);
        let page = app.page().await;
        page.goto_without_settling("/tasks/task-1").await;
        page.text("Failed to load task").appears().await;
        assert_eq!(page.path(), "/tasks/task-1");
    });
}

#[test]
fn deletes_at_once_while_the_statuses_of_17_containers_hang() {
    with_app(many_running(), async |app| {
        app.set_hung(STATUSES, true);
        let page = app.page().await;
        page.goto_without_settling("/").await;
        page.text("running-0").first().appears().await;
        connections(app, 1).await;
        page.set_hidden(true).await;
        page.set_hidden(false).await;
        connections(app, 2).await;
        app.drop_connections();
        connections(app, 3).await;
        page.button("Delete All").click().await;
        let dialog = page.all(Role::Dialog);
        let started = Instant::now();
        dialog.button("Delete All").click().await;
        dialog.disappears().await;
        assert!(started.elapsed() < Duration::from_secs(1), "took {:?}", started.elapsed());
    });
}

const TRACK_PENDING_STATUS_REQUESTS: &str = "
    window.statusRequests = { pending: 0, mostPending: 0 };
    const { fetch } = window;
    window.fetch = async (...args) => {
        if (!(args[0].url ?? String(args[0])).includes('status')) return fetch(...args);
        const requests = window.statusRequests;
        requests.mostPending = Math.max(requests.mostPending, (requests.pending += 1));
        try {
            return await fetch(...args);
        } finally {
            requests.pending -= 1;
        }
    };";

#[test]
fn asks_for_every_status_in_one_request_and_does_not_pile_up_polls_behind_one_that_hangs() {
    with_app(many_running(), async |app| {
        let page = app.page().await;
        page.add_init_script(TRACK_PENDING_STATUS_REQUESTS).await;
        page.goto("/").await;
        let badges = page.exact_text("Working");
        badges.nth(16).appears().await;
        app.set_hung(STATUSES, true);
        let answered = || page.finished("GET", STATUSES) + page.failed("GET", STATUSES);
        until("the hung poll", || page.sent("GET", STATUSES) == answered() + 1).await;
        page.set_hidden(true).await;
        page.set_hidden(false).await;
        connections(app, 2).await;
        app.send(AppEvent::ContainerUpdated(running().remove(0)));
        until_within(Duration::from_secs(20), "the time-out", || page.failed("GET", STATUSES) == 1).await;
        let most_pending: u32 = page.eval("() => window.statusRequests.mostPending", ()).await;
        assert_eq!(most_pending, 1);
        assert_eq!(page.sent_paths_containing("status").iter().find(|path| *path != STATUSES), None);
        assert_eq!(badges.count().await, 17);
    });
}
