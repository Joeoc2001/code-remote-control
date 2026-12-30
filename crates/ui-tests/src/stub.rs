use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};

use anyhow::bail;
use async_trait::async_trait;
use axum::body::{Body, to_bytes};
use axum::extract::Request;
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{Next, from_fn};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::serve::Listener;
use axum::{Json, Router};
use bytes::Bytes;
use crc_protocol::{AppEvent, ManagedContainer, REALTIME_PATH, TerminalSize};
use crc_server::agents::{ContainerHost, LogLines, TerminalAttachment};
use crc_server::auth::AccessToken;
use crc_server::event_bus::EventBus;
use crc_server::realtime::{ConnectionEvent, Realtime};
use crc_server::server::{serve, site};
use futures_util::{StreamExt, stream};
use parking_lot::Mutex;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio_util::sync::{CancellationToken, WaitForCancellationFutureOwned};

#[async_trait]
pub trait Streams: Send + Sync {
    async fn attach_terminal(&self, _container_id: &str, _size: TerminalSize) -> anyhow::Result<TerminalAttachment> {
        bail!("this test serves no terminals")
    }

    async fn open_log_lines(&self, _container_id: &str) -> anyhow::Result<LogLines> {
        bail!("this test serves no logs")
    }
}

pub struct NoStreams;

impl Streams for NoStreams {}

struct StreamsOnly(Arc<dyn Streams>);

#[async_trait]
impl ContainerHost for StreamsOnly {
    async fn list_containers(&self) -> anyhow::Result<Vec<ManagedContainer>> {
        bail!("the stub serves no containers")
    }

    async fn pull_latest_image(&self) -> anyhow::Result<()> {
        bail!("the stub serves no images")
    }

    async fn open_log_lines(&self, id: &str) -> anyhow::Result<LogLines> {
        self.0.open_log_lines(id).await
    }

    async fn attach_terminal(&self, id: &str, size: TerminalSize) -> anyhow::Result<TerminalAttachment> {
        self.0.attach_terminal(id, size).await
    }
}

#[derive(Default)]
struct Network {
    unreachable: AtomicBool,
    connections: Mutex<CancellationToken>,
}

impl Network {
    fn cut(&self) {
        std::mem::take(&mut *self.connections.lock()).cancel();
    }
}

struct CuttableListener {
    listener: TcpListener,
    network: Arc<Network>,
}

struct CuttableStream {
    stream: TcpStream,
    cut: Pin<Box<WaitForCancellationFutureOwned>>,
}

impl Listener for CuttableListener {
    type Io = CuttableStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let (stream, address) = Listener::accept(&mut self.listener).await;
            let connections = self.network.connections.lock().clone();
            if !self.network.unreachable.load(Ordering::SeqCst) {
                stream.set_nodelay(true).expect("a new connection has socket options");
                return (CuttableStream { stream, cut: Box::pin(connections.cancelled_owned()) }, address);
            }
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.listener.local_addr()
    }
}

impl CuttableStream {
    fn poll_uncut(&mut self, context: &mut Context<'_>) -> io::Result<&mut TcpStream> {
        match self.cut.as_mut().poll(context) {
            Poll::Ready(()) => Err(io::ErrorKind::ConnectionReset.into()),
            Poll::Pending => Ok(&mut self.stream),
        }
    }
}

impl AsyncRead for CuttableStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(self.poll_uncut(context)?).poll_read(context, buffer)
    }
}

impl AsyncWrite for CuttableStream {
    fn poll_write(mut self: Pin<&mut Self>, context: &mut Context<'_>, data: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(self.poll_uncut(context)?).poll_write(context, data)
    }

    fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(self.poll_uncut(context)?).poll_flush(context)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(self.poll_uncut(context)?).poll_shutdown(context)
    }
}

#[derive(Clone, Debug)]
pub struct ApiRequest {
    pub method: String,
    pub path: String,
    pub query: Option<String>,
    body: Bytes,
}

impl ApiRequest {
    async fn read(request: Request) -> Self {
        let (head, body) = request.into_parts();
        ApiRequest {
            method: head.method.to_string(),
            path: head.uri.path().to_string(),
            query: head.uri.query().map(str::to_string),
            body: to_bytes(body, usize::MAX).await.unwrap_or_default(),
        }
    }

    pub fn body<Body: DeserializeOwned>(&self) -> Body {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|err| panic!("{} {} has an unexpected body: {err}", self.method, self.path))
    }

    pub fn json(&self) -> Value {
        if self.body.is_empty() { Value::Null } else { self.body() }
    }

    pub fn target(&self) -> String {
        self.query.as_ref().map_or_else(|| self.path.clone(), |query| format!("{}?{query}", self.path))
    }

    pub fn segment(&self, index: usize) -> Option<&str> {
        self.path.split('/').nth(index + 1)
    }
}

pub enum Reply {
    Json(StatusCode, Value),
    Html(StatusCode, &'static str),
    NoContent,
    Stalled,
    Never,
    Stubbed,
}

impl Reply {
    pub fn ok(value: impl Serialize) -> Self {
        Reply::Json(StatusCode::OK, json!(value))
    }

    pub fn created(value: impl Serialize) -> Self {
        Reply::Json(StatusCode::CREATED, json!(value))
    }

    pub fn error(status: StatusCode, error: impl Into<String>) -> Self {
        Reply::Json(status, json!({ "error": error.into() }))
    }
}

type Backend = Arc<dyn Fn(ApiRequest) -> Reply + Send + Sync>;

#[derive(Clone)]
pub struct Held {
    arrived: CancellationToken,
    released: CancellationToken,
}

impl Held {
    pub async fn arrived(&self) {
        self.arrived.cancelled().await;
    }

    pub fn release(&self) {
        self.released.cancel();
    }
}

#[derive(Default)]
struct Api {
    responses: Mutex<HashMap<String, Value>>,
    backends: Mutex<HashMap<String, Backend>>,
    held: Mutex<HashMap<(String, String), Held>>,
    hung: Mutex<HashSet<String>>,
    failing: Mutex<HashSet<String>>,
    missing: Mutex<HashSet<String>>,
    unstubbed: Mutex<Vec<String>>,
}

impl Api {
    fn backend_for(&self, path: &str) -> Option<Backend> {
        let serves =
            |prefix: &str| path.strip_prefix(prefix).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
        let backends = self.backends.lock();
        let (_, backend) =
            backends.iter().filter(|(prefix, _)| serves(prefix)).max_by_key(|(prefix, _)| prefix.len())?;
        Some(backend.clone())
    }

    async fn respond(&self, request: Request) -> Response {
        let request = ApiRequest::read(request).await;
        let path = request.path.clone();
        let held = self.held.lock().get(&(request.method.clone(), path.clone())).cloned();
        if let Some(held) = held {
            held.arrived.cancel();
            held.released.cancelled().await;
        }
        if self.hung.lock().contains(&path) {
            std::future::pending::<()>().await;
        }
        if self.failing.lock().contains(&path) {
            return StatusCode::BAD_GATEWAY.into_response();
        }
        if self.missing.lock().contains(&path) {
            return StatusCode::NOT_FOUND.into_response();
        }
        let reply = self.backend_for(&path).map_or(Reply::Stubbed, |backend| backend(request));
        match reply {
            Reply::Json(status, value) => (status, Json(value)).into_response(),
            Reply::Html(status, body) => (status, [(CONTENT_TYPE, "text/html")], body).into_response(),
            Reply::NoContent => StatusCode::NO_CONTENT.into_response(),
            Reply::Stalled => {
                let body = stream::iter([Ok::<_, Infallible>("{")]).chain(stream::pending());
                (StatusCode::INTERNAL_SERVER_ERROR, Body::from_stream(body)).into_response()
            }
            Reply::Never => std::future::pending().await,
            Reply::Stubbed => self.stubbed(path),
        }
    }

    fn stubbed(&self, path: String) -> Response {
        if let Some(stub) = self.responses.lock().get(&path) {
            return Json(stub.clone()).into_response();
        }
        let response = (StatusCode::INTERNAL_SERVER_ERROR, format!("no stub for {path}")).into_response();
        self.unstubbed.lock().push(path);
        response
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Connection {
    Connected,
    Disconnected,
    Refused,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionRecord {
    pub event: Connection,
    pub reason: Option<String>,
}

impl From<ConnectionEvent> for ConnectionRecord {
    fn from(event: ConnectionEvent) -> Self {
        match event {
            ConnectionEvent::Connected(_) => ConnectionRecord { event: Connection::Connected, reason: None },
            ConnectionEvent::Disconnected { reason, .. } => {
                ConnectionRecord { event: Connection::Disconnected, reason: Some(reason) }
            }
            ConnectionEvent::Refused(reason) => {
                ConnectionRecord { event: Connection::Refused, reason: Some(reason.to_string()) }
            }
        }
    }
}

struct Running {
    server: JoinHandle<anyhow::Result<()>>,
    shutdown: CancellationToken,
}

pub struct StubOptions {
    pub client: Option<Router>,
    pub access_token: &'static str,
    pub streams: Arc<dyn Streams>,
}

impl Default for StubOptions {
    fn default() -> Self {
        StubOptions { client: None, access_token: "", streams: Arc::new(NoStreams) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handshakes {
    Answered,
    Refused,
    Hanging,
}

async fn shake_hands(handshakes: Handshakes, request: Request, next: Next) -> Response {
    if request.uri().path() != REALTIME_PATH {
        return next.run(request).await;
    }
    match handshakes {
        Handshakes::Answered => next.run(request).await,
        Handshakes::Refused => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        Handshakes::Hanging => std::future::pending().await,
    }
}

pub struct Stub {
    client: Option<Router>,
    access: Arc<AccessToken>,
    streams: Arc<dyn Streams>,
    authorized: Arc<AtomicBool>,
    handshakes: Arc<Mutex<Handshakes>>,
    events: EventBus,
    network: Arc<Network>,
    api: Arc<Api>,
    connections: Arc<Mutex<Vec<ConnectionRecord>>>,
    address: SocketAddr,
    running: tokio::sync::Mutex<Running>,
}

impl Stub {
    pub async fn start(options: StubOptions) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("a free port");
        let placeholder = Running { server: tokio::spawn(async { Ok(()) }), shutdown: CancellationToken::new() };
        let stub = Stub {
            client: options.client,
            access: AccessToken::new(options.access_token),
            streams: options.streams,
            authorized: Arc::new(AtomicBool::new(true)),
            handshakes: Arc::new(Mutex::new(Handshakes::Answered)),
            events: EventBus::default(),
            network: Arc::default(),
            api: Arc::default(),
            connections: Arc::default(),
            address: listener.local_addr().expect("a bound listener has an address"),
            running: tokio::sync::Mutex::new(placeholder),
        };
        *stub.running.lock().await = stub.serve(listener);
        stub
    }

    fn serve(&self, listener: TcpListener) -> Running {
        let authorize = {
            let (access, authorized) = (self.access.clone(), self.authorized.clone());
            move |headers: &HeaderMap| authorized.load(Ordering::SeqCst) && access.authorizes(headers)
        };
        let record = {
            let connections = self.connections.clone();
            move |event: ConnectionEvent| connections.lock().push(event.into())
        };
        let host = Arc::new(StreamsOnly(self.streams.clone()));
        let realtime = Arc::new(Realtime::new(Arc::new(authorize), host, Arc::new(record)));
        let api = self.api.clone();
        let respond = move |request: Request| async move { api.respond(request).await };
        let site = site(
            Router::new().route("/api/{*path}", any(respond)),
            self.client.clone(),
            self.access.clone(),
            &realtime,
        );
        let handshakes = self.handshakes.clone();
        let site = site.layer(from_fn(move |request, next| {
            let handshakes = *handshakes.lock();
            shake_hands(handshakes, request, next)
        }));
        let shutdown = CancellationToken::new();
        let server = tokio::spawn(serve(
            CuttableListener { listener, network: self.network.clone() },
            site,
            realtime,
            self.events.subscribe(),
            Vec::new(),
            shutdown.clone().cancelled_owned(),
        ));
        Running { server, shutdown }
    }

    pub async fn restart(&self) {
        let mut running = self.running.lock().await;
        running.shutdown.cancel();
        (&mut running.server).await.expect("the server does not panic").expect("the server shuts down");
        self.network.cut();
        *running = self.serve(TcpListener::bind(self.address).await.expect("the port is still free"));
    }

    pub fn origin(&self) -> String {
        format!("http://{}", self.address)
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    pub fn send(&self, event: AppEvent) {
        self.events.emit(event);
    }

    pub fn respond(&self, path: impl Into<String>, response: impl Serialize) {
        self.api.responses.lock().insert(path.into(), json!(response));
    }

    pub fn serve_with(&self, prefix: &str, backend: impl Fn(ApiRequest) -> Reply + Send + Sync + 'static) {
        self.api.backends.lock().insert(prefix.to_string(), Arc::new(backend));
    }

    pub fn hold(&self, method: &str, path: &str) -> Held {
        let held = Held { arrived: CancellationToken::new(), released: CancellationToken::new() };
        self.api.held.lock().insert((method.to_string(), path.to_string()), held.clone());
        held
    }

    pub fn set_reachable(&self, reachable: bool) {
        self.network.unreachable.store(!reachable, Ordering::SeqCst);
        if !reachable {
            self.network.cut();
        }
    }

    pub fn drop_connections(&self) {
        self.set_reachable(false);
        self.set_reachable(true);
    }

    pub fn set_authorized(&self, authorized: bool) {
        self.authorized.store(authorized, Ordering::SeqCst);
    }

    pub fn set_handshakes(&self, handshakes: Handshakes) {
        *self.handshakes.lock() = handshakes;
    }

    pub fn set_hung(&self, path: &str, hung: bool) {
        set_member(&self.api.hung, path, hung);
    }

    pub fn set_failing(&self, path: &str, failing: bool) {
        set_member(&self.api.failing, path, failing);
    }

    pub fn set_missing(&self, path: &str, missing: bool) {
        set_member(&self.api.missing, path, missing);
    }

    pub fn connections(&self) -> Vec<ConnectionRecord> {
        self.connections.lock().clone()
    }

    pub fn events(&self) -> Vec<Connection> {
        self.connections.lock().iter().map(|record| record.event).collect()
    }

    pub fn count(&self, event: Connection) -> usize {
        self.connections.lock().iter().filter(|record| record.event == event).count()
    }

    pub async fn check(&self) {
        assert_eq!(*self.api.unstubbed.lock(), Vec::<String>::new(), "requests without a stub");
        assert!(!self.running.lock().await.server.is_finished(), "the server ended by itself");
    }
}

fn set_member(members: &Mutex<HashSet<String>>, path: &str, member: bool) {
    let mut members = members.lock();
    if member {
        members.insert(path.to_string());
    } else {
        members.remove(path);
    }
}

impl Drop for Stub {
    fn drop(&mut self) {
        self.running.get_mut().server.abort();
        self.network.cut();
    }
}
