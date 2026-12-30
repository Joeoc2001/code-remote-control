use crc_protocol::{AgentKind, InstanceState, ManagedContainer};
use crc_ui_tests::app::{App, with_app};
use crc_ui_tests::fixtures::{configs, container_page_stubs, make_container, make_statuses};
use crc_ui_tests::page::{Find, Role};
use serde_json::{Value, json};

const ANTIGRAVITY_ID: &str = "b";

fn with_both_agents(test: impl AsyncFnOnce(&App)) {
    let claude = make_container("a", "2026-01-01T00:00:00.000Z", "running");
    let antigravity = ManagedContainer {
        agent: AgentKind::Antigravity,
        ..make_container(ANTIGRAVITY_ID, "2026-01-02T00:00:00.000Z", "running")
    };
    let statuses = make_statuses(InstanceState::Working, None);
    let (path, both) = configs(&[("default", AgentKind::Claude), ("gemini", AgentKind::Antigravity)]);
    let mut stubs: Vec<(String, Value)> = vec![
        (path.into(), both),
        ("/api/containers".into(), json!([claude, antigravity])),
        ("/api/containers/statuses".into(), json!({ &claude.id: statuses, &antigravity.id: statuses })),
    ];
    for container in [&claude, &antigravity] {
        stubs.extend(container_page_stubs(container, &statuses));
    }
    with_app(stubs, test);
}

#[test]
fn each_container_card_names_the_agent_its_container_runs() {
    with_both_agents(async |app| {
        let page = app.open("/").await;
        page.test_id("container-agent").nth(1).appears().await;
        let mut agents = page.test_id("container-agent").contents().await;
        agents.sort();
        assert_eq!(agents, ["Antigravity", "Claude Code"]);
    });
}

#[test]
fn the_health_and_status_copy_no_longer_assumes_the_agent_is_claude() {
    with_both_agents(async |app| {
        let page = app.open("/").await;
        page.css("[title='The agent is working']").nth(1).appears().await;

        let body = page.css("body").inner_text().await;
        assert!(body.contains("Running · waiting for the agent"), "{body}");
        assert!(!body.replace("Claude Code", "").contains("Claude"), "{body}");
        let titles = page.css("[title]").attributes("title").await;
        assert!(!titles.iter().flatten().any(|title| title.contains("Claude")), "{titles:?}");
    });
}

#[test]
fn the_new_container_configuration_picker_shows_which_agent_each_configuration_uses() {
    with_both_agents(async |app| {
        let page = app.open("/").await;
        page.button("New Container").click().await;
        page.css("option").with_text("default").first().is_attached().await;
        let options: Value = page
            .css("select option")
            .eval_all("nodes => nodes.map(({ value, textContent }) => [value, textContent])")
            .await;
        assert_eq!(options, json!([["default", "default · Claude Code"], ["gemini", "gemini · Antigravity"]]));
    });
}

#[test]
fn the_new_task_configuration_picker_shows_which_agent_each_configuration_uses() {
    with_both_agents(async |app| {
        let page = app.open("/tasks").await;
        page.button("New Task").click().await;
        page.css("option").with_text("default").first().is_attached().await;

        let picker = page.combobox("Configuration");
        let options = picker.css("option").contents().await;
        assert_eq!(options, ["default · Claude Code", "gemini · Antigravity", "Custom (one-off)…"]);

        picker.select_label("Custom (one-off)…").await;
        let base = page.combobox("Base for every step");
        assert_eq!(base.css("option").contents().await, ["default · Claude Code", "gemini · Antigravity"]);
    });
}

#[test]
fn the_container_page_names_the_agent_next_to_its_configuration() {
    with_both_agents(async |app| {
        let page = app.page().await;
        page.goto_without_settling(&format!("/view/{ANTIGRAVITY_ID}")).await;
        page.role(Role::Button, "Show metadata").click().await;
        page.text("Agent:").appears().await;
        let body = page.css("body").inner_text().await;
        let agent = body.split("Agent:").nth(1).unwrap().trim_start();
        assert!(agent.starts_with("Antigravity"), "{body}");
    });
}
