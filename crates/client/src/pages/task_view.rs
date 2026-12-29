use crc_protocol::{AppEvent, ClosureNotice, Task, TaskApproval, TaskAttempt, TaskPhase, TaskStage};
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::hooks::use_params_map;

use crate::api::{self, TaskChange};
use crate::browser::{clock_time, confirm, format_timestamp, keep_until_cleanup, now};
use crate::components::badges::{ApprovedCheck, ReviewRequestBadge, StatusPill, TaskPhaseBadge};
use crate::components::layout::{Footer, Header, PageSpinner, PanelSpinner};
use crate::components::link::{Link, use_go_to};
use crate::components::task_card::{TaskOriginBadges, TaskProgressBadges, resume_label};
use crate::durations::{format_duration, format_time_ago};
use crate::hooks::item_by_key;
use crate::realtime::subscribe_to_events;
use crate::release_chain_text::{RELEASE_COOLDOWN_MINUTES, task_cooldown_text};
use crate::task_text::{step_label, task_title};

const ACTION_BUTTON_CLASS: &str = "px-3 py-1.5 text-sm text-slate-300 hover:text-slate-100 border border-slate-700 hover:bg-slate-800 rounded-lg transition-colors disabled:opacity-50";
const SMALL_BUTTON_CLASS: &str = "px-2.5 py-1 text-xs text-slate-300 hover:text-slate-100 border border-slate-700 hover:bg-slate-800 rounded-md transition-colors";
const SUMMARY_BUTTON_CLASS: &str = "ml-auto px-2.5 py-1 text-xs text-slate-300 hover:text-slate-100 border border-slate-700 hover:bg-slate-800 rounded-md transition-colors disabled:opacity-50";

#[component]
fn SourceText(text: String) -> impl IntoView {
    view! {
        <pre class="mt-3 max-h-48 overflow-auto rounded-lg bg-slate-950 border border-slate-800 p-3 text-xs text-slate-300 whitespace-pre-wrap break-words">
            {text}
        </pre>
    }
}

fn chip(label: &'static str, colours: &'static str, title: Option<String>) -> impl IntoView {
    view! {
        <span
            class=format!(
                "inline-flex items-center rounded-full border px-2 py-0.5 text-[10px] font-medium uppercase tracking-wide {colours}",
            )
            title=title
        >
            {label}
        </span>
    }
}

fn materiality_chip(is_material: bool) -> impl IntoView {
    let (label, colours, title) = if is_material {
        (
            "Material",
            "border-amber-800/80 bg-amber-500/10 text-amber-300",
            "The agent reported a material change, which cancels any approval stored in CRC",
        )
    } else {
        (
            "Not material",
            "border-slate-700/80 bg-slate-800/60 text-slate-300",
            "The agent reported a non-material change, so any approval stored in CRC carries over",
        )
    };
    chip(label, colours, Some(title.to_owned()))
}

fn closure_notice_chip(notice: ClosureNotice) -> impl IntoView {
    let (label, outcome) = if notice.closes_work_item {
        ("Told: closes issue", "will close")
    } else {
        ("Told: leaves issue open", "will not close")
    };
    let title = format!(
        "The agent was told at {} what the forge reported: its PR/MR {outcome} the issue when merged",
        format_timestamp(&notice.sent_at)
    );
    chip(label, "border-sky-800/80 bg-sky-500/10 text-sky-300", Some(title))
}

fn poke_summary(attempt: &TaskAttempt) -> Option<impl IntoView + use<>> {
    let last_poked_at = attempt.last_poked_at.as_ref().filter(|_| attempt.poke_count > 0)?;
    let title = format!("Nudged by the scheduler after it stalled; last poke {}", format_timestamp(last_poked_at));
    let summary = format!("Poked {}× · last {}", attempt.poke_count, format_time_ago(last_poked_at, now()));
    Some(view! {
        <span class="text-xs text-amber-300/90" title=title>
            {summary}
        </span>
    })
}

fn approval_summary(approval: TaskApproval) -> impl IntoView {
    let short = |sha: &str| sha.chars().take(8).collect::<String>();
    let carries_to = approval.carries_to.map(|sha| {
        view! {
            ", carries over to "
            <code class="font-mono">{short(&sha)}</code>
        }
    });
    let rebasing = approval.rebasing_from.map(|_| ", carries over to the head the forge rebase produces");
    view! {
        <p class="text-sm text-emerald-300">
            {format!("Approved in CRC since {} ", format_timestamp(&approval.approved_at))}
            <span class="text-emerald-300/80">
                "(head " <code class="font-mono">{short(&approval.head_sha)}</code> {carries_to} {rebasing} ")"
            </span>
        </p>
    }
}

fn release_candidate_summary(task: &Task) -> Option<impl IntoView + use<>> {
    let candidate = task.release_candidate.as_ref()?;
    let intro = format!(
        "Release candidate since {}: stacked with the repository's other approved PRs/MRs. Once every member has settled, the approved and ready members at the front of the chain merge into the main branch in one go after their {RELEASE_COOLDOWN_MINUTES} minute approval cooldown. ",
        format_timestamp(&candidate.entered_at)
    );
    let restack = task.restack.as_ref().filter(|restack| restack.agent_required).map(|restack| {
        let excluded = restack.exclude_branches.join(", ");
        view! {
            <span class="text-teal-300/80">
                {format!(" Waiting for an agent to rebuild its branch without {excluded}.")}
            </span>
        }
    });
    Some(view! {
        <p class="text-sm text-teal-300">
            {intro} <span data-testid="release-cooldown">{task_cooldown_text(task, now(), clock_time)}</span> {restack}
        </p>
    })
}

fn attempt_state(attempt: &TaskAttempt, is_active: bool) -> AnyView {
    const SKY: (&str, &str) = ("border-sky-800/80 bg-sky-500/10 text-sky-300", "bg-sky-300");
    const AMBER: (&str, &str) = ("border-amber-800/80 bg-amber-500/10 text-amber-300", "bg-amber-300");
    match (is_active, attempt.error.as_deref()) {
        (true, Some(_)) => view! { <StatusPill label="Held" colours=AMBER pulse=false /> }.into_any(),
        (true, None) => view! { <StatusPill label="Running" colours=SKY pulse=true /> }.into_any(),
        (false, Some(error)) if !error.is_empty() => {
            chip("Failed", "border-rose-800/80 bg-rose-500/10 text-rose-300", None).into_any()
        }
        (false, _) => chip("Completed", "border-emerald-800/80 bg-emerald-500/10 text-emerald-300", None).into_any(),
    }
}

fn attempt_timing(attempt: &TaskAttempt) -> String {
    let started_at = format_timestamp(&attempt.started_at);
    match &attempt.finished_at {
        Some(finished_at) => format!("{started_at} · {}", format_duration(&attempt.started_at, finished_at)),
        None => started_at,
    }
}

#[component]
fn AttemptRow(task: Signal<Task>, index: usize) -> impl IntoView {
    let attempt = item_by_key(move || task.with(|task| task.attempts.get(index).cloned()));
    let active_container = Memo::new(move |_| {
        task.with(|task| {
            let is_last = index + 1 == task.attempts.len();
            let unfinished = task.attempts.get(index).is_some_and(|attempt| attempt.finished_at.is_none());
            task.active_container_id.clone().filter(|_| is_last && unfinished)
        })
    });
    let is_active = Memo::new(move |_| active_container.with(Option::is_some));
    let has_log = Memo::new(move |_| !is_active.get() || attempt.with(|attempt| attempt.error.is_some()));
    let log = RwSignal::new(None::<String>);
    let show_log = RwSignal::new(false);
    let log_error = RwSignal::new(None::<String>);
    let loading_log = RwSignal::new(false);

    let toggle_log = move |_| {
        show_log.update(|show| *show = !*show);
        if !show_log.get_untracked() || log.with_untracked(Option::is_some) {
            return;
        }
        loading_log.set(true);
        log_error.set(None);
        let task_id = task.with_untracked(|task| task.id.clone());
        spawn_local(async move {
            match api::fetch_task_attempt_log(&task_id, index).await {
                Ok(captured) => log.set(Some(captured)),
                Err(failure) => log_error.set(Some(format!("Failed to load captured log: {failure}"))),
            }
            loading_log.set(false);
        });
    };

    let log_panel = move || {
        if loading_log.get() {
            return view! { <PanelSpinner /> }.into_any();
        }
        if let Some(error) = log_error.get() {
            return view! { <p class="text-xs text-rose-300">{error}</p> }.into_any();
        }
        view! {
            <pre class="max-h-96 overflow-auto rounded-lg bg-slate-950 border border-slate-800 p-3 text-xs text-slate-300 whitespace-pre-wrap break-words">
                {log.get()}
            </pre>
        }
        .into_any()
    };

    view! {
        <li class="rounded-xl border border-slate-800/80 bg-slate-900/70 p-4">
            <div class="flex flex-wrap items-center gap-3">
                <span class="text-xs font-semibold uppercase tracking-wide text-slate-500">
                    {format!("#{}", index + 1)}
                </span>
                <span class="text-sm font-medium text-slate-100">
                    {move || attempt.with(|attempt| step_label(attempt.step))}
                </span>
                {move || attempt.with(|attempt| attempt_state(attempt, is_active.get()))}
                <span class="text-xs text-slate-500">{move || attempt.with(attempt_timing)}</span>
                {move || attempt.with(|attempt| attempt.is_material.map(materiality_chip))}
                {move || attempt.with(|attempt| attempt.closure_notice.clone().map(closure_notice_chip))}
                {move || {
                    task.track();
                    attempt.with(poke_summary)
                }}
                <div class="ml-auto flex items-center gap-2">
                    {move || {
                        active_container
                            .get()
                            .map(|id| {
                                view! {
                                    <Link to=format!("/view/{id}") attr:class=SMALL_BUTTON_CLASS>
                                        "Terminal"
                                    </Link>
                                }
                            })
                    }}
                    <Show when=move || has_log.get()>
                        <button on:click=toggle_log class=SMALL_BUTTON_CLASS>
                            {move || if show_log.get() { "Hide log" } else { "Show log" }}
                        </button>
                    </Show>
                </div>
            </div>
            {move || {
                attempt
                    .with(|attempt| attempt.error.clone())
                    .filter(|error| !error.is_empty())
                    .map(|error| view! { <p class="mt-2 text-xs text-rose-300 break-words">{error}</p> })
            }}
            <Show when=move || show_log.get()>
                <div class="mt-3">{log_panel}</div>
            </Show>
        </li>
    }
}

#[component]
fn AttemptList(task: Signal<Task>, #[prop(into)] range: Signal<(usize, usize)>) -> impl IntoView {
    let indices = move || {
        let (first, count) = range.get();
        first..first + count
    };
    view! {
        <ul class="space-y-3">
            <For each=indices key=|index| *index let:index>
                <AttemptRow task=task index=index />
            </For>
        </ul>
    }
}

fn completed_stage(task: Signal<Task>, index: usize) -> impl IntoView {
    let stage = item_by_key(move || task.with(|task| task.completed_stages.get(index).cloned()));
    let TaskStage { review_request, started_at, merged_at, .. } = stage.get_untracked();
    view! {
        <div class="space-y-3">
            <div class="flex flex-wrap items-center gap-3">
                <h3 class="text-sm font-semibold text-slate-200">{format!("Stage {}", index + 1)}</h3>
                <ReviewRequestBadge url=review_request.url id=review_request.id state="merged" />
                <span class="text-xs text-slate-500">
                    {format!("{} → merged {}", format_timestamp(&started_at), format_timestamp(&merged_at))}
                </span>
            </div>
            <AttemptList
                task=task
                range=Signal::derive(move || stage.with(|stage| (stage.first_attempt_index, stage.attempt_count)))
            />
        </div>
    }
}

#[component]
fn PreviousStages(task: Signal<Task>, #[prop(into)] count: Signal<usize>) -> impl IntoView {
    view! {
        <details class="rounded-2xl border border-slate-800/80 bg-slate-900/70 p-5">
            <summary class="cursor-pointer text-sm font-semibold uppercase tracking-wide text-slate-400 hover:text-slate-200">
                {move || format!("Previous stages ({})", count.get())}
            </summary>
            <div class="mt-4 space-y-6">
                <For
                    each=move || 0..count.get()
                    key=|index| *index
                    children=move |index| completed_stage(task, index)
                />
            </div>
        </details>
    }
}

#[component]
fn TaskSummary(task: Signal<Task>, on_changed: Callback<Task>) -> impl IntoView {
    let go_to = use_go_to();
    let busy = RwSignal::new(false);
    let title = Memo::new(move |_| task.with(task_title));
    let title_url = Memo::new(move |_| {
        task.with(|task| match (&task.work_item, &task.source_text) {
            (Some(item), _) => Some(item.url.clone()),
            (None, None) => task.review_request.as_ref().map(|review_request| review_request.url.clone()),
            (None, Some(_)) => None,
        })
        .filter(|url| !url.is_empty())
    });
    let phase = Memo::new(move |_| task.with(|task| task.phase));
    let held =
        Memo::new(move |_| task.with(|task| task.phase == TaskPhase::Failed && task.active_container_id.is_some()));
    let approval = Memo::new(move |_| task.with(|task| task.approval.clone()));
    let is_candidate = Memo::new(move |_| task.with(|task| task.release_candidate.is_some()));
    let request_text = Memo::new(move |_| {
        task.with(|task| {
            task.source_text.clone().filter(|text| !text.is_empty()).map(|text| (text, task.work_item.is_some()))
        })
    });
    let error = Memo::new(move |_| task.with(|task| task.error.clone().filter(|error| !error.is_empty())));

    let change = move |change: TaskChange| {
        let id = task.with_untracked(|task| task.id.clone());
        busy.set(true);
        spawn_local(async move {
            match api::update_task(&id, change).await {
                Ok(updated) => {
                    on_changed.try_run(updated);
                }
                Err(error) => leptos::logging::error!("Task action failed: {error}"),
            }
            busy.set(false);
        });
    };
    let delete = move |_| {
        if !confirm(&format!("Delete task \"{}\"?", title.get_untracked())) {
            return;
        }
        let id = task.with_untracked(|task| task.id.clone());
        let go_to = go_to.clone();
        busy.set(true);
        spawn_local(async move {
            match api::delete_task(&id).await {
                Ok(()) => go_to("/tasks"),
                Err(error) => leptos::logging::error!("Task action failed: {error}"),
            }
            busy.set(false);
        });
    };

    view! {
        <div class="rounded-2xl border border-slate-800/80 bg-slate-900/70 p-5">
            <div class="flex flex-wrap items-start justify-between gap-3">
                <div class="min-w-0">
                    <h1 class="flex items-center gap-2 text-lg font-semibold text-slate-100">
                        {move || match title_url.get() {
                            Some(url) => {
                                view! {
                                    <a href=url target="_blank" rel="noreferrer" class="hover:underline">
                                        {title}
                                    </a>
                                }
                                    .into_any()
                            }
                            None => title.into_any(),
                        }}
                        <ApprovedCheck task=task />
                    </h1>
                    <p class="text-sm text-slate-400 mt-1">{move || task.with(|task| task.repo_full_name.clone())}</p>
                </div>
                <div class="flex items-center gap-2">
                    <Show when=move || !matches!(phase.get(), TaskPhase::Merged | TaskPhase::Failed | TaskPhase::Paused)>
                        <button on:click=move |_| change(TaskChange::Pause) disabled=busy class=ACTION_BUTTON_CLASS>
                            "Pause"
                        </button>
                    </Show>
                    <Show when=move || matches!(phase.get(), TaskPhase::Paused | TaskPhase::Failed)>
                        <button on:click=move |_| change(TaskChange::Resume) disabled=busy class=ACTION_BUTTON_CLASS>
                            {move || resume_label(phase.get(), held.get())}
                        </button>
                    </Show>
                    <Show when=move || held.get()>
                        <button
                            on:click=move |_| change(TaskChange::DiscardAndResume)
                            disabled=busy
                            class=ACTION_BUTTON_CLASS
                        >
                            "Discard & retry"
                        </button>
                    </Show>
                    <button
                        on:click=delete
                        disabled=busy
                        class="px-3 py-1.5 text-sm text-rose-300 hover:text-rose-100 border border-rose-900/80 hover:bg-rose-500/20 rounded-lg transition-colors disabled:opacity-50"
                    >
                        "Delete"
                    </button>
                </div>
            </div>
            <div class="mt-3 flex flex-wrap items-center gap-2">
                <TaskPhaseBadge phase=phase />
                <TaskOriginBadges task=task />
                <TaskProgressBadges task=task />
            </div>
            <Show when=move || approval.with(Option::is_some)>
                <div class="mt-3 flex flex-wrap items-center gap-3 rounded-lg border border-emerald-800/80 bg-emerald-500/10 px-3 py-2">
                    {move || approval.get().map(approval_summary)}
                    <button
                        on:click=move |_| change(TaskChange::RevokeApproval)
                        disabled=busy
                        class=SUMMARY_BUTTON_CLASS
                    >
                        "Revoke approval"
                    </button>
                </div>
            </Show>
            <Show when=move || is_candidate.get()>
                <div class="mt-3 flex flex-wrap items-center gap-3 rounded-lg border border-teal-800/80 bg-teal-500/10 px-3 py-2">
                    {move || task.with(release_candidate_summary)}
                    <button
                        on:click=move |_| change(TaskChange::RemoveFromRelease)
                        disabled=busy
                        class=SUMMARY_BUTTON_CLASS
                    >
                        "Remove from release"
                    </button>
                </div>
            </Show>
            {move || match request_text.get() {
                None => ().into_any(),
                Some((text, false)) => view! { <SourceText text=text /> }.into_any(),
                Some((text, true)) => {
                    view! {
                        <details class="mt-3">
                            <summary class="cursor-pointer text-xs text-slate-400 hover:text-slate-200">
                                "Original request"
                            </summary>
                            <SourceText text=text />
                        </details>
                    }
                        .into_any()
                }
            }}
            {move || {
                error
                    .get()
                    .map(|error| {
                        view! {
                            <p class="mt-3 text-sm text-rose-300 bg-rose-900/20 border border-rose-800 rounded-lg px-3 py-2 break-words">
                                {error}
                            </p>
                        }
                    })
            }}
        </div>
    }
}

#[component]
fn TaskDetails(task: Signal<Task>, on_changed: Callback<Task>) -> impl IntoView {
    let completed_stages = Memo::new(move |_| task.with(|task| task.completed_stages.len()));
    let current_stage = Memo::new(move |_| {
        task.with(|task| {
            let first = task.current_stage_first_attempt_index();
            (first, task.attempts.len().saturating_sub(first))
        })
    });
    view! {
        <div class="mt-4 space-y-6">
            <Show when=move || completed_stages.get() != 0>
                <PreviousStages task=task count=completed_stages />
            </Show>
            <TaskSummary task=task on_changed=on_changed />
            <section>
                <h2 class="text-sm font-semibold uppercase tracking-wide text-slate-400 mb-3">
                    {move || match completed_stages.get() {
                        0 => "Attempts".to_owned(),
                        completed => format!("Stage {} attempts", completed + 1),
                    }}
                </h2>
                <Show
                    when=move || current_stage.get().1 != 0
                    fallback=|| {
                        view! { <p class="text-sm text-slate-500">"No agents have been spawned yet."</p> }
                    }
                >
                    <AttemptList task=task range=current_stage />
                </Show>
            </section>
        </div>
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PageState {
    Loading,
    Failed,
    Loaded,
}

#[component]
pub fn TaskView() -> impl IntoView {
    let params = use_params_map();
    let id = Memo::new(move |_| params.with(|params| params.get("id").unwrap_or_default()));
    let go_to = use_go_to();
    let task = RwSignal::new(None::<Task>);
    let loading = RwSignal::new(true);
    let failed = RwSignal::new(false);

    let load = move |id: String| {
        spawn_local(async move {
            match api::fetch_task(&id).await {
                Ok(fetched) => {
                    task.set(Some(fetched));
                    failed.set(false);
                }
                Err(failure) => {
                    leptos::logging::error!("Failed to load task: {failure}");
                    failed.set(true);
                }
            }
            loading.set(false);
        });
    };
    Effect::new(move |_| load(id.get()));

    keep_until_cleanup(subscribe_to_events(
        move |event| match event {
            AppEvent::TaskUpdated(updated) => {
                if updated.id == id.get_untracked() {
                    task.set(Some(*updated));
                }
            }
            AppEvent::TaskRemoved(removed) => {
                if removed.id == id.get_untracked() {
                    go_to("/tasks");
                }
            }
            AppEvent::ContainerUpdated(_)
            | AppEvent::ContainerRemoved(_)
            | AppEvent::QuickPromptUpdated(_)
            | AppEvent::QuickPromptRemoved(_)
            | AppEvent::WatchedRepoUpdated(_)
            | AppEvent::WatchedRepoRemoved(_) => {}
        },
        move || load(id.get_untracked()),
    ));

    let state = Memo::new(move |_| match (loading.get(), failed.get() || task.with(Option::is_none)) {
        (true, _) => PageState::Loading,
        (false, true) => PageState::Failed,
        (false, false) => PageState::Loaded,
    });
    let loaded = Signal::derive(move || task.get().expect("the details are shown once a task has loaded"));

    view! {
        <div class="min-h-screen bg-slate-950 text-slate-100">
            <Header />
            <main class="max-w-4xl mx-auto px-4 py-8">
                <Link to="/tasks" attr:class="text-sm text-slate-400 hover:text-slate-100 transition-colors">
                    "← All tasks"
                </Link>
                {move || match state.get() {
                    PageState::Loading => view! { <PageSpinner /> }.into_any(),
                    PageState::Failed => {
                        view! {
                            <div class="text-center py-20">
                                <p class="text-rose-300 text-lg">"Failed to load task"</p>
                            </div>
                        }
                            .into_any()
                    }
                    PageState::Loaded => {
                        view! {
                            <TaskDetails
                                task=loaded
                                on_changed=Callback::new(move |updated| task.set(Some(updated)))
                            />
                        }
                            .into_any()
                    }
                }}
            </main>
            <Footer />
        </div>
    }
}
