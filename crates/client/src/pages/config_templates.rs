use std::future::Future;

use crc_protocol::{ConfigByStep, ConfigSummary, ConfigTemplate, SaveConfigTemplateRequest, TASK_STEPS};
use leptos::prelude::*;

use crate::api;
use crate::browser::confirm;
use crate::components::badges::{Badge, Tone};
use crate::components::config_picker::ConfigStepGrid;
use crate::components::feedback::{ErrorAlert, Spinner};
use crate::components::layout::{Footer, Header, PageError};
use crate::config_choice::config_option_label;
use crate::hooks::{LoadState, Submission, item_by_key, upsert_by_id, use_page_load};
use crate::task_text::step_label;

const CARD_CLASS: &str = "card card-border bg-base-200 p-4 gap-3";

#[component]
fn TemplateEditor<F, Fut>(
    configs: RwSignal<Vec<ConfigSummary>>,
    initial: SaveConfigTemplateRequest,
    submit_label: &'static str,
    on_submit: F,
    #[prop(optional)] on_cancel: Option<Callback<()>>,
) -> impl IntoView
where
    F: Fn(SaveConfigTemplateRequest) -> Fut + Send + 'static,
    Fut: Future<Output = api::Result<()>> + 'static,
{
    let name = RwSignal::new(initial.name);
    let config_by_step = RwSignal::new(initial.config_by_step);
    let submission = Submission::new();
    let submit = move |_| {
        submission.run(on_submit(SaveConfigTemplateRequest {
            name: name.with_untracked(|name| name.trim().to_owned()),
            config_by_step: config_by_step.get_untracked(),
        }));
    };
    let cancel_button = on_cancel.map(|on_cancel| {
        view! {
            <button
                type="button"
                on:click=move |_| on_cancel.run(())
                disabled=submission.busy
                class="btn btn-soft btn-sm"
            >
                "Cancel"
            </button>
        }
    });

    view! {
        <div class="space-y-2">
            <label class="block text-xs text-base-content/60">
                "Name"
                <input
                    prop:value=name
                    on:input:target=move |event| name.set(event.target().value())
                    class="input mt-1 w-full text-base text-base-content sm:text-sm"
                />
            </label>
            <ConfigStepGrid
                configs=configs
                steps=Signal::stored(TASK_STEPS.to_vec())
                config_of=move |step| config_by_step.with(|config_by_step| config_by_step[step].clone())
                on_change=Callback::new(move |(step, name)| {
                    config_by_step.update(|config_by_step| config_by_step[step] = name);
                })
            />
            <ErrorAlert error=submission.error role="alert" />
            <div class="flex justify-end gap-2">
                {cancel_button}
                <button
                    type="button"
                    on:click=submit
                    disabled=move || submission.busy.get() || name.with(|name| name.trim().is_empty())
                    class="btn btn-primary btn-sm"
                >
                    {submit_label}
                </button>
            </div>
        </div>
    }
}

#[component]
fn StepMapping(template: Memo<ConfigTemplate>, configs: RwSignal<Vec<ConfigSummary>>) -> impl IntoView {
    let label_for = move |name: &str| {
        configs.with(|configs| {
            configs
                .iter()
                .find(|config| config.name == name)
                .map_or_else(|| format!("{name} · missing"), config_option_label)
        })
    };
    view! {
        <dl class="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-xs">
            {TASK_STEPS
                .iter()
                .map(|&step| {
                    view! {
                        <div class="contents">
                            <dt class="text-base-content/60">{step_label(step)}</dt>
                            <dd class="break-words">
                                {move || template.with(|template| label_for(&template.config_by_step[step]))}
                            </dd>
                        </div>
                    }
                })
                .collect_view()}
        </dl>
    }
}

fn template_name(template: Memo<ConfigTemplate>) -> impl Fn() -> String + Copy + Send + Sync + 'static {
    move || template.with(|template| template.name.clone())
}

#[derive(Clone, Copy)]
struct TemplateList {
    configs: RwSignal<Vec<ConfigSummary>>,
    templates: RwSignal<Vec<ConfigTemplate>>,
}

impl TemplateList {
    fn ids(self, built_in: bool) -> Memo<Vec<String>> {
        Memo::new(move |_| {
            self.templates.with(|templates| {
                templates
                    .iter()
                    .filter(|template| template.built_in == built_in)
                    .map(|template| template.id.clone())
                    .collect()
            })
        })
    }

    fn template(self, id: String) -> Memo<ConfigTemplate> {
        item_by_key(move || {
            self.templates.with(|templates| templates.iter().find(|template| template.id == id).cloned())
        })
    }

    fn upsert(self, template: ConfigTemplate) {
        self.templates.update(|templates| upsert_by_id(templates, template, |template| &template.id));
    }
}

#[component]
fn BuiltInTemplateCard(list: TemplateList, id: String) -> impl IntoView {
    let template = list.template(id);
    let name = template_name(template);
    view! {
        <article aria-label=name class=CARD_CLASS>
            <div class="flex items-center justify-between gap-3">
                <h3 class="text-sm font-semibold break-words min-w-0">{name}</h3>
                <Badge tone=Tone::Neutral>"Built-in"</Badge>
            </div>
            <StepMapping template=template configs=list.configs />
        </article>
    }
}

#[component]
fn TemplateCard(list: TemplateList, id: String) -> impl IntoView {
    let template = list.template(id);
    let name = template_name(template);
    let editing = RwSignal::new(false);
    let deletion = Submission::new();

    let delete = move |_| {
        let ConfigTemplate { id, name, .. } = template.get_untracked();
        if confirm(&format!("Delete template \"{name}\"?")) {
            deletion.run(async move {
                api::delete_config_template(&id).await?;
                list.templates.update(|templates| templates.retain(|template| template.id != id));
                Ok(())
            });
        }
    };
    let save = move |draft: SaveConfigTemplateRequest| async move {
        let id = template.with_untracked(|template| template.id.clone());
        list.upsert(api::update_config_template(&id, draft).await?);
        editing.set(false);
        Ok(())
    };
    let editor = move || {
        let ConfigTemplate { name, config_by_step, .. } = template.get_untracked();
        view! {
            <TemplateEditor
                configs=list.configs
                initial=SaveConfigTemplateRequest { name, config_by_step }
                submit_label="Save template"
                on_cancel=Callback::new(move |()| editing.set(false))
                on_submit=save
            />
        }
    };

    view! {
        <article aria-label=name class=CARD_CLASS>
            <div class="flex items-center justify-between gap-3">
                <h3 class="text-sm font-semibold break-words min-w-0">{name}</h3>
                <Show when=move || !editing.get()>
                    <div class="flex shrink-0 gap-2">
                        <button type="button" on:click=move |_| editing.set(true) class="btn btn-soft btn-sm">
                            "Edit"
                        </button>
                        <button type="button" on:click=delete class="btn btn-soft btn-error btn-sm">
                            "Delete"
                        </button>
                    </div>
                </Show>
            </div>
            <Show
                when=move || editing.get()
                fallback=move || view! { <StepMapping template=template configs=list.configs /> }
            >
                {editor}
            </Show>
            <ErrorAlert error=deletion.error role="alert" />
        </article>
    }
}

#[component]
fn NewTemplate(list: TemplateList) -> impl IntoView {
    let created = RwSignal::new(0);
    let create = move |draft: SaveConfigTemplateRequest| async move {
        list.upsert(api::create_config_template(draft).await?);
        created.update(|created| *created += 1);
        Ok(())
    };
    view! {
        <section aria-label="New template" class=CARD_CLASS>
            <h2 class="text-sm font-semibold">"New template"</h2>
            <p class="text-xs text-base-content/60">
                "A template picks a configuration for each task step. Choose one when creating a task; tasks keep the mapping they were created with even if the template later changes."
            </p>
            {move || {
                created.track();
                let first_config = list
                    .configs
                    .with_untracked(|configs| {
                        configs.first().map(|config| config.name.clone()).unwrap_or_default()
                    });
                let initial = SaveConfigTemplateRequest {
                    name: String::new(),
                    config_by_step: ConfigByStep::from_fn(|_| first_config.clone()),
                };
                view! {
                    <TemplateEditor
                        configs=list.configs
                        initial=initial
                        submit_label="Create template"
                        on_submit=create
                    />
                }
            }}
        </section>
    }
}

#[component]
fn TemplateSections(list: TemplateList) -> impl IntoView {
    let built_ins = list.ids(true);
    let user_templates = list.ids(false);
    view! {
        <NewTemplate list=list />
        <section aria-label="Templates" class="space-y-3">
            <h2 class="text-sm font-semibold">"Templates"</h2>
            <Show
                when=move || user_templates.with(|ids| !ids.is_empty())
                fallback=|| view! { <p class="text-sm text-base-content/60">"No templates saved yet."</p> }
            >
                <div class="grid grid-cols-1 lg:grid-cols-2 gap-4">
                    <For each=move || user_templates.get() key=Clone::clone let:id>
                        <TemplateCard list=list id=id />
                    </For>
                </div>
            </Show>
        </section>
        <section aria-label="Built-in templates" class="space-y-3">
            <h2 class="text-sm font-semibold">"Built-in"</h2>
            <p class="text-xs text-base-content/60">"One per configuration, using it for every step."</p>
            <div class="grid grid-cols-1 lg:grid-cols-2 gap-4">
                <For each=move || built_ins.get() key=Clone::clone let:id>
                    <BuiltInTemplateCard list=list id=id />
                </For>
            </div>
        </section>
    }
}

#[component]
pub fn ConfigTemplates() -> impl IntoView {
    let list = TemplateList { configs: RwSignal::new(Vec::new()), templates: RwSignal::new(Vec::new()) };

    let page = use_page_load(
        "Failed to load configuration templates",
        async || futures::try_join!(api::fetch_configs(), api::fetch_config_templates()),
        move |(configs, templates)| {
            list.configs.set(configs);
            list.templates.set(templates);
        },
    );
    page.load.run(());

    view! {
        <div class="min-h-screen">
            <Header />
            <main class="max-w-7xl mx-auto px-4 py-8 space-y-6">
                {move || match page.state() {
                    LoadState::Loading => view! { <Spinner /> }.into_any(),
                    LoadState::Failed(message) => {
                        view! { <PageError message=message on_retry=page.load /> }.into_any()
                    }
                    LoadState::Loaded => view! { <TemplateSections list=list /> }.into_any(),
                }}
            </main>
            <Footer />
        </div>
    }
}
