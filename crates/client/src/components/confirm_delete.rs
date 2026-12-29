use std::future::Future;

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api;
use crate::hooks::use_modal;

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
    use_modal(move || deleting.get_untracked(), on_close);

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
        <div
            class="fixed inset-0 z-50 flex items-center justify-center bg-slate-950/75 backdrop-blur-sm"
            on:mousedown=move |event| {
                if event.target() == event.current_target() && !deleting.get_untracked() {
                    on_close.run(());
                }
            }
        >
            <div class="bg-slate-900 border border-slate-700 rounded-2xl shadow-2xl w-full max-w-md mx-4">
                <div class="flex items-center justify-between p-5 border-b border-slate-800">
                    <h2 class="text-lg font-semibold text-slate-100">{title}</h2>
                    <button
                        on:click=move |_| on_close.run(())
                        disabled=deleting
                        class="text-slate-400 hover:text-slate-100 text-xl leading-none disabled:opacity-50"
                    >
                        "×"
                    </button>
                </div>
                <div class="p-5">
                    <p class="text-slate-300 text-sm">{message}</p>
                    {move || {
                        error
                            .get()
                            .map(|error| {
                                view! {
                                    <div class="mt-4 text-rose-300 text-sm bg-rose-900/20 border border-rose-800 rounded-lg p-3">
                                        {error}
                                    </div>
                                }
                            })
                    }}
                </div>
                <div class="flex justify-end gap-3 p-5 border-t border-slate-800">
                    <button
                        on:click=move |_| on_close.run(())
                        disabled=deleting
                        class="px-4 py-2 text-sm text-slate-400 hover:text-slate-100 transition-colors disabled:opacity-50"
                    >
                        "Cancel"
                    </button>
                    <button
                        on:click=confirm
                        disabled=deleting
                        class="px-4 py-2 bg-rose-700 hover:bg-rose-600 text-rose-50 rounded-lg text-sm font-medium transition-colors disabled:opacity-50 disabled:cursor-not-allowed"
                    >
                        {move || if deleting.get() { "Deleting..." } else { confirm_label }}
                    </button>
                </div>
            </div>
        </div>
    }
}
