use chrono::TimeDelta;
use crc_protocol::{InstanceState, RepoRef, RepoSource};

use super::*;
use crate::testing::fakes::{Launched, Op};
use crate::testing::fixtures::{CONTAINER_ID, CONTAINER_NAME, active_container, active_task, code_status, container};

const OTHER_ID: &str = "beef00000000";
const TARGET: &str = "/api/containers/c0ffee0000000000";

fn with_container(status: &str) -> Api {
    let api = Api::new([]);
    api.harness.edit(|world| {
        world.containers.insert(CONTAINER_ID.into(), active_container(status));
        world.code_status.insert(CONTAINER_NAME.into(), code_status(None));
        world
            .instance_status
            .insert(CONTAINER_NAME.into(), fixtures::instance_status(InstanceState::Working, Some(fixtures::NOW)));
    });
    api
}

fn launch(fields: Value) -> Value {
    merged(json!({ "configName": "default", "repoSource": "github", "repoFullName": "acme/widgets" }), fields)
}

#[tokio::test]
async fn lists_containers_and_reports_a_docker_failure() {
    let api = with_container("running");
    api.get("/api/containers").await.assert(200, json!([active_container("running")]));

    api.harness.fail(Op::ListContainers, "docker is down");
    api.get("/api/containers").await.assert_error(500, "Failed to list containers");
}

#[tokio::test]
async fn gets_one_container_answering_404_for_missing_ones_and_docker_errors() {
    let api = with_container("exited");
    api.get(TARGET).await.assert(200, json!(active_container("exited")));
    api.get("/api/containers/beef00000000").await.assert_error(404, "Container not found");
    api.harness.fail(Op::GetContainer, "docker is down");
    api.get(TARGET).await.assert_error(404, "Container not found");
}

#[tokio::test]
async fn rejects_invalid_container_ids_on_every_container_route() {
    let api = Api::new([]);
    for id in ["abc", "ABCDEF000000", "not-a-container", "c0ffee00000g"] {
        for suffix in ["", "/logs", "/code-status", "/instance-status"] {
            api.get(&format!("/api/containers/{id}{suffix}")).await.assert_error(400, "Invalid container ID");
        }
        api.delete(&format!("/api/containers/{id}")).await.assert_error(400, "Invalid container ID");
    }
    assert!(api.harness.read(|world| world.removed.is_empty()));
}

#[tokio::test]
async fn creates_a_container_pulling_the_image() {
    let api = Api::new([]);
    let created = api.post("/api/containers", launch(json!({ "initialPrompt": "Hello" }))).await;
    assert_eq!(created.status, 201);
    assert_eq!(created.json()["id"], "abcd000000000000");
    let gitlab = launch(json!({ "configName": "big", "repoSource": "gitlab", "repoFullName": "a/b/c" }));
    assert_eq!(api.post("/api/containers", gitlab).await.status, 201);

    let repo = |repo_source, name: &str| RepoRef { repo_source, repo_full_name: name.into() };
    let expected = [
        Launched {
            config_name: "default".into(),
            repo: repo(RepoSource::Github, "acme/widgets"),
            prompt: Some("Hello".into()),
            pull_image: true,
        },
        Launched { config_name: "big".into(), repo: repo(RepoSource::Gitlab, "a/b/c"), prompt: None, pull_image: true },
    ];
    assert_eq!(api.harness.read(|world| world.launched.clone()), expected);
}

#[tokio::test]
async fn validates_a_container_request() {
    let api = Api::new([]);
    for (fields, error) in [
        (json!({ "repoFullName": "widgets" }), "GitHub repoFullName must be in owner/repo format"),
        (
            json!({ "repoSource": "gitlab", "repoFullName": "widgets" }),
            "GitLab repoFullName must be in namespace/repo format",
        ),
        (json!({ "configName": "nope" }), "Configuration 'nope' not found"),
    ] {
        let reply = api.post("/api/containers", launch(fields.clone())).await;
        assert_eq!((reply.status.as_u16(), reply.error().as_str()), (400, error), "{fields}");
    }
    assert!(api.harness.read(|world| world.launched.is_empty()));
}

#[tokio::test]
async fn reports_a_failed_container_creation() {
    let api = Api::new([]);
    api.harness.fail(Op::CreateContainer, "no space left");
    api.post("/api/containers", launch(json!({}))).await.assert_error(500, "Failed to create container");
    api.harness.fail(Op::LoadConfigurations, "bad config");
    api.post("/api/containers", launch(json!({}))).await.assert_error(500, "Failed to create container");
}

#[tokio::test]
async fn creates_many_containers_after_a_single_image_pull() {
    let api = Api::new([]);
    let reply = api.post("/api/containers/many", launch(json!({ "prompts": ["one", "two"] }))).await;
    assert_eq!(reply.status, 201);
    assert_eq!(reply.json()["containers"].as_array().unwrap().len(), 2);
    assert_eq!(reply.json()["errors"], json!([]));
    api.harness.read(|world| {
        assert_eq!(world.image_pulls, 1);
        let launched: Vec<_> =
            world.launched.iter().map(|made| (made.prompt.as_deref().unwrap(), made.pull_image)).collect();
        assert_eq!(launched, [("one", false), ("two", false)]);
    });
}

#[tokio::test]
async fn reports_the_prompts_that_failed_with_207_and_survives_a_failed_pull() {
    let api = Api::new([]);
    api.harness.edit(|world| {
        world.refused_prompts.insert("two".into(), "name taken".into());
    });
    api.harness.fail(Op::PullLatestImage, "registry unreachable");
    let reply = api.post("/api/containers/many", launch(json!({ "prompts": ["one", "two", "three"] }))).await;
    assert_eq!(reply.status, 207);
    assert_eq!(reply.json()["containers"].as_array().unwrap().len(), 2);
    assert_eq!(reply.json()["errors"], json!([{ "prompt": "two", "error": "name taken" }]));

    api.harness.edit(|world| {
        world.refused_prompts.insert("one".into(), "name taken".into());
    });
    let reply = api.post("/api/containers/many", launch(json!({ "prompts": ["one"] }))).await;
    reply.assert(207, json!({ "containers": [], "errors": [{ "prompt": "one", "error": "name taken" }] }));
}

#[tokio::test]
async fn validates_a_bulk_container_request() {
    let api = Api::new([]);
    let empty = "prompts must contain at least one non-empty string and no empty ones";
    for (fields, error) in [
        (json!({ "prompts": [], "repoFullName": "x" }), "GitHub repoFullName must be in owner/repo format"),
        (json!({ "prompts": [] }), empty),
        (json!({ "prompts": ["one", "  "] }), empty),
        (json!({ "prompts": vec!["one"; 26], "configName": "nope" }), "Cannot create more than 25 containers at once"),
        (json!({ "prompts": ["one"], "configName": "nope" }), "Configuration 'nope' not found"),
    ] {
        let reply = api.post("/api/containers/many", launch(fields.clone())).await;
        assert_eq!((reply.status.as_u16(), reply.error().as_str()), (400, error), "{fields}");
    }
    assert_eq!(api.harness.read(|world| world.image_pulls), 0);
}

#[tokio::test]
async fn removes_one_container() {
    let api = with_container("running");
    api.delete(TARGET).await.assert_no_content();
    assert_eq!(api.harness.read(|world| world.removed.clone()), [CONTAINER_ID]);
    api.harness.fail(Op::RemoveContainer, "docker is down");
    api.delete(TARGET).await.assert_error(500, "Failed to remove container");
}

#[tokio::test]
async fn removes_all_containers_by_default_reporting_failures_with_207() {
    let api = with_container("exited");
    api.harness.edit(|world| {
        world.containers.insert(OTHER_ID.into(), container(OTHER_ID, "crc-other", "running"));
        world.unremovable.insert(CONTAINER_ID.into(), "device busy".into());
    });
    api.delete("/api/containers")
        .await
        .assert(207, json!({ "removed": 1, "errors": [{ "id": CONTAINER_ID, "error": "device busy" }] }));
    api.harness.edit(|world| world.unremovable.clear());
    api.delete("/api/containers?scope=all").await.assert_no_content();
    assert_eq!(api.harness.read(|world| world.removed.clone()), [OTHER_ID, CONTAINER_ID]);
}

#[tokio::test]
async fn removes_only_finished_containers_that_no_task_holds() {
    let api = Api::new([active_task()]);
    let finished = "f1f1f1f1f1f1";
    api.harness.edit(|world| {
        for (id, name, status, state) in [
            (CONTAINER_ID, CONTAINER_NAME, "running", Some(InstanceState::Finished)),
            (finished, "crc-finished", "running", Some(InstanceState::Finished)),
            ("aaaaaaaaaaaa", "crc-working", "running", Some(InstanceState::Working)),
            ("bbbbbbbbbbbb", "crc-stopped", "exited", Some(InstanceState::Finished)),
            ("cccccccccccc", "crc-unreachable", "running", None),
        ] {
            world.containers.insert(id.into(), container(id, name, status));
            if let Some(state) = state {
                world.instance_status.insert(name.into(), fixtures::instance_status(state, None));
            }
        }
    });
    api.delete("/api/containers?scope=finished").await.assert_no_content();
    assert_eq!(api.harness.read(|world| world.removed.clone()), [finished]);
}

#[tokio::test]
async fn refuses_any_other_removal_scope() {
    let api = with_container("running");
    for query in ["scope=some", "scope=", "scope=finished&scope=finished", "scope[]=finished", "scop=finished"] {
        assert_eq!(api.delete(&format!("/api/containers?{query}")).await.status, 400, "{query}");
    }
    assert!(api.harness.read(|world| world.removed.is_empty()));
}

#[tokio::test]
async fn accepts_an_access_token_beside_the_removal_scope() {
    let api = with_container("exited");
    api.delete("/api/containers?access_token=s3cret&scope=finished").await.assert_no_content();
    assert!(api.harness.read(|world| world.removed.is_empty()));
    api.delete("/api/containers?access_token=s3cret").await.assert_no_content();
    assert_eq!(api.harness.read(|world| world.removed.clone()), [CONTAINER_ID]);
}

#[tokio::test]
async fn streams_log_lines_as_server_sent_events_with_a_final_end_event() {
    let api = Api::new([]);
    api.harness.edit(|world| {
        world.log_batches =
            vec![Ok(vec!["one".into(), "say \"hi\"\t\u{1b}[0m é".into()]), Ok(vec![]), Ok(vec!["".into()])];
    });
    let reply = api.get(&format!("{TARGET}/logs")).await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.headers[header::CONTENT_TYPE], "text/event-stream");
    assert_eq!(reply.headers[header::CACHE_CONTROL], "no-cache");
    assert_eq!(reply.headers[header::CONNECTION], "keep-alive");
    assert_eq!(
        reply.text,
        concat!(
            "data: {\"log\":\"one\"}\n\n",
            "data: {\"log\":\"say \\\"hi\\\"\\t\\u001b[0m é\"}\n\n",
            "data: {\"log\":\"\"}\n\n",
            "event: end\ndata: {}\n\n"
        )
    );
    assert_eq!(api.harness.read(|world| world.logs_opened.clone()), [CONTAINER_ID]);
}

#[tokio::test]
async fn ends_a_log_stream_that_fails_without_an_end_event() {
    let api = Api::new([]);
    api.harness.edit(|world| world.log_batches = vec![Ok(vec!["one".into()]), Err("socket closed".into())]);
    assert_eq!(api.get(&format!("{TARGET}/logs")).await.text, "data: {\"log\":\"one\"}\n\n");
}

#[tokio::test]
async fn reports_logs_that_cannot_be_opened() {
    let api = Api::new([]);
    api.harness.fail(Op::OpenLogLines, "not a managed container");
    api.get(&format!("{TARGET}/logs")).await.assert_error(500, "Failed to stream logs");
}

#[tokio::test]
async fn caches_the_code_status_for_30_seconds() {
    let api = with_container("running");
    let path = format!("{TARGET}/code-status");
    api.get(&path).await.assert(200, json!(code_status(None)));
    api.harness.edit(|world| world.code_status.get_mut(CONTAINER_NAME).unwrap().branch = "later".into());

    api.harness.advance(TimeDelta::milliseconds(29_999));
    assert_eq!(api.get(&path).await.json()["branch"], "feature");
    api.harness.advance(TimeDelta::milliseconds(1));
    assert_eq!(api.get(&path).await.json()["branch"], "later");
    assert_eq!(api.harness.read(|world| world.status_fetches.len()), 2);
}

#[tokio::test]
async fn caches_the_instance_status_for_2_seconds() {
    let api = with_container("running");
    let path = format!("{TARGET}/instance-status");
    api.get(&path)
        .await
        .assert(200, json!({ "state": "working", "updatedAt": fixtures::NOW, "lastActivityAt": fixtures::NOW }));
    api.harness.advance(TimeDelta::milliseconds(1_999));
    api.get(&path).await;
    assert_eq!(api.harness.read(|world| world.status_fetches.len()), 1);
    api.harness.advance(TimeDelta::milliseconds(1));
    api.get(&path).await;
    assert_eq!(api.harness.read(|world| world.status_fetches.len()), 2);
}

#[tokio::test]
async fn gives_the_statuses_of_every_running_container_at_once() {
    let api = with_container("running");
    api.harness.edit(|world| {
        for (id, name, status) in [(OTHER_ID, "crc-unreachable", "running"), ("aaaaaaaaaaaa", "crc-stopped", "exited")]
        {
            world.containers.insert(id.into(), container(id, name, status));
        }
    });
    let instance_status = fixtures::instance_status(InstanceState::Working, Some(fixtures::NOW));
    let expected = json!({
        CONTAINER_ID: { "instanceStatus": instance_status, "codeStatus": code_status(None) },
        OTHER_ID: { "instanceStatus": null, "codeStatus": null },
    });
    api.get("/api/containers/statuses").await.assert(200, expected);

    api.harness.fail(Op::ListContainers, "docker is down");
    api.get("/api/containers/statuses").await.assert_error(500, "Failed to fetch container statuses");
}

#[tokio::test]
async fn shares_its_caches_between_one_container_and_all_of_them() {
    let api = with_container("running");
    api.get(&format!("{TARGET}/code-status")).await;
    api.get(&format!("{TARGET}/instance-status")).await;
    api.get("/api/containers/statuses").await;
    assert_eq!(api.harness.read(|world| world.status_fetches.len()), 2);
    api.harness.advance(TimeDelta::seconds(2));
    api.get("/api/containers/statuses").await;
    assert_eq!(api.harness.read(|world| world.status_fetches.len()), 3);
    api.harness.advance(TimeDelta::seconds(28));
    api.get("/api/containers/statuses").await;
    assert_eq!(api.harness.read(|world| world.status_fetches.len()), 5);
}

#[tokio::test]
async fn distinguishes_missing_stopped_refusing_and_unreachable_containers() {
    let api = with_container("exited");
    for (suffix, op, failure) in [
        ("code-status", Op::FetchCodeStatus, "Failed to fetch container code status"),
        ("instance-status", Op::FetchInstanceStatus, "Failed to fetch container instance status"),
    ] {
        let path = format!("{TARGET}/{suffix}");
        api.get(&format!("/api/containers/{OTHER_ID}/{suffix}")).await.assert_error(404, "Container not found");
        api.harness.edit(|world| world.containers[CONTAINER_ID].status = "exited".into());
        api.get(&path).await.assert_error(409, "Container is not running");
        api.harness.edit(|world| {
            world.containers[CONTAINER_ID].status = "running".into();
            world.metadata_status = Some(503);
        });
        api.get(&path).await.assert_error(502, "Container metadata server returned an error");
        api.harness.fail(op, "timed out");
        api.get(&path).await.assert_error(500, failure);
        api.harness.recover(op);
        api.harness.edit(|world| world.metadata_status = None);
        assert_eq!(api.get(&path).await.status, 200, "failures are not cached");
    }
}

#[tokio::test]
async fn summarises_the_configurations_without_their_secrets() {
    let api = Api::new([]);
    api.get("/api/configs").await.assert(
        200,
        json!({ "configurations": [{ "name": "default", "agent": "claude" }, { "name": "big", "agent": "claude" }] }),
    );
    api.harness.fail(Op::LoadConfigurations, "bad config");
    api.get("/api/configs").await.assert_error(500, "Failed to load configurations");
}

#[tokio::test]
async fn reports_the_build_id() {
    Api::new([]).get("/api/build-info").await.assert(200, json!({ "buildId": "build-7" }));
}
