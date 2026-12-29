use std::future::Future;
use std::pin::Pin;

use crc_protocol::{AppEvent, ManagedContainer, ReviewRequestStatus};
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api;
use crate::browser::keep_until_cleanup;
use crate::components::confirm_delete::ConfirmDeleteModal;
use crate::components::container_card::{ContainerCard, short_name};
use crate::components::layout::{ConnectionBanner, Footer, Header, PageError, PageSpinner};
use crate::components::new_container::NewContainerModal;
use crate::container_order::sort_containers;
use crate::hooks::{every_while_visible, item_by_key, use_polled_container_data};
use crate::realtime::subscribe_to_events;

const TASK_DESCRIPTION_REFRESH_INTERVAL_MS: u32 = 15_000;
const EAGER_TASK_DESCRIPTION_REFRESH_INTERVAL_MS: u32 = 3000;
const INSTANCE_STATUS_REFRESH_INTERVAL_MS: u32 = 5000;

#[derive(Clone, Debug, PartialEq)]
struct TileMetadata {
    task_description: Option<String>,
    review_request: Option<ReviewRequestStatus>,
}

async fn fetch_tile_metadata(container_id: String) -> api::Result<Option<TileMetadata>> {
    let status = api::fetch_container_code_status(container_id).await?;
    let metadata = TileMetadata {
        task_description: status
            .current_task_description
            .map(|description| description.trim().to_owned())
            .filter(|description| !description.is_empty()),
        review_request: status.review_request,
    };
    Ok((metadata.task_description.is_some() || metadata.review_request.is_some()).then_some(metadata))
}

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
    Failed(String),
    Empty,
    Listed,
}

#[component]
pub fn Home() -> impl IntoView {
    let containers = RwSignal::new(Vec::<ManagedContainer>::new());
    let show_modal = RwSignal::new(false);
    let delete_scope = RwSignal::new(None::<DeleteScope>);
    let loading = RwSignal::new(true);
    let error = RwSignal::new(None::<String>);

    let metadata =
        use_polled_container_data(containers.into(), fetch_tile_metadata, TASK_DESCRIPTION_REFRESH_INTERVAL_MS);
    let instance_statuses = use_polled_container_data(
        containers.into(),
        async |id| api::fetch_container_instance_status(id).await.map(Some),
        INSTANCE_STATUS_REFRESH_INTERVAL_MS,
    );
    let refresh = move |refreshed: Vec<ManagedContainer>| {
        metadata.refresh.try_run(refreshed.clone());
        instance_statuses.refresh.try_run(refreshed);
    };

    let load = Callback::new(move |()| {
        spawn_local(async move {
            match api::fetch_containers().await {
                Ok(fetched) => {
                    containers.set(fetched.clone());
                    refresh(fetched);
                    error.set(None);
                }
                Err(failure) => {
                    leptos::logging::error!("Failed to load containers: {failure}");
                    error.set(Some("Failed to load containers".to_owned()));
                }
            }
            loading.set(false);
        });
    });
    load.run(());

    keep_until_cleanup(subscribe_to_events(
        move |event| match event {
            AppEvent::ContainerUpdated(updated) => {
                let running = (updated.status == "running").then(|| updated.clone());
                containers.update(|containers| match containers.iter_mut().find(|c| c.id == updated.id) {
                    Some(existing) => *existing = updated,
                    None => containers.insert(0, updated),
                });
                if let Some(running) = running {
                    refresh(vec![running]);
                }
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
        move || load.run(()),
    ));

    let undescribed = Memo::new(move |_| {
        let described = |id: &str| {
            metadata.with(|metadata| metadata.get(id).is_some_and(|metadata| metadata.task_description.is_some()))
        };
        containers.with(|containers| {
            containers
                .iter()
                .filter(|container| container.status == "running" && !described(&container.id))
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    Effect::new(move |_| {
        let pending = undescribed.get();
        if !pending.is_empty() {
            every_while_visible(EAGER_TASK_DESCRIPTION_REFRESH_INTERVAL_MS, move || {
                metadata.refresh.run(pending.clone());
            });
        }
    });

    let sorted = Memo::new(move |_| {
        instance_statuses
            .with(|statuses| containers.with(|containers| sort_containers(containers, |id| statuses.get(id))))
    });

    let add_created = Callback::new(move |created: Vec<ManagedContainer>| {
        let running: Vec<ManagedContainer> =
            created.iter().filter(|container| container.status == "running").cloned().collect();
        containers.update(|containers| {
            let known = |id: &str| containers.iter().any(|container| container.id == id);
            let added: Vec<_> = created.into_iter().filter(|container| !known(&container.id)).collect();
            containers.splice(0..0, added);
        });
        refresh(running);
    });

    let state = Memo::new(move |_| match (loading.get(), error.get()) {
        (true, _) => PageState::Loading,
        (false, Some(error)) => PageState::Failed(error),
        (false, None) if containers.with(Vec::is_empty) => PageState::Empty,
        (false, None) => PageState::Listed,
    });

    let card = move |container: ManagedContainer| {
        let id = StoredValue::new(container.id);
        let container = item_by_key(move || {
            id.with_value(|id| containers.with(|containers| containers.iter().find(|c| c.id == *id).cloned()))
        });
        let metadata = Memo::new(move |_| id.with_value(|id| metadata.get(id)));
        let title = Signal::derive(move || {
            metadata
                .get()
                .and_then(|metadata| metadata.task_description)
                .unwrap_or_else(|| container.with(|container| short_name(&container.name).to_owned()))
        });
        view! {
            <ContainerCard
                container=container
                title=title
                review_request=Signal::derive(move || metadata.get().and_then(|metadata| metadata.review_request))
                instance_status=Signal::derive(move || id.with_value(|id| instance_statuses.get(id)))
                on_removed=load
            />
        }
    };

    view! {
        <div class="min-h-screen bg-slate-950 text-slate-100">
            <Header>
                <button
                    on:click=move |_| delete_scope.set(Some(DeleteScope::Finished))
                    class="px-3.5 py-2 bg-slate-800 hover:bg-slate-700 text-rose-200 rounded-lg text-sm font-medium transition-colors border border-slate-700"
                >
                    "Delete Finished"
                </button>
                <button
                    on:click=move |_| delete_scope.set(Some(DeleteScope::All))
                    class="px-3.5 py-2 bg-rose-900/70 hover:bg-rose-800 text-rose-100 rounded-lg text-sm font-medium transition-colors border border-rose-800"
                >
                    "Delete All"
                </button>
                <button
                    on:click=move |_| show_modal.set(true)
                    class="px-3.5 py-2 bg-slate-700 hover:bg-slate-600 text-slate-100 rounded-lg text-sm font-semibold transition-colors border border-slate-600"
                >
                    "New Container"
                </button>
            </Header>
            <ConnectionBanner />
            <main class="max-w-7xl mx-auto px-4 py-8">
                {move || match state.get() {
                    PageState::Loading => view! { <PageSpinner /> }.into_any(),
                    PageState::Failed(message) => view! { <PageError message=message on_retry=load /> }.into_any(),
                    PageState::Empty => {
                        view! {
                            <div class="text-center py-24 rounded-2xl border border-slate-800 bg-slate-900/50 text-slate-400">
                                <p class="text-lg text-slate-200">"No containers running"</p>
                                <p class="mt-2 text-sm">
                                    "Click \"New Container\" to spawn a development environment."
                                </p>
                            </div>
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
                                    load.run(());
                                })
                            />
                        }
                    })
            }}
            <Footer />
        </div>
    }
}
