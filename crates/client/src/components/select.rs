use leptos::prelude::*;

#[component]
pub fn SelectOption(
    #[prop(into)] value: String,
    #[prop(into)] label: String,
    #[prop(into)] current: Signal<String>,
) -> impl IntoView {
    let selected = {
        let value = value.clone();
        move || current.with(|current| *current == value)
    };
    view! {
        <option value=value prop:selected=selected>
            {label}
        </option>
    }
}
