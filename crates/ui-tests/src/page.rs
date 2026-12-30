use std::future::Future;
use std::panic::Location;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use playwright_rs::protocol::{BoundingBox, FilterOptions, GetByRoleOptions, WaitForOptions, WaitForState};
use playwright_rs::{
    BrowserContext, Expectation, GotoOptions, Locator, Request, SelectOption, Viewport, WaitUntil, expect,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

pub use playwright_rs::protocol::AriaRole as Role;

use crate::until;

#[track_caller]
fn must<T>(attempt: impl Future<Output = playwright_rs::Result<T>>) -> impl Future<Output = T> {
    let caller = Location::caller();
    async move { attempt.await.unwrap_or_else(|err| panic!("{caller}: {err}")) }
}

pub fn viewport(width: u32, height: u32) -> playwright_rs::BrowserContextOptions {
    playwright_rs::BrowserContextOptions::builder().viewport(Viewport { width, height }).build()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Progress {
    Sent,
    Finished,
    Failed,
}

#[derive(Default)]
struct Observed {
    requests: Vec<(Progress, String, String)>,
    sockets: usize,
    errors: Vec<String>,
}

#[derive(Clone)]
pub struct Page {
    page: playwright_rs::Page,
    origin: String,
    observed: Arc<Mutex<Observed>>,
}

fn path_of(url: &str) -> &str {
    let after_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
    let path = after_scheme.find('/').map_or("/", |start| &after_scheme[start..]);
    path.split(['?', '#']).next().unwrap_or(path)
}

impl Page {
    pub(crate) async fn open(context: &BrowserContext, origin: String) -> Self {
        let page = must(context.new_page()).await;
        let observed: Arc<Mutex<Observed>> = Arc::default();
        let record = |progress: Progress| {
            let observed = observed.clone();
            move |request: Request| {
                let entry = (progress, request.method(), path_of(&request.url()).to_string());
                observed.lock().requests.push(entry);
                async { Ok(()) }
            }
        };
        must(page.on_request(record(Progress::Sent))).await;
        must(page.on_request_finished(record(Progress::Finished))).await;
        must(page.on_request_failed(record(Progress::Failed))).await;
        let sockets = observed.clone();
        must(page.on_websocket(move |_| {
            sockets.lock().sockets += 1;
            async { Ok(()) }
        }))
        .await;
        let errors = observed.clone();
        must(page.on_pageerror(move |error| {
            errors.lock().errors.push(error);
            async { Ok(()) }
        }))
        .await;
        Page { page, origin, observed }
    }

    #[track_caller]
    fn load(&self, path: &str, wait_until: WaitUntil) -> impl Future<Output = ()> {
        let url = format!("{}{path}", self.origin);
        let load = must(async move { self.page.goto(&url, GotoOptions::new().wait_until(wait_until)).await });
        async move {
            load.await;
        }
    }

    #[track_caller]
    pub fn goto(&self, path: &str) -> impl Future<Output = ()> {
        self.load(path, WaitUntil::NetworkIdle)
    }

    #[track_caller]
    pub fn goto_without_settling(&self, path: &str) -> impl Future<Output = ()> {
        self.load(path, WaitUntil::DomContentLoaded)
    }

    #[track_caller]
    pub fn settles(&self) -> impl Future<Output = ()> {
        must(self.page.wait_for_load_state(Some(WaitUntil::NetworkIdle)))
    }

    #[track_caller]
    pub fn close(&self) -> impl Future<Output = ()> {
        must(self.page.close())
    }

    pub fn url(&self) -> String {
        self.page.url()
    }

    pub fn path(&self) -> String {
        path_of(&self.url()).to_string()
    }

    pub async fn until_path(&self, path: &str) {
        until(&format!("the page to reach {path}"), || self.path() == path).await;
    }

    #[track_caller]
    pub fn eval<T: DeserializeOwned>(&self, script: &str, argument: impl Serialize) -> impl Future<Output = T> {
        must(self.page.evaluate(script, argument))
    }

    #[track_caller]
    pub fn add_init_script(&self, script: &str) -> impl Future<Output = ()> {
        must(self.page.add_init_script(script))
    }

    #[track_caller]
    pub fn resize(&self, width: u32, height: u32) -> impl Future<Output = ()> {
        must(self.page.set_viewport_size(Viewport { width, height }))
    }

    #[track_caller]
    pub fn type_text(&self, text: &str) -> impl Future<Output = ()> {
        must(async move { self.page.keyboard().type_text(text, None).await })
    }

    #[track_caller]
    pub fn press(&self, key: &str) -> impl Future<Output = ()> {
        must(async move { self.page.keyboard().press(key, None).await })
    }

    #[track_caller]
    pub fn click_at(&self, x: f64, y: f64) -> impl Future<Output = ()> {
        must(async move { self.page.mouse().click(x, y, None).await })
    }

    #[track_caller]
    pub fn tap_at(&self, x: f64, y: f64) -> impl Future<Output = ()> {
        must(async move { self.page.touchscreen().tap(x, y).await })
    }

    pub async fn refuse_connections(&self, method: &'static str, path: &str) {
        let pattern = format!("**{path}");
        let refuse = move |route: playwright_rs::Route| async move {
            if route.request().method() == method {
                route.abort(Some("connectionrefused")).await
            } else {
                route.fallback(None).await
            }
        };
        must(self.page.route(&pattern, refuse)).await;
    }

    pub async fn answer_other_sites(&self, pattern: &str) {
        let answer = |route: playwright_rs::Route| async move {
            route.fulfill(playwright_rs::FulfillOptions::builder().body_string("another site").build()).await
        };
        must(must(async { self.page.context() }).await.route(pattern, answer)).await;
    }

    pub async fn answer_dialogs(&self, accept: impl Fn(&str) -> bool + Send + Sync + 'static) {
        let accept = Arc::new(accept);
        let answer = move |dialog: playwright_rs::protocol::Dialog| {
            let accept = accept.clone();
            async move { if accept(dialog.message()) { dialog.accept(None).await } else { dialog.dismiss().await } }
        };
        must(self.page.on_dialog(answer)).await;
    }

    pub async fn set_hidden(&self, hidden: bool) {
        let script = "hidden => {
            Object.defineProperty(document, 'hidden', { configurable: true, value: hidden });
            document.dispatchEvent(new Event('visibilitychange'));
        }";
        self.eval::<()>(script, hidden).await;
    }

    pub async fn return_to(&self) {
        self.eval::<()>("() => { document.dispatchEvent(new Event('visibilitychange')); }", ()).await;
    }

    fn count(&self, progress: Progress, method: &str, path: &str) -> usize {
        let wanted = (progress, method, path);
        let observed = self.observed.lock();
        observed.requests.iter().filter(|(progress, method, path)| (*progress, &**method, &**path) == wanted).count()
    }

    pub fn sent(&self, method: &str, path: &str) -> usize {
        self.count(Progress::Sent, method, path)
    }

    pub fn finished(&self, method: &str, path: &str) -> usize {
        self.count(Progress::Finished, method, path)
    }

    pub fn failed(&self, method: &str, path: &str) -> usize {
        self.count(Progress::Failed, method, path)
    }

    pub fn sent_paths_containing(&self, part: &str) -> Vec<String> {
        let observed = self.observed.lock();
        let sent = observed.requests.iter().filter(|(progress, ..)| *progress == Progress::Sent);
        sent.map(|(_, _, path)| path.clone()).filter(|path| path.contains(part)).collect()
    }

    pub async fn finishing(&self, method: &str, path: &str, action: impl Future<Output = ()>) {
        let before = self.finished(method, path);
        action.await;
        until(&format!("{method} {path} to finish"), || self.finished(method, path) > before).await;
    }

    pub fn sockets_opened(&self) -> usize {
        self.observed.lock().sockets
    }

    pub fn errors(&self) -> Vec<String> {
        self.observed.lock().errors.clone()
    }

    pub async fn expect_popup(&self, action: impl Future<Output = ()>) -> playwright_rs::Page {
        let popup = must(self.page.expect_popup(None)).await;
        action.await;
        must(popup.wait()).await
    }

    pub async fn expect_reload(&self, action: impl Future<Output = ()>) {
        self.eval::<()>("() => { window.beforeReload = true; }", ()).await;
        action.await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        while !matches!(
            self.page
                .evaluate("() => window.beforeReload === undefined && document.readyState === 'complete'", ())
                .await,
            Ok(true)
        ) {
            assert!(tokio::time::Instant::now() < deadline, "timed out waiting for the page to reload");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

pub trait Find {
    fn css(&self, selector: &str) -> Element;

    fn by_role(&self, role: Role, options: Option<GetByRoleOptions>) -> Element;

    fn text(&self, text: &str) -> Element;

    fn exact_text(&self, text: &str) -> Element;

    fn label(&self, label: &str) -> Element;

    fn placeholder(&self, placeholder: &str) -> Element;

    fn test_id(&self, id: &str) -> Element;

    fn text_matching(&self, pattern: &str) -> Element {
        self.css(&format!("text=/{pattern}/"))
    }

    fn all(&self, role: Role) -> Element {
        self.by_role(role, None)
    }

    fn role(&self, role: Role, name: &str) -> Element {
        self.by_role(role, Some(GetByRoleOptions::default().name(name)))
    }

    fn exact_role(&self, role: Role, name: &str) -> Element {
        self.by_role(role, Some(GetByRoleOptions::default().name(name).exact(true)))
    }

    fn button(&self, name: &str) -> Element {
        self.role(Role::Button, name)
    }

    fn exact_button(&self, name: &str) -> Element {
        self.exact_role(Role::Button, name)
    }

    fn link(&self, name: &str) -> Element {
        self.role(Role::Link, name)
    }

    fn combobox(&self, name: &str) -> Element {
        self.role(Role::Combobox, name)
    }

    fn heading(&self, name: &str) -> Element {
        self.role(Role::Heading, name)
    }

    fn region(&self, name: &str) -> Element {
        self.role(Role::Region, name)
    }

    fn article(&self, name: &str) -> Element {
        self.exact_role(Role::Article, name)
    }

    fn radio(&self, name: &str) -> Element {
        self.role(Role::Radio, name)
    }

    fn checkbox(&self, name: &str) -> Element {
        self.role(Role::Checkbox, name)
    }
}

macro_rules! find_in {
    ($type:ty, $field:tt) => {
        impl Find for $type {
            fn css(&self, selector: &str) -> Element {
                Element(self.$field.locator(selector))
            }

            fn by_role(&self, role: Role, options: Option<GetByRoleOptions>) -> Element {
                Element(self.$field.get_by_role(role, options))
            }

            fn text(&self, text: &str) -> Element {
                Element(self.$field.get_by_text(text, false))
            }

            fn exact_text(&self, text: &str) -> Element {
                Element(self.$field.get_by_text(text, true))
            }

            fn label(&self, label: &str) -> Element {
                Element(self.$field.get_by_label(label, false))
            }

            fn placeholder(&self, placeholder: &str) -> Element {
                Element(self.$field.get_by_placeholder(placeholder, false))
            }

            fn test_id(&self, id: &str) -> Element {
                Element(self.$field.get_by_test_id(id))
            }
        }
    };
}

#[derive(Clone)]
pub struct Element(Locator);

find_in!(Page, page);
find_in!(Element, 0);

impl Element {
    pub fn first(&self) -> Element {
        Element(self.0.first())
    }

    pub fn last(&self) -> Element {
        Element(self.0.last())
    }

    pub fn nth(&self, index: i32) -> Element {
        Element(self.0.nth(index))
    }

    pub fn with_text(&self, text: &str) -> Element {
        Element(self.0.filter(FilterOptions::default().has_text(text)))
    }

    pub fn containing(&self, inner: Element) -> Element {
        Element(self.0.filter(FilterOptions::default().has(inner.0)))
    }

    #[track_caller]
    fn reaches(&self, state: WaitForState, limit: Duration) -> impl Future<Output = ()> {
        let options = WaitForOptions::builder().state(state).timeout(limit.as_millis() as f64).build();
        must(self.0.wait_for(options))
    }

    #[track_caller]
    pub fn appears(&self) -> impl Future<Output = ()> {
        self.reaches(WaitForState::Visible, Duration::from_secs(15))
    }

    #[track_caller]
    pub fn is_attached(&self) -> impl Future<Output = ()> {
        self.reaches(WaitForState::Attached, Duration::from_secs(15))
    }

    #[track_caller]
    pub fn disappears(&self) -> impl Future<Output = ()> {
        self.reaches(WaitForState::Detached, Duration::from_secs(15))
    }

    #[track_caller]
    pub fn click(&self) -> impl Future<Output = ()> {
        must(self.0.click(None))
    }

    #[track_caller]
    pub fn hover(&self) -> impl Future<Output = ()> {
        must(self.0.hover(None))
    }

    #[track_caller]
    pub fn fill(&self, text: &str) -> impl Future<Output = ()> {
        must(self.0.fill(text, None))
    }

    #[track_caller]
    pub fn type_text(&self, text: &str) -> impl Future<Output = ()> {
        must(self.0.press_sequentially(text, None))
    }

    #[track_caller]
    pub fn check(&self) -> impl Future<Output = ()> {
        must(self.0.check(None))
    }

    #[track_caller]
    pub fn uncheck(&self) -> impl Future<Output = ()> {
        must(self.0.uncheck(None))
    }

    #[track_caller]
    fn choose(&self, option: SelectOption) -> impl Future<Output = ()> {
        let choose = must(self.0.select_option(option, None));
        async move {
            choose.await;
        }
    }

    #[track_caller]
    pub fn select(&self, value: &str) -> impl Future<Output = ()> {
        self.choose(SelectOption::Value(value.to_string()))
    }

    #[track_caller]
    pub fn select_label(&self, label: &str) -> impl Future<Output = ()> {
        self.choose(SelectOption::Label(label.to_string()))
    }

    #[track_caller]
    pub fn count(&self) -> impl Future<Output = usize> {
        must(self.0.count())
    }

    #[track_caller]
    pub fn content(&self) -> impl Future<Output = String> {
        let content = must(self.0.text_content());
        async move { content.await.unwrap_or_default() }
    }

    #[track_caller]
    pub fn inner_text(&self) -> impl Future<Output = String> {
        must(self.0.inner_text())
    }

    #[track_caller]
    pub fn contents(&self) -> impl Future<Output = Vec<String>> {
        let contents = must(self.0.all_text_contents());
        async move { contents.await.iter().map(|content| content.trim().to_string()).collect() }
    }

    pub async fn come_to_read(&self, expected: &[&str]) {
        let limit = Duration::from_secs(10);
        let mut contents = self.contents().await;
        let started = tokio::time::Instant::now();
        while contents != expected && started.elapsed() < limit {
            tokio::time::sleep(Duration::from_millis(20)).await;
            contents = self.contents().await;
        }
        assert_eq!(contents, expected);
    }

    fn eventually(&self) -> Expectation {
        expect(self.0.clone()).with_timeout(Duration::from_secs(10))
    }

    #[track_caller]
    pub fn comes_to_have(&self, attribute: &str, value: &str) -> impl Future<Output = ()> {
        must(self.eventually().to_have_attribute(attribute, value))
    }

    #[track_caller]
    pub fn comes_to_count(&self, count: usize) -> impl Future<Output = ()> {
        must(self.eventually().to_have_count(count))
    }

    #[track_caller]
    pub fn becomes_checked(&self) -> impl Future<Output = ()> {
        must(self.eventually().to_be_checked())
    }

    #[track_caller]
    pub fn becomes_unchecked(&self) -> impl Future<Output = ()> {
        must(self.eventually().to_be_unchecked())
    }

    #[track_caller]
    pub fn attribute(&self, name: &str) -> impl Future<Output = Option<String>> {
        must(self.0.get_attribute(name))
    }

    #[track_caller]
    pub fn attributes(&self, name: &str) -> impl Future<Output = Vec<Option<String>>> {
        must(self.0.evaluate_all("(nodes, name) => nodes.map(node => node.getAttribute(name))", name.to_string()))
    }

    #[track_caller]
    pub fn value(&self) -> impl Future<Output = String> {
        must(self.0.input_value(None))
    }

    #[track_caller]
    pub fn is_visible(&self) -> impl Future<Output = bool> {
        must(self.0.is_visible())
    }

    #[track_caller]
    pub fn is_checked(&self) -> impl Future<Output = bool> {
        must(self.0.is_checked())
    }

    #[track_caller]
    pub fn is_disabled(&self) -> impl Future<Output = bool> {
        must(self.0.is_disabled())
    }

    #[track_caller]
    pub fn is_focused(&self) -> impl Future<Output = bool> {
        must(self.0.is_focused())
    }

    #[track_caller]
    pub fn bounds(&self) -> impl Future<Output = BoundingBox> {
        let caller = Location::caller();
        let bounds = must(self.0.bounding_box());
        async move { bounds.await.unwrap_or_else(|| panic!("{caller}: the element is not visible")) }
    }

    #[track_caller]
    pub fn eval<T: DeserializeOwned>(&self, script: &str) -> impl Future<Output = T> {
        must(self.0.evaluate(script, ()))
    }

    #[track_caller]
    pub fn eval_all<T: DeserializeOwned>(&self, script: &str) -> impl Future<Output = T> {
        must(self.0.evaluate_all(script, ()))
    }

    #[track_caller]
    pub fn style(&self, property: &str) -> impl Future<Output = String> {
        must(self.0.evaluate("(node, property) => getComputedStyle(node)[property]", property.to_string()))
    }
}
