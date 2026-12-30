mod agent_labels;
mod api_errors;
mod config_templates;
mod connection;
mod connection_recovery;
mod container_card_layout;
mod containers_page_order;
mod gpu_health;
mod header_nav_layout;
mod instance_status_badge;
mod leaving_a_page;
mod mobile_text_inputs;
mod new_task_attach_review_request;
mod new_task_quick_prompts;
mod new_task_stays_open;
mod quick_prompts_page;
mod task_approval;
mod task_closure_notice;
mod task_phase_badge;
mod task_pokes;
mod task_stages;
mod task_work_item_badge;
mod tasks_page_order;
mod tasks_release_candidates;
mod terminal;
mod watched_repos_page;

use std::sync::Arc;
use std::time::Duration;

use crc_ui_tests::stub::ApiRequest;
use parking_lot::Mutex;
use serde_json::{Value, json};

const NO_STUBS: [(&str, Value); 0] = [];

async fn pause(milliseconds: u64) {
    tokio::time::sleep(Duration::from_millis(milliseconds)).await;
}

#[derive(Clone, Default)]
struct Recorded(Arc<Mutex<Vec<(String, String, Value)>>>);

impl Recorded {
    fn record(&self, request: &ApiRequest) {
        self.0.lock().push((request.method.clone(), request.target(), request.json()));
    }

    fn requests(&self) -> Vec<(String, String, Value)> {
        self.0.lock().clone()
    }

    fn of(&self, method: &str) -> Vec<Value> {
        let requests = self.requests();
        requests.into_iter().filter(|(used, ..)| used == method).map(|(_, path, body)| json!([path, body])).collect()
    }

    fn bodies(&self, method: &str) -> Vec<Value> {
        self.of(method).into_iter().map(|mut request| request[1].take()).collect()
    }
}
