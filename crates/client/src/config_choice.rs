use crc_protocol::{
    ConfigByStep, ConfigSummary, ConfigTemplate, PartialConfigByStep, TASK_STEPS, TaskConfigChoice, TaskStep,
};

use crate::task_text::step_label;

pub const CUSTOM_CONFIG: &str = "custom";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ConfigPickerState {
    pub selection: String,
    pub config_name: String,
    pub config_by_step: PartialConfigByStep,
    pub customised: bool,
}

pub fn config_option_label(config: &ConfigSummary) -> String {
    format!("{} · {}", config.name, config.agent.display_name())
}

pub fn describe_config(config_by_step: Option<&ConfigByStep>) -> String {
    let Some(config_by_step) = config_by_step else {
        return "No configuration stored yet".to_owned();
    };
    let base = &config_by_step.create_issue;
    let overrides: Vec<String> = config_by_step
        .iter()
        .filter(|(_, name)| *name != base)
        .map(|(step, name)| format!("{}: {name}", step_label(step)))
        .collect();
    if overrides.is_empty() { base.clone() } else { format!("{base} ({})", overrides.join(", ")) }
}

pub fn custom_state_from(config_by_step: &ConfigByStep) -> ConfigPickerState {
    let config_name = config_by_step.create_issue.clone();
    let overrides: PartialConfigByStep = config_by_step
        .iter()
        .filter(|(_, name)| **name != config_name)
        .map(|(step, name)| (step, name.clone()))
        .collect();
    ConfigPickerState {
        selection: CUSTOM_CONFIG.to_owned(),
        config_name,
        customised: !overrides.is_empty(),
        config_by_step: overrides,
    }
}

pub fn default_config_picker(templates: &[ConfigTemplate], configs: &[ConfigSummary]) -> ConfigPickerState {
    ConfigPickerState {
        selection: templates
            .iter()
            .find(|template| template.built_in)
            .map(|template| template.id.clone())
            .unwrap_or_default(),
        config_name: configs.first().map(|config| config.name.clone()).unwrap_or_default(),
        ..ConfigPickerState::default()
    }
}

pub fn config_picker_for(
    config_by_step: Option<&ConfigByStep>,
    templates: &[ConfigTemplate],
    configs: &[ConfigSummary],
) -> ConfigPickerState {
    let Some(config_by_step) = config_by_step else {
        return default_config_picker(templates, configs);
    };
    match templates.iter().find(|template| template.config_by_step == *config_by_step) {
        Some(template) => {
            ConfigPickerState { selection: template.id.clone(), ..default_config_picker(templates, configs) }
        }
        None => custom_state_from(config_by_step),
    }
}

pub fn config_choice(state: &ConfigPickerState, steps: &[TaskStep]) -> Option<TaskConfigChoice> {
    if state.selection.is_empty() {
        return None;
    }
    if state.selection != CUSTOM_CONFIG {
        return Some(TaskConfigChoice { template_id: Some(state.selection.clone()), ..TaskConfigChoice::default() });
    }
    if state.config_name.is_empty() {
        return None;
    }
    let overrides = || {
        steps
            .iter()
            .filter_map(|step| state.config_by_step.get(step).map(|name| (*step, name.clone())))
            .filter(|(_, name)| !name.is_empty())
            .collect()
    };
    Some(TaskConfigChoice {
        template_id: None,
        config_name: Some(state.config_name.clone()),
        config_by_step: state.customised.then(overrides),
    })
}

pub fn steps_after_issue() -> Vec<TaskStep> {
    TASK_STEPS.iter().copied().filter(|step| *step != TaskStep::CreateIssue).collect()
}

#[cfg(test)]
mod tests {
    use crc_protocol::AgentKind;

    use super::*;

    fn all_steps(name: &str) -> ConfigByStep {
        ConfigByStep::from_fn(|_| name.to_owned())
    }

    fn template(id: &str, config_by_step: ConfigByStep, built_in: bool) -> ConfigTemplate {
        ConfigTemplate { id: id.to_owned(), name: id.to_owned(), config_by_step, built_in }
    }

    fn configs() -> Vec<ConfigSummary> {
        ["default", "big"].map(|name| ConfigSummary { name: name.to_owned(), agent: AgentKind::Claude }).to_vec()
    }

    fn mixed() -> ConfigByStep {
        ConfigByStep { review: "big".to_owned(), ..all_steps("default") }
    }

    #[test]
    fn describes_the_base_configuration_and_the_steps_that_differ() {
        assert_eq!(describe_config(None), "No configuration stored yet");
        assert_eq!(describe_config(Some(&all_steps("default"))), "default");
        assert_eq!(describe_config(Some(&mixed())), "default (Review: big)");
    }

    #[test]
    fn picks_the_template_matching_a_stored_mapping_and_otherwise_a_custom_one() {
        let templates = [template("builtin:default", all_steps("default"), true), template("mix", mixed(), false)];
        assert_eq!(config_picker_for(None, &templates, &configs()).selection, "builtin:default");
        assert_eq!(config_picker_for(Some(&mixed()), &templates, &configs()).selection, "mix");
        let custom = config_picker_for(Some(&mixed()), &templates[..1], &configs());
        assert_eq!(custom, custom_state_from(&mixed()));
        assert!(custom.customised);
        assert_eq!(custom.config_by_step, PartialConfigByStep::from([(TaskStep::Review, "big".to_owned())]));
    }

    #[test]
    fn sends_a_template_or_the_custom_configuration_with_only_the_overrides_of_the_given_steps() {
        assert_eq!(config_choice(&ConfigPickerState::default(), TASK_STEPS), None);
        let mut state = custom_state_from(&mixed());
        state.config_by_step.insert(TaskStep::CreateIssue, "big".to_owned());
        assert_eq!(
            serde_json::to_value(config_choice(&state, &steps_after_issue())).unwrap(),
            serde_json::json!({ "configName": "default", "configByStep": { "review": "big" } })
        );
        state.customised = false;
        assert_eq!(
            serde_json::to_value(config_choice(&state, TASK_STEPS)).unwrap(),
            serde_json::json!({ "configName": "default" })
        );
        state.selection = "mix".to_owned();
        assert_eq!(
            serde_json::to_value(config_choice(&state, TASK_STEPS)).unwrap(),
            serde_json::json!({ "templateId": "mix" })
        );
    }
}
