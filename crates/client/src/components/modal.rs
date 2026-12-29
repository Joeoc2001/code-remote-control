use leptos::prelude::*;

use crate::hooks::use_modal;

#[component]
pub fn Modal(
    title: &'static str,
    #[prop(optional)] description: Option<&'static str>,
    #[prop(optional)] wide: bool,
    #[prop(into)] busy: Signal<bool>,
    #[prop(optional, into)] close_disabled: Signal<bool>,
    on_close: Callback<()>,
    children: Children,
) -> impl IntoView {
    use_modal(move || busy.get_untracked(), on_close);
    let width = if wide { "max-w-2xl" } else { "max-w-md" };
    view! {
        <div
            class="modal modal-open"
            role="dialog"
            aria-modal="true"
            aria-label=title
            on:mousedown=move |event| {
                if event.target() == event.current_target() && !busy.get_untracked() {
                    on_close.run(());
                }
            }
        >
            <div class=format!("modal-box max-h-[90vh] {width}")>
                <div class="mb-4 flex items-start justify-between gap-3">
                    <div>
                        <h2 class="text-lg font-semibold">{title}</h2>
                        {description
                            .map(|description| view! { <p class="text-xs text-base-content/60">{description}</p> })}
                    </div>
                    <button
                        on:click=move |_| on_close.run(())
                        disabled=close_disabled
                        class="btn btn-ghost btn-sm btn-square text-xl"
                    >
                        "×"
                    </button>
                </div>
                {children()}
            </div>
        </div>
    }
}
