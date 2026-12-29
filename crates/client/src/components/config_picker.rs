use std::collections::HashSet;

use crc_protocol::{ConfigSummary, ConfigTemplate, TaskStep};
use leptos::prelude::*;

use crate::components::select::SelectOption;
use crate::config_choice::{CUSTOM_CONFIG, ConfigPickerState, config_option_label, custom_state_from, describe_config};
use crate::task_text::step_label;

#[component]
fn ConfigOptions(
    #[prop(into)] configs: Signal<Vec<ConfigSummary>>,
    #[prop(into)] current: Signal<String>,
) -> impl IntoView {
    let options = Memo::new(move |_| {
        configs.with(|configs| {
            configs.iter().map(|config| (config.name.clone(), config_option_label(config))).collect::<Vec<_>>()
        })
    });
    view! {
        <For each=move || options.get() key=Clone::clone let:option>
            <SelectOption value=option.0 label=option.1 current=current />
        </For>
    }
}

#[component]
pub fn ConfigStepGrid(
    #[prop(into)] configs: Signal<Vec<ConfigSummary>>,
    #[prop(into)] steps: Signal<Vec<TaskStep>>,
    #[prop(into)] config_of: Callback<TaskStep, String>,
    on_change: Callback<(TaskStep, String)>,
) -> impl IntoView {
    let known_names =
        Memo::new(move |_| configs.with(|configs| configs.iter().map(|c| c.name.clone()).collect::<HashSet<_>>()));
    let step_select = move |step: TaskStep| {
        let current = Memo::new(move |_| config_of.run(step));
        let missing = Memo::new(move |_| {
            current.with(|current| known_names.with(|known| !known.contains(current)).then(|| current.clone()))
        });
        view! {
            <label class="text-xs text-slate-400">
                {step_label(step)}
                <select
                    on:change:target=move |event| on_change.run((step, event.target().value()))
                    class="mt-1 w-full bg-slate-800 border border-slate-700 text-slate-100 rounded-lg px-2 py-1.5 text-sm"
                >
                    {move || {
                        missing
                            .get()
                            .map(|name| {
                                view! {
                                    <option value=name.clone() disabled prop:selected=true>
                                        {format!("{name} · missing")}
                                    </option>
                                }
                            })
                    }}
                    <ConfigOptions configs=configs current=current />
                </select>
            </label>
        }
    };
    view! {
        <div class="grid grid-cols-1 sm:grid-cols-2 gap-2 border border-slate-700 rounded-lg p-3">
            <For each=move || steps.get() key=|step| *step children=step_select />
        </div>
    }
}

#[component]
fn CustomConfigPicker(
    configs: Signal<Vec<ConfigSummary>>,
    steps: Signal<Vec<TaskStep>>,
    picker: RwSignal<ConfigPickerState>,
) -> impl IntoView {
    let base = Memo::new(move |_| picker.with(|picker| picker.config_name.clone()));
    let customised = Memo::new(move |_| picker.with(|picker| picker.customised));
    view! {
        <div class="mt-2 border-l-2 border-slate-700 pl-3">
            <div>
                <label class="block text-sm font-medium text-slate-300 mb-1">
                    "Base for every step"
                    <select
                        on:change:target=move |event| {
                            picker.update(|picker| picker.config_name = event.target().value());
                        }
                        class="mt-1 w-full bg-slate-800 border border-slate-700 text-slate-100 rounded-lg px-3 py-2 text-sm font-normal"
                    >
                        <ConfigOptions configs=configs current=base />
                    </select>
                </label>
                <button
                    type="button"
                    on:click=move |_| picker.update(|picker| picker.customised = !picker.customised)
                    class="mt-2 text-xs text-slate-400 hover:text-slate-100"
                >
                    {move || if customised.get() { "▾ Customise per step" } else { "▸ Customise per step" }}
                </button>
                <Show when=move || customised.get()>
                    <div class="mt-2">
                        <ConfigStepGrid
                            configs=configs
                            steps=steps
                            config_of=move |step| {
                                picker
                                    .with(|picker| {
                                        picker.config_by_step.get(&step).unwrap_or(&picker.config_name).clone()
                                    })
                            }
                            on_change=Callback::new(move |(step, name)| {
                                picker
                                    .update(|picker| {
                                        picker.config_by_step.insert(step, name);
                                    });
                            })
                        />
                    </div>
                </Show>
            </div>
        </div>
    }
}

fn template_label(template: &ConfigTemplate, configs: &[ConfigSummary]) -> String {
    configs
        .iter()
        .find(|config| template.built_in && config.name == template.name)
        .map_or_else(|| template.name.clone(), config_option_label)
}

#[component]
pub fn ConfigTemplatePicker(
    #[prop(into)] configs: Signal<Vec<ConfigSummary>>,
    #[prop(into)] templates: Signal<Vec<ConfigTemplate>>,
    #[prop(into)] steps: Signal<Vec<TaskStep>>,
    picker: RwSignal<ConfigPickerState>,
) -> impl IntoView {
    let selection = Memo::new(move |_| picker.with(|picker| picker.selection.clone()));
    let find_selected =
        move |id: &str| templates.with(|templates| templates.iter().find(|template| template.id == id).cloned());
    let options = move |built_in: bool| {
        Memo::new(move |_| {
            templates.with(|templates| {
                configs.with(|configs| {
                    templates
                        .iter()
                        .filter(|template| template.built_in == built_in)
                        .map(|template| (template.id.clone(), template_label(template, configs)))
                        .collect::<Vec<_>>()
                })
            })
        })
    };
    let (built_ins, user_templates) = (options(true), options(false));
    let has_user_templates = Memo::new(move |_| user_templates.with(|templates| !templates.is_empty()));
    let summary = Memo::new(move |_| {
        find_selected(&selection.get())
            .filter(|template| !template.built_in)
            .map(|template| describe_config(Some(&template.config_by_step)))
    });
    let select = move |chosen: String| {
        let previous = selection.with_untracked(|selection| untrack(|| find_selected(selection)));
        match previous {
            Some(previous) if chosen == CUSTOM_CONFIG => picker.set(custom_state_from(&previous.config_by_step)),
            Some(_) | None => picker.update(|picker| picker.selection = chosen),
        }
    };

    view! {
        <div>
            <label class="block text-sm font-medium text-slate-300 mb-1">
                "Configuration"
                <select
                    on:change:target=move |event| select(event.target().value())
                    class="mt-1 w-full bg-slate-800 border border-slate-700 text-slate-100 rounded-lg px-3 py-2 text-sm font-normal"
                >
                    <optgroup label="Built-in">
                        <For each=move || built_ins.get() key=Clone::clone let:option>
                            <SelectOption value=option.0 label=option.1 current=selection />
                        </For>
                    </optgroup>
                    <Show when=move || has_user_templates.get()>
                        <optgroup label="Templates">
                            <For each=move || user_templates.get() key=Clone::clone let:option>
                                <SelectOption value=option.0 label=option.1 current=selection />
                            </For>
                        </optgroup>
                    </Show>
                    <SelectOption value=CUSTOM_CONFIG label="Custom (one-off)…" current=selection />
                </select>
            </label>
            {move || {
                summary
                    .get()
                    .map(|summary| {
                        view! {
                            <p class="mt-1 text-xs text-slate-400 break-words" data-testid="template-summary">
                                {summary}
                            </p>
                        }
                    })
            }}
            <Show when=move || selection.with(|selection| selection == CUSTOM_CONFIG)>
                <CustomConfigPicker configs=configs steps=steps picker=picker />
            </Show>
        </div>
    }
}
