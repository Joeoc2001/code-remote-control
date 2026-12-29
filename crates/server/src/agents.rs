use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use crc_protocol::{
    ContainerCodeStatus, InstanceStatus, ManagedContainer, RepoRef, ResolvedConfigFile, ResolvedEnvironmentConfig,
    TaskStep, TerminalSize,
};
use futures_util::stream::BoxStream;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskSpawn {
    pub task_id: String,
    pub step: TaskStep,
    #[serde(deserialize_with = "Option::deserialize")]
    pub head_sha_before: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub diff_hash_before: Option<String>,
}

#[derive(Clone, Debug)]
pub struct TaskContainer {
    pub container: ManagedContainer,
    pub spawn: Option<TaskSpawn>,
}

#[derive(Clone, Debug)]
pub struct CreateContainerOptions {
    pub initial_prompt: Option<String>,
    pub pull_image: bool,
    pub task: Option<TaskSpawn>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MetadataServerError {
    pub status: u16,
    pub path: &'static str,
}

impl std::fmt::Display for MetadataServerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Container metadata server returned {} for {}", self.status, self.path)
    }
}

impl std::error::Error for MetadataServerError {}

#[async_trait]
pub trait AgentRuntime: Send + Sync {
    async fn load_configurations(&self) -> anyhow::Result<Arc<ResolvedConfigFile>>;
    async fn get_container(&self, id: &str) -> anyhow::Result<Option<ManagedContainer>>;
    async fn create_container(
        &self,
        configs: &ResolvedConfigFile,
        config: &ResolvedEnvironmentConfig,
        repo: &RepoRef,
        options: CreateContainerOptions,
    ) -> anyhow::Result<ManagedContainer>;
    async fn list_task_containers(&self) -> anyhow::Result<Vec<TaskContainer>>;
    async fn remove_container(&self, id: &str) -> anyhow::Result<()>;
    async fn remove_container_if_present(&self, id: &str) -> anyhow::Result<()>;
    async fn get_container_log_tail(&self, id: &str) -> anyhow::Result<String>;
    async fn fetch_instance_status(&self, container_name: &str) -> anyhow::Result<InstanceStatus>;
    async fn fetch_code_status(&self, container_name: &str) -> anyhow::Result<ContainerCodeStatus>;
    async fn poke_agent(&self, container_id: &str, message: &str) -> anyhow::Result<()>;
}

#[async_trait]
pub trait TerminalControl: Send + Sync {
    async fn write(&self, data: Bytes) -> anyhow::Result<()>;
    async fn resize(&self, size: TerminalSize) -> anyhow::Result<()>;
    async fn exit_reason(&self) -> anyhow::Result<String>;
    async fn dispose(&self) -> anyhow::Result<()>;
}

pub struct TerminalAttachment {
    pub output: BoxStream<'static, anyhow::Result<Bytes>>,
    pub control: Arc<dyn TerminalControl>,
}

pub type LogLines = BoxStream<'static, anyhow::Result<Vec<String>>>;

#[async_trait]
pub trait ContainerHost: Send + Sync {
    async fn list_containers(&self) -> anyhow::Result<Vec<ManagedContainer>>;
    async fn pull_latest_image(&self) -> anyhow::Result<()>;
    async fn open_log_lines(&self, id: &str) -> anyhow::Result<LogLines>;
    async fn attach_terminal(&self, id: &str, size: TerminalSize) -> anyhow::Result<TerminalAttachment>;
}
