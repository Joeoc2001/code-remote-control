use std::sync::Arc;

use crate::agents::AgentRuntime;
use crate::clock::Clock;
use crate::forge::{Forge, Forges};

pub mod approval;
pub mod approval_poll;
pub mod config_templates;
pub mod decide;
pub mod new_task;
pub mod quick_prompt_store;
pub mod release_candidates;
pub mod resume;
pub mod review_request_link;
pub mod scheduler;
pub mod store;
pub mod watched_repo_store;
pub mod watched_repos;

#[derive(Clone)]
pub struct Deps {
    pub store: Arc<store::TaskStore>,
    pub quick_prompts: Arc<quick_prompt_store::QuickPromptStore>,
    pub watched_repos: Arc<watched_repo_store::WatchedRepoStore>,
    pub forges: Arc<dyn Forges>,
    pub agents: Arc<dyn AgentRuntime>,
    pub clock: Arc<dyn Clock>,
}

impl Deps {
    pub fn forge_of(&self, task: &crc_protocol::Task) -> Arc<dyn Forge> {
        self.forges.get(task.repo_source)
    }

    pub fn now(&self) -> crc_protocol::time::Instant {
        self.clock.now()
    }

    pub fn now_iso(&self) -> String {
        crc_protocol::time::iso(self.now())
    }
}

#[cfg(test)]
mod approval_poll_tests;
#[cfg(test)]
mod parity_tests;
#[cfg(test)]
mod scheduler_tests;
#[cfg(test)]
mod watched_repo_store_tests;
