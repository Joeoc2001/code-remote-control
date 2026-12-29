use crc_protocol::{Task, TaskPhase};
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::{self, TaskChange};
use crate::browser::confirm;
use crate::components::badges::{
    ApprovedCheck, Badge, QuickPromptBadge, ReleaseCandidateBadge, ReleaseStateBadge, ReviewRequestBadge,
    TaskPhaseBadge, Tone, WatchedRepoBadge, WorkItemBadge,
};
use crate::components::container_card::CardLink;
use crate::components::feedback::ErrorAlert;
use crate::components::link::Link;
use crate::task_text::{review_request_state, step_label, task_title, task_work_item};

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
        {move || active_step.get().map(|step| view! { <Badge tone=Tone::Neutral>{step_label(step)}</Badge> })}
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
                <button on:click=move |_| change(requested) disabled=busy class="btn btn-soft btn-sm">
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
            class="card card-border cursor-pointer bg-base-200 p-5 transition-colors hover:border-base-content/30 gap-3"
        >
            <div class="min-w-0">
                <div class="flex items-center gap-2">
                    <h3 class="min-w-0 font-semibold truncate" title=title>
                        {title}
                    </h3>
                    <ApprovedCheck task=task />
                </div>
                <p class="text-base-content/60 text-sm mt-1 truncate" title=repo_name>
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
                    (completed > 0).then(|| view! { <Badge tone=Tone::Neutral>{format!("Stage {}", completed + 1)}</Badge> })
                }}
                <TaskProgressBadges task=task />
            </div>
            <ErrorAlert error=error />
            <div class="flex flex-wrap items-center gap-2" on:click=|event| event.stop_propagation()>
                {move || {
                    container_id
                        .get()
                        .map(|id| {
                            view! {
                                <Link to=format!("/view/{id}") attr:class="btn btn-soft btn-sm">
                                    "Terminal"
                                </Link>
                            }
                        })
                }}
                {action(can_pause, Signal::stored("Pause"), TaskChange::Pause)}
                {action(can_resume, resume_label, TaskChange::Resume)}
                {action(has_held_container.into(), Signal::stored("Discard & retry"), TaskChange::DiscardAndResume)}
                <Show when=move || is_candidate.get()>
                    <button on:click=remove_from_release disabled=busy class="btn btn-soft btn-sm">
                        "Remove from release"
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
