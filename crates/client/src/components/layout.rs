use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::hooks::use_location;

use crate::api;
use crate::components::link::Link;
use crate::hooks::{PageLoad, use_connection_state};
use crate::realtime::ConnectionState;

const SHORT_BUILD_ID_LENGTH: usize = 7;

const NAV_SEGMENTS: [(&str, &str); 5] = [
    ("Containers", "/"),
    ("Tasks", "/tasks"),
    ("Quick-prompts", "/quick-prompts"),
    ("Watched", "/watched-repos"),
    ("Templates", "/config-templates"),
];

fn active_segment(pathname: &str) -> &'static str {
    NAV_SEGMENTS.into_iter().skip(1).map(|(_, to)| to).find(|to| pathname.starts_with(to)).unwrap_or("/")
}

#[component]
pub fn Header(#[prop(optional)] children: Option<Children>) -> impl IntoView {
    let pathname = use_location().pathname;
    let segments = NAV_SEGMENTS
        .map(|(label, to)| {
            let active = move || pathname.with(|pathname| active_segment(pathname) == to);
            view! {
                <Link
                    to=to
                    attr:aria-current=move || active().then_some("page")
                    attr:class=move || {
                        let colours = if active() {
                            "bg-slate-700 text-slate-100"
                        } else {
                            "bg-slate-900 text-slate-400 hover:bg-slate-800"
                        };
                        format!("px-3 py-1.5 text-sm whitespace-nowrap transition-colors {colours}")
                    }
                >
                    {label}
                </Link>
            }
        })
        .collect_view();

    view! {
        <header class="border-b border-slate-800/90 bg-slate-950/80 backdrop-blur">
            <div class="max-w-7xl mx-auto px-4 py-4 flex flex-wrap items-center justify-between gap-x-4 gap-y-3">
                <div class="flex flex-wrap items-center gap-x-5 gap-y-3">
                    <div>
                        <h1 class="text-xl font-semibold text-slate-100">"Code Remote Control"</h1>
                        <p class="text-xs text-slate-400 mt-0.5">"Manage coding agent containers on your host"</p>
                    </div>
                    <nav class="flex max-w-full flex-wrap rounded-lg border border-slate-700 overflow-hidden">
                        {segments}
                    </nav>
                </div>
                <div class="flex flex-wrap items-center gap-3">{children.map(|children| children())}</div>
            </div>
        </header>
    }
}

#[component]
pub fn ConnectionBanner() -> impl IntoView {
    let state = use_connection_state();
    let message = move || match state.get() {
        ConnectionState::Connected => None,
        ConnectionState::Refused => Some("The server refused the connection — sign in again, then reload".into_any()),
        ConnectionState::Disconnected => Some("Connection lost — reconnecting...".into_any()),
        ConnectionState::Stuck => Some(view! { <ReloadPrompt /> }.into_any()),
    };
    move || {
        message().map(|message| {
            view! {
                <div
                    role="status"
                    class="shrink-0 bg-amber-900/40 border-b border-amber-700/60 px-4 py-2 text-center text-amber-200 text-sm"
                >
                    {message}
                </div>
            }
        })
    }
}

#[component]
pub fn ReloadPrompt() -> impl IntoView {
    view! {
        "Safari can't reconnect this page"
        <button
            on:click=move |_| window().location().reload().expect("the page may reload itself")
            class="ml-3 px-2 py-0.5 border border-amber-600 rounded hover:bg-amber-800/60 transition-colors"
        >
            "Reload"
        </button>
    }
}

#[component]
pub fn StaleNotice(page: PageLoad) -> impl IntoView {
    view! {
        <Show when=move || page.is_stale()>
            <p role="status" class="mb-4 text-center text-sm text-amber-300">
                "Couldn't refresh this page — showing what was loaded before, and retrying"
            </p>
        </Show>
    }
}

#[component]
pub fn Footer() -> impl IntoView {
    let build_id = RwSignal::new(None);
    spawn_local(async move {
        build_id.set(api::fetch_build_id().await.ok().filter(|id| !id.is_empty() && id != "unknown"));
    });
    move || {
        build_id.get().map(|id| {
            let short_id: String = id.chars().take(SHORT_BUILD_ID_LENGTH).collect();
            view! {
                <footer class="fixed bottom-0 left-0 right-0 bg-slate-950/75 backdrop-blur-sm border-t border-slate-800 px-4 py-2 text-center">
                    <p class="text-xs text-slate-500">
                        "Build: " <span class="text-slate-400 font-mono">{short_id}</span>
                    </p>
                </footer>
            }
        })
    }
}

#[component]
pub fn PageSpinner() -> impl IntoView {
    view! {
        <div class="flex justify-center py-20">
            <div class="animate-spin h-8 w-8 border-2 border-slate-500 border-t-transparent rounded-full"></div>
        </div>
    }
}

#[component]
pub fn PanelSpinner() -> impl IntoView {
    view! {
        <div class="flex justify-center py-4">
            <div class="animate-spin h-5 w-5 border-2 border-slate-500 border-t-transparent rounded-full"></div>
        </div>
    }
}

#[component]
pub fn PageError(#[prop(into)] message: String, on_retry: Callback<()>) -> impl IntoView {
    view! {
        <div class="text-center py-20">
            <p class="text-rose-300 text-lg">{message}</p>
            <button
                on:click=move |_| on_retry.run(())
                class="mt-4 px-4 py-2 text-sm text-slate-300 hover:text-white border border-slate-700 rounded-lg transition-colors"
            >
                "Retry"
            </button>
        </div>
    }
}
