use std::collections::HashSet;

use crc_protocol::{ContainerStatuses, InstanceState, InstanceStatus, PendingTask, PendingTaskKind};
use crc_ui_tests::app::{App, with_app};
use crc_ui_tests::fixtures::{container_page_stubs, make_code_status, make_container};
use crc_ui_tests::page::{Element, Find, Page};
use serde_json::{Map, Value, json};

const UPDATED_AT: &str = "2026-08-30T10:00:00.000Z";

struct Case {
    id: &'static str,
    created_at: &'static str,
    status: InstanceStatus,
}

fn case(id: &'static str, created_at: &'static str, state: InstanceState) -> Case {
    let updated_at = Some(UPDATED_AT.to_string());
    let status =
        InstanceStatus { state, pending_tasks: None, updated_at: updated_at.clone(), last_activity_at: updated_at };
    Case { id, created_at, status }
}

fn awaiting(id: &'static str, created_at: &'static str, tasks: &[(PendingTaskKind, &str)]) -> Case {
    let mut case = case(id, created_at, InstanceState::AwaitingBackground);
    let pending = tasks.iter().enumerate();
    let pending = pending.map(|(index, (kind, label))| PendingTask {
        id: format!("task-{index}"),
        kind: *kind,
        label: label.to_string(),
    });
    case.status.pending_tasks = Some(pending.collect());
    case
}

const CI_RUN: (PendingTaskKind, &str) = (PendingTaskKind::Shell, "Wait for the CI run");
const DEV_SERVER: (PendingTaskKind, &str) = (PendingTaskKind::Shell, "npm run dev");
const REVIEW: (PendingTaskKind, &str) = (PendingTaskKind::Agent, "Review the diff");
const REMOTE: (PendingTaskKind, &str) = (PendingTaskKind::Remote, "Remote work");
const BUILD_LOG: (PendingTaskKind, &str) = (PendingTaskKind::Monitor, "Watch the build log");

fn cases() -> Vec<Case> {
    vec![
        case("working", "2026-08-30T09:06:00.000Z", InstanceState::Working),
        case("waiting", "2026-08-30T09:05:00.000Z", InstanceState::Waiting),
        awaiting("mixed", "2026-08-30T09:04:00.000Z", &[CI_RUN, REVIEW]),
        case("finished", "2026-08-30T09:03:00.000Z", InstanceState::Finished),
        awaiting("shells", "2026-08-30T09:02:00.000Z", &[CI_RUN, DEV_SERVER]),
        awaiting("agents", "2026-08-30T09:01:00.000Z", &[REVIEW, REMOTE]),
        awaiting("monitor", "2026-08-30T09:00:00.000Z", &[BUILD_LOG]),
        awaiting("monitor-and-shell", "2026-08-30T08:59:00.000Z", &[BUILD_LOG, CI_RUN]),
        awaiting("monitor-and-agent", "2026-08-30T08:58:00.000Z", &[BUILD_LOG, REVIEW]),
    ]
}

fn with_containers(test: impl AsyncFnOnce(&App)) {
    let mut containers = Vec::new();
    let mut listed = Map::new();
    let mut stubs: Vec<(String, Value)> = Vec::new();
    for Case { id, created_at, status } in cases() {
        let container = make_container(id, created_at, "running");
        listed.insert(id.into(), json!(ContainerStatuses { instance_status: Some(status.clone()), code_status: None }));
        let on_its_page = ContainerStatuses {
            instance_status: Some(status),
            code_status: Some(make_code_status(Some("Address issue #98"))),
        };
        stubs.extend(container_page_stubs(&container, &on_its_page));
        containers.push(container);
    }
    stubs.push(("/api/containers".into(), json!(containers)));
    stubs.push(("/api/containers/statuses".into(), json!(listed)));
    with_app(stubs, test);
}

async fn open(app: &App, id: &str) -> (Page, Element) {
    let page = app.open(&format!("/view/{id}")).await;
    let badge = page.css("span[title*='20']:text-matches('Working|Waiting|Finished')").first();
    badge.appears().await;
    (page, badge)
}

fn renders(id: &str, colour: &str, label: &str) {
    with_containers(async |app| {
        let (_page, badge) = open(app, id).await;
        assert_eq!(badge.content().await.trim(), label);
        let class = badge.attribute("class").await.unwrap();
        assert!(class.split_whitespace().any(|class| class == format!("badge-{colour}")), "{class}");
    });
}

#[test]
fn renders_an_info_working_pill_for_the_working_state() {
    renders("working", "info", "Working");
}

#[test]
fn renders_a_warning_waiting_pill_for_the_waiting_state() {
    renders("waiting", "warning", "Waiting");
}

#[test]
fn renders_a_secondary_waiting_on_background_tasks_pill_for_the_awaiting_background_state() {
    renders("mixed", "secondary", "Waiting on background tasks");
}

#[test]
fn renders_a_success_finished_pill_for_the_finished_state() {
    renders("finished", "success", "Finished");
}

#[test]
fn every_state_is_styled_distinctly_rather_than_sharing_a_fallback_colour() {
    with_containers(async |app| {
        let mut colours = HashSet::new();
        for id in ["working", "waiting", "mixed", "finished"] {
            let (_page, badge) = open(app, id).await;
            colours.insert(badge.style("color").await);
        }
        assert_eq!(colours.len(), 4, "{colours:?}");
        assert!(!colours.contains("rgb(0, 0, 0)"), "{colours:?}");
    });
}

fn says_since_when(id: &str, opening: &str) {
    with_containers(async |app| {
        let (page, badge) = open(app, id).await;
        let title = badge.attribute("title").await.unwrap();
        let updated_at: String = page.eval("at => new Date(at).toLocaleString()", UPDATED_AT).await;
        assert!(title.starts_with(&format!("{opening} since ")), "{title}");
        assert!(title.contains(&updated_at), "{title} does not name {updated_at}");
    });
}

#[test]
fn the_waiting_pill_says_what_it_is_waiting_for_and_since_when() {
    says_since_when("waiting", "Waiting for your input");
}

#[test]
fn the_awaiting_background_pill_distinguishes_background_work_from_user_input() {
    says_since_when("mixed", "Waiting on background tasks");
}

#[test]
fn the_awaiting_background_pill_lists_what_each_pending_task_is() {
    with_containers(async |app| {
        let (_page, badge) = open(app, "mixed").await;
        let title = badge.attribute("title").await.unwrap();
        assert!(title.ends_with("(Wait for the CI run; Review the diff)"), "{title}");
    });
}

#[test]
fn the_awaiting_background_pill_names_the_kind_of_task_when_only_that_kind_is_pending() {
    with_containers(async |app| {
        for (id, label) in [
            ("shells", "Waiting on shells"),
            ("agents", "Waiting on agents"),
            ("monitor", "Waiting on shells"),
            ("monitor-and-shell", "Waiting on shells"),
            ("monitor-and-agent", "Waiting on background tasks"),
        ] {
            let (_page, badge) = open(app, id).await;
            assert_eq!(badge.content().await.trim(), label, "{id}");
            let class = badge.attribute("class").await.unwrap();
            assert!(class.split_whitespace().any(|class| class == "badge-secondary"), "{id}: {class}");
            let title = badge.attribute("title").await.unwrap();
            assert!(title.starts_with(&format!("{label} since ")), "{id}: {title}");
        }
    });
}

#[test]
fn labels_one_badge_per_container_on_the_containers_list_with_waiting_and_finished_containers_listed_first() {
    with_containers(async |app| {
        let page = app.open("/").await;
        let badges = page.css("article span[title]:text-matches('Working|Waiting|Finished')");
        badges
            .come_to_read(&[
                "Waiting",
                "Finished",
                "Working",
                "Waiting on background tasks",
                "Waiting on shells",
                "Waiting on agents",
                "Waiting on shells",
                "Waiting on shells",
                "Waiting on background tasks",
            ])
            .await;
    });
}
