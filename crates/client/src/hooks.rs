use std::collections::{HashMap, HashSet};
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
use crate::realtime::{ConnectionState, watch_connection_state};

const DOWN_INDICATION_DELAY_MS: u32 = 2000;
const STALE_RETRY_MS: u32 = 5000;

pub fn use_connection_state() -> Memo<ConnectionState> {
    let current = RwSignal::new(ConnectionState::Disconnected);
    let indicates_down = RwSignal::new(false);
    keep_until_cleanup(watch_connection_state(move |state| current.set(state)));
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

#[derive(Clone, Debug, PartialEq)]
pub enum LoadState {
    Loading,
    Failed(&'static str),
    Loaded,
}

#[derive(Clone, Copy)]
pub struct PageLoad {
    pub load: Callback<()>,
    failure: &'static str,
    loaded: RwSignal<bool>,
    failed: RwSignal<bool>,
    started: StoredValue<u32>,
    applied: StoredValue<u32>,
}

impl PageLoad {
    pub fn state(&self) -> LoadState {
        match (self.loaded.get(), self.failed.get()) {
            (true, _) => LoadState::Loaded,
            (false, true) => LoadState::Failed(self.failure),
            (false, false) => LoadState::Loading,
        }
    }

    pub fn is_stale(&self) -> bool {
        self.loaded.get() && self.failed.get()
    }

    pub fn restart(&self) {
        self.applied.set_value(self.started.get_value());
        self.loaded.set(false);
        self.failed.set(false);
        self.load.run(());
    }
}

pub fn use_page_load<T, F>(
    failure: &'static str,
    fetch: impl Fn() -> F + Send + Sync + 'static,
    apply: impl Fn(T) + Copy + Send + Sync + 'static,
) -> PageLoad
where
    T: 'static,
    F: Future<Output = api::Result<T>> + 'static,
{
    let loaded = RwSignal::new(false);
    let failed = RwSignal::new(false);
    let started = StoredValue::new(0);
    let applied = StoredValue::new(0);
    let load = Callback::new(move |()| {
        let attempt = started.get_value() + 1;
        started.set_value(attempt);
        let fetching = fetch();
        spawn_local(async move {
            let result = fetching.await;
            if applied.try_get_value().is_none_or(|applied| applied >= attempt) {
                return;
            }
            match result {
                Ok(fetched) => {
                    applied.set_value(attempt);
                    apply(fetched);
                    failed.set(false);
                    loaded.set(true);
                }
                Err(error) => {
                    leptos::logging::error!("{failure}: {error}");
                    if started.get_value() == attempt {
                        failed.set(true);
                    }
                }
            }
        });
    });
    let page = PageLoad { load, failure, loaded, failed, started, applied };
    Effect::new(move |_| {
        if page.is_stale() {
            keep_until_cleanup(Timeout::new(STALE_RETRY_MS, move || load.run(())));
        }
    });
    page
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

pub fn use_highlighted_id(page: PageLoad) -> Memo<Option<String>> {
    let hash = use_location().hash;
    let highlighted = Memo::new(move |_| {
        let hash = hash.get();
        let id = hash.strip_prefix('#').filter(|id| !id.is_empty())?;
        Some(String::from(js_sys::decode_uri_component(id).expect("links to a row encode its id")))
    });
    Effect::new(move |_| {
        if let Some(id) = highlighted.get().filter(|_| page.state() == LoadState::Loaded) {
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
    pub poll: Callback<Vec<ManagedContainer>>,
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
    let pending = StoredValue::new(HashSet::<String>::new());
    let refresh = Callback::new(move |to_refresh: Vec<ManagedContainer>| {
        spawn_local(async move {
            let ids: Vec<String> = to_refresh
                .into_iter()
                .filter(|container| container.status == "running")
                .map(|container| container.id)
                .collect();
            pending.try_update_value(|pending| pending.extend(ids.iter().cloned()));
            let fetched = join_all(ids.into_iter().map(|id| async move {
                let result = fetcher(id.clone()).await;
                pending.try_update_value(|pending| pending.remove(&id));
                (id, result)
            }))
            .await;
            data.update(|data| {
                for (id, result) in fetched {
                    match result {
                        Ok(Some(value)) => data.insert(id, value),
                        Err(error) if error.unanswered => continue,
                        Ok(None) | Err(_) => data.remove(&id),
                    };
                }
            });
        });
    });

    let poll = Callback::new(move |to_poll: Vec<ManagedContainer>| {
        let idle =
            pending.with_value(|pending| to_poll.into_iter().filter(|c| !pending.contains(&c.id)).collect::<Vec<_>>());
        if !idle.is_empty() {
            refresh.run(idle);
        }
    });

    Effect::new(move |_| {
        containers.with(|containers| {
            let running = |id: &String| containers.iter().any(|c| c.id == *id && c.status == "running");
            if data.with_untracked(|data| data.keys().any(|id| !running(id))) {
                data.update(|data| data.retain(|id, _| running(id)));
            }
        });
    });

    let poll_all = move || poll.run(containers.get_untracked());
    every_while_visible(interval_ms, poll_all);
    keep_until_cleanup(EventListener::new(&document(), "visibilitychange", move |_| {
        if !document().hidden() {
            poll_all();
        }
    }));
    Polled { data, refresh, poll }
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
