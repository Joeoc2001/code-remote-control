use crc_protocol::{InstanceStatus, ManagedContainer, ReviewRequestStatus};
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api;
use crate::browser::confirm;
use crate::components::badges::{HealthDot, InstanceStatusBadge, ReviewRequestBadge};
use crate::components::link::{Link, use_go_to};

pub fn short_name(name: &str) -> &str {
    name.strip_prefix("crc-").unwrap_or(name)
}

#[component]
pub fn TrashIcon() -> impl IntoView {
    view! {
        <svg
            viewBox="0 0 24 24"
            class="h-4 w-4"
            fill="none"
            stroke="currentColor"
            stroke-width="1.8"
            stroke-linecap="round"
            stroke-linejoin="round"
            aria-hidden="true"
        >
            <path d="M3 6h18"></path>
            <path d="M8 6V4h8v2"></path>
            <path d="M19 6l-1 14H6L5 6"></path>
            <path d="M10 10v6"></path>
            <path d="M14 10v6"></path>
        </svg>
    }
}

#[component]
pub fn CardLink(to: String, class: &'static str, children: Children) -> impl IntoView {
    let open = {
        let go_to = use_go_to();
        move || go_to(&to)
    };
    view! {
        <article
            role="link"
            tabindex="0"
            on:click={
                let open = open.clone();
                move |_| open()
            }
            on:keydown=move |event| {
                if matches!(event.key().as_str(), "Enter" | " ") {
                    event.prevent_default();
                    open();
                }
            }
            class=class
        >
            {children()}
        </article>
    }
}

#[component]
pub fn ContainerCard(
    #[prop(into)] container: Signal<ManagedContainer>,
    #[prop(into)] title: Signal<String>,
    #[prop(into)] review_request: Signal<Option<ReviewRequestStatus>>,
    #[prop(into)] instance_status: Signal<Option<InstanceStatus>>,
    on_removed: Callback<()>,
) -> impl IntoView {
    let killing = RwSignal::new(false);
    let id = container.with_untracked(|container| container.id.clone());
    let review_request =
        Memo::new(move |_| review_request.get().filter(|review_request| !review_request.url.is_empty()));
    let repo_name = move || container.with(|container| container.repo_name.clone());
    let delete_label = move || if killing.get() { "Deleting container" } else { "Delete container" };

    let kill = move || {
        let container = container.get_untracked();
        if !confirm(&format!("Kill and remove container \"{}\"?", short_name(&container.name))) {
            return;
        }
        killing.set(true);
        spawn_local(async move {
            match api::delete_container(&container.id).await {
                Ok(()) => {
                    on_removed.try_run(());
                }
                Err(error) => leptos::logging::error!("Failed to kill container: {error}"),
            }
            killing.set(false);
        });
    };

    view! {
        <CardLink
            to=format!("/view/{id}")
            class="relative cursor-pointer rounded-2xl border border-slate-800/80 bg-slate-900/70 p-5 shadow-[0_18px_45px_-28px_rgba(0,0,0,0.9)] backdrop-blur-sm flex flex-col gap-4 transition-colors hover:border-slate-600/80"
        >
            <button
                on:click=move |event| {
                    event.stop_propagation();
                    kill();
                }
                disabled=killing
                class="absolute right-3 bottom-3 inline-flex h-8 w-8 items-center justify-center rounded-md border border-rose-900/80 text-rose-300 hover:text-rose-100 hover:bg-rose-500/20 transition-colors disabled:opacity-50"
                title=delete_label
                aria-label=delete_label
            >
                <TrashIcon />
            </button>
            <div class="flex items-start justify-between gap-3">
                <div class="min-w-0">
                    <h3 class="text-slate-100 font-semibold truncate" title=title>
                        {title}
                    </h3>
                    <p class="text-slate-400 text-sm mt-1 truncate" title=repo_name>
                        {repo_name}
                    </p>
                    <p class="text-slate-500 text-xs mt-0.5 truncate" data-testid="container-agent">
                        {move || container.with(|container| container.agent.display_name())}
                    </p>
                    <div class="mt-2 flex flex-wrap items-center gap-2 empty:mt-0">
                        <InstanceStatusBadge status=instance_status />
                        {move || {
                            review_request
                                .get()
                                .map(|request| {
                                    view! {
                                        <ReviewRequestBadge url=request.url id=request.id state=request.state />
                                    }
                                })
                        }}
                    </div>
                </div>
                <div class="flex flex-col items-end gap-2">
                    <HealthDot health=Signal::derive(move || container.with(|container| container.health)) />
                    <Link
                        to=format!("/logs/{id}")
                        attr:class="text-[10px] font-medium uppercase tracking-wide text-slate-500 hover:text-slate-300 transition-colors"
                    >
                        "Logs"
                    </Link>
                </div>
            </div>
        </CardLink>
    }
}
