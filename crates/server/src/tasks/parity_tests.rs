use std::sync::Arc;

use async_trait::async_trait;
use crc_protocol::RepoReviewRequest;
use crc_protocol::time::parse_iso;
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{Value, json};

use crate::event_bus::EventBus;
use crate::tasks::config_templates::ConfigTemplateStore;
use crate::tasks::decide::{ForgeFacts, StackContext, StackPosition, TaskDecision, decide};
use crate::tasks::quick_prompt_store::QuickPromptStore;
use crate::tasks::store::TaskStore;
use crate::tasks::watched_repo_store::WatchedRepoStore;
use crate::testing::parity;

struct RecordedFacts {
    tape: Value,
    asked: Mutex<Vec<(&'static str, Value)>>,
}

impl RecordedFacts {
    fn replay(&self, fact: &'static str, args: Value) -> anyhow::Result<Value> {
        let mut asked = self.asked.lock();
        let earlier = asked.iter().filter(|(name, _)| *name == fact).count();
        let recorded = &self.tape[fact][earlier];
        assert_eq!(recorded["args"], args, "asked for {fact} differently: {recorded}");
        asked.push((fact, args));
        match recorded["error"].as_str() {
            Some(error) => Err(anyhow::anyhow!(error.to_string())),
            None => Ok(recorded["value"].clone()),
        }
    }

    fn assert_exhausted(&self, case: &Value) {
        let recorded: usize =
            self.tape.as_object().unwrap().values().map(|calls| calls.as_array().unwrap().len()).sum();
        assert_eq!(self.asked.lock().len(), recorded, "{case}");
    }
}

#[async_trait]
impl ForgeFacts for RecordedFacts {
    async fn diff_hash(&self) -> anyhow::Result<Option<String>> {
        Ok(self.replay("diffHash", json!([]))?.as_str().map(str::to_string))
    }

    async fn main_tip_sha(&self) -> anyhow::Result<String> {
        Ok(self.replay("mainTipSha", json!([]))?.as_str().unwrap().to_string())
    }

    async fn same_tree(&self, sha_a: &str, sha_b: &str) -> anyhow::Result<bool> {
        Ok(self.replay("sameTree", json!([sha_a, sha_b]))?.as_bool().unwrap())
    }

    async fn merges_by_squash(&self) -> anyhow::Result<bool> {
        Ok(self.replay("mergesBySquash", json!([]))?.as_bool().unwrap())
    }
}

fn decision_to_json(decision: &TaskDecision) -> Value {
    match decision {
        TaskDecision::Noop { phase } => json!({ "kind": "noop", "phase": phase }),
        TaskDecision::WaitForParent => json!({ "kind": "noop", "phase": "waiting_release" }),
        TaskDecision::Spawn { step, head_sha_before, diff_hash_before } => json!({
            "kind": "spawn", "step": step, "headShaBefore": head_sha_before, "diffHashBefore": diff_hash_before,
        }),
        TaskDecision::MarkReviewed { head_sha, diff_hash } => {
            json!({ "kind": "mark_reviewed", "headSha": head_sha, "diffHash": diff_hash })
        }
        TaskDecision::ForgeRebase { head_sha } => json!({ "kind": "forge_rebase", "headSha": head_sha }),
        TaskDecision::ForgeRestack { head_sha, onto_sha } => {
            json!({ "kind": "forge_restack", "headSha": head_sha, "ontoSha": onto_sha })
        }
        TaskDecision::Retarget { branch } => json!({ "kind": "retarget", "branch": branch }),
        TaskDecision::RecordApproval { head_sha, diff_hash } => {
            json!({ "kind": "record_approval", "headSha": head_sha, "diffHash": diff_hash })
        }
        TaskDecision::PinApproval { head_sha, diff_hash } => {
            json!({ "kind": "pin_approval", "headSha": head_sha, "diffHash": diff_hash })
        }
        TaskDecision::RevokeApproval => json!({ "kind": "revoke_approval" }),
        TaskDecision::Merge => json!({ "kind": "merge" }),
        TaskDecision::MarkMerged => json!({ "kind": "mark_merged" }),
        TaskDecision::Fail { reason } => json!({ "kind": "fail", "reason": reason }),
    }
}

#[tokio::test]
async fn every_recorded_decision_matches_typescript() {
    for case in parity("decide") {
        let mut stored = case["task"].clone();
        stored["updatedAt"] = json!("");
        let task = serde_json::from_value(stored).unwrap_or_else(|err| panic!("{err}: {case}"));
        let review_request: Option<RepoReviewRequest> = serde_json::from_value(case["reviewRequest"].clone()).unwrap();
        let stack = StackContext {
            position: match case["stack"]["position"].as_str().unwrap() {
                "standalone" => StackPosition::Standalone,
                "bottom" => StackPosition::Bottom,
                "stacked" => StackPosition::Stacked,
                other => panic!("{other}"),
            },
            desired_base: case["stack"]["desiredBase"].as_str().map(str::to_string),
            parent_settled: case["stack"]["parentSettled"].as_bool().unwrap(),
            release_in_progress: case["stack"]["releaseInProgress"].as_bool().unwrap(),
            now: parse_iso(case["now"].as_str().unwrap_or("2026-08-20T12:00:00.000Z")).unwrap(),
        };
        let facts = RecordedFacts { tape: case["facts"].clone(), asked: Mutex::default() };
        match decide(&task, review_request.as_ref(), &stack, &facts).await {
            Ok(decision) => {
                assert_eq!(decision_to_json(&decision), case["decision"], "{case}");
                assert_eq!(decision == TaskDecision::WaitForParent, case["waitsForParent"], "{case}");
                assert_eq!(decision.reached_approval_stage(), case["reachedApproval"], "{case}");
            }
            Err(error) => assert_eq!(json!(error.to_string()), case["error"], "{case}"),
        }
        facts.assert_exhausted(&case);
    }
}

fn loaded<T: Serialize>(opened: anyhow::Result<Vec<T>>) -> Result<Value, String> {
    opened.map(|items| serde_json::to_value(items).unwrap()).map_err(|err| err.to_string())
}

fn assert_same_fields(actual: &Value, expected: &Value, case: &Value) {
    match (actual, expected) {
        (Value::Array(actual), Value::Array(expected)) => {
            assert_eq!(actual.len(), expected.len(), "{case}");
            actual.iter().zip(expected).for_each(|(actual, expected)| assert_same_fields(actual, expected, case));
        }
        (Value::Object(actual), Value::Object(expected)) => {
            for (key, value) in expected {
                let loaded = actual.get(key).unwrap_or_else(|| panic!("lost {key}: {case}"));
                assert_same_fields(loaded, value, case);
            }
        }
        _ => assert_eq!(actual, expected, "{case}"),
    }
}

#[test]
fn every_recorded_state_file_loads_as_typescript_loaded_it() {
    for case in parity("store") {
        let store = case["store"].as_str().unwrap();
        let file = match store {
            "tasks" => "tasks.json",
            "quickPrompts" => "quick-prompts.json",
            "watchedRepos" => "watched-repos.json",
            "configTemplates" => "config-templates.json",
            other => panic!("no parity check for {other}"),
        };
        let dir = tempfile::tempdir().unwrap();
        if let Some(raw) = case["raw"].as_str() {
            std::fs::write(dir.path().join(file), raw).unwrap();
        }
        let events = Arc::new(EventBus::default());
        let opened = match store {
            "tasks" => loaded(TaskStore::open(dir.path(), events).map(|store| store.list())),
            "quickPrompts" => loaded(QuickPromptStore::open(dir.path(), events).map(|store| store.list_all())),
            "watchedRepos" => loaded(WatchedRepoStore::open(dir.path(), events).map(|store| store.list())),
            _ => loaded(ConfigTemplateStore::open(dir.path()).map(|store| store.list())),
        };
        match opened {
            Ok(items) => assert_same_fields(&items, &case["output"], &case),
            Err(error) => assert!(case["error"].is_string(), "refused a file TypeScript loaded: {error}\n{case}"),
        }
    }
}
