use std::ops::Deref;
use std::panic::{AssertUnwindSafe, resume_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use axum::Router;
use crc_protocol::{AppEvent, ConfigTemplate, TaskPhase};
use crc_server::static_files::client_files;
use futures_util::FutureExt;
use parking_lot::Mutex;
use playwright_rs::BrowserContextOptions;
use serde_json::{Value, json};

use crate::browser::{browser, run};
use crate::fixtures::{CREATED_AT, all_steps, make_task};
use crate::page::Page;
use crate::stub::{Connection, NoStreams, Streams, Stub, StubOptions};

static CLIENT: LazyLock<Router> = LazyLock::new(|| {
    let dist = std::env::var_os("CRC_CLIENT_DIST")
        .map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../client/dist"), PathBuf::from);
    client_files(&dist).unwrap_or_else(|err| {
        panic!("{err:#}: run 'docker/client-build.sh build crates/client/dist' or set CRC_CLIENT_DIST")
    })
});

pub fn built_in_templates(names: &[&str]) -> Vec<ConfigTemplate> {
    names
        .iter()
        .map(|name| ConfigTemplate {
            id: format!("builtin:{name}"),
            name: name.to_string(),
            config_by_step: all_steps(name),
            built_in: true,
        })
        .collect()
}

pub struct App {
    stub: Stub,
    contexts: Mutex<Vec<playwright_rs::BrowserContext>>,
}

impl Deref for App {
    type Target = Stub;

    fn deref(&self) -> &Stub {
        &self.stub
    }
}

pub fn with_app<Path: Into<String>>(stubs: impl IntoIterator<Item = (Path, Value)>, test: impl AsyncFnOnce(&App)) {
    with_app_streaming(stubs, Arc::new(NoStreams), test);
}

pub fn with_app_streaming<Path: Into<String>>(
    stubs: impl IntoIterator<Item = (Path, Value)>,
    streams: Arc<dyn Streams>,
    test: impl AsyncFnOnce(&App),
) {
    run(async {
        let options = StubOptions { client: Some(CLIENT.clone()), streams, ..StubOptions::default() };
        let app = App { stub: Stub::start(options).await, contexts: Mutex::default() };
        app.stub_defaults();
        for (path, response) in stubs {
            app.stub(path.into(), response);
        }
        let outcome = AssertUnwindSafe(test(&app)).catch_unwind().await;
        if outcome.is_ok() {
            app.check().await;
        }
        let contexts = std::mem::take(&mut *app.contexts.lock());
        for context in contexts {
            context.close().await.expect("the browser context closes");
        }
        if let Err(panic) = outcome {
            resume_unwind(panic);
        }
    });
}

impl App {
    fn stub_defaults(&self) {
        for (path, response) in [
            ("/api/containers", json!([])),
            ("/api/containers/statuses", json!({})),
            ("/api/tasks", json!([])),
            ("/api/quick-prompts", json!([])),
            ("/api/watched-repos", json!([])),
            ("/api/tasks/task-1", json!(make_task("task-1", TaskPhase::Paused, CREATED_AT))),
            ("/api/configs", json!({ "configurations": [{ "name": "default", "agent": "claude" }] })),
            ("/api/build-info", json!({ "buildId": "0000000" })),
            ("/api/github/repos", json!({ "repos": [] })),
            ("/api/gitlab/repos", json!({ "repos": [], "configured": false })),
        ] {
            self.stub(path.to_string(), response);
        }
    }

    fn stub(&self, path: String, response: Value) {
        if path == "/api/configs" {
            let configurations = response["configurations"].as_array().expect("configurations are a list");
            let names: Vec<&str> =
                configurations.iter().map(|config| config["name"].as_str().expect("a configuration name")).collect();
            self.stub.respond("/api/config-templates", built_in_templates(&names));
        }
        self.stub.respond(path, response);
    }

    pub fn send(&self, event: AppEvent) {
        assert!(
            self.count(Connection::Connected) > self.count(Connection::Disconnected),
            "no client is connected to receive {event:?}"
        );
        self.stub.send(event);
    }

    pub fn connects(&self) -> usize {
        self.count(Connection::Connected)
    }

    pub async fn page(&self) -> Page {
        self.page_with(BrowserContextOptions::builder().build()).await
    }

    pub async fn page_with(&self, options: BrowserContextOptions) -> Page {
        let context =
            browser().await.new_context_with_options(options).await.unwrap_or_else(|err| panic!("new context: {err}"));
        self.contexts.lock().push(context.clone());
        Page::open(&context, self.origin()).await
    }

    pub async fn open(&self, path: &str) -> Page {
        let page = self.page().await;
        page.goto(path).await;
        page
    }

    pub async fn open_with(&self, options: BrowserContextOptions, path: &str) -> Page {
        let page = self.page_with(options).await;
        page.goto(path).await;
        page
    }
}
