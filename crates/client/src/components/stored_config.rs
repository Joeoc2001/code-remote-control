use crc_protocol::{ConfigByStep, ConfigSummary, ConfigTemplate, TASK_STEPS, TaskConfigChoice};
use leptos::prelude::*;

use crate::components::config_picker::ConfigTemplatePicker;
use crate::config_choice::{ConfigPickerState, config_choice, config_picker_for};

#[derive(Clone, Copy)]
pub struct AvailableConfigs {
    pub configs: RwSignal<Vec<ConfigSummary>>,
    pub templates: RwSignal<Vec<ConfigTemplate>>,
}

impl AvailableConfigs {
    pub fn new() -> Self {
        AvailableConfigs { configs: RwSignal::new(Vec::new()), templates: RwSignal::new(Vec::new()) }
    }
}

pub fn use_stored_config_picker(
    stored: Memo<Option<ConfigByStep>>,
    available: AvailableConfigs,
) -> RwSignal<ConfigPickerState> {
    let picker = RwSignal::new(ConfigPickerState::default());
    let configs = Memo::new(move |_| available.configs.get());
    let templates = Memo::new(move |_| available.templates.get());
    Effect::new(move |_| {
        picker.set(stored.with(|stored| {
            templates.with(|templates| configs.with(|configs| config_picker_for(stored.as_ref(), templates, configs)))
        }));
    });
    picker
}

pub fn use_config_choice(picker: RwSignal<ConfigPickerState>) -> Memo<Option<TaskConfigChoice>> {
    Memo::new(move |_| picker.with(|picker| config_choice(picker, TASK_STEPS)))
}

#[component]
pub fn StoredConfigEditor(
    available: AvailableConfigs,
    picker: RwSignal<ConfigPickerState>,
    choice: Memo<Option<TaskConfigChoice>>,
    busy: RwSignal<bool>,
    on_save: Callback<TaskConfigChoice>,
) -> impl IntoView {
    let save = move |_| {
        if let Some(choice) = choice.get_untracked() {
            on_save.run(choice);
        }
    };
    view! {
        <details>
            <summary class="cursor-pointer text-xs text-base-content/60 hover:text-base-content">"Edit configuration"</summary>
            <div class="mt-2 space-y-2">
                <ConfigTemplatePicker
                    configs=available.configs
                    templates=available.templates
                    steps=Signal::stored(TASK_STEPS.to_vec())
                    picker=picker
                />
                <button
                    type="button"
                    on:click=save
                    disabled=move || busy.get() || choice.with(Option::is_none)
                    class="btn btn-soft btn-sm"
                >
                    "Save configuration"
                </button>
            </div>
        </details>
    }
}

#[component]
pub fn StoredSwitch(
    label: &'static str,
    aria_label: Option<&'static str>,
    #[prop(into)] checked: Signal<bool>,
    #[prop(into)] disabled: Signal<bool>,
    on_toggle: Callback<()>,
) -> impl IntoView {
    view! {
        <label class="flex shrink-0 items-center gap-2 text-xs cursor-pointer">
            <input
                type="checkbox"
                role="switch"
                aria-label=aria_label
                prop:checked=checked
                disabled=disabled
                on:change:target=move |event| {
                    event.target().set_checked(checked.get_untracked());
                    on_toggle.run(());
                }
                class="toggle toggle-primary toggle-sm"
            />
            {label}
        </label>
    }
}
