use chrono::TimeDelta;
use crc_protocol::time::{iso, parse_iso};
use crc_protocol::{
    ContainerCodeStatus, InstanceState, InstanceStatus, PerStep, RepoWorkItem, Task, TaskAttempt, TaskStep,
};

use crate::testing::fakes::{Harness, WorldState};
use crate::testing::fixtures::{
    CONTAINER_ID, CONTAINER_NAME, NOW, RECENT_START, active_container, active_task, attempt, code_status,
    instance_status, linked_ref,
};

pub fn minutes_ago(minutes: i64) -> String {
    iso(parse_iso(NOW).unwrap() - TimeDelta::minutes(minutes))
}

pub fn report_status(world: &mut WorldState, status: InstanceStatus) {
    world.instance_status.insert(CONTAINER_NAME.into(), status);
}

pub fn report_code(world: &mut WorldState, code: ContainerCodeStatus) {
    world.code_status.insert(CONTAINER_NAME.into(), code);
}

pub fn host_agent(world: &mut WorldState, docker_status: &str) {
    world.containers.insert(CONTAINER_ID.into(), active_container(docker_status));
}

pub fn unreachable_agent(task: Task) -> Harness {
    Harness::new([task]).with(|world| host_agent(world, "running"))
}

pub fn agent_reporting(task: Task, status: InstanceStatus) -> Harness {
    unreachable_agent(task).with(|world| report_status(world, status))
}

pub fn finished_agent(task: Task, code: ContainerCodeStatus) -> Harness {
    agent_reporting(task, instance_status(InstanceState::Finished, Some(NOW))).with(|world| report_code(world, code))
}

pub fn opened_pr() -> ContainerCodeStatus {
    code_status(Some(linked_ref()))
}

pub fn only_attempt(step: TaskStep) -> Task {
    let mut attempts_by_step = PerStep { implement: 1, ..PerStep::default() };
    attempts_by_step[step] = 1;
    Task {
        active_step: Some(step),
        attempts: vec![TaskAttempt { started_at: RECENT_START.into(), ..attempt(step) }],
        attempts_by_step,
        ..active_task()
    }
}

pub fn implementing_task() -> Task {
    Task { review_request: None, ..only_attempt(TaskStep::Implement) }
}

pub fn finished_attempt(step: TaskStep) -> TaskAttempt {
    TaskAttempt { started_at: RECENT_START.into(), finished_at: Some(NOW.into()), ..attempt(step) }
}

pub fn open_issue() -> RepoWorkItem {
    RepoWorkItem { body: Some("Remaining: the widget export".into()), ..crate::testing::fixtures::work_item() }
}

pub fn assert_in_order(text: &str, parts: &[&str]) {
    let mut rest = text;
    for part in parts {
        let at = rest.find(part).unwrap_or_else(|| panic!("{part:?} is missing, or out of order, in {text:?}"));
        rest = &rest[at + part.len()..];
    }
}

pub fn error_of(task: &Task) -> &str {
    task.error.as_deref().unwrap_or_default()
}

pub trait HarnessViews {
    fn removed(&self) -> Vec<String>;
    fn poke_messages(&self) -> Vec<String>;
    fn created_prompts(&self) -> Vec<String>;
    fn created_steps(&self) -> Vec<TaskStep>;
    fn attempt_log(&self, attempt_index: usize) -> Option<String>;
    async fn ticks(&self, count: usize);
}

impl HarnessViews for Harness {
    fn removed(&self) -> Vec<String> {
        self.read(|world| world.removed.clone())
    }

    fn poke_messages(&self) -> Vec<String> {
        self.read(|world| world.pokes.iter().map(|(_, message)| message.clone()).collect())
    }

    fn created_prompts(&self) -> Vec<String> {
        self.read(|world| world.created.iter().map(|created| created.prompt.clone()).collect())
    }

    fn created_steps(&self) -> Vec<TaskStep> {
        self.read(|world| world.created.iter().map(|created| created.spawn.step).collect())
    }

    fn attempt_log(&self, attempt_index: usize) -> Option<String> {
        self.deps.store.read_attempt_log("task-1", attempt_index).unwrap()
    }

    async fn ticks(&self, count: usize) {
        for _ in 0..count {
            self.tick().await;
        }
    }
}
