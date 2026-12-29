use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow};
use crc_protocol::{ConfigByStep, ConfigTemplate};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::tasks::quick_prompt_store::is_complete_config_by_step;
use crate::tasks::store::{read_if_present, write_state_file};

pub const BUILT_IN_TEMPLATE_PREFIX: &str = "builtin:";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredTemplate {
    id: String,
    name: String,
    config_by_step: ConfigByStep,
}

impl From<StoredTemplate> for ConfigTemplate {
    fn from(StoredTemplate { id, name, config_by_step }: StoredTemplate) -> Self {
        ConfigTemplate { id, name, config_by_step, built_in: false }
    }
}

fn read_template(stored: Value) -> Option<StoredTemplate> {
    is_complete_config_by_step(&stored["configByStep"]).then(|| serde_json::from_value(stored).ok())?
}

pub struct ConfigTemplateStore {
    templates: Mutex<Vec<StoredTemplate>>,
    path: PathBuf,
}

impl ConfigTemplateStore {
    pub fn open(state_dir: &Path) -> anyhow::Result<Self> {
        fs::create_dir_all(state_dir).with_context(|| format!("Could not create {}", state_dir.display()))?;
        let path = state_dir.join("config-templates.json");
        let mut templates = Vec::new();
        if let Some(raw) = read_if_present(&path)? {
            let parsed: Value = serde_json::from_str(&raw)
                .with_context(|| format!("Configuration-template store file {} is not JSON", path.display()))?;
            let read = match parsed {
                Value::Array(items) => items.into_iter().map(read_template).collect::<Option<Vec<_>>>(),
                _ => None,
            };
            templates = read.ok_or_else(|| {
                anyhow!(
                    "Configuration-template store file {} is malformed: expected an array of templates with id, name and a configuration for every step",
                    path.display()
                )
            })?;
        }
        Ok(ConfigTemplateStore { templates: Mutex::new(templates), path })
    }

    pub fn list(&self) -> Vec<ConfigTemplate> {
        self.templates.lock().iter().cloned().map(ConfigTemplate::from).collect()
    }

    pub fn get(&self, id: &str) -> Option<ConfigTemplate> {
        self.templates.lock().iter().find(|template| template.id == id).cloned().map(ConfigTemplate::from)
    }

    pub fn add(&self, name: &str, config_by_step: ConfigByStep) -> ConfigTemplate {
        let stored = StoredTemplate { id: Uuid::new_v4().to_string(), name: name.to_string(), config_by_step };
        let mut templates = self.templates.lock();
        templates.push(stored.clone());
        write_state_file(&self.path, &*templates);
        stored.into()
    }

    pub fn update(&self, id: &str, name: Option<&str>, config_by_step: Option<ConfigByStep>) -> Option<ConfigTemplate> {
        let mut templates = self.templates.lock();
        let template = templates.iter_mut().find(|template| template.id == id)?;
        if let Some(name) = name {
            template.name = name.to_string();
        }
        if let Some(config_by_step) = config_by_step {
            template.config_by_step = config_by_step;
        }
        let updated = template.clone();
        write_state_file(&self.path, &*templates);
        Some(updated.into())
    }

    pub fn remove(&self, id: &str) -> Option<ConfigTemplate> {
        let mut templates = self.templates.lock();
        let index = templates.iter().position(|template| template.id == id)?;
        let removed = templates.remove(index);
        write_state_file(&self.path, &*templates);
        Some(removed.into())
    }
}

pub fn is_built_in_template_id(id: &str) -> bool {
    id.starts_with(BUILT_IN_TEMPLATE_PREFIX)
}

pub fn built_in_templates(config_names: &[String]) -> Vec<ConfigTemplate> {
    config_names
        .iter()
        .map(|name| ConfigTemplate {
            id: format!("{BUILT_IN_TEMPLATE_PREFIX}{name}"),
            name: name.clone(),
            config_by_step: ConfigByStep::from_fn(|_| name.clone()),
            built_in: true,
        })
        .collect()
}

pub fn list_templates(store: &ConfigTemplateStore, config_names: &[String]) -> Vec<ConfigTemplate> {
    let mut templates = built_in_templates(config_names);
    templates.extend(store.list());
    templates
}

pub fn find_template(store: &ConfigTemplateStore, config_names: &[String], id: &str) -> Option<ConfigTemplate> {
    list_templates(store, config_names).into_iter().find(|template| template.id == id)
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tempfile::{TempDir, tempdir};

    use super::*;

    fn open(dir: &TempDir) -> ConfigTemplateStore {
        ConfigTemplateStore::open(dir.path()).unwrap()
    }

    fn split() -> ConfigByStep {
        ConfigByStep { implement: "big".into(), review: "big".into(), ..ConfigByStep::from_fn(|_| "default".into()) }
    }

    #[test]
    fn starts_empty_on_a_fresh_state_directory() {
        let dir = tempdir().unwrap();
        assert!(ConfigTemplateStore::open(&dir.path().join("nested/state")).unwrap().list().is_empty());
    }

    #[test]
    fn adds_updates_and_removes_templates_and_every_change_survives_a_reload() {
        let dir = tempdir().unwrap();
        let store = open(&dir);
        let first = store.add("Split", split());
        let second = store.add("All big", ConfigByStep { create_issue: "big".into(), ..split() });
        assert!(!first.built_in);
        assert_ne!(first.id, second.id);
        assert_eq!(open(&dir).list(), [first.clone(), second.clone()]);

        let rebased = ConfigByStep { rebase: "big".into(), ..split() };
        let renamed = store.update(&first.id, Some("Renamed"), Some(rebased.clone())).unwrap();
        assert_eq!(
            renamed,
            ConfigTemplate {
                id: first.id.clone(),
                name: "Renamed".into(),
                config_by_step: rebased.clone(),
                built_in: false
            }
        );
        assert_eq!(open(&dir).get(&first.id).as_ref(), Some(&renamed));

        assert_eq!(store.remove(&second.id), Some(second));
        assert_eq!(open(&dir).list(), std::slice::from_ref(&renamed));

        assert_eq!(store.update(&first.id, None, None), Some(renamed));
        assert_eq!(store.update("missing", Some("x"), None), None);
        assert_eq!(store.remove("missing"), None);
        assert_eq!(store.get("missing"), None);
        let names: Vec<_> = fs::read_dir(dir.path()).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(names, ["config-templates.json"]);
    }

    #[test]
    fn does_not_persist_the_built_in_flag() {
        let dir = tempdir().unwrap();
        let template = open(&dir).add("Split", split());
        let raw = fs::read_to_string(dir.path().join("config-templates.json")).unwrap();
        assert!(raw.starts_with("[\n  {\n    \"id\": ") && raw.ends_with("\n]\n"), "{raw}");
        assert_eq!(
            serde_json::from_str::<Value>(&raw).unwrap(),
            json!([{
                "id": template.id,
                "name": "Split",
                "configByStep": {
                    "create_issue": "default",
                    "implement": "big",
                    "fix_ci": "default",
                    "rebase": "default",
                    "review": "big",
                    "address_comments": "default",
                },
            }])
        );
    }

    #[test]
    fn refuses_a_malformed_file() {
        let complete = serde_json::to_value(split()).unwrap();
        let mut incomplete = complete.clone();
        incomplete.as_object_mut().unwrap().remove("review");
        let mut excessive = complete.clone();
        excessive["bogus"] = json!("default");
        for contents in [
            json!({}),
            json!([{ "id": "a", "name": "A" }]),
            json!([{ "id": "a", "name": "A", "configByStep": incomplete }]),
            json!([{ "id": "a", "name": "A", "configByStep": excessive }]),
            json!([{ "id": "a", "name": 1, "configByStep": complete }]),
            json!([{ "id": "a", "name": "A", "configByStep": complete, "builtIn": true }]),
        ] {
            assert!(refusal(&contents.to_string()).contains("config-templates.json is malformed"), "{contents}");
        }
        assert!(refusal("not json").contains("is not JSON"));
    }

    fn refusal(contents: &str) -> String {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("config-templates.json"), contents).unwrap();
        match ConfigTemplateStore::open(dir.path()) {
            Ok(_) => panic!("loaded {contents}"),
            Err(err) => err.to_string(),
        }
    }
}
