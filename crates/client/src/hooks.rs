use std::collections::HashMap;
use std::future::Future;

use crc_protocol::ManagedContainer;
use futures::future::join_all;
use gloo_events::EventListener;
use gloo_timers::callback::{Interval, Timeout};
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::hooks::use_location;
use wasm_bindgen::JsCast;
use web_sys::{HtmlElement, KeyboardEvent};

use crate::api;
use crate::browser::{keep_until_cleanup, scroll_to_centre};
use crate::realtime::{ConnectionState, connection_state, on_connection_state_change};

const DOWN_INDICATION_DELAY_MS: u32 = 2000;

pub fn use_connection_state() -> Memo<ConnectionState> {
    let current = RwSignal::new(connection_state());
    let indicates_down = RwSignal::new(false);
    keep_until_cleanup(on_connection_state_change(move || current.set(connection_state())));
    let state = Memo::new(move |_| current.get());

    Effect::new(move |_| {
        indicates_down.set(false);
        if state.get() == ConnectionState::Disconnected {
            keep_until_cleanup(Timeout::new(DOWN_INDICATION_DELAY_MS, move || indicates_down.set(true)));
        }
    });

    Memo::new(move |_| match state.get() {
        ConnectionState::Disconnected if !indicates_down.get() => ConnectionState::Connected,
        state => state,
    })
}

pub fn use_modal(busy: impl Fn() -> bool + 'static, on_close: Callback<()>) {
    let set_overflow = |value: &str| {
        let body = document().body().expect("the document has a body");
        body.unchecked_ref::<HtmlElement>()
            .style()
            .set_property("overflow", value)
            .expect("overflow is a writable style property");
    };
    set_overflow("hidden");
    on_cleanup(move || set_overflow(""));
    keep_until_cleanup(EventListener::new(&document(), "keydown", move |event| {
        let escape = event.dyn_ref::<KeyboardEvent>().is_some_and(|event| event.key() == "Escape");
        if escape && !busy() {
            on_close.run(());
        }
    }));
}

pub fn use_highlighted_id(loading: RwSignal<bool>) -> Memo<Option<String>> {
    let hash = use_location().hash;
    let highlighted = Memo::new(move |_| {
        let hash = hash.get();
        let id = hash.strip_prefix('#').filter(|id| !id.is_empty())?;
        Some(String::from(js_sys::decode_uri_component(id).expect("links to a row encode its id")))
    });
    Effect::new(move |_| {
        if let Some(id) = highlighted.get().filter(|_| !loading.get()) {
            scroll_to_centre(&id);
        }
    });
    highlighted
}

pub fn every(interval_ms: u32, action: impl Fn() + 'static) {
    keep_until_cleanup(Interval::new(interval_ms, action));
}

pub fn every_while_visible(interval_ms: u32, action: impl Fn() + 'static) {
    every(interval_ms, move || {
        if !document().hidden() {
            action();
        }
    });
}

pub struct Polled<T: Send + Sync + 'static> {
    data: RwSignal<HashMap<String, T>>,
    pub refresh: Callback<Vec<ManagedContainer>>,
}

impl<T: Send + Sync + 'static> Clone for Polled<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: Send + Sync + 'static> Copy for Polled<T> {}

impl<T: Clone + PartialEq + Send + Sync + 'static> Polled<T> {
    pub fn get(&self, id: &str) -> Option<T> {
        self.data.with(|data| data.get(id).cloned())
    }

    pub fn with<R>(&self, read: impl FnOnce(&HashMap<String, T>) -> R) -> R {
        self.data.with(read)
    }
}

pub fn use_polled_container_data<T, F>(
    containers: Signal<Vec<ManagedContainer>>,
    fetcher: impl Fn(String) -> F + Copy + Send + Sync + 'static,
    interval_ms: u32,
) -> Polled<T>
where
    T: Clone + PartialEq + Send + Sync + 'static,
    F: Future<Output = api::Result<Option<T>>> + 'static,
{
    let data = RwSignal::new(HashMap::new());
    let refresh = Callback::new(move |to_refresh: Vec<ManagedContainer>| {
        spawn_local(async move {
            let ids: Vec<String> = to_refresh
                .into_iter()
                .filter(|container| container.status == "running")
                .map(|container| container.id)
                .collect();
            let fetched = join_all(ids.into_iter().map(|id| async move { (id.clone(), fetcher(id).await) })).await;
            data.update(|data| {
                for (id, result) in fetched {
                    match result {
                        Ok(Some(value)) => data.insert(id, value),
                        Ok(None) | Err(_) => data.remove(&id),
                    };
                }
            });
        });
    });

    Effect::new(move |_| {
        containers.with(|containers| {
            let running = |id: &String| containers.iter().any(|c| c.id == *id && c.status == "running");
            if data.with_untracked(|data| data.keys().any(|id| !running(id))) {
                data.update(|data| data.retain(|id, _| running(id)));
            }
        });
    });

    let refresh_all = move || {
        let containers = containers.get_untracked();
        if !containers.is_empty() {
            refresh.run(containers);
        }
    };
    every_while_visible(interval_ms, refresh_all);
    keep_until_cleanup(EventListener::new(&document(), "visibilitychange", move |_| {
        if !document().hidden() {
            refresh_all();
        }
    }));
    Polled { data, refresh }
}

pub fn item_by_key<T: Clone + PartialEq + Send + Sync + 'static>(
    find: impl Fn() -> Option<T> + Send + Sync + 'static,
) -> Memo<T> {
    Memo::new(move |previous: Option<&T>| {
        find().or_else(|| previous.cloned()).expect("a row is created from an item that is in the list")
    })
}

#[derive(Clone, Copy)]
pub struct Submission {
    pub busy: RwSignal<bool>,
    pub error: RwSignal<Option<String>>,
}

impl Submission {
    pub fn new() -> Self {
        Submission { busy: RwSignal::new(false), error: RwSignal::new(None) }
    }

    pub fn run(self, action: impl Future<Output = api::Result<()>> + 'static) {
        self.busy.set(true);
        self.error.set(None);
        spawn_local(async move {
            if let Err(failure) = action.await {
                self.error.set(Some(failure.message));
            }
            self.busy.set(false);
        });
    }
}

pub fn upsert_by_id<T>(items: &mut Vec<T>, item: T, id: impl Fn(&T) -> &str) {
    match items.iter_mut().find(|candidate| id(candidate) == id(&item)) {
        Some(existing) => *existing = item,
        None => items.push(item),
    }
}
