use crc_protocol::{AppEvent, RepoSource, TASK_STEPS, WatchedRepo, WatchedRepoPatch};
use leptos::prelude::*;

use crate::api::{self, RepoEntry, RepoList};
use crate::browser::{format_timestamp, keep_until_cleanup};
use crate::collation::locale_compare;
use crate::components::config_picker::ConfigTemplatePicker;
use crate::components::confirm_delete::ConfirmDeleteModal;
use crate::components::feedback::{EmptyState, ErrorAlert, Spinner};
use crate::components::layout::{ConnectionBanner, Footer, Header, PageError, StaleNotice};
use crate::components::repo_picker::{RepoPicker, SourceTag};
use crate::components::stored_config::{
    AvailableConfigs, StoredConfigEditor, StoredSwitch, use_config_choice, use_stored_config_picker,
};
use crate::config_choice::{ConfigPickerState, default_config_picker, describe_config};
use crate::hooks::{LoadState, Submission, item_by_key, upsert_by_id, use_highlighted_id, use_page_load};
use crate::realtime::subscribe_to_events;

fn describe_pending(watch: &WatchedRepo) -> Option<String> {
    let prefix = match watch.repo_source {
        RepoSource::Gitlab => "!",
        RepoSource::Github => "#",
    };
    let pending: Vec<String> = watch
        .pending_since
        .iter()
        .map(|(id, since)| format!("{prefix}{id} (since {})", format_timestamp(since)))
        .collect();
    (!pending.is_empty()).then(|| pending.join(", "))
}

#[component]
fn WatchedRepoRow(
    watch: Memo<WatchedRepo>,
    available: AvailableConfigs,
    highlighted: Memo<Option<String>>,
    on_changed: Callback<WatchedRepo>,
    on_delete: Callback<WatchedRepo>,
) -> impl IntoView {
    let WatchedRepo { id, repo_source, repo_full_name, .. } = watch.get_untracked();
    let label = repo_full_name.clone();
    let stored = Memo::new(move |_| watch.with(|watch| Some(watch.config_by_step.clone())));
    let paused = Memo::new(move |_| watch.with(|watch| watch.paused));
    let picker = use_stored_config_picker(stored, available);
    let choice = use_config_choice(picker);
    let submission = Submission::new();
    let save = move |patch: WatchedRepoPatch| {
        let id = watch.with_untracked(|watch| watch.id.clone());
        submission.run(async move {
            on_changed.try_run(api::update_watched_repo(&id, patch).await?);
            Ok(())
        });
    };
    let is_highlighted = {
        let id = id.clone();
        move || highlighted.with(|highlighted| highlighted.as_ref() == Some(&id))
    };
    let pending = move || {
        watch.with(describe_pending).map(|pending| {
            view! {
                <dt class="text-base-content/60">"Waiting"</dt>
                <dd
                    class="break-words"
                    data-testid="pending"
                    title="A task starts once the PR/MR has settled and no existing task could turn out to own it"
                >
                    {pending}
                </dd>
            }
        })
    };

    view! {
        <article
            id=id
            aria-label=label
            data-highlighted=move || is_highlighted().then_some("")
            class="card card-border bg-base-200 p-4 gap-3 data-highlighted:border-primary"
        >
            <div class="flex items-start justify-between gap-3">
                <h2 class="min-w-0 break-words text-sm font-semibold">
                    <SourceTag source=repo_source />
                    {repo_full_name}
                </h2>
                <StoredSwitch
                    label="Paused"
                    aria_label=None
                    checked=paused
                    disabled=submission.busy
                    on_toggle=Callback::new(move |()| {
                        save(WatchedRepoPatch {
                            paused: Some(!paused.get_untracked()),
                            ..WatchedRepoPatch::default()
                        });
                    })
                />
            </div>
            <dl class="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-xs">
                <dt class="text-base-content/60">"Configuration"</dt>
                <dd class="break-words" data-testid="stored-config">
                    {move || stored.with(|stored| describe_config(stored.as_ref()))}
                </dd>
                <dt class="text-base-content/60">"Last checked"</dt>
                <dd class="">
                    {move || {
                        watch.with(|watch| watch.last_checked_at.as_deref().map_or("Never".to_owned(), format_timestamp))
                    }}
                </dd>
                {pending}
            </dl>
            <Show when=move || paused.get()>
                <p class="text-xs text-base-content/60">"PRs/MRs opened while paused get a task when you unpause."</p>
            </Show>
            <ErrorAlert error=Signal::derive(move || watch.with(|watch| watch.error.clone())) />
            <ErrorAlert error=submission.error role="alert" />
            <StoredConfigEditor
                available=available
                picker=picker
                choice=choice
                busy=submission.busy
                on_save=Callback::new(move |config| save(WatchedRepoPatch { paused: None, config }))
            />
            <div>
                <button
                    type="button"
                    on:click=move |_| on_delete.run(watch.get_untracked())
                    disabled=submission.busy
                    class="btn btn-soft btn-error btn-sm"
                >
                    "Stop watching"
                </button>
            </div>
        </article>
    }
}

#[component]
fn WatchRepoForm(
    watches: RwSignal<Vec<WatchedRepo>>,
    repos: RwSignal<RepoList>,
    available: AvailableConfigs,
    picker: RwSignal<ConfigPickerState>,
    on_added: Callback<WatchedRepo>,
) -> impl IntoView {
    let selected_repo = RwSignal::new(None::<RepoEntry>);
    let choice = use_config_choice(picker);
    let submission = Submission::new();
    let already_watched = Memo::new(move |_| {
        selected_repo.with(|selected| {
            selected.as_ref().is_some_and(|selected| {
                watches.with(|watches| {
                    watches.iter().any(|watch| {
                        watch.repo_source == selected.repo.repo_source
                            && watch.repo_full_name == selected.repo.repo_full_name
                    })
                })
            })
        })
    });
    let add = move |_| {
        let (Some(RepoEntry { repo, .. }), Some(choice)) = (selected_repo.get_untracked(), choice.get_untracked())
        else {
            return;
        };
        submission.run(async move {
            on_added.try_run(api::create_watched_repo(repo, choice).await?);
            selected_repo.set(None);
            Ok(())
        });
    };

    view! {
        <section
            aria-label="Watch a repository"
            class="card card-border bg-base-200 p-4 gap-3"
        >
            <p class="text-sm text-base-content/60">
                "Every PR/MR opened in a watched repository from now on gets its own task, unless a task already holds it. PRs/MRs from forks are skipped."
            </p>
            <RepoPicker repos=repos selected=selected_repo />
            <ConfigTemplatePicker
                configs=available.configs
                templates=available.templates
                steps=Signal::stored(TASK_STEPS.to_vec())
                picker=picker
            />
            <ErrorAlert error=submission.error role="alert" />
            <div class="flex items-center justify-end gap-3">
                <Show when=move || already_watched.get()>
                    <p class="text-xs text-base-content/60">"This repository is already watched."</p>
                </Show>
                <button
                    type="button"
                    on:click=add
                    disabled=move || {
                        submission.busy.get() || selected_repo.with(Option::is_none) || choice.with(Option::is_none)
                            || already_watched.get()
                    }
                    class="btn btn-primary btn-sm"
                >
                    "Watch repository"
                </button>
            </div>
        </section>
    }
}

#[component]
pub fn WatchedRepos() -> impl IntoView {
    let watches = RwSignal::new(Vec::<WatchedRepo>::new());
    let available = AvailableConfigs::new();
    let repos = RwSignal::new(RepoList::default());
    let picker = RwSignal::new(ConfigPickerState::default());
    let deleting = RwSignal::new(None::<WatchedRepo>);

    let page = use_page_load(
        "Failed to load watched repositories",
        async || {
            futures::try_join!(
                api::fetch_watched_repos(),
                api::fetch_configs(),
                api::fetch_config_templates(),
                api::fetch_repos()
            )
        },
        move |(fetched_watches, configs, templates, fetched_repos)| {
            watches.set(fetched_watches);
            picker.update(|picker| {
                if picker.selection.is_empty() {
                    *picker = default_config_picker(&templates, &configs);
                }
            });
            available.configs.set(configs);
            available.templates.set(templates);
            repos.set(fetched_repos);
        },
    );
    let highlighted = use_highlighted_id(page);
    page.load.run(());

    let upsert = Callback::new(move |watch: WatchedRepo| {
        watches.update(|watches| upsert_by_id(watches, watch, |watch| &watch.id));
    });
    let remove = move |id: &str| watches.update(|watches| watches.retain(|watch| watch.id != id));
    keep_until_cleanup(subscribe_to_events(
        move |event| match event {
            AppEvent::WatchedRepoUpdated(updated) => upsert.run(updated),
            AppEvent::WatchedRepoRemoved(removed) => remove(&removed.id),
            AppEvent::ContainerUpdated(_)
            | AppEvent::ContainerRemoved(_)
            | AppEvent::TaskUpdated(_)
            | AppEvent::TaskRemoved(_)
            | AppEvent::QuickPromptUpdated(_)
            | AppEvent::QuickPromptRemoved(_) => {}
        },
        move || page.load.run(()),
    ));

    let sorted_ids = Memo::new(move |_| {
        watches.with(|watches| {
            let mut sorted: Vec<&WatchedRepo> = watches.iter().collect();
            sorted.sort_by(|a, b| locale_compare(&a.repo_full_name, &b.repo_full_name));
            sorted.into_iter().map(|watch| watch.id.clone()).collect::<Vec<_>>()
        })
    });
    let row = move |id: String| {
        let watch = item_by_key(move || watches.with(|watches| watches.iter().find(|watch| watch.id == id).cloned()));
        view! {
            <WatchedRepoRow
                watch=watch
                available=available
                highlighted=highlighted
                on_changed=upsert
                on_delete=Callback::new(move |watch| deleting.set(Some(watch)))
            />
        }
    };
    let state = Memo::new(move |_| page.state());

    view! {
        <div class="min-h-screen">
            <Header />
            <ConnectionBanner />
            <main class="max-w-7xl mx-auto px-4 py-8 space-y-6">
                <StaleNotice page=page />
                {move || match state.get() {
                    LoadState::Loading => view! { <Spinner /> }.into_any(),
                    LoadState::Failed(message) => {
                        view! { <PageError message=message on_retry=page.load /> }.into_any()
                    }
                    LoadState::Loaded => {
                        view! {
                            <WatchRepoForm
                                watches=watches
                                repos=repos
                                available=available
                                picker=picker
                                on_added=upsert
                            />
                            <Show
                                when=move || sorted_ids.with(|ids| !ids.is_empty())
                                fallback=|| {
                                    view! {
                                        <EmptyState title="No watched repositories yet">"Pick a repository and a configuration above."</EmptyState>
                                    }
                                }
                            >
                                <div class="grid grid-cols-1 lg:grid-cols-2 gap-4">
                                    <For each=move || sorted_ids.get() key=Clone::clone children=row />
                                </div>
                            </Show>
                        }
                            .into_any()
                    }
                }}
            </main>
            <Footer />
            {move || {
                deleting
                    .get()
                    .map(|watch| {
                        let id = StoredValue::new(watch.id);
                        view! {
                            <ConfirmDeleteModal
                                title="Stop watching repository"
                                message=format!(
                                    "Stop watching {}? Tasks it already started are kept.",
                                    watch.repo_full_name,
                                )
                                confirm_label="Stop watching"
                                on_confirm=move || {
                                    let id = id.get_value();
                                    async move { api::delete_watched_repo(&id).await }
                                }
                                on_close=Callback::new(move |()| deleting.set(None))
                                on_deleted=Callback::new(move |()| {
                                    id.with_value(|id| remove(id));
                                    deleting.set(None);
                                })
                            />
                        }
                    })
            }}
        </div>
    }
}
