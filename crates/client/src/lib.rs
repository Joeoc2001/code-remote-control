mod collation;
mod config_choice;
mod container_order;
#[cfg(test)]
mod fixtures;
mod release_chain_text;
mod task_order;
mod task_text;

use leptos::prelude::*;

pub fn mount() {
    console_error_panic_hook::set_once();
    leptos::mount::mount_to_body(|| view! { <p>"hi"</p> });
}
