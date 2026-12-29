use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, anyhow, bail};
use async_trait::async_trait;
use bollard::Docker;
use bollard::errors::Error as DockerError;
use bollard::models::{
    ContainerCreateBody, ContainerInspectResponse, ContainerSummary, DeviceMapping, DeviceRequest, EndpointSettings,
    HostConfig, Mount, MountBindOptions, MountBindOptionsPropagationEnum, MountTmpfsOptions,
    MountType as DockerMountType, MountVolumeOptions, MountVolumeOptionsDriverConfig, NetworkConnectRequest,
    ResourcesUlimits, RestartPolicy, RestartPolicyNameEnum,
};
use bollard::query_parameters::{
    CreateContainerOptionsBuilder, CreateImageOptionsBuilder, InspectImageOptions, ListContainersOptionsBuilder,
    LogsOptionsBuilder, RemoveContainerOptionsBuilder, UploadToContainerOptionsBuilder,
};
use bytes::Bytes;
use crc_protocol::time::{from_ms, iso};
use crc_protocol::{
    AgentHealth, AgentKind, AppEvent, ContainerCodeStatus, ContainerHealth, ContainerState, DockerConfig, DockerMount,
    DockerRestartPolicy, GitConfig, InstanceStatus, ManagedContainer, MountPropagation, MountType, RemovedId, RepoRef,
    RepoSource, ResolvedConfigFile, ResolvedEnvironmentConfig, TerminalSize,
};
use futures_util::TryStreamExt;
use futures_util::future::join_all;
use http::StatusCode;
use indexmap::IndexMap;
use parking_lot::Mutex;
use serde::de::DeserializeOwned;
use tokio::sync::OnceCell;
use tokio::time::timeout;

use crate::agent_poke::{AGENT_TMUX_SESSION, build_poke_commands};
use crate::agents::{
    AgentRuntime, ContainerHost, CreateContainerOptions, LogLines, MetadataServerError, TaskContainer, TaskSpawn,
    TerminalAttachment,
};
use crate::config::ServerConfig;
use crate::container_exec::{attach_tmux, docker_status, exec_in_container};
use crate::docker_stream::{demux_log_lines, output_text};
use crate::event_bus::EventBus;
use crate::gpu_health::{build_gpu_healthcheck, gpu_health};
use crate::harness::{HarnessFile, build_harness_setup};

pub const CONTAINER_METADATA_INTERNAL_PORT: u16 = 8081;
pub const ENV_CONTRACT: u32 = 2;

const DOCKER_HOST: &str = "unix:///var/run/docker.sock";
const DOCKER_REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
const CONTAINER_PREFIX: &str = "crc-";
const LABEL_CONFIG_NAME: &str = "crc.config-name";
const LABEL_AGENT: &str = "crc.agent";
const LABEL_REPO_NAME: &str = "crc.repo-name";
const LABEL_TASK_SPAWN: &str = "crc.task-spawn";
const LABEL_ENV_CONTRACT: &str = "crc.env.contract";
const DEFAULT_GITLAB_URL: &str = "https://gitlab.com";
const DEFAULT_RESTART_POLICY: &str = "on-failure";
const DEFAULT_RESTART_MAX_RETRIES: u32 = 3;
const HEALTH_CHECK_TIMEOUT: Duration = Duration::from_secs(1);
const METADATA_TIMEOUT: Duration = Duration::from_secs(3);
const PULL_STALL_TIMEOUT: Duration = Duration::from_secs(120);
const POKE_SUBMIT_DELAY: Duration = Duration::from_millis(500);
const LOG_TAIL_LINES: &str = "2000";
const LOG_FOLLOW_TAIL_LINES: &str = "100";
const MAX_SLUG_LENGTH: usize = 30;

pub fn connect() -> anyhow::Result<Docker> {
    Ok(Docker::connect_with_host(DOCKER_HOST)?.with_timeout(DOCKER_REQUEST_TIMEOUT))
}

pub struct DockerHost {
    docker: Docker,
    events: Arc<EventBus>,
    config: Arc<ServerConfig>,
    metadata_client: reqwest::Client,
    configurations: OnceCell<Arc<ResolvedConfigFile>>,
    health: Mutex<HashMap<String, ContainerHealth>>,
}

fn build_restart_policy(configured: Option<&DockerRestartPolicy>) -> anyhow::Result<RestartPolicy> {
    let name = configured.map_or(DEFAULT_RESTART_POLICY, |policy| &policy.name);
    let default_retries = (name == DEFAULT_RESTART_POLICY).then_some(DEFAULT_RESTART_MAX_RETRIES);
    let maximum_retry_count = configured.and_then(|policy| policy.maximum_retry_count).or(default_retries);
    let name: RestartPolicyNameEnum =
        name.parse().map_err(|_| anyhow!("docker.restart_policy: unknown policy '{name}'"))?;
    Ok(RestartPolicy { name: Some(name), maximum_retry_count: maximum_retry_count.map(i64::from) })
}

fn docker_propagation(propagation: MountPropagation) -> MountBindOptionsPropagationEnum {
    match propagation {
        MountPropagation::Private => MountBindOptionsPropagationEnum::PRIVATE,
        MountPropagation::Rprivate => MountBindOptionsPropagationEnum::RPRIVATE,
        MountPropagation::Shared => MountBindOptionsPropagationEnum::SHARED,
        MountPropagation::Rshared => MountBindOptionsPropagationEnum::RSHARED,
        MountPropagation::Slave => MountBindOptionsPropagationEnum::SLAVE,
        MountPropagation::Rslave => MountBindOptionsPropagationEnum::RSLAVE,
    }
}

fn docker_mount_type(mount_type: MountType) -> DockerMountType {
    match mount_type {
        MountType::Bind => DockerMountType::BIND,
        MountType::Volume => DockerMountType::VOLUME,
        MountType::Tmpfs => DockerMountType::TMPFS,
    }
}

fn string_map(entries: &IndexMap<String, String>) -> HashMap<String, String> {
    entries.iter().map(|(key, value)| (key.clone(), value.clone())).collect()
}

fn string_map_or_empty(entries: Option<&IndexMap<String, String>>) -> Option<HashMap<String, String>> {
    Some(entries.map(string_map).unwrap_or_default())
}

fn build_mount(mount: &DockerMount) -> Mount {
    Mount {
        typ: Some(docker_mount_type(mount.mount_type)),
        source: Some(mount.source.clone().unwrap_or_default()),
        target: Some(mount.target.clone()),
        read_only: mount.read_only,
        consistency: mount.consistency.map(|consistency| consistency.into_str().to_string()),
        bind_options: mount.bind_options.as_ref().map(|options| MountBindOptions {
            propagation: Some(docker_propagation(options.propagation)),
            ..MountBindOptions::default()
        }),
        volume_options: mount.volume_options.as_ref().map(|options| {
            let driver = options.driver_config.as_ref();
            MountVolumeOptions {
                no_copy: Some(options.no_copy.unwrap_or(false)),
                labels: string_map_or_empty(options.labels.as_ref()),
                driver_config: Some(MountVolumeOptionsDriverConfig {
                    name: Some(driver.map(|driver| driver.name.clone()).unwrap_or_default()),
                    options: string_map_or_empty(driver.and_then(|driver| driver.options.as_ref())),
                }),
                ..MountVolumeOptions::default()
            }
        }),
        tmpfs_options: mount.tmpfs_options.as_ref().map(|options| MountTmpfsOptions {
            size_bytes: Some(options.size_bytes.unwrap_or(0)),
            mode: Some(options.mode.unwrap_or(0)),
            ..MountTmpfsOptions::default()
        }),
        ..Mount::default()
    }
}

fn build_host_config(docker_config: Option<&DockerConfig>) -> anyhow::Result<HostConfig> {
    let docker = docker_config.cloned().unwrap_or_default();
    Ok(HostConfig {
        auto_remove: Some(false),
        network_mode: docker.network_mode,
        binds: docker.binds,
        mounts: docker.mounts.map(|mounts| mounts.iter().map(build_mount).collect()),
        tmpfs: docker.tmpfs.as_ref().map(string_map),
        shm_size: docker.shm_size,
        memory: docker.memory,
        memory_swap: docker.memory_swap,
        nano_cpus: docker.nano_cpus,
        cpu_shares: docker.cpu_shares,
        cpuset_cpus: docker.cpuset_cpus,
        cap_add: docker.cap_add,
        cap_drop: docker.cap_drop,
        security_opt: docker.security_opt,
        privileged: docker.privileged,
        readonly_rootfs: docker.readonly_rootfs,
        extra_hosts: docker.extra_hosts,
        dns: docker.dns,
        dns_search: docker.dns_search,
        devices: docker.devices.map(|devices| {
            devices
                .into_iter()
                .map(|device| DeviceMapping {
                    path_in_container: Some(device.path_in_container.unwrap_or_else(|| device.path_on_host.clone())),
                    path_on_host: Some(device.path_on_host),
                    cgroup_permissions: device.cgroup_permissions,
                })
                .collect()
        }),
        device_cgroup_rules: docker.device_cgroup_rules,
        device_requests: docker.cdi_devices.map(|devices| {
            vec![DeviceRequest { driver: Some("cdi".into()), device_ids: Some(devices), ..DeviceRequest::default() }]
        }),
        runtime: docker.runtime,
        restart_policy: Some(build_restart_policy(docker.restart_policy.as_ref())?),
        ulimits: docker.ulimits.map(|ulimits| {
            ulimits
                .into_iter()
                .map(|ulimit| ResourcesUlimits {
                    name: Some(ulimit.name),
                    soft: Some(ulimit.soft),
                    hard: Some(ulimit.hard),
                })
                .collect()
        }),
        ..HostConfig::default()
    })
}

fn build_endpoint_config(docker_config: Option<&DockerConfig>) -> Option<EndpointSettings> {
    let aliases = docker_config?.network_aliases.as_ref().filter(|aliases| !aliases.is_empty())?;
    Some(EndpointSettings { aliases: Some(aliases.clone()), ..EndpointSettings::default() })
}

fn build_archive(files: &[HarnessFile]) -> anyhow::Result<Bytes> {
    let modified = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let mut archive = tar::Builder::new(Vec::new());
    for file in files {
        let mut header = tar::Header::new_ustar();
        header.set_size(file.content.len() as u64);
        header.set_mode(file.mode);
        header.set_uid(0);
        header.set_gid(0);
        header.set_mtime(modified);
        archive.append_data(&mut header, file.path, file.content.as_slice())?;
    }
    Ok(archive.into_inner()?.into())
}

fn slugify(input: &str) -> String {
    let dashed: String = input.chars().map(|char| if char.is_ascii_alphanumeric() { char } else { '-' }).collect();
    let words: Vec<&str> = dashed.split('-').filter(|word| !word.is_empty()).collect();
    let mut slug = words.join("-").to_ascii_lowercase();
    slug.truncate(MAX_SLUG_LENGTH);
    slug
}

fn generate_id() -> anyhow::Result<String> {
    let mut bytes = [0u8; 4];
    getrandom::fill(&mut bytes).map_err(|err| anyhow!("Could not generate a container id: {err}"))?;
    Ok(format!("{:08x}", u32::from_be_bytes(bytes)))
}

fn agent_from_labels(labels: &HashMap<String, String>) -> anyhow::Result<AgentKind> {
    match labels.get(LABEL_AGENT) {
        None => Ok(AgentKind::default()),
        Some(agent) => serde_json::from_value(agent.as_str().into())
            .with_context(|| format!("The {LABEL_AGENT} label names an unknown agent")),
    }
}

fn parse_task_spawn(raw: &str) -> anyhow::Result<TaskSpawn> {
    let spawn: TaskSpawn = serde_json::from_str(raw)?;
    if spawn.task_id.is_empty() {
        bail!("taskId must not be empty");
    }
    Ok(spawn)
}

fn reported<T>(value: Option<T>, field: &str) -> anyhow::Result<T> {
    value.with_context(|| format!("Docker did not report the {field} of a container"))
}

fn container_name(info: &ContainerInspectResponse) -> anyhow::Result<&str> {
    let name = reported(info.name.as_deref(), "Name")?;
    Ok(name.strip_prefix('/').unwrap_or(name))
}

fn listed_name(summary: &ContainerSummary) -> &str {
    let name = summary.names.iter().flatten().next().map(String::as_str).unwrap_or_default();
    name.strip_prefix('/').unwrap_or(name)
}

struct ContainerFacts<'a> {
    id: String,
    name: &'a str,
    labels: HashMap<String, String>,
    status: String,
    created_at: String,
    docker_health: Option<String>,
}

struct ContainerEnv<'a> {
    repo_url: &'a str,
    repo_source: RepoSource,
    gitlab_url: &'a str,
    git: &'a GitConfig,
    initial_prompt: Option<&'a str>,
    agent: AgentKind,
    harness_env: IndexMap<String, String>,
    config_env: Option<&'a IndexMap<String, String>>,
}

fn build_container_env(options: ContainerEnv, config: &ServerConfig) -> anyhow::Result<Vec<String>> {
    let agent_token = match options.repo_source {
        RepoSource::Github => &config.github_agent_token,
        RepoSource::Gitlab => &config.gitlab_agent_token,
    };
    let mut entries = vec![("REPO_URL", options.repo_url.to_string())];
    if !agent_token.value.is_empty() {
        entries.push((agent_token.env_name, agent_token.value.clone()));
    }
    entries.extend([
        ("GITLAB_URL", options.gitlab_url.to_string()),
        ("CRC_REPO_SOURCE", options.repo_source.into_str().to_string()),
        ("CRC_METADATA_PORT", CONTAINER_METADATA_INTERNAL_PORT.to_string()),
        ("GIT_USER_NAME", options.git.username.clone()),
        ("GIT_USER_EMAIL", options.git.email.clone()),
        ("IS_SANDBOX", "1".to_string()),
        ("CRC_TMUX_SESSION", AGENT_TMUX_SESSION.to_string()),
        ("CRC_AGENT", options.agent.into_str().to_string()),
    ]);
    if let Some(prompt) = options.initial_prompt.filter(|prompt| !prompt.is_empty()) {
        entries.push(("CRC_INITIAL_PROMPT", prompt.to_string()));
    }
    let mut configured = options.harness_env;
    configured.extend(options.config_env.cloned().unwrap_or_default());
    entries.extend(configured.iter().map(|(name, value)| (name.as_str(), value.clone())));

    if let Some((leaked, _)) = entries.iter().find(|(name, _)| name.ends_with("_MERGE_TOKEN")) {
        bail!("Refusing to pass {leaked} into an agent container");
    }
    let env: Vec<String> = entries.into_iter().map(|(name, value)| format!("{name}={value}")).collect();
    for (agent, merge) in [
        (&config.github_agent_token, &config.github_merge_token),
        (&config.gitlab_agent_token, &config.gitlab_merge_token),
    ] {
        if merge.value != agent.value && env.iter().any(|entry| entry.contains(&merge.value)) {
            bail!("Refusing to pass the value of {} into an agent container", merge.env_name);
        }
    }
    Ok(env)
}

struct ContainerPlan {
    name: String,
    body: ContainerCreateBody,
    archive: Bytes,
    networks: Vec<String>,
    endpoint_config: Option<EndpointSettings>,
}

async fn create_and_start(docker: Docker, plan: ContainerPlan) -> anyhow::Result<ContainerInspectResponse> {
    let options = CreateContainerOptionsBuilder::default().name(&plan.name).build();
    let id = docker.create_container(Some(options), plan.body).await?.id;
    let started = async {
        let destination = UploadToContainerOptionsBuilder::default().path("/").build();
        docker.upload_to_container(&id, Some(destination), bollard::body_full(plan.archive)).await?;
        for network in &plan.networks {
            let request =
                NetworkConnectRequest { container: id.clone(), endpoint_config: plan.endpoint_config.clone() };
            docker.connect_network(network, request).await?;
        }
        docker.start_container(&id, None).await?;
        docker.inspect_container(&id, None).await
    }
    .await;
    if started.is_err() {
        let forced = RemoveContainerOptionsBuilder::default().force(true).v(true).build();
        if let Err(err) = docker.remove_container(&id, Some(forced)).await {
            eprintln!("Failed to clean up container after creation error: {err}");
        }
    }
    Ok(started?)
}

impl DockerHost {
    pub fn new(docker: Docker, events: Arc<EventBus>, config: Arc<ServerConfig>) -> anyhow::Result<Self> {
        let metadata_client = reqwest::Client::builder().no_proxy().build()?;
        Ok(Self::with_metadata_client(docker, events, config, metadata_client))
    }

    fn with_metadata_client(
        docker: Docker,
        events: Arc<EventBus>,
        config: Arc<ServerConfig>,
        metadata_client: reqwest::Client,
    ) -> Self {
        Self { docker, events, config, metadata_client, configurations: OnceCell::new(), health: Mutex::default() }
    }

    fn managed_container(&self, facts: ContainerFacts) -> anyhow::Result<ManagedContainer> {
        let label = |name: &str| {
            let value = facts.labels.get(name).filter(|value| !value.is_empty());
            value.cloned().unwrap_or_else(|| "unknown".to_string())
        };
        let state = if facts.status == "running" { ContainerState::Running } else { ContainerState::Stopped };
        let (container, agent) = match self.health.lock().get(&facts.id) {
            Some(checked) => (checked.container, checked.agent),
            None => (state, AgentHealth::Unknown),
        };
        Ok(ManagedContainer {
            config_name: label(LABEL_CONFIG_NAME),
            repo_name: label(LABEL_REPO_NAME),
            agent: agent_from_labels(&facts.labels)
                .with_context(|| format!("Container {} cannot be read", facts.name))?,
            health: ContainerHealth {
                container,
                agent,
                gpu: gpu_health(&facts.status, facts.docker_health.as_deref())?,
            },
            id: facts.id,
            name: facts.name.to_string(),
            status: facts.status,
            created_at: facts.created_at,
        })
    }

    fn listed_container(&self, summary: &ContainerSummary) -> anyhow::Result<ManagedContainer> {
        let status = summary.state.map(|state| state.to_string()).filter(|state| !state.is_empty());
        let created_seconds = reported(summary.created, "Created")?;
        self.managed_container(ContainerFacts {
            id: reported(summary.id.clone(), "Id")?,
            name: listed_name(summary),
            labels: summary.labels.clone().unwrap_or_default(),
            status: status.unwrap_or_else(|| "unknown".to_string()),
            created_at: iso(from_ms(created_seconds * 1000)),
            docker_health: summary.health.as_ref().and_then(|health| health.status).map(|status| status.to_string()),
        })
    }

    fn inspected_container(&self, info: &ContainerInspectResponse) -> anyhow::Result<ManagedContainer> {
        let state = reported(info.state.as_ref(), "State")?;
        let status = match state.running {
            Some(true) => "running".to_string(),
            Some(false) | None => reported(state.status, "State.Status")?.to_string(),
        };
        self.managed_container(ContainerFacts {
            id: reported(info.id.clone(), "Id")?,
            name: container_name(info)?,
            labels: info.config.as_ref().and_then(|config| config.labels.clone()).unwrap_or_default(),
            status,
            created_at: reported(info.created.clone(), "Created")?,
            docker_health: state.health.as_ref().and_then(|health| health.status).map(|status| status.to_string()),
        })
    }

    async fn assert_managed(&self, id: &str) -> anyhow::Result<()> {
        let info = self.docker.inspect_container(id, None).await?;
        if !container_name(&info)?.starts_with(CONTAINER_PREFIX) {
            bail!("Container is not managed by CRC");
        }
        Ok(())
    }

    async fn list(&self, filter: &str, value: &str) -> anyhow::Result<Vec<ContainerSummary>> {
        let filters = HashMap::from([(filter, vec![value])]);
        let options = ListContainersOptionsBuilder::default().all(true).filters(&filters).build();
        Ok(self.docker.list_containers(Some(options)).await?)
    }

    async fn assert_env_contract(&self) -> anyhow::Result<()> {
        let image = &self.config.env_image;
        let info = self
            .docker
            .inspect_image(image, None::<InspectImageOptions>)
            .await
            .with_context(|| format!("Could not inspect the env image {image}"))?;
        let labels = info.config.and_then(|config| config.labels).unwrap_or_default();
        let found = match labels.get(LABEL_ENV_CONTRACT) {
            Some(contract) if *contract == ENV_CONTRACT.to_string() => return Ok(()),
            Some(contract) => format!("is labelled {LABEL_ENV_CONTRACT}={contract}"),
            None => format!("has no {LABEL_ENV_CONTRACT} label"),
        };
        bail!(
            "Env image {image} {found}, but this server requires {LABEL_ENV_CONTRACT}={ENV_CONTRACT}: use an env image tagged contract-{ENV_CONTRACT}"
        )
    }

    async fn stop_and_remove(&self, id: &str) -> anyhow::Result<()> {
        self.assert_managed(id).await?;
        match self.docker.stop_container(id, None).await {
            Ok(_) => {}
            Err(DockerError::DockerResponseServerError { message, .. }) if message.contains("is not running") => {}
            Err(err) => return Err(err.into()),
        }
        let options = RemoveContainerOptionsBuilder::default().v(true).build();
        self.docker.remove_container(id, Some(options)).await?;
        Ok(())
    }

    fn forget(&self, id: &str) {
        self.health.lock().remove(id);
        self.events.emit(AppEvent::ContainerRemoved(RemovedId { id: id.to_string() }));
    }

    async fn metadata_response(
        &self,
        container_name: &str,
        path: &str,
        timeout: Duration,
    ) -> reqwest::Result<reqwest::Response> {
        let url = format!("http://{container_name}:{CONTAINER_METADATA_INTERNAL_PORT}{path}");
        self.metadata_client.get(url).timeout(timeout).send().await
    }

    async fn fetch_metadata<T: DeserializeOwned>(&self, container_name: &str, path: &'static str) -> anyhow::Result<T> {
        let response = self.metadata_response(container_name, path, METADATA_TIMEOUT).await?;
        if !response.status().is_success() {
            return Err(MetadataServerError { status: response.status().as_u16(), path }.into());
        }
        Ok(response.json().await?)
    }

    async fn check_health(&self, container: &ManagedContainer) -> ContainerHealth {
        let state = match container.status.as_str() {
            "running" => ContainerState::Running,
            "exited" | "created" => ContainerState::Stopped,
            _ => ContainerState::Error,
        };
        let agent = match state {
            ContainerState::Running => {
                match self.metadata_response(&container.name, "/api/instance-status", HEALTH_CHECK_TIMEOUT).await {
                    Ok(response) if response.status() == StatusCode::OK => AgentHealth::Healthy,
                    Ok(_) | Err(_) => AgentHealth::Unhealthy,
                }
            }
            ContainerState::Stopped | ContainerState::Error => AgentHealth::Unknown,
        };
        ContainerHealth { container: state, agent, gpu: container.health.gpu }
    }

    pub async fn run_health_checks(&self) -> anyhow::Result<()> {
        let containers = self.list_containers().await?;
        let live: HashSet<&str> = containers.iter().map(|container| container.id.as_str()).collect();
        self.health.lock().retain(|id, _| live.contains(id.as_str()));

        let checks = join_all(containers.iter().map(|container| self.check_health(container))).await;
        for (container, health) in containers.iter().zip(checks) {
            let previous = self.health.lock().insert(container.id.clone(), health);
            if previous == Some(health) {
                continue;
            }
            match self.get_container(&container.id).await {
                Ok(Some(updated)) => self.events.emit(AppEvent::ContainerUpdated(updated)),
                Ok(None) => {}
                Err(err) => {
                    eprintln!("Could not read container {} after its health changed: {err:#}", container.id)
                }
            }
        }
        Ok(())
    }

    async fn local_image_digests(&self) -> anyhow::Result<Option<Vec<String>>> {
        match self.docker.inspect_image(&self.config.env_image, None::<InspectImageOptions>).await {
            Ok(info) => Ok(Some(info.repo_digests.unwrap_or_default())),
            Err(DockerError::DockerResponseServerError { status_code: 404, .. }) => Ok(None),
            Err(err) => Err(err.into()),
        }
    }

    async fn is_image_current(&self) -> anyhow::Result<bool> {
        let Some(local_digests) = self.local_image_digests().await? else { return Ok(false) };
        let remote = self.docker.inspect_registry_image(&self.config.env_image, None).await?;
        let digest = remote.descriptor.digest.context("The registry did not report the env image's digest")?;
        Ok(local_digests.iter().any(|local| local.ends_with(&format!("@{digest}"))))
    }
}

#[async_trait]
impl AgentRuntime for DockerHost {
    async fn load_configurations(&self) -> anyhow::Result<Arc<ResolvedConfigFile>> {
        let load = || async { self.config.load_configurations().await.map(Arc::new) };
        Ok(self.configurations.get_or_try_init(load).await?.clone())
    }

    async fn get_container(&self, id: &str) -> anyhow::Result<Option<ManagedContainer>> {
        let info = match self.docker.inspect_container(id, None).await {
            Ok(info) => info,
            Err(DockerError::DockerResponseServerError { status_code: 404, .. }) => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        if !container_name(&info)?.starts_with(CONTAINER_PREFIX) {
            return Ok(None);
        }
        self.inspected_container(&info).map(Some)
    }

    async fn create_container(
        &self,
        configs: &ResolvedConfigFile,
        config: &ResolvedEnvironmentConfig,
        repo: &RepoRef,
        options: CreateContainerOptions,
    ) -> anyhow::Result<ManagedContainer> {
        if options.pull_image
            && let Err(err) = self.pull_latest_image().await
        {
            eprintln!("Failed to pull latest image, using locally available image: {err:#}");
        }
        self.assert_env_contract().await?;

        let gitlab_url = configs.gitlab_url.as_deref().filter(|url| !url.is_empty()).unwrap_or(DEFAULT_GITLAB_URL);
        let git_host = match repo.repo_source {
            RepoSource::Github => "https://github.com",
            RepoSource::Gitlab => gitlab_url.trim_end_matches('/'),
        };
        let repo_url = format!("{git_host}/{}.git", repo.repo_full_name);
        let repo_name = repo.repo_full_name.rsplit('/').next().filter(|name| !name.is_empty()).unwrap_or("repo");
        let name = format!("{CONTAINER_PREFIX}{}-{}-{}", slugify(&config.name), slugify(repo_name), generate_id()?);

        let agent = config.agent.kind();
        let harness = build_harness_setup(config);
        let env = build_container_env(
            ContainerEnv {
                repo_url: &repo_url,
                repo_source: repo.repo_source,
                gitlab_url,
                git: &configs.git,
                initial_prompt: options.initial_prompt.as_deref(),
                agent,
                harness_env: harness.env,
                config_env: config.env.as_ref(),
            },
            &self.config,
        )?;
        let mut labels = HashMap::from([
            (LABEL_CONFIG_NAME.to_string(), config.name.clone()),
            (LABEL_AGENT.to_string(), agent.into_str().to_string()),
            (LABEL_REPO_NAME.to_string(), repo.repo_full_name.clone()),
        ]);
        if let Some(task) = &options.task {
            labels.insert(LABEL_TASK_SPAWN.to_string(), serde_json::to_string(task)?);
        }

        let docker_config = config.docker.as_ref();
        let plan = ContainerPlan {
            name,
            body: ContainerCreateBody {
                image: Some(self.config.env_image.clone()),
                env: Some(env),
                labels: Some(labels),
                healthcheck: build_gpu_healthcheck(docker_config),
                host_config: Some(build_host_config(docker_config)?),
                ..ContainerCreateBody::default()
            },
            archive: build_archive(&harness.files)?,
            networks: docker_config.and_then(|docker| docker.networks.clone()).unwrap_or_default(),
            endpoint_config: build_endpoint_config(docker_config),
        };
        let info = tokio::spawn(create_and_start(self.docker.clone(), plan)).await??;
        self.inspected_container(&info)
    }

    async fn list_task_containers(&self) -> anyhow::Result<Vec<TaskContainer>> {
        let summaries = self.list("label", LABEL_TASK_SPAWN).await?;
        summaries
            .iter()
            .map(|summary| {
                let container = self.listed_container(summary)?;
                let raw = summary.labels.as_ref().and_then(|labels| labels.get(LABEL_TASK_SPAWN));
                let raw = reported(raw, LABEL_TASK_SPAWN)?;
                let spawn = parse_task_spawn(raw)
                    .inspect_err(|err| {
                        eprintln!(
                            "Container {} has an unreadable {LABEL_TASK_SPAWN} label {raw:?}: {err:#}",
                            container.name
                        );
                    })
                    .ok();
                Ok(TaskContainer { container, spawn })
            })
            .collect()
    }

    async fn remove_container(&self, id: &str) -> anyhow::Result<()> {
        self.stop_and_remove(id).await?;
        self.forget(id);
        Ok(())
    }

    async fn remove_container_if_present(&self, id: &str) -> anyhow::Result<()> {
        match self.stop_and_remove(id).await {
            Err(err) if docker_status(&err) != Some(404) => return Err(err),
            Ok(()) | Err(_) => {}
        }
        self.forget(id);
        Ok(())
    }

    async fn get_container_log_tail(&self, id: &str) -> anyhow::Result<String> {
        self.assert_managed(id).await?;
        let options =
            LogsOptionsBuilder::default().follow(false).stdout(true).stderr(true).tail(LOG_TAIL_LINES).build();
        let outputs = tokio::time::timeout(self.docker.timeout(), self.docker.logs(id, Some(options)).try_collect())
            .await
            .with_context(|| format!("Docker did not finish sending the logs of container {id}"))??;
        Ok(output_text(outputs))
    }

    async fn fetch_instance_status(&self, container_name: &str) -> anyhow::Result<InstanceStatus> {
        self.fetch_metadata(container_name, "/api/instance-status").await
    }

    async fn fetch_code_status(&self, container_name: &str) -> anyhow::Result<ContainerCodeStatus> {
        self.fetch_metadata(container_name, "/api/code-status").await
    }

    async fn poke_agent(&self, container_id: &str, message: &str) -> anyhow::Result<()> {
        self.assert_managed(container_id).await?;
        let commands = build_poke_commands(AGENT_TMUX_SESSION, message)?;
        exec_in_container(&self.docker, container_id, &commands.type_message).await?;
        tokio::time::sleep(POKE_SUBMIT_DELAY).await;
        exec_in_container(&self.docker, container_id, &commands.submit).await
    }
}

#[async_trait]
impl ContainerHost for DockerHost {
    async fn list_containers(&self) -> anyhow::Result<Vec<ManagedContainer>> {
        let summaries = self.list("name", CONTAINER_PREFIX).await?;
        summaries
            .iter()
            .filter(|summary| listed_name(summary).starts_with(CONTAINER_PREFIX))
            .map(|summary| self.listed_container(summary))
            .collect()
    }

    async fn pull_latest_image(&self) -> anyhow::Result<()> {
        let image = &self.config.env_image;
        if self.is_image_current().await? {
            println!("Local image already up to date: {image}");
            return Ok(());
        }
        println!("Pulling latest image: {image}");
        let options = CreateImageOptionsBuilder::default().from_image(image).build();
        let puller = self.docker.clone().with_timeout(PULL_STALL_TIMEOUT);
        let mut progress = puller.create_image(Some(options), None, None);
        while timeout(PULL_STALL_TIMEOUT, progress.try_next())
            .await
            .with_context(|| format!("Pulling {image} made no progress for {} seconds", PULL_STALL_TIMEOUT.as_secs()))??
            .is_some()
        {}
        println!("Image pull complete");
        Ok(())
    }

    async fn open_log_lines(&self, id: &str) -> anyhow::Result<LogLines> {
        self.assert_managed(id).await?;
        let options =
            LogsOptionsBuilder::default().follow(true).stdout(true).stderr(true).tail(LOG_FOLLOW_TAIL_LINES).build();
        let follower = self.docker.clone().with_timeout(Duration::MAX);
        Ok(demux_log_lines(follower.logs(id, Some(options))))
    }

    async fn attach_terminal(&self, id: &str, size: TerminalSize) -> anyhow::Result<TerminalAttachment> {
        self.assert_managed(id).await?;
        attach_tmux(&self.docker, id, AGENT_TMUX_SESSION, size).await
    }
}

#[cfg(test)]
mod tests;
