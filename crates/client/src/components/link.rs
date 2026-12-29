use leptos::ev::MouseEvent;
use leptos::prelude::*;
use leptos_router::NavigateOptions;
use leptos_router::hooks::use_navigate;

pub fn use_go_to() -> impl Fn(&str) + Clone {
    let navigate = use_navigate();
    move |path: &str| navigate(path, NavigateOptions { scroll: false, ..NavigateOptions::default() })
}

#[component]
pub fn Link(#[prop(into)] to: Signal<String>, children: Children) -> impl IntoView {
    let go_to = use_go_to();
    let follow = move |event: MouseEvent| {
        event.stop_propagation();
        let opens_elsewhere = event.ctrl_key() || event.meta_key() || event.shift_key() || event.alt_key();
        if event.button() == 0 && !opens_elsewhere {
            event.prevent_default();
            go_to(&to.get_untracked());
        }
    };
    view! {
        <a href=to on:click=follow>
            {children()}
        </a>
    }
}
