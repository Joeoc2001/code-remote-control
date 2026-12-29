use crc_protocol::{AppEvent, QuickPrompt, RepoRef, Task, TaskPhase};
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::{self, QuickPromptPatch, RepoEntry, RepoList};
use crate::browser::{confirm, format_timestamp, keep_until_cleanup};
use crate::collation::locale_compare;
use crate::components::badges::TaskPhaseBadge;
use crate::components::layout::{ConnectionBanner, Footer, Header, PageError, PageSpinner};
use crate::components::link::Link;
use crate::components::repo_picker::{RepoPicker, SourceTag};
use crate::components::stored_config::{
    AvailableConfigs, ROW_BUTTON_CLASS, ROW_DELETE_BUTTON_CLASS, RowError, StoredConfigEditor, StoredSwitch,
    use_config_choice, use_stored_config_picker,
};
use crate::config_choice::describe_config;
use crate::hooks::{Submission, item_by_key, upsert_by_id, use_highlighted_id};
use crate::realtime::subscribe_to_events;
use crate::task_order::ref_key;
use crate::task_text::{first_line, task_title};

#[derive(Clone, Debug, PartialEq)]
struct TaskLink {
    path: String,
    title: String,
    phase: TaskPhase,
}

impl From<&Task> for TaskLink {
    fn from(task: &Task) -> Self {
        TaskLink { path: format!("/tasks/{}", task.id), title: task_title(task), phase: task.phase }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct BlockReason {
    text: String,
    task: Option<TaskLink>,
}

fn block_reason(prompt: &QuickPrompt, instances: &[TaskLink]) -> Option<BlockReason> {
    if !prompt.perpetual {
        return None;
    }
    if let Some(unfinished) = instances.iter().find(|task| task.phase != TaskPhase::Merged) {
        let text = match unfinished.phase {
            TaskPhase::Failed => "Blocked: the last task failed — resume or delete it to continue",
            TaskPhase::Paused => "Blocked: the last task is paused — resume it to continue",
            TaskPhase::Spawning
            | TaskPhase::AgentRunning
            | TaskPhase::WaitingCi
            | TaskPhase::Rebasing
            | TaskPhase::WaitingApproval
            | TaskPhase::WaitingRelease
            | TaskPhase::Merging
            | TaskPhase::CheckingClosure
            | TaskPhase::Merged => "Relaunches once the current task has merged and its issue is closed",
        };
        return Some(BlockReason { text: text.to_owned(), task: Some(unfinished.clone()) });
    }
    if prompt.review_request_ids.is_empty() {
        return Some(BlockReason { text: "Launching on the next scheduler tick".to_owned(), task: None });
    }
    let references: Vec<String> = prompt.review_request_ids.iter().map(|id| format!("#{id}")).collect();
    Some(BlockReason { text: format!("Waiting for open PR/MR {} to close", references.join(", ")), task: None })
}

fn instances_of(prompt_id: &str, tasks: &[Task]) -> Vec<TaskLink> {
    let mut instances: Vec<&Task> =
        tasks.iter().filter(|task| task.quick_prompt_id.as_deref() == Some(prompt_id)).collect();
    instances.sort_by(|a, b| locale_compare(&b.created_at, &a.created_at));
    instances.into_iter().map(TaskLink::from).collect()
}

fn prompt_repo(prompt: &QuickPrompt) -> RepoRef {
    RepoRef { repo_source: prompt.repo_source, repo_full_name: prompt.repo_full_name.clone() }
}

#[derive(Clone, Copy)]
struct PromptList {
    prompts: RwSignal<Vec<QuickPrompt>>,
    tasks: RwSignal<Vec<Task>>,
    available: AvailableConfigs,
}

impl PromptList {
    fn upsert_prompt(self, prompt: QuickPrompt) {
        self.prompts.update(|prompts| upsert_by_id(prompts, prompt, |prompt| &prompt.id));
    }

    fn remove_prompt(self, id: &str) {
        self.prompts.update(|prompts| prompts.retain(|prompt| prompt.id != id));
    }

    fn upsert_task(self, task: Task) {
        self.tasks.update(|tasks| upsert_by_id(tasks, task, |task| &task.id));
    }

    fn remove_task(self, id: &str) {
        self.tasks.update(|tasks| tasks.retain(|task| task.id != id));
    }
}

#[component]
fn QuickPromptRow(list: PromptList, id: String, highlighted: Memo<Option<String>>) -> impl IntoView {
    let prompt_id = StoredValue::new(id.clone());
    let prompt = item_by_key(move || {
        prompt_id.with_value(|id| list.prompts.with(|prompts| prompts.iter().find(|prompt| prompt.id == *id).cloned()))
    });
    let instances = Memo::new(move |_| prompt_id.with_value(|id| list.tasks.with(|tasks| instances_of(id, tasks))));
    let reason = Memo::new(move |_| prompt.with(|prompt| instances.with(|tasks| block_reason(prompt, tasks))));
    let last_instance = Memo::new(move |_| instances.with(|tasks| tasks.first().cloned()));
    let text = move || prompt.with(|prompt| prompt.text.clone());
    let perpetual = Memo::new(move |_| prompt.with(|prompt| prompt.perpetual));
    let stored = Memo::new(move |_| prompt.with(|prompt| prompt.config_by_step.clone()));
    let picker = use_stored_config_picker(stored, list.available);
    let choice = use_config_choice(picker);
    let submission = Submission::new();
    let is_highlighted = move || highlighted.with(|highlighted| highlighted.as_ref() == Some(&id));

    let save = move |patch: QuickPromptPatch| {
        submission.run(async move {
            list.upsert_prompt(api::update_quick_prompt(&prompt_id.get_value(), patch).await?);
            Ok(())
        });
    };
    let toggle_perpetual = Callback::new(move |()| {
        let enable = !perpetual.get_untracked();
        let config = choice.get_untracked().filter(|_| enable).unwrap_or_default();
        save(QuickPromptPatch { perpetual: Some(enable), config });
    });
    let launch = move |_| {
        let Some(choice) = choice.get_untracked() else { return };
        submission.run(async move {
            list.upsert_task(api::launch_quick_prompt(&prompt_id.get_value(), choice).await?);
            Ok(())
        });
    };
    let delete = move |_| {
        let id = prompt_id.get_value();
        if prompt.with_untracked(|prompt| confirm(&format!("Delete quick-prompt \"{}\"?", first_line(&prompt.text)))) {
            submission.run(async move {
                api::delete_quick_prompt(&id).await?;
                list.remove_prompt(&id);
                Ok(())
            });
        }
    };

    view! {
        <article
            id=prompt_id.get_value()
            aria-label=text
            class=move || {
                let border = if is_highlighted() { "border-indigo-500" } else { "border-slate-800/80" };
                format!("rounded-xl border bg-slate-900/70 p-4 flex flex-col gap-3 {border}")
            }
        >
            <div class="flex items-start justify-between gap-3">
                <p class="text-sm text-slate-100 whitespace-pre-wrap break-words min-w-0">{text}</p>
                <StoredSwitch
                    label="Perpetual"
                    aria_label=Some("Perpetual")
                    checked=perpetual
                    disabled=submission.busy
                    on_toggle=toggle_perpetual
                />
            </div>
            <dl class="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-xs">
                <dt class="text-slate-500">"Configuration"</dt>
                <dd class="text-slate-300 break-words" data-testid="stored-config">
                    {move || stored.with(|stored| describe_config(stored.as_ref()))}
                </dd>
                <dt class="text-slate-500">"Last task"</dt>
                <dd class="text-slate-300 min-w-0">
                    {move || match last_instance.get() {
                        None => "None".into_any(),
                        Some(TaskLink { path, title, phase }) => {
                            view! {
                                <span class="flex flex-wrap items-center gap-2">
                                    <Link to=path attr:class="text-indigo-300 hover:text-indigo-200 truncate">
                                        {title}
                                    </Link>
                                    <TaskPhaseBadge phase=Signal::stored(phase) />
                                </span>
                            }
                                .into_any()
                        }
                    }}
                </dd>
                <dt class="text-slate-500">"Last launched"</dt>
                <dd class="text-slate-300">
                    {move || {
                        prompt
                            .with(|prompt| {
                                prompt.last_launched_at.as_deref().map_or("Never".to_owned(), format_timestamp)
                            })
                    }}
                </dd>
            </dl>
            {move || {
                reason
                    .get()
                    .map(|BlockReason { text, task }| {
                        let blocking = task
                            .map(|task| {
                                view! {
                                    " "
                                    <Link
                                        to=task.path
                                        attr:aria-label="Blocking task"
                                        attr:class="text-indigo-300 underline hover:text-indigo-200"
                                    >
                                        {task.title}
                                    </Link>
                                }
                            });
                        view! { <p class="text-xs text-indigo-200">{text} {blocking}</p> }
                    })
            }}
            <RowError error=Signal::derive(move || prompt.with(|prompt| prompt.error.clone())) role=None />
            <RowError error=submission.error role=Some("alert") />
            <StoredConfigEditor
                available=list.available
                picker=picker
                choice=choice
                busy=submission.busy
                on_save=Callback::new(move |config| save(QuickPromptPatch { perpetual: None, config }))
            />
            <div class="flex flex-wrap items-center gap-2">
                <button
                    type="button"
                    on:click=launch
                    disabled=move || submission.busy.get() || choice.with(Option::is_none)
                    class=ROW_BUTTON_CLASS
                >
                    "Launch now"
                </button>
                <button type="button" on:click=delete disabled=submission.busy class=ROW_DELETE_BUTTON_CLASS>
                    "Delete"
                </button>
            </div>
        </article>
    }
}

#[component]
fn NewQuickPrompt(list: PromptList, repo_filter: RwSignal<Option<RepoEntry>>, text: RwSignal<String>) -> impl IntoView {
    let submission = Submission::new();
    let placeholder = move || {
        repo_filter
            .with(|entry| entry.as_ref().map(|entry| format!("New quick-prompt for {}...", entry.repo.repo_full_name)))
    };
    let add = move |_| {
        let Some(RepoEntry { repo, .. }) = repo_filter.get_untracked() else { return };
        let trimmed = text.with_untracked(|text| text.trim().to_owned());
        submission.run(async move {
            list.upsert_prompt(api::create_quick_prompt(repo, trimmed).await?);
            text.set(String::new());
            Ok(())
        });
    };
    view! {
        <div class="space-y-2">
            <button
                type="button"
                on:click=move |_| repo_filter.set(None)
                class="text-xs text-slate-400 hover:text-slate-100"
            >
                "Show all repositories"
            </button>
            <textarea
                prop:value=text
                on:input:target=move |event| text.set(event.target().value())
                placeholder=placeholder
                aria-label="New quick-prompt"
                rows="3"
                class="w-full bg-slate-800 border border-slate-700 text-slate-100 rounded-lg px-3 py-2 text-base sm:text-sm resize-y"
            ></textarea>
            {move || {
                submission.error.get().map(|error| view! { <p class="text-xs text-rose-300">{error}</p> })
            }}
            <div class="flex justify-end">
                <button
                    type="button"
                    on:click=add
                    disabled=move || submission.busy.get() || text.with(|text| text.trim().is_empty())
                    class="px-3 py-1.5 bg-indigo-600 hover:bg-indigo-500 text-white rounded-lg text-xs font-medium transition-colors disabled:opacity-50 disabled:cursor-not-allowed"
                >
                    "Save prompt"
                </button>
            </div>
        </div>
    }
}

#[component]
fn PromptGroups(
    list: PromptList,
    repo_filter: RwSignal<Option<RepoEntry>>,
    highlighted: Memo<Option<String>>,
) -> impl IntoView {
    let groups = Memo::new(move |_| {
        let wanted = repo_filter.with(|entry| entry.as_ref().map(|entry| entry.repo.clone()));
        let mut groups: Vec<RepoRef> = Vec::new();
        list.prompts.with(|prompts| {
            for repo in prompts.iter().map(prompt_repo) {
                if wanted.as_ref().is_none_or(|wanted| *wanted == repo) && !groups.contains(&repo) {
                    groups.push(repo);
                }
            }
        });
        groups.sort_by(|a, b| locale_compare(&a.repo_full_name, &b.repo_full_name));
        groups
    });
    let empty_hint = move || {
        repo_filter.with(|entry| match entry {
            Some(entry) => format!("Save a quick-prompt for {} above.", entry.repo.repo_full_name),
            None => "Pick a repository to save one, or save one from the New Task dialog.".to_owned(),
        })
    };
    let group = move |repo: RepoRef| {
        let RepoRef { repo_source, repo_full_name } = repo.clone();
        let label = repo_full_name.clone();
        let ids = Memo::new(move |_| {
            list.prompts.with(|prompts| {
                prompts
                    .iter()
                    .filter(|prompt| prompt_repo(prompt) == repo)
                    .map(|prompt| prompt.id.clone())
                    .collect::<Vec<_>>()
            })
        });
        view! {
            <section aria-label=label class="space-y-3">
                <h2 class="text-sm font-semibold text-slate-300">
                    <SourceTag source=repo_source />
                    {repo_full_name}
                </h2>
                <div class="grid grid-cols-1 lg:grid-cols-2 gap-4">
                    <For each=move || ids.get() key=Clone::clone let:id>
                        <QuickPromptRow list=list id=id highlighted=highlighted />
                    </For>
                </div>
            </section>
        }
    };
    view! {
        <Show
            when=move || groups.with(|groups| !groups.is_empty())
            fallback=move || {
                view! {
                    <div class="text-center py-24 rounded-2xl border border-slate-800 bg-slate-900/50 text-slate-400">
                        <p class="text-lg text-slate-200">"No quick-prompts yet"</p>
                        <p class="mt-2 text-sm">{empty_hint}</p>
                    </div>
                }
            }
        >
            <For each=move || groups.get() key=ref_key children=group />
        </Show>
    }
}

#[component]
pub fn QuickPrompts() -> impl IntoView {
    let list = PromptList {
        prompts: RwSignal::new(Vec::new()),
        tasks: RwSignal::new(Vec::new()),
        available: AvailableConfigs::new(),
    };
    let repos = RwSignal::new(RepoList::default());
    let repo_filter = RwSignal::new(None::<RepoEntry>);
    let new_prompt_text = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    let error = RwSignal::new(None::<String>);
    let highlighted = use_highlighted_id(loading);

    let load = Callback::new(move |()| {
        spawn_local(async move {
            let loaded = futures::try_join!(
                api::fetch_all_quick_prompts(),
                api::fetch_tasks(),
                api::fetch_configs(),
                api::fetch_config_templates(),
                api::fetch_repos()
            );
            match loaded {
                Ok((prompts, tasks, configs, templates, fetched_repos)) => {
                    list.prompts.set(prompts);
                    list.tasks.set(tasks);
                    list.available.configs.set(configs);
                    list.available.templates.set(templates);
                    repos.set(fetched_repos);
                    error.set(None);
                }
                Err(failure) => {
                    leptos::logging::error!("Failed to load quick-prompts: {failure}");
                    error.set(Some("Failed to load quick-prompts".to_owned()));
                }
            }
            loading.set(false);
        });
    });
    load.run(());

    keep_until_cleanup(subscribe_to_events(
        move |event| match event {
            AppEvent::QuickPromptUpdated(updated) => list.upsert_prompt(updated),
            AppEvent::QuickPromptRemoved(removed) => list.remove_prompt(&removed.id),
            AppEvent::TaskUpdated(updated) => list.upsert_task(*updated),
            AppEvent::TaskRemoved(removed) => list.remove_task(&removed.id),
            AppEvent::ContainerUpdated(_)
            | AppEvent::ContainerRemoved(_)
            | AppEvent::WatchedRepoUpdated(_)
            | AppEvent::WatchedRepoRemoved(_) => {}
        },
        move || load.run(()),
    ));

    let state = Memo::new(move |_| (loading.get(), error.get()));
    let has_filter = Memo::new(move |_| repo_filter.with(Option::is_some));

    view! {
        <div class="min-h-screen bg-slate-950 text-slate-100">
            <Header />
            <ConnectionBanner />
            <main class="max-w-7xl mx-auto px-4 py-8 space-y-6">
                {move || match state.get() {
                    (true, _) => view! { <PageSpinner /> }.into_any(),
                    (false, Some(message)) => view! { <PageError message=message on_retry=load /> }.into_any(),
                    (false, None) => {
                        view! {
                            <section class="rounded-2xl border border-slate-800 bg-slate-900/50 p-4 space-y-3">
                                <RepoPicker repos=repos selected=repo_filter />
                                <Show when=move || has_filter.get()>
                                    <NewQuickPrompt list=list repo_filter=repo_filter text=new_prompt_text />
                                </Show>
                            </section>
                            <PromptGroups list=list repo_filter=repo_filter highlighted=highlighted />
                        }
                            .into_any()
                    }
                }}
            </main>
            <Footer />
        </div>
    }
}
