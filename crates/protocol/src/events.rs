use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::container::ManagedContainer;
use crate::task::{QuickPrompt, Task, WatchedRepo};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RemovedId {
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", content = "payload", rename_all = "kebab-case")]
pub enum AppEvent {
    ContainerUpdated(ManagedContainer),
    ContainerRemoved(RemovedId),
    TaskUpdated(Box<Task>),
    TaskRemoved(RemovedId),
    QuickPromptUpdated(QuickPrompt),
    QuickPromptRemoved(RemovedId),
    WatchedRepoUpdated(WatchedRepo),
    WatchedRepoRemoved(RemovedId),
}

impl AppEvent {
    pub const NAMES: [&'static str; 8] = [
        "container-updated",
        "container-removed",
        "task-updated",
        "task-removed",
        "quick-prompt-updated",
        "quick-prompt-removed",
        "watched-repo-updated",
        "watched-repo-removed",
    ];

    pub fn name(&self) -> &'static str {
        match self {
            AppEvent::ContainerUpdated(_) => "container-updated",
            AppEvent::ContainerRemoved(_) => "container-removed",
            AppEvent::TaskUpdated(_) => "task-updated",
            AppEvent::TaskRemoved(_) => "task-removed",
            AppEvent::QuickPromptUpdated(_) => "quick-prompt-updated",
            AppEvent::QuickPromptRemoved(_) => "quick-prompt-removed",
            AppEvent::WatchedRepoUpdated(_) => "watched-repo-updated",
            AppEvent::WatchedRepoRemoved(_) => "watched-repo-removed",
        }
    }

    pub fn payload(&self) -> Value {
        match self {
            AppEvent::ContainerUpdated(container) => serde_json::to_value(container),
            AppEvent::TaskUpdated(task) => serde_json::to_value(task),
            AppEvent::QuickPromptUpdated(prompt) => serde_json::to_value(prompt),
            AppEvent::WatchedRepoUpdated(watch) => serde_json::to_value(watch),
            AppEvent::ContainerRemoved(removed)
            | AppEvent::TaskRemoved(removed)
            | AppEvent::QuickPromptRemoved(removed)
            | AppEvent::WatchedRepoRemoved(removed) => serde_json::to_value(removed),
        }
        .expect("protocol types serialize to JSON")
    }

    pub fn parse(name: &str, payload: Value) -> Result<Self, serde_json::Error> {
        serde_json::from_value(serde_json::json!({ "event": name, "payload": payload }))
    }
}

pub mod wire {
    pub const TERMINAL_OPEN: &str = "terminal-open";
    pub const TERMINAL_INPUT: &str = "terminal-input";
    pub const TERMINAL_RESIZE: &str = "terminal-resize";
    pub const TERMINAL_CLOSE: &str = "terminal-close";
    pub const TERMINAL_OUTPUT: &str = "terminal-output";
    pub const TERMINAL_CLOSED: &str = "terminal-closed";
    pub const LOGS_OPEN: &str = "logs-open";
    pub const LOGS_CLOSE: &str = "logs-close";
    pub const LOG_LINES: &str = "log-lines";
    pub const LOG_ENDED: &str = "log-ended";
}
