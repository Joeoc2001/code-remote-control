use std::sync::Arc;

use axum::http::StatusCode;
use crc_protocol::{
    AgentKind, ConfigByStep, ConfigTemplate, PerStep, QuickPrompt, SaveConfigTemplateRequest, Task, TaskPhase,
};
use crc_ui_tests::app::{App, built_in_templates, with_app};
use crc_ui_tests::fixtures::{CREATED_AT, all_steps, configs, github_repos, make_prompt, make_task};
use crc_ui_tests::page::{Find, Page, Role};
use crc_ui_tests::stub::{ApiRequest, Reply};
use crc_ui_tests::until;
use parking_lot::Mutex;
use serde_json::{Value, json};

use crate::Recorded;

const TEMPLATES: &str = "/api/config-templates";

fn split_template() -> ConfigTemplate {
    ConfigTemplate {
        id: "user-split".into(),
        name: "Big reviews".into(),
        config_by_step: PerStep { review: "big".into(), address_comments: "big".into(), ..all_steps("default") },
        built_in: false,
    }
}

struct Backend {
    templates: Mutex<Vec<ConfigTemplate>>,
    recorded: Recorded,
}

impl Backend {
    fn answer(&self, request: ApiRequest) -> Reply {
        self.recorded.record(&request);
        let id = request.segment(2).map(str::to_string);
        let mut templates = self.templates.lock();
        let saved = |id: String| {
            let SaveConfigTemplateRequest { name, config_by_step } = request.body();
            ConfigTemplate { id, name, config_by_step, built_in: false }
        };
        if let "POST" | "PUT" = &*request.method {
            let name = saved(String::new()).name;
            let is_taken = |other: &ConfigTemplate| other.name.eq_ignore_ascii_case(&name);
            if templates.iter().any(|other| Some(&other.id) != id.as_ref() && is_taken(other)) {
                return Reply::error(StatusCode::CONFLICT, format!("A template named '{name}' already exists"));
            }
        }
        match (&*request.method, id) {
            ("GET", None) => Reply::ok(&*templates),
            ("POST", None) => {
                templates.push(saved("created".into()));
                Reply::created(templates.last())
            }
            ("PUT", Some(id)) => {
                let template = templates.iter_mut().find(|template| template.id == id).unwrap();
                *template = saved(id);
                Reply::ok(template)
            }
            ("DELETE", Some(id)) => {
                templates.retain(|template| template.id != id);
                Reply::NoContent
            }
            (method, id) => panic!("unexpected {method} of {id:?}"),
        }
    }
}

fn with_templates(user_templates: Vec<ConfigTemplate>, test: impl AsyncFnOnce(&App, &Recorded)) {
    let stubs =
        [configs(&[("default", AgentKind::Claude), ("big", AgentKind::Antigravity)]), github_repos(&["example/repo"])];
    with_app(stubs, async |app| {
        let templates = [built_in_templates(&["default", "big"]), user_templates].concat();
        let backend = Arc::new(Backend { templates: Mutex::new(templates), recorded: Recorded::default() });
        let recorded = backend.recorded.clone();
        app.serve_with(TEMPLATES, move |request| backend.answer(request));
        test(app, &recorded).await;
    });
}

fn on_the_templates_page(user_templates: Vec<ConfigTemplate>, test: impl AsyncFnOnce(&Page, &Recorded)) {
    with_templates(user_templates, async |app, recorded| {
        let page = app.open("/config-templates").await;
        page.heading("New template").appears().await;
        test(&page, recorded).await;
    });
}

#[test]
fn shows_built_ins_read_only_with_their_per_step_mapping_and_no_edit_or_delete_controls() {
    on_the_templates_page(vec![split_template()], async |page, _| {
        let built_ins = page.region("Built-in templates");
        for name in ["default", "big"] {
            let built_in = built_ins.article(name);
            built_in.exact_text("Built-in").appears().await;
            assert_eq!(built_in.all(Role::Button).count().await, 0, "{name}");
        }
        assert_eq!(page.article("big").text("big · Antigravity").count().await, 6);

        let user = page.article("Big reviews");
        assert_eq!(user.exact_text("Built-in").count().await, 0);
        assert_eq!(user.button("Edit").count().await, 1);
        assert_eq!(user.button("Delete").count().await, 1);
        assert_eq!(user.text("big · Antigravity").count().await, 2);
        assert_eq!(user.text("default · Claude Code").count().await, 4);
    });
}

#[test]
fn creates_a_template_with_a_configuration_chosen_for_each_of_the_six_steps() {
    on_the_templates_page(vec![], async |page, recorded| {
        page.text("No templates saved yet.").appears().await;
        let form = page.region("New template");
        assert_eq!(form.all(Role::Combobox).count().await, 6);
        form.label("Name").fill("  Antigravity fixes  ").await;
        form.combobox("Fix CI").select("big").await;
        form.combobox("Rebase").select("big").await;
        form.button("Create template").click().await;

        page.article("Antigravity fixes").appears().await;
        assert_eq!(form.label("Name").value().await, "");
        assert_eq!(form.combobox("Fix CI").value().await, "default");
        let config_by_step = PerStep { fix_ci: "big".into(), rebase: "big".into(), ..all_steps("default") };
        let expected = json!({ "name": "Antigravity fixes", "configByStep": config_by_step });
        assert_eq!(recorded.bodies("POST"), [expected]);
    });
}

#[test]
fn shows_the_servers_error_when_a_name_is_already_taken() {
    on_the_templates_page(vec![], async |page, _| {
        let form = page.region("New template");
        form.label("Name").fill("Default").await;
        form.button("Create template").click().await;
        form.all(Role::Alert).text("A template named 'Default' already exists").appears().await;
        assert_eq!(form.label("Name").value().await, "Default");
    });
}

#[test]
fn edits_a_user_templates_name_and_mapping() {
    on_the_templates_page(vec![split_template()], async |page, recorded| {
        let editing = page.article("Big reviews");
        editing.button("Edit").click().await;
        assert_eq!(editing.combobox("Review").value().await, "big");
        editing.label("Name").fill("Big everything").await;
        editing.combobox("Implement").select("big").await;
        editing.button("Save template").click().await;

        let saved = page.article("Big everything");
        saved.button("Edit").appears().await;
        assert_eq!(saved.text("big · Antigravity").count().await, 3);
        let config_by_step = PerStep { implement: "big".into(), ..split_template().config_by_step };
        let body = json!({ "name": "Big everything", "configByStep": config_by_step });
        assert_eq!(recorded.of("PUT"), [json!(["/api/config-templates/user-split", body])]);
    });
}

#[test]
fn deletes_a_user_template_after_confirmation() {
    on_the_templates_page(vec![split_template()], async |page, recorded| {
        page.answer_dialogs(|_| true).await;
        page.article("Big reviews").button("Delete").click().await;
        page.article("Big reviews").disappears().await;
        page.text("No templates saved yet.").appears().await;
        assert_eq!(recorded.of("DELETE"), [json!(["/api/config-templates/user-split", null])]);
    });
}

fn on_a_new_text_task(test: impl AsyncFnOnce(&Page), expected_choice: Value) {
    with_templates(vec![split_template()], async |app, _| {
        let recorded = Recorded::default();
        let creates = recorded.clone();
        app.serve_with("/api/tasks/from-text", move |request| {
            creates.record(&request);
            Reply::created(Task { work_item: None, ..make_task("created", TaskPhase::Spawning, CREATED_AT) })
        });
        let page = app.open("/tasks").await;
        page.button("New Task").click().await;
        page.button("From pasted text").click().await;
        page.button("example/repo").click().await;
        page.placeholder("Describe the feature or fix...").fill("Add a widget").await;
        test(&page).await;
        page.exact_button("Create Task").click().await;
        page.all(Role::Status).appears().await;

        let mut expected = json!({ "repoFullName": "example/repo", "repoSource": "github", "text": "Add a widget" });
        expected.as_object_mut().unwrap().extend(expected_choice.as_object().unwrap().clone());
        assert_eq!(recorded.bodies("POST"), [expected]);
    });
}

#[test]
fn defaults_to_the_first_configurations_built_in_template_listed_like_the_configuration_dropdown() {
    let test = async |page: &Page| {
        let picker = page.combobox("Configuration");
        assert_eq!(picker.value().await, "builtin:default");
        let options = picker.css("option").contents().await;
        assert_eq!(options, ["default · Claude Code", "big · Antigravity", "Big reviews", "Custom (one-off)…"]);
        assert_eq!(page.button("▸ Customise per step").count().await, 0);
    };
    on_a_new_text_task(test, json!({ "templateId": "builtin:default" }));
}

#[test]
fn submits_a_chosen_user_template_by_id_and_summarises_its_mapping() {
    let test = async |page: &Page| {
        page.combobox("Configuration").select_label("Big reviews").await;
        let summary = page.test_id("template-summary").content().await;
        assert_eq!(summary, "default (Review: big, Address comments: big)");
    };
    on_a_new_text_task(test, json!({ "templateId": "user-split" }));
}

#[test]
fn switching_to_a_one_off_configuration_starts_from_the_chosen_templates_mapping() {
    let test = async |page: &Page| {
        let picker = page.combobox("Configuration");
        picker.select_label("Big reviews").await;
        picker.select_label("Custom (one-off)…").await;
        assert_eq!(page.combobox("Base for every step").value().await, "default");
        assert_eq!(page.combobox("Review").value().await, "big");
        page.combobox("Fix CI").select("big").await;
    };
    let overrides = json!({ "fix_ci": "big", "review": "big", "address_comments": "big" });
    on_a_new_text_task(test, json!({ "configName": "default", "configByStep": overrides }));
}

fn prompt(id: &str, text: &str, config_by_step: ConfigByStep) -> QuickPrompt {
    QuickPrompt { config_by_step: Some(config_by_step), ..make_prompt(id, text) }
}

#[test]
fn preselects_the_template_whose_mapping_a_prompt_stores_else_a_one_off_with_the_stored_values() {
    with_templates(vec![split_template()], async |app, _| {
        let recorded = Recorded::default();
        let launches = recorded.clone();
        app.serve_with("/api/quick-prompts", move |request| {
            if request.method == "POST" {
                launches.record(&request);
                return Reply::created(Task {
                    work_item: None,
                    ..make_task("launched", TaskPhase::Spawning, CREATED_AT)
                });
            }
            Reply::ok([
                prompt("a", "Matches template", split_template().config_by_step),
                prompt("b", "Matches built-in", all_steps("big")),
                prompt("c", "Matches nothing", PerStep { rebase: "default".into(), ..all_steps("big") }),
            ])
        });
        let page = app.open("/quick-prompts").await;
        let open = async |text: &str| {
            let row = page.article(text);
            row.text("Edit configuration").click().await;
            assert!(row.combobox("Configuration").is_visible().await);
            row
        };

        let template = open("Matches template").await;
        assert_eq!(template.combobox("Configuration").value().await, "user-split");
        page.finishing("POST", "/api/quick-prompts/a/tasks", template.button("Launch now").click()).await;

        let built_in = open("Matches built-in").await;
        assert_eq!(built_in.combobox("Configuration").value().await, "builtin:big");

        let custom = open("Matches nothing").await;
        assert_eq!(custom.combobox("Configuration").value().await, "custom");
        assert_eq!(custom.combobox("Base for every step").value().await, "big");
        assert_eq!(custom.combobox("Rebase").value().await, "default");
        page.finishing("POST", "/api/quick-prompts/c/tasks", custom.button("Launch now").click()).await;

        let one_off = json!({ "configName": "big", "configByStep": { "rebase": "default" } });
        assert_eq!(recorded.bodies("POST"), [json!({ "templateId": "user-split" }), one_off]);
    });
}

#[test]
fn keeps_an_unsaved_configuration_choice_across_a_server_restart_with_unchanged_data() {
    with_templates(vec![split_template()], async |app, _| {
        app.respond("/api/quick-prompts", [prompt("a", "Unsaved choice", all_steps("default"))]);
        let page = app.open("/quick-prompts").await;
        let row = page.article("Unsaved choice");
        row.text("Edit configuration").click().await;
        let picker = row.combobox("Configuration");
        assert_eq!(picker.value().await, "builtin:default");
        picker.select_label("Big reviews").await;
        picker.select_label("Custom (one-off)…").await;
        row.combobox("Fix CI").select("big").await;

        let fetches_before = page.finished("GET", TEMPLATES);
        app.restart().await;
        until("the templates to be refetched", || page.finished("GET", TEMPLATES) > fetches_before).await;
        page.settles().await;

        assert_eq!(picker.value().await, "custom");
        assert_eq!(row.combobox("Fix CI").value().await, "big");
        assert_eq!(row.combobox("Review").value().await, "big");
    });
}
