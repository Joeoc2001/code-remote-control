use std::io::Read;

use crc_protocol::{ConfigFile, GpuHealth, PendingTask, TaskStep};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::mpsc::UnboundedReceiver;

use super::*;
use crate::testing::fake_docker::{CREATED_AT, FakeDockerDaemon, FakeImage, frame, read_request, respond};
use crate::testing::{parity, until};

const ENV_IMAGE: &str = "ghcr.io/example/env:contract-2";
const AGENT_ID: &str = "a1b2c3d4e5f6";

type MetadataReply = Arc<Mutex<Option<(u16, Value)>>>;

struct Fixture {
    host: Arc<DockerHost>,
    daemon: FakeDockerDaemon,
    events: UnboundedReceiver<AppEvent>,
    metadata: MetadataReply,
}

fn server_config(variables: &[(&str, &str)]) -> ServerConfig {
    let variables: HashMap<&str, &str> = variables.iter().copied().collect();
    ServerConfig::from_env(|name| variables.get(name).map(|value| value.to_string())).unwrap()
}

fn tokens() -> ServerConfig {
    server_config(&[
        ("CRC_ENV_IMAGE", ENV_IMAGE),
        ("GITHUB_TOKEN", "github-agent"),
        ("GITHUB_MERGE_TOKEN", "github-merge"),
        ("GITLAB_TOKEN", "gitlab-agent"),
        ("GITLAB_MERGE_TOKEN", "gitlab-merge"),
    ])
}

fn image(digest: &str, contract: Option<&str>) -> Option<FakeImage> {
    let labels = contract.map_or(Value::Null, |contract| json!({ LABEL_ENV_CONTRACT: contract }));
    Some(FakeImage { digest: digest.into(), labels })
}

async fn serve_metadata(reply: MetadataReply) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let reply = reply.clone();
            tokio::spawn(async move {
                let request = read_request(&mut stream).await;
                assert!(request.target.starts_with("http://crc-"), "{}", request.target);
                assert!(request.target.contains(":8081/api/"), "{}", request.target);
                let reply = reply.lock().clone();
                match reply {
                    Some((status, body)) => respond(&mut stream, status, &body.to_string()).await,
                    None => std::future::pending().await,
                }
            });
        }
    });
    address
}

impl Fixture {
    async fn start() -> Self {
        let path = HashMap::from([("PATH".to_string(), std::env::var("PATH").unwrap())]);
        let daemon = FakeDockerDaemon::start(path);
        daemon.world.lock().local_image = image("sha256:local", Some("2"));
        let metadata: MetadataReply = Arc::new(Mutex::new(Some((200, json!({})))));
        let proxy = format!("http://{}", serve_metadata(metadata.clone()).await);
        let client = reqwest::Client::builder().proxy(reqwest::Proxy::http(proxy).unwrap()).build().unwrap();
        let bus = Arc::new(EventBus::default());
        let events = bus.subscribe();
        let host = DockerHost::with_metadata_client(daemon.docker.clone(), bus, Arc::new(tokens()), client);
        Self { host: Arc::new(host), daemon, events, metadata }
    }

    fn add_agent(&self, labels: Value, status: &str) {
        self.daemon.world.lock().add_container(AGENT_ID, "crc-agent", labels, status);
    }

    fn set_health(&self, health: &str) {
        self.daemon.world.lock().containers[AGENT_ID].health = Some(health.into());
    }

    async fn create(&self, configuration: Value, options: CreateContainerOptions) -> anyhow::Result<ManagedContainer> {
        let configs = configs(configuration);
        self.host.create_container(&configs, &configs.configurations[0], &github_repo(), options).await
    }

    fn removed_ids(&mut self) -> Vec<String> {
        let events = std::iter::from_fn(|| self.events.try_recv().ok());
        events
            .map(|event| match event {
                AppEvent::ContainerRemoved(removed) => removed.id,
                other => panic!("unexpected {other:?}"),
            })
            .collect()
    }

    fn requested(&self, request: &str) -> usize {
        self.daemon.world.lock().requested(request)
    }
}

fn configs(configuration: Value) -> ResolvedConfigFile {
    let file = json!({
        "git": { "email": "agent@example.test", "username": "agent" },
        "oauth": { "accessToken": "access" },
        "configurations": [configuration],
    });
    ConfigFile::parse(file).unwrap().resolve().unwrap()
}

fn gpu_configuration() -> Value {
    json!({ "name": "gpu", "docker": { "cdi_devices": ["nvidia.com/gpu=all"] } })
}

fn github_repo() -> RepoRef {
    RepoRef { repo_source: RepoSource::Github, repo_full_name: "example/repo".into() }
}

fn without_pull() -> CreateContainerOptions {
    CreateContainerOptions { initial_prompt: None, pull_image: false, task: None }
}

fn with_pull() -> CreateContainerOptions {
    CreateContainerOptions { pull_image: true, ..without_pull() }
}

fn docker_block(block: Value) -> DockerConfig {
    serde_json::from_value(block).unwrap()
}

fn mounts(mounts: Value) -> Value {
    let block = docker_block(json!({ "mounts": mounts }));
    serde_json::to_value(build_host_config(Some(&block)).unwrap().mounts).unwrap()
}

#[test]
fn matches_the_recorded_typescript_create_payloads() {
    for case in parity("docker") {
        let config: Option<DockerConfig> = serde_json::from_value(case["args"][0].clone()).unwrap();
        let output = match case["name"].as_str().unwrap() {
            "buildGpuHealthcheck" => serde_json::to_value(build_gpu_healthcheck(config.as_ref())).unwrap(),
            "buildHostConfig" => serde_json::to_value(build_host_config(config.as_ref()).unwrap()).unwrap(),
            other => panic!("no parity check for {other}"),
        };
        assert_eq!(output, case["output"], "{case}");
    }
}

#[test]
fn leaves_mounts_unset_when_no_mounts_are_configured() {
    assert_eq!(build_host_config(None).unwrap().mounts, None);
    assert_eq!(build_host_config(Some(&docker_block(json!({ "binds": ["/a:/b"] })))).unwrap().mounts, None);
}

#[test]
fn maps_a_named_volume_with_driver_options() {
    let options = json!({ "type": "nfs", "o": "addr=10.0.0.1", "device": ":/cache" });
    assert_eq!(
        mounts(json!([{
            "type": "volume",
            "source": "claude-npm-cache",
            "target": "/root/.npm",
            "volume_options": {
                "no_copy": true,
                "labels": { "owner": "crc" },
                "driver_config": { "name": "local", "options": options },
            },
        }])),
        json!([{
            "Type": "volume",
            "Source": "claude-npm-cache",
            "Target": "/root/.npm",
            "VolumeOptions": {
                "NoCopy": true,
                "Labels": { "owner": "crc" },
                "DriverConfig": { "Name": "local", "Options": options },
            },
        }])
    );
}

#[test]
fn fills_omitted_volume_option_fields_with_dockers_zero_value_defaults() {
    let mounts = mounts(json!([
        { "type": "volume", "target": "/cache", "volume_options": { "driver_config": { "name": "local" } } },
    ]));
    assert_eq!(mounts[0]["Source"], "");
    assert_eq!(
        mounts[0]["VolumeOptions"],
        json!({ "NoCopy": false, "Labels": {}, "DriverConfig": { "Name": "local", "Options": {} } })
    );
}

#[test]
fn sends_an_empty_driver_config_when_volume_options_omits_driver_config() {
    let mounts = mounts(json!([
        { "type": "volume", "source": "v", "target": "/root/.npm", "volume_options": { "no_copy": true } },
    ]));
    assert_eq!(
        mounts[0]["VolumeOptions"],
        json!({ "NoCopy": true, "Labels": {}, "DriverConfig": { "Name": "", "Options": {} } })
    );
}

#[test]
fn maps_a_read_only_bind_with_propagation() {
    assert_eq!(
        mounts(json!([{
            "type": "bind",
            "source": "/srv/data",
            "target": "/data",
            "read_only": true,
            "consistency": "cached",
            "bind_options": { "propagation": "rslave" },
        }])),
        json!([{
            "Type": "bind",
            "Source": "/srv/data",
            "Target": "/data",
            "ReadOnly": true,
            "Consistency": "cached",
            "BindOptions": { "Propagation": "rslave" },
        }])
    );
}

#[test]
fn maps_a_tmpfs_mount_with_size_and_mode() {
    let options = json!({ "size_bytes": 1073741824, "mode": 0o1777 });
    assert_eq!(
        mounts(json!([{ "type": "tmpfs", "target": "/scratch", "tmpfs_options": options }])),
        json!([{
            "Type": "tmpfs",
            "Source": "",
            "Target": "/scratch",
            "TmpfsOptions": { "SizeBytes": 1073741824, "Mode": 0o1777 },
        }])
    );
}

#[test]
fn keeps_binds_and_mounts_side_by_side_in_order() {
    let block = docker_block(json!({
        "binds": ["/srv/cache/claude:/workspace/.cache"],
        "mounts": [{ "type": "tmpfs", "target": "/a" }, { "type": "volume", "source": "v", "target": "/b" }],
    }));
    let host_config = build_host_config(Some(&block)).unwrap();
    assert_eq!(host_config.binds.unwrap(), ["/srv/cache/claude:/workspace/.cache"]);
    let targets: Vec<String> = host_config.mounts.unwrap().into_iter().map(|mount| mount.target.unwrap()).collect();
    assert_eq!(targets, ["/a", "/b"]);
}

#[test]
fn maps_every_remaining_docker_option() {
    let block = docker_block(json!({
        "network_mode": "bridge", "tmpfs": { "/t": "size=1" }, "shm_size": 1, "memory": 2, "memory_swap": -1,
        "nano_cpus": 3, "cpu_shares": 4, "cpuset_cpus": "0-1", "cap_add": ["A"], "cap_drop": ["B"],
        "security_opt": ["s"], "privileged": true, "readonly_rootfs": false, "extra_hosts": ["h:1"], "dns": ["d"],
        "dns_search": ["ds"], "device_cgroup_rules": ["c"], "runtime": "nvidia",
        "devices": [{ "path_on_host": "/dev/a" }, { "path_on_host": "/dev/b", "path_in_container": "/dev/c", "cgroup_permissions": "rwm" }],
        "restart_policy": { "name": "unless-stopped" }, "ulimits": [{ "name": "nofile", "soft": 1, "hard": 2 }],
    }));
    assert_eq!(
        serde_json::to_value(build_host_config(Some(&block)).unwrap()).unwrap(),
        json!({
            "AutoRemove": false, "NetworkMode": "bridge", "Tmpfs": { "/t": "size=1" }, "ShmSize": 1, "Memory": 2,
            "MemorySwap": -1, "NanoCpus": 3, "CpuShares": 4, "CpusetCpus": "0-1", "CapAdd": ["A"], "CapDrop": ["B"],
            "SecurityOpt": ["s"], "Privileged": true, "ReadonlyRootfs": false, "ExtraHosts": ["h:1"], "Dns": ["d"],
            "DnsSearch": ["ds"], "DeviceCgroupRules": ["c"], "Runtime": "nvidia",
            "Devices": [
                { "PathOnHost": "/dev/a", "PathInContainer": "/dev/a" },
                { "PathOnHost": "/dev/b", "PathInContainer": "/dev/c", "CgroupPermissions": "rwm" },
            ],
            "RestartPolicy": { "Name": "unless-stopped" },
            "Ulimits": [{ "Name": "nofile", "Soft": 1, "Hard": 2 }],
        })
    );
    let unknown = docker_block(json!({ "restart_policy": { "name": "sometimes" } }));
    assert!(build_host_config(Some(&unknown)).unwrap_err().to_string().contains("unknown policy 'sometimes'"));
}

#[test]
fn slugs_hold_only_lowercase_words_of_at_most_thirty_characters() {
    assert_eq!(slugify("--My  Config_é✻(1)--"), "my-config-1");
    assert_eq!(slugify("abcdefghij-abcdefghij-abcdefgh-ij"), "abcdefghij-abcdefghij-abcdefgh");
}

fn container_env(
    agent: AgentKind,
    harness_env: IndexMap<String, String>,
    config_env: &[(&str, &str)],
    config: &ServerConfig,
) -> anyhow::Result<Vec<String>> {
    let config_env = config_env.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect();
    build_container_env(
        ContainerEnv {
            repo_url: "https://github.com/acme/widgets.git",
            repo_source: RepoSource::Github,
            gitlab_url: "https://gitlab.com",
            git: &GitConfig { email: "bot@example.com".into(), username: "bot".into() },
            initial_prompt: None,
            agent,
            harness_env,
            config_env: Some(&config_env),
        },
        config,
    )
}

fn antigravity_env(gemini: Value) -> IndexMap<String, String> {
    let configs = configs(json!({ "name": "gemini", "agent": "antigravity", "gemini": gemini }));
    build_harness_setup(&configs.configurations[0]).env
}

fn holds(env: &[String], entry: &str) -> bool {
    env.iter().any(|candidate| candidate == entry)
}

#[test]
fn tells_the_container_which_agent_to_launch() {
    let claude = container_env(AgentKind::Claude, IndexMap::new(), &[], &tokens()).unwrap();
    let harness = antigravity_env(json!({ "api_key": "gemini-key" }));
    let antigravity = container_env(AgentKind::Antigravity, harness, &[("FOO", "bar")], &tokens()).unwrap();

    assert!(holds(&claude, "CRC_AGENT=claude"));
    assert!(!claude.iter().any(|entry| entry.starts_with("GEMINI_API_KEY=")));
    assert!(!claude.iter().any(|entry| entry.starts_with("CRC_ANTIGRAVITY_AUTH=")));
    for entry in ["CRC_AGENT=antigravity", "GEMINI_API_KEY=gemini-key", "CRC_ANTIGRAVITY_AUTH=api_key", "FOO=bar"] {
        assert!(holds(&antigravity, entry), "{entry} is missing from {antigravity:?}");
    }
}

#[test]
fn lets_the_configurations_env_block_override_a_harness_variable() {
    let harness = IndexMap::from([("GEMINI_API_KEY".to_string(), "from-gemini-block".to_string())]);
    let env =
        container_env(AgentKind::Antigravity, harness, &[("GEMINI_API_KEY", "from-env-block")], &tokens()).unwrap();
    let keys: Vec<&String> = env.iter().filter(|entry| entry.starts_with("GEMINI_API_KEY=")).collect();
    assert_eq!(keys, ["GEMINI_API_KEY=from-env-block"]);
}

#[test]
fn keeps_a_google_sign_in_container_on_the_sign_in_check_when_its_env_block_carries_a_gemini_api_key() {
    let harness = antigravity_env(json!({ "oauth": { "auth_method": "consumer", "token": { "refresh_token": "r" } } }));
    let env = container_env(AgentKind::Antigravity, harness, &[("GEMINI_API_KEY", "stray-key")], &tokens()).unwrap();
    assert!(holds(&env, "CRC_ANTIGRAVITY_AUTH=oauth"));
}

#[test]
fn refuses_to_pass_a_merge_token_into_a_container() {
    for (name, value, refused) in [
        ("GITHUB_MERGE_TOKEN", "anything", "GITHUB_MERGE_TOKEN"),
        ("OTHER_MERGE_TOKEN", "anything", "OTHER_MERGE_TOKEN"),
        ("URL", "https://x:github-merge@host", "the value of GITHUB_MERGE_TOKEN"),
        ("INNOCENT", "gitlab-merge", "the value of GITLAB_MERGE_TOKEN"),
    ] {
        let error = container_env(AgentKind::Claude, IndexMap::new(), &[(name, value)], &tokens()).unwrap_err();
        assert_eq!(error.to_string(), format!("Refusing to pass {refused} into an agent container"));
    }
}

#[test]
fn passes_the_agent_token_even_when_it_is_also_the_merge_token() {
    let config = server_config(&[("GITHUB_TOKEN", "only-token")]);
    let env = container_env(AgentKind::Claude, IndexMap::new(), &[], &config).unwrap();
    assert!(holds(&env, "GITHUB_TOKEN=only-token"));
}

#[test]
fn reads_the_agent_from_the_container_label_treating_unlabelled_containers_as_claude() {
    let agent =
        |name: &str, value: &str| agent_from_labels(&HashMap::from([(name.to_string(), value.to_string())])).unwrap();
    assert_eq!(agent("crc.agent", "antigravity"), AgentKind::Antigravity);
    assert_eq!(agent("crc.agent", "claude"), AgentKind::Claude);
    assert_eq!(agent("crc.config-name", "default"), AgentKind::Claude);
}

#[test]
fn fails_loudly_on_a_label_naming_an_agent_it_does_not_know() {
    agent_from_labels(&HashMap::from([("crc.agent".to_string(), "codex".to_string())])).unwrap_err();
}

#[tokio::test]
async fn gpu_containers_are_created_with_the_cdi_device_request_and_the_gpu_healthcheck() {
    let fixture = Fixture::start().await;
    let container = fixture.create(gpu_configuration(), without_pull()).await.unwrap();

    let world = fixture.daemon.world.lock();
    let body = &world.containers[&container.id].body;
    assert_eq!(body["HostConfig"]["DeviceRequests"], json!([{ "Driver": "cdi", "DeviceIDs": ["nvidia.com/gpu=all"] }]));
    assert_eq!(body["Healthcheck"]["Test"], json!(["CMD", "/opt/crc/check-gpu.sh"]));
    assert_eq!(container.health.gpu, GpuHealth::Unknown);
}

#[tokio::test]
async fn containers_without_a_gpu_are_left_untouched() {
    let fixture = Fixture::start().await;
    let container = fixture.create(json!({ "name": "plain" }), without_pull()).await.unwrap();

    let world = fixture.daemon.world.lock();
    let body = &world.containers[&container.id].body;
    assert_eq!(body["HostConfig"].get("DeviceRequests"), None);
    assert_eq!(body.get("Healthcheck"), None);
    assert_eq!(container.health.gpu, GpuHealth::None);
}

#[tokio::test]
async fn gpu_containers_are_listed_with_the_state_of_their_latest_probe() {
    let fixture = Fixture::start().await;
    fixture.add_agent(json!({}), "running");
    fixture.set_health("unhealthy");
    assert_eq!(fixture.host.list_containers().await.unwrap()[0].health.gpu, GpuHealth::Unhealthy);
}

#[tokio::test]
async fn an_update_is_broadcast_when_the_gpu_is_lost_while_the_agent_stays_healthy() {
    let mut fixture = Fixture::start().await;
    fixture.add_agent(json!({}), "running");
    for health in ["healthy", "healthy", "unhealthy"] {
        fixture.set_health(health);
        fixture.host.run_health_checks().await.unwrap();
    }
    let updates: Vec<ContainerHealth> = std::iter::from_fn(|| fixture.events.try_recv().ok())
        .map(|event| match event {
            AppEvent::ContainerUpdated(container) => container.health,
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    let health = |gpu| ContainerHealth { container: ContainerState::Running, agent: AgentHealth::Healthy, gpu };
    assert_eq!(updates, [health(GpuHealth::Healthy), health(GpuHealth::Unhealthy)]);
}

#[tokio::test]
async fn health_checks_report_a_silent_or_failing_agent_and_leave_stopped_containers_unasked() {
    let fixture = Fixture::start().await;
    let checked = async |status: &str, reply: Option<(u16, Value)>| {
        fixture.add_agent(json!({}), status);
        *fixture.metadata.lock() = reply;
        fixture.host.run_health_checks().await.unwrap();
        let health = fixture.host.get_container(AGENT_ID).await.unwrap().unwrap().health;
        (health.container, health.agent)
    };
    let started = tokio::time::Instant::now();
    assert_eq!(checked("running", None).await, (ContainerState::Running, AgentHealth::Unhealthy));
    assert!((900..2500).contains(&started.elapsed().as_millis()), "{:?}", started.elapsed());
    assert_eq!(checked("running", Some((500, json!({})))).await, (ContainerState::Running, AgentHealth::Unhealthy));
    assert_eq!(checked("running", Some((200, json!({})))).await, (ContainerState::Running, AgentHealth::Healthy));
    assert_eq!(checked("exited", None).await, (ContainerState::Stopped, AgentHealth::Unknown));
    assert_eq!(checked("created", None).await, (ContainerState::Stopped, AgentHealth::Unknown));
    assert_eq!(checked("dead", None).await, (ContainerState::Error, AgentHealth::Unknown));
}

#[tokio::test]
async fn containers_from_older_images_are_listed_and_only_managed_ones_are_shown() {
    let fixture = Fixture::start().await;
    fixture.add_agent(json!({}), "running");
    fixture.daemon.world.lock().add_container("0123456789ab", "not-crc-1", json!({}), "running");

    let listed = fixture.host.list_containers().await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name, "crc-agent");
    assert_eq!(listed[0].agent, AgentKind::Claude);
    assert_eq!((listed[0].config_name.as_str(), listed[0].repo_name.as_str()), ("unknown", "unknown"));
    assert_eq!(listed[0].created_at, "2026-01-01T00:00:00.000Z");

    let found = fixture.host.get_container(AGENT_ID).await.unwrap().unwrap();
    assert_eq!(found.created_at, CREATED_AT);
    assert_eq!(fixture.host.get_container("0123456789ab").await.unwrap(), None);
    assert_eq!(fixture.host.get_container("missing").await.unwrap(), None);
    fixture.daemon.world.lock().fail_once("/json", 500, "daemon broken");
    assert!(fixture.host.get_container(AGENT_ID).await.unwrap_err().to_string().contains("daemon broken"));
}

#[tokio::test]
async fn unmanaged_containers_are_refused() {
    let fixture = Fixture::start().await;
    fixture.daemon.world.lock().add_container("0123456789ab", "postgres", json!({}), "running");
    let host = &fixture.host;
    let id = "0123456789ab";
    for refusal in [
        host.remove_container(id).await.err(),
        host.remove_container_if_present(id).await.err(),
        host.get_container_log_tail(id).await.err(),
        host.open_log_lines(id).await.err(),
        host.poke_agent(id, "hello").await.err(),
        host.attach_terminal(id, TerminalSize { cols: 80, rows: 24 }).await.err(),
    ] {
        assert_eq!(refusal.unwrap().to_string(), "Container is not managed by CRC");
    }
    assert!(fixture.daemon.world.lock().containers.contains_key(id));
    assert_eq!(fixture.requested("/stop") + fixture.requested("/exec"), 0);
}

#[tokio::test]
async fn creates_connects_and_starts_a_container_with_its_labels_environment_and_files() {
    let fixture = Fixture::start().await;
    let spawn = TaskSpawn {
        task_id: "task-1".into(),
        step: TaskStep::FixCi,
        head_sha_before: Some("abc".into()),
        diff_hash_before: None,
    };
    let configuration = json!({
        "name": "My Config",
        "env": { "FOO": "bar" },
        "docker": { "networks": ["one", "two"], "network_aliases": ["agent"] },
    });
    let mut configs = configs(configuration);
    configs.gitlab_url = Some("https://gitlab.test//".into());
    let repo = RepoRef { repo_source: RepoSource::Gitlab, repo_full_name: "group/sub/My_Repo".into() };
    let options =
        CreateContainerOptions { initial_prompt: Some("do it".into()), task: Some(spawn.clone()), ..without_pull() };
    let container = fixture.host.create_container(&configs, &configs.configurations[0], &repo, options).await.unwrap();

    assert!(container.name.starts_with("crc-my-config-my-repo-"), "{}", container.name);
    assert_eq!(container.name.len(), "crc-my-config-my-repo-".len() + 8);
    assert_eq!(container.status, "running");
    assert_eq!(container.repo_name, "group/sub/My_Repo");
    {
        let world = fixture.daemon.world.lock();
        let created = &world.containers[&container.id];
        assert_eq!(created.name, container.name);
        assert_eq!(created.body["Image"], ENV_IMAGE);
        assert_eq!(
            created.body["Env"],
            json!([
                "REPO_URL=https://gitlab.test/group/sub/My_Repo.git",
                "GITLAB_TOKEN=gitlab-agent",
                "GITLAB_URL=https://gitlab.test//",
                "CRC_REPO_SOURCE=gitlab",
                "CRC_METADATA_PORT=8081",
                "GIT_USER_NAME=agent",
                "GIT_USER_EMAIL=agent@example.test",
                "IS_SANDBOX=1",
                "CRC_TMUX_SESSION=crc",
                "CRC_AGENT=claude",
                "CRC_INITIAL_PROMPT=do it",
                "FOO=bar",
            ])
        );
        assert_eq!(
            created.body["Labels"],
            json!({
                "crc.config-name": "My Config",
                "crc.agent": "claude",
                "crc.repo-name": "group/sub/My_Repo",
                "crc.task-spawn": r#"{"taskId":"task-1","step":"fix_ci","headShaBefore":"abc","diffHashBefore":null}"#,
            })
        );
        let connection = json!({ "Container": container.id, "EndpointConfig": { "Aliases": ["agent"] } });
        assert_eq!(world.connected_networks, [("one".into(), connection.clone()), ("two".into(), connection)]);

        let mut archive = tar::Archive::new(created.archive.as_slice());
        let files: Vec<(String, u32, usize)> = archive
            .entries()
            .unwrap()
            .map(|entry| {
                let mut entry = entry.unwrap();
                let mut content = Vec::new();
                entry.read_to_end(&mut content).unwrap();
                let path = entry.path().unwrap().display().to_string();
                (path, entry.header().mode().unwrap(), content.len())
            })
            .collect();
        let harness = build_harness_setup(&configs.configurations[0]).files;
        let expected: Vec<(String, u32, usize)> =
            harness.iter().map(|file| (file.path.to_string(), file.mode, file.content.len())).collect();
        assert_eq!(files, expected);
    }

    let task_containers = fixture.host.list_task_containers().await.unwrap();
    assert_eq!(task_containers.len(), 1);
    assert_eq!(task_containers[0].container.id, container.id);
    assert_eq!(task_containers[0].spawn, Some(spawn));
}

#[tokio::test]
async fn lists_a_task_container_whose_spawn_label_cannot_be_read() {
    let fixture = Fixture::start().await;
    for raw in [
        "nonsense",
        r#"{"taskId":"","step":"fix_ci","headShaBefore":null,"diffHashBefore":null}"#,
        r#"{"taskId":"t","step":"fix_ci","headShaBefore":null}"#,
    ] {
        fixture.add_agent(json!({ "crc.task-spawn": raw }), "running");
        let listed = fixture.host.list_task_containers().await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].spawn, None, "{raw}");
    }
}

#[tokio::test]
async fn refuses_an_env_image_with_another_contract_or_none() {
    let fixture = Fixture::start().await;
    for (contract, found) in [(Some("1"), "is labelled crc.env.contract=1"), (None, "has no crc.env.contract label")] {
        fixture.daemon.world.lock().local_image = image("sha256:local", contract);
        let error = fixture.create(json!({ "name": "plain" }), without_pull()).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            format!(
                "Env image {ENV_IMAGE} {found}, but this server requires crc.env.contract=2: use an env image tagged contract-2"
            )
        );
    }
    fixture.daemon.world.lock().local_image = None;
    let error = fixture.create(json!({ "name": "plain" }), without_pull()).await.unwrap_err();
    assert_eq!(error.to_string(), format!("Could not inspect the env image {ENV_IMAGE}"));
    assert_eq!(fixture.requested("/containers/create"), 0);
}

#[tokio::test]
async fn checks_the_contract_of_the_image_it_has_just_pulled() {
    let fixture = Fixture::start().await;
    fixture.daemon.world.lock().registry_image = image("sha256:new", Some("3"));
    let error = fixture.create(json!({ "name": "plain" }), with_pull()).await.unwrap_err();
    assert!(error.to_string().contains("crc.env.contract=3"), "{error}");
    assert_eq!(fixture.requested("/containers/create"), 0);
}

#[tokio::test]
async fn skips_the_pull_when_the_registry_digest_is_already_local() {
    let fixture = Fixture::start().await;
    fixture.daemon.world.lock().registry_image = image("sha256:local", Some("2"));
    fixture.host.pull_latest_image().await.unwrap();
    assert_eq!(fixture.requested("/images/create"), 0);

    fixture.daemon.world.lock().registry_image = image("sha256:new", Some("2"));
    fixture.host.pull_latest_image().await.unwrap();
    assert_eq!(fixture.requested("/images/create"), 1);

    fixture.daemon.world.lock().local_image = None;
    fixture.host.pull_latest_image().await.unwrap();
    assert_eq!(fixture.requested("/images/create"), 2);
    assert_eq!(fixture.requested("/distribution/"), 2);
}

#[tokio::test]
async fn falls_back_to_the_local_image_when_the_pull_fails() {
    let fixture = Fixture::start().await;
    fixture.create(json!({ "name": "plain" }), with_pull()).await.unwrap();

    {
        let mut world = fixture.daemon.world.lock();
        world.registry_image = image("sha256:new", Some("2"));
        world.pull_error = Some("toomanyrequests".into());
    }
    let error = fixture.host.pull_latest_image().await.unwrap_err();
    assert!(error.to_string().contains("toomanyrequests"), "{error}");
    fixture.create(json!({ "name": "plain" }), with_pull()).await.unwrap();
    assert_eq!(fixture.daemon.world.lock().containers.len(), 2);
}

#[tokio::test(start_paused = true)]
async fn falls_back_to_the_local_image_when_the_pull_stops_making_progress() {
    let fixture = Fixture::start().await;
    {
        let mut world = fixture.daemon.world.lock();
        world.registry_image = image("sha256:new", Some("2"));
        world.pull_goes_silent = true;
    }
    let started = tokio::time::Instant::now();
    let error = fixture.host.pull_latest_image().await.unwrap_err();
    assert!(error.to_string().contains("made no progress for 120 seconds"), "{error}");
    assert_eq!(started.elapsed().as_secs(), 120);
    fixture.create(json!({ "name": "plain" }), with_pull()).await.unwrap();
    assert_eq!(fixture.daemon.world.lock().containers.len(), 1);
}

#[tokio::test]
async fn removes_a_half_created_container_when_a_later_step_fails() {
    let fixture = Fixture::start().await;
    let configuration = json!({ "name": "plain", "docker": { "networks": ["missing"] } });
    for step in ["/archive", "/networks/missing/connect", "/start"] {
        fixture.daemon.world.lock().fail_once(step, 500, "step failed");
        let error = fixture.create(configuration.clone(), without_pull()).await.unwrap_err();
        assert!(error.to_string().contains("step failed"), "{error}");
        assert!(fixture.daemon.world.lock().containers.is_empty(), "{step}");
    }
    let world = fixture.daemon.world.lock();
    let removal = world.requests.iter().find(|request| request.starts_with("DELETE")).unwrap();
    assert!(removal.contains("force=true") && removal.contains("v=true"), "{removal}");
}

#[tokio::test]
async fn cleans_up_a_failed_creation_even_when_its_caller_has_gone_away() {
    let fixture = Fixture::start().await;
    let release = fixture.daemon.world.lock().fail_once_released("/start", 500, "step failed");
    let host = fixture.host.clone();
    let creating = tokio::spawn(async move {
        let configs = configs(json!({ "name": "plain" }));
        host.create_container(&configs, &configs.configurations[0], &github_repo(), without_pull()).await
    });
    until("the start request", || fixture.requested("/start") == 1).await;
    creating.abort();
    assert!(creating.await.unwrap_err().is_cancelled());
    release.send(()).unwrap();
    until("the clean-up", || fixture.daemon.world.lock().containers.is_empty()).await;
}

#[tokio::test]
async fn removes_a_container_with_its_volumes_and_announces_it() {
    let mut fixture = Fixture::start().await;
    for status in ["running", "exited"] {
        fixture.add_agent(json!({}), status);
        fixture.host.remove_container(AGENT_ID).await.unwrap();
        assert!(fixture.daemon.world.lock().containers.is_empty());
        assert_eq!(fixture.removed_ids(), [AGENT_ID]);
    }
    assert_eq!(fixture.requested(&format!("DELETE /containers/{AGENT_ID}?")), 2);
    assert_eq!(fixture.requested("v=true"), 2);

    assert_eq!(docker_status(&fixture.host.remove_container(AGENT_ID).await.unwrap_err()), Some(404));
    assert!(fixture.removed_ids().is_empty());
}

#[tokio::test]
async fn removing_a_container_that_is_already_gone_still_announces_it() {
    let mut fixture = Fixture::start().await;
    fixture.host.remove_container_if_present(AGENT_ID).await.unwrap();
    assert_eq!(fixture.removed_ids(), [AGENT_ID]);

    fixture.add_agent(json!({}), "running");
    fixture.daemon.world.lock().fail_once("/stop", 500, "cannot stop");
    fixture.host.remove_container_if_present(AGENT_ID).await.unwrap_err();
    assert!(fixture.removed_ids().is_empty());

    fixture.daemon.world.lock().fail_once("/stop", 500, "container is not running");
    fixture.host.remove_container_if_present(AGENT_ID).await.unwrap();
    assert_eq!(fixture.removed_ids(), [AGENT_ID]);
}

#[tokio::test]
async fn reads_the_log_tail_and_follows_the_log() {
    let fixture = Fixture::start().await;
    fixture.add_agent(json!({}), "running");
    fixture.daemon.world.lock().log_chunks = vec![frame(1, "a\n"), frame(2, "b\n")];
    assert_eq!(fixture.host.get_container_log_tail(AGENT_ID).await.unwrap(), "a\nb\n");
    assert_eq!(fixture.requested("tail=2000"), 1);

    let batches: Vec<_> = fixture.host.open_log_lines(AGENT_ID).await.unwrap().collect().await;
    let lines: Vec<String> = batches.into_iter().flat_map(Result::unwrap).collect();
    assert_eq!(lines, ["a", "b"]);
    assert_eq!(fixture.requested("tail=100"), 1);
}

#[tokio::test]
async fn pokes_the_agent_by_typing_the_message_and_then_submitting_it() {
    let fixture = Fixture::start().await;
    fixture.add_agent(json!({}), "running");
    let error = fixture.host.poke_agent(AGENT_ID, "wake up").await.unwrap_err();
    assert!(error.to_string().starts_with("'tmux send-keys -t' exited with status 1"), "{error}");
    assert_eq!(fixture.daemon.world.lock().execs.len(), 1);

    let directory = fixture.daemon.directory.path();
    let received = directory.join("received.txt");
    let tmux = |args: &[&str]| {
        let status = std::process::Command::new("tmux")
            .args(args)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap())
            .env("TMUX_TMPDIR", directory)
            .status();
        assert!(status.unwrap().success());
    };
    tmux(&["new-session", "-d", "-s", "crc", &format!("head -n 1 > '{}'; exec cat", received.display())]);
    fixture.host.poke_agent(AGENT_ID, "wake up").await.unwrap();
    until("the poke", || std::fs::read_to_string(&received).is_ok_and(|line| line == "wake up\n")).await;
    tmux(&["kill-server"]);

    let world = fixture.daemon.world.lock();
    let commands: Vec<&[String]> = world.execs[1..].iter().map(|exec| exec.cmd.as_slice()).collect();
    assert_eq!(
        commands,
        [&["tmux", "send-keys", "-t", "crc", "-l", "wake up"][..], &["tmux", "send-keys", "-t", "crc", "Enter"]]
    );
}

#[tokio::test]
async fn reads_typed_metadata_and_fails_on_errors_and_unknown_shapes() {
    let fixture = Fixture::start().await;
    let status = json!({
        "state": "awaiting-background",
        "pendingTasks": [{ "id": "1", "kind": "shell", "label": "CI" }],
        "updatedAt": "2026-01-01T00:00:00.000Z",
        "lastActivityAt": null,
    });
    *fixture.metadata.lock() = Some((200, status.clone()));
    let fetched = fixture.host.fetch_instance_status("crc-agent").await.unwrap();
    let pending: Vec<PendingTask> = fetched.pending_tasks.clone().unwrap();
    assert_eq!(pending[0].label, "CI");
    assert_eq!(serde_json::to_value(fetched).unwrap(), status);
    fixture.host.fetch_code_status("crc-agent").await.unwrap_err();

    *fixture.metadata.lock() = Some((503, json!({})));
    assert_eq!(
        fixture.host.fetch_code_status("crc-agent").await.unwrap_err().to_string(),
        "Container metadata server returned 503 for /api/code-status"
    );

    *fixture.metadata.lock() = None;
    let started = tokio::time::Instant::now();
    fixture.host.fetch_instance_status("crc-agent").await.unwrap_err();
    assert!((2900..4500).contains(&started.elapsed().as_millis()), "{:?}", started.elapsed());
}

#[tokio::test]
async fn gives_up_on_a_docker_request_that_is_never_answered() {
    let fixture = Fixture::start().await;
    let _never = fixture.daemon.world.lock().fail_once_released("/containers/json", 500, "late");
    let started = tokio::time::Instant::now();
    assert!(fixture.host.list_containers().await.unwrap_err().to_string().contains("Timeout"));
    assert!(started.elapsed() < Duration::from_secs(8));
}

#[tokio::test]
async fn reads_the_configurations_once() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("environments.json");
    let config = ServerConfig { config_path: path.to_str().unwrap().into(), ..tokens() };
    let daemon = FakeDockerDaemon::start(HashMap::new());
    let host = DockerHost::new(daemon.docker.clone(), Arc::default(), Arc::new(config)).unwrap();
    host.load_configurations().await.unwrap_err();

    let file = json!({
        "git": { "email": "e", "username": "u" }, "oauth": { "accessToken": "t" }, "configurations": [{ "name": "one" }],
    });
    std::fs::write(&path, file.to_string()).unwrap();
    assert_eq!(host.load_configurations().await.unwrap().names(), ["one"]);
    std::fs::remove_file(&path).unwrap();
    assert_eq!(host.load_configurations().await.unwrap().names(), ["one"]);
}
