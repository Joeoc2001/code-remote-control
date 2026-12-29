use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use crc_server::agents::{AgentRuntime, ContainerHost};
use crc_server::app::App;
use crc_server::auth::AccessToken;
use crc_server::clock::SystemClock;
use crc_server::connection_log::ConnectionLog;
use crc_server::event_bus::EventBus;
use crc_server::forge::Forges;
use crc_server::realtime::Realtime;
use crc_server::server::{BackgroundLoop, OnShutdown, Tick, client_or_api_only, listen, serve, shutdown_signal, site};
use crc_server::tasks::Deps;
use crc_server::tasks::approval_poll::{APPROVAL_POLL_INTERVAL_MS, run_approval_poll};
use crc_server::tasks::config_templates::ConfigTemplateStore;
use crc_server::tasks::quick_prompt_store::QuickPromptStore;
use crc_server::tasks::scheduler::{TASK_TICK_INTERVAL_MS, run_task_scheduler_tick};
use crc_server::tasks::store::TaskStore;
use crc_server::tasks::watched_repo_store::WatchedRepoStore;

const HEALTH_CHECK_INTERVAL: Duration = Duration::from_secs(1);

struct Services {
    port: u16,
    access_token: String,
    state_dir: PathBuf,
    forges: Arc<dyn Forges>,
    agents: Arc<dyn AgentRuntime>,
    host: Arc<dyn ContainerHost>,
    health_check: Tick,
    api: fn(Arc<App>) -> Router,
}

async fn connect_services(_events: Arc<EventBus>) -> anyhow::Result<Services> {
    anyhow::bail!("configuration, Docker, forges and routes are not wired in yet")
}

fn variable_or(name: &str, default: &str) -> String {
    std::env::var(name).ok().filter(|value| !value.is_empty()).unwrap_or_else(|| default.to_string())
}

async fn run() -> anyhow::Result<()> {
    let shutdown = shutdown_signal()?;
    let events = Arc::new(EventBus::default());
    let app_events = events.subscribe();
    let services = connect_services(events.clone()).await?;

    let access = AccessToken::new(services.access_token);
    if !access.is_auth_enabled() {
        eprintln!("CRC_ACCESS_TOKEN is not set: the API and container terminals are exposed without authentication.");
    }

    let deps = Deps {
        store: Arc::new(TaskStore::open(&services.state_dir, events.clone())?),
        quick_prompts: Arc::new(QuickPromptStore::open(&services.state_dir, events.clone())?),
        watched_repos: Arc::new(WatchedRepoStore::open(&services.state_dir, events)?),
        forges: services.forges,
        agents: services.agents,
        clock: Arc::new(SystemClock),
    };
    let app = Arc::new(App {
        deps: deps.clone(),
        templates: ConfigTemplateStore::open(&services.state_dir)?,
        host: services.host.clone(),
        build_id: variable_or("CRC_BUILD_ID", "unknown"),
    });

    let connections = Arc::new(ConnectionLog::default());
    let authorize = {
        let access = access.clone();
        move |headers: &axum::http::HeaderMap| access.authorizes(headers)
    };
    let realtime = Arc::new(Realtime::new(Arc::new(authorize), services.host, connections.clone()));
    let client = client_or_api_only(&PathBuf::from(variable_or("CRC_CLIENT_DIST", "/app/client")))?;
    let site = site((services.api)(app), client, connections, access, &realtime);

    let scheduler = {
        let deps = deps.clone();
        move || {
            let deps = deps.clone();
            async move { run_task_scheduler_tick(&deps).await }
        }
    };
    let approval_poll = move || {
        let deps = deps.clone();
        async move { run_approval_poll(&deps).await }
    };
    let loops = vec![
        BackgroundLoop::new("Health check", HEALTH_CHECK_INTERVAL, OnShutdown::AbandonTick, services.health_check),
        BackgroundLoop::new(
            "Task scheduler",
            Duration::from_millis(TASK_TICK_INTERVAL_MS),
            OnShutdown::FinishTick,
            scheduler,
        ),
        BackgroundLoop::new(
            "Approval poll",
            Duration::from_millis(APPROVAL_POLL_INTERVAL_MS),
            OnShutdown::FinishTick,
            approval_poll,
        ),
    ];

    let listener = listen(services.port).await?;
    println!("Code Remote Control server listening on port {}", services.port);
    serve(listener, site, realtime, app_events, loops, shutdown).await
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let status = match run().await {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("{err:?}");
            1
        }
    };
    std::process::exit(status);
}
