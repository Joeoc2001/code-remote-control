use axum::http::StatusCode;
use crc_protocol::{
    AgentKind, AppEvent, CreateQuickPromptRequest, PerStep, QuickPrompt, QuickPromptPatch, RemovedId, Task, TaskPhase,
};
use crc_ui_tests::app::{App, with_app};
use crc_ui_tests::fixtures::{CREATED_AT, all_steps, configs, github_repos, make_prompt, make_task};
use crc_ui_tests::page::{Find, Page, Role};
use crc_ui_tests::stub::{ApiRequest, Reply};
use parking_lot::Mutex;
use serde_json::json;

use crate::Recorded;

const PROMPTS: &str = "/api/quick-prompts";
const PROMPT_A: &str = "/api/quick-prompts/a";

fn configured(prompt: QuickPrompt) -> QuickPrompt {
    QuickPrompt { config_by_step: Some(all_steps("default")), ..prompt }
}

fn in_other_repo(prompt: QuickPrompt) -> QuickPrompt {
    QuickPrompt { repo_full_name: "example/other".into(), ..prompt }
}

fn instance(id: &str, prompt_id: &str, phase: TaskPhase, created_at: &str) -> Task {
    Task {
        work_item: None,
        source_text: Some(format!("Instance {id}")),
        quick_prompt_id: Some(prompt_id.into()),
        ..make_task(id, phase, created_at)
    }
}

fn answer(prompts: &mut Vec<QuickPrompt>, request: &ApiRequest) -> Reply {
    let index = request.segment(2).map(|id| prompts.iter().position(|prompt| prompt.id == id).unwrap());
    match (&*request.method, index, request.segment(3)) {
        ("GET", None, None) => Reply::ok(prompts),
        ("POST", None, None) => {
            let CreateQuickPromptRequest { repo, text } = request.body();
            prompts.push(QuickPrompt { repo_full_name: repo.repo_full_name, ..make_prompt("new", text.trim()) });
            Reply::created(prompts.last())
        }
        ("PATCH", Some(index), None) => {
            let QuickPromptPatch { perpetual, config } = request.body();
            let template = config.template_id.as_deref().map(|id| id.strip_prefix("builtin:").unwrap());
            let config_name = template.or(config.config_name.as_deref());
            if perpetual == Some(true) && config_name == Some("big") {
                let error = "Configuration 'big' for step 'review' not found";
                return Reply::error(StatusCode::BAD_REQUEST, error);
            }
            let prompt = &mut prompts[index];
            prompt.perpetual = perpetual.unwrap_or(prompt.perpetual);
            prompt.config_by_step = config_name.map(all_steps).or(prompt.config_by_step.take());
            Reply::ok(prompt)
        }
        ("POST", Some(index), Some("tasks")) => {
            let id = &prompts[index].id;
            Reply::created(instance(&format!("launched-{id}"), id, TaskPhase::Spawning, "2026-03-01T00:00:00.000Z"))
        }
        ("DELETE", Some(index), None) => {
            prompts.remove(index);
            Reply::NoContent
        }
        (method, ..) => panic!("unexpected {method} {}", request.path),
    }
}

fn with_prompts(prompts: Vec<QuickPrompt>, tasks: Vec<Task>, test: impl AsyncFnOnce(&App, &Page, &Recorded)) {
    let stubs = [
        configs(&[("default", AgentKind::Claude), ("big", AgentKind::Antigravity)]),
        github_repos(&["example/repo", "example/other"]),
        ("/api/tasks", json!(tasks)),
    ];
    with_app(stubs, async |app| {
        let recorded = Recorded::default();
        let requests = recorded.clone();
        let prompts = Mutex::new(prompts);
        app.serve_with(PROMPTS, move |request| {
            requests.record(&request);
            answer(&mut prompts.lock(), &request)
        });
        let page = app.open("/quick-prompts").await;
        page.heading("Code Remote Control").appears().await;
        test(app, &page, &recorded).await;
    });
}

#[test]
fn lists_every_repositorys_quick_prompts_grouped_by_repository_with_their_state() {
    let prompts = vec![
        QuickPrompt {
            perpetual: true,
            config_by_step: Some(PerStep { review: "big".into(), ..all_steps("default") }),
            last_launched_at: Some("2026-02-01T00:00:00.000Z".into()),
            ..make_prompt("a", "Bump dependencies")
        },
        configured(QuickPrompt {
            perpetual: true,
            review_request_ids: vec!["12".into()],
            ..make_prompt("b", "Waiting prompt")
        }),
        in_other_repo(QuickPrompt {
            error: Some("Configuration 'retired' for step 'review' not found".into()),
            ..make_prompt("c", "Other repo prompt")
        }),
    ];
    let tasks = vec![
        instance("old", "a", TaskPhase::Merged, CREATED_AT),
        instance("new", "a", TaskPhase::Failed, "2026-02-01T00:00:00.000Z"),
    ];
    with_prompts(prompts, tasks, async |_, page, _| {
        let first = page.article("Bump dependencies");
        first.appears().await;
        assert_eq!(page.css("main section h2").contents().await, ["GHexample/other", "GHexample/repo"]);
        let in_repo = page.region("example/repo").all(Role::Article).attributes("aria-label").await;
        assert_eq!(in_repo, [Some("Bump dependencies".to_string()), Some("Waiting prompt".to_string())]);

        assert!(first.role(Role::Switch, "Perpetual").is_checked().await);
        assert_eq!(first.test_id("stored-config").content().await, "default (Review: big)");
        let last_task = first.link("Instance new").attribute("href").await;
        assert_eq!(last_task.as_deref(), Some("/tasks/new"));
        first.exact_text("Failed").appears().await;
        first.text("Blocked: the last task failed — resume or delete it to continue").appears().await;
        assert_eq!(first.exact_text("Never").count().await, 0);

        let waiting = page.article("Waiting prompt");
        waiting.text("Waiting for open PR/MR #12 to close").appears().await;
        assert_eq!(waiting.exact_text("None").count().await, 1);

        let other = page.article("Other repo prompt");
        assert!(!other.role(Role::Switch, "Perpetual").is_checked().await);
        assert_eq!(other.test_id("stored-config").content().await, "No configuration stored yet");
        other.text("Configuration 'retired' for step 'review' not found").appears().await;
        assert_eq!(other.exact_text("Never").count().await, 1);
    });
}

#[test]
fn blocks_on_an_older_unfinished_instance_even_when_the_newest_one_merged() {
    let prompt = configured(QuickPrompt { perpetual: true, ..make_prompt("a", "Older failure") });
    let tasks = vec![
        instance("older", "a", TaskPhase::Failed, CREATED_AT),
        instance("newer", "a", TaskPhase::Merged, "2026-02-01T00:00:00.000Z"),
    ];
    with_prompts(vec![prompt], tasks, async |_, page, _| {
        let prompt = page.article("Older failure");
        prompt.text("Blocked: the last task failed — resume or delete it to continue").appears().await;
        assert_eq!(prompt.text("Launching on the next scheduler tick").count().await, 0);
        let newest = prompt.link("Instance newer").attribute("href").await;
        assert_eq!(newest.as_deref(), Some("/tasks/newer"));
        let blocking = prompt.link("Blocking task").attribute("href").await;
        assert_eq!(blocking.as_deref(), Some("/tasks/older"));
    });
}

#[test]
fn toggles_perpetual_on_with_the_chosen_configuration_and_off_again() {
    with_prompts(vec![make_prompt("a", "Toggle me")], vec![], async |_, page, requests| {
        let prompt = page.article("Toggle me");
        let toggle = prompt.role(Role::Switch, "Perpetual");

        toggle.click().await;
        toggle.becomes_checked().await;
        prompt.text("Launching on the next scheduler tick").appears().await;
        assert_eq!(prompt.test_id("stored-config").content().await, "default");

        toggle.click().await;
        toggle.becomes_unchecked().await;
        let expected = [
            json!([PROMPT_A, { "perpetual": true, "templateId": "builtin:default" }]),
            json!([PROMPT_A, { "perpetual": false }]),
        ];
        assert_eq!(requests.of("PATCH"), expected);
    });
}

#[test]
fn shows_the_servers_error_when_perpetual_cannot_be_turned_on() {
    let prompt = QuickPrompt {
        config_by_step: Some(PerStep { create_issue: "big".into(), ..all_steps("default") }),
        ..make_prompt("a", "Bad config")
    };
    with_prompts(vec![prompt], vec![], async |_, page, _| {
        let prompt = page.article("Bad config");
        prompt.role(Role::Switch, "Perpetual").click().await;
        prompt.all(Role::Alert).text("Configuration 'big' for step 'review' not found").appears().await;
        assert!(!prompt.role(Role::Switch, "Perpetual").is_checked().await);
    });
}

#[test]
fn edits_the_stored_configuration() {
    with_prompts(vec![configured(make_prompt("a", "Configure me"))], vec![], async |_, page, requests| {
        let prompt = page.article("Configure me");
        prompt.text("Edit configuration").click().await;
        prompt.combobox("Configuration").select("builtin:big").await;
        prompt.button("Save configuration").click().await;
        prompt.test_id("stored-config").come_to_read(&["big"]).await;
        assert_eq!(requests.bodies("PATCH"), [json!({ "templateId": "builtin:big" })]);
    });
}

#[test]
fn keeps_per_step_overrides_that_arrive_from_the_event_stream_when_saving_the_configuration() {
    let stored = configured(make_prompt("a", "Overridden elsewhere"));
    with_prompts(vec![stored.clone()], vec![], async |app, page, requests| {
        let prompt = page.article("Overridden elsewhere");
        prompt.text("Edit configuration").click().await;
        assert_eq!(prompt.combobox("Review").count().await, 0);

        let overridden = PerStep { review: "big".into(), ..all_steps("default") };
        app.send(AppEvent::QuickPromptUpdated(QuickPrompt { config_by_step: Some(overridden), ..stored }));
        prompt.test_id("stored-config").come_to_read(&["default (Review: big)"]).await;
        assert_eq!(prompt.combobox("Review").value().await, "big");

        page.finishing("PATCH", PROMPT_A, prompt.button("Save configuration").click()).await;
        let expected = json!({ "configName": "default", "configByStep": { "review": "big" } });
        assert_eq!(requests.bodies("PATCH"), [expected]);
    });
}

#[test]
fn launches_an_instance_now_and_shows_it_as_the_last_task() {
    let tasks = vec![instance("older", "a", TaskPhase::Merged, CREATED_AT)];
    with_prompts(vec![make_prompt("a", "Launch me")], tasks, async |_, page, requests| {
        let prompt = page.article("Launch me");
        prompt.link("Instance older").appears().await;
        prompt.button("Launch now").click().await;
        prompt.link("Instance launched-a").appears().await;
        let expected = json!([format!("{PROMPT_A}/tasks"), { "templateId": "builtin:default" }]);
        assert_eq!(requests.of("POST"), [expected]);
    });
}

#[test]
fn deletes_a_quick_prompt_after_confirmation() {
    let prompts = vec![make_prompt("a", "Delete me"), make_prompt("b", "Keep me")];
    with_prompts(prompts, vec![], async |_, page, requests| {
        page.answer_dialogs(|_| true).await;
        page.article("Delete me").button("Delete").click().await;
        page.article("Delete me").disappears().await;
        page.article("Keep me").appears().await;
        assert_eq!(requests.of("DELETE"), [json!([PROMPT_A, null])]);
    });
}

#[test]
fn filters_by_repository_and_saves_a_new_quick_prompt_for_the_selected_one() {
    let prompts = vec![make_prompt("a", "Repo prompt"), in_other_repo(make_prompt("b", "Other prompt"))];
    with_prompts(prompts, vec![], async |_, page, requests| {
        page.button("example/other").click().await;
        page.article("Repo prompt").disappears().await;
        page.article("Other prompt").appears().await;

        page.label("New quick-prompt").fill("  Brand new  ").await;
        page.button("Save prompt").click().await;
        page.article("Brand new").appears().await;
        let expected = json!({ "repoFullName": "example/other", "repoSource": "github", "text": "Brand new" });
        assert_eq!(requests.bodies("POST"), [expected]);

        page.button("Show all repositories").click().await;
        page.article("Repo prompt").appears().await;
    });
}

#[test]
fn follows_live_quick_prompt_and_task_updates_from_the_event_stream() {
    let prompts = vec![make_prompt("live", "Live prompt"), make_prompt("gone", "Gone soon")];
    with_prompts(prompts, vec![], async |app, page, _| {
        let live = page.article("Live prompt");
        live.appears().await;

        let updated =
            QuickPrompt { perpetual: true, error: Some("Live error".into()), ..make_prompt("live", "Live prompt") };
        app.send(AppEvent::QuickPromptUpdated(configured(updated)));
        live.text("Live error").appears().await;
        assert!(live.role(Role::Switch, "Perpetual").is_checked().await);

        let relaunched = instance("relaunched", "live", TaskPhase::AgentRunning, "2026-04-01T00:00:00.000Z");
        app.send(AppEvent::TaskUpdated(Box::new(relaunched)));
        live.link("Instance relaunched").appears().await;
        live.text("Relaunches once the current task has merged and its issue is closed").appears().await;

        app.send(AppEvent::QuickPromptUpdated(in_other_repo(make_prompt("fresh", "Fresh prompt"))));
        page.article("Fresh prompt").appears().await;

        app.send(AppEvent::QuickPromptRemoved(RemovedId { id: "gone".into() }));
        page.article("Gone soon").disappears().await;
    });
}
