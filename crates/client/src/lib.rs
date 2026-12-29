mod api;
mod browser;
mod collation;
mod components;
mod config_choice;
mod container_order;
mod durations;
#[cfg(test)]
mod fixtures;
mod hooks;
mod js;
mod pages;
mod realtime;
mod recovery;
mod release_chain_text;
mod task_order;
mod task_text;

use leptos::prelude::*;
use leptos_router::components::{Route, Router, Routes};
use leptos_router::path;
use wasm_bindgen::JsCast;

#[component]
fn App() -> impl IntoView {
    realtime::provide_connection();
    view! {
        <Router>
            <Routes fallback=|| ()>
                <Route path=path!("/") view=pages::home::Home />
                <Route path=path!("/logs/:id") view=pages::container_logs::ContainerLogs />
                <Route path=path!("/config-templates") view=pages::config_templates::ConfigTemplates />
                <Route path=path!("/quick-prompts") view=pages::quick_prompts::QuickPrompts />
                <Route path=path!("/watched-repos") view=pages::watched_repos::WatchedRepos />
                <Route path=path!("/tasks") view=pages::tasks::Tasks />
                <Route path=path!("/tasks/:id") view=pages::task_view::TaskView />
                <Route path=path!("/view/:id") view=pages::container_view::ContainerView />
            </Routes>
        </Router>
    }
}

pub fn mount() {
    console_error_panic_hook::set_once();
    let root = document().get_element_by_id("root").expect("index.html has a root element");
    leptos::mount::mount_to(root.unchecked_into(), App).forget();
}
