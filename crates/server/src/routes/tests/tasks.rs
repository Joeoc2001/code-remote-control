use crc_protocol::{AppEvent, RemovedId, TaskApproval, TaskPhase};

use super::*;
use crate::testing::fakes::Op;
use crate::testing::fixtures::{CONTAINER_ID, active_task, linked_task, task};

fn approval() -> TaskApproval {
    TaskApproval {
        approved_at: "2026-08-20T11:00:00.000Z".into(),
        head_sha: "abc123".into(),
        diff_hash: Some("diff-hash-1".into()),
        carries_to: None,
        rebasing_from: None,
    }
}

fn approved_task(phase: TaskPhase) -> Task {
    Task { phase, approval: Some(approval()), ..linked_task() }
}

fn paused_active_task() -> Task {
    Task { phase: TaskPhase::Paused, ..active_task() }
}

fn repo_body(fields: Value) -> Value {
    merged(json!({ "repoFullName": "acme/widgets", "repoSource": "github" }), fields)
}

impl Api {
    async fn post_text(&self, fields: Value) -> Reply {
        self.post("/api/tasks/from-text", merged(repo_body(json!({ "text": "Do the thing" })), fields)).await
    }

    async fn post_work_items(&self, fields: Value) -> Reply {
        self.post("/api/tasks", repo_body(fields)).await
    }
}

#[tokio::test]
async fn revokes_the_approval_stored_in_crc_and_withdraws_crcs_approval_on_the_forge_without_touching_the_tasks_phase()
{
    let api = Api::new([approved_task(TaskPhase::WaitingCi)]);
    let reply = api.patch_task("task-1", json!({ "approval": "revoke" })).await;
    let revoked = api.harness.only_task();
    reply.assert(200, json!(revoked));
    assert_eq!((revoked.approval, revoked.phase), (None, TaskPhase::WaitingCi));
    assert_eq!(revoked.approval_cancelled_at.as_deref(), Some(fixtures::NOW));
    assert_eq!(api.harness.read(|world| world.unapproved.clone()), ["12"]);
}

#[tokio::test]
async fn keeps_the_approval_when_the_forge_refuses_to_withdraw_crcs_approval() {
    let api = Api::new([approved_task(TaskPhase::Merging)]);
    api.harness.fail(Op::Unapprove, "Forbidden");
    api.patch_task("task-1", json!({ "approval": "revoke", "phase": "paused" }))
        .await
        .assert_error(500, "Failed to update task");
    let kept = api.harness.only_task();
    assert_eq!((kept.approval, kept.phase), (Some(approval()), TaskPhase::Merging));
}

#[tokio::test]
async fn does_not_call_the_forge_when_there_is_no_approval_to_revoke() {
    let api = Api::new([linked_task()]);
    assert_eq!(api.patch_task("task-1", json!({ "approval": "revoke" })).await.status, 200);
    assert!(api.harness.read(|world| world.unapproved.is_empty()));
    assert_eq!(api.harness.only_task().approval_cancelled_at, None);
}

#[tokio::test]
async fn rejects_any_other_approval_value() {
    let api = Api::new([approved_task(TaskPhase::WaitingCi)]);
    api.patch_task("task-1", json!({ "approval": "grant" })).await.assert_error(400, "approval must be 'revoke'");
    assert_eq!(api.harness.only_task().approval, Some(approval()));
}

#[tokio::test]
async fn still_rejects_an_empty_patch() {
    let api = Api::new([linked_task()]);
    api.patch_task("task-1", json!({}))
        .await
        .assert_error(400, "Provide phase, configByStep, approval or releaseCandidate");
}

#[tokio::test]
async fn validates_a_patch_in_order() {
    let api = Api::new([
        linked_task(),
        Task { id: "merged".into(), phase: TaskPhase::Merged, ..linked_task() },
        Task { id: "failed".into(), phase: TaskPhase::Failed, ..task() },
    ]);
    for (id, body, status, error) in [
        ("nope", json!({}), 404, "Task not found"),
        ("task-1", json!({ "releaseCandidate": null }), 400, "releaseCandidate must be 'remove'"),
        ("task-1", json!({ "releaseCandidate": "remove", "phase": 7 }), 409, "Task is not a release candidate"),
        ("task-1", json!({ "approval": 1, "phase": 7 }), 400, "approval must be 'revoke'"),
        ("task-1", json!({ "phase": "merged" }), 400, "phase must be 'paused' or 'resume'"),
        ("task-1", json!({ "phase": "resume", "discardContainer": 1 }), 400, "discardContainer must be a boolean"),
        (
            "task-1",
            json!({ "phase": "paused", "discardContainer": true }),
            400,
            "discardContainer requires phase 'resume'",
        ),
        (
            "task-1",
            json!({ "phase": "resume", "discardContainer": true }),
            409,
            "Task has no agent container to discard",
        ),
        ("merged", json!({ "phase": "paused" }), 409, "Cannot pause a merged task"),
        ("failed", json!({ "phase": "paused", "configByStep": [] }), 409, "Cannot pause a failed task"),
        ("task-1", json!({ "phase": "resume" }), 409, "Cannot resume a task in phase 'spawning'"),
        (
            "task-1",
            json!({ "configByStep": null }),
            400,
            "configByStep must be an object mapping steps to configuration names",
        ),
        (
            "task-1",
            json!({ "phase": "paused", "configByStep": { "review": "nope" } }),
            400,
            "Configuration 'nope' for step 'review' not found",
        ),
    ] {
        api.patch_task(id, body).await.assert_error(status, error);
    }
    assert_eq!(api.harness.events(), []);
}

#[tokio::test]
async fn applies_a_configuration_change_a_revocation_and_a_pause_together() {
    let api = Api::new([approved_task(TaskPhase::WaitingApproval)]);
    let body = json!({ "approval": "revoke", "configByStep": { "review": "big" }, "phase": "paused" });
    let updated = api.patch_task("task-1", body).await.task();
    assert_eq!((updated.phase, updated.approval), (TaskPhase::Paused, None));
    assert_eq!(updated.config_by_step, all_steps("default", &[(TaskStep::Review, "big")]));
}

#[tokio::test]
async fn resumes_a_paused_task_with_its_container_or_discarding_it() {
    let api = Api::new([paused_active_task()]);
    let resumed = api.patch_task("task-1", json!({ "phase": "resume", "discardContainer": false })).await.task();
    assert_eq!(resumed.phase, TaskPhase::AgentRunning);
    assert!(api.harness.read(|world| world.removed.is_empty()));

    let api = Api::new([paused_active_task()]);
    let body = json!({ "phase": "resume", "discardContainer": true, "configByStep": { "fix_ci": "big" } });
    let resumed = api.patch_task("task-1", body).await.task();
    assert_eq!((resumed.phase, resumed.active_container_id), (TaskPhase::Spawning, None));
    assert_eq!(resumed.config_by_step.fix_ci, "big");
    assert_eq!(api.harness.read(|world| world.removed.clone()), [CONTAINER_ID]);
}

#[tokio::test]
async fn keeps_a_pause_that_landed_while_an_approval_was_being_withdrawn() {
    let api = Api::new([approved_task(TaskPhase::WaitingApproval)]);
    api.harness.during(Op::Unapprove, |deps| {
        deps.store.update("task-1", |task| task.phase = TaskPhase::Paused);
    });
    let updated = api.patch_task("task-1", json!({ "approval": "revoke" })).await.task();
    assert_eq!((updated.phase, updated.approval), (TaskPhase::Paused, None));
}

#[tokio::test]
async fn keeps_a_pause_and_a_revocation_that_landed_while_the_configurations_were_loading() {
    let api = Api::new([approved_task(TaskPhase::WaitingApproval)]);
    api.harness.during(Op::LoadConfigurations, |deps| {
        deps.store.update("task-1", |task| {
            task.phase = TaskPhase::Paused;
            task.approval = None;
            task.approval_cancelled_at = Some(fixtures::RECENT_START.into());
        });
    });
    let body = json!({ "configByStep": { "review": "big" }, "approval": "revoke" });
    let updated = api.patch_task("task-1", body).await.task();
    assert_eq!((updated.phase, &updated.approval), (TaskPhase::Paused, &None));
    assert_eq!(updated.approval_cancelled_at.as_deref(), Some(fixtures::RECENT_START));
    assert_eq!(updated.config_by_step.review, "big");
    assert!(api.harness.read(|world| world.unapproved.is_empty()));
}

#[tokio::test]
async fn does_not_resurrect_a_task_deleted_while_it_was_being_patched() {
    for (op, body) in [
        (Op::LoadConfigurations, json!({ "configByStep": { "review": "big" } })),
        (Op::LoadConfigurations, json!({ "configByStep": {}, "phase": "paused" })),
        (Op::Unapprove, json!({ "approval": "revoke" })),
        (Op::RemoveContainer, json!({ "phase": "resume", "discardContainer": true })),
    ] {
        let api = Api::new([Task { approval: Some(approval()), ..paused_active_task() }]);
        api.harness.during(op, |deps| deps.store.remove("task-1"));
        api.patch_task("task-1", body).await.assert_error(404, "Task not found");
        assert_eq!(api.task_ids(), [""; 0], "{op:?}");
    }
}

#[tokio::test]
async fn refuses_a_pause_or_resume_that_stopped_applying_while_the_configurations_were_loading() {
    let api = Api::new([linked_task()]);
    api.harness.during(Op::LoadConfigurations, |deps| {
        deps.store.update("task-1", |task| task.phase = TaskPhase::Merged);
    });
    api.patch_task("task-1", json!({ "phase": "paused", "configByStep": {} }))
        .await
        .assert_error(409, "Cannot pause a merged task");

    let api = Api::new([Task { phase: TaskPhase::Paused, ..linked_task() }]);
    api.harness.during(Op::LoadConfigurations, |deps| {
        deps.store.insert(Task { id: "attached".into(), phase: TaskPhase::WaitingCi, ..linked_task() });
    });
    api.patch_task("task-1", json!({ "phase": "resume", "configByStep": {} }))
        .await
        .assert_error(409, "Another live task (attached) already holds this PR/MR");
    assert_eq!(api.harness.task("task-1").phase, TaskPhase::Paused);
}

#[tokio::test]
async fn lists_and_gets_tasks() {
    let api = Api::new([task()]);
    let stored = api.harness.only_task();
    api.get("/api/tasks").await.assert(200, json!([stored]));
    api.get("/api/tasks/task-1").await.assert(200, json!(stored));
    api.get("/api/tasks/nope").await.assert_error(404, "Task not found");
}

#[tokio::test]
async fn reads_a_captured_attempt_log() {
    let api = Api::new([active_task()]);
    api.harness.deps.store.write_attempt_log("task-1", 1, "the log\n").unwrap();
    api.get("/api/tasks/task-1/attempts/1/log").await.assert(200, json!({ "log": "the log\n" }));
    api.get("/api/tasks/task-1/attempts/0/log").await.assert_error(404, "No captured log for this attempt");
    for index in ["2", "-1", "1.5", "x"] {
        api.get(&format!("/api/tasks/task-1/attempts/{index}/log")).await.assert_error(404, "Attempt not found");
    }
    api.get("/api/tasks/nope/attempts/0/log").await.assert_error(404, "Task not found");
}

#[tokio::test]
async fn deletes_a_task_and_its_container() {
    let api = Api::new([active_task()]);
    api.delete("/api/tasks/task-1").await.assert_no_content();
    assert_eq!(api.harness.read(|world| world.removed.clone()), [CONTAINER_ID]);
    assert_eq!(api.harness.events(), [AppEvent::TaskRemoved(RemovedId { id: "task-1".into() })]);
    api.delete("/api/tasks/task-1").await.assert_error(404, "Task not found");
}

#[tokio::test]
async fn keeps_a_task_whose_container_cannot_be_removed() {
    let api = Api::new([active_task()]);
    api.harness.fail(Op::RemoveContainer, "device busy");
    api.delete("/api/tasks/task-1").await.assert_error(500, "Failed to delete task");
    assert_eq!(api.task_ids(), ["task-1"]);
}

#[tokio::test]
async fn also_removes_a_container_the_task_was_given_while_its_first_one_was_being_deleted() {
    let api = Api::new([active_task()]);
    api.harness.during(Op::RemoveContainer, |deps| {
        deps.store.update("task-1", |task| task.active_container_id = Some("beef00000000".into()));
    });
    api.delete("/api/tasks/task-1").await.assert_no_content();
    assert_eq!(api.harness.read(|world| world.removed.clone()), [CONTAINER_ID, "beef00000000"]);
}

#[tokio::test]
async fn deletes_every_merged_task_reporting_failures_with_207() {
    let merged_task = |id: &str, container: Option<&str>| Task {
        id: id.into(),
        phase: TaskPhase::Merged,
        active_container_id: container.map(str::to_string),
        ..linked_task()
    };
    let api = Api::new([task(), merged_task("done", None), merged_task("stuck", Some(CONTAINER_ID))]);
    for query in ["", "?phase=failed", "?phase=merged&phase=merged"] {
        api.delete(&format!("/api/tasks{query}")).await.assert_error(400, "phase=merged is required");
    }
    api.harness.fail(Op::RemoveContainer, "device busy");
    api.delete("/api/tasks?phase=merged")
        .await
        .assert(207, json!({ "removed": 1, "errors": [{ "id": "stuck", "error": "device busy" }] }));
    assert_eq!(api.task_ids(), ["task-1", "stuck"]);
    api.harness.recover(Op::RemoveContainer);
    api.delete("/api/tasks?phase=merged").await.assert_no_content();
    assert_eq!(api.task_ids(), ["task-1"]);
}

#[tokio::test]
async fn creates_tasks_in_bulk_with_201_207_or_409() {
    let api = Api::new([task()]);
    api.harness.edit(|world| world.work_items = vec![issue(7), issue(8), issue(9)]);
    let held = json!({ "workItemId": "7", "error": "Work item already has a live task (task-1)" });
    let unknown = json!({ "workItemId": "70", "error": "Work item not found among the repository's open items" });

    let refused = api.post_work_items(json!({ "workItemIds": ["7", "70"], "configName": "default" })).await;
    refused.assert(409, json!({ "tasks": [], "errors": [held, unknown] }));

    let mixed = api.post_work_items(json!({ "workItemIds": ["7", "8", "8"], "configName": "default" })).await;
    assert_eq!(mixed.status, 207);
    let created = &mixed.json()["tasks"][0];
    assert_eq!(created["workItem"], json!(issue(8)));
    let duplicate = format!("Work item already has a live task ({})", created["id"].as_str().unwrap());
    assert_eq!(mixed.json()["errors"], json!([held, { "workItemId": "8", "error": duplicate }]));

    let accepted = api.post_work_items(json!({ "workItemIds": ["9"], "configName": "default" })).await;
    accepted.assert(201, json!({ "tasks": [api.harness.deps.store.list()[2]], "errors": [] }));
}

#[tokio::test]
async fn validates_a_bulk_task_request_and_reports_forge_failures() {
    let api = Api::new([]);
    let required = "repoFullName and workItemIds are required";
    let empty = "workItemIds must contain at least one non-empty string";
    for (fields, error) in [
        (json!({}), required),
        (json!({ "workItemIds": ["7"], "repoFullName": null }), required),
        (json!({ "workItemIds": [], "repoSource": "svn" }), "repoSource must be 'github' or 'gitlab'"),
        (json!({ "workItemIds": [], "repoFullName": 7 }), "repoFullName is required"),
        (json!({ "workItemIds": [] }), empty),
        (json!({ "workItemIds": ["7", ""] }), empty),
        (json!({ "workItemIds": [7] }), empty),
        (json!({ "workItemIds": vec!["7"; 26] }), "Cannot create more than 25 tasks at once"),
    ] {
        api.post_work_items(fields).await.assert_error(400, error);
    }
    api.harness.fail(Op::ListWorkItems, "rate limited");
    api.post_work_items(json!({ "workItemIds": ["7"], "configName": "default" }))
        .await
        .assert_error(500, "Failed to create tasks");
}

#[tokio::test]
async fn validates_the_text_of_a_task() {
    let api = Api::new([]);
    api.post_text(json!({ "text": 7 })).await.assert_error(400, "repoFullName and text are required");
    api.post_text(json!({ "repoFullName": "" })).await.assert_error(400, "repoFullName and text are required");
    api.post_text(json!({ "text": " \n" })).await.assert_error(400, "text must not be empty");
    let created = api.post_text(json!({ "text": "  Do it \n", "configName": "default" })).await.task();
    assert_eq!((created.source_text.as_deref(), created.quick_prompt_id), (Some("Do it"), None));
}

#[tokio::test]
async fn gives_a_task_created_from_text_the_templates_mapping() {
    let api = Api::new([]);
    let split = all_steps("default", &[(TaskStep::Review, "big")]);
    let template = api.app.templates.add("Split", split.clone());
    let created = api.post_text(json!({ "templateId": template.id })).await;
    assert_eq!(created.status, 201);
    assert_eq!(created.task().config_by_step, split);
    assert_eq!(api.harness.only_task(), created.task());
}

#[tokio::test]
async fn gives_tasks_created_from_work_items_the_templates_mapping() {
    let api = Api::new([]);
    api.harness.edit(|world| world.work_items = vec![issue(7)]);
    let split = all_steps("big", &[(TaskStep::Implement, "default")]);
    let template = api.app.templates.add("Split", split.clone());
    let created = api.post_work_items(json!({ "workItemIds": ["7"], "templateId": template.id })).await;
    assert_eq!(created.status, 201);
    assert_eq!(api.harness.only_task().config_by_step, split);
}

#[tokio::test]
async fn resolves_a_built_in_template_to_the_same_mapping_as_its_configuration_name() {
    let api = Api::new([]);
    for fields in [json!({ "templateId": "builtin:big" }), json!({ "configName": "big" })] {
        assert_eq!(api.post_text(fields).await.task().config_by_step, all_steps("big", &[]));
    }
}

#[tokio::test]
async fn keeps_the_tasks_snapshot_when_its_template_is_later_edited_or_deleted() {
    let api = Api::new([]);
    let split = all_steps("default", &[(TaskStep::Review, "big")]);
    let template = api.app.templates.add("Split", split.clone());
    api.post_text(json!({ "templateId": template.id })).await;
    api.app.templates.update(&template.id, None, Some(all_steps("big", &[])));
    assert_eq!(api.harness.only_task().config_by_step, split);
    api.app.templates.remove(&template.id);
    assert_eq!(api.harness.only_task().config_by_step, split);
}

#[tokio::test]
async fn rejects_both_or_neither_of_template_id_and_config_name_overrides_with_a_template_and_unknown_templates() {
    let api = Api::new([]);
    let id = api.app.templates.add("Split", all_steps("default", &[])).id;
    let exactly_one = "Provide exactly one of templateId or configName";
    for (fields, error) in [
        (json!({}), exactly_one),
        (json!({ "templateId": id, "configName": "default" }), exactly_one),
        (
            json!({ "templateId": id, "configByStep": { "review": "big" } }),
            "configByStep cannot be combined with templateId",
        ),
        (json!({ "templateId": "nope" }), "Configuration template 'nope' not found"),
        (json!({ "templateId": "builtin:retired" }), "Configuration template 'builtin:retired' not found"),
    ] {
        api.post_text(fields).await.assert_error(400, error);
    }
    api.post_work_items(json!({ "workItemIds": ["7"] })).await.assert_error(400, exactly_one);
    assert_eq!(api.task_ids(), [""; 0]);
}

#[tokio::test]
async fn rejects_a_template_that_references_a_configuration_missing_from_the_config_file() {
    let api = Api::new([]);
    let stale = api.app.templates.add("Stale", all_steps("default", &[(TaskStep::Rebase, "retired")]));
    api.post_text(json!({ "templateId": stale.id }))
        .await
        .assert_error(400, "Configuration 'retired' for step 'rebase' not found");
    assert_eq!(api.task_ids(), [""; 0]);
}

#[tokio::test]
async fn still_creates_tasks_from_a_configuration_name_with_per_step_overrides() {
    let api = Api::new([]);
    let created = api.post_text(json!({ "configName": "default", "configByStep": { "fix_ci": "big" } })).await;
    assert_eq!(created.status, 201);
    assert_eq!(created.task().config_by_step, all_steps("default", &[(TaskStep::FixCi, "big")]));
}
