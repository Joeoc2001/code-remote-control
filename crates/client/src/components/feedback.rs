use leptos::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlertTone {
    Neutral,
    Info,
    Success,
    Error,
}

impl AlertTone {
    fn class(self) -> &'static str {
        match self {
            AlertTone::Neutral => "",
            AlertTone::Info => "alert-info",
            AlertTone::Success => "alert-success",
            AlertTone::Error => "alert-error",
        }
    }
}

#[component]
pub fn Alert(tone: AlertTone, children: Children) -> impl IntoView {
    view! {
        <div class=format!("alert alert-soft block justify-items-stretch px-3 py-2 wrap-anywhere {}", tone.class())>{children()}</div>
    }
}

#[component]
pub fn ErrorAlert(
    #[prop(into)] error: Signal<Option<String>>,
    #[prop(optional)] role: Option<&'static str>,
    #[prop(optional)] test_id: Option<&'static str>,
) -> impl IntoView {
    move || {
        error.get().filter(|error| !error.is_empty()).map(|error| {
            view! {
                <Alert tone=AlertTone::Error attr:role=role attr:data-testid=test_id>
                    {error}
                </Alert>
            }
        })
    }
}

#[component]
pub fn ConnectionNotice(message: AnyView) -> impl IntoView {
    view! {
        <div role="status" class="alert alert-soft alert-warning shrink-0 justify-center rounded-none py-2 text-center">
            {message}
        </div>
    }
}

#[component]
pub fn EmptyState(title: &'static str, children: Children) -> impl IntoView {
    view! {
        <div class="card card-border bg-base-200 px-4 py-24 text-center">
            <p class="text-lg">{title}</p>
            <p class="mt-2 text-sm text-base-content/60">{children()}</p>
        </div>
    }
}

#[component]
pub fn Spinner() -> impl IntoView {
    view! {
        <div data-testid="spinner" class="flex justify-center py-8">
            <span class="loading loading-spinner"></span>
        </div>
    }
}
