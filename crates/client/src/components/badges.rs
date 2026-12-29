use crc_protocol::{
    AgentHealth, ContainerHealth, ContainerState, GpuHealth, InstanceState, InstanceStatus, MemberReleaseState,
    PendingTask, PendingTaskKind, Task, TaskPhase, release_state_of,
};
use leptos::prelude::*;

use crate::browser::format_timestamp;
use crate::components::link::Link;
use crate::task_text::{WorkItemLink, WorkItemState};

const EXTERNAL_BADGE_CLASS: &str = "inline-flex max-w-full items-center gap-1.5 rounded-md border border-slate-700/80 bg-slate-800/60 px-2 py-1 text-xs text-slate-200 hover:border-slate-500 hover:text-white transition-colors";

#[component]
fn RingIcon(colour: &'static str, children: Children) -> impl IntoView {
    view! {
        <svg
            viewBox="0 0 16 16"
            class=format!("h-3.5 w-3.5 {colour}")
            fill="none"
            stroke="currentColor"
            stroke-width="1.8"
            aria-hidden="true"
        >
            <circle cx="8" cy="8" r="6"></circle>
            {children()}
        </svg>
    }
}

fn tick() -> impl IntoView {
    view! { <path d="M5.2 8.2 7.2 10l3.6-3.8" stroke-linecap="round" stroke-linejoin="round"></path> }
}

fn dot() -> impl IntoView {
    view! { <circle cx="8" cy="8" r="1.7" fill="currentColor" stroke="none"></circle> }
}

fn review_request_icon(state: &str) -> AnyView {
    let state = state.trim().to_lowercase();
    if state.contains("merge") {
        view! { <RingIcon colour="text-emerald-300">{tick()}</RingIcon> }.into_any()
    } else if state.contains("close") {
        view! {
            <RingIcon colour="text-rose-300">
                <path d="M5.5 5.5 10.5 10.5" stroke-linecap="round"></path>
                <path d="M10.5 5.5 5.5 10.5" stroke-linecap="round"></path>
            </RingIcon>
        }
        .into_any()
    } else {
        view! { <RingIcon colour="text-sky-300">{dot()}</RingIcon> }.into_any()
    }
}

#[component]
pub fn ReviewRequestBadge(url: String, id: String, #[prop(into)] state: String) -> impl IntoView {
    view! {
        <a
            href=url
            target="_blank"
            rel="noreferrer"
            on:click=|event| event.stop_propagation()
            title=format!("PR/MR #{id} ({state})")
            aria-label=format!("Open PR/MR #{id} ({state})")
            class=EXTERNAL_BADGE_CLASS
        >
            {review_request_icon(&state)}
            <span class="truncate">{format!("PR/MR #{id}")}</span>
        </a>
    }
}

#[component]
pub fn WorkItemBadge(link: WorkItemLink) -> impl IntoView {
    let WorkItemLink { url, label, state } = link;
    let icon = match state {
        WorkItemState::Closed => view! { <RingIcon colour="text-violet-300">{tick()}</RingIcon> }.into_any(),
        WorkItemState::Open => view! { <RingIcon colour="text-emerald-300">{dot()}</RingIcon> }.into_any(),
    };
    let state = state.into_str();
    view! {
        <a
            href=url
            target="_blank"
            rel="noreferrer"
            on:click=|event| event.stop_propagation()
            title=format!("{label} ({state})")
            aria-label=format!("Open {label} ({state})")
            class=EXTERNAL_BADGE_CLASS
        >
            {icon}
            <span class="truncate">{label.clone()}</span>
        </a>
    }
}

#[component]
pub fn QuickPromptBadge(quick_prompt_id: String) -> impl IntoView {
    view! {
        <Link
            to=format!("/quick-prompts#{}", js_sys::encode_uri_component(&quick_prompt_id))
            attr:title="Launched from a quick-prompt"
            attr:class="inline-flex items-center rounded-full border border-indigo-500/50 bg-indigo-500/10 px-2 py-0.5 text-[10px] font-medium uppercase tracking-wide text-indigo-200 hover:border-indigo-400 transition-colors"
        >
            "Quick-prompt"
        </Link>
    }
}

#[component]
pub fn WatchedRepoBadge(watched_repo_id: String) -> impl IntoView {
    view! {
        <Link
            to=format!("/watched-repos#{}", js_sys::encode_uri_component(&watched_repo_id))
            attr:title="Started for a PR/MR opened in a watched repository"
            attr:class="inline-flex items-center rounded-full border border-cyan-500/50 bg-cyan-500/10 px-2 py-0.5 text-[10px] font-medium uppercase tracking-wide text-cyan-200 hover:border-cyan-400 transition-colors"
        >
            "Watched"
        </Link>
    }
}

#[component]
pub fn PlainPill(#[prop(into)] label: String) -> impl IntoView {
    view! {
        <span class="inline-flex items-center rounded-full border border-slate-700/80 bg-slate-800/60 px-2 py-0.5 text-[10px] font-medium uppercase tracking-wide text-slate-300">
            {label}
        </span>
    }
}

#[component]
pub fn ApprovedCheck(#[prop(into)] task: Signal<Task>) -> impl IntoView {
    let approved =
        Memo::new(move |_| task.with(|task| task.release_candidate.is_some().then_some(task.approval.is_some())));
    move || {
        approved.get().map(|approved| {
            let (label, colours) = if approved {
                ("Approved", "border-emerald-500 bg-emerald-500 text-slate-950")
            } else {
                (
                    "Approved earlier — needs approval again after a material change",
                    "border-amber-400 bg-transparent text-amber-300",
                )
            };
            view! {
                <span
                    role="img"
                    aria-label=label
                    title=label
                    data-testid="approved-check"
                    data-approved=approved.to_string()
                    class=format!(
                        "inline-flex h-4 w-4 shrink-0 items-center justify-center rounded-full border {colours}",
                    )
                >
                    <svg
                        viewBox="0 0 16 16"
                        class="h-2.5 w-2.5"
                        fill="none"
                        stroke="currentColor"
                        stroke-width="2.5"
                        stroke-linecap="round"
                        stroke-linejoin="round"
                        aria-hidden="true"
                    >
                        <path d="M3.5 8.5l3 3 6-7"></path>
                    </svg>
                </span>
            }
        })
    }
}

#[component]
pub fn ReleaseCandidateBadge(#[prop(into)] position: Signal<Option<usize>>) -> impl IntoView {
    view! {
        <span
            title="Approved at least once: kept in the repository's release-candidate chain. Once every member has settled, the approved and ready members at the front of the chain merge into the main branch in one go after their approval cooldown"
            class="inline-flex items-center rounded-full border border-teal-800/80 bg-teal-500/10 px-2 py-0.5 text-[10px] font-medium uppercase tracking-wide text-teal-300"
        >
            {move || match position.get() {
                Some(position) => format!("Release candidate #{position}"),
                None => "Release candidate".to_owned(),
            }}
        </span>
    }
}

fn held_state(task: &Task) -> Option<(MemberReleaseState, &'static str, &'static str)> {
    task.release_candidate.as_ref().filter(|candidate| candidate.releasing.is_none())?;
    if !matches!(task.phase, TaskPhase::WaitingRelease | TaskPhase::WaitingApproval) {
        return None;
    }
    let state = release_state_of(task);
    match state {
        MemberReleaseState::Blocked => Some((
            state,
            "Blocked",
            "A task earlier in the release-candidate chain has failed or is paused, so this one cannot move until that task is retried, resumed or removed",
        )),
        MemberReleaseState::Pending => Some((
            state,
            "Not settled",
            "Still waiting on a task earlier in the chain or on the forge, so it is not part of the next release yet",
        )),
        MemberReleaseState::Releasable
        | MemberReleaseState::AwaitingApproval
        | MemberReleaseState::Failed
        | MemberReleaseState::Paused => None,
    }
}

#[component]
pub fn ReleaseStateBadge(#[prop(into)] task: Signal<Task>) -> impl IntoView {
    let held = Memo::new(move |_| task.with(held_state));
    move || {
        held.get().map(|(state, label, title)| {
            view! {
                <span
                    data-testid="release-state"
                    data-state=state.into_str()
                    title=title
                    class="inline-flex items-center rounded-full border border-amber-800/80 bg-amber-500/10 px-2 py-0.5 text-[10px] font-medium uppercase tracking-wide text-amber-300"
                >
                    {label}
                </span>
            }
        })
    }
}

const SKY: (&str, &str) = ("border-sky-800/80 bg-sky-500/10 text-sky-300", "bg-sky-300");
const AMBER: (&str, &str) = ("border-amber-800/80 bg-amber-500/10 text-amber-300", "bg-amber-300");
const VIOLET: (&str, &str) = ("border-violet-800/80 bg-violet-500/10 text-violet-300", "bg-violet-300");
const TEAL: (&str, &str) = ("border-teal-800/80 bg-teal-500/10 text-teal-300", "bg-teal-300");
const EMERALD: (&str, &str) = ("border-emerald-800/80 bg-emerald-500/10 text-emerald-300", "bg-emerald-300");
const ROSE: (&str, &str) = ("border-rose-800/80 bg-rose-500/10 text-rose-300", "bg-rose-300");
const SLATE: (&str, &str) = ("border-slate-700/80 bg-slate-500/10 text-slate-300", "bg-slate-300");

fn phase_style(phase: TaskPhase) -> (&'static str, (&'static str, &'static str), bool) {
    match phase {
        TaskPhase::Spawning => ("Spawning", SKY, true),
        TaskPhase::AgentRunning => ("Agent running", SKY, true),
        TaskPhase::WaitingCi => ("Waiting on CI", AMBER, true),
        TaskPhase::Rebasing => ("Rebasing", AMBER, true),
        TaskPhase::WaitingApproval => ("Needs approval", VIOLET, false),
        TaskPhase::WaitingRelease => ("Queued for release", TEAL, false),
        TaskPhase::Merging => ("Merging", EMERALD, true),
        TaskPhase::CheckingClosure => ("Checking issue", EMERALD, true),
        TaskPhase::Merged => ("Merged", EMERALD, false),
        TaskPhase::Failed => ("Failed", ROSE, false),
        TaskPhase::Paused => ("Paused", SLATE, false),
    }
}

#[component]
pub fn StatusPill(
    #[prop(into)] label: String,
    colours: (&'static str, &'static str),
    pulse: bool,
    #[prop(optional)] title: Option<String>,
) -> impl IntoView {
    let (pill, dot) = colours;
    let animation = if pulse { "animate-pulse" } else { "" };
    view! {
        <span
            title=title
            class=format!(
                "inline-flex items-center gap-1.5 rounded-full border px-2 py-0.5 text-[10px] font-medium uppercase tracking-wide {pill}",
            )
        >
            <span class=format!("inline-block h-1.5 w-1.5 rounded-full {dot} {animation}")></span>
            {label}
        </span>
    }
}

#[component]
pub fn TaskPhaseBadge(#[prop(into)] phase: Signal<TaskPhase>) -> impl IntoView {
    let phase = Memo::new(move |_| phase.get());
    move || {
        let (label, colours, pulse) = phase_style(phase.get());
        view! { <StatusPill label=label colours=colours pulse=pulse /> }
    }
}

fn background_label(pending: &[PendingTask]) -> &'static str {
    let shell_like = |task: &PendingTask| matches!(task.kind, PendingTaskKind::Shell | PendingTaskKind::Monitor);
    if !pending.is_empty() && pending.iter().all(shell_like) {
        "Waiting on shells"
    } else if !pending.is_empty() && !pending.iter().any(shell_like) {
        "Waiting on agents"
    } else {
        "Waiting on background tasks"
    }
}

fn instance_status_pill(status: InstanceStatus) -> impl IntoView {
    let pending_tasks = status.pending_tasks.unwrap_or_default();
    let (label, idle, colours, pulse) = match status.state {
        InstanceState::Working => ("Working", "The agent is working", SKY, true),
        InstanceState::Waiting => ("Waiting", "The agent is waiting for your input", AMBER, true),
        InstanceState::AwaitingBackground => {
            (background_label(&pending_tasks), "The agent is waiting on background tasks", VIOLET, true)
        }
        InstanceState::Finished => ("Finished", "The agent has finished", EMERALD, false),
    };
    let pending = if pending_tasks.is_empty() {
        String::new()
    } else {
        let labels: Vec<&str> = pending_tasks.iter().map(|task| task.label.as_str()).collect();
        format!(" ({})", labels.join("; "))
    };
    let since = if status.state == InstanceState::Waiting { "Waiting for your input" } else { label };
    let title = match status.updated_at {
        Some(updated_at) => format!("{since} since {}{pending}", format_timestamp(&updated_at)),
        None => format!("{idle}{pending}"),
    };
    view! { <StatusPill label=label colours=colours pulse=pulse title=title /> }
}

#[component]
pub fn InstanceStatusBadge(#[prop(into)] status: Signal<Option<InstanceStatus>>) -> impl IntoView {
    let status = Memo::new(move |_| status.get());
    move || status.get().map(instance_status_pill)
}

fn health_label(health: ContainerHealth) -> (&'static str, Option<&'static str>) {
    const AMBER_DOT: &str = "bg-amber-400";
    match (health.container, health.agent, health.gpu) {
        (ContainerState::Stopped | ContainerState::Error, _, _) => ("bg-rose-400", Some("Container offline")),
        (ContainerState::Running, AgentHealth::Unhealthy, _) => (AMBER_DOT, Some("Running · agent unhealthy")),
        (ContainerState::Running, AgentHealth::Unknown, _) => (AMBER_DOT, Some("Running · waiting for the agent")),
        (ContainerState::Running, AgentHealth::Healthy, GpuHealth::Unhealthy) => {
            (AMBER_DOT, Some("Running · GPU unavailable"))
        }
        (ContainerState::Running, AgentHealth::Healthy, GpuHealth::Unknown) => {
            (AMBER_DOT, Some("Running · checking the GPU"))
        }
        (ContainerState::Running, AgentHealth::Healthy, GpuHealth::Healthy | GpuHealth::None) => {
            ("bg-emerald-300", None)
        }
    }
}

#[component]
pub fn HealthDot(#[prop(into)] health: Signal<ContainerHealth>) -> impl IntoView {
    let health = Memo::new(move |_| health.get());
    move || {
        let health = health.get();
        let (colour, label) = health_label(health);
        let ready =
            if health.gpu == GpuHealth::Healthy { "Running · agent and GPU ready" } else { "Running · agent ready" };
        view! {
            <div class="flex items-center gap-1.5" title=label.unwrap_or(ready)>
                <span class=format!("inline-block w-2.5 h-2.5 rounded-full {colour}")></span>
                {label.map(|label| view! { <span class="text-xs text-slate-300">{label}</span> })}
            </div>
        }
    }
}
