use crc_protocol::{AppEvent, QuickPrompt, RemovedId, RepoRef, RepoSource, TaskPhase};

use super::*;
use crate::testing::fakes::Op;

const PATH: &str = "/api/quick-prompts";

fn prompt_body(fields: Value) -> Value {
    merged(json!({ "repoSource": "github", "repoFullName": "acme/widgets", "text": "Prompt" }), fields)
}

fn instance(prompt: &QuickPrompt, phase: TaskPhase) -> Task {
    Task { id: format!("instance-{phase}"), quick_prompt_id: Some(prompt.id.clone()), phase, ..fixtures::text_task() }
}

impl Api {
    fn add_prompt(&self) -> QuickPrompt {
        let prompt = self.harness.deps.quick_prompts.add(&fixtures::repo(), "Prompt");
        self.harness.events();
        prompt
    }

    fn edit_prompt(&self, id: &str, change: impl FnOnce(&mut QuickPrompt)) {
        self.harness.deps.quick_prompts.update(id, change).unwrap();
        self.harness.events();
    }

    async fn patch_prompt(&self, id: &str, body: Value) -> Reply {
        self.patch(&format!("{PATH}/{id}"), body).await
    }

    async fn launch(&self, id: &str, body: Value) -> Reply {
        self.post(&format!("{PATH}/{id}/tasks"), body).await
    }
}

#[tokio::test]
async fn creates_lists_and_deletes_quick_prompts_for_a_repository_broadcasting_each_change() {
    let api = Api::new([]);
    let created = api.post(PATH, prompt_body(json!({ "text": "  Bump deps \n" }))).await;
    assert_eq!(created.status, 201);
    let prompt: QuickPrompt = serde_json::from_value(created.json()).unwrap();
    assert_eq!(prompt.text, "Bump deps");
    assert_eq!((prompt.repo_source, prompt.repo_full_name.as_str()), (RepoSource::Github, "acme/widgets"));
    assert!(!prompt.perpetual);
    assert_eq!(api.harness.events(), [AppEvent::QuickPromptUpdated(prompt.clone())]);

    api.get(&format!("{PATH}?repoSource=github&repoFullName=acme%2Fwidgets")).await.assert(200, json!([prompt]));
    api.get(&format!("{PATH}?repoSource=gitlab&repoFullName=acme%2Fwidgets")).await.assert(200, json!([]));

    api.delete(&format!("{PATH}/{}", prompt.id)).await.assert_no_content();
    assert_eq!(api.harness.events(), [AppEvent::QuickPromptRemoved(RemovedId { id: prompt.id })]);
    api.get(&format!("{PATH}?repoSource=github&repoFullName=acme%2Fwidgets")).await.assert(200, json!([]));
}

#[tokio::test]
async fn lists_every_repositorys_quick_prompts_when_no_repository_is_given() {
    let api = Api::new([]);
    let github = api.add_prompt();
    let gitlab_repo = RepoRef { repo_source: RepoSource::Gitlab, repo_full_name: "group/sub/all-b".into() };
    let gitlab = api.harness.deps.quick_prompts.add(&gitlab_repo, "B prompt");
    api.get(PATH).await.assert(200, json!([github, gitlab]));
}

#[tokio::test]
async fn rejects_duplicate_text_for_the_same_repository_with_409_but_allows_it_elsewhere() {
    let api = Api::new([]);
    assert_eq!(api.post(PATH, prompt_body(json!({}))).await.status, 201);
    api.post(PATH, prompt_body(json!({ "text": " Prompt " })))
        .await
        .assert_error(409, "This quick-prompt already exists for the repository");
    assert_eq!(api.post(PATH, prompt_body(json!({ "repoSource": "gitlab" }))).await.status, 201);
    assert_eq!(api.harness.deps.quick_prompts.list(&fixtures::repo()).len(), 1);
}

#[tokio::test]
async fn rejects_empty_or_missing_text() {
    let api = Api::new([]);
    let without_text = json!({ "repoSource": "github", "repoFullName": "acme/widgets" });
    for body in [
        prompt_body(json!({ "text": "" })),
        prompt_body(json!({ "text": "   \n" })),
        prompt_body(json!({ "text": 42 })),
        without_text,
    ] {
        api.post(PATH, body).await.assert_error(400, "text must be a non-empty string");
    }
    assert!(api.harness.deps.quick_prompts.list_all().is_empty());
}

#[tokio::test]
async fn validates_the_repository_when_listing_one_repository_or_creating() {
    let api = Api::new([]);
    for (source, name, error) in [
        ("bitbucket", "owner/repo", "repoSource must be 'github' or 'gitlab'"),
        ("github", "not-a-repo", "GitHub repoFullName must be in owner/repo format"),
        ("github", "", "repoFullName is required"),
    ] {
        api.get(&format!("{PATH}?repoSource={source}&repoFullName={name}")).await.assert_error(400, error);
        let body = prompt_body(json!({ "repoSource": source, "repoFullName": name }));
        api.post(PATH, body).await.assert_error(400, error);
    }
    api.get(&format!("{PATH}?repoSource=github")).await.assert_error(400, "repoFullName is required");
}

#[tokio::test]
async fn returns_404_for_an_unknown_quick_prompt_on_every_per_prompt_endpoint() {
    let api = Api::new([]);
    let error = "Quick-prompt not found";
    api.delete(&format!("{PATH}/unknown")).await.assert_error(404, error);
    api.patch_prompt("unknown", json!({ "perpetual": false })).await.assert_error(404, error);
    api.launch("unknown", json!({ "configName": "default" })).await.assert_error(404, error);
    assert_eq!(api.harness.events(), []);
}

#[tokio::test]
async fn turns_perpetual_on_with_a_configuration_then_off_again_persisting_both() {
    let api = Api::new([]);
    let id = api.add_prompt().id;
    api.edit_prompt(&id, |prompt| prompt.error = Some("stale error".into()));
    let config = all_steps("default", &[(TaskStep::Implement, "big")]);

    let body = json!({ "perpetual": true, "configName": "default", "configByStep": { "implement": "big" } });
    let on = api.patch_prompt(&id, body).await;
    let stored = api.harness.prompt(&id);
    on.assert(200, json!(stored));
    assert_eq!((stored.perpetual, &stored.config_by_step, &stored.error), (true, &Some(config.clone()), &None));
    assert_eq!(api.harness.events(), [AppEvent::QuickPromptUpdated(stored)]);

    let off = api.patch_prompt(&id, json!({ "perpetual": false })).await;
    let stored = api.harness.prompt(&id);
    off.assert(200, json!(stored));
    assert_eq!((stored.perpetual, stored.config_by_step), (false, Some(config)));
}

#[tokio::test]
async fn changes_the_stored_configuration_alone_or_patches_single_steps_of_it() {
    let api = Api::new([]);
    let id = api.add_prompt().id;
    api.patch_prompt(&id, json!({ "configByStep": { "review": "big" } }))
        .await
        .assert_error(400, "configName is required when the quick-prompt has no stored configuration");

    assert_eq!(api.patch_prompt(&id, json!({ "configName": "big" })).await.status, 200);
    let stored = api.harness.prompt(&id);
    assert_eq!((stored.perpetual, stored.config_by_step), (false, Some(all_steps("big", &[]))));

    assert_eq!(api.patch_prompt(&id, json!({ "configByStep": { "review": "default" } })).await.status, 200);
    let expected = all_steps("big", &[(TaskStep::Review, "default")]);
    assert_eq!(api.harness.prompt(&id).config_by_step, Some(expected));
}

#[tokio::test]
async fn stores_a_templates_mapping_as_the_prompts_configuration() {
    let api = Api::new([]);
    let split = all_steps("default", &[(TaskStep::Review, "big")]);
    let template = api.app.templates.add("Split", split.clone());
    let id = api.add_prompt().id;

    let updated = api.patch_prompt(&id, json!({ "templateId": template.id, "perpetual": true })).await;
    assert_eq!(updated.status, 200);
    let stored = api.harness.prompt(&id);
    assert_eq!((stored.perpetual, stored.config_by_step), (true, Some(split.clone())));

    api.app.templates.update(&template.id, None, Some(all_steps("big", &[])));
    assert_eq!(api.harness.prompt(&id).config_by_step, Some(split));
}

#[tokio::test]
async fn refuses_to_make_a_prompt_perpetual_without_a_configuration() {
    let api = Api::new([]);
    let id = api.add_prompt().id;
    api.patch_prompt(&id, json!({ "perpetual": true }))
        .await
        .assert_error(400, "configName is required to make a quick-prompt perpetual");
    assert!(!api.harness.prompt(&id).perpetual);
}

#[tokio::test]
async fn refuses_to_make_a_prompt_perpetual_when_its_stored_configuration_no_longer_exists() {
    let api = Api::new([]);
    let id = api.add_prompt().id;
    api.edit_prompt(&id, |prompt| {
        prompt.config_by_step = Some(all_steps("default", &[(TaskStep::FixCi, "retired")]));
    });
    api.patch_prompt(&id, json!({ "perpetual": true }))
        .await
        .assert_error(400, "Configuration 'retired' for step 'fix_ci' not found");
    assert!(!api.harness.prompt(&id).perpetual);
}

#[tokio::test]
async fn validates_the_request_body() {
    let api = Api::new([]);
    let prompt = api.add_prompt();
    for (body, error) in [
        (json!({}), "Provide perpetual, templateId, configName or configByStep"),
        (
            json!({ "templateId": "builtin:big", "configName": "big" }),
            "Provide exactly one of templateId or configName",
        ),
        (json!({ "templateId": "unknown" }), "Configuration template 'unknown' not found"),
        (
            json!({ "templateId": "builtin:big", "configByStep": { "review": "default" } }),
            "configByStep cannot be combined with templateId",
        ),
        (json!({ "perpetual": "yes", "configName": "default" }), "perpetual must be a boolean"),
        (json!({ "perpetual": true, "configName": "missing" }), "Configuration 'missing' not found"),
        (
            json!({ "configName": "default", "configByStep": { "bogus": "default" } }),
            "Unknown task step 'bogus' in configByStep",
        ),
        (
            json!({ "configName": "default", "configByStep": { "review": "missing" } }),
            "Configuration 'missing' for step 'review' not found",
        ),
        (
            json!({ "configName": "default", "configByStep": ["default"] }),
            "configByStep must be an object mapping steps to configuration names",
        ),
    ] {
        api.patch_prompt(&prompt.id, body).await.assert_error(400, error);
    }
    assert_eq!(api.harness.prompt(&prompt.id), prompt);
    assert_eq!(api.harness.events(), []);
}

#[tokio::test]
async fn keeps_a_configuration_stored_while_a_perpetual_change_was_loading() {
    let api = Api::new([]);
    let id = api.add_prompt().id;
    let changed_id = id.clone();
    api.harness.during(Op::LoadConfigurations, move |deps| {
        deps.quick_prompts.update(&changed_id, |prompt| prompt.config_by_step = Some(all_steps("big", &[])));
    });
    assert_eq!(api.patch_prompt(&id, json!({ "perpetual": true })).await.status, 200);
    let stored = api.harness.prompt(&id);
    assert_eq!((stored.perpetual, stored.config_by_step), (true, Some(all_steps("big", &[]))));
}

#[tokio::test]
async fn starts_no_task_for_a_prompt_deleted_while_its_launch_was_loading() {
    let api = Api::new([]);
    let id = api.add_prompt().id;
    let deleted_id = id.clone();
    api.harness.during(Op::LoadConfigurations, move |deps| {
        deps.quick_prompts.remove(&deleted_id);
    });
    api.launch(&id, json!({ "configName": "default" })).await.assert_error(500, "Failed to launch quick-prompt");
    assert_eq!(api.task_ids(), [""; 0]);
}

#[tokio::test]
async fn launches_a_task_linked_to_the_quick_prompt_and_stores_the_configuration_on_the_prompt() {
    let api = Api::new([]);
    let repo = RepoRef { repo_source: RepoSource::Gitlab, repo_full_name: "group/sub/launch".into() };
    let id = api.harness.deps.quick_prompts.add(&repo, "Refresh the changelog").id;
    api.harness.events();

    let config = all_steps("default", &[(TaskStep::Implement, "big")]);
    let launched = api.launch(&id, json!({ "configName": "default", "configByStep": { "implement": "big" } })).await;
    assert_eq!(launched.status, 201);
    let task = launched.task();
    assert_eq!(task, api.harness.only_task());
    assert_eq!(task.quick_prompt_id.as_ref(), Some(&id));
    assert_eq!(task.source_text.as_deref(), Some("Refresh the changelog"));
    assert_eq!(task.work_item, None);
    assert_eq!(task.repo(), repo);
    assert_eq!(task.phase, TaskPhase::Spawning);
    assert_eq!(task.config_by_step, config);
    assert_eq!(task.created_at, fixtures::NOW);

    let stored = api.harness.prompt(&id);
    assert_eq!(stored.config_by_step, Some(config));
    assert_eq!(stored.last_launched_at.as_deref(), Some(fixtures::NOW));
    assert!(!stored.perpetual);
    assert_eq!(api.harness.events(), [AppEvent::TaskUpdated(Box::new(task)), AppEvent::QuickPromptUpdated(stored)]);
}

#[tokio::test]
async fn lets_a_non_perpetual_prompt_launch_while_another_instance_is_still_running() {
    let api = Api::new([]);
    let prompt = api.add_prompt();
    api.harness.deps.store.insert(instance(&prompt, TaskPhase::AgentRunning));
    assert_eq!(api.launch(&prompt.id, json!({ "configName": "default" })).await.status, 201);
}

#[tokio::test]
async fn refuses_a_second_instance_of_a_perpetual_prompt_until_the_last_one_has_merged() {
    let api = Api::new([]);
    let prompt = api.add_prompt();
    api.edit_prompt(&prompt.id, |prompt| {
        prompt.perpetual = true;
        prompt.config_by_step = Some(all_steps("default", &[]));
    });
    let store = &api.harness.deps.store;
    for phase in [TaskPhase::AgentRunning, TaskPhase::CheckingClosure, TaskPhase::Paused, TaskPhase::Failed] {
        let instance = instance(&prompt, phase);
        store.insert(instance.clone());
        let error = format!(
            "This perpetual quick-prompt already has an unfinished task ({}, {phase}); resume or delete it first",
            instance.id
        );
        api.launch(&prompt.id, json!({ "configName": "default" })).await.assert_error(409, &error);
        store.remove(&instance.id);
    }
    store.insert(instance(&prompt, TaskPhase::Merged));
    assert_eq!(api.launch(&prompt.id, json!({ "configName": "default" })).await.status, 201);
}

#[tokio::test]
async fn launches_with_a_user_templates_mapping_or_a_built_ins_which_matches_config_name_alone() {
    let api = Api::new([]);
    let mapping = all_steps("default", &[(TaskStep::Review, "big"), (TaskStep::AddressComments, "big")]);
    let template = api.app.templates.add("Big reviews", mapping.clone());
    let id = api.add_prompt().id;

    let from_template = api.launch(&id, json!({ "templateId": template.id })).await;
    assert_eq!(from_template.status, 201);
    assert_eq!(from_template.task().config_by_step, mapping);
    assert_eq!(api.harness.prompt(&id).config_by_step, Some(mapping));

    for body in [json!({ "templateId": "builtin:big" }), json!({ "configName": "big" })] {
        assert_eq!(api.launch(&id, body).await.task().config_by_step, all_steps("big", &[]));
    }
}

#[tokio::test]
async fn refuses_a_template_that_references_a_configuration_since_removed() {
    let api = Api::new([]);
    let template = api.app.templates.add("Retiring", all_steps("default", &[(TaskStep::FixCi, "big")]));
    let id = api.add_prompt().id;
    api.harness.edit(|world| world.config_file.configurations.truncate(1));

    api.launch(&id, json!({ "templateId": template.id }))
        .await
        .assert_error(400, "Configuration 'big' for step 'fix_ci' not found");
    api.launch(&id, json!({ "templateId": "builtin:big" }))
        .await
        .assert_error(400, "Configuration template 'builtin:big' not found");
    assert_eq!(api.task_ids(), [""; 0]);
}

#[tokio::test]
async fn validates_the_configuration() {
    let api = Api::new([]);
    let prompt = api.add_prompt();
    for body in [
        json!({}),
        json!({ "configName": "missing" }),
        json!({ "configName": "default", "configByStep": { "review": "missing" } }),
        json!({ "templateId": "builtin:default", "configName": "default" }),
        json!({ "templateId": "builtin:default", "configByStep": { "review": "big" } }),
        json!({ "templateId": "nope" }),
        json!({ "templateId": 7 }),
    ] {
        assert_eq!(api.launch(&prompt.id, body.clone()).await.status, 400, "{body}");
    }
    assert_eq!(api.task_ids(), [""; 0]);
    assert_eq!(api.harness.prompt(&prompt.id), prompt);
}
