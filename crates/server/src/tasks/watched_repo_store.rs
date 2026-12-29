use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::bail;
use crc_protocol::time::parse_iso;
use crc_protocol::{AppEvent, ConfigByStep, RemovedId, RepoRef, WatchedRepo};
use indexmap::IndexMap;
use parking_lot::Mutex;
use serde_json::Value;
use uuid::Uuid;

use crate::event_bus::EventBus;
use crate::tasks::quick_prompt_store::is_complete_config_by_step;
use crate::tasks::store::{load_state, read_items, write_state_file};
use crate::validation::repo_name_error;

pub fn repo_of(watch: &WatchedRepo) -> RepoRef {
    RepoRef { repo_source: watch.repo_source, repo_full_name: watch.repo_full_name.clone() }
}

fn read_watch(stored: Value) -> Option<WatchedRepo> {
    if !is_complete_config_by_step(&stored["configByStep"]) {
        return None;
    }
    let watch: WatchedRepo = serde_json::from_value(stored).ok()?;
    let valid = repo_name_error(&repo_of(&watch)).is_none()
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
        let (path, watches) = load_state(state_dir, "watched-repos.json", "Watched-repo", |stored| {
            let watches = read_items(stored, read_watch).ok_or("expected an array of watched repos")?;
            let mut repos = HashSet::new();
            match watches.iter().find(|watch| !repos.insert(repo_of(watch))) {
                Some(repeated) => Err(format!("{} is watched more than once", repeated.repo_full_name)),
                None => Ok(watches),
            }
        })?;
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
