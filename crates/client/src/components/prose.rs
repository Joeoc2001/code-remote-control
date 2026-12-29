use leptos::attr::custom::custom_attribute;
use leptos::prelude::*;

#[component]
pub fn ProseTextArea(value: RwSignal<String>, placeholder: &'static str, rows: u32) -> impl IntoView {
    view! {
        <textarea
            {..custom_attribute("autocorrect", "on")}
            prop:value=value
            on:input:target=move |event| value.set(event.target().value())
            placeholder=placeholder
            rows=rows
            autocapitalize="sentences"
            spellcheck="true"
            autocomplete="on"
            inputmode="text"
            enterkeyhint="enter"
            class="w-full bg-slate-800 border border-slate-700 text-slate-100 rounded-lg px-3 py-2 text-base sm:text-sm resize-y"
        ></textarea>
    }
}
