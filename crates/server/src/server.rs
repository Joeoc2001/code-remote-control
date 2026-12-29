use std::future::{Future, IntoFuture};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, anyhow};
use axum::extract::{DefaultBodyLimit, Request};
use axum::http::StatusCode;
use axum::middleware::from_fn_with_state;
use axum::response::{IntoResponse, Response};
use axum::serve::{Listener, ListenerExt};
use axum::{Json, Router};
use crc_protocol::AppEvent;
use futures_util::future::BoxFuture;
use serde_json::json;
use tokio::net::{TcpListener, TcpStream};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use crate::auth::{AccessToken, require_access};
use crate::connection_log::{ConnectionLog, connections_router};
use crate::realtime::Realtime;
use crate::static_files::client_files;

const JSON_BODY_LIMIT_BYTES: usize = 100 * 1024;
const SHUTDOWN_DEADLINE: Duration = Duration::from_secs(25);
const OPEN_RESPONSES_GRACE: Duration = Duration::from_secs(3);

pub type Tick = Box<dyn Fn() -> BoxFuture<'static, anyhow::Result<()>> + Send + Sync>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OnShutdown {
    FinishTick,
    AbandonTick,
}

pub struct BackgroundLoop {
    name: &'static str,
    interval: Duration,
    on_shutdown: OnShutdown,
    tick: Tick,
}

impl BackgroundLoop {
    pub fn new<Ticking>(
        name: &'static str,
        interval: Duration,
        on_shutdown: OnShutdown,
        tick: impl Fn() -> Ticking + Send + Sync + 'static,
    ) -> Self
    where
        Ticking: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        BackgroundLoop { name, interval, on_shutdown, tick: Box::new(move || Box::pin(tick())) }
    }

    async fn run(self, stopping: CancellationToken) {
        while !stopping.is_cancelled() {
            let tick = (self.tick)();
            let ticked = match self.on_shutdown {
                OnShutdown::FinishTick => Some(tick.await),
                OnShutdown::AbandonTick => stopping.run_until_cancelled(tick).await,
            };
            if let Some(Err(err)) = ticked {
                eprintln!("{} error: {err:?}", self.name);
            }
            stopping.run_until_cancelled(tokio::time::sleep(self.interval)).await;
        }
    }
}

pub fn client_or_api_only(dist: &Path) -> anyhow::Result<Option<Router>> {
    if dist.join("index.html").try_exists()? {
        return client_files(dist).map(Some);
    }
    eprintln!("There is no client in {}: only the API is served.", dist.display());
    Ok(None)
}

pub fn site(
    api: Router,
    client: Option<Router>,
    connections: Arc<ConnectionLog>,
    access: Arc<AccessToken>,
    realtime: &Realtime,
) -> Router {
    let elsewhere = move |request: Request| async move {
        match client {
            Some(client) if !request.uri().path().starts_with("/api/") => client.oneshot(request).await.into_response(),
            Some(_) | None => api_not_found().await,
        }
    };
    let routes = connections_router(connections)
        .merge(api)
        .method_not_allowed_fallback(api_not_found)
        .fallback(elsewhere)
        .layer(DefaultBodyLimit::max(JSON_BODY_LIMIT_BYTES))
        .layer(from_fn_with_state(access, require_access));
    realtime.attach(routes)
}

async fn api_not_found() -> Response {
    (StatusCode::NOT_FOUND, Json(json!({ "error": "Not found" }))).into_response()
}

pub async fn listen(port: u16) -> anyhow::Result<impl Listener<Io = TcpStream, Addr = SocketAddr>> {
    const IPV6_UNSUPPORTED: i32 = 97;
    const ADDRESS_UNAVAILABLE: i32 = 99;
    let bound = match TcpListener::bind(("::", port)).await {
        Err(err) if matches!(err.raw_os_error(), Some(IPV6_UNSUPPORTED | ADDRESS_UNAVAILABLE)) => {
            TcpListener::bind(("0.0.0.0", port)).await
        }
        bound => bound,
    };
    let listener = bound.with_context(|| format!("Could not listen on port {port}"))?;
    Ok(listener.tap_io(|stream| {
        if let Err(err) = stream.set_nodelay(true) {
            eprintln!("Could not disable buffering of a new connection: {err}");
        }
    }))
}

pub fn shutdown_signal() -> anyhow::Result<impl Future<Output = ()>> {
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    Ok(async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
    })
}

pub async fn serve<L>(
    listener: L,
    site: Router,
    realtime: Arc<Realtime>,
    events: UnboundedReceiver<AppEvent>,
    loops: Vec<BackgroundLoop>,
    shutdown: impl Future<Output = ()>,
) -> anyhow::Result<()>
where
    L: Listener,
    L::Addr: std::fmt::Debug,
{
    let stopping = CancellationToken::new();
    let mut tasks: JoinSet<&'static str> = JoinSet::new();
    let serving = axum::serve(listener, site).with_graceful_shutdown(stopping.clone().cancelled_owned());
    tasks.spawn({
        let stopping = stopping.clone();
        async move {
            let grace_over = async {
                stopping.cancelled().await;
                tokio::time::sleep(OPEN_RESPONSES_GRACE).await;
            };
            tokio::select! {
                served = serving.into_future() => served.expect("axum retries failed accepts"),
                () = grace_over => eprintln!("Abandoning the HTTP responses that are still open"),
            }
            "HTTP server"
        }
    });
    tasks.spawn({
        let (stopping, realtime) = (stopping.clone(), realtime.clone());
        async move {
            stopping.run_until_cancelled(realtime.forward(events)).await;
            "App event forwarding"
        }
    });
    for background_loop in loops {
        let stopping = stopping.clone();
        tasks.spawn(async move {
            let name = background_loop.name;
            background_loop.run(stopping).await;
            name
        });
    }

    tokio::select! {
        biased;
        ended = tasks.join_next() => {
            let name = ended.expect("the HTTP server is always a task").context("A background task panicked")?;
            return Err(anyhow!("{name} ended unexpectedly"));
        }
        () = shutdown => {}
    }

    println!("Shutting down...");
    stopping.cancel();
    let finish = async {
        realtime.close().await;
        while let Some(ended) = tasks.join_next().await {
            ended.context("A background task panicked while shutting down")?;
        }
        Ok(())
    };
    tokio::time::timeout(SHUTDOWN_DEADLINE, finish)
        .await
        .map_err(|_| anyhow!("Did not shut down within {} seconds", SHUTDOWN_DEADLINE.as_secs()))?
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use anyhow::bail;
    use async_trait::async_trait;
    use axum::body::{Body, to_bytes};
    use axum::http::Method;
    use axum::routing::get;
    use crc_protocol::{ManagedContainer, TerminalSize};
    use futures_util::{StreamExt, stream};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::Notify;
    use tokio::time::Instant;

    use super::*;
    use crate::agents::{ContainerHost, LogLines, TerminalAttachment};
    use crate::event_bus::EventBus;

    const INTERVAL: Duration = Duration::from_secs(30);

    struct NoContainers;

    #[async_trait]
    impl ContainerHost for NoContainers {
        async fn list_containers(&self) -> anyhow::Result<Vec<ManagedContainer>> {
            bail!("not served")
        }

        async fn pull_latest_image(&self) -> anyhow::Result<()> {
            bail!("not served")
        }

        async fn open_log_lines(&self, _id: &str) -> anyhow::Result<LogLines> {
            bail!("not served")
        }

        async fn attach_terminal(&self, _id: &str, _size: TerminalSize) -> anyhow::Result<TerminalAttachment> {
            bail!("not served")
        }
    }

    fn realtime() -> Realtime {
        Realtime::new(Arc::new(|_| true), Arc::new(NoContainers), Arc::default())
    }

    async fn shut_down_during_a_response(site: Router) -> (anyhow::Result<()>, Duration, String) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        client.write_all(b"GET / HTTP/1.1\r\nHost: crc\r\n\r\n").await.unwrap();
        let requested = Arc::new(Notify::new());
        let site = site.layer(axum::middleware::map_request({
            let requested = requested.clone();
            move |request: Request| {
                requested.notify_one();
                async { request }
            }
        }));
        let bus = EventBus::default();
        let shutdown = async move { requested.notified().await };
        let started = Instant::now();
        let result = serve(listener, site, Arc::new(realtime()), bus.subscribe(), vec![], shutdown).await;
        let elapsed = started.elapsed();
        let mut received = vec![0; 4096];
        let length = client.read(&mut received).await.unwrap();
        (result, elapsed, String::from_utf8_lossy(&received[..length]).into_owned())
    }

    #[tokio::test(start_paused = true)]
    async fn shutting_down_does_not_wait_for_a_response_that_never_ends() {
        let endless = || async {
            let first = stream::iter([Ok::<_, Infallible>("data: one\n\n")]);
            Body::from_stream(first.chain(stream::pending()))
        };
        let (result, elapsed, received) = shut_down_during_a_response(Router::new().route("/", get(endless))).await;
        result.unwrap();
        assert_eq!(elapsed.as_secs(), OPEN_RESPONSES_GRACE.as_secs());
        assert!(received.contains("data: one"), "{received}");
    }

    #[tokio::test(start_paused = true)]
    async fn shutting_down_lets_a_short_request_finish() {
        let short = || async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            "done"
        };
        let (result, elapsed, received) = shut_down_during_a_response(Router::new().route("/", get(short))).await;
        result.unwrap();
        assert_eq!(elapsed.as_secs(), 1);
        assert!(received.ends_with("done"), "{received}");
    }

    async fn run(loops: Vec<BackgroundLoop>, shutdown: impl Future<Output = ()>) -> anyhow::Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let bus = EventBus::default();
        serve(listener, Router::new(), Arc::new(realtime()), bus.subscribe(), loops, shutdown).await
    }

    async fn never() {
        std::future::pending::<()>().await;
    }

    fn finishing<Ticking: Future<Output = anyhow::Result<()>> + Send + 'static>(
        tick: impl Fn() -> Ticking + Send + Sync + 'static,
    ) -> BackgroundLoop {
        BackgroundLoop::new("Task scheduler", INTERVAL, OnShutdown::FinishTick, tick)
    }

    #[tokio::test(start_paused = true)]
    async fn a_failing_tick_is_repeated_after_the_interval() {
        let ticks = Arc::new(AtomicUsize::new(0));
        let failing = finishing({
            let ticks = ticks.clone();
            move || {
                ticks.fetch_add(1, Ordering::Relaxed);
                async { bail!("Docker is down") }
            }
        });
        run(vec![failing], tokio::time::sleep(INTERVAL * 2 + INTERVAL / 2)).await.unwrap();
        assert_eq!(ticks.load(Ordering::Relaxed), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn a_panicking_tick_ends_the_server_with_an_error() {
        let error = run(vec![finishing(|| async { panic!("bug") })], never()).await.unwrap_err();
        assert_eq!(error.to_string(), "A background task panicked");
    }

    #[tokio::test(start_paused = true)]
    async fn the_end_of_the_app_events_ends_the_server_with_an_error() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let events = EventBus::default().subscribe();
        let error = serve(listener, Router::new(), Arc::new(realtime()), events, vec![], never()).await.unwrap_err();
        assert_eq!(error.to_string(), "App event forwarding ended unexpectedly");
    }

    #[tokio::test(start_paused = true)]
    async fn shutting_down_waits_for_the_current_tick_and_starts_no_other() {
        let ticking = Arc::new(Notify::new());
        let finished = Arc::new(AtomicUsize::new(0));
        let slow = finishing({
            let (ticking, finished) = (ticking.clone(), finished.clone());
            move || {
                let (ticking, finished) = (ticking.clone(), finished.clone());
                async move {
                    ticking.notify_one();
                    tokio::time::sleep(Duration::from_secs(20)).await;
                    finished.fetch_add(1, Ordering::Relaxed);
                    Ok(())
                }
            }
        });
        let started = Instant::now();
        run(vec![slow], async move { ticking.notified().await }).await.unwrap();
        assert_eq!(finished.load(Ordering::Relaxed), 1);
        assert_eq!(started.elapsed().as_secs(), 20);
    }

    #[tokio::test(start_paused = true)]
    async fn shutting_down_gives_up_at_the_deadline() {
        let stuck = finishing(|| async {
            never().await;
            Ok(())
        });
        let started = Instant::now();
        let error = run(vec![stuck], tokio::time::sleep(Duration::from_secs(1))).await.unwrap_err();
        assert_eq!(error.to_string(), "Did not shut down within 25 seconds");
        assert_eq!(started.elapsed().as_secs(), 26);
    }

    #[tokio::test(start_paused = true)]
    async fn shutting_down_abandons_a_tick_that_need_not_finish() {
        let stuck = BackgroundLoop::new("Health check", INTERVAL, OnShutdown::AbandonTick, || async {
            never().await;
            Ok(())
        });
        let started = Instant::now();
        run(vec![stuck], tokio::time::sleep(Duration::from_secs(1))).await.unwrap();
        assert_eq!(started.elapsed().as_secs(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_panic_while_shutting_down_is_an_error() {
        let stopping = Arc::new(AtomicBool::new(false));
        let panicking = finishing({
            let stopping = stopping.clone();
            move || {
                let stopping = stopping.clone();
                async move {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    assert!(!stopping.load(Ordering::Relaxed));
                    Ok(())
                }
            }
        });
        let shutdown = async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            stopping.store(true, Ordering::Relaxed);
        };
        let error = run(vec![panicking], shutdown).await.unwrap_err();
        assert_eq!(error.to_string(), "A background task panicked while shutting down");
    }

    #[tokio::test]
    async fn sigterm_and_sigint_ask_for_a_shutdown() {
        for signal in ["-TERM", "-INT"] {
            let shutdown = shutdown_signal().unwrap();
            let pid = std::process::id().to_string();
            assert!(std::process::Command::new("kill").args([signal, &pid]).status().unwrap().success());
            tokio::time::timeout(Duration::from_secs(5), shutdown).await.unwrap();
        }
    }

    async fn respond(client: Option<Router>, method: Method, path: &str) -> (StatusCode, String) {
        let api = Router::new().route("/api/tasks", get(|| async { "tasks" }));
        let site = site(api, client, Arc::default(), AccessToken::new(""), &realtime());
        let request = Request::builder().method(method).uri(path).body(Body::empty()).unwrap();
        let response = site.oneshot(request).await.unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    #[tokio::test]
    async fn the_site_serves_the_api_and_leaves_other_paths_to_the_client() {
        let client = || Some(Router::new().fallback(|| async { "client" }));
        let not_found = r#"{"error":"Not found"}"#;
        for (client, method, path, status, body) in [
            (client(), Method::GET, "/api/tasks", StatusCode::OK, "tasks"),
            (client(), Method::GET, "/api/connections", StatusCode::OK, "[]"),
            (client(), Method::PUT, "/api/tasks", StatusCode::NOT_FOUND, not_found),
            (client(), Method::GET, "/api/unknown", StatusCode::NOT_FOUND, not_found),
            (client(), Method::GET, "/tasks", StatusCode::OK, "client"),
            (None, Method::GET, "/tasks", StatusCode::NOT_FOUND, not_found),
        ] {
            assert_eq!(respond(client, method, path).await, (status, body.to_string()), "{path}");
        }
    }
}
