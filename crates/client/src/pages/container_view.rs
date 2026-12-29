use crc_protocol::{ContainerCodeStatus, ForgeProvider, ManagedContainer};
use leptos::logging::error;
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::NavigateOptions;
use leptos_router::hooks::{use_navigate, use_params_map};

use crate::api;
use crate::browser::confirm;
use crate::components::badges::InstanceStatusBadge;
use crate::components::container_card::{TrashIcon, short_name};
use crate::components::link::Link;
use crate::components::terminal::Terminal;
use crate::hooks::{every_while_visible, use_polled_container_data};

const INSTANCE_STATUS_REFRESH_INTERVAL_MS: u32 = 5000;
const CODE_STATUS_REFRESH_INTERVAL_MS: u32 = 30_000;

#[derive(Clone, Debug, PartialEq)]
enum PageState {
    Loading,
    Unavailable(String),
    Attached(String),
}

fn or_dash(value: Option<String>) -> String {
    value.filter(|value| !value.is_empty()).unwrap_or_else(|| "-".to_owned())
}

fn repo_name(status: &ContainerCodeStatus) -> Option<String> {
    match (status.org_name.as_deref().unwrap_or_default(), status.repo_name.as_deref().unwrap_or_default()) {
        (_, "") => None,
        ("", repo) => Some(repo.to_owned()),
        (org, repo) => Some(format!("{org}/{repo}")),
    }
}

fn provider_name(provider: ForgeProvider) -> &'static str {
    match provider {
        ForgeProvider::Github => "github",
        ForgeProvider::Gitlab => "gitlab",
        ForgeProvider::None => "none",
    }
}

#[component]
fn Fact(label: &'static str, #[prop(into)] value: String) -> impl IntoView {
    view! {
        <span>
            <span class="text-slate-400">{label}</span>
            " "
            {value}
        </span>
    }
}

fn external_link(url: Option<String>, label: &'static str) -> impl IntoView {
    url.filter(|url| !url.is_empty()).map(|url| {
        view! {
            <a class="text-slate-300 hover:text-slate-100" href=url target="_blank" rel="noreferrer">
                {label}
            </a>
        }
    })
}

fn metadata(container: ManagedContainer, status: Option<ContainerCodeStatus>, error: Option<String>) -> impl IntoView {
    let field = |read: fn(&ContainerCodeStatus) -> Option<String>| status.as_ref().and_then(read);
    let commit = or_dash(field(|status| Some(status.commit_sha.clone())));
    let review_request =
        field(|status| status.review_request.as_ref().map(|request| format!("#{} {}", request.id, request.state)));
    let pipeline = field(|status| status.pipeline.as_ref().map(|pipeline| pipeline.status.clone()))
        .filter(|status| !status.is_empty());
    let provider = field(|status| Some(provider_name(status.provider).to_owned()));
    let review_request_url = field(|status| status.review_request.as_ref().map(|request| request.url.clone()));
    let pipeline_url = field(|status| status.pipeline.as_ref().and_then(|pipeline| pipeline.url.clone()));
    let warning = field(|status| status.warnings.first().cloned()).filter(|warning| !warning.is_empty());

    view! {
        <div class="max-w-7xl mx-auto px-4 pb-2 text-sm flex flex-wrap gap-x-6 gap-y-1">
            <Fact label="Config:" value=or_dash(Some(container.config_name)) />
            <Fact label="Agent:" value=container.agent.display_name() />
            <Fact label="Repo:" value=or_dash(field(repo_name)) />
            <Fact label="Branch:" value=or_dash(field(|status| Some(status.branch.clone()))) />
            <span>
                <span class="text-slate-400">"Commit:"</span>
                " "
                <span class="font-mono text-xs">{commit}</span>
            </span>
            <Fact label="PR / MR:" value=review_request.unwrap_or_else(|| "No active PR/MR".to_owned()) />
            <Fact label="Pipeline:" value=pipeline.unwrap_or_else(|| "No pipeline data".to_owned()) />
        </div>
        <div class="max-w-7xl mx-auto px-4 pb-3 text-xs text-slate-400 flex flex-wrap gap-x-4 gap-y-1">
            <span>{format!("Provider: {}", or_dash(provider))}</span>
            {external_link(review_request_url, "Open PR/MR")}
            {external_link(pipeline_url, "Open Pipeline")}
            {error.map(|error| view! { <span class="text-amber-300">{error}</span> })}
            {warning.map(|warning| view! { <span class="text-amber-300 truncate">{warning}</span> })}
        </div>
    }
}

#[component]
pub fn ContainerView() -> impl IntoView {
    let params = use_params_map();
    let id = Memo::new(move |_| params.with(|params| params.get("id").unwrap_or_default()));
    let navigate = use_navigate();
    let container = RwSignal::new(None::<ManagedContainer>);
    let code_status = RwSignal::new(None::<ContainerCodeStatus>);
    let metadata_open = RwSignal::new(false);
    let metadata_error = RwSignal::new(None::<String>);
    let loading = RwSignal::new(true);
    let page_error = RwSignal::new(None::<String>);
    let killing = RwSignal::new(false);

    let instance_statuses = use_polled_container_data(
        Signal::derive(move || container.get().into_iter().collect()),
        async |id| api::fetch_container_instance_status(id).await.map(Some),
        INSTANCE_STATUS_REFRESH_INTERVAL_MS,
    );
    let instance_status =
        Signal::derive(move || container.with(|c| c.as_ref().and_then(|c| instance_statuses.get(&c.id))));
    Effect::new(move |_| {
        if let Some(container) = container.get() {
            instance_statuses.refresh.run(vec![container]);
        }
    });

    let refresh_code_status = async move |container_id: String| {
        let result = api::fetch_container_code_status(container_id.clone()).await;
        if id.try_get_untracked().is_none_or(|current| current != container_id) {
            return;
        }
        match result {
            Ok(status) => {
                code_status.set(Some(status));
                metadata_error.set(None);
            }
            Err(error) => {
                error!("Failed to load container code status: {error}");
                metadata_error.set(Some("Code status unavailable".to_owned()));
            }
        }
    };
    Effect::new(move |_| {
        let container_id = id.get();
        spawn_local(async move {
            match api::fetch_container(&container_id).await {
                Ok(fetched) => {
                    container.set(Some(fetched));
                    page_error.set(None);
                    refresh_code_status(container_id).await;
                }
                Err(error) => {
                    error!("Failed to load container: {error}");
                    page_error.set(Some("Failed to load container".to_owned()));
                }
            }
            loading.set(false);
        });
    });
    let polling_code_status = StoredValue::new(false);
    every_while_visible(CODE_STATUS_REFRESH_INTERVAL_MS, move || {
        if polling_code_status.get_value() {
            return;
        }
        polling_code_status.set_value(true);
        spawn_local(async move {
            refresh_code_status(id.get_untracked()).await;
            polling_code_status.try_set_value(false);
        });
    });

    let delete_container = move |_| {
        let Some(container) = container.get_untracked() else { return };
        if !confirm(&format!("Kill and remove container \"{}\"?", short_name(&container.name))) {
            return;
        }
        killing.set(true);
        let navigate = navigate.clone();
        spawn_local(async move {
            match api::delete_container(&container.id).await {
                Ok(()) => navigate("/", NavigateOptions { replace: true, scroll: false, ..NavigateOptions::default() }),
                Err(error) => {
                    error!("Failed to kill container: {error}");
                    page_error.set(Some("Failed to kill container".to_owned()));
                    killing.set(false);
                }
            }
        });
    };

    let state = Memo::new(move |_| {
        if loading.get() {
            return PageState::Loading;
        }
        match (page_error.get(), container.with(|container| container.as_ref().map(|container| container.id.clone()))) {
            (Some(error), _) => PageState::Unavailable(error),
            (None, None) => PageState::Unavailable("Container not found".to_owned()),
            (None, Some(id)) => PageState::Attached(id),
        }
    });
    let attached = Memo::new(move |_| matches!(state.get(), PageState::Attached(_)));
    let title = move || {
        code_status
            .with(|status| {
                let description = status.as_ref()?.current_task_description.as_deref()?.trim();
                (!description.is_empty()).then(|| description.to_owned())
            })
            .unwrap_or_else(|| "No current task".to_owned())
    };
    let active_review_request = Memo::new(move |_| {
        code_status.with(|status| {
            status.as_ref()?.review_request.clone().filter(|review_request| !review_request.url.is_empty())
        })
    });
    let delete_label = move || if killing.get() { "Deleting container" } else { "Delete container" };

    view! {
        <div class="h-screen flex flex-col bg-slate-950 text-slate-100">
            <header class="shrink-0 border-b border-slate-800 bg-slate-950/80 backdrop-blur">
                <div class="max-w-7xl mx-auto px-4 py-3 flex items-center gap-4">
                    <Link to="/" attr:class="text-slate-400 hover:text-slate-100 transition-colors">
                        "← Back"
                    </Link>
                    <h1 class="flex-1 truncate text-xl font-semibold">{title}</h1>
                    <InstanceStatusBadge status=instance_status />
                    <Show when=move || attached.get()>
                        <div class="ml-auto flex flex-col items-end gap-1">
                            <div class="flex items-center gap-2">
                                <button
                                    type="button"
                                    on:click=delete_container.clone()
                                    disabled=killing
                                    class="inline-flex h-8 w-8 items-center justify-center rounded-md border border-rose-900/80 text-rose-300 hover:text-rose-100 hover:bg-rose-500/20 transition-colors disabled:opacity-50"
                                    title=delete_label
                                    aria-label=delete_label
                                >
                                    <TrashIcon />
                                </button>
                                <button
                                    type="button"
                                    on:click=move |_| metadata_open.update(|open| *open = !*open)
                                    class="inline-flex items-center gap-2 rounded-md border border-slate-700 px-3 py-1.5 text-xs font-medium uppercase tracking-wide text-slate-300 hover:border-slate-500 hover:text-slate-100 transition-colors"
                                >
                                    {move || if metadata_open.get() { "Hide metadata" } else { "Show metadata" }}
                                    <span>{move || if metadata_open.get() { "v" } else { ">" }}</span>
                                </button>
                            </div>
                            {move || {
                                active_review_request
                                    .get()
                                    .map(|review_request| {
                                        view! {
                                            <a
                                                class="text-xs text-sky-300 hover:text-sky-200"
                                                href=review_request.url
                                                target="_blank"
                                                rel="noreferrer"
                                            >
                                                {format!("PR/MR #{}", review_request.id)}
                                            </a>
                                        }
                                    })
                            }}
                        </div>
                    </Show>
                </div>
            </header>
            {move || match state.get() {
                PageState::Loading => {
                    view! {
                        <div class="flex-1 flex items-center justify-center">
                            <div class="animate-spin h-8 w-8 border-2 border-slate-500 border-t-transparent rounded-full"></div>
                        </div>
                    }
                        .into_any()
                }
                PageState::Unavailable(message) => {
                    view! {
                        <div class="flex-1 flex items-center justify-center">
                            <p class="text-rose-300 text-lg">{message}</p>
                        </div>
                    }
                        .into_any()
                }
                PageState::Attached(container_id) => {
                    view! {
                        <section class="shrink-0 border-b border-slate-800 bg-slate-950/70">
                            {move || {
                                container
                                    .get()
                                    .filter(|_| metadata_open.get())
                                    .map(|container| metadata(container, code_status.get(), metadata_error.get()))
                            }}
                        </section>
                        <Terminal container_id=container_id />
                    }
                        .into_any()
                }
            }}
        </div>
    }
}
