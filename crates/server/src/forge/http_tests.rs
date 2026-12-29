use std::sync::Arc;

use chrono::TimeDelta;
use crc_protocol::time::{Instant, from_ms};
use crc_protocol::{MergeMethod, RepoSource, ResolvedConfigFile};
use futures_util::FutureExt;
use parking_lot::Mutex;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Barrier;

use super::github::GithubForge;
use super::gitlab::GitlabForge;
use super::http::{DIFF_TIMEOUT, ForgeToken, ForgeTokens, LoadConfigurations, REQUEST_TIMEOUT};
use super::stub::{Stub, StubRequest};
use super::{Forge, Forges, HttpForges, RestackTarget, ReviewRequestApproval};
use crate::clock::Clock;
use crate::testing::fakes::config_file;
use crate::testing::parity;

struct ManualClock(Mutex<Instant>);

impl Clock for ManualClock {
    fn now(&self) -> Instant {
        *self.0.lock()
    }
}

fn clock() -> Arc<ManualClock> {
    Arc::new(ManualClock(Mutex::new(from_ms(1_772_366_400_000))))
}

fn http() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

fn load(gitlab_url: &str, merge_method: Option<MergeMethod>) -> LoadConfigurations {
    let config =
        Arc::new(ResolvedConfigFile { gitlab_url: Some(gitlab_url.to_string()), merge_method, ..config_file() });
    Arc::new(move || std::future::ready(Ok(config.clone())).boxed())
}

fn tokens(agent: (&'static str, &str), merge: (&'static str, Option<&str>)) -> ForgeTokens {
    let agent = ForgeToken { env_name: agent.0, value: agent.1.to_string() };
    let merge =
        merge.1.map_or_else(|| agent.clone(), |value| ForgeToken { env_name: merge.0, value: value.to_string() });
    ForgeTokens { agent, merge }
}

fn github(base: &str) -> GithubForge {
    let tokens = tokens(("GITHUB_TOKEN", "gh-agent"), ("GITHUB_MERGE_TOKEN", Some("gh-merge")));
    GithubForge::new(http(), base, tokens, load(base, None), clock())
}

fn gitlab_with(base: &str, agent_token: &str, clock: Arc<ManualClock>) -> GitlabForge {
    let tokens = tokens(("GITLAB_TOKEN", agent_token), ("GITLAB_MERGE_TOKEN", Some("gl-merge")));
    GitlabForge::new(http(), tokens, load(&format!("{base}//"), None), clock)
}

fn gitlab(base: &str) -> GitlabForge {
    gitlab_with(base, "gl-agent", clock())
}

fn seeded(login: &str) -> tokio::sync::OnceCell<String> {
    tokio::sync::OnceCell::new_with(Some(login.to_string()))
}

fn strip_host(url: &str) -> String {
    ["https://api.github.com", "https://gitlab.test"]
        .iter()
        .find_map(|host| url.strip_prefix(host))
        .unwrap_or_else(|| panic!("unexpected host in {url}"))
        .to_string()
}

fn recorded_requests(case: &Value) -> Vec<Value> {
    let exchanges = case["exchanges"].as_array().unwrap();
    exchanges
        .iter()
        .map(|exchange| {
            let request = &exchange["request"];
            json!({
                "method": request["method"],
                "path": strip_host(request["url"].as_str().unwrap()),
                "token": request["token"],
                "body": request["body"],
            })
        })
        .collect()
}

fn as_recorded(request: &StubRequest) -> Value {
    json!({ "method": request.method, "path": request.path, "token": request.token, "body": request.body })
}

fn fill_missing(target: &mut Value, defaults: Value) {
    for (key, value) in defaults.as_object().unwrap() {
        target.as_object_mut().unwrap().entry(key.clone()).or_insert_with(|| value.clone());
    }
}

fn completed_payload(name: &str, text: &str) -> String {
    let Ok(mut payload) = serde_json::from_str::<Value>(text) else { return text.to_string() };
    match name {
        "fetchPullRequest" => {
            if let Some(node) = payload.pointer_mut("/data/repository/pullRequest") {
                fill_missing(node, json!({ "headRefName": "", "baseRefName": "", "isCrossRepository": false }));
            }
        }
        "fetchMergeRequest" if payload.get("detailed_merge_status").is_some() => fill_missing(
            &mut payload,
            json!({ "source_branch": "", "target_branch": "", "source_project_id": 1, "target_project_id": 1 }),
        ),
        _ => return text.to_string(),
    }
    payload.to_string()
}

fn completed_output(name: &str, output: &Value) -> Value {
    let mut output = output.clone();
    if matches!(name, "fetchPullRequest" | "fetchMergeRequest") {
        fill_missing(&mut output, json!({ "sourceBranch": "", "targetBranch": "", "fromFork": false }));
    }
    output
}

fn canonical_error(case: &Value) -> String {
    let mut message = case["error"].as_str().unwrap().to_string();
    for exchange in case["exchanges"].as_array().unwrap() {
        let status = exchange["response"]["status"].as_u64().unwrap() as u16;
        let reason = reqwest::StatusCode::from_u16(status).unwrap().canonical_reason().unwrap();
        message = message.replace(&format!("{status} Error"), &format!("{status} {reason}"));
    }
    message
}

fn approval_json(approval: ReviewRequestApproval) -> Value {
    json!({
        "id": approval.id,
        "reference": approval.reference,
        "headSha": approval.head_sha,
        "fromFork": approval.from_fork,
        "humanApprovedAt": approval.human_approved_at,
    })
}

async fn call(forges: &HttpForges, source: RepoSource, name: &str, args: &Value) -> anyhow::Result<Value> {
    let forge = forges.get(source);
    let arg = |index: usize| args[index].as_str().unwrap();
    Ok(match name {
        "fetchRepos" => json!(forges.list_repos(source).await?.unwrap()),
        "fetchOpenIssues" => json!(forge.list_work_items(arg(0)).await?),
        "fetchOpenPullRequests" => json!(forge.list_review_requests(arg(0)).await?),
        "fetchPullRequestApprovals" | "fetchMergeRequestApprovals" => {
            let ids: Vec<String> = serde_json::from_value(args[1].clone()).unwrap();
            forge.list_approvals(arg(0), &ids).await?.into_iter().map(approval_json).collect()
        }
        "fetchPullRequest" | "fetchMergeRequest" => json!(forge.get_review_request(arg(0), arg(1)).await?),
        "fetchPullRequestClosingReferences" | "fetchMergeRequestClosingReferences" => {
            json!(forge.get_closing_work_item_references(arg(0), arg(1)).await?)
        }
        "fetchPullRequestDiffHash" | "fetchMergeRequestDiffHash" => json!(forge.get_diff_hash(arg(0), arg(1)).await?),
        "rebasePullRequest" | "rebaseMergeRequest" => json!(forge.rebase(arg(0), arg(1)).await?),
        "approvePullRequest" | "approveMergeRequest" => json!(forge.approve(arg(0), arg(1), arg(2)).await?),
        "unapprovePullRequest" | "unapproveMergeRequest" => json!(forge.unapprove(arg(0), arg(1)).await?),
        "mergePullRequest" | "mergeMergeRequest" => json!(forge.merge(arg(0), arg(1)).await?),
        "retargetPullRequest" | "retargetMergeRequest" => json!(forge.retarget(arg(0), arg(1), arg(2)).await?),
        "fetchGitHubDefaultBranch" | "fetchGitLabDefaultBranch" => json!(forge.get_default_branch(arg(0)).await?),
        "fetchGitHubBranchSha" | "fetchGitLabBranchSha" => json!(forge.get_branch_sha(arg(0), arg(1)).await?),
        "haveSameGitHubTree" | "haveSameGitLabTree" => json!(forge.have_same_tree(arg(0), arg(1), arg(2)).await?),
        "restackPullRequestOnto" | "restackMergeRequestOnto" => {
            let target = RestackTarget {
                head_sha: args[2]["headSha"].as_str().unwrap(),
                onto_sha: args[2]["ontoSha"].as_str().unwrap(),
            };
            json!(forge.restack_onto(arg(0), arg(1), target).await?)
        }
        unknown => panic!("no Rust counterpart for {unknown}"),
    })
}

fn runs_requests_concurrently(name: &str) -> bool {
    matches!(
        name,
        "haveSameGitHubTree"
            | "unapprovePullRequest"
            | "unapproveMergeRequest"
            | "fetchMergeRequest"
            | "fetchMergeRequestApprovals"
    )
}

fn fails_among_concurrent_requests(case: &Value) -> bool {
    case.get("error").is_some() && matches!(case["name"].as_str().unwrap(), "haveSameGitHubTree" | "fetchMergeRequest")
}

fn belongs_to_the_other_repo_listing(name: &str, exchange: &Value) -> bool {
    let url = exchange["request"]["url"].as_str().unwrap();
    match name {
        "fetchOpenIssues" => url == "https://api.github.com/graphql",
        "fetchOpenPullRequests" => url.contains("/issues?state=open&"),
        _ => false,
    }
}

async fn replay(client: reqwest::Client, mut case: Value) {
    let name = case["name"].as_str().unwrap().to_string();
    let source: RepoSource = serde_json::from_value(case["provider"].clone()).unwrap();
    case["exchanges"].as_array_mut().unwrap().retain(|exchange| !belongs_to_the_other_repo_listing(&name, exchange));
    let expected_requests = recorded_requests(&case);
    let replies = case["exchanges"].as_array().unwrap().iter().map(|exchange| {
        let response = &exchange["response"];
        let text = completed_payload(&name, response["text"].as_str().unwrap());
        (response["status"].as_u64().unwrap() as u16, text)
    });
    let tape: Mutex<Vec<_>> = Mutex::new(expected_requests.iter().cloned().zip(replies).collect());
    let gate = Arc::new(Barrier::new(if fails_among_concurrent_requests(&case) { expected_requests.len() } else { 1 }));
    let stub = Stub::start(move |request| {
        let mut tape = tape.lock();
        let reply = match tape.iter().position(|(recorded, _)| *recorded == as_recorded(&request)) {
            Some(index) => tape.remove(index).1,
            None => (599, "not on the tape".to_string()),
        };
        let gate = gate.clone();
        async move {
            gate.wait().await;
            reply
        }
        .boxed()
    })
    .await;

    let env = &case["env"];
    let config = &env["config"];
    assert!(source == RepoSource::Github || config["gitlab_url"] == "https://gitlab.test");
    let merge_method: Option<MergeMethod> = serde_json::from_value(config["merge_method"].clone()).unwrap();
    let mut github = GithubForge::new(
        client.clone(),
        &stub.base,
        tokens(
            ("GITHUB_TOKEN", env["githubToken"].as_str().unwrap_or_default()),
            ("GITHUB_MERGE_TOKEN", env["githubMerge"].as_str()),
        ),
        load(&stub.base, merge_method),
        clock(),
    );
    let mut gitlab = GitlabForge::new(
        client,
        tokens(
            ("GITLAB_TOKEN", env["gitlabToken"].as_str().unwrap_or_default()),
            ("GITLAB_MERGE_TOKEN", env["gitlabMerge"].as_str()),
        ),
        load(&stub.base, merge_method),
        clock(),
    );
    let asks = |path: &str, token: &Value| {
        expected_requests.iter().any(|request| request["path"] == path && request["token"] == *token)
    };
    let asks_viewer = expected_requests.iter().any(|request| request["body"]["query"] == "query { viewer { login } }");
    if !asks_viewer {
        github.viewer_login = seeded("crc-bot");
    }
    if !asks("/user", &env["githubMerge"]) {
        github.merge_login = seeded("owner");
    }
    if !asks("/api/v4/user", &env["gitlabToken"]) {
        gitlab.agent_username = seeded("crc-bot");
    }
    if !asks("/api/v4/user", &env["gitlabMerge"]) {
        gitlab.merge_username = seeded("owner");
    }

    let result = call(&HttpForges::new(github, gitlab), source, &name, &case["args"]).await;
    match (result, case.get("error")) {
        (Ok(output), None) => assert_eq!(output, completed_output(&name, &case["output"]), "{name} {}", case["args"]),
        (Err(err), Some(_)) => assert_eq!(err.to_string(), canonical_error(&case), "{name} {}", case["args"]),
        (result, _) => panic!("{name} {} gave {result:?}, recorded {case}", case["args"]),
    }

    let mut made: Vec<Value> = stub.requests().iter().map(as_recorded).collect();
    let mut expected = expected_requests;
    if runs_requests_concurrently(&name) {
        made.sort_by_key(Value::to_string);
        expected.sort_by_key(Value::to_string);
    }
    assert_eq!(made, expected, "{name} {}", case["args"]);
}

#[tokio::test]
async fn replays_every_recorded_typescript_call() {
    let client = http();
    let replays = parity("forge").into_iter().map(|case| replay(client.clone(), case));
    futures_util::future::join_all(replays).await;
}

fn json_reply(value: Value) -> (u16, String) {
    (200, value.to_string())
}

#[tokio::test]
async fn sends_a_generic_user_agent_and_an_explicit_length_for_empty_writes() {
    let stub = Stub::answering(|_| json_reply(json!({}))).await;
    github(&stub.base).rebase("acme/widgets", "12").await.unwrap();
    gitlab(&stub.base).rebase("acme/widgets", "5").await.unwrap();
    github(&stub.base).retarget("acme/widgets", "12", "main").await.unwrap();

    let requests = stub.requests();
    assert_eq!(requests.len(), 3);
    for request in &requests {
        assert_eq!(request.headers["user-agent"], "code-remote-control");
    }
    assert_eq!(requests[0].headers["content-length"], "0");
    assert_eq!(requests[1].headers["content-length"], "0");
    assert_eq!(requests[2].headers["content-type"], "application/json");
}

#[tokio::test]
async fn asks_github_for_the_media_type_each_call_needs() {
    let stub = Stub::answering(|request| match request.path.as_str() {
        "/graphql" => json_reply(json!({ "data": { "viewer": { "login": "crc-bot" }, "repository": null } })),
        _ => json_reply(json!({ "default_branch": "main" })),
    })
    .await;
    let forge = github(&stub.base);
    forge.get_default_branch("acme/widgets").await.unwrap();
    forge.get_diff_hash("acme/widgets", "12").await.unwrap();
    forge.list_review_requests("acme/widgets").await.unwrap_err();
    let accepts: Vec<String> =
        stub.requests().iter().map(|request| request.headers["accept"].to_str().unwrap().to_string()).collect();
    assert_eq!(
        accepts,
        [
            "application/vnd.github.v3+json",
            "application/vnd.github.v3.diff",
            "application/vnd.github.merge-info-preview+json",
            "application/vnd.github.merge-info-preview+json",
        ]
    );
}

async fn stalling_server(response_start: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let mut open = Vec::new();
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut received = [0; 4096];
            assert!(socket.read(&mut received).await.unwrap() > 0);
            socket.write_all(response_start.as_bytes()).await.unwrap();
            open.push(socket);
        }
    });
    base
}

#[tokio::test]
async fn gives_up_on_a_forge_that_never_finishes_answering() {
    for response_start in ["", "HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\n{"] {
        let base = stalling_server(response_start).await;
        let (github, gitlab) = (github(&base), gitlab(&base));
        tokio::time::pause();
        for (expected, call) in [
            (REQUEST_TIMEOUT, github.get_default_branch("acme/widgets")),
            (REQUEST_TIMEOUT, gitlab.get_default_branch("acme/widgets")),
        ] {
            let started = tokio::time::Instant::now();
            let message = call.await.unwrap_err().to_string();
            assert!(message.contains("timed out"), "{message}");
            assert_eq!(started.elapsed().as_secs(), expected.as_secs());
        }
        let started = tokio::time::Instant::now();
        let message = github.get_diff_hash("acme/widgets", "12").await.unwrap_err().to_string();
        assert!(message.starts_with("GitHub API request GET http://127.0.0.1:"), "{message}");
        assert!(message.contains("timed out"), "{message}");
        assert_eq!(started.elapsed().as_secs(), DIFF_TIMEOUT.as_secs());
        tokio::time::resume();
    }
}

#[tokio::test]
async fn rejects_a_payload_of_the_wrong_shape_naming_the_request() {
    let stub = Stub::answering(|_| (200, "<html>".to_string())).await;
    let message = gitlab(&stub.base).get_default_branch("acme/widgets").await.unwrap_err().to_string();
    let expected =
        format!("GitLab API returned an unexpected payload for GET {}/api/v4/projects/acme%2Fwidgets: ", stub.base);
    assert!(message.starts_with(&expected), "{message}");
}

#[tokio::test]
async fn treats_a_diff_github_refuses_to_render_as_changed() {
    let stub = Stub::answering(|_| (406, "too large".to_string())).await;
    assert_eq!(github(&stub.base).get_diff_hash("acme/widgets", "12").await.unwrap(), None);
    let stub = Stub::answering(|_| (500, "boom".to_string())).await;
    assert_eq!(
        github(&stub.base).get_diff_hash("acme/widgets", "12").await.unwrap_err().to_string(),
        "GitHub API error: 500 Internal Server Error: boom"
    );
}

#[tokio::test]
async fn reports_a_graphql_error_even_when_the_partial_data_is_unreadable() {
    let stub = Stub::answering(|_| {
        json_reply(json!({ "data": { "viewer": 3 }, "errors": [{ "message": "one" }, { "message": "two" }] }))
    })
    .await;
    assert_eq!(
        github(&stub.base).list_review_requests("acme/widgets").await.unwrap_err().to_string(),
        "GitHub GraphQL error: one; two"
    );
    let stub = Stub::answering(|_| json_reply(json!({}))).await;
    assert_eq!(
        github(&stub.base).list_review_requests("acme/widgets").await.unwrap_err().to_string(),
        "GitHub GraphQL error: response contained no data"
    );
}

#[tokio::test]
async fn retries_a_failed_identity_lookup_and_keeps_a_successful_one() {
    let outcomes = Mutex::new(vec![200, 200, 500]);
    let stub = Stub::answering(move |request| match request.path.as_str() {
        "/user" => (outcomes.lock().pop().unwrap(), json!({ "login": "owner" }).to_string()),
        _ => json_reply(json!([])),
    })
    .await;
    let forge = github(&stub.base);
    forge.unapprove("acme/widgets", "12").await.unwrap_err();
    forge.unapprove("acme/widgets", "12").await.unwrap();
    forge.unapprove("acme/widgets", "12").await.unwrap();
    assert_eq!(stub.paths().iter().filter(|path| *path == "/user").count(), 2);
}

fn project(name: &str, visibility: &str, default_branch: Value) -> Value {
    json!({
        "path_with_namespace": name,
        "description": null,
        "visibility": visibility,
        "default_branch": default_branch,
    })
}

#[tokio::test]
async fn caches_the_repository_list_for_five_minutes() {
    let stub = Stub::answering(|request| {
        json_reply(if request.path.contains("&page=1&") {
            (0..100).map(|index| project(&format!("acme/{index}"), "public", json!("main"))).collect()
        } else {
            json!([project("acme/empty", "private", Value::Null)])
        })
    })
    .await;
    let clock = clock();
    let forge = gitlab_with(&stub.base, "gl-agent", clock.clone());
    let repos = forge.list_repos().await.unwrap();
    assert_eq!(repos.len(), 101);
    assert!(!repos[0].private);
    assert!(repos[100].private);
    assert_eq!(repos[100].default_branch, None);

    *clock.0.lock() += TimeDelta::seconds(299);
    assert_eq!(forge.list_repos().await.unwrap(), repos);
    assert_eq!(
        stub.paths(),
        [
            "/api/v4/projects?membership=true&per_page=100&page=1&order_by=updated_at",
            "/api/v4/projects?membership=true&per_page=100&page=2&order_by=updated_at",
        ]
    );
    *clock.0.lock() += TimeDelta::seconds(1);
    forge.list_repos().await.unwrap();
    assert_eq!(stub.paths().len(), 4);
}

#[tokio::test]
async fn an_unconfigured_gitlab_lists_nothing_and_asks_nothing() {
    let stub = Stub::answering(|_| json_reply(json!([]))).await;
    let forges = HttpForges::new(github(&stub.base), gitlab_with(&stub.base, "", clock()));
    assert_eq!(forges.list_repos(RepoSource::Gitlab).await.unwrap(), None);
    let gitlab = forges.get(RepoSource::Gitlab);
    assert!(gitlab.list_work_items("acme/widgets").await.unwrap().is_empty());
    assert!(gitlab.list_review_requests("acme/widgets").await.unwrap().is_empty());
    assert!(gitlab.list_approvals("acme/widgets", &["5".into()]).await.unwrap().is_empty());
    assert!(stub.requests().is_empty());
    assert_eq!(forges.list_repos(RepoSource::Github).await.unwrap(), Some(Vec::new()));
}

fn item(id: u64, iid: Option<u64>, url: &str) -> Value {
    let mut item = json!({ "id": id, "title": "Item", "web_url": url, "description": "body" });
    if let Some(iid) = iid {
        item["iid"] = json!(iid);
    }
    item
}

#[tokio::test]
async fn merges_gitlab_issues_with_work_items_and_survives_missing_work_items() {
    let stub = Stub::answering(|request| {
        json_reply(if request.path.contains("/work_items?") {
            json!([item(901, Some(1), "https://gitlab.test/1"), item(902, None, "https://gitlab.test/2")])
        } else {
            json!([item(901, Some(1), "https://gitlab.test/1")])
        })
    })
    .await;
    let items = gitlab(&stub.base).list_work_items("acme/widgets").await.unwrap();
    assert_eq!(
        json!(items),
        json!([
            { "id": "issues:901", "reference": "#1", "title": "Item", "url": "https://gitlab.test/1", "body": "body", "kind": "issue" },
            { "id": "work_items:902", "reference": "902", "title": "Item", "url": "https://gitlab.test/2", "body": "body", "kind": "work_item" },
        ])
    );

    let stub =
        Stub::answering(
            |request| {
                if request.path.contains("/work_items?") { (404, "no".into()) } else { json_reply(json!([])) }
            },
        )
        .await;
    assert!(gitlab(&stub.base).list_work_items("acme/widgets").await.unwrap().is_empty());
    assert_eq!(stub.requests().len(), 2);
}

#[tokio::test]
async fn lists_open_merge_requests_in_order_with_their_details() {
    let stub = Stub::answering(|request| {
        let path = request.path.strip_prefix("/api/v4").unwrap();
        let path = path.strip_prefix("/projects/acme%2Fwidgets/merge_requests").unwrap_or(path);
        if path == "/user" {
            return json_reply(json!({ "username": "crc-bot" }));
        }
        if path.starts_with("?state=opened") {
            return json_reply((1..=25).map(|iid| json!({ "iid": iid })).collect());
        }
        if path.ends_with("/approvals") {
            return json_reply(json!({ "approved_by": [] }));
        }
        if path.contains("/discussions?") {
            let note = json!({ "resolvable": false, "system": false, "body": "@-" });
            return json_reply(json!([{ "notes": [note] }]));
        }
        let iid: u64 = path.trim_start_matches('/').split('?').next().unwrap().parse().unwrap();
        json_reply(json!({
            "iid": iid, "title": "MR", "web_url": "https://gitlab.test/mr", "description": null, "state": "opened",
            "source_branch": "feature", "target_branch": "main", "source_project_id": null, "target_project_id": 5,
            "sha": "abc123", "has_conflicts": false, "head_pipeline": null,
        }))
    })
    .await;
    let listed = gitlab(&stub.base).list_review_requests("acme/widgets").await.unwrap();
    let ids: Vec<String> = listed.iter().map(|review_request| review_request.id.clone()).collect();
    assert_eq!(ids, (1..=25).map(|iid| iid.to_string()).collect::<Vec<_>>());
    assert!(listed.iter().all(|review_request| review_request.from_fork && review_request.has_placeholder_comment));
    let paths = stub.paths();
    assert_eq!(
        paths[0],
        "/api/v4/projects/acme%2Fwidgets/merge_requests?state=opened&with_merge_status_recheck=true&per_page=100&page=1"
    );
    assert_eq!(paths.iter().filter(|path| *path == "/api/v4/user").count(), 1);
    assert_eq!(paths.len(), 2 + 25 * 3);
}

fn file_diff(path: String) -> Value {
    json!({
        "old_path": path, "new_path": path, "a_mode": "100644", "b_mode": "100644",
        "new_file": false, "renamed_file": false, "deleted_file": false, "diff": "@@",
    })
}

#[tokio::test]
async fn hashes_up_to_a_thousand_changed_files_and_treats_more_as_changed() {
    for (last_page, hashed) in [(10, true), (11, false)] {
        let stub = Stub::answering(move |request| {
            let page: usize = request.path.rsplit_once("&page=").unwrap().1.parse().unwrap();
            let files = if page <= last_page { 100 } else { 0 };
            json_reply((0..files).map(|file| file_diff(format!("{page}/{file}"))).collect())
        })
        .await;
        let hash = gitlab(&stub.base).get_diff_hash("acme/widgets", "5").await.unwrap();
        assert_eq!(hash.is_some(), hashed);
        assert_eq!(stub.requests().len(), 11);
    }
}

#[tokio::test]
async fn refuses_to_guess_when_a_listing_outgrows_the_page_limit() {
    let stub = Stub::answering(|request| {
        json_reply(if request.path.contains("/closes_issues?") {
            (0..100).map(|iid| json!({ "iid": iid, "project_id": 5 })).collect()
        } else if request.path.contains("/reviews?") {
            (0..100).map(|id| json!({ "id": id, "state": "COMMENTED", "user": null })).collect()
        } else if request.path == "/graphql" {
            let references = json!({ "pageInfo": { "hasNextPage": true, "endCursor": "next" }, "nodes": [] });
            json!({ "data": { "repository": { "pullRequest": { "closingIssuesReferences": references } } } })
        } else {
            json!({ "login": "owner", "target_project_id": 5 })
        })
    })
    .await;
    let (github, gitlab) = (github(&stub.base), gitlab(&stub.base));
    let error = |result: anyhow::Result<Vec<String>>| result.unwrap_err().to_string();
    assert_eq!(
        error(gitlab.get_closing_work_item_references("acme/widgets", "5").await),
        "GitLab merge request acme/widgets!5 closes more than 1000 issues"
    );
    assert_eq!(
        error(github.get_closing_work_item_references("acme/widgets", "12").await),
        "acme/widgets#12 closes more than 1000 issues"
    );
    assert_eq!(
        github.unapprove("acme/widgets", "12").await.unwrap_err().to_string(),
        "acme/widgets#12 has more than 1000 reviews"
    );
}
