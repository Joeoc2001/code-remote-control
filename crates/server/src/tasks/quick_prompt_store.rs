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
use crate::validation::repo_name_error;

type PromptsByRepo = IndexMap<String, Vec<QuickPrompt>>;

fn repo_key(repo: &RepoRef) -> String {
    format!("{}:{}", repo.repo_source, repo.repo_full_name)
}

fn parse_repo_key(key: &str) -> Option<RepoRef> {
    let (source, name) = key.split_once(':')?;
    let repo = RepoRef { repo_source: serde_json::from_value(source.into()).ok()?, repo_full_name: name.to_string() };
    repo_name_error(&repo).is_none().then_some(repo)
}

pub fn is_complete_config_by_step(value: &Value) -> bool {
    value.as_object().is_some_and(|steps| {
        steps.len() == TASK_STEPS.len()
            && TASK_STEPS.into_iter().all(|step| steps.get(step.into_str()).is_some_and(Value::is_string))
    })
}

fn read_prompt(mut stored: Map<String, Value>, repo: &RepoRef) -> Option<QuickPrompt> {
    stored.retain(|_, value| !value.is_null());
    stored.entry("repoSource").or_insert_with(|| repo.repo_source.into_str().into());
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

#[cfg(test)]
mod tests {
    use crc_protocol::time::parse_iso;
    use crc_protocol::{ConfigByStep, RepoSource};
    use serde_json::json;
    use tempfile::{TempDir, tempdir};

    use super::*;

    fn open(dir: &TempDir) -> QuickPromptStore {
        QuickPromptStore::open(dir.path(), Arc::default()).unwrap()
    }

    fn github(name: &str) -> RepoRef {
        RepoRef { repo_source: RepoSource::Github, repo_full_name: name.into() }
    }

    fn gitlab(name: &str) -> RepoRef {
        RepoRef { repo_source: RepoSource::Gitlab, repo_full_name: name.into() }
    }

    fn config_by_step() -> ConfigByStep {
        ConfigByStep { implement: "big".into(), ..ConfigByStep::from_fn(|_| "default".into()) }
    }

    fn write(dir: &TempDir, contents: &Value) {
        fs::write(dir.path().join("quick-prompts.json"), contents.to_string()).unwrap();
    }

    fn refusal(contents: &str) -> String {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("quick-prompts.json"), contents).unwrap();
        match QuickPromptStore::open(dir.path(), Arc::default()) {
            Ok(_) => panic!("loaded {contents}"),
            Err(err) => err.to_string(),
        }
    }

    #[test]
    fn starts_empty_on_a_fresh_state_directory() {
        let dir = tempdir().unwrap();
        let store = QuickPromptStore::open(&dir.path().join("nested/state"), Arc::default()).unwrap();
        assert!(store.list(&github("owner/repo")).is_empty());
    }

    #[test]
    fn adds_lists_and_removes_quick_prompts_in_insertion_order() {
        let dir = tempdir().unwrap();
        let (store, repo) = (open(&dir), github("owner/repo"));
        let first = store.add(&repo, "Bump dependencies");
        let second = store.add(&repo, "Fix flaky tests");
        assert_eq!(first.text, "Bump dependencies");
        assert_eq!(iso(parse_iso(&first.created_at).unwrap()), first.created_at);
        assert_ne!(first.id, second.id);
        assert_eq!(store.list(&repo), [first.clone(), second.clone()]);

        assert_eq!(store.remove(&first.id), Some(first));
        assert_eq!(store.list(&repo), [second]);
    }

    #[test]
    fn returns_none_when_removing_or_updating_an_unknown_id() {
        let dir = tempdir().unwrap();
        let (store, repo) = (open(&dir), github("owner/repo"));
        let prompt = store.add(&repo, "Bump dependencies");
        assert_eq!(store.remove("missing"), None);
        assert_eq!(store.update("missing", |prompt| prompt.perpetual = true), None);
        assert_eq!(store.get("missing"), None);
        assert_eq!(store.list(&repo), [prompt]);
    }

    #[test]
    fn persists_across_instances_including_removals() {
        let dir = tempdir().unwrap();
        let store = open(&dir);
        let kept = store.add(&github("owner/repo"), "Keep me");
        let removed = store.add(&github("owner/repo"), "Remove me");
        let on_gitlab = store.add(&gitlab("group/sub/repo"), "On GitLab");
        store.remove(&removed.id);

        let reloaded = open(&dir);
        assert_eq!(reloaded.list(&github("owner/repo")), std::slice::from_ref(&kept));
        assert_eq!(reloaded.list(&gitlab("group/sub/repo")), [on_gitlab]);

        store.remove(&kept.id);
        let raw = fs::read_to_string(dir.path().join("quick-prompts.json")).unwrap();
        let saved: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(saved.as_object().unwrap().keys().collect::<Vec<_>>(), ["gitlab:group/sub/repo"]);
    }

    #[test]
    fn isolates_repositories_by_source_and_name() {
        let dir = tempdir().unwrap();
        let store = open(&dir);
        let on_github = store.add(&github("owner/repo"), "GitHub prompt");
        let on_gitlab = store.add(&gitlab("owner/repo"), "GitLab prompt");
        let other = store.add(&github("owner/other"), "Other prompt");

        assert_eq!(store.list(&github("owner/repo")), std::slice::from_ref(&on_github));
        assert_eq!(store.list(&gitlab("owner/repo")), std::slice::from_ref(&on_gitlab));
        assert_eq!(store.list(&github("owner/other")), std::slice::from_ref(&other));
        assert_eq!(store.list_all(), [on_github, on_gitlab, other]);
    }

    #[test]
    fn records_the_repository_and_perpetual_defaults_on_new_quick_prompts_as_typescript_reads_them() {
        let dir = tempdir().unwrap();
        let store = open(&dir);
        let prompt = store.add(&gitlab("group/sub/repo"), "Bump dependencies");
        assert_eq!(store.get(&prompt.id).as_ref(), Some(&prompt));

        let raw = fs::read_to_string(dir.path().join("quick-prompts.json")).unwrap();
        assert!(raw.starts_with("{\n  \"gitlab:group/sub/repo\": [\n    {\n") && raw.ends_with("\n}\n"), "{raw}");
        assert_eq!(
            serde_json::from_str::<Value>(&raw).unwrap(),
            json!({ "gitlab:group/sub/repo": [{
                "id": prompt.id,
                "repoSource": "gitlab",
                "repoFullName": "group/sub/repo",
                "text": "Bump dependencies",
                "createdAt": prompt.created_at,
                "perpetual": false,
                "configByStep": null,
                "reviewRequestIds": [],
                "lastLaunchedAt": null,
                "error": null,
            }] })
        );
    }

    fn make_perpetual(prompt: &mut QuickPrompt) {
        prompt.perpetual = true;
        prompt.config_by_step = Some(config_by_step());
    }

    #[test]
    fn updates_a_quick_prompt_in_place_and_persists_the_perpetual_state_across_a_restart() {
        let dir = tempdir().unwrap();
        let (store, repo) = (open(&dir), github("owner/repo"));
        let first = store.add(&repo, "First");
        let second = store.add(&repo, "Second");
        let expected = QuickPrompt {
            perpetual: true,
            config_by_step: Some(config_by_step()),
            review_request_ids: vec!["12".into()],
            last_launched_at: Some("2026-08-20T12:00:00.000Z".into()),
            error: Some("boom".into()),
            ..first.clone()
        };
        let updated = store.update(&first.id, |prompt| {
            make_perpetual(prompt);
            prompt.review_request_ids = vec!["12".into()];
            prompt.last_launched_at = Some("2026-08-20T12:00:00.000Z".into());
            prompt.error = Some("boom".into());
        });
        assert_eq!(updated.as_ref(), Some(&expected));
        assert_eq!(store.list(&repo), [expected.clone(), second.clone()]);

        let reloaded = open(&dir);
        assert_eq!(reloaded.list(&repo), [expected.clone(), second]);
        assert_eq!(reloaded.get(&first.id), Some(expected));
    }

    #[test]
    fn migrates_quick_prompts_saved_before_perpetual_prompts_existed_and_keeps_them_after_a_restart() {
        let dir = tempdir().unwrap();
        write(
            &dir,
            &json!({
                "github:owner/repo": [{ "id": "legacy-1", "text": "Bump deps", "createdAt": "2026-01-01T00:00:00.000Z" }],
                "gitlab:group/sub/repo": [{ "id": "legacy-2", "text": "On GitLab", "createdAt": "2026-01-02T00:00:00.000Z" }],
            }),
        );
        let store = open(&dir);
        let expected = QuickPrompt {
            id: "legacy-1".into(),
            repo_source: RepoSource::Github,
            repo_full_name: "owner/repo".into(),
            text: "Bump deps".into(),
            created_at: "2026-01-01T00:00:00.000Z".into(),
            perpetual: false,
            config_by_step: None,
            review_request_ids: Vec::new(),
            last_launched_at: None,
            error: None,
        };
        assert_eq!(store.list(&github("owner/repo")), std::slice::from_ref(&expected));
        let on_gitlab = store.get("legacy-2").unwrap();
        assert_eq!((on_gitlab.repo_source, on_gitlab.repo_full_name.as_str()), (RepoSource::Gitlab, "group/sub/repo"));

        store.update("legacy-1", make_perpetual);
        let reloaded = open(&dir);
        assert_eq!(
            reloaded.get("legacy-1"),
            Some(QuickPrompt { perpetual: true, config_by_step: Some(config_by_step()), ..expected })
        );
        assert!(!reloaded.get("legacy-2").unwrap().perpetual);
    }

    #[test]
    fn leaves_no_staging_files_behind() {
        let dir = tempdir().unwrap();
        open(&dir).add(&github("owner/repo"), "Bump dependencies");
        let names: Vec<_> = fs::read_dir(dir.path()).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(names, ["quick-prompts.json"]);
    }

    #[test]
    fn fails_loudly_on_a_malformed_file() {
        assert!(refusal("not json").contains("is not JSON"));
    }

    #[test]
    fn fails_loudly_when_the_file_is_not_an_object() {
        assert!(refusal("[]").contains("expected a JSON object"));
    }

    #[test]
    fn fails_loudly_when_a_repository_entry_is_not_an_array_of_quick_prompts() {
        for stored in [json!([{ "id": 1 }]), json!([null]), json!({})] {
            let refused = refusal(&json!({ "github:owner/repo": stored }).to_string());
            assert!(refused.contains("'github:owner/repo' must be an array of quick-prompts"), "{refused}");
        }
    }

    #[test]
    fn fails_loudly_when_a_migrated_quick_prompt_has_malformed_new_fields() {
        for (field, value) in [
            ("perpetual", json!("yes")),
            ("configByStep", json!({ "implement": "default" })),
            ("reviewRequestIds", json!([12])),
            ("lastLaunchedAt", json!(5)),
            ("error", json!(false)),
            ("repoFullName", json!("owner/elsewhere")),
            ("repoSource", json!("gitlab")),
        ] {
            let mut stored = json!({ "id": "p", "text": "Prompt", "createdAt": "2026-01-01T00:00:00.000Z" });
            stored[field] = value;
            let refused = refusal(&json!({ "github:owner/repo": [stored] }).to_string());
            assert!(refused.contains("'github:owner/repo' must be an array of quick-prompts"), "{field}: {refused}");
        }
    }

    #[test]
    fn fails_loudly_when_a_key_is_not_a_repository() {
        assert!(refusal(r#"{"owner/repo":[]}"#).contains("'owner/repo' is not a repository key"));
    }
}
