use indexmap::IndexMap;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentKind {
    #[default]
    Claude,
    Antigravity,
}

impl AgentKind {
    pub fn as_str(self) -> &'static str {
        match self {
            AgentKind::Claude => "claude",
            AgentKind::Antigravity => "antigravity",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            AgentKind::Claude => "Claude Code",
            AgentKind::Antigravity => "Antigravity",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MergeMethod {
    Merge,
    Squash,
    Rebase,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitConfig {
    pub email: String,
    pub username: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockerDevice {
    pub path_on_host: String,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub path_in_container: Option<String>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub cgroup_permissions: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockerUlimit {
    pub name: String,
    pub soft: i64,
    pub hard: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockerRestartPolicy {
    pub name: String,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub maximum_retry_count: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MountType {
    Bind,
    Volume,
    Tmpfs,
}

impl MountType {
    pub fn as_str(self) -> &'static str {
        match self {
            MountType::Bind => "bind",
            MountType::Volume => "volume",
            MountType::Tmpfs => "tmpfs",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MountConsistency {
    Default,
    Consistent,
    Cached,
    Delegated,
}

impl MountConsistency {
    pub fn as_str(self) -> &'static str {
        match self {
            MountConsistency::Default => "default",
            MountConsistency::Consistent => "consistent",
            MountConsistency::Cached => "cached",
            MountConsistency::Delegated => "delegated",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MountPropagation {
    Private,
    Rprivate,
    Shared,
    Rshared,
    Slave,
    Rslave,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BindOptions {
    pub propagation: MountPropagation,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VolumeDriverConfig {
    pub name: String,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub options: Option<IndexMap<String, String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VolumeOptions {
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub no_copy: Option<bool>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub labels: Option<IndexMap<String, String>>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub driver_config: Option<VolumeDriverConfig>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TmpfsOptions {
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<i64>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub mode: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockerMount {
    #[serde(rename = "type")]
    pub mount_type: MountType,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub target: String,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub read_only: Option<bool>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub consistency: Option<MountConsistency>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub bind_options: Option<BindOptions>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub volume_options: Option<VolumeOptions>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub tmpfs_options: Option<TmpfsOptions>,
}

macro_rules! mergeable_block {
    ($(#[$meta:meta])* pub struct $name:ident { $(pub $field:ident: Option<$type:ty>,)* }) => {
        $(#[$meta])*
        pub struct $name {
            $(
                #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
                pub $field: Option<$type>,
            )*
        }

        impl $name {
            fn overridden_by(self, overrides: Self) -> Self {
                Self { $($field: overrides.$field.or(self.$field),)* }
            }
        }
    };
}

mergeable_block! {
    #[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct DockerConfig {
        pub auto_remove: Option<bool>,
        pub network_mode: Option<String>,
        pub networks: Option<Vec<String>>,
        pub network_aliases: Option<Vec<String>>,
        pub binds: Option<Vec<String>>,
        pub mounts: Option<Vec<DockerMount>>,
        pub tmpfs: Option<IndexMap<String, String>>,
        pub shm_size: Option<i64>,
        pub memory: Option<i64>,
        pub memory_swap: Option<i64>,
        pub nano_cpus: Option<i64>,
        pub cpu_shares: Option<i64>,
        pub cpuset_cpus: Option<String>,
        pub cap_add: Option<Vec<String>>,
        pub cap_drop: Option<Vec<String>>,
        pub security_opt: Option<Vec<String>>,
        pub privileged: Option<bool>,
        pub readonly_rootfs: Option<bool>,
        pub extra_hosts: Option<Vec<String>>,
        pub dns: Option<Vec<String>>,
        pub dns_search: Option<Vec<String>>,
        pub devices: Option<Vec<DockerDevice>>,
        pub device_cgroup_rules: Option<Vec<String>>,
        pub cdi_devices: Option<Vec<String>>,
        pub runtime: Option<String>,
        pub restart_policy: Option<DockerRestartPolicy>,
        pub ulimits: Option<Vec<DockerUlimit>>,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeOauth {
    pub access_token: String,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub scopes: Option<Vec<String>>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub subscription_type: Option<String>,
}

impl ClaudeOauth {
    fn overridden_by(self, overrides: Self) -> Self {
        Self {
            access_token: overrides.access_token,
            refresh_token: overrides.refresh_token.or(self.refresh_token),
            expires_at: overrides.expires_at.or(self.expires_at),
            scopes: overrides.scopes.or(self.scopes),
            subscription_type: overrides.subscription_type.or(self.subscription_type),
        }
    }
}

mergeable_block! {
    #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    pub struct GeminiAuth {
        pub api_key: Option<String>,
        pub oauth: Option<Map<String, Value>>,
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EnvironmentConfig {
    pub name: String,
    #[serde(flatten)]
    pub settings: ConfigDefaults,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ConfigDefaults {
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentKind>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub oauth: Option<ClaudeOauth>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub claude: Option<Map<String, Value>>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub gemini: Option<GeminiAuth>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub antigravity: Option<Map<String, Value>>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub env: Option<IndexMap<String, String>>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub docker: Option<DockerConfig>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConfigFile {
    pub git: GitConfig,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub gitlab_url: Option<String>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub merge_method: Option<MergeMethod>,
    #[serde(flatten)]
    pub defaults: ConfigDefaults,
    pub configurations: Vec<EnvironmentConfig>,
}

const CONFIG_FILE_KEYS: [&str; 11] = [
    "agent",
    "oauth",
    "claude",
    "gemini",
    "antigravity",
    "env",
    "docker",
    "git",
    "gitlab_url",
    "merge_method",
    "configurations",
];

struct Issues(Vec<String>);

impl Issues {
    fn add(&mut self, path: &str, message: &str) {
        self.0.push(format!("{path}: {message}"));
    }

    fn non_empty(&mut self, path: &str, value: &str) {
        if value.is_empty() {
            self.add(path, "must not be empty");
        }
    }

    fn all_non_empty<'a>(&mut self, path: &str, values: impl IntoIterator<Item = &'a String>) {
        for (index, value) in values.into_iter().enumerate() {
            self.non_empty(&format!("{path}[{index}]"), value);
        }
    }

    fn positive(&mut self, path: &str, value: Option<i64>) {
        if value.is_some_and(|value| value <= 0) {
            self.add(path, "must be positive");
        }
    }
}

fn is_cdi_device_name(name: &str) -> bool {
    let part = |text: &str| !text.is_empty() && !text.contains(|c: char| c == '/' || c == '=' || c.is_whitespace());
    name.split_once('/')
        .and_then(|(vendor, rest)| rest.split_once('=').map(|(class, device)| [vendor, class, device]))
        .is_some_and(|parts| parts.into_iter().all(part))
}

impl DockerMount {
    fn validate(&self, path: &str, issues: &mut Issues) {
        issues.non_empty(&format!("{path}.target"), &self.target);
        if let Some(source) = &self.source {
            issues.non_empty(&format!("{path}.source"), source);
        }
        if self.mount_type == MountType::Bind && self.source.is_none() {
            issues.add(path, "docker.mounts: a bind mount requires a source");
        }
        if self.mount_type == MountType::Tmpfs && self.source.is_some() {
            issues.add(path, "docker.mounts: a tmpfs mount must not have a source");
        }
        let typed_options = [
            ("bind_options", MountType::Bind, self.bind_options.is_some()),
            ("volume_options", MountType::Volume, self.volume_options.is_some()),
            ("tmpfs_options", MountType::Tmpfs, self.tmpfs_options.is_some()),
        ];
        for (key, allowed, set) in typed_options {
            if set && self.mount_type != allowed {
                issues.add(
                    path,
                    &format!(
                        "docker.mounts: {key} is only allowed on a {} mount, not a {} mount",
                        allowed.as_str(),
                        self.mount_type.as_str()
                    ),
                );
            }
        }
        if let Some(driver) = self.volume_options.as_ref().and_then(|options| options.driver_config.as_ref()) {
            issues.non_empty(&format!("{path}.volume_options.driver_config.name"), &driver.name);
        }
        if let Some(tmpfs) = &self.tmpfs_options {
            issues.positive(&format!("{path}.tmpfs_options.size_bytes"), tmpfs.size_bytes);
            issues.positive(&format!("{path}.tmpfs_options.mode"), tmpfs.mode);
            if tmpfs.mode.is_some_and(|mode| mode > 0o7777) {
                issues.add(&format!("{path}.tmpfs_options.mode"), "must be at most 0o7777");
            }
        }
    }
}

impl DockerConfig {
    fn validate(&self, path: &str, issues: &mut Issues) {
        if self.auto_remove == Some(true) {
            issues.add(
                path,
                "docker.auto_remove must not be enabled: it deletes the container on exit, which discards the workspace and the agent transcripts needed to resume the session after a restart",
            );
        }
        let strings =
            [("network_mode", &self.network_mode), ("cpuset_cpus", &self.cpuset_cpus), ("runtime", &self.runtime)];
        for (key, value) in strings {
            issues.all_non_empty(&format!("{path}.{key}"), value);
        }
        let lists = [
            ("networks", &self.networks),
            ("network_aliases", &self.network_aliases),
            ("binds", &self.binds),
            ("cap_add", &self.cap_add),
            ("cap_drop", &self.cap_drop),
            ("security_opt", &self.security_opt),
            ("extra_hosts", &self.extra_hosts),
            ("dns", &self.dns),
            ("dns_search", &self.dns_search),
            ("device_cgroup_rules", &self.device_cgroup_rules),
        ];
        for (key, values) in lists {
            issues.all_non_empty(&format!("{path}.{key}"), values.iter().flatten());
        }
        let positives = [
            ("shm_size", self.shm_size),
            ("memory", self.memory),
            ("nano_cpus", self.nano_cpus),
            ("cpu_shares", self.cpu_shares),
        ];
        for (key, value) in positives {
            issues.positive(&format!("{path}.{key}"), value);
        }
        for (index, mount) in self.mounts.iter().flatten().enumerate() {
            mount.validate(&format!("{path}.mounts[{index}]"), issues);
        }
        for (index, device) in self.devices.iter().flatten().enumerate() {
            issues.non_empty(&format!("{path}.devices[{index}].path_on_host"), &device.path_on_host);
            issues.all_non_empty(&format!("{path}.devices[{index}].path_in_container"), &device.path_in_container);
        }
        if self.cdi_devices.as_ref().is_some_and(Vec::is_empty) {
            issues.add(&format!("{path}.cdi_devices"), "must name at least one device");
        }
        for name in self.cdi_devices.iter().flatten().filter(|name| !is_cdi_device_name(name)) {
            issues.add(
                &format!("{path}.cdi_devices"),
                &format!("CDI device names must be fully qualified, e.g. nvidia.com/gpu=all (got {name:?})"),
            );
        }
        if let Some(policy) = &self.restart_policy {
            issues.non_empty(&format!("{path}.restart_policy.name"), &policy.name);
        }
        for (index, ulimit) in self.ulimits.iter().flatten().enumerate() {
            issues.non_empty(&format!("{path}.ulimits[{index}].name"), &ulimit.name);
        }
    }
}

impl GeminiAuth {
    fn validate(&self, path: &str, issues: &mut Issues) {
        if self.api_key.is_some() == self.oauth.is_some() {
            issues.add(path, "a gemini block must set exactly one of api_key or oauth");
        }
        issues.all_non_empty(&format!("{path}.api_key"), &self.api_key);
        if let Some(oauth) = &self.oauth {
            let non_empty = |value: Option<&Value>| value.and_then(Value::as_str).is_some_and(|text| !text.is_empty());
            if !non_empty(oauth.get("auth_method")) {
                issues.add(&format!("{path}.oauth.auth_method"), "must be a non-empty string");
            }
            if !non_empty(oauth.get("token").and_then(|token| token.get("refresh_token"))) {
                issues.add(&format!("{path}.oauth.token.refresh_token"), "must be a non-empty string");
            }
        }
    }
}

impl ConfigDefaults {
    fn validate(&self, path: &str, issues: &mut Issues) {
        if let Some(oauth) = &self.oauth {
            issues.non_empty(&format!("{path}oauth.accessToken"), &oauth.access_token);
            issues.all_non_empty(&format!("{path}oauth.refreshToken"), &oauth.refresh_token);
            issues.all_non_empty(&format!("{path}oauth.scopes"), oauth.scopes.iter().flatten());
            issues.all_non_empty(&format!("{path}oauth.subscriptionType"), &oauth.subscription_type);
        }
        if let Some(gemini) = &self.gemini {
            gemini.validate(&format!("{path}gemini"), issues);
        }
        if let Some(docker) = &self.docker {
            docker.validate(&format!("{path}docker"), issues);
        }
    }
}

impl ConfigFile {
    pub fn parse(value: Value) -> Result<ConfigFile, String> {
        if let Some(unknown) =
            value.as_object().and_then(|object| object.keys().find(|key| !CONFIG_FILE_KEYS.contains(&key.as_str())))
        {
            return Err(format!("unrecognized top-level key {unknown:?}"));
        }
        let file: ConfigFile = serde_json::from_value(value).map_err(|err| err.to_string())?;
        file.validate()?;
        Ok(file)
    }

    pub fn validate(&self) -> Result<(), String> {
        let mut issues = Issues(Vec::new());
        self.defaults.validate("", &mut issues);
        for (index, config) in self.configurations.iter().enumerate() {
            issues.non_empty(&format!("configurations[{index}].name"), &config.name);
            config.settings.validate(&format!("configurations[{index}]."), &mut issues);
        }
        if issues.0.is_empty() { Ok(()) } else { Err(issues.0.join("; ")) }
    }

    pub fn resolve(self) -> Result<ResolvedConfigFile, String> {
        let configurations = self
            .configurations
            .into_iter()
            .map(|config| resolve_environment_config(&self.defaults, config))
            .collect::<Result<_, _>>()?;
        Ok(ResolvedConfigFile {
            git: self.git,
            gitlab_url: self.gitlab_url,
            merge_method: self.merge_method,
            configurations,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ResolvedGeminiAuth {
    ApiKey(String),
    Oauth(Map<String, Value>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ResolvedAgent {
    Claude { oauth: ClaudeOauth, claude: Option<Map<String, Value>> },
    Antigravity { gemini: ResolvedGeminiAuth, antigravity: Option<Map<String, Value>> },
}

impl ResolvedAgent {
    pub fn kind(&self) -> AgentKind {
        match self {
            ResolvedAgent::Claude { .. } => AgentKind::Claude,
            ResolvedAgent::Antigravity { .. } => AgentKind::Antigravity,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedEnvironmentConfig {
    pub name: String,
    pub env: Option<IndexMap<String, String>>,
    pub docker: Option<DockerConfig>,
    pub agent: ResolvedAgent,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedConfigFile {
    pub git: GitConfig,
    pub gitlab_url: Option<String>,
    pub merge_method: Option<MergeMethod>,
    pub configurations: Vec<ResolvedEnvironmentConfig>,
}

impl ResolvedConfigFile {
    pub fn find(&self, name: &str) -> Option<&ResolvedEnvironmentConfig> {
        self.configurations.iter().find(|config| config.name == name)
    }

    pub fn names(&self) -> Vec<String> {
        self.configurations.iter().map(|config| config.name.clone()).collect()
    }
}

fn merge_block<T: Clone>(defaults: &Option<T>, overrides: Option<T>, merge: impl FnOnce(T, T) -> T) -> Option<T> {
    match (defaults.clone(), overrides) {
        (Some(defaults), Some(overrides)) => Some(merge(defaults, overrides)),
        (defaults, overrides) => overrides.or(defaults),
    }
}

fn merge_json(mut defaults: Map<String, Value>, overrides: Map<String, Value>) -> Map<String, Value> {
    defaults.extend(overrides);
    defaults
}

fn merge_env(mut defaults: IndexMap<String, String>, overrides: IndexMap<String, String>) -> IndexMap<String, String> {
    defaults.extend(overrides);
    defaults
}

fn resolve_gemini_auth(config_name: &str, gemini: Option<GeminiAuth>) -> Result<ResolvedGeminiAuth, String> {
    let Some(gemini) = gemini else {
        return Err(format!(
            "Configuration '{config_name}' uses the antigravity agent but has no gemini block and no top-level gemini default is set"
        ));
    };
    match (gemini.api_key, gemini.oauth) {
        (Some(_), Some(_)) => Err(format!(
            "Configuration '{config_name}' ends up with both gemini.api_key and gemini.oauth once the top-level gemini default is merged in; set exactly one of them"
        )),
        (None, Some(oauth)) => Ok(ResolvedGeminiAuth::Oauth(oauth)),
        (Some(api_key), None) => Ok(ResolvedGeminiAuth::ApiKey(api_key)),
        (None, None) => Err(format!("Configuration '{config_name}' has a gemini block with neither api_key nor oauth")),
    }
}

pub fn resolve_environment_config(
    defaults: &ConfigDefaults,
    config: EnvironmentConfig,
) -> Result<ResolvedEnvironmentConfig, String> {
    let EnvironmentConfig { name, settings } = config;
    let agent = match settings.agent.or(defaults.agent).unwrap_or_default() {
        AgentKind::Antigravity => ResolvedAgent::Antigravity {
            gemini: resolve_gemini_auth(
                &name,
                merge_block(&defaults.gemini, settings.gemini, GeminiAuth::overridden_by),
            )?,
            antigravity: merge_block(&defaults.antigravity, settings.antigravity, merge_json),
        },
        AgentKind::Claude => ResolvedAgent::Claude {
            oauth: merge_block(&defaults.oauth, settings.oauth, ClaudeOauth::overridden_by).ok_or_else(|| {
                format!(
                    "Configuration '{name}' uses the claude agent but has no oauth block and no top-level oauth default is set"
                )
            })?,
            claude: merge_block(&defaults.claude, settings.claude, merge_json),
        },
    };
    Ok(ResolvedEnvironmentConfig {
        env: merge_block(&defaults.env, settings.env, merge_env),
        docker: merge_block(&defaults.docker, settings.docker, DockerConfig::overridden_by),
        name,
        agent,
    })
}
