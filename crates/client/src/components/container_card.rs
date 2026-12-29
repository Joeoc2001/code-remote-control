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
            class="card card-border cursor-pointer bg-base-200 p-5 transition-colors hover:border-base-content/30 gap-4"
        >
            <div class="flex justify-between gap-3">
                <div class="min-w-0">
                    <h3 class="font-semibold truncate" title=title>
                        {title}
                    </h3>
                    <p class="text-base-content/60 text-sm mt-1 truncate" title=repo_name>
                        {repo_name}
                    </p>
                    <p class="text-base-content/60 text-xs mt-0.5 truncate" data-testid="container-agent">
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
                        attr:class="link link-hover text-xs text-base-content/60"
                    >
                        "Logs"
                    </Link>
                    <button
                        on:click=move |event| {
                            event.stop_propagation();
                            kill();
                        }
                        disabled=killing
                        class="btn btn-soft btn-error btn-sm btn-square mt-auto"
                        title=delete_label
                        aria-label=delete_label
                    >
                        <TrashIcon />
                    </button>
                </div>
            </div>
        </CardLink>
    }
}
