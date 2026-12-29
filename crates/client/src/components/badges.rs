use crc_protocol::{
    AgentHealth, ContainerHealth, ContainerState, GpuHealth, InstanceState, InstanceStatus, MemberReleaseState,
    PendingTask, PendingTaskKind, Task, TaskPhase, release_state_of,
};
use leptos::prelude::*;

use crate::browser::format_timestamp;
use crate::components::link::Link;
use crate::task_text::{WorkItemLink, WorkItemState};

const LINK_BADGE_CLASS: &str = "badge badge-soft max-w-full hover:underline";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Neutral,
    Info,
    Success,
    Warning,
    Error,
    Secondary,
    Accent,
}

impl Tone {
    fn status_class(self) -> &'static str {
        match self {
            Tone::Neutral => "",
            Tone::Info => "status-info",
            Tone::Success => "status-success",
            Tone::Warning => "status-warning",
            Tone::Error => "status-error",
            Tone::Secondary => "status-secondary",
            Tone::Accent => "status-accent",
        }
    }

    fn badge_class(self) -> &'static str {
        match self {
            Tone::Neutral => "",
            Tone::Info => "badge-info",
            Tone::Success => "badge-success",
            Tone::Warning => "badge-warning",
            Tone::Error => "badge-error",
            Tone::Secondary => "badge-secondary",
            Tone::Accent => "badge-accent",
        }
    }
}

#[component]
pub fn Badge(tone: Tone, #[prop(optional, into)] title: Option<String>, children: Children) -> impl IntoView {
    view! {
        <span title=title class=format!("badge badge-soft badge-sm whitespace-nowrap {}", tone.badge_class())>
            {children()}
        </span>
    }
}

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
        view! { <RingIcon colour="text-success">{tick()}</RingIcon> }.into_any()
    } else if state.contains("close") {
        view! {
            <RingIcon colour="text-error">
                <path d="M5.5 5.5 10.5 10.5" stroke-linecap="round"></path>
                <path d="M10.5 5.5 5.5 10.5" stroke-linecap="round"></path>
            </RingIcon>
        }
        .into_any()
    } else {
        view! { <RingIcon colour="text-info">{dot()}</RingIcon> }.into_any()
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
            class=LINK_BADGE_CLASS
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
        WorkItemState::Closed => view! { <RingIcon colour="text-secondary">{tick()}</RingIcon> }.into_any(),
        WorkItemState::Open => view! { <RingIcon colour="text-success">{dot()}</RingIcon> }.into_any(),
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
            class=LINK_BADGE_CLASS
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
            attr:class=format!("{LINK_BADGE_CLASS} badge-sm")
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
            attr:class=format!("{LINK_BADGE_CLASS} badge-sm")
        >
            "Watched"
        </Link>
    }
}

#[component]
pub fn ApprovedCheck(#[prop(into)] task: Signal<Task>) -> impl IntoView {
    let approved =
        Memo::new(move |_| task.with(|task| task.release_candidate.is_some().then_some(task.approval.is_some())));
    move || {
        approved.get().map(|approved| {
            let (label, colours) = if approved {
                ("Approved", "border-success bg-success text-success-content")
            } else {
                (
                    "Approved earlier — needs approval again after a material change",
                    "border-warning bg-transparent text-warning",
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
        <Badge
            tone=Tone::Accent
            title="Approved at least once: kept in the repository's release-candidate chain. Once every member has settled, the approved and ready members at the front of the chain merge into the main branch in one go after their approval cooldown"
        >
            {move || match position.get() {
                Some(position) => format!("Release candidate #{position}"),
                None => "Release candidate".to_owned(),
            }}
        </Badge>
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
                <Badge
                    tone=Tone::Warning
                    title=title
                    attr:data-testid="release-state"
                    attr:data-state=state.into_str()
                >
                    {label}
                </Badge>
            }
        })
    }
}

fn phase_style(phase: TaskPhase) -> (&'static str, Tone, bool) {
    match phase {
        TaskPhase::Spawning => ("Spawning", Tone::Info, true),
        TaskPhase::AgentRunning => ("Agent running", Tone::Info, true),
        TaskPhase::WaitingCi => ("Waiting on CI", Tone::Warning, true),
        TaskPhase::Rebasing => ("Rebasing", Tone::Warning, true),
        TaskPhase::WaitingApproval => ("Needs approval", Tone::Secondary, false),
        TaskPhase::WaitingRelease => ("Queued for release", Tone::Accent, false),
        TaskPhase::Merging => ("Merging", Tone::Success, true),
        TaskPhase::CheckingClosure => ("Checking issue", Tone::Success, true),
        TaskPhase::Merged => ("Merged", Tone::Success, false),
        TaskPhase::Failed => ("Failed", Tone::Error, false),
        TaskPhase::Paused => ("Paused", Tone::Neutral, false),
    }
}

#[component]
pub fn StatusBadge(
    label: &'static str,
    tone: Tone,
    pulse: bool,
    #[prop(optional)] title: Option<String>,
) -> impl IntoView {
    let animation = if pulse { "animate-pulse" } else { "" };
    view! {
        <Badge tone=tone title=title.unwrap_or_default()>
            <span class=format!("status {} {animation}", tone.status_class())></span>
            {label}
        </Badge>
    }
}

#[component]
pub fn TaskPhaseBadge(#[prop(into)] phase: Signal<TaskPhase>) -> impl IntoView {
    let phase = Memo::new(move |_| phase.get());
    move || {
        let (label, tone, pulse) = phase_style(phase.get());
        view! { <StatusBadge label=label tone=tone pulse=pulse /> }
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

fn instance_status_badge(status: InstanceStatus) -> impl IntoView {
    let pending_tasks = status.pending_tasks.unwrap_or_default();
    let (label, idle, tone, pulse) = match status.state {
        InstanceState::Working => ("Working", "The agent is working", Tone::Info, true),
        InstanceState::Waiting => ("Waiting", "The agent is waiting for your input", Tone::Warning, true),
        InstanceState::AwaitingBackground => {
            (background_label(&pending_tasks), "The agent is waiting on background tasks", Tone::Secondary, true)
        }
        InstanceState::Finished => ("Finished", "The agent has finished", Tone::Success, false),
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
    view! { <StatusBadge label=label tone=tone pulse=pulse title=title /> }
}

#[component]
pub fn InstanceStatusBadge(#[prop(into)] status: Signal<Option<InstanceStatus>>) -> impl IntoView {
    let status = Memo::new(move |_| status.get());
    move || status.get().map(instance_status_badge)
}

fn health_label(health: ContainerHealth) -> (&'static str, Option<&'static str>) {
    const WARNING: &str = "status-warning";
    match (health.container, health.agent, health.gpu) {
        (ContainerState::Stopped | ContainerState::Error, _, _) => ("status-error", Some("Container offline")),
        (ContainerState::Running, AgentHealth::Unhealthy, _) => (WARNING, Some("Running · agent unhealthy")),
        (ContainerState::Running, AgentHealth::Unknown, _) => (WARNING, Some("Running · waiting for the agent")),
        (ContainerState::Running, AgentHealth::Healthy, GpuHealth::Unhealthy) => {
            (WARNING, Some("Running · GPU unavailable"))
        }
        (ContainerState::Running, AgentHealth::Healthy, GpuHealth::Unknown) => {
            (WARNING, Some("Running · checking the GPU"))
        }
        (ContainerState::Running, AgentHealth::Healthy, GpuHealth::Healthy | GpuHealth::None) => {
            ("status-success", None)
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
                <span class=format!("status status-md {colour}")></span>
                {label.map(|label| view! { <span class="text-xs">{label}</span> })}
            </div>
        }
    }
}
