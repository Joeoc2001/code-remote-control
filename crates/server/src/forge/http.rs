use std::sync::Arc;
use std::time::Duration;

use anyhow::anyhow;
use chrono::TimeDelta;
use crc_protocol::time::Instant;
use crc_protocol::{Repo, ResolvedConfigFile};
use futures_util::future::BoxFuture;
use parking_lot::Mutex;
use reqwest::header::USER_AGENT;
use reqwest::{RequestBuilder, StatusCode};
use serde::de::DeserializeOwned;

use crate::clock::Clock;

pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
pub const DIFF_TIMEOUT: Duration = Duration::from_secs(60);
pub const MAX_PAGES: usize = 10;
pub const PER_PAGE: usize = 100;

const GENERIC_USER_AGENT: &str = "code-remote-control";
const REPO_CACHE_TTL: TimeDelta = TimeDelta::minutes(5);

pub type LoadConfigurations =
    Arc<dyn Fn() -> BoxFuture<'static, anyhow::Result<Arc<ResolvedConfigFile>>> + Send + Sync>;

#[derive(Clone, PartialEq, Eq)]
pub struct ForgeToken {
    pub env_name: &'static str,
    pub value: String,
}

impl std::fmt::Debug for ForgeToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ForgeToken").field("env_name", &self.env_name).finish_non_exhaustive()
    }
}

#[derive(Clone)]
pub struct ForgeTokens {
    pub agent: ForgeToken,
    pub merge: ForgeToken,
}

pub struct ApiResponse {
    forge: &'static str,
    request: String,
    pub status: StatusCode,
    pub text: String,
}

impl ApiResponse {
    pub fn status_line(&self) -> String {
        format!("{} {}", self.status.as_u16(), self.status.canonical_reason().unwrap_or_default())
    }

    pub fn json<T: DeserializeOwned>(&self) -> anyhow::Result<T> {
        serde_json::from_str(&self.text)
            .map_err(|err| anyhow!("{} API returned an unexpected payload for {}: {err}", self.forge, self.request))
    }
}

pub async fn send(forge: &'static str, request: RequestBuilder, timeout: Duration) -> anyhow::Result<ApiResponse> {
    let (client, request) = request.header(USER_AGENT, GENERIC_USER_AGENT).timeout(timeout).build_split();
    let request = request?;
    let label = format!("{} {}", request.method(), request.url());
    let exchange = async {
        let response = client.execute(request).await?;
        let status = response.status();
        anyhow::Ok((status, response.text().await?))
    };
    match exchange.await {
        Ok((status, text)) => Ok(ApiResponse { forge, request: label, status, text }),
        Err(err) => Err(anyhow!("{forge} API request {label} failed: {err:#}")),
    }
}

pub struct Pages<T> {
    pub items: Vec<T>,
    pub truncated: bool,
}

pub async fn collect_pages<T, F>(fetch_page: impl Fn(usize) -> F) -> anyhow::Result<Pages<T>>
where
    F: Future<Output = anyhow::Result<Vec<T>>>,
{
    let mut items = Vec::new();
    for page in 1..=MAX_PAGES {
        let batch = fetch_page(page).await?;
        let is_last = batch.len() < PER_PAGE;
        items.extend(batch);
        if is_last {
            return Ok(Pages { items, truncated: false });
        }
    }
    Ok(Pages { items, truncated: true })
}

pub fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|value| !value.is_empty())
}

pub fn encode_uri_component(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' => char::from(byte).to_string(),
            b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')' => char::from(byte).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

pub struct RepoCache {
    clock: Arc<dyn Clock>,
    fetched: Mutex<Option<(Instant, Vec<Repo>)>>,
}

impl RepoCache {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        RepoCache { clock, fetched: Mutex::new(None) }
    }

    pub fn fresh(&self) -> Option<Vec<Repo>> {
        let fetched = self.fetched.lock();
        let (fetched_at, repos) = fetched.as_ref()?;
        (self.clock.now() - *fetched_at < REPO_CACHE_TTL).then(|| repos.clone())
    }

    pub fn store(&self, repos: &[Repo]) {
        *self.fetched.lock() = Some((self.clock.now(), repos.to_vec()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_like_encode_uri_component() {
        assert_eq!(encode_uri_component("acme/wid gets"), "acme%2Fwid%20gets");
        assert_eq!(encode_uri_component("100%#é"), "100%25%23%C3%A9");
        assert_eq!(encode_uri_component("aZ09-_.!~*'()"), "aZ09-_.!~*'()");
    }
}
