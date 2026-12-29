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
            class="textarea w-full text-base sm:text-sm"
        ></textarea>
    }
}
