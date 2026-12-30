use crc_protocol::{
    AgentHealth, AppEvent, ContainerHealth, ContainerState, GpuHealth, InstanceState, ManagedContainer,
};
use crc_ui_tests::app::{App, with_app};
use crc_ui_tests::fixtures::{CREATED_AT, make_container, make_statuses};
use crc_ui_tests::page::{Element, Find, Page};
use serde_json::json;

fn container(container: ContainerState, agent: AgentHealth, gpu: GpuHealth) -> ManagedContainer {
    let status = if container == ContainerState::Running { "running" } else { "exited" };
    ManagedContainer { health: ContainerHealth { container, agent, gpu }, ..make_container("a", CREATED_AT, status) }
}

fn with_card(shown: ManagedContainer, test: impl AsyncFnOnce(&App, &Page)) {
    let statuses = json!({ &shown.id: make_statuses(InstanceState::Working, None) });
    with_app([("/api/containers", json!([shown])), ("/api/containers/statuses", statuses)], async |app| {
        let page = app.open("/").await;
        test(app, &page).await;
    });
}

fn health_dot(page: &Page) -> Element {
    page.css("article").css("[title^='Running ·'], [title='Container offline']")
}

fn reads(state: ContainerState, agent: AgentHealth, gpu: GpuHealth, title: &str) {
    with_card(container(state, agent, gpu), async |_, page| {
        assert_eq!(health_dot(page).attribute("title").await.as_deref(), Some(title));
    });
}

#[test]
fn no_gpu_reads_running_agent_ready() {
    reads(ContainerState::Running, AgentHealth::Healthy, GpuHealth::None, "Running · agent ready");
}

#[test]
fn gpu_ready_reads_running_agent_and_gpu_ready() {
    reads(ContainerState::Running, AgentHealth::Healthy, GpuHealth::Healthy, "Running · agent and GPU ready");
}

#[test]
fn gpu_probing_reads_running_checking_the_gpu() {
    reads(ContainerState::Running, AgentHealth::Healthy, GpuHealth::Unknown, "Running · checking the GPU");
}

#[test]
fn gpu_broken_reads_running_gpu_unavailable() {
    reads(ContainerState::Running, AgentHealth::Healthy, GpuHealth::Unhealthy, "Running · GPU unavailable");
}

#[test]
fn both_broken_reads_running_agent_unhealthy() {
    reads(ContainerState::Running, AgentHealth::Unhealthy, GpuHealth::Unhealthy, "Running · agent unhealthy");
}

#[test]
fn gpu_stopped_reads_container_offline() {
    reads(ContainerState::Stopped, AgentHealth::Unknown, GpuHealth::Unknown, "Container offline");
}

#[test]
fn a_gpu_lost_while_the_card_is_open_is_shown_without_a_reload() {
    let gpu = |gpu| container(ContainerState::Running, AgentHealth::Healthy, gpu);
    with_card(gpu(GpuHealth::Healthy), async |app, page| {
        health_dot(page).comes_to_have("title", "Running · agent and GPU ready").await;
        app.send(AppEvent::ContainerUpdated(gpu(GpuHealth::Unhealthy)));
        health_dot(page).text("Running · GPU unavailable").appears().await;
    });
}
