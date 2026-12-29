use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, bail};
use crc_protocol::time::parse_iso;
use crc_protocol::{AppEvent, ConfigByStep, RemovedId, RepoRef, WatchedRepo};
use indexmap::IndexMap;
use parking_lot::Mutex;
use serde_json::Value;
use uuid::Uuid;

use crate::event_bus::EventBus;
use crate::tasks::quick_prompt_store::is_complete_config_by_step;
use crate::tasks::store::{read_if_present, write_state_file};
use crate::validation::repo_name_error;

pub fn repo_of(watch: &WatchedRepo) -> RepoRef {
    RepoRef { repo_source: watch.repo_source, repo_full_name: watch.repo_full_name.clone() }
}

fn read_watch(stored: Value) -> Option<WatchedRepo> {
    if !is_complete_config_by_step(&stored["configByStep"]) {
        return None;
    }
    let watch: WatchedRepo = serde_json::from_value(stored).ok()?;
    let valid = repo_name_error(&watch.repo_full_name, watch.repo_source).is_none()
        && watch.pending_since.values().all(|since| parse_iso(since).is_ok());
    valid.then_some(watch)
}

pub struct WatchedRepoStore {
    watches: Mutex<Vec<WatchedRepo>>,
    path: PathBuf,
    events: Arc<EventBus>,
}

impl WatchedRepoStore {
    pub fn open(state_dir: &Path, events: Arc<EventBus>) -> anyhow::Result<Self> {
        fs::create_dir_all(state_dir).with_context(|| format!("Could not create {}", state_dir.display()))?;
        let path = state_dir.join("watched-repos.json");
        let mut watches: Vec<WatchedRepo> = Vec::new();
        if let Some(raw) = read_if_present(&path)? {
            let parsed: Value = serde_json::from_str(&raw)
                .with_context(|| format!("Watched-repo store file {} is not JSON", path.display()))?;
            let read = match parsed {
                Value::Array(items) => items.into_iter().map(read_watch).collect::<Option<Vec<_>>>(),
                _ => None,
            };
            let Some(read) = read else {
                bail!("Watched-repo store file {} is malformed: expected an array of watched repos", path.display());
            };
            for watch in read {
                if watches.iter().any(|other| repo_of(other) == repo_of(&watch)) {
                    bail!(
                        "Watched-repo store file {} is malformed: {} is watched more than once",
                        path.display(),
                        watch.repo_full_name
                    );
                }
                watches.push(watch);
            }
        }
        Ok(WatchedRepoStore { watches: Mutex::new(watches), path, events })
    }

    pub fn list(&self) -> Vec<WatchedRepo> {
        self.watches.lock().clone()
    }

    pub fn get(&self, id: &str) -> Option<WatchedRepo> {
        self.watches.lock().iter().find(|watch| watch.id == id).cloned()
    }

    pub fn find_by_repo(&self, repo: &RepoRef) -> Option<WatchedRepo> {
        self.watches.lock().iter().find(|watch| repo_of(watch) == *repo).cloned()
    }

    pub fn add(
        &self,
        repo: &RepoRef,
        config_by_step: ConfigByStep,
        seen_review_request_ids: Vec<String>,
        created_at: String,
    ) -> anyhow::Result<WatchedRepo> {
        let mut watches = self.watches.lock();
        if watches.iter().any(|watch| repo_of(watch) == *repo) {
            bail!("{} is already watched", repo.repo_full_name);
        }
        let added = WatchedRepo {
            id: Uuid::new_v4().to_string(),
            repo_source: repo.repo_source,
            repo_full_name: repo.repo_full_name.clone(),
            created_at,
            config_by_step,
            paused: false,
            seen_review_request_ids,
            pending_since: IndexMap::new(),
            last_checked_at: None,
            error: None,
        };
        watches.push(added.clone());
        write_state_file(&self.path, &*watches);
        self.events.emit(AppEvent::WatchedRepoUpdated(added.clone()));
        Ok(added)
    }

    pub fn update(&self, id: &str, change: impl FnOnce(&mut WatchedRepo)) -> Option<WatchedRepo> {
        let mut watches = self.watches.lock();
        let watch = watches.iter_mut().find(|watch| watch.id == id)?;
        change(watch);
        let updated = watch.clone();
        write_state_file(&self.path, &*watches);
        self.events.emit(AppEvent::WatchedRepoUpdated(updated.clone()));
        Some(updated)
    }

    pub fn remove(&self, id: &str) -> bool {
        let mut watches = self.watches.lock();
        let Some(index) = watches.iter().position(|watch| watch.id == id) else { return false };
        watches.remove(index);
        write_state_file(&self.path, &*watches);
        self.events.emit(AppEvent::WatchedRepoRemoved(RemovedId { id: id.to_string() }));
        true
    }
}
