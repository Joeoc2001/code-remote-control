use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crc_server::agents::AgentRuntime;
use crc_server::app::App;
use crc_server::auth::AccessToken;
use crc_server::clock::{Clock, SystemClock};
use crc_server::config::ServerConfig;
use crc_server::connection_log::ConnectionLog;
use crc_server::docker::{self, DockerHost};
use crc_server::event_bus::EventBus;
use crc_server::forge::HttpForges;
use crc_server::forge::github::{GITHUB_API_BASE, GithubForge};
use crc_server::forge::gitlab::GitlabForge;
use crc_server::forge::http::{ForgeTokens, LoadConfigurations};
use crc_server::realtime::Realtime;
use crc_server::routes::router;
use crc_server::server::{BackgroundLoop, OnShutdown, client_or_api_only, listen, serve, shutdown_signal, site};
use crc_server::tasks::Deps;
use crc_server::tasks::approval_poll::{APPROVAL_POLL_INTERVAL_MS, run_approval_poll};
use crc_server::tasks::config_templates::ConfigTemplateStore;
use crc_server::tasks::quick_prompt_store::QuickPromptStore;
use crc_server::tasks::scheduler::{TASK_TICK_INTERVAL_MS, run_task_scheduler_tick};
use crc_server::tasks::store::TaskStore;
use crc_server::tasks::watched_repo_store::WatchedRepoStore;

const HEALTH_CHECK_INTERVAL: Duration = Duration::from_secs(1);

fn http_forges(
    config: &ServerConfig,
    agents: Arc<dyn AgentRuntime>,
    clock: Arc<dyn Clock>,
) -> anyhow::Result<HttpForges> {
    let http = reqwest::Client::builder().no_proxy().build()?;
    let load_configurations: LoadConfigurations = Arc::new(move || {
        let agents = agents.clone();
        Box::pin(async move { agents.load_configurations().await })
    });
    let github = GithubForge::new(
        http.clone(),
        GITHUB_API_BASE,
        ForgeTokens { agent: config.github_agent_token.clone(), merge: config.github_merge_token.clone() },
        load_configurations.clone(),
        clock.clone(),
    );
    let gitlab = GitlabForge::new(
        http,
        ForgeTokens { agent: config.gitlab_agent_token.clone(), merge: config.gitlab_merge_token.clone() },
        load_configurations,
        clock,
    );
    Ok(HttpForges::new(github, gitlab))
}

fn variable_or(name: &str, default: &str) -> String {
    std::env::var(name).ok().filter(|value| !value.is_empty()).unwrap_or_else(|| default.to_string())
}

async fn run() -> anyhow::Result<()> {
    let shutdown = shutdown_signal()?;
    let events = Arc::new(EventBus::default());
    let app_events = events.subscribe();
    let config = Arc::new(ServerConfig::from_env(|name| std::env::var(name).ok())?);
    let state_dir = PathBuf::from(&config.state_dir);
    let docker = Arc::new(DockerHost::new(docker::connect()?, events.clone(), config.clone())?);
    docker.load_configurations().await?;
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);

    let access = AccessToken::new(variable_or("CRC_ACCESS_TOKEN", ""));
    if !access.is_auth_enabled() {
        eprintln!("CRC_ACCESS_TOKEN is not set: the API and container terminals are exposed without authentication.");
    }

    let deps = Deps {
        store: Arc::new(TaskStore::open(&state_dir, events.clone())?),
        quick_prompts: Arc::new(QuickPromptStore::open(&state_dir, events.clone())?),
        watched_repos: Arc::new(WatchedRepoStore::open(&state_dir, events)?),
        forges: Arc::new(http_forges(&config, docker.clone(), clock.clone())?),
        agents: docker.clone(),
        clock,
    };
    let app = Arc::new(App {
        deps: deps.clone(),
        templates: ConfigTemplateStore::open(&state_dir)?,
        host: docker.clone(),
        build_id: variable_or("CRC_BUILD_ID", "unknown"),
    });

    let connections = Arc::new(ConnectionLog::default());
    let authorize = {
        let access = access.clone();
        move |headers: &axum::http::HeaderMap| access.authorizes(headers)
    };
    let realtime = Arc::new(Realtime::new(Arc::new(authorize), docker.clone(), connections.clone()));
    let client = client_or_api_only(&PathBuf::from(variable_or("CRC_CLIENT_DIST", "/app/client")))?;
    let site = site(router(app), client, connections, access, &realtime);

    let health_check = move || {
        let docker = docker.clone();
        async move { docker.run_health_checks().await }
    };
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
        BackgroundLoop::new("Health check", HEALTH_CHECK_INTERVAL, OnShutdown::AbandonTick, health_check),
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

    let listener = listen(config.port).await?;
    println!("Code Remote Control server listening on port {}", config.port);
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
