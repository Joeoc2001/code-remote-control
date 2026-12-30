use std::collections::HashSet;

use axum::http::StatusCode;
use crc_protocol::{
    AgentKind, AppEvent, PerStep, RemovedId, RepoSource, Task, TaskConfigChoice, TaskPhase, WatchRepoRequest,
    WatchedRepo, WatchedRepoPatch,
};
use crc_ui_tests::app::{App, with_app};
use crc_ui_tests::fixtures::{CREATED_AT, all_steps, configs, github_repos, make_review_request_ref, make_task};
use crc_ui_tests::page::{Element, Find, Page, Role};
use crc_ui_tests::stub::{ApiRequest, Reply};
use parking_lot::Mutex;
use serde_json::{Value, json};

use crate::Recorded;

const WATCHES: &str = "/api/watched-repos";

fn make_watch(id: &str, repo_full_name: &str) -> WatchedRepo {
    WatchedRepo {
        id: id.into(),
        repo_source: RepoSource::Github,
        repo_full_name: repo_full_name.into(),
        created_at: CREATED_AT.into(),
        config_by_step: all_steps("default"),
        paused: false,
        seen_review_request_ids: Vec::new(),
        pending_since: Default::default(),
        last_checked_at: None,
        error: None,
    }
}

fn chosen(config: &TaskConfigChoice) -> Option<PerStep<String>> {
    let template = config.template_id.as_ref()?;
    Some(all_steps(template.strip_prefix("builtin:").unwrap()))
}

fn answer(watches: &mut Vec<WatchedRepo>, request: &ApiRequest) -> Reply {
    let index = request.segment(2).map(|id| watches.iter().position(|watch| watch.id == id).unwrap());
    match (&*request.method, index) {
        ("GET", None) => Reply::ok(watches),
        ("POST", None) => {
            let WatchRepoRequest { repo, config } = request.body();
            if repo.repo_full_name == "example/unlistable" {
                return Reply::error(StatusCode::BAD_GATEWAY, "Could not list the open PRs/MRs");
            }
            let config_by_step = chosen(&config).unwrap();
            watches.push(WatchedRepo { config_by_step, ..make_watch("created", &repo.repo_full_name) });
            Reply::created(watches.last())
        }
        ("PATCH", Some(index)) => {
            let WatchedRepoPatch { paused, config } = request.body();
            let watch = &mut watches[index];
            watch.paused = paused.unwrap_or(watch.paused);
            watch.config_by_step = chosen(&config).unwrap_or_else(|| watch.config_by_step.clone());
            Reply::ok(watch)
        }
        ("DELETE", Some(index)) => {
            watches.remove(index);
            Reply::NoContent
        }
        (method, _) => panic!("unexpected {method} {}", request.path),
    }
}

fn with_watches(watches: Vec<WatchedRepo>, test: impl AsyncFnOnce(&App, &Recorded)) {
    let task = Task {
        work_item: None,
        watched_repo_id: Some("a".into()),
        review_request: Some(make_review_request_ref("12", "feature")),
        ..make_task("watched-task", TaskPhase::WaitingCi, CREATED_AT)
    };
    let stubs = [
        configs(&[("default", AgentKind::Claude), ("big", AgentKind::Claude)]),
        github_repos(&["example/repo", "example/other", "example/unlistable"]),
        ("/api/tasks/watched-task", json!(task)),
        ("/api/tasks", json!([task])),
    ];
    with_app(stubs, async |app| {
        let recorded = Recorded::default();
        let mutations = recorded.clone();
        let watches = Mutex::new(watches);
        app.serve_with(WATCHES, move |request| {
            if request.method != "GET" {
                mutations.record(&request);
            }
            answer(&mut watches.lock(), &request)
        });
        test(app, &recorded).await;
    });
}

fn on_the_watched_page(watches: Vec<WatchedRepo>, test: impl AsyncFnOnce(&App, &Page, &Recorded)) {
    with_watches(watches, async |app, mutations| {
        let page = app.open("/watched-repos").await;
        page.region("Watch a repository").appears().await;
        test(app, &page, mutations).await;
    });
}

#[test]
fn lists_watches_with_their_configuration_pending_prs_mrs_last_check_and_error() {
    let watches = vec![
        WatchedRepo {
            config_by_step: PerStep { review: "big".into(), ..all_steps("default") },
            pending_since: [("12".to_string(), "2026-01-02T00:00:00.000Z".to_string())].into_iter().collect(),
            ..make_watch("a", "example/repo")
        },
        WatchedRepo {
            last_checked_at: Some("2026-01-02T00:00:00.000Z".into()),
            error: Some("rate limited".into()),
            ..make_watch("b", "example/other")
        },
    ];
    on_the_watched_page(watches, async |_, page, _| {
        let listed = page.all(Role::Article).attributes("aria-label").await;
        assert_eq!(listed, [Some("example/other".to_string()), Some("example/repo".to_string())]);

        let first = page.article("example/repo");
        assert_eq!(first.test_id("stored-config").content().await, "default (Review: big)");
        let pending = first.test_id("pending").content().await;
        assert!(pending.starts_with("#12 (since ") && pending.ends_with(')'), "{pending}");
        first.exact_text("Never").appears().await;

        let second = page.article("example/other");
        second.text("rate limited").appears().await;
        assert_eq!(second.exact_text("Never").count().await, 0);
        assert_eq!(second.test_id("pending").count().await, 0);
    });
}

#[test]
fn adds_a_watch_with_the_chosen_configuration_and_refuses_a_second_one_for_the_same_repository() {
    on_the_watched_page(vec![], async |_, page, mutations| {
        page.text("No watched repositories yet").appears().await;
        let add = page.button("Watch repository");
        assert!(add.is_disabled().await);
        page.button("example/other").click().await;
        page.combobox("Configuration").select("builtin:big").await;
        add.click().await;
        assert_eq!(page.article("example/other").test_id("stored-config").content().await, "big");
        let body = json!({ "repoFullName": "example/other", "repoSource": "github", "templateId": "builtin:big" });
        assert_eq!(mutations.of("POST"), [json!([WATCHES, body])]);
        assert_eq!(mutations.requests().len(), 1);

        page.button("example/other").click().await;
        page.text("This repository is already watched.").appears().await;
        assert!(add.is_disabled().await);
    });
}

#[test]
fn marks_the_selected_and_hovered_repositories_with_colours_that_differ_from_the_card() {
    on_the_watched_page(vec![], async |_, page, _| {
        let background = async |element: &Element| element.style("backgroundColor").await;
        let pressed = async |element: &Element| element.attribute("aria-pressed").await.unwrap();
        let card = background(&page.region("Watch a repository")).await;
        let selected = page.button("example/other");
        let hovered = page.button("example/repo");
        assert_eq!(pressed(&selected).await, "false");
        let idle = background(&hovered).await;

        selected.click().await;
        hovered.hover().await;

        assert_eq!(pressed(&selected).await, "true");
        assert_eq!(pressed(&hovered).await, "false");
        let colours = [card, idle, background(&selected).await, background(&hovered).await];
        assert_eq!(colours.iter().collect::<HashSet<_>>().len(), colours.len(), "{colours:?}");
    });
}

#[test]
fn shows_the_servers_error_when_a_repository_cannot_be_watched() {
    on_the_watched_page(vec![], async |_, page, _| {
        page.button("example/unlistable").click().await;
        page.button("Watch repository").click().await;
        page.all(Role::Alert).text("Could not list the open PRs/MRs").appears().await;
        assert_eq!(page.all(Role::Article).count().await, 0);
    });
}

#[test]
fn pauses_reconfigures_and_deletes_a_watch() {
    on_the_watched_page(vec![make_watch("a", "example/repo")], async |_, page, mutations| {
        let watch = page.article("example/repo");
        let paused = watch.role(Role::Switch, "Paused");
        paused.click().await;
        watch.text("PRs/MRs opened while paused get a task when you unpause.").appears().await;
        assert!(paused.is_checked().await);

        watch.text("Edit configuration").click().await;
        watch.combobox("Configuration").select("builtin:big").await;
        watch.button("Save configuration").click().await;
        watch.test_id("stored-config").come_to_read(&["big"]).await;

        watch.button("Stop watching").click().await;
        page.text("Stop watching example/repo? Tasks it already started are kept.").appears().await;
        assert_eq!(mutations.requests().len(), 2);
        page.button("Stop watching").last().click().await;
        watch.disappears().await;
        let request = |method: &str, body: Value| (method.to_string(), format!("{WATCHES}/a"), body);
        let expected = [
            request("PATCH", json!({ "paused": true })),
            request("PATCH", json!({ "templateId": "builtin:big" })),
            request("DELETE", Value::Null),
        ];
        assert_eq!(mutations.requests(), expected);
    });
}

#[test]
fn follows_live_updates_from_the_event_stream() {
    on_the_watched_page(vec![make_watch("a", "example/repo")], async |app, page, _| {
        let failing = WatchedRepo { error: Some("Live error".into()), ..make_watch("a", "example/repo") };
        app.send(AppEvent::WatchedRepoUpdated(failing));
        page.article("example/repo").text("Live error").appears().await;
        app.send(AppEvent::WatchedRepoUpdated(make_watch("b", "example/other")));
        page.article("example/other").appears().await;
        app.send(AppEvent::WatchedRepoRemoved(RemovedId { id: "a".into() }));
        page.article("example/repo").disappears().await;
    });
}

fn titles_a_watched_task_by_its_pr_mr_and_links_to_its_watch(path: &str) {
    let watches = vec![make_watch("a", "example/repo"), make_watch("b", "example/other")];
    with_watches(watches, async |app, _| {
        let page = app.open(path).await;
        page.heading("PR #12 feature").appears().await;
        if path != "/tasks" {
            let href = page.link("PR #12 feature").attribute("href").await;
            assert_eq!(href.as_deref(), Some("https://example.test/pull/12"));
        }
        page.css("main").exact_role(Role::Link, "Watched").click().await;
        page.until_path("/watched-repos").await;
        assert!(page.url().ends_with("#a"), "{}", page.url());
        page.article("example/repo").appears().await;
        page.css("article[data-highlighted]").comes_to_count(1).await;
        assert_eq!(page.css("article[data-highlighted]").attribute("id").await.as_deref(), Some("a"));
    });
}

#[test]
fn the_task_list_titles_a_watched_task_by_its_pr_mr_and_links_to_its_watch() {
    titles_a_watched_task_by_its_pr_mr_and_links_to_its_watch("/tasks");
}

#[test]
fn the_task_view_titles_a_watched_task_by_its_pr_mr_and_links_to_its_watch() {
    titles_a_watched_task_by_its_pr_mr_and_links_to_its_watch("/tasks/watched-task");
}
