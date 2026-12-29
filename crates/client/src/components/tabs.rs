use leptos::prelude::*;

pub fn tab_class(active: bool) -> &'static str {
    if active { "tab tab-active whitespace-nowrap" } else { "tab whitespace-nowrap" }
}

#[component]
pub fn ModeTabs<Mode>(
    modes: &'static [(Mode, &'static str)],
    #[prop(into)] current: Signal<Mode>,
    on_select: Callback<Mode>,
) -> impl IntoView
where
    Mode: Copy + PartialEq + Send + Sync + 'static,
{
    let tab = move |&(mode, label): &'static (Mode, &'static str)| {
        view! {
            <button
                type="button"
                on:click=move |_| on_select.run(mode)
                class=move || format!("{} grow", tab_class(current.get() == mode))
            >
                {label}
            </button>
        }
    };
    view! { <div class="tabs tabs-box tabs-sm">{modes.iter().map(tab).collect_view()}</div> }
}
