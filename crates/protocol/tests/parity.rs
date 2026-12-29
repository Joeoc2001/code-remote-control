use crc_protocol::prompts::*;
use crc_protocol::*;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

fn cases(kind: &str) -> Vec<Value> {
    let path = format!("{}/../../fixtures/parity/{kind}.jsonl", env!("CARGO_MANIFEST_DIR"));
    let raw = std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{path}: {err}"));
    let cases: Vec<Value> = raw.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert!(!cases.is_empty());
    cases
}

fn read<T: DeserializeOwned>(value: &Value) -> T {
    serde_json::from_value(value.clone()).unwrap_or_else(|err| panic!("{err}: {value}"))
}

fn completed(partial: &Value) -> Task {
    let mut task = json!({
        "id": "task-1", "repoFullName": "acme/widgets", "repoSource": "github", "configByStep": {},
        "attemptsByStep": {}, "attempts": [], "consecutiveErrors": 0, "phase": "spawning",
        "createdAt": "2026-08-20T10:00:00.000Z", "updatedAt": "2026-08-20T10:00:00.000Z",
    });
    for (key, value) in partial.as_object().unwrap() {
        task[key] = value.clone();
    }
    read(&task)
}

fn completed_review_request(partial: &Value) -> RepoReviewRequest {
    let mut item = json!({
        "id": "12", "reference": "#12", "title": "", "url": "", "body": null, "kind": "pull_request", "state": "open",
        "sourceBranch": "feature", "targetBranch": "undefined", "fromFork": false, "headSha": "abc", "ciState": "success",
        "hasConflicts": false, "needsRebase": false, "mergeStateKnown": true, "rebaseInProgress": false,
        "rebaseError": null, "humanApprovedAt": null, "hasUnresolvedComments": false, "hasPlaceholderComment": false,
    });
    for (key, value) in partial.as_object().unwrap() {
        item[key] = value.clone();
    }
    read(&item)
}

fn completed_work_item(partial: &Value) -> RepoWorkItem {
    let mut item = json!({ "id": "7", "title": "", "url": "", "body": null, "kind": "issue" });
    for (key, value) in partial.as_object().unwrap() {
        item[key] = value.clone();
    }
    read(&item)
}

#[test]
fn prompts_match_typescript_word_for_word() {
    for case in cases("prompts") {
        let args = &case["args"];
        let source = || read::<RepoSource>(&args[1]);
        let prompt = match case["name"].as_str().unwrap() {
            "buildIssuePrompt" => build_issue_prompt(&completed_work_item(&args[0])),
            "buildCreateIssuePrompt" => build_create_issue_prompt(args[0].as_str().unwrap(), source()),
            "buildTaskImplementPrompt" => {
                let merged = if args[2].is_null() { Vec::new() } else { read(&args[2]) };
                build_task_implement_prompt(&completed_work_item(&args[0]), source(), &merged)
            }
            "buildClosureNoticePrompt" => build_closure_notice_prompt(
                read(&args[0]),
                args[1]["id"].as_str().unwrap(),
                args[1]["url"].as_str().unwrap(),
                args[2]["reference"].as_str().unwrap(),
                args[3].as_bool().unwrap(),
            ),
            "buildReviewRequestPrompt" => {
                let nits = if args[1] == "threads" { ReviewNitMode::Threads } else { ReviewNitMode::Comment };
                build_review_request_prompt(&completed_review_request(&args[0]), nits)
            }
            "buildReviewCommentsPrompt" => build_review_comments_prompt(&completed_review_request(&args[0])),
            "buildRebasePrompt" => build_rebase_prompt(&completed_review_request(&args[0])),
            "buildRestackPrompt" => {
                build_restack_prompt(&completed_review_request(&args[0]), &read::<Vec<String>>(&args[1]))
            }
            "buildFixCiPrompt" => build_fix_ci_prompt(&completed_review_request(&args[0])),
            "buildStallPokePrompt" => {
                let pending = args[0].as_array().map(|tasks| {
                    tasks
                        .iter()
                        .map(|task| PendingTask {
                            id: String::new(),
                            kind: read(&task["kind"]),
                            label: read(&task["label"]),
                        })
                        .collect::<Vec<_>>()
                });
                build_stall_poke_prompt(pending.as_deref(), args[1].as_i64().unwrap())
            }
            other => panic!("no parity check for {other}"),
        };
        assert_eq!(prompt, case["output"].as_str().unwrap());
    }
}

#[test]
fn release_state_functions_match_typescript() {
    for case in cases("release") {
        let args = &case["args"];
        let tasks: Vec<Task> = match &args[0] {
            Value::Array(tasks) => tasks.iter().map(completed).collect(),
            single => vec![completed(single)],
        };
        let stack: Vec<&Task> = tasks.iter().collect();
        let ids = |tasks: Vec<&Task>| json!(tasks.iter().map(|task| &task.id).collect::<Vec<_>>());
        let output = match case["name"].as_str().unwrap() {
            "releaseCandidateStack" => ids(release_candidate_stack(&tasks, &read(&args[1]))),
            "releaseSlice" => ids(release_slice(&stack)),
            "isPoolTerminal" => json!(is_pool_terminal(&stack)),
            "releaseStateOf" => json!(release_state_of(&tasks[0]).into_str()),
            other => panic!("no parity check for {other}"),
        };
        assert_eq!(output, case["output"], "{case}");
    }
}

fn without_nulls(value: Value) -> Value {
    match value {
        Value::Object(fields) => {
            let set = fields.into_iter().filter(|(_, field)| !field.is_null());
            set.map(|(key, field)| (key, without_nulls(field))).collect()
        }
        Value::Array(items) => items.into_iter().map(without_nulls).collect(),
        scalar => scalar,
    }
}

fn resolved_to_json(config: &ResolvedEnvironmentConfig) -> Value {
    let mut out = json!({ "name": config.name, "agent": config.agent.kind() });
    let mut set = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            out[key] = value;
        }
    };
    set("env", config.env.as_ref().map(|env| json!(env)));
    set("docker", config.docker.as_ref().map(|docker| without_nulls(json!(docker))));
    match &config.agent {
        ResolvedAgent::Claude { oauth, claude } => {
            set("oauth", Some(json!(oauth)));
            set("claude", claude.as_ref().map(|claude| json!(claude)));
        }
        ResolvedAgent::Antigravity { gemini, antigravity } => {
            set(
                "gemini",
                Some(match gemini {
                    ResolvedGeminiAuth::ApiKey(key) => json!({ "api_key": key }),
                    ResolvedGeminiAuth::Oauth(oauth) => json!({ "oauth": oauth }),
                }),
            );
            set("antigravity", antigravity.as_ref().map(|settings| json!(settings)));
        }
    }
    out
}

#[test]
fn configuration_resolution_matches_typescript() {
    for case in cases("config") {
        let file: ConfigFile = read(&case["args"][0]);
        match file.resolve() {
            Ok(resolved) => {
                let configurations: Vec<Value> = resolved.configurations.iter().map(resolved_to_json).collect();
                assert_eq!(json!(configurations), case["output"]["configurations"], "{case}");
            }
            Err(error) => assert_eq!(json!(error), case["error"], "{case}"),
        }
    }
}

#[test]
fn the_configuration_schema_accepts_and_rejects_what_typescript_did() {
    for case in cases("schema") {
        let input = case["input"].clone();
        let file = match case["schema"].as_str().unwrap() {
            "configFile" => input,
            "environmentConfig" => {
                json!({ "git": { "email": "a", "username": "b" }, "configurations": [input] })
            }
            "docker" => json!({ "git": { "email": "a", "username": "b" }, "docker": input, "configurations": [] }),
            other => panic!("no parity check for {other}"),
        };
        let parsed = ConfigFile::parse(file);
        assert_eq!(parsed.is_ok(), case["ok"].as_bool().unwrap(), "{case}: {parsed:?}");
    }
}
