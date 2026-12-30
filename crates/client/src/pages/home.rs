use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

use crc_protocol::{AppEvent, ContainerStatuses, ManagedContainer};
use leptos::prelude::*;

use crate::api;
use crate::browser::keep_until_cleanup;
use crate::components::confirm_delete::ConfirmDeleteModal;
use crate::components::container_card::{ContainerCard, short_name};
use crate::components::feedback::{EmptyState, Spinner};
use crate::components::layout::{ConnectionBanner, Footer, Header, PageError, StaleNotice};
use crate::components::new_container::NewContainerModal;
use crate::container_order::sort_containers;
use crate::hooks::{LoadState, item_by_key, use_page_load, use_poll};
use crate::realtime::subscribe_to_events;

const STATUS_REFRESH_INTERVAL_MS: u32 = 5000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DeleteScope {
    All,
    Finished,
}

fn delete_containers(scope: DeleteScope) -> Pin<Box<dyn Future<Output = api::Result<()>>>> {
    match scope {
        DeleteScope::All => Box::pin(api::delete_all_containers()),
        DeleteScope::Finished => Box::pin(api::delete_finished_containers()),
    }
}

#[derive(Clone, Debug, PartialEq)]
enum PageState {
    Loading,
    Failed(&'static str),
    Empty,
    Listed,
}

#[component]
pub fn Home() -> impl IntoView {
    let containers = RwSignal::new(Vec::<ManagedContainer>::new());
    let show_modal = RwSignal::new(false);
    let delete_scope = RwSignal::new(None::<DeleteScope>);

    let fetched_statuses = RwSignal::new(HashMap::<String, ContainerStatuses>::new());
    let is_running = |container: &&ManagedContainer| container.status == "running";
    let refresh = use_poll(STATUS_REFRESH_INTERVAL_MS, move || async move {
        let any_running =
            |containers: &Vec<ManagedContainer>| containers.iter().any(|container| is_running(&container));
        if containers.try_with_untracked(any_running) != Some(true) {
            return;
        }
        match api::fetch_container_statuses().await {
            Ok(fetched) => _ = fetched_statuses.try_set(fetched),
            Err(error) if error.unanswered => {}
            Err(_) => _ = fetched_statuses.try_set(HashMap::new()),
        }
    });
    let statuses = Memo::new(move |_| {
        fetched_statuses.with(|statuses| {
            containers.with(|containers| {
                let running = containers.iter().filter(is_running);
                running
                    .filter_map(|container| Some((container.id.clone(), statuses.get(&container.id)?.clone())))
                    .collect::<HashMap<_, _>>()
            })
        })
    });

    let page = use_page_load("Failed to load containers", api::fetch_containers, move |fetched| {
        containers.set(fetched);
        refresh.run(());
    });
    page.load.run(());

    keep_until_cleanup(subscribe_to_events(
        move |event| match event {
            AppEvent::ContainerUpdated(updated) => {
                containers.update(|containers| match containers.iter_mut().find(|c| c.id == updated.id) {
                    Some(existing) => *existing = updated,
                    None => containers.insert(0, updated),
                });
                refresh.run(());
            }
            AppEvent::ContainerRemoved(removed) => {
                containers.update(|containers| containers.retain(|container| container.id != removed.id));
            }
            AppEvent::TaskUpdated(_)
            | AppEvent::TaskRemoved(_)
            | AppEvent::QuickPromptUpdated(_)
            | AppEvent::QuickPromptRemoved(_)
            | AppEvent::WatchedRepoUpdated(_)
            | AppEvent::WatchedRepoRemoved(_) => {}
        },
        move || page.load.run(()),
    ));

    let sorted = Memo::new(move |_| {
        statuses.with(|statuses| {
            containers.with(|containers| {
                sort_containers(containers, |id| statuses.get(id).and_then(|status| status.instance_status.as_ref()))
            })
        })
    });

    let add_created = Callback::new(move |created: Vec<ManagedContainer>| {
        containers.update(|containers| {
            let known = |id: &str| containers.iter().any(|container| container.id == id);
            let added: Vec<_> = created.into_iter().filter(|container| !known(&container.id)).collect();
            containers.splice(0..0, added);
        });
        refresh.try_run(());
    });

    let state = Memo::new(move |_| match page.state() {
        LoadState::Loading => PageState::Loading,
        LoadState::Failed(message) => PageState::Failed(message),
        LoadState::Loaded if containers.with(Vec::is_empty) => PageState::Empty,
        LoadState::Loaded => PageState::Listed,
    });

    let card = move |container: ManagedContainer| {
        let id = StoredValue::new(container.id);
        let container = item_by_key(move || {
            id.with_value(|id| containers.with(|containers| containers.iter().find(|c| c.id == *id).cloned()))
        });
        let status = Memo::new(move |_| id.with_value(|id| statuses.with(|statuses| statuses.get(id).cloned())));
        let code_status = move || status.get().and_then(|status| status.code_status);
        let title = Signal::derive(move || {
            code_status()
                .and_then(|status| status.current_task_description)
                .map(|description| description.trim().to_owned())
                .filter(|description| !description.is_empty())
                .unwrap_or_else(|| container.with(|container| short_name(&container.name).to_owned()))
        });
        view! {
            <ContainerCard
                container=container
                title=title
                review_request=Signal::derive(move || code_status().and_then(|status| status.review_request))
                instance_status=Signal::derive(move || status.get().and_then(|status| status.instance_status))
                on_removed=page.load
            />
        }
    };

    view! {
        <div class="min-h-screen">
            <Header>
                <button
                    on:click=move |_| delete_scope.set(Some(DeleteScope::Finished))
                    class="btn btn-soft btn-sm"
                >
                    "Delete Finished"
                </button>
                <button
                    on:click=move |_| delete_scope.set(Some(DeleteScope::All))
                    class="btn btn-soft btn-error btn-sm"
                >
                    "Delete All"
                </button>
                <button
                    on:click=move |_| show_modal.set(true)
                    class="btn btn-primary btn-sm"
                >
                    "New Container"
                </button>
            </Header>
            <ConnectionBanner />
            <main class="max-w-7xl mx-auto px-4 py-8">
                <StaleNotice page=page />
                {move || match state.get() {
                    PageState::Loading => view! { <Spinner /> }.into_any(),
                    PageState::Failed(message) => view! { <PageError message=message on_retry=page.load /> }.into_any(),
                    PageState::Empty => {
                        view! {
                            <EmptyState title="No containers running">"Click \"New Container\" to spawn a development environment."</EmptyState>
                        }
                            .into_any()
                    }
                    PageState::Listed => {
                        view! {
                            <div class="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 gap-5">
                                <For
                                    each=move || sorted.get()
                                    key=|container| container.id.clone()
                                    children=card
                                />
                            </div>
                        }
                            .into_any()
                    }
                }}
            </main>
            <Show when=move || show_modal.get()>
                <NewContainerModal
                    on_close=Callback::new(move |()| show_modal.set(false))
                    on_created=add_created
                />
            </Show>
            {move || {
                delete_scope
                    .get()
                    .map(|scope| {
                        let (title, message, confirm_label) = match scope {
                            DeleteScope::All => {
                                (
                                    "Delete All Containers",
                                    "This will stop and remove all containers. This action cannot be undone.",
                                    "Delete All",
                                )
                            }
                            DeleteScope::Finished => {
                                (
                                    "Delete Finished Containers",
                                    "This will stop and remove every container whose agent has finished. This action cannot be undone.",
                                    "Delete Finished",
                                )
                            }
                        };
                        view! {
                            <ConfirmDeleteModal
                                title=title
                                message=message
                                confirm_label=confirm_label
                                on_confirm=move || delete_containers(scope)
                                on_close=Callback::new(move |()| delete_scope.set(None))
                                on_deleted=Callback::new(move |()| {
                                    delete_scope.set(None);
                                    page.load.run(());
                                })
                            />
                        }
                    })
            }}
            <Footer />
        </div>
    }
}
