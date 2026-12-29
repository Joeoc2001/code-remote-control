use crc_protocol::{Task, TaskPhase};
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::{self, TaskChange};
use crate::browser::confirm;
use crate::components::badges::{
    ApprovedCheck, PlainPill, QuickPromptBadge, ReleaseCandidateBadge, ReleaseStateBadge, ReviewRequestBadge,
    TaskPhaseBadge, WatchedRepoBadge, WorkItemBadge,
};
use crate::components::container_card::CardLink;
use crate::components::link::Link;
use crate::task_text::{review_request_state, step_label, task_title, task_work_item};

const ACTION_BUTTON_CLASS: &str = "px-2.5 py-1 text-xs text-slate-300 hover:text-slate-100 border border-slate-700 hover:bg-slate-800 rounded-md transition-colors disabled:opacity-50";

#[component]
pub fn TaskOriginBadges(#[prop(into)] task: Signal<Task>) -> impl IntoView {
    let quick_prompt_id = Memo::new(move |_| task.with(|task| task.quick_prompt_id.clone()));
    let watched_repo_id = Memo::new(move |_| task.with(|task| task.watched_repo_id.clone()));
    view! {
        {move || quick_prompt_id.get().map(|id| view! { <QuickPromptBadge quick_prompt_id=id /> })}
        {move || watched_repo_id.get().map(|id| view! { <WatchedRepoBadge watched_repo_id=id /> })}
    }
}

#[component]
pub fn TaskProgressBadges(#[prop(into)] task: Signal<Task>) -> impl IntoView {
    let active_step = Memo::new(move |_| task.with(|task| task.active_step));
    let work_item = Memo::new(move |_| task.with(task_work_item));
    let review_request = Memo::new(move |_| {
        task.with(|task| {
            task.review_request.clone().map(|review_request| (review_request, review_request_state(task.phase)))
        })
    });
    view! {
        {move || active_step.get().map(|step| view! { <PlainPill label=step_label(step) /> })}
        {move || work_item.get().map(|link| view! { <WorkItemBadge link=link /> })}
        {move || {
            review_request
                .get()
                .map(|(request, state)| {
                    view! { <ReviewRequestBadge url=request.url id=request.id state=state /> }
                })
        }}
    }
}

#[component]
pub fn TaskCard(
    #[prop(into)] task: Signal<Task>,
    #[prop(into, default = Signal::derive(|| None))] release_position: Signal<Option<usize>>,
    on_changed: Callback<Task>,
    on_removed: Callback<String>,
) -> impl IntoView {
    let busy = RwSignal::new(false);
    let id = task.with_untracked(|task| task.id.clone());
    let title = Memo::new(move |_| task.with(task_title));
    let repo_name = move || task.with(|task| task.repo_full_name.clone());
    let phase = Memo::new(move |_| task.with(|task| task.phase));
    let is_candidate = Memo::new(move |_| task.with(|task| task.release_candidate.is_some()));
    let completed_stages = Memo::new(move |_| task.with(|task| task.completed_stages.len()));
    let container_id = Memo::new(move |_| task.with(|task| task.active_container_id.clone()));
    let error = Memo::new(move |_| task.with(|task| task.error.clone()));
    let has_held_container = Memo::new(move |_| phase.get() == TaskPhase::Failed && container_id.with(Option::is_some));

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
    let remove_from_release = move |_| {
        let message = format!(
            "Remove \"{}\" from the release candidates? Its approval is withdrawn and its PR/MR goes back onto the main branch.",
            title.get_untracked()
        );
        if confirm(&message) {
            change(TaskChange::RemoveFromRelease);
        }
    };
    let delete = move |_| {
        if !confirm(&format!("Delete task \"{}\"?", title.get_untracked())) {
            return;
        }
        let id = task.with_untracked(|task| task.id.clone());
        busy.set(true);
        spawn_local(async move {
            match api::delete_task(&id).await {
                Ok(()) => {
                    on_removed.try_run(id);
                }
                Err(error) => leptos::logging::error!("Task action failed: {error}"),
            }
            busy.set(false);
        });
    };
    let action = move |shown: Signal<bool>, label: Signal<&'static str>, requested: TaskChange| {
        view! {
            <Show when=move || shown.get()>
                <button on:click=move |_| change(requested) disabled=busy class=ACTION_BUTTON_CLASS>
                    {move || label.get()}
                </button>
            </Show>
        }
    };
    let can_pause =
        Signal::derive(move || !matches!(phase.get(), TaskPhase::Merged | TaskPhase::Failed | TaskPhase::Paused));
    let can_resume = Signal::derive(move || matches!(phase.get(), TaskPhase::Paused | TaskPhase::Failed));
    let resume_label = Signal::derive(move || resume_label(phase.get(), has_held_container.get()));

    view! {
        <CardLink
            to=format!("/tasks/{id}")
            class="relative cursor-pointer rounded-2xl border border-slate-800/80 bg-slate-900/70 p-5 shadow-[0_18px_45px_-28px_rgba(0,0,0,0.9)] backdrop-blur-sm flex flex-col gap-3 transition-colors hover:border-slate-600/80"
        >
            <div class="min-w-0">
                <div class="flex items-center gap-2">
                    <h3 class="min-w-0 text-slate-100 font-semibold truncate" title=title>
                        {title}
                    </h3>
                    <ApprovedCheck task=task />
                </div>
                <p class="text-slate-400 text-sm mt-1 truncate" title=repo_name>
                    {repo_name}
                </p>
            </div>
            <div class="flex flex-wrap items-center gap-2">
                <TaskPhaseBadge phase=phase />
                <Show when=move || is_candidate.get()>
                    <ReleaseCandidateBadge position=release_position />
                </Show>
                <ReleaseStateBadge task=task />
                <TaskOriginBadges task=task />
                {move || {
                    let completed = completed_stages.get();
                    (completed > 0).then(|| view! { <PlainPill label=format!("Stage {}", completed + 1) /> })
                }}
                <TaskProgressBadges task=task />
            </div>
            {move || {
                error
                    .get()
                    .filter(|error| !error.is_empty())
                    .map(|error| {
                        view! {
                            <p class="text-xs text-rose-300 bg-rose-900/20 border border-rose-800 rounded-lg px-2.5 py-1.5 break-words">
                                {error}
                            </p>
                        }
                    })
            }}
            <div class="flex flex-wrap items-center gap-2" on:click=|event| event.stop_propagation()>
                {move || {
                    container_id
                        .get()
                        .map(|id| {
                            view! {
                                <Link to=format!("/view/{id}") attr:class=ACTION_BUTTON_CLASS>
                                    "Terminal"
                                </Link>
                            }
                        })
                }}
                {action(can_pause, Signal::stored("Pause"), TaskChange::Pause)}
                {action(can_resume, resume_label, TaskChange::Resume)}
                {action(has_held_container.into(), Signal::stored("Discard & retry"), TaskChange::DiscardAndResume)}
                <Show when=move || is_candidate.get()>
                    <button on:click=remove_from_release disabled=busy class=ACTION_BUTTON_CLASS>
                        "Remove from release"
                    </button>
                </Show>
                <button
                    on:click=delete
                    disabled=busy
                    class="px-2.5 py-1 text-xs text-rose-300 hover:text-rose-100 border border-rose-900/80 hover:bg-rose-500/20 rounded-md transition-colors disabled:opacity-50"
                >
                    "Delete"
                </button>
            </div>
        </CardLink>
    }
}

pub fn resume_label(phase: TaskPhase, has_held_container: bool) -> &'static str {
    match (phase == TaskPhase::Paused, has_held_container) {
        (true, _) => "Resume",
        (false, true) => "Retry with same agent",
        (false, false) => "Retry",
    }
}
