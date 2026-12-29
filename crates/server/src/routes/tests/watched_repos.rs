use crc_protocol::{AppEvent, WatchedRepo};

use super::*;
use crate::testing::fakes::Op;

const PATH: &str = "/api/watched-repos";

fn watch_body(fields: Value) -> Value {
    merged(json!({ "repoSource": "github", "repoFullName": "acme/widgets" }), fields)
}

fn watching_api() -> Api {
    let api = Api::new([]);
    api.harness.edit(|world| world.snapshot = vec![pull_request(12, "a"), pull_request(13, "b")]);
    api
}

impl Api {
    async fn watch(&self) -> WatchedRepo {
        let created = self.post(PATH, watch_body(json!({ "configName": "default" }))).await;
        assert_eq!(created.status, 201);
        serde_json::from_value(created.json()).unwrap()
    }

    fn watches(&self) -> Vec<WatchedRepo> {
        self.harness.deps.watched_repos.list()
    }
}

#[tokio::test]
async fn creates_a_watch_that_has_already_seen_the_prs_mrs_open_at_that_moment() {
    let api = watching_api();
    let body = watch_body(json!({ "configName": "default", "configByStep": { "review": "big" } }));
    let created = api.post(PATH, body).await;
    created.assert(
        201,
        json!({
            "id": created.json()["id"],
            "repoSource": "github",
            "repoFullName": "acme/widgets",
            "createdAt": fixtures::NOW,
            "configByStep": all_steps("default", &[(TaskStep::Review, "big")]),
            "paused": false,
            "seenReviewRequestIds": ["12", "13"],
            "pendingSince": {},
            "lastCheckedAt": null,
            "error": null,
        }),
    );
    assert_eq!(api.harness.events(), [AppEvent::WatchedRepoUpdated(api.watches().remove(0))]);
    api.get(PATH).await.assert(200, json!([created.json()]));
}

#[tokio::test]
async fn accepts_a_template() {
    let created = watching_api().post(PATH, watch_body(json!({ "templateId": "builtin:big" }))).await;
    assert_eq!(created.json()["configByStep"], json!(all_steps("big", &[])));
}

async fn assert_rejected(body: Value, error: &str) {
    let api = watching_api();
    api.post(PATH, body).await.assert_error(400, error);
    assert!(api.watches().is_empty());
}

#[tokio::test]
async fn rejects_an_invalid_repository() {
    let body = watch_body(json!({ "repoFullName": "widgets", "configName": "default" }));
    assert_rejected(body, "GitHub repoFullName must be in owner/repo format").await;
}

#[tokio::test]
async fn rejects_an_unknown_source() {
    let body = watch_body(json!({ "repoSource": "svn", "configName": "default" }));
    assert_rejected(body, "repoSource must be 'github' or 'gitlab'").await;
}

#[tokio::test]
async fn rejects_no_configuration() {
    assert_rejected(watch_body(json!({})), "Provide exactly one of templateId or configName").await;
}

#[tokio::test]
async fn rejects_an_unknown_configuration() {
    assert_rejected(watch_body(json!({ "configName": "retired" })), "Configuration 'retired' not found").await;
}

#[tokio::test]
async fn creates_nothing_when_the_open_prs_mrs_cannot_be_listed() {
    let api = watching_api();
    api.harness.fail(Op::ListReviewRequests, "rate limited");
    api.post(PATH, watch_body(json!({ "configName": "default" })))
        .await
        .assert_error(502, "Could not list the open PRs/MRs of acme/widgets: rate limited");
    assert!(api.watches().is_empty());
}

#[tokio::test]
async fn allows_one_watch_per_repository_even_for_simultaneous_requests() {
    let api = watching_api();
    api.harness.during(Op::ListReviewRequests, |deps| {
        deps.watched_repos.add(&fixtures::repo(), all_steps("big", &[]), Vec::new(), deps.now_iso()).unwrap();
    });
    for _ in 0..2 {
        api.post(PATH, watch_body(json!({ "configName": "default" })))
            .await
            .assert_error(409, "acme/widgets is already watched");
    }
    assert_eq!(api.watches().len(), 1);
}

#[tokio::test]
async fn updates_the_pause_flag_and_the_configuration_clearing_a_recorded_error() {
    let api = watching_api();
    let path = format!("{PATH}/{}", api.watch().await.id);
    let id = &path[PATH.len() + 1..];
    api.harness.deps.watched_repos.update(id, |watch| watch.error = Some("boom".into()));

    let paused = api.patch(&path, json!({ "paused": true })).await;
    assert_eq!(paused.status, 200);
    let paused = paused.json();
    assert_eq!((&paused["paused"], &paused["error"]), (&json!(true), &Value::Null));
    assert_eq!(paused["configByStep"], json!(all_steps("default", &[])));

    let configured = api.patch(&path, json!({ "templateId": "builtin:big" })).await.json();
    assert_eq!(configured["paused"], true);
    assert_eq!(configured["configByStep"], json!(all_steps("big", &[])));
    assert_eq!(configured["seenReviewRequestIds"], json!(["12", "13"]));
    assert_eq!(api.harness.events().last(), Some(&AppEvent::WatchedRepoUpdated(api.harness.watch(id))));
}

#[tokio::test]
async fn rejects_invalid_updates() {
    let api = watching_api();
    let path = format!("{PATH}/{}", api.watch().await.id);
    for (body, error) in [
        (json!({}), "Provide paused, templateId or configName"),
        (json!({ "paused": "yes" }), "paused must be a boolean"),
        (json!({ "paused": null }), "paused must be a boolean"),
        (json!({ "configName": "retired" }), "Configuration 'retired' not found"),
        (json!({ "configByStep": { "review": "big" } }), "Provide exactly one of templateId or configName"),
    ] {
        api.patch(&path, body).await.assert_error(400, error);
    }
    api.patch(&format!("{PATH}/nope"), json!({ "paused": true }))
        .await
        .assert_error(404, "Watched repository not found");
}

#[tokio::test]
async fn keeps_a_pause_that_landed_while_a_configuration_change_was_loading() {
    let api = watching_api();
    let id = api.watch().await.id;
    let paused_id = id.clone();
    api.harness.during(Op::LoadConfigurations, move |deps| {
        deps.watched_repos.update(&paused_id, |watch| watch.paused = true);
    });
    let updated = api.patch(&format!("{PATH}/{id}"), json!({ "configName": "big" })).await.json();
    assert_eq!((&updated["paused"], &updated["configByStep"]), (&json!(true), &json!(all_steps("big", &[]))));
}

#[tokio::test]
async fn removes_a_watch() {
    let api = watching_api();
    let id = api.watch().await.id;
    api.harness.events();
    api.delete(&format!("{PATH}/{id}")).await.assert_no_content();
    assert!(api.watches().is_empty());
    assert_eq!(api.harness.events(), [AppEvent::WatchedRepoRemoved(crc_protocol::RemovedId { id: id.clone() })]);
    api.delete(&format!("{PATH}/{id}")).await.assert_error(404, "Watched repository not found");
}
