mod antigravity;
mod claude;

use crc_protocol::{ResolvedAgent, ResolvedEnvironmentConfig};
use indexmap::{IndexMap, IndexSet};
use serde_json::{Map, Value};

const WORKSPACE_DIR: &str = "/workspace";
const GIT_HYGIENE_HOOK_TIMEOUT_SECONDS: u32 = 1230;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HarnessFile {
    pub path: &'static str,
    pub content: Vec<u8>,
    pub mode: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HarnessSetup {
    pub files: Vec<HarnessFile>,
    pub env: IndexMap<String, String>,
}

pub fn build_harness_setup(config: &ResolvedEnvironmentConfig) -> HarnessSetup {
    match &config.agent {
        ResolvedAgent::Claude { oauth, claude } => claude::build_setup(oauth, claude.as_ref()),
        ResolvedAgent::Antigravity { gemini, antigravity } => antigravity::build_setup(gemini, antigravity.as_ref()),
    }
}

fn hook_command(arguments: &str) -> String {
    format!("/usr/local/bin/crc-agent hook {arguments}")
}

fn json_file(path: &'static str, content: &Value, mode: u32) -> HarnessFile {
    HarnessFile { path, content: content.to_string().into_bytes(), mode }
}

fn record(value: Option<&Value>) -> Map<String, Value> {
    value.and_then(Value::as_object).cloned().unwrap_or_default()
}

fn with_forced_entries(configured: Option<&Value>, forced: &[&str]) -> Value {
    let configured = configured.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str);
    configured.chain(forced.iter().copied()).collect::<IndexSet<_>>().into_iter().collect::<Vec<_>>().into()
}

#[cfg(test)]
mod tests;
