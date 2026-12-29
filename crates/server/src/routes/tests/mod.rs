use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use crc_protocol::{ConfigByStep, PartialConfigByStep, RepoReviewRequest, RepoWorkItem, Task, TaskStep};
use http::{HeaderMap, Request, StatusCode, header};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::app::App;
use crate::tasks::config_templates::ConfigTemplateStore;
use crate::testing::fakes::Harness;
use crate::testing::fixtures;

mod attach;
mod config_templates;
mod containers;
mod forges;
mod quick_prompts;
mod release_candidates;
mod requests;
mod tasks;
mod watched_repos;

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    text: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.text).unwrap_or_else(|err| panic!("{err}: {:?}", self.text))
    }

    fn task(&self) -> Task {
        serde_json::from_value(self.json()).unwrap()
    }

    fn error(&self) -> String {
        self.json()["error"].as_str().unwrap().to_string()
    }

    #[track_caller]
    fn assert(&self, status: u16, body: Value) {
        assert_eq!((self.status.as_u16(), self.json()), (status, body));
    }

    #[track_caller]
    fn assert_error(&self, status: u16, error: &str) {
        self.assert(status, json!({ "error": error }));
    }

    #[track_caller]
    fn assert_no_content(&self) {
        assert_eq!((self.status, self.text.as_str()), (StatusCode::NO_CONTENT, ""));
    }
}

struct Api {
    harness: Harness,
    app: Arc<App>,
    router: Router,
}

impl Api {
    fn new(tasks: impl IntoIterator<Item = Task>) -> Self {
        let harness = Harness::new(tasks).with(|world| {
            let mut big = world.config_file.configurations[0].clone();
            big.name = "big".into();
            world.config_file.configurations.push(big);
        });
        let app = Arc::new(App {
            deps: harness.deps.clone(),
            templates: ConfigTemplateStore::open(harness.state_dir.path()).unwrap(),
            host: harness.world.clone(),
            build_id: "build-7".into(),
        });
        let router = super::router(app.clone());
        Api { harness, app, router }
    }

    async fn request(&self, request: Request<Body>) -> Reply {
        let response = self.router.clone().oneshot(request).await.unwrap();
        let (parts, body) = response.into_parts();
        let bytes = to_bytes(body, usize::MAX).await.unwrap();
        Reply { status: parts.status, headers: parts.headers, text: String::from_utf8(bytes.to_vec()).unwrap() }
    }

    async fn send(&self, method: &str, path: &str, body: Value) -> Reply {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        self.request(request).await
    }

    async fn bare(&self, method: &str, path: &str) -> Reply {
        self.request(Request::builder().method(method).uri(path).body(Body::empty()).unwrap()).await
    }

    async fn get(&self, path: &str) -> Reply {
        self.bare("GET", path).await
    }

    async fn delete(&self, path: &str) -> Reply {
        self.bare("DELETE", path).await
    }

    async fn post(&self, path: &str, body: Value) -> Reply {
        self.send("POST", path, body).await
    }

    async fn patch(&self, path: &str, body: Value) -> Reply {
        self.send("PATCH", path, body).await
    }

    async fn patch_task(&self, id: &str, body: Value) -> Reply {
        self.patch(&format!("/api/tasks/{id}"), body).await
    }

    fn task_ids(&self) -> Vec<String> {
        self.harness.deps.store.list().into_iter().map(|task| task.id).collect()
    }
}

fn all_steps(config_name: &str, overrides: &[(TaskStep, &str)]) -> ConfigByStep {
    let overrides: PartialConfigByStep = overrides.iter().map(|(step, name)| (*step, name.to_string())).collect();
    ConfigByStep::from_fn(|step| overrides.get(&step).cloned().unwrap_or_else(|| config_name.into()))
}

fn merged(mut base: Value, fields: Value) -> Value {
    for (key, value) in fields.as_object().unwrap() {
        base[key] = value.clone();
    }
    base
}

fn issue(number: u32) -> RepoWorkItem {
    RepoWorkItem {
        id: number.to_string(),
        reference: format!("#{number}"),
        title: format!("Issue {number}"),
        url: format!("https://github.com/acme/widgets/issues/{number}"),
        ..fixtures::work_item()
    }
}

fn pull_request(number: u32, body: &str) -> RepoReviewRequest {
    RepoReviewRequest {
        id: number.to_string(),
        reference: format!("#{number}"),
        title: format!("PR {number}"),
        url: format!("https://github.com/acme/widgets/pull/{number}"),
        body: Some(body.into()),
        source_branch: format!("branch-{number}"),
        ..fixtures::review_request()
    }
}
