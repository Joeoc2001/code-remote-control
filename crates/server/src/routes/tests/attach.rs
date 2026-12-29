use crc_protocol::{TaskPhase, TaskReviewRequestRef};

use super::*;
use crate::testing::fixtures::{linked_task, task};

const LIST: &str = "/api/attachable-review-requests?repoFullName=acme/widgets&repoSource=github";

fn stubbed(tasks: impl IntoIterator<Item = Task>, pull_requests: Vec<RepoReviewRequest>) -> Api {
    let api = Api::new(tasks);
    api.harness.edit(|world| {
        world.snapshot = pull_requests;
        world.work_items = vec![issue(7), issue(8), issue(9)];
    });
    api
}

fn linked_to(id: &str, phase: TaskPhase, number: u32) -> Task {
    let review_request = TaskReviewRequestRef {
        id: number.to_string(),
        url: format!("https://github.com/acme/widgets/pull/{number}"),
        source_branch: format!("branch-{number}"),
    };
    Task { id: id.into(), phase, review_request: Some(review_request), ..linked_task() }
}

fn attach_body(fields: Value) -> Value {
    let base = json!({
        "repoFullName": "acme/widgets",
        "repoSource": "github",
        "reviewRequestId": "12",
        "workItemId": "7",
        "configName": "default",
    });
    let mut body = merged(base, fields);
    body.as_object_mut().unwrap().retain(|_, value| *value != "absent");
    body
}

impl Api {
    async fn attach(&self, fields: Value) -> Reply {
        self.post("/api/tasks/from-review-request", attach_body(fields)).await
    }

    async fn attachable(&self) -> Vec<(String, Vec<String>, Option<String>)> {
        let reply = self.get(LIST).await;
        assert_eq!(reply.status, 200);
        let items: Vec<crc_protocol::AttachableReviewRequest> =
            serde_json::from_value(reply.json()["items"].clone()).unwrap();
        items
            .into_iter()
            .map(|item| {
                let mentioned = item.work_items.into_iter().map(|work_item| work_item.reference).collect();
                (item.review_request.reference, mentioned, item.unusable_reason)
            })
            .collect()
    }

    async fn attachable_references(&self) -> Vec<String> {
        self.attachable().await.into_iter().map(|(reference, ..)| reference).collect()
    }
}

fn references(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

#[tokio::test]
async fn lists_open_prs_that_mention_an_open_issue_with_the_issues_they_mention() {
    let closed = RepoReviewRequest { state: crc_protocol::ReviewRequestState::Closed, ..pull_request(15, "Closes #7") };
    let api = stubbed(
        [],
        vec![
            pull_request(12, "Closes #7, see also https://github.com/acme/widgets/issues/9"),
            pull_request(13, "Unrelated refactor"),
            pull_request(14, "Fixes #77 and other/repo#8"),
            closed,
        ],
    );
    assert_eq!(api.attachable().await, [("#12".to_string(), references(&["#7", "#9"]), None)]);
    assert_eq!(api.get(LIST).await.json()["items"][0]["reviewRequest"]["sourceBranch"], "branch-12");
}

#[tokio::test]
async fn excludes_prs_held_by_a_live_task_but_keeps_ones_held_only_by_merged_or_failed_tasks() {
    let api = stubbed(
        [
            linked_to("live", TaskPhase::WaitingCi, 12),
            linked_to("failed", TaskPhase::Failed, 13),
            linked_to("merged", TaskPhase::Merged, 14),
        ],
        vec![pull_request(12, "Closes #7"), pull_request(13, "Closes #8"), pull_request(14, "Closes #9")],
    );
    assert_eq!(api.attachable_references().await, ["#13", "#14"]);
}

#[tokio::test]
async fn does_not_treat_a_live_task_on_another_repository_as_holding_the_pr() {
    let elsewhere = Task { repo_full_name: "acme/other".into(), ..linked_to("elsewhere", TaskPhase::WaitingCi, 12) };
    let api = stubbed([elsewhere], vec![pull_request(12, "Closes #7")]);
    assert_eq!(api.attachable_references().await, ["#12"]);
}

#[tokio::test]
async fn drops_work_items_held_by_a_live_task_and_prs_left_mentioning_none() {
    let api = stubbed([task()], vec![pull_request(12, "Closes #7"), pull_request(13, "Closes #7 and #8")]);
    assert_eq!(api.attachable().await, [("#13".to_string(), references(&["#8"]), None)]);
}

#[tokio::test]
async fn lists_prs_whose_description_is_unusable_or_which_come_from_a_fork_with_the_reason_they_cannot_be_attached() {
    let api = stubbed(
        [],
        vec![
            RepoReviewRequest { title: "Fix #7".into(), ..pull_request(12, "") },
            RepoReviewRequest { from_fork: true, ..pull_request(13, "Closes #8") },
        ],
    );
    let reasons: Vec<_> = api.attachable().await.into_iter().map(|(.., reason)| reason.unwrap()).collect();
    assert_eq!(
        reasons,
        [
            "#12 has an empty description: the agent that opened it never posted the body it wrote",
            "#13 comes from a fork, so agents cannot push to its source branch",
        ]
    );
}

#[tokio::test]
async fn rejects_an_invalid_repository() {
    Api::new([])
        .get("/api/attachable-review-requests?repoFullName=acme/widgets&repoSource=svn")
        .await
        .assert_error(400, "repoSource must be 'github' or 'gitlab'");
}

#[tokio::test]
async fn creates_a_task_linked_to_both_the_issue_and_the_pr_ready_to_skip_planning_and_implementation() {
    let api = stubbed([], vec![pull_request(12, "Closes #7")]);
    let created = api.attach(json!({ "configByStep": { "review": "big" } })).await;
    assert_eq!(created.status, 201);
    let task = created.task();
    assert_eq!(task.work_item, Some(issue(7)));
    assert_eq!(task.review_request, linked_to("any", TaskPhase::Spawning, 12).review_request);
    assert_eq!(task.phase, TaskPhase::Spawning);
    assert_eq!(task.last_reviewed_sha, None);
    assert_eq!(task.config_by_step, all_steps("default", &[(TaskStep::Review, "big")]));
    assert_eq!(task.attempts_by_step, Default::default());
    assert_eq!(api.harness.only_task(), task);
}

#[tokio::test]
async fn returns_404_when_the_pr_is_not_open() {
    let closed = RepoReviewRequest { state: crc_protocol::ReviewRequestState::Merged, ..pull_request(12, "Closes #7") };
    stubbed([], vec![pull_request(13, "Closes #7"), closed])
        .attach(json!({}))
        .await
        .assert_error(404, "PR/MR not found among the repository's open PRs/MRs");
}

#[tokio::test]
async fn returns_400_when_the_work_item_is_not_open() {
    stubbed([], vec![pull_request(12, "Closes #70")])
        .attach(json!({ "workItemId": "70" }))
        .await
        .assert_error(400, "Work item not found among the repository's open items");
}

#[tokio::test]
async fn returns_400_when_the_pr_does_not_mention_the_work_item() {
    stubbed([], vec![pull_request(12, "Closes #8")])
        .attach(json!({}))
        .await
        .assert_error(400, "#12 does not mention #7");
}

#[tokio::test]
async fn returns_400_when_the_prs_description_is_unusable() {
    let empty = RepoReviewRequest { title: "Fix #7".into(), ..pull_request(12, "") };
    stubbed([], vec![empty])
        .attach(json!({}))
        .await
        .assert_error(400, "#12 has an empty description: the agent that opened it never posted the body it wrote");
}

#[tokio::test]
async fn returns_400_when_the_pr_comes_from_a_fork() {
    let fork = RepoReviewRequest { from_fork: true, ..pull_request(12, "Closes #7") };
    stubbed([], vec![fork])
        .attach(json!({}))
        .await
        .assert_error(400, "#12 comes from a fork, so agents cannot push to its source branch");
}

#[tokio::test]
async fn returns_409_when_a_live_task_already_holds_the_pr() {
    let holder = Task { work_item: None, ..linked_to("holder", TaskPhase::WaitingApproval, 12) };
    stubbed([holder], vec![pull_request(12, "Closes #7 and #8")])
        .attach(json!({ "workItemId": "8" }))
        .await
        .assert_error(409, "PR/MR already has a live task (holder)");
}

#[tokio::test]
async fn returns_409_when_a_live_task_already_holds_the_work_item() {
    let holder = Task { id: "implementing".into(), phase: TaskPhase::AgentRunning, ..task() };
    stubbed([holder], vec![pull_request(12, "Closes #7")])
        .attach(json!({}))
        .await
        .assert_error(409, "Work item already has a live task (implementing)");
}

#[tokio::test]
async fn allows_attaching_when_only_a_failed_task_holds_the_pr() {
    let api = stubbed([linked_to("gave-up", TaskPhase::Failed, 12)], vec![pull_request(12, "Closes #7")]);
    assert_eq!(api.attach(json!({})).await.status, 201);
}

#[tokio::test]
async fn rejects_an_unknown_configuration_without_calling_the_forge() {
    let api = stubbed([], vec![]);
    api.attach(json!({ "configName": "missing" })).await.assert_error(400, "Configuration 'missing' not found");
    assert!(api.harness.read(|world| world.review_request_listings.is_empty()));
}

#[tokio::test]
async fn creates_the_task_with_a_user_templates_mapping() {
    let api = stubbed([], vec![pull_request(12, "Closes #7")]);
    let mapping = all_steps("default", &[(TaskStep::FixCi, "big"), (TaskStep::Review, "big")]);
    let template = api.app.templates.add("Attach", mapping.clone());
    let created = api.attach(json!({ "configName": "absent", "templateId": template.id })).await;
    assert_eq!(created.status, 201);
    assert_eq!(created.task().config_by_step, mapping);
}

#[tokio::test]
async fn rejects_both_or_neither_of_template_id_and_config_name_and_an_unknown_template_without_calling_the_forge() {
    let api = stubbed([], vec![]);
    for fields in [
        json!({ "templateId": "builtin:default" }),
        json!({ "configName": "absent" }),
        json!({ "configName": "absent", "templateId": "missing" }),
    ] {
        assert_eq!(api.attach(fields.clone()).await.status, 400, "{fields}");
    }
    assert!(api.harness.read(|world| world.review_request_listings.is_empty()));
    assert_eq!(api.task_ids(), [""; 0]);
}

#[tokio::test]
async fn rejects_a_request_missing_the_pr_or_work_item_id() {
    let api = stubbed([], vec![]);
    for fields in [json!({ "reviewRequestId": "absent" }), json!({ "workItemId": 7 }), json!({ "repoFullName": "" })] {
        api.attach(fields).await.assert_error(400, "repoFullName, reviewRequestId, and workItemId are required");
    }
}

#[tokio::test]
async fn refuses_to_resume_a_failed_task_whose_pr_another_live_task_now_holds() {
    let api = Api::new([linked_to("gave-up", TaskPhase::Failed, 12), linked_to("attached", TaskPhase::WaitingCi, 12)]);
    api.patch_task("gave-up", json!({ "phase": "resume" }))
        .await
        .assert_error(409, "Another live task (attached) already holds this PR/MR");
    assert_eq!(api.harness.task("gave-up").phase, TaskPhase::Failed);
}

#[tokio::test]
async fn still_resumes_a_paused_task_that_holds_its_own_pr() {
    let api = Api::new([linked_to("paused", TaskPhase::Paused, 12)]);
    assert_eq!(api.patch_task("paused", json!({ "phase": "resume" })).await.status, 200);
    assert_eq!(api.harness.task("paused").phase, TaskPhase::Spawning);
}
