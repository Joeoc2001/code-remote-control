use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, bail};
use chrono::Utc;
use crc_protocol::time::iso;
use crc_protocol::{AppEvent, RemovedId, RepoRef, Task, release_candidate_stack};
use indexmap::{IndexMap, IndexSet};
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::Value;

use crate::event_bus::EventBus;

pub fn read_if_present(path: &Path) -> anyhow::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(raw) => Ok(Some(raw)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err).with_context(|| format!("Could not read {}", path.display())),
    }
}

pub fn write_state_file(path: &Path, contents: &impl Serialize) {
    let staging = PathBuf::from(format!("{}.{}.tmp", path.display(), std::process::id()));
    let json = serde_json::to_string_pretty(contents).expect("state serializes to JSON");
    fs::write(&staging, format!("{json}\n"))
        .and_then(|()| fs::rename(&staging, path))
        .unwrap_or_else(|err| panic!("Could not save {}: {err}", path.display()));
}

fn read_task(stored: Value, path: &Path) -> anyhow::Result<Task> {
    let id = stored["id"].as_str().unwrap_or("without an id").to_string();
    let mut task: Task = serde_json::from_value(stored)
        .with_context(|| format!("Task store file {} is malformed: task {id} is invalid", path.display()))?;
    if task.stage_started_at.is_empty() {
        task.stage_started_at = task.created_at.clone();
    }
    Ok(task)
}

pub struct TaskBook<'a> {
    tasks: &'a mut IndexMap<String, Task>,
    edited: IndexSet<String>,
}

impl TaskBook<'_> {
    pub fn get(&self, id: &str) -> Option<&Task> {
        self.tasks.get(id)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Task> {
        self.tasks.values()
    }

    pub fn edit(&mut self, id: &str) -> Option<&mut Task> {
        let task = self.tasks.get_mut(id)?;
        self.edited.insert(id.to_string());
        Some(task)
    }

    pub fn insert(&mut self, task: Task) {
        self.edited.insert(task.id.clone());
        self.tasks.insert(task.id.clone(), task);
    }

    pub fn stack_ids(&self, repo: &RepoRef) -> Vec<String> {
        release_candidate_stack(self.tasks.values(), repo).into_iter().map(|task| task.id.clone()).collect()
    }
}

pub struct TaskStore {
    tasks: Mutex<IndexMap<String, Task>>,
    tasks_path: PathBuf,
    logs_dir: PathBuf,
    events: Arc<EventBus>,
}

impl TaskStore {
    pub fn open(state_dir: &Path, events: Arc<EventBus>) -> anyhow::Result<Self> {
        let tasks_path = state_dir.join("tasks.json");
        let logs_dir = state_dir.join("task-logs");
        fs::create_dir_all(&logs_dir).with_context(|| format!("Could not create {}", logs_dir.display()))?;

        let mut tasks = IndexMap::new();
        if let Some(raw) = read_if_present(&tasks_path)? {
            let Value::Array(stored) = serde_json::from_str(&raw)
                .with_context(|| format!("Task store file {} is not JSON", tasks_path.display()))?
            else {
                bail!("Task store file {} is malformed: expected a JSON array", tasks_path.display());
            };
            for value in stored {
                let task = read_task(value, &tasks_path)?;
                tasks.insert(task.id.clone(), task);
            }
        }
        Ok(TaskStore { tasks: Mutex::new(tasks), tasks_path, logs_dir, events })
    }

    pub fn list(&self) -> Vec<Task> {
        self.tasks.lock().values().cloned().collect()
    }

    pub fn get(&self, id: &str) -> Option<Task> {
        self.tasks.lock().get(id).cloned()
    }

    pub fn stack(&self, repo: &RepoRef) -> Vec<Task> {
        release_candidate_stack(self.tasks.lock().values(), repo).into_iter().cloned().collect()
    }

    pub fn transact<R>(&self, change: impl FnOnce(&mut TaskBook) -> R) -> R {
        let mut tasks = self.tasks.lock();
        let mut book = TaskBook { tasks: &mut tasks, edited: IndexSet::new() };
        let result = change(&mut book);
        let edited = book.edited;
        if edited.is_empty() {
            return result;
        }
        let updated_at = iso(Utc::now());
        for id in &edited {
            tasks.get_mut(id).expect("an edited task is still stored").updated_at = updated_at.clone();
        }
        self.persist(&tasks);
        for id in &edited {
            self.events.emit(AppEvent::TaskUpdated(Box::new(tasks[id].clone())));
        }
        result
    }

    pub fn update<R>(&self, id: &str, change: impl FnOnce(&mut Task) -> R) -> Option<R> {
        self.transact(|book| book.edit(id).map(change))
    }

    pub fn update_if(
        &self,
        id: &str,
        precondition: impl FnOnce(&Task) -> bool,
        change: impl FnOnce(&mut Task),
    ) -> bool {
        self.transact(|book| {
            let holds = book.get(id).is_some_and(precondition);
            if holds {
                book.edit(id).map(change);
            }
            holds
        })
    }

    pub fn insert(&self, task: Task) {
        self.transact(|book| book.insert(task));
    }

    pub fn remove(&self, id: &str) {
        self.remove_if(id, |_| true);
    }

    pub fn remove_if(&self, id: &str, precondition: impl FnOnce(&Task) -> bool) {
        let mut tasks = self.tasks.lock();
        if !tasks.get(id).is_some_and(precondition) {
            return;
        }
        tasks.shift_remove(id);
        self.persist(&tasks);
        let logs = self.logs_dir.join(id);
        if logs.exists() {
            fs::remove_dir_all(&logs).unwrap_or_else(|err| panic!("Could not remove {}: {err}", logs.display()));
        }
        self.events.emit(AppEvent::TaskRemoved(RemovedId { id: id.to_string() }));
    }

    pub fn write_attempt_log(&self, task_id: &str, attempt_index: usize, content: &str) -> anyhow::Result<()> {
        let dir = self.logs_dir.join(task_id);
        fs::create_dir_all(&dir)?;
        fs::write(dir.join(format!("{attempt_index}.log")), content)?;
        Ok(())
    }

    pub fn read_attempt_log(&self, task_id: &str, attempt_index: usize) -> anyhow::Result<Option<String>> {
        read_if_present(&self.logs_dir.join(task_id).join(format!("{attempt_index}.log")))
    }

    fn persist(&self, tasks: &IndexMap<String, Task>) {
        write_state_file(&self.tasks_path, &tasks.values().collect::<Vec<_>>());
    }
}
