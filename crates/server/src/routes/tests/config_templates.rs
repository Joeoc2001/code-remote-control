use crc_protocol::ConfigTemplate;

use super::*;
use crate::tasks::config_templates::built_in_templates;
use crate::testing::fakes::Op;

const PATH: &str = "/api/config-templates";

fn built_ins() -> Vec<ConfigTemplate> {
    built_in_templates(&["default".to_string(), "big".to_string()])
}

fn save(name: &str, config_by_step: ConfigByStep) -> Value {
    json!({ "name": name, "configByStep": config_by_step })
}

impl Api {
    async fn templates(&self) -> Vec<ConfigTemplate> {
        let reply = self.get(PATH).await;
        assert_eq!(reply.status, 200);
        serde_json::from_value(reply.json()).unwrap()
    }

    async fn put_template(&self, id: &str, body: Value) -> Reply {
        self.send("PUT", &format!("{PATH}/{id}"), body).await
    }
}

#[tokio::test]
async fn lists_one_built_in_per_configuration_in_config_file_order_before_user_templates() {
    let api = Api::new([]);
    assert_eq!(
        api.get(PATH).await.json()[1],
        json!({ "id": "builtin:big", "name": "big", "configByStep": all_steps("big", &[]), "builtIn": true })
    );
    assert_eq!(api.templates().await, built_ins());

    let split = all_steps("default", &[(TaskStep::Review, "big")]);
    let created = api.post(PATH, save("Split", split.clone())).await;
    assert_eq!(created.status, 201);
    let template: ConfigTemplate = serde_json::from_value(created.json()).unwrap();
    assert_eq!((template.name.as_str(), template.built_in, &template.config_by_step), ("Split", false, &split));
    assert_eq!(api.templates().await, [built_ins(), vec![template]].concat());
}

#[tokio::test]
async fn derives_built_ins_from_the_current_config_file_keeping_user_templates_that_reference_removed_configurations() {
    let api = Api::new([]);
    let template = api.app.templates.add("Split", all_steps("default", &[(TaskStep::Review, "big")]));
    api.harness.edit(|world| {
        world.config_file.configurations.remove(0);
    });
    assert_eq!(api.templates().await, [built_ins()[1].clone(), template]);
}

#[tokio::test]
async fn trims_the_name_on_create_and_update() {
    let api = Api::new([]);
    let created = api.post(PATH, save("  Split  ", all_steps("big", &[]))).await.json();
    assert_eq!(created["name"], "Split");
    let updated = api.put_template(created["id"].as_str().unwrap(), save(" Other ", all_steps("big", &[]))).await;
    assert_eq!(updated.json()["name"], "Other");
}

#[tokio::test]
async fn validates_the_name_and_config_by_step_on_create_and_update() {
    let api = Api::new([]);
    let existing = api.app.templates.add("Existing", all_steps("default", &[]));
    let complete = json!(all_steps("default", &[]));
    let name_error = "name must be a non-empty string";
    for (body, error) in [
        (json!({ "configByStep": complete }), name_error),
        (json!({ "name": "   ", "configByStep": complete }), name_error),
        (json!({ "name": "New" }), "configByStep is required"),
        (
            json!({ "name": "New", "configByStep": { "implement": "default" } }),
            "configByStep is missing step 'create_issue'",
        ),
        (
            json!({ "name": "New", "configByStep": merged(complete.clone(), json!({ "bogus": "default" })) }),
            "Unknown task step 'bogus' in configByStep",
        ),
        (
            save("New", all_steps("default", &[(TaskStep::FixCi, "retired")])),
            "Configuration 'retired' for step 'fix_ci' not found",
        ),
        (
            json!({ "name": "New", "configByStep": ["default"] }),
            "configByStep must be an object mapping steps to configuration names",
        ),
    ] {
        api.post(PATH, body.clone()).await.assert_error(400, error);
        api.put_template(&existing.id, body).await.assert_error(400, error);
    }
    assert_eq!(api.app.templates.list(), [existing]);
}

#[tokio::test]
async fn rejects_a_name_that_matches_any_existing_template_built_in_or_user_ignoring_case_and_surrounding_space() {
    let api = Api::new([]);
    let existing = api.app.templates.add("Split", all_steps("default", &[]));
    let other = api.app.templates.add("Other", all_steps("big", &[]));
    for name in ["default", " BIG ", "split", "SPLIT "] {
        assert_eq!(api.post(PATH, save(name, all_steps("default", &[]))).await.status, 409, "{name}");
    }
    api.put_template(&existing.id, save("other", all_steps("default", &[])))
        .await
        .assert_error(409, "A template named 'Other' already exists");
    let onto_built_in = api.put_template(&existing.id, save("Default", all_steps("default", &[]))).await;
    assert_eq!(onto_built_in.status, 409);
    assert_eq!(api.app.templates.list(), [existing, other]);
}

#[tokio::test]
async fn replaces_a_user_templates_name_and_mapping_keeping_its_own_name_allowed() {
    let api = Api::new([]);
    let existing = api.app.templates.add("Split", all_steps("default", &[]));
    let mapping = all_steps("big", &[(TaskStep::Implement, "default")]);
    let expected = ConfigTemplate {
        id: existing.id.clone(),
        name: "split".into(),
        config_by_step: mapping.clone(),
        built_in: false,
    };
    api.put_template(&existing.id, save("split", mapping)).await.assert(200, json!(expected));
    assert_eq!(api.templates().await, [built_ins(), vec![expected]].concat());
}

#[tokio::test]
async fn deletes_a_user_template() {
    let api = Api::new([]);
    let existing = api.app.templates.add("Split", all_steps("default", &[]));
    api.delete(&format!("{PATH}/{}", existing.id)).await.assert_no_content();
    assert_eq!(api.templates().await, built_ins());
}

#[tokio::test]
async fn returns_404_for_an_unknown_template_on_update_and_delete() {
    let api = Api::new([]);
    let error = "Configuration template not found";
    api.put_template("missing", save("x", all_steps("default", &[]))).await.assert_error(404, error);
    api.delete(&format!("{PATH}/missing")).await.assert_error(404, error);
}

#[tokio::test]
async fn refuses_to_update_or_delete_a_built_in_leaving_the_list_unchanged() {
    let api = Api::new([]);
    let error = "Built-in templates cannot be changed";
    for id in ["builtin%3Adefault", "builtin:big"] {
        api.put_template(id, save("Renamed", all_steps("big", &[]))).await.assert_error(403, error);
        api.delete(&format!("{PATH}/{id}")).await.assert_error(403, error);
    }
    assert_eq!(api.templates().await, built_ins());
}

#[tokio::test]
async fn reports_an_unreadable_config_file() {
    let api = Api::new([]);
    let existing = api.app.templates.add("Split", all_steps("default", &[]));
    api.harness.fail(Op::LoadConfigurations, "bad config");
    let body = save("New", all_steps("default", &[]));
    api.get(PATH).await.assert_error(500, "Failed to list configuration templates");
    api.post(PATH, body.clone()).await.assert_error(500, "Failed to create configuration template");
    api.put_template(&existing.id, body).await.assert_error(500, "Failed to update configuration template");
}
