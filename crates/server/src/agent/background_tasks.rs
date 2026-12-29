use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use crc_protocol::metadata::{PendingTask, PendingTaskKind};
use crc_protocol::time::parse_ms;
use indexmap::IndexMap;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use super::text::{is_js_whitespace, js_trim, parse_json, read_optional};

const OUTPUT_FILE_ANNOUNCEMENT: &str = "Output is being written to: ";
const OUTPUT_FILE_EXTENSION: &str = ".output";
const NOTIFICATION_OPEN: &str = "<task-notification>";
const NOTIFICATION_CLOSE: &str = "</task-notification>";
const SESSION_STARTED_AT_FILE: &str = "crc-session-started-at";

#[derive(Clone, Debug, PartialEq)]
pub struct BackgroundTask {
    pub id: String,
    pub kind: PendingTaskKind,
    pub label: String,
    pub command: Option<String>,
    output_file: Option<String>,
    expires_at: Option<i64>,
}

impl BackgroundTask {
    pub fn pending(&self) -> PendingTask {
        PendingTask { id: self.id.clone(), kind: self.kind, label: self.label.clone() }
    }

    fn is_still_running(&self) -> Result<bool> {
        if self.expires_at.is_some_and(|expires_at| chrono::Utc::now().timestamp_millis() >= expires_at) {
            return Ok(false);
        }
        self.output_file.as_deref().map_or(Ok(true), |file| is_held_open_by_any_process(Path::new(file)))
    }
}

#[derive(Deserialize)]
struct Envelope {
    #[serde(rename = "type")]
    kind: Option<RecordType>,
    timestamp: Option<Value>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum RecordType {
    Assistant,
    User,
    Attachment,
    QueueOperation,
    System,
    #[serde(other)]
    Unknown,
}

#[derive(Deserialize)]
struct AssistantRecord {
    message: Message,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UserRecord {
    message: Message,
    tool_use_result: Option<Value>,
}

#[derive(Deserialize)]
struct AttachmentRecord {
    attachment: Map<String, Value>,
}

#[derive(Deserialize)]
struct ContentRecord {
    content: Option<Content>,
}

#[derive(Deserialize)]
struct Message {
    content: Content,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Content {
    Text(String),
    Blocks(Vec<Block>),
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Block {
    Text {
        text: String,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        tool_use_id: String,
        content: Option<ToolResultContent>,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ToolResultContent {
    Text(String),
    Items(Vec<ToolResultItem>),
}

#[derive(Deserialize)]
struct ToolResultItem {
    text: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShellLaunch {
    background_task_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AgentLaunch {
    agent_id: String,
    description: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteLaunch {
    task_id: String,
    description: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MonitorLaunch {
    task_id: String,
    timeout_ms: f64,
    persistent: Option<bool>,
}

struct Notification {
    id: String,
    terminal: bool,
}

fn first_present<'a>(values: impl IntoIterator<Item = Option<&'a str>>) -> Option<String> {
    values.into_iter().flatten().find(|value| !js_trim(value).is_empty()).map(str::to_owned)
}

fn input_text<'a>(input: Option<&'a Value>, key: &str) -> Option<&'a str> {
    input?.get(key)?.as_str()
}

fn launch<T: DeserializeOwned>(result: &Value) -> Result<T> {
    T::deserialize(result).map_err(|error| anyhow!("malformed background task launch: {error}"))
}

fn blocks(message: &Message) -> &[Block] {
    match &message.content {
        Content::Text(_) => &[],
        Content::Blocks(blocks) => blocks,
    }
}

fn named_output_file(text: &str) -> Option<String> {
    text.match_indices(OUTPUT_FILE_ANNOUNCEMENT).find_map(|(at, announcement)| {
        let rest = &text[at + announcement.len()..];
        let word = &rest[..rest.find(is_js_whitespace).unwrap_or(rest.len())];
        word.match_indices(OUTPUT_FILE_EXTENSION).filter(|(at, _)| *at > 0).find_map(|(at, extension)| {
            let end = at + extension.len();
            let continues = word[end..].starts_with(|c: char| c == '_' || c.is_ascii_alphanumeric());
            (!continues).then(|| word[..end].to_owned())
        })
    })
}

fn launched_output_file(message: &Message) -> Option<String> {
    blocks(message).iter().find_map(|block| match block {
        Block::ToolResult { content: Some(ToolResultContent::Text(text)), .. } => named_output_file(text),
        Block::ToolResult { content: Some(ToolResultContent::Items(items)), .. } => {
            items.iter().filter_map(|item| item.text.as_deref()).find_map(named_output_file)
        }
        Block::ToolResult { content: None, .. } | Block::ToolUse { .. } | Block::Text { .. } | Block::Unknown => None,
    })
}

fn launching_input<'a>(message: &Message, tool_inputs: &'a HashMap<String, Value>) -> Option<&'a Value> {
    blocks(message).iter().find_map(|block| match block {
        Block::ToolResult { tool_use_id, .. } => tool_inputs.get(tool_use_id),
        Block::ToolUse { .. } | Block::Text { .. } | Block::Unknown => None,
    })
}

fn launched_tasks(
    record: &UserRecord,
    launched_at: Option<&str>,
    tool_inputs: &HashMap<String, Value>,
) -> Result<Vec<BackgroundTask>> {
    let Some(result) = record.tool_use_result.as_ref().filter(|result| result.is_object()) else {
        return Ok(Vec::new());
    };
    let input = launching_input(&record.message, tool_inputs);
    let description = input_text(input, "description");
    let command = first_present([input_text(input, "command")]);
    let has = |key: &str| result.get(key).is_some_and(|value| !value.is_null());
    let status = result.get("status").and_then(Value::as_str);

    let mut tasks = Vec::new();
    if has("backgroundTaskId") {
        let ShellLaunch { background_task_id: id } = launch(result)?;
        tasks.push(BackgroundTask {
            label: first_present([description, command.as_deref()]).unwrap_or_else(|| id.clone()),
            id,
            kind: PendingTaskKind::Shell,
            command: command.clone(),
            output_file: launched_output_file(&record.message),
            expires_at: None,
        });
    }
    if status == Some("async_launched") && (has("agentId") || !has("taskId")) {
        let AgentLaunch { agent_id: id, description: launched } = launch(result)?;
        tasks.push(BackgroundTask {
            label: first_present([description, launched.as_deref()]).unwrap_or_else(|| id.clone()),
            id,
            kind: PendingTaskKind::Agent,
            command: None,
            output_file: None,
            expires_at: None,
        });
    }
    if status == Some("remote_launched") {
        let RemoteLaunch { task_id: id, description: launched } = launch(result)?;
        tasks.push(BackgroundTask {
            label: first_present([description, launched.as_deref()]).unwrap_or_else(|| id.clone()),
            id,
            kind: PendingTaskKind::Remote,
            command: None,
            output_file: None,
            expires_at: None,
        });
    }
    if has("taskId") && has("timeoutMs") && result.get("status").is_none() {
        let monitor: MonitorLaunch = launch(result)?;
        tasks.push(BackgroundTask {
            label: first_present([description, command.as_deref()]).unwrap_or_else(|| monitor.task_id.clone()),
            expires_at: monitor_expires_at(&monitor, launched_at)?,
            id: monitor.task_id,
            kind: PendingTaskKind::Monitor,
            command,
            output_file: None,
        });
    }
    Ok(tasks)
}

fn monitor_expires_at(monitor: &MonitorLaunch, launched_at: Option<&str>) -> Result<Option<i64>> {
    if monitor.persistent == Some(true) {
        return Ok(None);
    }
    launched_at
        .map(|at| {
            let launched = parse_ms(at).map_err(|_| anyhow!("invalid monitor launch timestamp '{at}'"))?;
            Ok(launched + monitor.timeout_ms as i64)
        })
        .transpose()
}

fn stopped_task_id<'a>(name: &str, input: &'a Value) -> Option<&'a str> {
    if name != "TaskStop" {
        return None;
    }
    input_text(Some(input), "task_id").or_else(|| input_text(Some(input), "shell_id"))
}

fn collect_strings<'a>(value: &'a Value, into: &mut Vec<&'a str>) {
    match value {
        Value::String(text) => into.push(text),
        Value::Array(items) => items.iter().for_each(|item| collect_strings(item, into)),
        Value::Object(fields) => fields.values().for_each(|field| collect_strings(field, into)),
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

fn message_texts(message: &Message) -> Vec<&str> {
    match &message.content {
        Content::Text(text) => vec![text],
        Content::Blocks(blocks) => blocks
            .iter()
            .filter_map(|block| match block {
                Block::Text { text } => Some(text.as_str()),
                Block::ToolUse { .. } | Block::ToolResult { .. } | Block::Unknown => None,
            })
            .collect(),
    }
}

fn tagged<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    text.match_indices(open).find_map(|(at, _)| {
        let rest = &text[at + open.len()..];
        let value = &rest[..rest.find('<')?];
        (!value.is_empty() && rest[value.len()..].starts_with(close)).then_some(value)
    })
}

fn notifications(text: &str) -> Vec<Notification> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some((_, opened)) = rest.split_once(NOTIFICATION_OPEN) {
        let Some((body, after)) = opened.split_once(NOTIFICATION_CLOSE) else { break };
        if let Some(id) = tagged(body, "<task-id>", "</task-id>") {
            let summary = body.split_once("<event>").map_or(body, |(summary, _)| summary);
            let terminal = tagged(summary, "<status>", "</status>").is_some();
            found.push(Notification { id: js_trim(id).to_owned(), terminal });
        }
        rest = after;
    }
    found
}

fn predates_session(timestamp: Option<&str>, since: Option<i64>) -> Result<bool> {
    let (Some(timestamp), Some(since)) = (timestamp, since) else { return Ok(false) };
    parse_ms(timestamp).map(|at| at < since).map_err(|error| anyhow!(error))
}

#[derive(Default)]
struct PendingTasks {
    pending: IndexMap<String, BackgroundTask>,
    tool_inputs: HashMap<String, Value>,
}

impl PendingTasks {
    fn clear_notified(&mut self, texts: &[&str]) {
        for notification in texts.iter().flat_map(|text| notifications(text)) {
            let ends = self
                .pending
                .get(&notification.id)
                .is_some_and(|task| task.kind != PendingTaskKind::Monitor || notification.terminal);
            if ends {
                self.pending.shift_remove(&notification.id);
            }
        }
    }

    fn follow(&mut self, line: &str, since: Option<i64>) -> Result<()> {
        let Ok(Envelope { kind: Some(kind), timestamp }) = parse_json(line) else { return Ok(()) };
        let record = |error: serde_json::Error| anyhow!("malformed {kind:?} record: {error}");
        let timestamp = match (&timestamp, kind) {
            (_, RecordType::Unknown) => return Ok(()),
            (None, _) => None,
            (Some(Value::String(at)), _) => Some(at.as_str()),
            (Some(other), _) => bail!("malformed {kind:?} record: timestamp is {other}"),
        };
        if predates_session(timestamp, since)? {
            return Ok(());
        }
        let notifies = line.contains(NOTIFICATION_OPEN);

        match kind {
            RecordType::Assistant => {
                let AssistantRecord { message } = parse_json(line).map_err(record)?;
                let Content::Blocks(blocks) = message.content else { return Ok(()) };
                for block in blocks {
                    match block {
                        Block::ToolUse { id, name, input } => {
                            if let Some(stopped) = stopped_task_id(&name, &input) {
                                self.pending.shift_remove(stopped);
                            }
                            self.tool_inputs.insert(id, input);
                        }
                        Block::Text { .. } | Block::ToolResult { .. } | Block::Unknown => {}
                    }
                }
            }
            RecordType::User => {
                let user: UserRecord = parse_json(line).map_err(record)?;
                for task in launched_tasks(&user, timestamp, &self.tool_inputs)? {
                    self.pending.insert(task.id.clone(), task);
                }
                if notifies {
                    self.clear_notified(&message_texts(&user.message));
                }
            }
            RecordType::Attachment if notifies => {
                let AttachmentRecord { attachment } = parse_json(line).map_err(record)?;
                let mut texts = Vec::new();
                attachment.values().for_each(|value| collect_strings(value, &mut texts));
                self.clear_notified(&texts);
            }
            RecordType::QueueOperation | RecordType::System if notifies => {
                let ContentRecord { content } = parse_json(line).map_err(record)?;
                if let Some(Content::Text(text)) = content {
                    self.clear_notified(&[&text]);
                }
            }
            RecordType::Attachment | RecordType::QueueOperation | RecordType::System | RecordType::Unknown => {}
        }
        Ok(())
    }
}

fn pending_background_tasks(transcript: &str, since: Option<i64>) -> Result<Vec<BackgroundTask>> {
    let mut tasks = PendingTasks::default();
    for (index, line) in transcript.split('\n').enumerate() {
        tasks.follow(line, since).with_context(|| format!("transcript line {}", index + 1))?;
    }
    Ok(tasks.pending.into_values().collect())
}

fn read_session_started_at(run_dir: &Path) -> Result<Option<i64>> {
    let path = run_dir.join(SESSION_STARTED_AT_FILE);
    let Some(raw) = read_optional(&path)? else { return Ok(None) };
    let since = js_trim(&raw);
    parse_ms(since).map(Some).map_err(|_| anyhow!("{} does not hold a timestamp: '{since}'", path.display()))
}

fn is_held_open_by_any_process(file: &Path) -> Result<bool> {
    let resolved = std::fs::canonicalize(file).unwrap_or_else(|_| PathBuf::from(file));
    let is_pid = |name: &OsStr| name.as_encoded_bytes().iter().all(u8::is_ascii_digit);
    for process in std::fs::read_dir("/proc").context("could not list /proc")? {
        let process = process.context("could not list /proc")?;
        if !is_pid(&process.file_name()) {
            continue;
        }
        let Ok(descriptors) = std::fs::read_dir(process.path().join("fd")) else { continue };
        let holds = descriptors
            .flatten()
            .filter_map(|descriptor| std::fs::read_link(descriptor.path()).ok())
            .any(|target| target == file || target == resolved);
        if holds {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn read_pending_background_tasks(transcript_path: Option<&str>, run_dir: &Path) -> Result<Vec<BackgroundTask>> {
    let Some(path) = transcript_path.filter(|path| !path.is_empty()) else { return Ok(Vec::new()) };
    let Some(transcript) = read_optional(Path::new(path))? else { return Ok(Vec::new()) };
    let mut running = Vec::new();
    for task in pending_background_tasks(&transcript, read_session_started_at(run_dir)?)? {
        if task.is_still_running()? {
            running.push(task);
        }
    }
    Ok(running)
}

#[cfg(test)]
#[path = "background_tasks_tests.rs"]
mod tests;
