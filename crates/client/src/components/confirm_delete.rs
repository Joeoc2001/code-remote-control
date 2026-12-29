use std::future::Future;

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api;
use crate::components::feedback::ErrorAlert;
use crate::components::modal::Modal;

#[component]
pub fn ConfirmDeleteModal<F, Fut>(
    title: &'static str,
    #[prop(into)] message: String,
    confirm_label: &'static str,
    on_confirm: F,
    on_close: Callback<()>,
    on_deleted: Callback<()>,
) -> impl IntoView
where
    F: Fn() -> Fut + Send + 'static,
    Fut: Future<Output = api::Result<()>> + 'static,
{
    let deleting = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);

    let confirm = move |_| {
        deleting.set(true);
        error.set(None);
        let confirmed = on_confirm();
        spawn_local(async move {
            match confirmed.await {
                Ok(()) => {
                    on_deleted.try_run(());
                }
                Err(failure) => {
                    error.set(Some(failure.message));
                    deleting.set(false);
                }
            }
        });
    };

    view! {
        <Modal title=title busy=deleting close_disabled=deleting on_close=on_close>
            <div class="space-y-4">
                <p class="text-sm">{message}</p>
                <ErrorAlert error=error />
            </div>
            <div class="modal-action">
                <button on:click=move |_| on_close.run(()) disabled=deleting class="btn btn-ghost btn-sm">
                    "Cancel"
                </button>
                <button on:click=confirm disabled=deleting class="btn btn-error btn-sm">
                    {move || if deleting.get() { "Deleting..." } else { confirm_label }}
                </button>
            </div>
        </Modal>
    }
}
