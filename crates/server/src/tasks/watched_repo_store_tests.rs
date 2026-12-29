use std::sync::Arc;

use crc_protocol::{ConfigByStep, RepoRef, RepoSource, WatchedRepo};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::event_bus::EventBus;
use crate::tasks::watched_repo_store::WatchedRepoStore;
use crate::testing::fixtures::{NOW, repo, task};

fn open(state_dir: &TempDir) -> anyhow::Result<WatchedRepoStore> {
    WatchedRepoStore::open(state_dir.path(), Arc::new(EventBus::default()))
}

fn config() -> ConfigByStep {
    task().config_by_step
}

fn add(store: &WatchedRepoStore, repo: &RepoRef) -> anyhow::Result<WatchedRepo> {
    store.add(repo, config(), vec!["1".into(), "2".into()], NOW.into())
}

fn on_gitlab() -> RepoRef {
    RepoRef { repo_source: RepoSource::Gitlab, ..repo() }
}

#[test]
fn persists_added_updated_and_removed_watches_across_instances() {
    let state_dir = tempfile::tempdir().unwrap();
    let store = open(&state_dir).unwrap();
    let kept = add(&store, &repo()).unwrap();
    let dropped = add(&store, &on_gitlab()).unwrap();
    assert_eq!(
        kept,
        WatchedRepo {
            id: kept.id.clone(),
            repo_source: RepoSource::Github,
            repo_full_name: "acme/widgets".into(),
            created_at: NOW.into(),
            config_by_step: config(),
            paused: false,
            seen_review_request_ids: vec!["1".into(), "2".into()],
            pending_since: IndexMap::new(),
            last_checked_at: None,
            error: None,
        }
    );

    let updated = store.update(&kept.id, |watch| {
        watch.paused = true;
        watch.pending_since = [("3".to_string(), NOW.to_string())].into();
        watch.error = Some("boom".into());
    });
    assert!(updated.as_ref().is_some_and(|watch| watch.paused));
    assert!(store.remove(&dropped.id));

    let reloaded = open(&state_dir).unwrap();
    assert_eq!(reloaded.list(), Vec::from_iter(updated.clone()));
    assert_eq!(reloaded.get(&kept.id), updated);
    assert_eq!(reloaded.find_by_repo(&repo()), updated);
    assert_eq!(reloaded.find_by_repo(&on_gitlab()), None);
}

#[test]
fn refuses_a_second_watch_of_the_same_repository() {
    let state_dir = tempfile::tempdir().unwrap();
    let store = open(&state_dir).unwrap();
    add(&store, &repo()).unwrap();
    assert!(add(&store, &repo()).unwrap_err().to_string().contains("already watched"));
}

#[test]
fn reports_unknown_ids() {
    let state_dir = tempfile::tempdir().unwrap();
    let store = open(&state_dir).unwrap();
    assert_eq!(store.get("nope"), None);
    assert_eq!(store.update("nope", |watch| watch.paused = true), None);
    assert!(!store.remove("nope"));
}

#[test]
fn fails_loudly_on_a_malformed_file() {
    let state_dir = tempfile::tempdir().unwrap();
    let valid = serde_json::to_value(add(&open(&state_dir).unwrap(), &repo()).unwrap()).unwrap();
    let changed = |field: &str, value: Value| {
        let mut watch = valid.clone();
        watch[field] = value;
        watch
    };
    for (label, contents) in [
        ("not an array", json!({})),
        ("an invalid repository", json!([changed("repoFullName", json!("widgets"))])),
        ("an incomplete configuration", json!([changed("configByStep", json!({ "review": "default" }))])),
        ("non-string seen ids", json!([changed("seenReviewRequestIds", json!([1]))])),
        ("an unparseable pending time", json!([changed("pendingSince", json!({ "3": "yesterday-ish" }))])),
        ("a repository watched twice", json!([valid, changed("id", json!("b"))])),
    ] {
        std::fs::write(state_dir.path().join("watched-repos.json"), contents.to_string()).unwrap();
        let error = open(&state_dir).err().unwrap_or_else(|| panic!("{label} was accepted"));
        assert!(error.to_string().contains("is malformed"), "{label}: {error}");
    }
}
