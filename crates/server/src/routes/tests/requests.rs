use futures_util::FutureExt;

use super::*;
use crate::testing::fakes::Op;
use crate::testing::fixtures::{CONTAINER_ID, active_task};

const LIMIT: usize = 100 * 1024;

fn raw(content_type: Option<&str>, body: impl Into<Body>) -> Request<Body> {
    let mut request = Request::builder().method("POST").uri("/api/quick-prompts");
    if let Some(content_type) = content_type {
        request = request.header(header::CONTENT_TYPE, content_type);
    }
    request.body(body.into()).unwrap()
}

#[tokio::test]
async fn answers_unknown_api_paths_and_methods_with_a_json_404() {
    let api = Api::new([]);
    for (method, path) in [
        ("GET", "/api/"),
        ("GET", "/api/nothing"),
        ("POST", "/api/tasks/task-1/unknown/path"),
        ("GET", "/api/containers/c0ffee0000000000/unknown"),
        ("PUT", "/api/tasks"),
        ("GET", "/api/containers/many/logs/x"),
        ("OPTIONS", "/api/configs"),
    ] {
        api.bare(method, path).await.assert_error(404, "Not found");
    }
}

#[tokio::test]
async fn explains_a_body_it_cannot_read_as_the_request() {
    let api = Api::new([]);
    let json = Some("application/json");
    let valid = r#"{"repoSource":"github","repoFullName":"a/b","text":"x"}"#;
    for (content_type, body, status, error) in [
        (None, valid, 415, "Content-Type"),
        (Some("text/plain"), valid, 415, "Content-Type"),
        (json, "", 400, "EOF"),
        (json, "{", 400, "EOF"),
        (json, "null", 422, "invalid type: null"),
        (json, r#"{"repoSource":"github","text":"x"}"#, 422, "missing field `repoFullName`"),
        (json, r#"{"repoSource":"svn","repoFullName":"a/b","text":"x"}"#, 422, "unknown variant `svn`"),
        (json, r#"{"repoSource":"github","repoFullName":"a/b","text":7}"#, 422, "invalid type: integer `7`"),
    ] {
        let reply = api.request(raw(content_type, body)).await;
        assert_eq!(reply.status, status, "{body}");
        assert!(reply.error().contains(error), "{body}: {}", reply.error());
    }
    let accepted = api.request(raw(Some("application/json; charset=utf-8"), valid)).await;
    assert_eq!(accepted.status, 201);
}

#[tokio::test]
async fn explains_a_query_it_cannot_read_as_the_request() {
    let api = Api::new([]);
    for (query, error) in [
        ("", "missing field `repoSource`"),
        ("repoSource=github", "missing field `repoFullName`"),
        ("repoSource=svn&repoFullName=a/b", "unknown variant `svn`"),
        ("repoSource=github&repoFullName=a/b&repoFullName=c/d", "duplicate field `repoFullName`"),
    ] {
        let reply = api.get(&format!("/api/repo-work-items?{query}")).await;
        assert_eq!(reply.status, 400, "{query}");
        assert!(reply.error().contains(error), "{query}: {}", reply.error());
    }
}

#[tokio::test]
async fn accepts_json_bodies_up_to_the_limit_and_refuses_larger_ones() {
    let api = Api::new([]);
    let body_of = |length: usize| {
        let empty = json!({ "repoSource": "github", "repoFullName": "a/b", "text": "" }).to_string();
        json!({ "repoSource": "github", "repoFullName": "a/b", "text": "x".repeat(length - empty.len()) }).to_string()
    };
    assert_eq!(body_of(LIMIT).len(), LIMIT);
    assert_eq!(api.request(raw(Some("application/json"), body_of(LIMIT))).await.status, 201);
    assert_eq!(api.request(raw(Some("application/json"), body_of(LIMIT + 1))).await.status, 413);
}

#[tokio::test]
async fn finishes_a_request_whose_client_disconnected() {
    let api = Api::new([active_task()]);
    assert!(api.delete("/api/tasks/task-1").now_or_never().is_none());
    assert_eq!(api.task_ids(), ["task-1"]);
    while !api.task_ids().is_empty() {
        tokio::task::yield_now().await;
    }
    assert_eq!(api.harness.read(|world| world.removed.clone()), [CONTAINER_ID]);
}

#[tokio::test]
async fn answers_500_when_a_handler_panics() {
    let api = Api::new([active_task()]);
    api.harness.during(Op::RemoveContainer, |_| panic!("disk full"));
    api.delete("/api/tasks/task-1").await.assert_error(500, "Internal server error");
}
