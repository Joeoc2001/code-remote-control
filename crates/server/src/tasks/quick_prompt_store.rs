use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, anyhow, bail};
use chrono::Utc;
use crc_protocol::time::iso;
use crc_protocol::{AppEvent, QuickPrompt, RemovedId, RepoRef, TASK_STEPS};
use indexmap::IndexMap;
use parking_lot::Mutex;
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::event_bus::EventBus;
use crate::tasks::store::{read_if_present, write_state_file};
use crate::validation::parse_repo;

type PromptsByRepo = IndexMap<String, Vec<QuickPrompt>>;

fn repo_key(repo: &RepoRef) -> String {
    format!("{}:{}", repo.repo_source, repo.repo_full_name)
}

fn parse_repo_key(key: &str) -> Option<RepoRef> {
    let (source, name) = key.split_once(':')?;
    parse_repo(Some(source), Some(name)).ok()
}

pub fn is_complete_config_by_step(value: &Value) -> bool {
    value.as_object().is_some_and(|steps| {
        steps.len() == TASK_STEPS.len()
            && TASK_STEPS.into_iter().all(|step| steps.get(step.as_str()).is_some_and(Value::is_string))
    })
}

fn read_prompt(mut stored: Map<String, Value>, repo: &RepoRef) -> Option<QuickPrompt> {
    stored.retain(|_, value| !value.is_null());
    stored.entry("repoSource").or_insert_with(|| repo.repo_source.as_str().into());
    stored.entry("repoFullName").or_insert_with(|| repo.repo_full_name.clone().into());
    if stored.get("configByStep").is_some_and(|config| !is_complete_config_by_step(config)) {
        return None;
    }
    let prompt: QuickPrompt = serde_json::from_value(Value::Object(stored)).ok()?;
    let filed_under_its_repo = prompt.repo_source == repo.repo_source && prompt.repo_full_name == repo.repo_full_name;
    filed_under_its_repo.then_some(prompt)
}

pub struct QuickPromptStore {
    prompts: Mutex<PromptsByRepo>,
    path: PathBuf,
    events: Arc<EventBus>,
}

impl QuickPromptStore {
    pub fn open(state_dir: &Path, events: Arc<EventBus>) -> anyhow::Result<Self> {
        fs::create_dir_all(state_dir).with_context(|| format!("Could not create {}", state_dir.display()))?;
        let path = state_dir.join("quick-prompts.json");
        let mut prompts = PromptsByRepo::new();
        if let Some(raw) = read_if_present(&path)? {
            let Value::Object(parsed) = serde_json::from_str(&raw)
                .with_context(|| format!("Quick-prompt store file {} is not JSON", path.display()))?
            else {
                bail!("Quick-prompt store file {} is malformed: expected a JSON object", path.display());
            };
            for (key, stored) in parsed {
                let repo = parse_repo_key(&key).ok_or_else(|| {
                    anyhow!("Quick-prompt store file {} is malformed: '{key}' is not a repository key", path.display())
                })?;
                let read = match stored {
                    Value::Array(items) => items
                        .into_iter()
                        .map(|item| match item {
                            Value::Object(fields) => read_prompt(fields, &repo),
                            _ => None,
                        })
                        .collect::<Option<Vec<_>>>(),
                    _ => None,
                };
                let read = read.ok_or_else(|| {
                    anyhow!(
                        "Quick-prompt store file {} is malformed: '{key}' must be an array of quick-prompts",
                        path.display()
                    )
                })?;
                prompts.insert(key, read);
            }
        }
        Ok(QuickPromptStore { prompts: Mutex::new(prompts), path, events })
    }

    pub fn list(&self, repo: &RepoRef) -> Vec<QuickPrompt> {
        self.prompts.lock().get(&repo_key(repo)).cloned().unwrap_or_default()
    }

    pub fn list_all(&self) -> Vec<QuickPrompt> {
        self.prompts.lock().values().flatten().cloned().collect()
    }

    pub fn get(&self, id: &str) -> Option<QuickPrompt> {
        self.prompts.lock().values().flatten().find(|prompt| prompt.id == id).cloned()
    }

    pub fn add(&self, repo: &RepoRef, text: &str) -> QuickPrompt {
        let prompt = QuickPrompt {
            id: Uuid::new_v4().to_string(),
            repo_source: repo.repo_source,
            repo_full_name: repo.repo_full_name.clone(),
            text: text.to_string(),
            created_at: iso(Utc::now()),
            perpetual: false,
            config_by_step: None,
            review_request_ids: Vec::new(),
            last_launched_at: None,
            error: None,
        };
        let mut prompts = self.prompts.lock();
        prompts.entry(repo_key(repo)).or_default().push(prompt.clone());
        write_state_file(&self.path, &*prompts);
        self.events.emit(AppEvent::QuickPromptUpdated(prompt.clone()));
        prompt
    }

    pub fn update(&self, id: &str, change: impl FnOnce(&mut QuickPrompt)) -> Option<QuickPrompt> {
        let mut prompts = self.prompts.lock();
        let prompt = prompts.values_mut().flatten().find(|prompt| prompt.id == id)?;
        change(prompt);
        let updated = prompt.clone();
        write_state_file(&self.path, &*prompts);
        self.events.emit(AppEvent::QuickPromptUpdated(updated.clone()));
        Some(updated)
    }

    pub fn remove(&self, id: &str) -> Option<QuickPrompt> {
        let mut prompts = self.prompts.lock();
        let (key, index) = prompts.iter().find_map(|(key, listed)| {
            listed.iter().position(|prompt| prompt.id == id).map(|index| (key.clone(), index))
        })?;
        let listed = prompts.get_mut(&key)?;
        let removed = listed.remove(index);
        if listed.is_empty() {
            prompts.shift_remove(&key);
        }
        write_state_file(&self.path, &*prompts);
        self.events.emit(AppEvent::QuickPromptRemoved(RemovedId { id: id.to_string() }));
        Some(removed)
    }
}
