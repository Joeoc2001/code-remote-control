use leptos::prelude::*;

#[component]
pub fn PickList(children: Children) -> impl IntoView {
    view! {
        <div class="max-h-48 overflow-y-auto rounded-box border border-base-content/20 divide-y divide-base-content/10">
            {children()}
        </div>
    }
}

#[component]
pub fn CheckRow(
    #[prop(into)] label: Signal<String>,
    #[prop(into)] checked: Signal<bool>,
    on_change: Callback<bool>,
) -> impl IntoView {
    view! {
        <label class="flex cursor-pointer items-start gap-2 px-3 py-2 text-sm hover:bg-base-200">
            <input
                type="checkbox"
                prop:checked=checked
                on:change:target=move |event| on_change.run(event.target().checked())
                class="checkbox checkbox-primary checkbox-xs mt-0.5"
            />
            <span class="min-w-0 break-words">{label}</span>
        </label>
    }
}

#[component]
pub fn SelectAll(#[prop(into)] summary: Signal<String>, on_select: Callback<bool>) -> impl IntoView {
    view! {
        <div class="flex items-center justify-between">
            <span class="text-xs text-base-content/60">{summary}</span>
            <div class="flex gap-2">
                <button type="button" on:click=move |_| on_select.run(true) class="btn btn-ghost btn-xs">
                    "Select all"
                </button>
                <button type="button" on:click=move |_| on_select.run(false) class="btn btn-ghost btn-xs">
                    "Deselect all"
                </button>
            </div>
        </div>
    }
}
