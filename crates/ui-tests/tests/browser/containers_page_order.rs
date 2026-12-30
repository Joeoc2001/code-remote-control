use crc_protocol::InstanceState::{self, AwaitingBackground, Finished, Waiting, Working};
use crc_protocol::{AppEvent, ManagedContainer};
use crc_ui_tests::app::{App, with_app};
use crc_ui_tests::fixtures::{make_container, make_statuses};
use crc_ui_tests::page::{Find, Page};
use serde_json::{Map, Value, json};

const STATUSES: &str = "/api/containers/statuses";
const INITIAL_STATES: [(&str, InstanceState); 6] =
    [("a", Waiting), ("b", Working), ("d", Finished), ("e", AwaitingBackground), ("f", Waiting), ("g", Working)];

fn container(id: &str) -> ManagedContainer {
    let day = id.as_bytes()[0] - b'a' + 1;
    let status = if id == "c" { "exited" } else { "running" };
    make_container(id, &format!("2026-01-0{day}T00:00:00.000Z"), status)
}

fn statuses(changes: &[(&str, InstanceState)]) -> Map<String, Value> {
    let states = INITIAL_STATES.iter().chain(changes);
    states.map(|(id, state)| (id.to_string(), json!(make_statuses(*state, None)))).collect()
}

fn with_containers(test: impl AsyncFnOnce(&App, Page)) {
    let containers = ["a", "b", "c", "d", "e", "f", "g"].map(container);
    let stubs = [("/api/containers", json!(containers)), (STATUSES, json!(statuses(&[])))];
    with_app(stubs, async |app| {
        let page = app.page().await;
        test(app, page).await;
    });
}

#[test]
fn lists_waiting_then_finished_then_busy_then_status_less_containers_newest_first_within_each() {
    with_containers(async |_, page| {
        page.goto_without_settling("/").await;
        page.css("article h3").come_to_read(&["f", "a", "d", "g", "e", "b", "c"]).await;
    });
}

#[test]
fn moves_a_container_to_the_top_when_its_instance_status_changes_to_waiting() {
    with_containers(async |app, page| {
        page.goto("/").await;
        let titles = page.css("article h3");
        titles.come_to_read(&["f", "a", "d", "g", "e", "b", "c"]).await;

        app.respond(STATUSES, statuses(&[("b", Waiting)]));
        app.send(AppEvent::ContainerUpdated(container("b")));
        titles.come_to_read(&["f", "b", "a", "d", "g", "e", "c"]).await;

        app.respond(STATUSES, statuses(&[("b", Waiting), ("f", Working)]));
        app.send(AppEvent::ContainerUpdated(container("f")));
        titles.come_to_read(&["b", "a", "d", "g", "f", "e", "c"]).await;
    });
}

#[test]
fn titles_a_card_with_its_agents_task_and_drops_a_stopped_containers_status_at_once() {
    with_containers(async |app, page| {
        let mut described = statuses(&[]);
        described.insert("f".into(), json!(make_statuses(Waiting, Some("  Fix the build\n"))));
        app.respond(STATUSES, described);
        page.goto("/").await;
        let titles = page.css("article h3");
        titles.come_to_read(&["Fix the build", "a", "d", "g", "e", "b", "c"]).await;

        app.set_hung(STATUSES, true);
        app.send(AppEvent::ContainerUpdated(ManagedContainer { status: "exited".into(), ..container("f") }));
        titles.come_to_read(&["a", "d", "g", "e", "b", "f", "c"]).await;
    });
}
