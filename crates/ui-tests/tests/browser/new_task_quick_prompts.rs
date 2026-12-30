use std::sync::Arc;

use axum::http::StatusCode;
use crc_protocol::{CreateQuickPromptRequest, QuickPrompt, Task, TaskPhase};
use crc_ui_tests::app::with_app;
use crc_ui_tests::fixtures::{CREATED_AT, github_repos, make_prompt, make_task};
use crc_ui_tests::page::{Element, Find, Page, Role};
use crc_ui_tests::stub::{ApiRequest, Reply};
use parking_lot::Mutex;
use percent_encoding::percent_decode_str;
use serde_json::json;

use crate::Recorded;

const PROMPTS: &str = "/api/quick-prompts";

#[derive(Default)]
struct Backend {
    prompts: Mutex<Vec<QuickPrompt>>,
    recorded: Recorded,
}

impl Backend {
    fn texts(&self) -> Vec<String> {
        self.prompts.lock().iter().map(|prompt| prompt.text.clone()).collect()
    }

    fn answer(&self, request: ApiRequest) -> Reply {
        self.recorded.record(&request);
        let mut prompts = self.prompts.lock();
        match (&*request.method, request.segment(2), request.segment(3)) {
            ("GET", None, None) => {
                let query = percent_decode_str(request.query.as_deref().unwrap()).decode_utf8().unwrap();
                let is_listed = |prompt: &&QuickPrompt| {
                    query == format!("repoFullName={}&repoSource=github", prompt.repo_full_name)
                };
                Reply::ok(prompts.iter().filter(is_listed).collect::<Vec<_>>())
            }
            ("POST", None, None) => {
                let CreateQuickPromptRequest { repo, text } = request.body();
                let text = text.trim();
                if prompts.iter().any(|prompt| prompt.repo_full_name == repo.repo_full_name && prompt.text == text) {
                    let error = "This quick-prompt already exists for the repository";
                    return Reply::error(StatusCode::CONFLICT, error);
                }
                prompts.push(QuickPrompt { repo_full_name: repo.repo_full_name, ..make_prompt("saved", text) });
                Reply::created(prompts.last())
            }
            ("POST", Some(id), Some("tasks")) => {
                let prompt = prompts.iter().find(|prompt| prompt.id == id).unwrap();
                Reply::created(Task {
                    work_item: None,
                    source_text: Some(prompt.text.clone()),
                    quick_prompt_id: Some(id.into()),
                    ..make_task("quick", TaskPhase::Spawning, CREATED_AT)
                })
            }
            ("DELETE", Some(id), None) => {
                prompts.retain(|prompt| prompt.id != id);
                Reply::NoContent
            }
            (method, ..) => panic!("unexpected {method} {}", request.path),
        }
    }
}

fn with_modal(prompts: Vec<QuickPrompt>, test: impl AsyncFnOnce(&Page, &Backend)) {
    with_app([github_repos(&["example/repo", "example/other"])], async |app| {
        let backend = Arc::new(Backend { prompts: Mutex::new(prompts), recorded: Recorded::default() });
        app.serve_with(PROMPTS, {
            let backend = backend.clone();
            move |request| backend.answer(request)
        });
        let page = app.open("/tasks").await;
        page.button("New Task").click().await;
        page.button("From quick-prompt").appears().await;
        test(&page, &backend).await;
    });
}

fn create_button(page: &Page) -> Element {
    page.exact_button("Create Task")
}

async fn prompt_texts(page: &Page) -> Vec<String> {
    page.role(Role::Radiogroup, "Quick-prompts").css("label").contents().await
}

#[test]
fn offers_four_modes_and_asks_for_a_repository_before_showing_quick_prompts() {
    with_modal(vec![], async |page, backend| {
        let modes = page.button("From ").contents().await;
        assert_eq!(modes, ["From work items", "From pasted text", "From quick-prompt", "From open PR/MR"]);

        page.button("From quick-prompt").click().await;
        page.text("Select a repository first.").appears().await;
        assert!(create_button(page).is_disabled().await);
        assert_eq!(backend.recorded.requests(), []);
    });
}

#[test]
fn saves_a_quick_prompt_and_launches_a_task_linked_to_it() {
    with_modal(vec![], async |page, backend| {
        page.button("From quick-prompt").click().await;
        page.button("example/repo").click().await;
        page.text("No quick-prompts saved for this repository yet.").appears().await;
        assert!(create_button(page).is_disabled().await);

        page.label("New quick-prompt").fill("  Bump all dependencies  ").await;
        page.button("Save prompt").click().await;
        let radio = page.radio("Bump all dependencies");
        radio.appears().await;
        assert!(radio.is_checked().await);
        assert_eq!(page.label("New quick-prompt").value().await, "");
        let listing = format!("{PROMPTS}?repoFullName=example%2Frepo&repoSource=github");
        assert_eq!(backend.recorded.of("GET"), [json!([listing, null])]);
        assert_eq!(backend.recorded.of("POST").len(), 1);
        assert_eq!(backend.texts(), ["Bump all dependencies"]);

        page.combobox("Configuration").select_label("Custom (one-off)…").await;
        page.button("▸ Customise per step").click().await;
        page.combobox("Create issue").appears().await;

        create_button(page).click().await;
        let notice = page.all(Role::Status);
        notice.appears().await;
        assert_eq!(notice.content().await, "Created task for \"Bump all dependencies\"");
        assert!(page.heading("New Task").is_visible().await);
        assert!(radio.is_checked().await);
        assert!(page.combobox("Create issue").is_visible().await);
        assert!(!create_button(page).is_disabled().await);

        let launches = format!("{PROMPTS}/saved/tasks");
        page.finishing("POST", &launches, create_button(page).click()).await;
        notice.appears().await;
        let launch = json!([launches, { "configName": "default", "configByStep": {} }]);
        assert_eq!(backend.recorded.of("POST")[1..], [launch.clone(), launch]);

        page.exact_button("Close").click().await;
        page.heading("New Task").disappears().await;
        page.exact_role(Role::Link, "Quick-prompt").first().appears().await;
    });
}

#[test]
fn selects_among_saved_quick_prompts_and_removes_them() {
    let prompts = vec![make_prompt("first", "First prompt"), make_prompt("second", "Second prompt")];
    with_modal(prompts, async |page, backend| {
        page.button("From quick-prompt").click().await;
        page.button("example/repo").click().await;
        page.radio("First prompt").appears().await;
        assert_eq!(prompt_texts(page).await, ["First prompt", "Second prompt"]);
        assert!(create_button(page).is_disabled().await);

        page.radio("Second prompt").check().await;
        assert!(!create_button(page).is_disabled().await);

        page.button("Remove quick-prompt").nth(1).click().await;
        page.radio("Second prompt").disappears().await;
        assert_eq!(prompt_texts(page).await, ["First prompt"]);
        assert!(create_button(page).is_disabled().await);
        assert_eq!(backend.recorded.of("DELETE"), [json!([format!("{PROMPTS}/second"), null])]);
        assert_eq!(backend.texts(), ["First prompt"]);
    });
}

#[test]
fn shows_only_the_selected_repositorys_quick_prompts() {
    let elsewhere = QuickPrompt { repo_full_name: "example/other".into(), ..make_prompt("other", "Other prompt") };
    with_modal(vec![make_prompt("repo", "Repo prompt"), elsewhere], async |page, _| {
        page.button("From quick-prompt").click().await;
        page.button("example/repo").click().await;
        page.radio("Repo prompt").check().await;

        page.button("example/other").click().await;
        page.radio("Other prompt").appears().await;
        assert_eq!(prompt_texts(page).await, ["Other prompt"]);
        assert!(!page.radio("Other prompt").is_checked().await);
        assert!(create_button(page).is_disabled().await);
    });
}

#[test]
fn saves_pasted_text_as_a_quick_prompt_and_reports_duplicates() {
    with_modal(vec![make_prompt("existing", "Already saved")], async |page, backend| {
        page.button("example/repo").click().await;
        page.button("From pasted text").click().await;
        let text = page.placeholder("Describe the feature or fix...");
        text.fill("Add dark mode").await;
        page.button("Save as quick-prompt").click().await;
        page.button("Saved as quick-prompt").appears().await;
        assert!(page.button("Saved as quick-prompt").is_disabled().await);

        text.fill("Already saved").await;
        page.button("Save as quick-prompt").click().await;
        page.text("This quick-prompt already exists for the repository").appears().await;

        page.button("From quick-prompt").click().await;
        page.radio("Add dark mode").appears().await;
        assert_eq!(prompt_texts(page).await, ["Already saved", "Add dark mode"]);
        assert!(!backend.recorded.of("POST").iter().any(|post| post[0] != PROMPTS), "nothing was launched");
    });
}

#[test]
fn marks_perpetual_quick_prompts_in_the_list() {
    let forever = QuickPrompt { perpetual: true, ..make_prompt("forever", "Forever prompt") };
    with_modal(vec![forever, make_prompt("once", "One-off prompt")], async |page, _| {
        page.button("From quick-prompt").click().await;
        page.button("example/repo").click().await;
        page.radio("Forever prompt").appears().await;

        let rows = page.role(Role::Radiogroup, "Quick-prompts").css(":scope > div");
        assert_eq!(rows.count().await, 2);
        assert_eq!(rows.nth(0).exact_text("Perpetual").count().await, 1);
        assert_eq!(rows.nth(1).exact_text("Perpetual").count().await, 0);
        assert_eq!(prompt_texts(page).await, ["Forever prompt", "One-off prompt"]);
    });
}
