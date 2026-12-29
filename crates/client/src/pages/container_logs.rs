use std::cell::Cell;

use js_sys::{JsString, RegExp};
use leptos::html::Div;
use leptos::prelude::*;
use leptos_router::hooks::use_params_map;
use web_sys::{ScrollBehavior, ScrollIntoViewOptions};

use crate::browser::keep_until_cleanup;
use crate::components::layout::ConnectionBanner;
use crate::components::link::Link;
use crate::realtime::{LogEvent, open_logs};

const OSC_SEQUENCE: &str = r"(?:\u001B\][\s\S]*?(?:\u0007|\u001B\u005C|\u009C))";
const CSI_SEQUENCE: &str = r"[\u001B\u009B][[\]()#;?]*(?:\d{1,4}(?:[;:]\d{0,4})*)?[\dA-PR-TZcf-nq-uy=><~]";

thread_local! {
    static ANSI: RegExp = RegExp::new(&format!("{OSC_SEQUENCE}|{CSI_SEQUENCE}"), "g");
}

fn strip_ansi(line: String) -> String {
    ANSI.with(|pattern| JsString::from(line).replace_by_pattern(pattern, "")).into()
}

#[derive(Clone, PartialEq)]
struct LogLine {
    key: usize,
    text: String,
}

#[component]
pub fn ContainerLogs() -> impl IntoView {
    let params = use_params_map();
    let logs = RwSignal::new(Vec::<LogLine>::new());
    let connected = RwSignal::new(true);
    let error = RwSignal::new(None::<String>);
    let logs_end = NodeRef::<Div>::new();

    Effect::new(move |_| {
        let id = params.with(|params| params.get("id").unwrap_or_default());
        let next_key = Cell::new(0);
        keep_until_cleanup(open_logs(id, move |event| match event {
            LogEvent::Opened => {
                connected.set(true);
                error.set(None);
                logs.set(Vec::new());
            }
            LogEvent::Lines(lines) => logs.update(|logs| {
                logs.extend(
                    lines.into_iter().map(|line| LogLine { key: next_key.replace(next_key.get() + 1), text: line }),
                );
            }),
            LogEvent::Ended => connected.set(false),
            LogEvent::Unavailable(reason) => {
                connected.set(false);
                error.set(Some(reason));
            }
        }));
    });

    Effect::new(move |_| {
        logs.track();
        request_animation_frame(move || {
            if let Some(end) = logs_end.try_get_untracked().flatten() {
                let options = ScrollIntoViewOptions::new();
                options.set_behavior(ScrollBehavior::Smooth);
                end.scroll_into_view_with_scroll_into_view_options(&options);
            }
        });
    });

    let has_logs = Memo::new(move |_| logs.with(|logs| !logs.is_empty()));

    view! {
        <div class="min-h-screen bg-slate-950 text-slate-100">
            <header class="border-b border-slate-800 bg-slate-950/80 backdrop-blur">
                <div class="max-w-7xl mx-auto px-4 py-4 flex items-center gap-4">
                    <Link to="/" attr:class="text-slate-400 hover:text-slate-100 transition-colors">
                        "← Back"
                    </Link>
                    <h1 class="text-xl font-semibold">"Container Logs"</h1>
                    <Show when=move || !connected.get()>
                        <span class="ml-auto text-sm text-amber-300">
                            {move || error.get().unwrap_or_else(|| "Disconnected".to_owned())}
                        </span>
                    </Show>
                </div>
            </header>
            <ConnectionBanner />
            <main class="max-w-7xl mx-auto px-4 py-6">
                <div class="bg-slate-900/80 border border-slate-800 rounded-xl p-4 font-mono text-sm overflow-auto shadow-[0_18px_45px_-32px_rgba(0,0,0,1)]">
                    <Show
                        when=move || has_logs.get()
                        fallback=move || {
                            view! {
                                <div class="text-slate-500 text-center py-8">
                                    {move || if connected.get() { "Waiting for logs..." } else { "No logs available" }}
                                </div>
                            }
                        }
                    >
                        <div class="space-y-1">
                            <For each=move || logs.get() key=|line| line.key let:line>
                                <div class="text-slate-300 whitespace-pre-wrap break-all">{strip_ansi(line.text)}</div>
                            </For>
                            <div node_ref=logs_end></div>
                        </div>
                    </Show>
                </div>
            </main>
        </div>
    }
}
