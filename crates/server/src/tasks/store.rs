use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, anyhow, bail};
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

pub fn load_state<T: Default>(
    state_dir: &Path,
    file_name: &str,
    kind: &str,
    parse: impl FnOnce(Value) -> Result<T, String>,
) -> anyhow::Result<(PathBuf, T)> {
    fs::create_dir_all(state_dir).with_context(|| format!("Could not create {}", state_dir.display()))?;
    let path = state_dir.join(file_name);
    let Some(raw) = read_if_present(&path)? else { return Ok((path, T::default())) };
    let stored =
        serde_json::from_str(&raw).with_context(|| format!("{kind} store file {} is not JSON", path.display()))?;
    let state = parse(stored).map_err(|err| anyhow!("{kind} store file {} is malformed: {err}", path.display()))?;
    Ok((path, state))
}

pub fn read_items<T>(stored: Value, read: impl Fn(Value) -> Option<T>) -> Option<Vec<T>> {
    let Value::Array(items) = stored else { return None };
    items.into_iter().map(read).collect()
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

#[cfg(test)]
mod tests {
    use crc_protocol::time::parse_iso;
    use crc_protocol::{
        ClosureNotice, PerStep, ReleaseCandidate, ReleaseCandidateLanding, ReleaseCandidateReleasing,
        ReleaseCandidateVerification, ReleaseState, TaskApproval, TaskAttempt, TaskForgeRebase, TaskPhase, TaskRestack,
        TaskStage, TaskStep,
    };
    use serde_json::json;
    use tempfile::{TempDir, tempdir};

    use super::*;
    use crate::testing::fixtures::{NOW, attempt, linked_ref, task};

    fn open(dir: &TempDir) -> TaskStore {
        TaskStore::open(dir.path(), Arc::default()).unwrap()
    }

    fn stored_with(patch: Value) -> Value {
        let mut stored = serde_json::to_value(task()).unwrap();
        stored.as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
        stored
    }

    fn stored_with_attempt(patch: Value) -> Value {
        let mut stored = serde_json::to_value(attempt(TaskStep::Implement)).unwrap();
        stored.as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
        stored_with(json!({ "attempts": [stored] }))
    }

    fn without(mut stored: Value, fields: &[&str]) -> Value {
        for field in fields {
            stored.as_object_mut().unwrap().remove(*field).unwrap();
        }
        stored
    }

    fn load(stored: Value) -> anyhow::Result<Task> {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("tasks.json"), json!([stored]).to_string()).unwrap();
        let store = TaskStore::open(dir.path(), Arc::default())?;
        assert_eq!(store.list().len(), 1);
        Ok(store.get("task-1").unwrap())
    }

    fn reload(saved: Task) -> Task {
        let dir = tempdir().unwrap();
        open(&dir).insert(saved);
        open(&dir).get("task-1").unwrap()
    }

    fn candidate(patch: Value) -> Value {
        let mut candidate = json!({
            "enteredAt": "2026-08-20T11:00:00.000Z", "state": "pending", "verified": null, "landing": null, "releasing": null,
        });
        candidate.as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
        stored_with(json!({ "releaseCandidate": candidate }))
    }

    #[test]
    fn starts_empty_on_a_fresh_state_directory_and_creates_it() {
        let dir = tempdir().unwrap();
        let nested = dir.path().join("nested/state");
        let store = TaskStore::open(&nested, Arc::default()).unwrap();
        assert!(store.list().is_empty());
        assert!(nested.join("task-logs").exists());
    }

    #[test]
    fn persists_tasks_across_instances() {
        let dir = tempdir().unwrap();
        let store = open(&dir);
        store.insert(task());
        assert_eq!(open(&dir).list(), store.list());
        assert_eq!(store.list().len(), 1);
    }

    #[test]
    fn stamps_updated_at_on_save() {
        let dir = tempdir().unwrap();
        let store = open(&dir);
        store.insert(Task { updated_at: "2000-01-01T00:00:00.000Z".into(), ..task() });
        let stamped = store.get("task-1").unwrap().updated_at;
        assert_ne!(stamped, "2000-01-01T00:00:00.000Z");
        assert_eq!(iso(parse_iso(&stamped).unwrap()), stamped);

        store.update("task-1", |task| task.updated_at = "2000-01-01T00:00:00.000Z".into());
        assert_ne!(store.get("task-1").unwrap().updated_at, "2000-01-01T00:00:00.000Z");
    }

    #[test]
    fn leaves_no_staging_files_behind() {
        let dir = tempdir().unwrap();
        open(&dir).insert(task());
        let mut names: Vec<_> = fs::read_dir(dir.path()).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        names.sort();
        assert_eq!(names, ["task-logs", "tasks.json"]);
    }

    #[test]
    fn removes_a_task_together_with_its_captured_logs() {
        let dir = tempdir().unwrap();
        let store = open(&dir);
        store.insert(task());
        store.write_attempt_log("task-1", 0, "some output").unwrap();

        store.remove("task-1");

        assert_eq!(store.get("task-1"), None);
        assert_eq!(store.read_attempt_log("task-1", 0).unwrap(), None);
        assert!(open(&dir).list().is_empty());
    }

    #[test]
    fn round_trips_attempt_logs_and_returns_none_for_missing_ones() {
        let dir = tempdir().unwrap();
        let store = open(&dir);
        store.write_attempt_log("task-1", 2, "line one\nline two\n").unwrap();
        assert_eq!(store.read_attempt_log("task-1", 2).unwrap().as_deref(), Some("line one\nline two\n"));
        assert_eq!(store.read_attempt_log("task-1", 3).unwrap(), None);
        assert_eq!(store.read_attempt_log("other-task", 0).unwrap(), None);
    }

    #[test]
    fn writes_nothing_and_announces_nothing_when_a_change_does_not_apply() {
        let dir = tempdir().unwrap();
        let bus = Arc::new(EventBus::default());
        let mut events = bus.subscribe();
        let store = TaskStore::open(dir.path(), bus).unwrap();
        assert_eq!(store.update("missing", |_| ()), None);
        assert!(!store.update_if("missing", |_| true, |_| ()));
        store.remove("missing");
        assert!(events.try_recv().is_err());
        assert!(!dir.path().join("tasks.json").exists());

        store.insert(task());
        events.try_recv().unwrap();
        assert!(!store.update_if("task-1", |_| false, |task| task.phase = TaskPhase::Failed));
        assert!(events.try_recv().is_err());
        assert_eq!(store.get("task-1").unwrap().phase, TaskPhase::Spawning);
    }

    #[test]
    fn migrates_tasks_saved_before_each_task_field_existed() {
        let created_at = "2026-01-02T03:04:05.000Z";
        let legacy = without(
            stored_with(json!({ "createdAt": created_at })),
            &[
                "completedStages",
                "stageStartedAt",
                "mergedAt",
                "quickPromptId",
                "watchedRepoId",
                "approval",
                "approvalCancelledAt",
                "releaseCandidate",
                "restack",
                "forgeRebase",
            ],
        );
        let expected = Task { created_at: created_at.into(), stage_started_at: created_at.into(), ..task() };
        assert_eq!(load(legacy).unwrap(), expected);
    }

    #[test]
    fn migrates_attempts_saved_before_each_attempt_field_existed() {
        let mut stored = stored_with_attempt(json!({}));
        stored["attempts"][0] = without(
            stored["attempts"][0].take(),
            &["pokeCount", "lastPokedAt", "resumedAt", "isMaterial", "closureNotice"],
        );
        assert_eq!(load(stored).unwrap().attempts, [attempt(TaskStep::Implement)]);
    }

    #[test]
    fn migrates_older_release_candidates_and_restacks() {
        let pending = ReleaseCandidate {
            entered_at: "2026-08-20T11:00:00.000Z".into(),
            state: ReleaseState::Pending,
            verified: None,
            landing: None,
            releasing: None,
        };
        for missing in ["releasing", "state"] {
            let mut stored = candidate(json!({}));
            stored["releaseCandidate"] = without(stored["releaseCandidate"].take(), &[missing]);
            assert_eq!(load(stored).unwrap().release_candidate, Some(pending.clone()), "{missing}");
        }

        let landed = load(candidate(json!({ "landing": { "mainSha": "main-1", "headSha": "head-1" } }))).unwrap();
        assert_eq!(
            landed.release_candidate.unwrap().landing,
            Some(ReleaseCandidateLanding {
                main_sha: "main-1".into(),
                head_sha: "head-1".into(),
                refused_head_sha: None
            })
        );

        let restack = json!({ "excludeBranches": ["feature-12"], "requestedAt": "2026-08-20T09:00:00.000Z" });
        assert!(load(stored_with(json!({ "restack": restack }))).unwrap().restack.unwrap().agent_required);
    }

    fn task_with_every_field_set() -> Task {
        Task {
            quick_prompt_id: Some("prompt-1".into()),
            watched_repo_id: Some("watch-1".into()),
            review_request: Some(linked_ref()),
            approval: Some(TaskApproval {
                approved_at: "2026-08-20T11:00:00.000Z".into(),
                head_sha: "abc123".into(),
                diff_hash: Some("diff-hash-1".into()),
                carries_to: Some("def456".into()),
                rebasing_from: None,
            }),
            approval_cancelled_at: Some("2026-08-20T10:00:00.000Z".into()),
            release_candidate: Some(ReleaseCandidate {
                entered_at: "2026-08-20T11:00:00.000Z".into(),
                state: ReleaseState::AwaitingApproval,
                verified: Some(ReleaseCandidateVerification { head_sha: "head-2".into(), parent_head_sha: None }),
                landing: Some(ReleaseCandidateLanding {
                    main_sha: "main-1".into(),
                    head_sha: "head-2".into(),
                    refused_head_sha: Some("head-1".into()),
                }),
                releasing: Some(ReleaseCandidateReleasing { started_at: "2026-08-20T11:30:00.000Z".into() }),
            }),
            restack: Some(TaskRestack {
                exclude_branches: vec!["feature-12".into()],
                requested_at: "2026-08-20T09:00:00.000Z".into(),
                agent_required: false,
            }),
            forge_rebase: Some(TaskForgeRebase { head_sha: "abc123".into(), requested_at: NOW.into() }),
            attempts_by_step: PerStep { fix_ci: 2, ..PerStep::default() },
            attempts: vec![
                TaskAttempt {
                    poke_count: 3,
                    last_poked_at: Some("2026-08-20T11:00:00.000Z".into()),
                    resumed_at: Some("2026-08-20T10:30:00.000Z".into()),
                    is_material: Some(false),
                    closure_notice: Some(ClosureNotice { closes_work_item: false, sent_at: NOW.into() }),
                    ..attempt(TaskStep::Implement)
                },
                TaskAttempt { is_material: Some(true), ..attempt(TaskStep::FixCi) },
            ],
            completed_stages: vec![TaskStage {
                review_request: linked_ref(),
                started_at: "2026-08-20T08:00:00.000Z".into(),
                merged_at: "2026-08-20T09:00:00.000Z".into(),
                first_attempt_index: 0,
                attempt_count: 1,
            }],
            ..task()
        }
    }

    #[test]
    fn persists_every_optional_field_across_instances() {
        let saved = task_with_every_field_set();
        let reloaded = reload(saved.clone());
        assert_eq!(reloaded, Task { updated_at: reloaded.updated_at.clone(), ..saved });
    }

    fn saved_json(saved: Task) -> Value {
        let dir = tempdir().unwrap();
        open(&dir).insert(saved);
        let raw = fs::read_to_string(dir.path().join("tasks.json")).unwrap();
        assert!(raw.starts_with("[\n  {\n    \"id\": \"task-1\",\n") && raw.ends_with("\n]\n"), "{raw}");
        let mut saved: Value = serde_json::from_str(&raw).unwrap();
        let updated_at = saved[0]["updatedAt"].take();
        let stamp = updated_at.as_str().unwrap();
        assert!(stamp.len() == NOW.len() && stamp.ends_with('Z') && stamp.as_bytes()[19] == b'.', "{stamp}");
        saved[0].take()
    }

    #[test]
    fn saves_the_field_names_and_nulls_the_typescript_server_reads() {
        assert_eq!(
            saved_json(task()),
            json!({
                "id": "task-1",
                "repoFullName": "acme/widgets",
                "repoSource": "github",
                "workItem": {
                    "id": "7",
                    "reference": "#7",
                    "title": "Add widgets",
                    "url": "https://github.com/acme/widgets/issues/7",
                    "body": null,
                    "kind": "issue",
                },
                "sourceText": null,
                "quickPromptId": null,
                "watchedRepoId": null,
                "createdIssueUrl": null,
                "configByStep": {
                    "create_issue": "default",
                    "implement": "default",
                    "fix_ci": "default",
                    "rebase": "default",
                    "review": "default",
                    "address_comments": "default",
                },
                "phase": "spawning",
                "reviewRequest": null,
                "lastReviewedSha": null,
                "lastReviewedDiffHash": null,
                "approval": null,
                "approvalCancelledAt": null,
                "releaseCandidate": null,
                "restack": null,
                "forgeRebase": null,
                "activeContainerId": null,
                "activeStep": null,
                "attemptsByStep": {
                    "create_issue": 0,
                    "implement": 0,
                    "fix_ci": 0,
                    "rebase": 0,
                    "review": 0,
                    "address_comments": 0,
                },
                "attempts": [],
                "completedStages": [],
                "stageStartedAt": "2026-08-20T10:00:00.000Z",
                "mergedAt": null,
                "consecutiveErrors": 0,
                "error": null,
                "createdAt": "2026-08-20T10:00:00.000Z",
                "updatedAt": null,
            })
        );
    }

    #[test]
    fn saves_nested_records_as_the_typescript_server_reads_them() {
        let saved = saved_json(task_with_every_field_set());
        assert_eq!(
            saved["approval"],
            json!({
                "approvedAt": "2026-08-20T11:00:00.000Z",
                "headSha": "abc123",
                "diffHash": "diff-hash-1",
                "carriesTo": "def456",
                "rebasingFrom": null,
            })
        );
        assert_eq!(
            saved["releaseCandidate"],
            json!({
                "enteredAt": "2026-08-20T11:00:00.000Z",
                "state": "awaiting_approval",
                "verified": { "headSha": "head-2", "parentHeadSha": null },
                "landing": { "mainSha": "main-1", "headSha": "head-2", "refusedHeadSha": "head-1" },
                "releasing": { "startedAt": "2026-08-20T11:30:00.000Z" },
            })
        );
        assert_eq!(
            saved["restack"],
            json!({
                "excludeBranches": ["feature-12"], "requestedAt": "2026-08-20T09:00:00.000Z", "agentRequired": false,
            })
        );
        assert_eq!(saved["forgeRebase"], json!({ "headSha": "abc123", "requestedAt": NOW }));
        assert_eq!(
            saved["attempts"][0],
            json!({
                "step": "implement",
                "containerId": "c0ffee0000000000",
                "headShaBefore": null,
                "diffHashBefore": null,
                "startedAt": "2026-08-20T10:00:00.000Z",
                "finishedAt": null,
                "finishedObservation": null,
                "error": null,
                "pokeCount": 3,
                "lastPokedAt": "2026-08-20T11:00:00.000Z",
                "resumedAt": "2026-08-20T10:30:00.000Z",
                "isMaterial": false,
                "closureNotice": { "closesWorkItem": false, "sentAt": NOW },
            })
        );
        assert_eq!(
            saved["completedStages"],
            json!([{
                "reviewRequest": {
                    "id": "12", "url": "https://github.com/acme/widgets/pull/12", "sourceBranch": "feature",
                },
                "startedAt": "2026-08-20T08:00:00.000Z",
                "mergedAt": "2026-08-20T09:00:00.000Z",
                "firstAttemptIndex": 0,
                "attemptCount": 1,
            }])
        );
    }

    #[test]
    fn fails_loudly_on_a_task_with_a_malformed_field() {
        let approved_at = "2026-08-20T11:00:00.000Z";
        let mut malformed = vec![
            stored_with_attempt(json!({ "pokeCount": "3" })),
            stored_with_attempt(json!({ "isMaterial": "true" })),
            stored_with_attempt(json!({ "closureNotice": "yes" })),
            stored_with_attempt(json!({ "closureNotice": { "closesWorkItem": "true", "sentAt": approved_at } })),
            stored_with_attempt(json!({ "closureNotice": { "closesWorkItem": true } })),
            stored_with(json!({ "quickPromptId": 7 })),
            stored_with(json!({ "watchedRepoId": 7 })),
            stored_with(json!({ "completedStages": "nope" })),
            stored_with(json!({ "approvalCancelledAt": 5 })),
            stored_with(json!({ "forgeRebase": { "headSha": "abc123" } })),
            stored_with(json!({ "restack": { "excludeBranches": "feature" } })),
            stored_with(json!({ "restack": {
                "excludeBranches": ["feature-12"], "requestedAt": approved_at, "agentRequired": "yes",
            } })),
            candidate(json!({ "enteredAt": 5 })),
        ];
        let approvals = [
            json!("yes"),
            json!({ "headSha": "abc123", "diffHash": null }),
            json!({ "approvedAt": approved_at, "headSha": 5, "diffHash": null, "carriesTo": null, "rebasingFrom": null }),
            json!({ "approvedAt": approved_at, "headSha": null, "diffHash": null, "carriesTo": "abc123", "rebasingFrom": null }),
            json!({ "approvedAt": approved_at, "headSha": "abc123", "diffHash": null }),
        ];
        malformed.extend(approvals.map(|approval| stored_with(json!({ "approval": approval }))));
        let states = [json!("failed"), json!("paused"), json!(""), json!(5), json!(null)];
        malformed.extend(states.map(|state| candidate(json!({ "state": state }))));
        let landings = [
            json!({ "mainSha": "main-1", "headSha": "head-1", "refusedHeadSha": 5 }),
            json!({ "mainSha": "main-1", "headSha": "head-1", "refusedHeadSha": true }),
            json!({ "mainSha": "main-1", "refusedHeadSha": null }),
            json!({ "headSha": "head-1", "refusedHeadSha": null }),
            json!("main-1"),
        ];
        malformed.extend(landings.map(|landing| candidate(json!({ "landing": landing }))));
        let releasings = [json!({ "startedAt": 5 }), json!({}), json!("2026-08-20T11:30:00.000Z"), json!(true)];
        malformed.extend(releasings.map(|releasing| candidate(json!({ "releasing": releasing }))));

        for stored in malformed {
            let Err(refusal) = load(stored.clone()) else { panic!("loaded {stored}") };
            assert!(refusal.to_string().ends_with("tasks.json is malformed: task task-1 is invalid"), "{refusal}");
        }
    }

    #[test]
    fn fails_loudly_on_a_malformed_tasks_file() {
        for (raw, expected) in [("not json", "is not JSON"), ("{}", "expected a JSON array")] {
            let dir = tempdir().unwrap();
            fs::write(dir.path().join("tasks.json"), raw).unwrap();
            let Err(refusal) = TaskStore::open(dir.path(), Arc::default()) else { panic!("loaded {raw}") };
            assert!(refusal.to_string().contains(expected), "{refusal}");
            assert_eq!(fs::read_to_string(dir.path().join("tasks.json")).unwrap(), raw);
        }
    }
}
