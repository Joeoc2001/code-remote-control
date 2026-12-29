use crc_protocol::prompts::{
    ReviewNitMode, build_fix_ci_prompt, build_issue_prompt, build_rebase_prompt, build_review_comments_prompt,
    build_review_request_prompt,
};
use crc_protocol::{ConfigSummary, ManagedContainer, RepoRef, RepoReviewRequest, RepoSource, ReviewRequestCiState};
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::{self, RepoEntry, RepoList};
use crate::components::prose::ProseTextArea;
use crate::components::repo_picker::RepoPicker;
use crate::components::select::SelectOption;
use crate::config_choice::config_option_label;
use crate::hooks::use_modal;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpawnManyMode {
    Issues,
    ReviewRequests,
    ReviewComments,
    Rebase,
    FixCi,
    Text,
}

const SPAWN_MANY_MODES: [(SpawnManyMode, &str); 6] = [
    (SpawnManyMode::Issues, "Issues"),
    (SpawnManyMode::ReviewRequests, "Review PR/MRs"),
    (SpawnManyMode::ReviewComments, "Fix Comments"),
    (SpawnManyMode::Rebase, "Rebase on Main"),
    (SpawnManyMode::FixCi, "Fix Failing CI"),
    (SpawnManyMode::Text, "Pasted Text"),
];

#[derive(Clone, Debug, PartialEq)]
struct SpawnItem {
    label: String,
    prompt: String,
    selected: bool,
}

impl SpawnItem {
    fn new(label: String, prompt: String) -> Self {
        SpawnItem { label, prompt, selected: true }
    }
}

fn review_request_noun(source: RepoSource) -> &'static str {
    match source {
        RepoSource::Gitlab => "merge request",
        RepoSource::Github => "pull request",
    }
}

fn mode_description(mode: SpawnManyMode, source: RepoSource) -> Option<String> {
    let noun = review_request_noun(source);
    match mode {
        SpawnManyMode::Issues => {
            let noun = match source {
                RepoSource::Gitlab => "issue and work item",
                RepoSource::Github => "issue",
            };
            Some(format!("Spawn one container for every open {noun} on the selected repository."))
        }
        SpawnManyMode::ReviewRequests => Some(format!(
            "Spawn one container for every open {noun} to review it and leave comments with suggestions and recommendations."
        )),
        SpawnManyMode::ReviewComments => Some(format!(
            "Spawn one container for every open {noun} with unresolved comments to address all open comments and close them as they are resolved."
        )),
        SpawnManyMode::Rebase => Some(format!(
            "Spawn one container for every open {noun} with merge conflicts to rebase it onto the main branch, resolve the conflicts, and fold in any nits left by earlier reviews."
        )),
        SpawnManyMode::FixCi => Some(format!(
            "Spawn one container for every open {noun} with failing CI to investigate and fix the failures."
        )),
        SpawnManyMode::Text => None,
    }
}

fn empty_error(mode: SpawnManyMode, source: RepoSource) -> String {
    let noun = review_request_noun(source);
    match mode {
        SpawnManyMode::Issues => "No open issues or work items found".to_owned(),
        SpawnManyMode::ReviewRequests => format!("No open {noun}s found"),
        SpawnManyMode::ReviewComments => format!("No open {noun}s with unresolved comments found"),
        SpawnManyMode::Rebase => format!("No open {noun}s with merge conflicts found"),
        SpawnManyMode::FixCi => format!("No open {noun}s with failing CI found"),
        SpawnManyMode::Text => "Paste at least one non-empty line".to_owned(),
    }
}

fn prepare_label(mode: SpawnManyMode) -> &'static str {
    match mode {
        SpawnManyMode::Issues => "Preview Issue Containers",
        SpawnManyMode::ReviewRequests => "Preview Review Containers",
        SpawnManyMode::ReviewComments => "Preview Comment Fix Containers",
        SpawnManyMode::Rebase => "Preview Rebase Containers",
        SpawnManyMode::FixCi => "Preview CI Fix Containers",
        SpawnManyMode::Text => "Preview Pasted Containers",
    }
}

async fn review_request_items(
    repo: &RepoRef,
    wanted: fn(&RepoReviewRequest) -> bool,
    prompt: fn(&RepoReviewRequest) -> String,
) -> api::Result<Vec<SpawnItem>> {
    let review_requests = api::fetch_repo_review_requests(repo).await?;
    Ok(review_requests
        .iter()
        .filter(|item| wanted(item))
        .map(|item| SpawnItem::new(format!("{} {}", item.reference, item.title), prompt(item)))
        .collect())
}

async fn spawn_items(mode: SpawnManyMode, repo: &RepoRef, pasted: &str) -> api::Result<Vec<SpawnItem>> {
    match mode {
        SpawnManyMode::Issues => Ok(api::fetch_repo_work_items(repo)
            .await?
            .iter()
            .map(|item| SpawnItem::new(format!("{} {}", item.reference, item.title), build_issue_prompt(item)))
            .collect()),
        SpawnManyMode::Text => Ok(pasted
            .split('\n')
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(|line| SpawnItem::new(line.to_owned(), line.to_owned()))
            .collect()),
        SpawnManyMode::Rebase => review_request_items(repo, |item| item.has_conflicts, build_rebase_prompt).await,
        SpawnManyMode::FixCi => {
            review_request_items(repo, |item| item.ci_state == ReviewRequestCiState::Failed, build_fix_ci_prompt).await
        }
        SpawnManyMode::ReviewComments => {
            review_request_items(repo, |item| item.has_unresolved_comments, build_review_comments_prompt).await
        }
        SpawnManyMode::ReviewRequests => {
            review_request_items(repo, |_| true, |item| build_review_request_prompt(item, ReviewNitMode::Threads)).await
        }
    }
}

const PRIMARY_BUTTON_CLASS: &str = "w-full px-4 py-2 bg-indigo-600 hover:bg-indigo-500 text-white rounded-lg text-sm font-medium transition-colors disabled:opacity-50 disabled:cursor-not-allowed";

#[component]
pub fn NewContainerModal(on_close: Callback<()>, on_created: Callback<Vec<ManagedContainer>>) -> impl IntoView {
    let configs = RwSignal::new(Vec::<ConfigSummary>::new());
    let repos = RwSignal::new(RepoList::default());
    let selected_config = RwSignal::new(String::new());
    let selected_repo = RwSignal::new(None::<RepoEntry>);
    let loading = RwSignal::new(true);
    let spawning = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let show_spawn_many = RwSignal::new(false);
    let mode = RwSignal::new(SpawnManyMode::Issues);
    let pasted_text = RwSignal::new(String::new());
    let items = RwSignal::new(None::<Vec<SpawnItem>>);
    use_modal(move || spawning.get_untracked(), on_close);

    spawn_local(async move {
        match futures::try_join!(api::fetch_configs(), api::fetch_repos()) {
            Ok((fetched_configs, fetched_repos)) => {
                if let Some(first) = fetched_configs.first() {
                    selected_config.set(first.name.clone());
                }
                configs.set(fetched_configs);
                repos.set(fetched_repos);
            }
            Err(failure) => error.set(Some(format!("Failed to load data: {failure}"))),
        }
        loading.set(false);
    });

    let repo = Memo::new(move |_| selected_repo.with(|selected| selected.as_ref().map(|entry| entry.repo.clone())));
    let source = move || repo.with(|repo| repo.as_ref().map_or(RepoSource::Github, |repo| repo.repo_source));
    let blocked =
        move || selected_config.with(String::is_empty) || repo.with(Option::is_none) || spawning.get() || loading.get();
    let selected_count = move || items.with(|items| items.iter().flatten().filter(|item| item.selected).count());

    Effect::new(move |_| {
        mode.track();
        repo.track();
        pasted_text.track();
        show_spawn_many.track();
        items.set(None);
    });

    let begin = move || {
        let repo = repo.get_untracked()?;
        let config = selected_config.get_untracked();
        if config.is_empty() {
            return None;
        }
        spawning.set(true);
        error.set(None);
        Some((config, repo))
    };

    let spawn_one = move |_| {
        let Some((config, repo)) = begin() else { return };
        spawn_local(async move {
            match api::create_container(config, repo).await {
                Ok(container) => {
                    on_created.try_run(vec![container]);
                    on_close.try_run(());
                }
                Err(failure) => error.set(Some(format!("Failed to spawn container: {failure}"))),
            }
            spawning.set(false);
        });
    };

    let prepare = move |_| {
        let Some((_, repo)) = begin() else { return };
        let mode = mode.get_untracked();
        let pasted = pasted_text.get_untracked();
        spawn_local(async move {
            match spawn_items(mode, &repo, &pasted).await {
                Ok(found) if found.is_empty() => error.set(Some(empty_error(mode, repo.repo_source))),
                Ok(found) => items.set(Some(found)),
                Err(failure) => error.set(Some(format!("Failed to load items: {failure}"))),
            }
            spawning.set(false);
        });
    };

    let spawn_many = move |_| {
        let prompts: Vec<String> = items.with_untracked(|items| {
            items.iter().flatten().filter(|item| item.selected).map(|item| item.prompt.clone()).collect()
        });
        if prompts.is_empty() {
            error.set(Some("Select at least one item to spawn".to_owned()));
            return;
        }
        let Some((config, repo)) = begin() else { return };
        spawn_local(async move {
            match api::create_containers(config, repo, prompts).await {
                Ok(result) => {
                    let spawned = result.containers.len();
                    if spawned > 0 {
                        on_created.try_run(result.containers);
                    }
                    if result.errors.is_empty() {
                        on_close.try_run(());
                    } else {
                        error.set(Some(format!("Spawned {spawned} containers, {} failed.", result.errors.len())));
                    }
                }
                Err(failure) => error.set(Some(format!("Failed to spawn containers: {failure}"))),
            }
            spawning.set(false);
        });
    };

    let select_all = move |selected: bool| {
        items.update(|items| items.iter_mut().flatten().for_each(|item| item.selected = selected));
    };
    let item_row = move |index: usize| {
        let label = items.with_untracked(|items| items.as_ref().map(|items| items[index].label.clone()));
        let checked = move || {
            items.with(|items| items.as_ref().and_then(|items| items.get(index)).is_some_and(|item| item.selected))
        };
        view! {
            <label class="flex items-start gap-2 px-3 py-2 text-sm text-slate-300 hover:bg-slate-800 cursor-pointer">
                <input
                    type="checkbox"
                    prop:checked=checked
                    on:change:target=move |event| {
                        let selected = event.target().checked();
                        items.update(|items| items.iter_mut().flatten().nth(index).into_iter().for_each(|item| item.selected = selected));
                    }
                    class="mt-0.5 accent-indigo-500"
                />
                <span class="break-words">{label}</span>
            </label>
        }
    };
    let item_count = Memo::new(move |_| items.with(|items| items.as_ref().map(Vec::len)));

    let preview = move || match item_count.get() {
        None => view! {
            <button type="button" on:click=prepare disabled=blocked class=PRIMARY_BUTTON_CLASS>
                {move || if spawning.get() { "Loading..." } else { prepare_label(mode.get()) }}
            </button>
        }
        .into_any(),
        Some(count) => view! {
            <div class="space-y-2">
                <div class="flex items-center justify-between">
                    <span class="text-xs text-slate-400">
                        {move || format!("{} of {count} selected", selected_count())}
                    </span>
                    <div class="flex gap-2">
                        <button
                            type="button"
                            on:click=move |_| select_all(true)
                            class="text-xs text-slate-400 hover:text-slate-100"
                        >
                            "Select all"
                        </button>
                        <button
                            type="button"
                            on:click=move |_| select_all(false)
                            class="text-xs text-slate-400 hover:text-slate-100"
                        >
                            "Deselect all"
                        </button>
                    </div>
                </div>
                <div class="max-h-48 overflow-y-auto border border-slate-700 rounded-lg divide-y divide-slate-800">
                    {(0..count).map(item_row).collect_view()}
                </div>
                <button
                    type="button"
                    on:click=spawn_many
                    disabled=move || blocked() || selected_count() == 0
                    class=PRIMARY_BUTTON_CLASS
                >
                    {move || {
                        let count = selected_count();
                        if spawning.get() {
                            "Spawning...".to_owned()
                        } else {
                            format!("Spawn {count} Container{}", if count == 1 { "" } else { "s" })
                        }
                    }}
                </button>
            </div>
        }
        .into_any(),
    };

    let spawn_many_panel = move || {
        view! {
            <div class="border border-slate-700 rounded-xl bg-slate-950/40 p-4 space-y-3">
                <div>
                    <h3 class="text-sm font-semibold text-slate-100">"Spawn Many"</h3>
                    <p class="text-xs text-slate-500 mt-0.5">
                        "Creates one container per selected input using the repository above."
                    </p>
                </div>
                <div class="grid grid-cols-2 sm:grid-cols-3 gap-px bg-slate-700 border border-slate-700 rounded-lg overflow-hidden">
                    {SPAWN_MANY_MODES
                        .map(|(option, label)| {
                            view! {
                                <button
                                    type="button"
                                    on:click=move |_| mode.set(option)
                                    class=move || {
                                        let colours = if mode.get() == option {
                                            "bg-slate-700 text-slate-100"
                                        } else {
                                            "bg-slate-900 text-slate-400 hover:bg-slate-800"
                                        };
                                        format!("px-3 py-1.5 text-xs {colours}")
                                    }
                                >
                                    {label}
                                </button>
                            }
                        })
                        .collect_view()}
                </div>
                {move || match mode_description(mode.get(), source()) {
                    Some(description) => {
                        view! { <p class="text-sm text-slate-400">{description}</p> }.into_any()
                    }
                    None => {
                        view! { <ProseTextArea value=pasted_text placeholder="One prompt per line..." rows=6 /> }
                            .into_any()
                    }
                }}
                {preview}
            </div>
        }
    };

    view! {
        <div
            class="fixed inset-0 z-50 flex items-center justify-center bg-slate-950/75 backdrop-blur-sm"
            on:mousedown=move |event| {
                if event.target() == event.current_target() && !spawning.get_untracked() {
                    on_close.run(());
                }
            }
        >
            <div class="bg-slate-900 border border-slate-700 rounded-2xl shadow-2xl w-full max-w-2xl mx-4">
                <div class="flex items-center justify-between p-5 border-b border-slate-800">
                    <h2 class="text-lg font-semibold text-slate-100">"New Container"</h2>
                    <button
                        on:click=move |_| on_close.run(())
                        class="text-slate-400 hover:text-slate-100 text-xl leading-none"
                    >
                        "×"
                    </button>
                </div>
                <div class="p-5 space-y-4">
                    <Show
                        when=move || !loading.get()
                        fallback=|| {
                            view! {
                                <div class="flex justify-center py-8">
                                    <div class="animate-spin h-6 w-6 border-2 border-slate-500 border-t-transparent rounded-full"></div>
                                </div>
                            }
                        }
                    >
                        <div>
                            <label class="block text-sm font-medium text-slate-300 mb-1">"Configuration"</label>
                            <select
                                on:change:target=move |event| selected_config.set(event.target().value())
                                class="w-full bg-slate-800 border border-slate-700 text-slate-100 rounded-lg px-3 py-2 text-sm"
                            >
                                {move || {
                                    configs
                                        .get()
                                        .into_iter()
                                        .map(|config| {
                                            let label = config_option_label(&config);
                                            view! {
                                                <SelectOption value=config.name label=label current=selected_config />
                                            }
                                        })
                                        .collect_view()
                                }}
                            </select>
                        </div>
                        <RepoPicker repos=repos selected=selected_repo />
                        <Show when=move || show_spawn_many.get()>{spawn_many_panel}</Show>
                        {move || {
                            error
                                .get()
                                .map(|error| {
                                    view! {
                                        <div class="text-rose-300 text-sm bg-rose-900/20 border border-rose-800 rounded-lg p-3">
                                            {error}
                                        </div>
                                    }
                                })
                        }}
                    </Show>
                </div>
                <div class="flex justify-end gap-3 p-5 border-t border-slate-800">
                    <button
                        on:click=move |_| on_close.run(())
                        class="px-4 py-2 text-sm text-slate-400 hover:text-slate-100 transition-colors"
                    >
                        "Cancel"
                    </button>
                    <button
                        on:click=move |_| show_spawn_many.update(|show| *show = !*show)
                        disabled=blocked
                        class="px-4 py-2 text-sm text-slate-300 hover:text-slate-100 border border-slate-700 hover:bg-slate-800 rounded-lg transition-colors disabled:opacity-50 disabled:cursor-not-allowed"
                    >
                        "Spawn Many"
                    </button>
                    <button
                        on:click=spawn_one
                        disabled=blocked
                        class="px-4 py-2 bg-slate-700 hover:bg-slate-600 text-slate-100 rounded-lg text-sm font-medium transition-colors disabled:opacity-50 disabled:cursor-not-allowed"
                    >
                        {move || if spawning.get() { "Spawning..." } else { "Spawn" }}
                    </button>
                </div>
            </div>
        </div>
    }
}
