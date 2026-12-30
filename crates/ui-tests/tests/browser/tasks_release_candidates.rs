use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use chrono::{SecondsFormat, TimeDelta, Utc};
use crc_protocol::{
    AppEvent, ReleaseCandidate, ReleaseCandidateReleasing, ReleaseState, Task, TaskApproval, TaskPhase,
};
use crc_ui_tests::app::{App, with_app};
use crc_ui_tests::fixtures::{CREATED_AT, make_review_request_ref, make_task};
use crc_ui_tests::page::{Element, Find, Page};
use crc_ui_tests::stub::Reply;
use parking_lot::Mutex;
use playwright_rs::{BrowserContextOptions, Viewport};
use serde_json::json;

use crate::Recorded;

const LONG_AGO: &str = "2026-02-04T00:00:00.000Z";
const RELEASE: &str = "/api/release-candidates/release";
const REAPPROVAL: &str = "Approved earlier — needs approval again after a material change";
const TRANSPARENT: &str = "rgba(0, 0, 0, 0)";

fn approval_at(approved_at: &str) -> Option<TaskApproval> {
    Some(TaskApproval {
        approved_at: approved_at.into(),
        head_sha: "abc123".into(),
        diff_hash: Some("diff-hash-1".into()),
        carries_to: None,
        rebasing_from: None,
    })
}

fn candidate(id: &str, entered_at: &str) -> Task {
    Task {
        review_request: Some(make_review_request_ref(id, &format!("feature-{id}"))),
        approval: approval_at(LONG_AGO),
        release_candidate: Some(ReleaseCandidate {
            entered_at: entered_at.into(),
            state: ReleaseState::Releasable,
            verified: None,
            landing: None,
            releasing: None,
        }),
        ..make_task(id, TaskPhase::WaitingRelease, CREATED_AT)
    }
}

fn in_state(mut task: Task, state: ReleaseState) -> Task {
    task.release_candidate.as_mut().unwrap().state = state;
    task
}

fn awaiting_approval(task: Task) -> Task {
    let task = Task { phase: TaskPhase::WaitingApproval, approval: None, ..task };
    in_state(task, ReleaseState::AwaitingApproval)
}

fn releasing(mut task: Task, started_at: &str) -> Task {
    let releasing = Some(ReleaseCandidateReleasing { started_at: started_at.into() });
    task.release_candidate.as_mut().unwrap().releasing = releasing;
    task
}

fn in_repo(repo_full_name: &str, task: Task) -> Task {
    Task { repo_full_name: repo_full_name.into(), ..task }
}

fn first() -> Task {
    candidate("1", "2026-02-01T00:00:00.000Z")
}

fn second() -> Task {
    candidate("2", "2026-02-02T00:00:00.000Z")
}

fn third() -> Task {
    candidate("3", "2026-02-03T00:00:00.000Z")
}

fn fourth() -> Task {
    make_task("4", TaskPhase::AgentRunning, "2026-01-04T00:00:00.000Z")
}

fn seventh() -> Task {
    in_repo("example/other", candidate("7", "2026-02-01T12:00:00.000Z"))
}

fn with_tasks(test: impl AsyncFnOnce(&App)) {
    let tasks = json!([
        third(),
        fourth(),
        awaiting_approval(first()),
        make_task("5", TaskPhase::Failed, "2026-01-05T00:00:00.000Z"),
        second(),
        in_repo("example/other", make_task("6", TaskPhase::WaitingCi, "2026-01-06T00:00:00.000Z")),
        seventh(),
        in_repo("example/third", make_task("8", TaskPhase::WaitingCi, "2026-01-08T00:00:00.000Z")),
        in_repo("example/fourth", candidate("9", "2026-02-01T12:00:00.000Z")),
    ]);
    let stubs = [
        ("/api/tasks", tasks),
        ("/api/tasks/1", json!(awaiting_approval(first()))),
        ("/api/tasks/2", json!(second())),
        ("/api/tasks/4", json!(fourth())),
    ];
    with_app(stubs, test);
}

fn in_utc() -> BrowserContextOptions {
    BrowserContextOptions::builder()
        .viewport(Viewport { width: 1280, height: 720 })
        .timezone_id("UTC".into())
        .locale("en-GB".into())
        .build()
}

async fn open_repo(app: &App, repo: &str) -> Page {
    let repo = repo.replace('/', "%2F");
    let page = app.open_with(in_utc(), &format!("/tasks?repo=github%3A{repo}")).await;
    page.css("#release-candidates-heading").appears().await;
    page
}

fn with_repo(repo: &str, test: impl AsyncFnOnce(&App, &Page)) {
    with_tasks(async |app| test(app, &open_repo(app, repo).await).await);
}

fn update(app: &App, task: Task) {
    app.send(AppEvent::TaskUpdated(Box::new(task)));
}

fn status(page: &Page) -> Element {
    page.test_id("release-chain-status")
}

fn stack(page: &Page) -> Element {
    page.test_id("release-candidate-stack")
}

fn card(page: &Page, title: &str) -> Element {
    page.css("article").containing(page.css("h3").with_text(title))
}

async fn layout(page: &Page) -> Vec<String> {
    let describe = "list => [...list.children].map(item =>
        item.dataset.testid === 'release-threshold'
            ? `--- ${item.textContent.trim()} ---`
            : `${item.dataset.inSlice === 'true' ? 'in' : 'held'}: ${item.querySelector('h3').textContent.trim()}`)";
    stack(page).eval(describe).await
}

async fn comes_to_be_laid_out(page: &Page, expected: &[&str]) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let shown = layout(page).await;
        if shown == expected {
            return;
        }
        assert!(Instant::now() < deadline, "the stack reads {shown:?}, not {expected:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[test]
fn filters_to_a_repository_and_shows_its_stack_above_the_other_tasks_base_first() {
    with_tasks(async |app| {
        let page = app.open("/tasks").await;
        page.css("article").comes_to_count(9).await;
        assert_eq!(stack(&page).count().await, 0);
        assert_eq!(page.css("#release-candidates-heading, #other-tasks-heading").count().await, 0);

        page.css("#task-repo-filter").select_label("example/repo (GitHub)").await;

        let titles = ["#1 Task 1", "#2 Task 2", "#3 Task 3", "#5 Task 5", "#4 Task 4"];
        page.css("article h3").come_to_read(&titles).await;
        assert_eq!(stack(&page).css("article h3").contents().await, titles[..3]);
        assert!(page.url().ends_with("?repo=github%3Aexample%2Frepo"), "{}", page.url());
        assert_eq!(stack(&page).button("Remove from release").count().await, 3);
    });
}

#[test]
fn splits_a_repository_into_a_labelled_top_set_of_release_candidates_and_a_labelled_bottom_set_of_other_tasks() {
    with_repo("example/repo", async |_, page| {
        assert_eq!(page.css("main h2").contents().await, ["Release candidates", "Other tasks"]);
        let top = page.css("section[aria-labelledby='release-candidates-heading']");
        let bottom = page.css("section[aria-labelledby='other-tasks-heading']");
        assert_eq!(top.css("article h3").contents().await, ["#1 Task 1", "#2 Task 2", "#3 Task 3"]);
        assert_eq!(bottom.css("article h3").contents().await, ["#5 Task 5", "#4 Task 4"]);
        let (above, below) = (top.bounds().await, bottom.bounds().await);
        assert!(above.y + above.height <= below.y, "the release candidates sit above the other tasks");

        let explanation = top.css("p").first().content().await;
        let explanation = explanation.split_whitespace().collect::<Vec<_>>().join(" ");
        let expected = "Once every member has settled (ready, awaiting approval, failed, paused or blocked behind one \
                        of those), the approved and ready members at the front of the chain merge into the main branch \
                        in one go after their 15 minute approval cooldown, from the top of this list down to the line. \
                        Everything below the line stays in the pool for a later release.";
        assert!(explanation.contains(expected), "{explanation}");
        assert_eq!(page.test_id("release-candidates-empty").count().await, 0);
        assert_eq!(page.test_id("other-tasks-empty").count().await, 0);
    });
}

#[test]
fn draws_the_threshold_line_under_the_slice_and_moves_it_as_the_members_settle_cool_down_and_release() {
    with_repo("example/repo", async |app, page| {
        let status = status(page);
        let release_now = page.test_id("release-now");
        assert_eq!(status.content().await, "Nothing to release: #1 is not approved and ready");
        let nothing = "--- Nothing is releasable yet: a release starts from #1 ---";
        comes_to_be_laid_out(page, &[nothing, "held: #1 Task 1", "held: #2 Task 2", "held: #3 Task 3"]).await;
        assert_eq!(release_now.content().await, "Release immediately");
        assert!(release_now.is_disabled().await);

        let now = Utc::now();
        let approved_at = now.to_rfc3339_opts(SecondsFormat::Millis, true);
        let approved = Task { approval: approval_at(&approved_at), ..first() };
        let ready_at = (now + TimeDelta::minutes(15)).format("%H:%M");
        update(app, approved.clone());
        status.comes_to_have("data-status", "cooling_down").await;
        let cooldown = "(15 minute cooldown after the latest approval)";
        assert_eq!(status.content().await, format!("#1–#3 release together at {ready_at} {cooldown}"));
        let all = "--- Released together: #1–#3 above this line ---";
        comes_to_be_laid_out(page, &["in: #1 Task 1", "in: #2 Task 2", "in: #3 Task 3", all]).await;
        assert!(!release_now.is_disabled().await);

        update(app, Task { phase: TaskPhase::WaitingCi, ..second() });
        status.comes_to_have("data-status", "waiting_for_terminal").await;
        assert_eq!(status.content().await, "#1 held: waiting for #2 to settle");
        let only_first = "--- Released together: #1 above this line · held below ---";
        comes_to_be_laid_out(page, &["in: #1 Task 1", only_first, "held: #2 Task 2", "held: #3 Task 3"]).await;
        assert!(!release_now.is_disabled().await);

        update(app, second());
        update(app, awaiting_approval(third()));
        page.test_id("release-threshold").comes_to_have("data-slice-size", "2").await;
        assert_eq!(status.content().await, format!("#1–#2 release together at {ready_at} {cooldown}"));
        let first_two = "--- Released together: #1–#2 above this line · held below ---";
        comes_to_be_laid_out(page, &["in: #1 Task 1", "in: #2 Task 2", first_two, "held: #3 Task 3"]).await;

        update(app, releasing(approved, &approved_at));
        update(app, releasing(second(), &approved_at));
        status.comes_to_have("data-status", "releasing").await;
        assert_eq!(status.content().await, "Releasing…");
        let now_releasing = "--- Releasing now: #1–#2 above this line · held below ---";
        comes_to_be_laid_out(page, &["in: #1 Task 1", "in: #2 Task 2", now_releasing, "held: #3 Task 3"]).await;
        assert!(release_now.is_disabled().await);
    });
}

#[test]
fn puts_the_line_below_a_fully_releasable_cooled_down_chain_and_says_it_releases_on_the_next_check() {
    with_repo("example/other", async |_, page| {
        assert_eq!(status(page).content().await, "#1 releases on the next check");
        comes_to_be_laid_out(page, &["in: #7 Task 7", "--- Released together: #1 above this line ---"]).await;
        assert!(!page.test_id("release-now").is_disabled().await);
    });
}

#[test]
fn draws_the_line_between_the_slice_and_the_held_members_visibly_separating_them() {
    with_repo("example/repo", async |app, page| {
        update(app, first());
        update(app, in_state(second(), ReleaseState::Blocked));
        status(page).comes_to_have("data-status", "ready").await;
        let line = "--- Released together: #1 above this line · held below ---";
        comes_to_be_laid_out(page, &["in: #1 Task 1", line, "held: #2 Task 2", "held: #3 Task 3"]).await;

        let line = page.test_id("release-threshold");
        assert!(line.is_visible().await);
        assert_eq!(line.attribute("role").await.as_deref(), Some("separator"));
        let cards = stack(page).css("article");
        let (above, line, below) = (cards.nth(0).bounds().await, line.bounds().await, cards.nth(1).bounds().await);
        assert!(above.y + above.height <= line.y && line.y + line.height <= below.y, "{above:?} {line:?} {below:?}");

        for (title, states) in [("#1 Task 1", &[][..]), ("#2 Task 2", &["Blocked"]), ("#3 Task 3", &[])] {
            assert_eq!(card(page, title).test_id("release-state").contents().await, states, "{title}");
        }
    });
}

#[test]
fn release_immediately_asks_first_then_tells_the_server_to_release_the_repositorys_slice() {
    with_repo("example/other", async |app, page| {
        let recorded = Recorded::default();
        let posted = recorded.clone();
        app.serve_with(RELEASE, move |request| {
            posted.record(&request);
            Reply::ok([releasing(seventh(), LONG_AGO)])
        });
        let (accept, dialogs) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(Vec::new())));
        page.answer_dialogs({
            let (accept, dialogs) = (accept.clone(), dialogs.clone());
            move |message| {
                dialogs.lock().push(message.to_string());
                accept.load(Ordering::SeqCst)
            }
        })
        .await;
        let release_now = page.test_id("release-now");

        release_now.click().await;
        let question = "Merge release candidate #1 into the main branch now, without waiting for the cooldown or for \
                        the other tasks to settle?";
        assert_eq!(*dialogs.lock(), [question]);
        assert_eq!(recorded.requests(), []);
        assert_eq!(status(page).attribute("data-status").await.as_deref(), Some("ready"));

        accept.store(true, Ordering::SeqCst);
        release_now.click().await;
        status(page).comes_to_have("data-status", "releasing").await;
        let expected = json!({ "repoSource": "github", "repoFullName": "example/other" });
        assert_eq!(recorded.bodies("POST"), [expected]);
        assert_eq!(status(page).content().await, "Releasing…");
        assert!(release_now.is_disabled().await);
        assert_eq!(page.test_id("release-now-error").count().await, 0);
    });
}

#[test]
fn shows_why_the_server_refused_an_immediate_release() {
    with_repo("example/other", async |app, page| {
        app.serve_with(RELEASE, |_| Reply::error(StatusCode::CONFLICT, "A release is already in progress"));
        page.answer_dialogs(|_| true).await;
        page.test_id("release-now").click().await;
        let error = page.test_id("release-now-error");
        error.appears().await;
        assert_eq!(error.content().await, "A release is already in progress");
        assert_eq!(status(page).attribute("data-status").await.as_deref(), Some("ready"));
        assert!(!page.test_id("release-now").is_disabled().await);
    });
}

#[test]
fn keeps_both_headings_each_with_an_empty_state_line_when_a_set_is_empty() {
    with_tasks(async |app| {
        let headings = ["Release candidates", "Other tasks"];
        let without_candidates = open_repo(app, "example/third").await;
        assert_eq!(without_candidates.css("main h2").contents().await, headings);
        assert_eq!(
            without_candidates.test_id("release-candidates-empty").content().await,
            "No release candidates: a task joins the chain when its PR/MR is approved."
        );
        assert_eq!(status(&without_candidates).count().await, 0);
        assert_eq!(stack(&without_candidates).count().await, 0);
        let others = without_candidates.test_id("other-tasks").css("article h3").contents().await;
        assert_eq!(others, ["#8 Task 8"]);

        let without_others = open_repo(app, "example/fourth").await;
        assert_eq!(without_others.css("main h2").contents().await, headings);
        let empty = without_others.test_id("other-tasks-empty").content().await;
        assert_eq!(empty, "No other tasks in this repository.");
        assert_eq!(stack(&without_others).css("article h3").contents().await, ["#9 Task 9"]);
    });
}

async fn assert_check(page: &Page, title: &str, label: &str, is_approved: bool) {
    let check = card(page, title).test_id("approved-check");
    assert_eq!(check.attribute("aria-label").await.as_deref(), Some(label), "{title}");
    assert_eq!(check.attribute("title").await.as_deref(), Some(label), "{title}");
    assert_eq!(check.attribute("data-approved").await, Some(is_approved.to_string()), "{title}");
    assert!(check.is_visible().await, "{title}");
    assert_eq!(check.style("backgroundColor").await != TRANSPARENT, is_approved, "{title}");
}

fn marks_pool_members_with_an_approved_checkmark(view: &str, checks: usize) {
    with_tasks(async |app| {
        let page = app.open("/tasks").await;
        page.css("article").comes_to_count(9).await;
        page.css("#task-repo-filter").select_label(view).await;
        page.test_id("approved-check").comes_to_count(checks).await;
        assert_check(&page, "#2 Task 2", "Approved", true).await;
        assert_check(&page, "#1 Task 1", REAPPROVAL, false).await;
        for title in ["#4 Task 4", "#5 Task 5"] {
            assert_eq!(card(&page, title).count().await, 1, "{title}");
            assert_eq!(card(&page, title).test_id("approved-check").count().await, 0, "{title}");
        }
    });
}

#[test]
fn marks_pool_members_with_an_approved_checkmark_on_their_tile_in_the_all_repositories_view() {
    marks_pool_members_with_an_approved_checkmark("All repositories", 5);
}

#[test]
fn marks_pool_members_with_an_approved_checkmark_on_their_tile_in_a_repositorys_view() {
    marks_pool_members_with_an_approved_checkmark("example/repo (GitHub)", 3);
}

#[test]
fn keeps_the_checkmark_in_its_needs_approval_again_state_when_a_material_change_withdraws_the_approval() {
    with_repo("example/repo", async |app, page| {
        assert_check(page, "#2 Task 2", "Approved", true).await;
        update(
            app,
            Task {
                approval: None,
                approval_cancelled_at: Some(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
                phase: TaskPhase::WaitingApproval,
                ..second()
            },
        );
        page.css("[data-testid=approved-check][data-approved=false]").comes_to_count(2).await;
        assert_check(page, "#2 Task 2", REAPPROVAL, false).await;
        assert_eq!(status(page).content().await, "Nothing to release: #1 is not approved and ready");
    });
}

#[test]
fn shows_the_checkmark_and_the_tasks_own_cooldown_in_the_task_view() {
    with_tasks(async |app| {
        let page = app.page_with(in_utc()).await;
        let check = page.css("h1 [data-testid=approved-check]");
        for (path, label, cooldown) in [
            (
                "/tasks/2",
                "Approved",
                "It is ready: it releases once every task below it in the chain is ready too. Its own 15 minute \
                 cooldown ended at 00:15.",
            ),
            (
                "/tasks/1",
                REAPPROVAL,
                "It needs approval again, so it and everything stacked on it stay out of the next release.",
            ),
        ] {
            page.goto(path).await;
            check.appears().await;
            assert_eq!(check.attribute("aria-label").await.as_deref(), Some(label));
            assert_eq!(page.test_id("release-cooldown").content().await, cooldown);
        }

        page.goto("/tasks/4").await;
        page.css("h1").with_text("Task 4").appears().await;
        assert_eq!(page.test_id("approved-check").count().await, 0);
    });
}

#[test]
fn keeps_the_selected_repository_when_the_page_is_opened_from_its_url() {
    with_repo("example/other", async |_, page| {
        page.css("article h3").come_to_read(&["#7 Task 7", "#6 Task 6"]).await;
    });
}

#[test]
fn asks_the_server_to_remove_a_task_from_the_stack() {
    with_repo("example/repo", async |app, page| {
        let recorded = Recorded::default();
        let patched = recorded.clone();
        app.serve_with("/api/tasks/2", move |request| {
            patched.record(&request);
            Reply::ok(Task { release_candidate: None, phase: TaskPhase::WaitingApproval, ..second() })
        });
        page.answer_dialogs(|_| true).await;
        stack(page).css("article").nth(1).button("Remove from release").click().await;
        stack(page).css("article h3").come_to_read(&["#1 Task 1", "#3 Task 3"]).await;
        assert_eq!(recorded.bodies("PATCH"), [json!({ "releaseCandidate": "remove" })]);
    });
}
