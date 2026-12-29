use crc_protocol::{AppEvent, ClosureNotice, Task, TaskApproval, TaskAttempt, TaskPhase, TaskStage};
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::hooks::use_params_map;

use crate::api::{self, TaskChange};
use crate::browser::{clock_time, confirm, format_timestamp, keep_until_cleanup, now};
use crate::components::badges::{ApprovedCheck, Badge, ReviewRequestBadge, StatusBadge, TaskPhaseBadge, Tone};
use crate::components::feedback::{Alert, AlertTone, ErrorAlert, Spinner};
use crate::components::layout::{ConnectionBanner, Footer, Header, PageError, StaleNotice};
use crate::components::link::{Link, use_go_to};
use crate::components::task_card::{TaskOriginBadges, TaskProgressBadges, resume_label};
use crate::durations::{format_duration, format_time_ago};
use crate::hooks::{LoadState, item_by_key, use_page_load};
use crate::realtime::subscribe_to_events;
use crate::release_chain_text::{RELEASE_COOLDOWN_MINUTES, task_cooldown_text};
use crate::task_text::{step_label, task_title};

#[component]
fn SourceText(text: String) -> impl IntoView {
    view! {
        <pre class="max-h-48 overflow-auto rounded-box bg-base-300 p-3 text-xs whitespace-pre-wrap break-words">
            {text}
        </pre>
    }
}

fn materiality_chip(is_material: bool) -> impl IntoView {
    let (label, tone, title) = if is_material {
        ("Material", Tone::Warning, "The agent reported a material change, which cancels any approval stored in CRC")
    } else {
        (
            "Not material",
            Tone::Neutral,
            "The agent reported a non-material change, so any approval stored in CRC carries over",
        )
    };
    view! { <Badge tone=tone title=title>{label}</Badge> }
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
    view! { <Badge tone=Tone::Info title=title>{label}</Badge> }
}

fn poke_summary(attempt: &TaskAttempt) -> Option<impl IntoView + use<>> {
    let last_poked_at = attempt.last_poked_at.as_ref().filter(|_| attempt.poke_count > 0)?;
    let title = format!("Nudged by the scheduler after it stalled; last poke {}", format_timestamp(last_poked_at));
    let summary = format!("Poked {}× · last {}", attempt.poke_count, format_time_ago(last_poked_at, now()));
    Some(view! {
        <span class="text-xs text-warning" title=title>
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
        <p>
            {format!("Approved in CRC since {} ", format_timestamp(&approval.approved_at))}
            <span class="opacity-80">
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
            <span class="opacity-80">
                {format!(" Waiting for an agent to rebuild its branch without {excluded}.")}
            </span>
        }
    });
    Some(view! {
        <p>
            {intro} <span data-testid="release-cooldown">{task_cooldown_text(task, now(), clock_time)}</span> {restack}
        </p>
    })
}

fn attempt_state(attempt: &TaskAttempt, is_active: bool) -> AnyView {
    match (is_active, attempt.error.as_deref()) {
        (true, Some(_)) => view! { <StatusBadge label="Held" tone=Tone::Warning pulse=false /> }.into_any(),
        (true, None) => view! { <StatusBadge label="Running" tone=Tone::Info pulse=true /> }.into_any(),
        (false, Some(error)) if !error.is_empty() => view! { <Badge tone=Tone::Error>"Failed"</Badge> }.into_any(),
        (false, _) => view! { <Badge tone=Tone::Success>"Completed"</Badge> }.into_any(),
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
            return view! { <Spinner /> }.into_any();
        }
        if let Some(error) = log_error.get() {
            return view! { <Alert tone=AlertTone::Error>{error}</Alert> }.into_any();
        }
        view! {
            <pre class="max-h-96 overflow-auto rounded-box bg-base-300 p-3 text-xs whitespace-pre-wrap break-words">
                {log.get()}
            </pre>
        }
        .into_any()
    };

    view! {
        <li class="card card-border bg-base-200 p-4">
            <div class="flex flex-wrap items-center gap-3">
                <span class="text-xs font-semibold text-base-content/60">
                    {format!("#{}", index + 1)}
                </span>
                <span class="text-sm font-medium">
                    {move || attempt.with(|attempt| step_label(attempt.step))}
                </span>
                {move || attempt.with(|attempt| attempt_state(attempt, is_active.get()))}
                <span class="text-xs text-base-content/60">{move || attempt.with(attempt_timing)}</span>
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
                                    <Link to=format!("/view/{id}") attr:class="btn btn-soft btn-sm">
                                        "Terminal"
                                    </Link>
                                }
                            })
                    }}
                    <Show when=move || has_log.get()>
                        <button on:click=toggle_log class="btn btn-soft btn-sm">
                            {move || if show_log.get() { "Hide log" } else { "Show log" }}
                        </button>
                    </Show>
                </div>
            </div>
            <Show when=move || attempt.with(|attempt| attempt.error.as_ref().is_some_and(|error| !error.is_empty()))>
                <div class="mt-3">
                    <ErrorAlert error=Signal::derive(move || attempt.with(|attempt| attempt.error.clone())) />
                </div>
            </Show>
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
                <h3 class="text-sm font-semibold">{format!("Stage {}", index + 1)}</h3>
                <ReviewRequestBadge url=review_request.url id=review_request.id state="merged" />
                <span class="text-xs text-base-content/60">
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
        <details class="card card-border bg-base-200 p-5">
            <summary class="cursor-pointer font-semibold">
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
        <div class="card card-border bg-base-200 p-5 gap-3">
            <div class="flex flex-wrap items-start justify-between gap-3">
                <div class="min-w-0">
                    <h1 class="flex items-center gap-2 text-lg font-semibold">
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
                    <p class="text-sm text-base-content/60 mt-1">{move || task.with(|task| task.repo_full_name.clone())}</p>
                </div>
                <div class="flex items-center gap-2">
                    <Show when=move || !matches!(phase.get(), TaskPhase::Merged | TaskPhase::Failed | TaskPhase::Paused)>
                        <button on:click=move |_| change(TaskChange::Pause) disabled=busy class="btn btn-soft btn-sm">
                            "Pause"
                        </button>
                    </Show>
                    <Show when=move || matches!(phase.get(), TaskPhase::Paused | TaskPhase::Failed)>
                        <button on:click=move |_| change(TaskChange::Resume) disabled=busy class="btn btn-soft btn-sm">
                            {move || resume_label(phase.get(), held.get())}
                        </button>
                    </Show>
                    <Show when=move || held.get()>
                        <button
                            on:click=move |_| change(TaskChange::DiscardAndResume)
                            disabled=busy
                            class="btn btn-soft btn-sm"
                        >
                            "Discard & retry"
                        </button>
                    </Show>
                    <button
                        on:click=delete
                        disabled=busy
                        class="btn btn-soft btn-error btn-sm"
                    >
                        "Delete"
                    </button>
                </div>
            </div>
            <div class="flex flex-wrap items-center gap-2">
                <TaskPhaseBadge phase=phase />
                <TaskOriginBadges task=task />
                <TaskProgressBadges task=task />
            </div>
            <Show when=move || approval.with(Option::is_some)>
                <Alert tone=AlertTone::Success>
                    <div class="flex flex-wrap items-center gap-3">
                        {move || approval.get().map(approval_summary)}
                        <button
                            on:click=move |_| change(TaskChange::RevokeApproval)
                            disabled=busy
                            class="btn btn-soft btn-sm ml-auto"
                        >
                            "Revoke approval"
                        </button>
                    </div>
                </Alert>
            </Show>
            <Show when=move || is_candidate.get()>
                <Alert tone=AlertTone::Info>
                    <div class="flex flex-wrap items-center gap-3">
                        {move || task.with(release_candidate_summary)}
                        <button
                            on:click=move |_| change(TaskChange::RemoveFromRelease)
                            disabled=busy
                            class="btn btn-soft btn-sm ml-auto"
                        >
                            "Remove from release"
                        </button>
                    </div>
                </Alert>
            </Show>
            {move || match request_text.get() {
                None => ().into_any(),
                Some((text, false)) => view! { <SourceText text=text /> }.into_any(),
                Some((text, true)) => {
                    view! {
                        <details>
                            <summary class="cursor-pointer text-xs text-base-content/60 hover:text-base-content">
                                "Original request"
                            </summary>
                            <div class="mt-3"><SourceText text=text /></div>
                        </details>
                    }
                        .into_any()
                }
            }}
            <ErrorAlert error=error />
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
                <h2 class="mb-3 text-lg font-semibold">
                    {move || match completed_stages.get() {
                        0 => "Attempts".to_owned(),
                        completed => format!("Stage {} attempts", completed + 1),
                    }}
                </h2>
                <Show
                    when=move || current_stage.get().1 != 0
                    fallback=|| {
                        view! { <p class="text-sm text-base-content/60">"No agents have been spawned yet."</p> }
                    }
                >
                    <AttemptList task=task range=current_stage />
                </Show>
            </section>
        </div>
    }
}

#[component]
pub fn TaskView() -> impl IntoView {
    let params = use_params_map();
    let id = Memo::new(move |_| params.with(|params| params.get("id").unwrap_or_default()));
    let go_to = use_go_to();
    let task = RwSignal::new(None::<Task>);

    let page = use_page_load(
        "Failed to load task",
        move || {
            let id = id.get_untracked();
            async move { api::fetch_task(&id).await }
        },
        move |fetched| task.set(Some(fetched)),
    );
    Effect::new(move |_| {
        id.track();
        page.restart();
    });
    Effect::new({
        let go_to = go_to.clone();
        move |_| {
            if page.is_gone() {
                go_to("/tasks");
            }
        }
    });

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
        move || page.load.run(()),
    ));

    let state = Memo::new(move |_| page.state());
    let loaded = Signal::derive(move || task.get().expect("the details are shown once a task has loaded"));

    view! {
        <div class="min-h-screen">
            <Header />
            <ConnectionBanner />
            <main class="max-w-4xl mx-auto px-4 py-8">
                <Link to="/tasks" attr:class="link link-hover text-sm">
                    "← All tasks"
                </Link>
                <StaleNotice page=page />
                {move || match state.get() {
                    LoadState::Loading => view! { <Spinner /> }.into_any(),
                    LoadState::Failed(message) => {
                        view! { <PageError message=message on_retry=page.load /> }.into_any()
                    }
                    LoadState::Loaded => {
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
