use std::io::ErrorKind;

use anyhow::{Context, anyhow, bail};
use crc_protocol::{ConfigFile, ResolvedConfigFile};
use indexmap::{IndexMap, IndexSet};
use serde_json::Value;

const DEFAULT_CONFIG_PATH: &str = "/configs/environments.json";
const DEFAULT_SECRETS_PATH: &str = "/configs/secrets.json";
const DEFAULT_ENV_IMAGE: &str = "ghcr.io/joeoc2001/code-remote-control-env:contract-2";
const DEFAULT_STATE_DIR: &str = "/data";
const DEFAULT_PORT: u16 = 3000;
const SECRET_REFERENCE_START: &str = "${secret:";

const GITHUB_TOKEN: &str = "GITHUB_TOKEN";
const GITHUB_MERGE_TOKEN: &str = "GITHUB_MERGE_TOKEN";
const GITLAB_TOKEN: &str = "GITLAB_TOKEN";
const GITLAB_MERGE_TOKEN: &str = "GITLAB_MERGE_TOKEN";

pub type Secrets = IndexMap<String, String>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForgeToken {
    pub env_name: &'static str,
    pub value: String,
}

#[derive(Clone, Debug)]
pub struct ServerConfig {
    pub port: u16,
    pub github_agent_token: ForgeToken,
    pub gitlab_agent_token: ForgeToken,
    pub github_merge_token: ForgeToken,
    pub gitlab_merge_token: ForgeToken,
    pub env_image: String,
    pub state_dir: String,
    pub config_path: String,
    pub secrets_path: Option<String>,
}

impl ServerConfig {
    pub fn from_env(lookup: impl Fn(&str) -> Option<String>) -> anyhow::Result<Self> {
        for warning in validate_environment(&lookup)? {
            tracing::warn!("{warning}");
        }
        let set = |name: &str| lookup(name).filter(|value| !value.is_empty());
        let or_default = |name: &str, default: &str| set(name).unwrap_or_else(|| default.to_string());
        let port = match set("PORT") {
            Some(port) => port.parse().map_err(|_| anyhow!("PORT must be a port number, got {port:?}"))?,
            None => DEFAULT_PORT,
        };
        Ok(Self {
            port,
            github_agent_token: agent_token(&lookup, GITHUB_TOKEN),
            gitlab_agent_token: agent_token(&lookup, GITLAB_TOKEN),
            github_merge_token: merge_token(&lookup, GITHUB_TOKEN, GITHUB_MERGE_TOKEN),
            gitlab_merge_token: merge_token(&lookup, GITLAB_TOKEN, GITLAB_MERGE_TOKEN),
            env_image: or_default("CRC_ENV_IMAGE", DEFAULT_ENV_IMAGE),
            state_dir: or_default("CRC_STATE_DIR", DEFAULT_STATE_DIR),
            config_path: or_default("CRC_CONFIG_PATH", DEFAULT_CONFIG_PATH),
            secrets_path: set("CRC_SECRETS_PATH"),
        })
    }

    pub async fn load_configurations(&self) -> anyhow::Result<ResolvedConfigFile> {
        let raw = tokio::fs::read_to_string(&self.config_path)
            .await
            .with_context(|| format!("Could not read {}", self.config_path))?;
        let json = serde_json::from_str(&raw).with_context(|| format!("{} is not valid JSON", self.config_path))?;
        let parsed = ConfigFile::parse(json).map_err(|err| anyhow!("{} is invalid: {err}", self.config_path))?;
        let secrets = load_secrets(self.secrets_path.as_deref()).await?;
        let (substituted, missing) = substitute_secrets(serde_json::to_value(parsed)?, &secrets);
        for name in missing {
            tracing::warn!(
                "Secret \"{name}\" is referenced in the configuration but is not defined: using an empty string."
            );
        }
        serde_json::from_value::<ConfigFile>(substituted)?.resolve().map_err(anyhow::Error::msg)
    }
}

fn agent_token(lookup: impl Fn(&str) -> Option<String>, env_name: &'static str) -> ForgeToken {
    ForgeToken { env_name, value: lookup(env_name).unwrap_or_default() }
}

fn merge_token(
    lookup: impl Fn(&str) -> Option<String>,
    agent_env_name: &'static str,
    merge_env_name: &'static str,
) -> ForgeToken {
    let merge = agent_token(&lookup, merge_env_name);
    if merge.value.is_empty() { agent_token(lookup, agent_env_name) } else { merge }
}

fn validate_environment(lookup: impl Fn(&str) -> Option<String>) -> anyhow::Result<Vec<String>> {
    let set = |name: &str| lookup(name).filter(|value| !value.is_empty());
    if set(GITHUB_TOKEN).is_none() {
        bail!("Missing required environment variables: {GITHUB_TOKEN}");
    }
    let mut warnings = Vec::new();
    for (agent, merge) in [(GITHUB_TOKEN, GITHUB_MERGE_TOKEN), (GITLAB_TOKEN, GITLAB_MERGE_TOKEN)] {
        match (set(agent), set(merge)) {
            (None, None) => {}
            (None, Some(_)) => bail!("{merge} is set but {agent} is not."),
            (Some(_), None) => warnings.push(format!(
                "{merge} is not set: merging approved Task PRs/MRs will use {agent}, which may be refused under branch protection."
            )),
            (Some(agent_value), Some(merge_value)) if agent_value == merge_value => bail!(
                "{merge} must differ from {agent}: the merge token is meant to be more privileged than the agent token."
            ),
            (Some(_), Some(_)) => {}
        }
    }
    Ok(warnings)
}

async fn load_secrets(explicit_path: Option<&str>) -> anyhow::Result<Secrets> {
    let path = explicit_path.unwrap_or(DEFAULT_SECRETS_PATH);
    let raw = match tokio::fs::read_to_string(path).await {
        Ok(raw) => raw,
        Err(err) if explicit_path.is_none() && err.kind() == ErrorKind::NotFound => return Ok(Secrets::new()),
        Err(err) => return Err(err).with_context(|| format!("Could not read {path}")),
    };
    serde_json::from_str(&raw).with_context(|| format!("{path} must map secret names to strings"))
}

fn substitute_secrets(value: Value, secrets: &Secrets) -> (Value, IndexSet<String>) {
    let mut missing = IndexSet::new();
    (substitute_in_value(value, secrets, &mut missing), missing)
}

fn substitute_in_value(value: Value, secrets: &Secrets, missing: &mut IndexSet<String>) -> Value {
    match value {
        Value::String(text) => Value::String(substitute_in_text(&text, secrets, missing)),
        Value::Array(items) => {
            items.into_iter().map(|item| substitute_in_value(item, secrets, missing)).collect::<Vec<_>>().into()
        }
        Value::Object(fields) => Value::Object(
            fields.into_iter().map(|(key, child)| (key, substitute_in_value(child, secrets, missing))).collect(),
        ),
        Value::Null | Value::Bool(_) | Value::Number(_) => value,
    }
}

fn substitute_in_text(text: &str, secrets: &Secrets, missing: &mut IndexSet<String>) -> String {
    let mut substituted = String::new();
    let mut rest = text;
    while let Some(start) = rest.find(SECRET_REFERENCE_START) {
        let (before, reference) = rest.split_at(start);
        let after = &reference[SECRET_REFERENCE_START.len()..];
        substituted.push_str(before);
        match after.split_once('}') {
            Some((name, remainder)) if !name.is_empty() => {
                match secrets.get(name) {
                    Some(secret) => substituted.push_str(secret),
                    None => {
                        missing.insert(name.to_string());
                    }
                }
                rest = remainder;
            }
            Some(_) | None => {
                substituted.push_str(SECRET_REFERENCE_START);
                rest = after;
            }
        }
    }
    substituted + rest
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn env(entries: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let entries: IndexMap<String, String> =
            entries.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect();
        move |name| entries.get(name).cloned()
    }

    fn secrets(entries: &[(&str, &str)]) -> Secrets {
        entries.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect()
    }

    fn validation_error(entries: &[(&str, &str)]) -> String {
        validate_environment(env(entries)).unwrap_err().to_string()
    }

    #[test]
    fn replaces_references_anywhere_in_nested_strings() {
        let (result, missing) = substitute_secrets(
            json!({
                "oauth": { "accessToken": "${secret:CLAUDE_TOKEN}", "expiresAt": 5 },
                "env": { "URL": "https://user:${secret:PASSWORD}@host/${secret:PASSWORD}" },
                "docker": { "binds": ["/a:/b", "${secret:DIR}:/c"], "privileged": true },
            }),
            &secrets(&[("CLAUDE_TOKEN", "sk-1"), ("PASSWORD", "hunter2"), ("DIR", "/srv")]),
        );
        assert_eq!(
            result,
            json!({
                "oauth": { "accessToken": "sk-1", "expiresAt": 5 },
                "env": { "URL": "https://user:hunter2@host/hunter2" },
                "docker": { "binds": ["/a:/b", "/srv:/c"], "privileged": true },
            })
        );
        assert!(missing.is_empty());
    }

    #[test]
    fn warns_once_per_missing_secret_and_substitutes_an_empty_string() {
        let (result, missing) = substitute_secrets(
            json!({ "a": "${secret:MISSING}", "b": "x-${secret:MISSING}-y", "c": "${secret:toString}" }),
            &Secrets::new(),
        );
        assert_eq!(result, json!({ "a": "", "b": "x--y", "c": "" }));
        assert_eq!(missing.into_iter().collect::<Vec<_>>(), ["MISSING", "toString"]);
    }

    #[test]
    fn leaves_text_that_is_not_a_complete_reference_alone() {
        let text = json!("${secret:} ${secret:open ${HOME}");
        let (result, missing) = substitute_secrets(json!("${secret:} ${HOME} ${secret:open"), &Secrets::new());
        assert_eq!(result, json!("${secret:} ${HOME} ${secret:open"));
        assert!(missing.is_empty());
        let (result, _) = substitute_secrets(text, &secrets(&[("open ${HOME", "x")]));
        assert_eq!(result, json!("${secret:} x"));
    }

    #[tokio::test]
    async fn reads_the_file_named_by_crc_secrets_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secrets.json");
        std::fs::write(&path, r#"{"A":"1"}"#).unwrap();
        assert_eq!(load_secrets(path.to_str()).await.unwrap(), secrets(&[("A", "1")]));
    }

    #[tokio::test]
    async fn rejects_an_explicitly_configured_file_that_does_not_exist() {
        let dir = tempfile::tempdir().unwrap();
        let error = load_secrets(dir.path().join("absent.json").to_str()).await.unwrap_err();
        assert!(format!("{error:#}").contains("No such file"), "{error:#}");
    }

    #[tokio::test]
    async fn rejects_non_string_secret_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.json");
        std::fs::write(&path, r#"{"A":1}"#).unwrap();
        load_secrets(path.to_str()).await.unwrap_err();
    }

    #[test]
    fn uses_the_merge_token_when_it_is_set() {
        assert_eq!(
            merge_token(
                env(&[(GITHUB_TOKEN, "agent"), (GITHUB_MERGE_TOKEN, "merge")]),
                GITHUB_TOKEN,
                GITHUB_MERGE_TOKEN
            ),
            ForgeToken { env_name: GITHUB_MERGE_TOKEN, value: "merge".into() }
        );
    }

    #[test]
    fn falls_back_to_the_agent_token_when_the_merge_token_is_unset_or_empty() {
        for entries in [&[(GITHUB_TOKEN, "agent")][..], &[(GITHUB_TOKEN, "agent"), (GITHUB_MERGE_TOKEN, "")]] {
            assert_eq!(
                merge_token(env(entries), GITHUB_TOKEN, GITHUB_MERGE_TOKEN),
                ForgeToken { env_name: GITHUB_TOKEN, value: "agent".into() }
            );
        }
    }

    #[test]
    fn reads_the_named_variable() {
        let token = |value: &str| ForgeToken { env_name: GITLAB_TOKEN, value: value.into() };
        assert_eq!(agent_token(env(&[(GITLAB_TOKEN, "agent")]), GITLAB_TOKEN), token("agent"));
        assert_eq!(agent_token(env(&[]), GITLAB_TOKEN), token(""));
    }

    #[test]
    fn requires_github_token() {
        assert_eq!(validation_error(&[]), "Missing required environment variables: GITHUB_TOKEN");
    }

    #[test]
    fn accepts_distinct_merge_tokens_without_warning() {
        let tokens = [(GITHUB_TOKEN, "a"), (GITHUB_MERGE_TOKEN, "b"), (GITLAB_TOKEN, "c"), (GITLAB_MERGE_TOKEN, "d")];
        assert!(validate_environment(env(&tokens)).unwrap().is_empty());
    }

    #[test]
    fn throws_when_github_merge_token_equals_github_token() {
        let error = validation_error(&[(GITHUB_TOKEN, "same"), (GITHUB_MERGE_TOKEN, "same")]);
        assert!(error.starts_with("GITHUB_MERGE_TOKEN must differ from GITHUB_TOKEN"), "{error}");
    }

    #[test]
    fn throws_when_gitlab_merge_token_equals_gitlab_token() {
        let error = validation_error(&[
            (GITHUB_TOKEN, "a"),
            (GITHUB_MERGE_TOKEN, "b"),
            (GITLAB_TOKEN, "same"),
            (GITLAB_MERGE_TOKEN, "same"),
        ]);
        assert!(error.starts_with("GITLAB_MERGE_TOKEN must differ from GITLAB_TOKEN"), "{error}");
    }

    #[test]
    fn throws_when_a_merge_token_is_set_without_its_agent_token() {
        assert_eq!(
            validation_error(&[(GITHUB_TOKEN, "a"), (GITHUB_MERGE_TOKEN, "b"), (GITLAB_MERGE_TOKEN, "d")]),
            "GITLAB_MERGE_TOKEN is set but GITLAB_TOKEN is not."
        );
    }

    #[test]
    fn warns_once_per_configured_forge_whose_merge_token_is_unset() {
        let github = validate_environment(env(&[(GITHUB_TOKEN, "a")])).unwrap();
        assert_eq!(github.len(), 1);
        assert!(github[0].starts_with("GITHUB_MERGE_TOKEN is not set"));

        let both = validate_environment(env(&[(GITHUB_TOKEN, "a"), (GITLAB_TOKEN, "c")])).unwrap();
        assert_eq!(both.len(), 2);
        assert!(both[1].starts_with("GITLAB_MERGE_TOKEN is not set"));
    }

    #[test]
    fn reads_the_server_configuration_with_defaults_for_unset_and_empty_variables() {
        let config = ServerConfig::from_env(env(&[(GITHUB_TOKEN, "a"), ("CRC_ENV_IMAGE", "")])).unwrap();
        assert_eq!(config.port, 3000);
        assert_eq!(config.env_image, "ghcr.io/joeoc2001/code-remote-control-env:contract-2");
        assert_eq!(config.state_dir, "/data");
        assert_eq!(config.config_path, "/configs/environments.json");
        assert_eq!(config.secrets_path, None);

        let config = ServerConfig::from_env(env(&[(GITHUB_TOKEN, "a"), ("PORT", "80"), ("CRC_STATE_DIR", "/s")]));
        assert_eq!(config.as_ref().unwrap().port, 80);
        assert_eq!(config.unwrap().state_dir, "/s");
        ServerConfig::from_env(env(&[(GITHUB_TOKEN, "a"), ("PORT", "http")])).unwrap_err();
    }

    #[tokio::test]
    async fn validates_a_configuration_before_substituting_its_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("environments.json");
        let secrets_path = dir.path().join("secrets.json");
        std::fs::write(&secrets_path, r#"{"TOKEN":"sk-1"}"#).unwrap();
        let file = |oauth: &str| {
            json!({
                "git": { "email": "e", "username": "u" },
                "oauth": { "accessToken": oauth, "refreshToken": "${secret:GONE}" },
                "configurations": [{ "name": "default" }],
            })
            .to_string()
        };
        let config = ServerConfig::from_env(env(&[
            (GITHUB_TOKEN, "a"),
            ("CRC_CONFIG_PATH", config_path.to_str().unwrap()),
            ("CRC_SECRETS_PATH", secrets_path.to_str().unwrap()),
        ]))
        .unwrap();

        std::fs::write(&config_path, file("${secret:TOKEN}")).unwrap();
        let resolved = config.load_configurations().await.unwrap();
        let crc_protocol::ResolvedAgent::Claude { oauth, .. } = &resolved.configurations[0].agent else {
            panic!("{resolved:?}");
        };
        assert_eq!(oauth.access_token, "sk-1");
        assert_eq!(oauth.refresh_token.as_deref(), Some(""));

        std::fs::write(&config_path, file("")).unwrap();
        let error = config.load_configurations().await.unwrap_err().to_string();
        assert!(error.contains("oauth.accessToken: must not be empty"), "{error}");
    }
}
