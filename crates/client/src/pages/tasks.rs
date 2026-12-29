use std::collections::HashMap;

use crc_protocol::time::Instant;
use crc_protocol::{AppEvent, ReleaseChainStatus, RepoRef, RepoSource, Task, release_chain_status};
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::NavigateOptions;
use leptos_router::hooks::{use_navigate, use_query_map};

use crate::api;
use crate::browser::{clock_time, confirm, keep_until_cleanup, now};
use crate::components::confirm_delete::ConfirmDeleteModal;
use crate::components::layout::{ConnectionBanner, Footer, Header, PageError, PageSpinner};
use crate::components::new_task::NewTaskModal;
use crate::components::select::SelectOption;
use crate::components::task_card::TaskCard;
use crate::hooks::{every, item_by_key};
use crate::realtime::subscribe_to_events;
use crate::release_chain_text::{
    RELEASE_COOLDOWN_MINUTES, release_chain_text, release_now_confirmation, release_threshold_text, status_kind,
};
use crate::task_order::{ArrangedTasks, arrange_tasks, ref_key, release_positions, task_repos};

const CLOCK_INTERVAL_MS: u32 = 60_000;

#[derive(Clone, Debug, PartialEq)]
enum PageState {
    Loading,
    Failed(String),
    Empty,
    Listed,
}

#[derive(Clone, Copy)]
struct TaskList {
    tasks: RwSignal<Vec<Task>>,
    now: RwSignal<Instant>,
    arranged: Memo<ArrangedTasks>,
    positions: Memo<HashMap<String, usize>>,
    selected_repo: Memo<Option<RepoRef>>,
}

impl TaskList {
    fn upsert(self, updated: Task) {
        self.now.set(now());
        self.tasks.update(|tasks| match tasks.iter_mut().find(|task| task.id == updated.id) {
            Some(existing) => *existing = updated,
            None => tasks.insert(0, updated),
        });
    }

    fn remove(self, id: &str) {
        self.tasks.update(|tasks| tasks.retain(|task| task.id != id));
    }

    fn card(self, id: String, numbered: bool) -> impl IntoView {
        let id = StoredValue::new(id);
        let task = item_by_key(move || {
            id.with_value(|id| self.tasks.with(|tasks| tasks.iter().find(|task| task.id == *id).cloned()))
        });
        let position = move || {
            id.with_value(|id| self.positions.with(|positions| positions.get(id).copied())).filter(|_| numbered)
        };
        view! {
            <TaskCard
                task=task
                release_position=Signal::derive(position)
                on_changed=Callback::new(move |updated| self.upsert(updated))
                on_removed=Callback::new(move |id: String| self.remove(&id))
            />
        }
    }

    fn other_cards(self, numbered: bool) -> impl IntoView {
        view! {
            <For
                each=move || self.arranged.with(|arranged| ids(&arranged.others))
                key=Clone::clone
                children=move |id| self.card(id, numbered)
            />
        }
    }
}

fn ids(tasks: &[Task]) -> Vec<String> {
    tasks.iter().map(|task| task.id.clone()).collect()
}

fn repo_label(repo: &RepoRef) -> String {
    let forge = match repo.repo_source {
        RepoSource::Gitlab => "GitLab",
        RepoSource::Github => "GitHub",
    };
    format!("{} ({forge})", repo.repo_full_name)
}

#[component]
fn RepoFilter(list: TaskList) -> impl IntoView {
    let navigate = use_navigate();
    let repos = Memo::new(move |_| list.tasks.with(|tasks| task_repos(tasks)));
    let current = Memo::new(move |_| list.selected_repo.with(|repo| repo.as_ref().map(ref_key).unwrap_or_default()));
    let select = move |key: String| {
        let path = if key.is_empty() {
            "/tasks".to_owned()
        } else {
            format!("/tasks?repo={}", js_sys::encode_uri_component(&key))
        };
        navigate(&path, NavigateOptions { replace: true, scroll: false, ..NavigateOptions::default() });
    };
    view! {
        <div class="mb-6 flex flex-wrap items-center gap-3">
            <label for="task-repo-filter" class="text-sm text-slate-400">
                "Repository"
            </label>
            <select
                id="task-repo-filter"
                on:change:target=move |event| select(event.target().value())
                class="min-w-0 max-w-full rounded-lg border border-slate-700 bg-slate-900 px-3 py-2 text-sm text-slate-100"
            >
                <SelectOption value="" label="All repositories" current=current />
                <For each=move || repos.get() key=Clone::clone let:repo>
                    <SelectOption value=ref_key(&repo) label=repo_label(&repo) current=current />
                </For>
            </select>
        </div>
    }
}

#[derive(Clone, Debug, PartialEq)]
enum StackRow {
    Threshold,
    Member { id: String, index: usize },
}

#[component]
fn ReleaseStack(list: TaskList, #[prop(into)] releasing: Signal<bool>) -> impl IntoView {
    let slice_size = Memo::new(move |_| list.arranged.with(|arranged| arranged.slice_size));
    let stack_size = Memo::new(move |_| list.arranged.with(|arranged| arranged.release_candidates.len()));
    let rows = Memo::new(move |_| {
        list.arranged.with(|arranged| {
            let members = ids(&arranged.release_candidates).into_iter().enumerate();
            let mut rows: Vec<StackRow> = members.map(|(index, id)| StackRow::Member { id, index }).collect();
            rows.insert(arranged.slice_size, StackRow::Threshold);
            rows
        })
    });
    let index_of = move |id: &str| {
        list.arranged.with(|arranged| arranged.release_candidates.iter().position(|task| task.id == id))
    };

    let member = move |id: String| {
        let index = item_by_key({
            let id = id.clone();
            move || index_of(&id)
        });
        let in_slice = Memo::new(move |_| index.get() < slice_size.get());
        view! {
            <li data-in-slice=move || in_slice.get().to_string() class="flex items-stretch gap-3">
                <div class="flex w-8 shrink-0 flex-col items-center">
                    <span class=move || {
                        let colours = if in_slice.get() {
                            "border-teal-800/80 bg-teal-500/10 text-teal-300"
                        } else {
                            "border-slate-700/80 bg-slate-800/60 text-slate-400"
                        };
                        format!(
                            "flex h-8 w-8 items-center justify-center rounded-full border text-sm font-semibold {colours}",
                        )
                    }>{move || index.get() + 1}</span>
                    <Show when=move || index.get() + 1 < stack_size.get()>
                        <span class=move || {
                            let colour = if index.get() + 1 < slice_size.get() {
                                "bg-teal-800/60"
                            } else {
                                "bg-slate-700/60"
                            };
                            format!("mt-1 w-px flex-1 {colour}")
                        }></span>
                    </Show>
                </div>
                <div class="min-w-0 flex-1">{list.card(id, true)}</div>
            </li>
        }
    };
    let threshold = move || {
        view! {
            <li
                data-testid="release-threshold"
                data-slice-size=move || slice_size.get().to_string()
                role="separator"
                class="flex items-center gap-3 text-xs font-semibold uppercase tracking-wide text-teal-300"
            >
                <span class="h-px flex-1 bg-teal-500/70"></span>
                <span>
                    {move || release_threshold_text(slice_size.get(), stack_size.get(), releasing.get())}
                </span>
                <span class="h-px flex-1 bg-teal-500/70"></span>
            </li>
        }
    };

    view! {
        <ol data-testid="release-candidate-stack" class="mt-4 flex flex-col gap-3">
            <For
                each=move || rows.get()
                key=|row| match row {
                    StackRow::Threshold => None,
                    StackRow::Member { id, .. } => Some(id.clone()),
                }
                children=move |row| match row {
                    StackRow::Threshold => threshold().into_any(),
                    StackRow::Member { id, .. } => member(id).into_any(),
                }
            />
        </ol>
    }
}

#[component]
fn ReleaseCandidates(list: TaskList) -> impl IntoView {
    let releasing_now = RwSignal::new(false);
    let release_error = RwSignal::new(None::<String>);
    let status = Memo::new(move |_| {
        list.arranged.with(|arranged| {
            release_chain_status(&arranged.release_candidates.iter().collect::<Vec<_>>(), list.now.get())
        })
    });
    let has_candidates = Memo::new(move |_| status.with(Option::is_some));
    let releasing =
        Memo::new(move |_| status.with(|status| matches!(status, Some(ReleaseChainStatus::Releasing { .. }))));
    let slice_size = move || list.arranged.with(|arranged| arranged.slice_size);

    let release_now = move |_| {
        let Some(repo) = list.selected_repo.get_untracked() else { return };
        let (slice_size, stack_size) =
            list.arranged.with_untracked(|arranged| (arranged.slice_size, arranged.release_candidates.len()));
        if !confirm(&release_now_confirmation(slice_size, stack_size)) {
            return;
        }
        releasing_now.set(true);
        release_error.set(None);
        spawn_local(async move {
            match api::release_candidates_now(&repo).await {
                Ok(released) => released.into_iter().for_each(|task| list.upsert(task)),
                Err(failure) => {
                    leptos::logging::error!("Failed to start the release: {failure}");
                    release_error.set(Some(failure.message));
                }
            }
            releasing_now.set(false);
        });
    };

    view! {
        <section aria-labelledby="release-candidates-heading" class="mb-8">
            <h2
                id="release-candidates-heading"
                class="text-sm font-semibold uppercase tracking-wide text-teal-300"
            >
                "Release candidates"
            </h2>
            <p class="mt-1 text-sm text-slate-400">
                {format!(
                    "Stacked in release order: each PR/MR builds on the one before it. Once every member has settled (ready, awaiting approval, failed, paused or blocked behind one of those), the approved and ready members at the front of the chain merge into the main branch in one go after their {RELEASE_COOLDOWN_MINUTES} minute approval cooldown, from the top of this list down to the line. Everything below the line stays in the pool for a later release.",
                )}
            </p>
            <Show
                when=move || has_candidates.get()
                fallback=|| {
                    view! {
                        <p data-testid="release-candidates-empty" class="mt-4 text-sm text-slate-500">
                            "No release candidates: a task joins the chain when its PR/MR is approved."
                        </p>
                    }
                }
            >
                <div class="mt-3 flex flex-wrap items-center gap-3">
                    <p
                        data-testid="release-chain-status"
                        data-status=move || status.with(|status| status.as_ref().map(status_kind))
                        class="inline-flex rounded-lg border border-teal-800/80 bg-teal-500/10 px-3 py-1.5 text-sm text-teal-300"
                    >
                        {move || {
                            let positions = list.positions.get();
                            status
                                .with(|status| {
                                    status.as_ref().map(|status| release_chain_text(status, &positions, clock_time))
                                })
                        }}
                    </p>
                    <button
                        data-testid="release-now"
                        on:click=release_now
                        disabled=move || releasing_now.get() || releasing.get() || slice_size() == 0
                        title="Merge the release candidates above the line now, without waiting for the cooldown or for the other tasks to settle"
                        class="px-3 py-1.5 bg-teal-700 hover:bg-teal-600 text-teal-50 rounded-lg text-sm font-semibold transition-colors border border-teal-600 disabled:cursor-not-allowed disabled:opacity-50"
                    >
                        "Release immediately"
                    </button>
                    {move || {
                        release_error
                            .get()
                            .map(|error| {
                                view! {
                                    <p data-testid="release-now-error" class="text-sm text-rose-300">
                                        {error}
                                    </p>
                                }
                            })
                    }}
                </div>
                <ReleaseStack list=list releasing=releasing />
            </Show>
        </section>
    }
}

#[component]
fn OtherTasks(list: TaskList) -> impl IntoView {
    let has_others = Memo::new(move |_| list.arranged.with(|arranged| !arranged.others.is_empty()));
    view! {
        <section aria-labelledby="other-tasks-heading">
            <h2 id="other-tasks-heading" class="text-sm font-semibold uppercase tracking-wide text-slate-400">
                "Other tasks"
            </h2>
            <Show
                when=move || has_others.get()
                fallback=|| {
                    view! {
                        <p data-testid="other-tasks-empty" class="mt-4 text-sm text-slate-500">
                            "No other tasks in this repository."
                        </p>
                    }
                }
            >
                <div
                    data-testid="other-tasks"
                    class="mt-4 grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 gap-5"
                >
                    {list.other_cards(false)}
                </div>
            </Show>
        </section>
    }
}

#[component]
pub fn Tasks() -> impl IntoView {
    let tasks = RwSignal::new(Vec::<Task>::new());
    let show_modal = RwSignal::new(false);
    let show_delete_merged = RwSignal::new(false);
    let loading = RwSignal::new(true);
    let error = RwSignal::new(None::<String>);
    let query = use_query_map();
    let selected_repo = Memo::new(move |_| {
        let key = query.with(|query| query.get("repo"))?;
        tasks.with(|tasks| tasks.iter().map(Task::repo).find(|repo| ref_key(repo) == key))
    });
    let list = TaskList {
        tasks,
        now: RwSignal::new(now()),
        arranged: Memo::new(move |_| {
            tasks.with(|tasks| selected_repo.with(|repo| arrange_tasks(tasks, repo.as_ref())))
        }),
        positions: Memo::new(move |_| tasks.with(|tasks| release_positions(tasks))),
        selected_repo,
    };
    every(CLOCK_INTERVAL_MS, move || list.now.set(now()));

    let load = Callback::new(move |()| {
        spawn_local(async move {
            match api::fetch_tasks().await {
                Ok(fetched) => {
                    tasks.set(fetched);
                    error.set(None);
                }
                Err(failure) => {
                    leptos::logging::error!("Failed to load tasks: {failure}");
                    error.set(Some("Failed to load tasks".to_owned()));
                }
            }
            loading.set(false);
        });
    });
    load.run(());

    keep_until_cleanup(subscribe_to_events(
        move |event| match event {
            AppEvent::TaskUpdated(updated) => list.upsert(*updated),
            AppEvent::TaskRemoved(removed) => list.remove(&removed.id),
            AppEvent::ContainerUpdated(_)
            | AppEvent::ContainerRemoved(_)
            | AppEvent::QuickPromptUpdated(_)
            | AppEvent::QuickPromptRemoved(_)
            | AppEvent::WatchedRepoUpdated(_)
            | AppEvent::WatchedRepoRemoved(_) => {}
        },
        move || load.run(()),
    ));

    let add_created = Callback::new(move |created: Vec<Task>| {
        tasks.update(|tasks| {
            let known = |id: &str| tasks.iter().any(|task| task.id == id);
            let added: Vec<_> = created.into_iter().filter(|task| !known(&task.id)).collect();
            tasks.splice(0..0, added);
        });
    });

    let state = Memo::new(move |_| match (loading.get(), error.get()) {
        (true, _) => PageState::Loading,
        (false, Some(error)) => PageState::Failed(error),
        (false, None) if tasks.with(Vec::is_empty) => PageState::Empty,
        (false, None) => PageState::Listed,
    });
    let by_repo = Memo::new(move |_| selected_repo.with(|repo| repo.as_ref().map(ref_key)));

    view! {
        <div class="min-h-screen bg-slate-950 text-slate-100">
            <Header>
                <button
                    on:click=move |_| show_delete_merged.set(true)
                    class="px-3.5 py-2 bg-slate-800 hover:bg-slate-700 text-rose-200 rounded-lg text-sm font-medium transition-colors border border-slate-700"
                >
                    "Delete Merged"
                </button>
                <button
                    on:click=move |_| show_modal.set(true)
                    class="px-3.5 py-2 bg-slate-700 hover:bg-slate-600 text-slate-100 rounded-lg text-sm font-semibold transition-colors border border-slate-600"
                >
                    "New Task"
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
                                <p class="text-lg text-slate-200">"No tasks yet"</p>
                                <p class="mt-2 text-sm">
                                    "Click \"New Task\" to shepherd a work item from issue to merged PR/MR."
                                </p>
                            </div>
                        }
                            .into_any()
                    }
                    PageState::Listed => {
                        view! {
                            <RepoFilter list=list />
                            {move || match by_repo.get() {
                                None => {
                                    view! {
                                        <div class="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 gap-5">
                                            {list.other_cards(true)}
                                        </div>
                                    }
                                        .into_any()
                                }
                                Some(_) => {
                                    view! {
                                        <ReleaseCandidates list=list />
                                        <OtherTasks list=list />
                                    }
                                        .into_any()
                                }
                            }}
                        }
                            .into_any()
                    }
                }}
            </main>
            <Show when=move || show_modal.get()>
                <NewTaskModal
                    on_close=Callback::new(move |()| show_modal.set(false))
                    on_created=add_created
                />
            </Show>
            <Show when=move || show_delete_merged.get()>
                <ConfirmDeleteModal
                    title="Delete Merged Tasks"
                    message="This will delete all merged tasks. This action cannot be undone."
                    confirm_label="Delete Merged"
                    on_confirm=api::delete_merged_tasks
                    on_close=Callback::new(move |()| show_delete_merged.set(false))
                    on_deleted=Callback::new(move |()| {
                        show_delete_merged.set(false);
                        load.run(());
                    })
                />
            </Show>
            <Footer />
        </div>
    }
}
