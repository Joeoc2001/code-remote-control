use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::hooks::use_location;

use crate::api;
use crate::components::feedback::ConnectionNotice;
use crate::components::link::Link;
use crate::components::tabs::tab_class;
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
                    attr:class=move || tab_class(active())
                >
                    {label}
                </Link>
            }
        })
        .collect_view();

    view! {
        <header class="border-b border-base-content/10 bg-base-200">
            <div class="max-w-7xl mx-auto px-4 py-4 flex flex-wrap items-center justify-between gap-x-4 gap-y-3">
                <div class="flex flex-wrap items-center gap-x-5 gap-y-3">
                    <div>
                        <h1 class="text-xl font-semibold">"Code Remote Control"</h1>
                        <p class="text-xs text-base-content/60">"Manage coding agent containers on your host"</p>
                    </div>
                    <nav class="tabs tabs-box tabs-sm bg-base-300">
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
                <ConnectionNotice message=message />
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
            class="btn btn-outline btn-warning btn-xs"
        >
            "Reload"
        </button>
    }
}

#[component]
pub fn StaleNotice(page: PageLoad) -> impl IntoView {
    view! {
        <Show when=move || page.is_stale()>
            <p role="status" class="mb-4 text-center text-sm text-warning">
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
                <footer class="fixed bottom-0 left-0 right-0 border-t border-base-content/10 bg-base-200 px-4 py-2 text-center">
                    <p class="text-xs text-base-content/60">
                        "Build: " <span class="font-mono">{short_id}</span>
                    </p>
                </footer>
            }
        })
    }
}

#[component]
pub fn PageError(#[prop(into)] message: String, on_retry: Callback<()>) -> impl IntoView {
    view! {
        <div class="text-center py-20">
            <p class="text-lg text-error">{message}</p>
            <button
                on:click=move |_| on_retry.run(())
                class="btn btn-soft btn-sm mt-4"
            >
                "Retry"
            </button>
        </div>
    }
}
