use crc_protocol::{
    AttachTaskRequest, AttachableReviewRequest, RepoReviewRequest, ReviewRequestCiState, ReviewRequestKind,
    ReviewRequestState, Task, TaskPhase,
};
use crc_ui_tests::app::with_app;
use crc_ui_tests::fixtures::{CREATED_AT, github_repos, make_review_request_ref, make_task, make_work_item};
use crc_ui_tests::page::{Element, Find, Page, Role};
use crc_ui_tests::stub::Reply;
use serde_json::json;

use crate::Recorded;

const LISTING: &str = "/api/attachable-review-requests?repoFullName=example%2Frepo&repoSource=github";

fn attachable(id: &str, title: &str, work_items: &[&str], unusable_reason: Option<&str>) -> AttachableReviewRequest {
    let review_request = RepoReviewRequest {
        id: id.into(),
        reference: format!("#{id}"),
        title: title.into(),
        url: format!("https://github.com/example/repo/pull/{id}"),
        body: Some("Description".into()),
        kind: ReviewRequestKind::PullRequest,
        state: ReviewRequestState::Open,
        source_branch: format!("branch-{id}"),
        target_branch: "main".into(),
        from_fork: false,
        head_sha: format!("sha-{id}"),
        ci_state: ReviewRequestCiState::Success,
        has_conflicts: false,
        needs_rebase: false,
        merge_state_known: true,
        rebase_in_progress: false,
        rebase_error: None,
        human_approved_at: None,
        has_unresolved_comments: false,
        has_placeholder_comment: false,
    };
    AttachableReviewRequest {
        review_request,
        work_items: work_items.iter().map(|id| make_work_item(id)).collect(),
        unusable_reason: unusable_reason.map(str::to_string),
    }
}

fn with_modal(items: Vec<AttachableReviewRequest>, test: impl AsyncFnOnce(&Page, &Recorded)) {
    with_app([github_repos(&["example/repo"])], async |app| {
        let recorded = Recorded::default();
        app.serve_with("/api/attachable-review-requests", {
            let recorded = recorded.clone();
            move |request| {
                recorded.record(&request);
                let attached = recorded.bodies("POST");
                let is_free = |item: &&AttachableReviewRequest| {
                    !attached.iter().any(|create| create["reviewRequestId"] == *item.review_request.id)
                };
                Reply::ok(json!({ "items": items.iter().filter(is_free).collect::<Vec<_>>() }))
            }
        });
        app.serve_with("/api/tasks/from-review-request", {
            let recorded = recorded.clone();
            move |request| {
                recorded.record(&request);
                let AttachTaskRequest { review_request_id, work_item_id, .. } = request.body();
                Reply::created(Task {
                    work_item: Some(make_work_item(&work_item_id)),
                    review_request: Some(make_review_request_ref(&review_request_id, "branch")),
                    ..make_task("attached", TaskPhase::Spawning, CREATED_AT)
                })
            }
        });
        let page = app.open("/tasks").await;
        page.button("New Task").click().await;
        page.button("From open PR/MR").click().await;
        test(&page, &recorded).await;
    });
}

fn attach_button(page: &Page) -> Element {
    page.exact_button("Attach Task")
}

#[test]
fn asks_for_a_repository_first_then_shows_the_empty_state() {
    with_modal(vec![], async |page, recorded| {
        page.text("Select a repository first.").appears().await;
        assert_eq!(recorded.requests(), []);
        assert!(attach_button(page).is_disabled().await);

        page.button("example/repo").click().await;
        let empty = "No open PRs/MRs that mention an open issue and are not already handled by a task.";
        page.text(empty).appears().await;
        assert_eq!(recorded.of("GET"), [json!([LISTING, null])]);
        assert!(attach_button(page).is_disabled().await);
    });
}

#[test]
fn attaches_to_the_chosen_pr_tracking_the_chosen_issue_and_hides_create_issue_from_the_step_picker() {
    let items = vec![attachable("12", "Add widgets", &["7"], None), attachable("13", "Fix gadgets", &["8", "9"], None)];
    with_modal(items, async |page, recorded| {
        page.button("example/repo").click().await;
        page.text("goes straight to review, rebase, CI fixes and comment addressing").appears().await;
        let widgets = page.radio("#12 Add widgets");
        let gadgets = page.radio("#13 Fix gadgets");
        widgets.appears().await;
        page.text("Mentions #8, #9").appears().await;
        assert!(attach_button(page).is_disabled().await);

        widgets.check().await;
        let issue = page.label("Issue this task tracks");
        assert_eq!(issue.count().await, 0);

        gadgets.check().await;
        assert_eq!(issue.value().await, "8");
        issue.select("9").await;

        page.combobox("Configuration").select_label("Custom (one-off)…").await;
        page.button("▸ Customise per step").click().await;
        page.combobox("Implement").appears().await;
        assert_eq!(page.combobox("Create issue").count().await, 0);

        attach_button(page).click().await;
        let notice = page.all(Role::Status);
        notice.appears().await;
        assert_eq!(notice.content().await, "Attached task to #13");
        gadgets.disappears().await;
        widgets.appears().await;
        assert!(page.heading("New Task").is_visible().await);
        assert!(!widgets.is_checked().await);
        assert_eq!(issue.count().await, 0);
        assert!(page.combobox("Implement").is_visible().await);
        assert!(attach_button(page).is_disabled().await);
        assert_eq!(recorded.of("GET"), vec![json!([LISTING, null]); 2]);

        let expected = json!({
            "repoFullName": "example/repo",
            "repoSource": "github",
            "reviewRequestId": "13",
            "workItemId": "9",
            "configName": "default",
            "configByStep": {},
        });
        assert_eq!(recorded.bodies("POST"), [expected]);
    });
}

#[test]
fn shows_why_an_unusable_pr_cannot_be_attached_and_does_not_let_it_be_selected() {
    let items = vec![attachable("14", "Empty body", &["7"], Some("#14 has an empty description"))];
    with_modal(items, async |page, recorded| {
        page.button("example/repo").click().await;
        let radio = page.radio("#14 Empty body");
        radio.appears().await;
        page.text("#14 has an empty description").appears().await;
        assert!(radio.is_disabled().await);
        assert!(attach_button(page).is_disabled().await);
        assert_eq!(recorded.of("POST").len(), 0);
    });
}
