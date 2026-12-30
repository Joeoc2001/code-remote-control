use std::io::{Read, Write};

use serde_json::{Value, json};

use crate::support::{INSTANCE_STATES, MetadataServer, Sandbox};

const UPDATED_AT: &str = "2026-08-30T10:00:00.000Z";

struct Metadata {
    sandbox: Sandbox,
    server: MetadataServer,
}

impl Metadata {
    fn start() -> Self {
        let sandbox = Sandbox::new();
        let server = MetadataServer::start(&sandbox);
        Self { sandbox, server }
    }

    fn with_status(status: Value) -> Self {
        let metadata = Self::start();
        metadata.sandbox.write_status(&status);
        metadata
    }

    fn read(&self) -> Value {
        self.server.instance_status().unwrap()
    }

    fn fails_with(&self, message: &str) {
        let error = self.server.instance_status().unwrap_err();
        assert!(error.contains(message), "{error}");
    }
}

#[test]
fn reports_working_when_no_hook_has_run_yet() {
    assert_eq!(Metadata::start().read(), json!({ "state": "working", "updatedAt": null, "lastActivityAt": null }));
}

#[test]
fn round_trips_every_state_written_by_the_hook() {
    for state in INSTANCE_STATES {
        let metadata = Metadata::start();
        metadata.sandbox.hook_status(state);

        let status = metadata.read();
        assert_eq!(status["state"], state);
        assert!(status["updatedAt"].is_string());
    }
}

#[test]
fn omits_pending_tasks_when_the_hook_recorded_none() {
    let metadata = Metadata::start();
    metadata.sandbox.hook_status("finished");

    assert_eq!(metadata.read().get("pendingTasks"), None);
}

#[test]
fn fails_loudly_on_malformed_pending_tasks() {
    for (name, pending_tasks) in [
        ("not a list", json!("bq17zaptz")),
        ("a list of bare ids", json!(["bq17zaptz"])),
        ("missing a label", json!([{ "id": "bq17zaptz", "kind": "shell" }])),
        ("of an unknown kind", json!([{ "id": "bq17zaptz", "kind": "daemon", "label": "Wait" }])),
        ("missing an id", json!([{ "kind": "shell", "label": "Wait" }])),
    ] {
        let status = json!({ "state": "awaiting-background", "pendingTasks": pending_tasks, "updatedAt": UPDATED_AT });
        let error = Metadata::with_status(status).server.instance_status().expect_err(name);
        assert!(error.contains("malformed pendingTasks"), "{name}: {error}");
    }
}

#[test]
fn round_trips_the_activity_heartbeat_separately_from_the_state_change_time() {
    let status = json!({ "state": "working", "updatedAt": UPDATED_AT, "lastActivityAt": "2026-08-30T12:30:00.000Z" });

    assert_eq!(Metadata::with_status(status.clone()).read(), status);
}

#[test]
fn falls_back_to_updated_at_for_a_status_file_written_before_the_heartbeat_existed() {
    let metadata = Metadata::with_status(json!({ "state": "working", "updatedAt": UPDATED_AT }));

    assert_eq!(metadata.read()["lastActivityAt"], UPDATED_AT);
}

#[test]
fn reports_the_hooks_heartbeat() {
    let metadata = Metadata::start();
    metadata.sandbox.hook_status("working");

    let status = metadata.read();
    assert!(status["lastActivityAt"].is_string());
    assert_eq!(status["lastActivityAt"], status["updatedAt"]);
}

#[test]
fn fails_loudly_on_a_heartbeat_that_is_not_a_timestamp_string() {
    Metadata::with_status(json!({ "state": "working", "updatedAt": UPDATED_AT, "lastActivityAt": 12 }))
        .fails_with("malformed lastActivityAt");
}

#[test]
fn fails_loudly_on_a_state_it_does_not_know() {
    Metadata::with_status(json!({ "state": "confused", "updatedAt": UPDATED_AT })).fails_with("malformed");
}

#[test]
fn fails_loudly_on_the_booleans_of_the_old_schema() {
    Metadata::with_status(json!({ "finished": true, "updatedAt": UPDATED_AT })).fails_with("malformed");
}

#[test]
fn fails_loudly_on_a_missing_timestamp() {
    Metadata::with_status(json!({ "state": "waiting" })).fails_with("malformed");
}

#[test]
fn fails_loudly_on_a_file_that_is_not_json() {
    let metadata = Metadata::start();
    metadata.sandbox.write("crc-instance-status.json", "not json at all");

    let error = metadata.server.instance_status().unwrap_err();
    assert!(error.starts_with("Failed to read instance status: "), "{error}");
    assert!(error.contains(" is not JSON"), "{error}");
}

#[test]
fn answers_404_to_anything_but_its_two_get_endpoints() {
    let metadata = Metadata::start();
    let large_body = "x".repeat(100_000);
    for (method, path, body) in [
        ("GET", "/", ""),
        ("GET", "/api/instance-status?x=1", ""),
        ("POST", "/api/instance-status", large_body.as_str()),
        ("DELETE", "/api/code-status", ""),
    ] {
        let response = metadata.server.request(method, path, body);

        assert_eq!(response.status, 404, "{method} {path}");
        assert_eq!(response.body, json!({ "error": "Not found" }));
    }
}

#[test]
fn keeps_answering_while_other_clients_connect_and_send_nothing() {
    let metadata = Metadata::start();
    let mut idle: Vec<_> = (0..50).map(|_| metadata.server.connect()).collect();
    idle[0].write_all(b"GET /api/instance-status HTTP/1.1\r\nHost: x\r\n").unwrap();

    std::thread::scope(|scope| {
        for _ in 0..20 {
            scope.spawn(|| assert_eq!(metadata.read()["state"], "working"));
        }
    });

    idle[0].write_all(b"\r\n").unwrap();
    let mut answer = [0; 17];
    idle[0].read_exact(&mut answer).unwrap();
    assert_eq!(&answer, b"HTTP/1.1 200 OK\r\n");
}
