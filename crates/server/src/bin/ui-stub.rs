use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::task::{Context, Poll};

use anyhow::{Context as _, anyhow, bail};
use async_trait::async_trait;
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{FromRequest, Request, State};
use axum::http::StatusCode;
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::serve::Listener;
use axum::{Json, Router};
use bytes::Bytes;
use crc_protocol::{AppEvent, ManagedContainer, REALTIME_PATH, TerminalSize};
use crc_server::agents::{ContainerHost, LogLines, TerminalAttachment, TerminalControl};
use crc_server::auth::AccessToken;
use crc_server::connection_log::ConnectionLog;
use crc_server::event_bus::EventBus;
use crc_server::realtime::Realtime;
use crc_server::server::{serve, site};
use crc_server::static_files::client_files;
use futures_util::StreamExt;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, BufReader, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio_util::sync::{CancellationToken, WaitForCancellationFutureOwned};

#[derive(Deserialize)]
#[serde(tag = "command", rename_all = "camelCase", rename_all_fields = "camelCase")]
enum Command {
    Restart,
    SetStub { path: String, response: Value },
    SetReachable { reachable: bool },
    SetAuthorized { authorized: bool },
    SetRealtime { behaviour: RealtimeBehaviour },
    SetHung { path: String, hung: bool },
    SetFailing { path: String, failing: bool },
    SetMissing { path: String, missing: bool },
    SendEvent(Box<AppEvent>),
    Reply { request: u64, value: Value, error: Option<String> },
    TerminalOutput { terminal: u64, data: Vec<u8> },
    TerminalEnd { terminal: u64, error: Option<String> },
    LogLines { log: u64, lines: Vec<String> },
    LogEnd { log: u64, error: Option<String> },
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
enum RealtimeBehaviour {
    #[default]
    Served,
    HangingHandshake,
    Silent,
}

#[derive(Serialize)]
#[serde(tag = "event", rename_all = "camelCase", rename_all_fields = "camelCase")]
enum Event<'a> {
    Listening { port: u16 },
    UnstubbedRequest { path: &'a str },
    AttachTerminal { request: u64, container_id: &'a str, size: TerminalSize },
    TerminalInput { terminal: u64, data: &'a [u8] },
    TerminalResize { terminal: u64, size: TerminalSize },
    TerminalExitReason { request: u64, terminal: u64 },
    DisposeTerminal { request: u64, terminal: u64 },
    OpenLog { request: u64, container_id: &'a str },
    CloseLog { log: u64 },
}

fn report(event: &Event) {
    println!("{}", serde_json::to_string(event).expect("events serialize to JSON"));
}

type Chunks<Chunk> = Mutex<HashMap<u64, UnboundedSender<anyhow::Result<Chunk>>>>;

#[derive(Default)]
struct Driver {
    requests: AtomicU64,
    replies: Mutex<HashMap<u64, oneshot::Sender<anyhow::Result<Value>>>>,
    terminals: Chunks<Bytes>,
    logs: Chunks<Vec<String>>,
}

impl Driver {
    fn next_request(&self) -> u64 {
        self.requests.fetch_add(1, Ordering::Relaxed)
    }

    async fn ask(&self, request: u64, event: Event<'_>) -> anyhow::Result<Value> {
        let (reply, replied) = oneshot::channel();
        self.replies.lock().insert(request, reply);
        report(&event);
        replied.await?
    }

    fn reply(&self, request: u64, value: Value, error: Option<String>) -> anyhow::Result<()> {
        let reply = self.replies.lock().remove(&request).with_context(|| format!("no request {request}"))?;
        reply.send(error.map_or(Ok(value), |error| Err(anyhow!(error)))).ok();
        Ok(())
    }
}

fn deliver<Chunk>(streams: &Chunks<Chunk>, stream: u64, chunk: anyhow::Result<Chunk>) {
    if let Some(sender) = streams.lock().get(&stream) {
        sender.send(chunk).ok();
    }
}

fn end<Chunk>(streams: &Chunks<Chunk>, stream: u64, error: Option<String>) {
    if let Some(error) = error {
        deliver(streams, stream, Err(anyhow!(error)));
    }
    streams.lock().remove(&stream);
}

fn receive<Chunk: Send + 'static>(
    streams: &Chunks<Chunk>,
    stream: u64,
) -> impl futures_util::Stream<Item = anyhow::Result<Chunk>> + Send + 'static {
    let (sender, receiver) = unbounded_channel();
    streams.lock().insert(stream, sender);
    futures_util::stream::unfold(receiver, |mut receiver| async move { Some((receiver.recv().await?, receiver)) })
}

struct DrivenHost(Arc<Driver>);

struct DrivenTerminal {
    driver: Arc<Driver>,
    terminal: u64,
}

struct CloseLogOnDrop(u64);

impl Drop for CloseLogOnDrop {
    fn drop(&mut self) {
        report(&Event::CloseLog { log: self.0 });
    }
}

#[async_trait]
impl ContainerHost for DrivenHost {
    async fn list_containers(&self) -> anyhow::Result<Vec<ManagedContainer>> {
        bail!("ui-stub serves no containers")
    }

    async fn pull_latest_image(&self) -> anyhow::Result<()> {
        bail!("ui-stub serves no images")
    }

    async fn open_log_lines(&self, id: &str) -> anyhow::Result<LogLines> {
        let log = self.0.next_request();
        let lines = receive(&self.0.logs, log);
        self.0.ask(log, Event::OpenLog { request: log, container_id: id }).await?;
        let open = CloseLogOnDrop(log);
        Ok(lines.inspect(move |_| _ = &open).boxed())
    }

    async fn attach_terminal(&self, id: &str, size: TerminalSize) -> anyhow::Result<TerminalAttachment> {
        let terminal = self.0.next_request();
        let output = receive(&self.0.terminals, terminal).boxed();
        self.0.ask(terminal, Event::AttachTerminal { request: terminal, container_id: id, size }).await?;
        Ok(TerminalAttachment { output, control: Arc::new(DrivenTerminal { driver: self.0.clone(), terminal }) })
    }
}

#[async_trait]
impl TerminalControl for DrivenTerminal {
    async fn write(&self, data: Bytes) -> anyhow::Result<()> {
        report(&Event::TerminalInput { terminal: self.terminal, data: &data });
        Ok(())
    }

    async fn resize(&self, size: TerminalSize) -> anyhow::Result<()> {
        report(&Event::TerminalResize { terminal: self.terminal, size });
        Ok(())
    }

    async fn exit_reason(&self) -> anyhow::Result<String> {
        let request = self.driver.next_request();
        let event = Event::TerminalExitReason { request, terminal: self.terminal };
        Ok(serde_json::from_value(self.driver.ask(request, event).await?)?)
    }

    async fn dispose(&self) -> anyhow::Result<()> {
        let request = self.driver.next_request();
        self.driver.ask(request, Event::DisposeTerminal { request, terminal: self.terminal }).await?;
        Ok(())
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

    fn set_reachable(&self, reachable: bool) {
        self.unreachable.store(!reachable, Ordering::Relaxed);
        if !reachable {
            self.cut();
        }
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
            if !self.network.unreachable.load(Ordering::Relaxed) {
                stream.set_nodelay(true).expect("a new connection has socket options");
                let cut = Box::pin(self.network.connections.lock().clone().cancelled_owned());
                return (CuttableStream { stream, cut }, address);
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

#[derive(Default)]
struct Stubs {
    responses: Mutex<HashMap<String, Value>>,
    hung: Mutex<HashSet<String>>,
    failing: Mutex<HashSet<String>>,
    missing: Mutex<HashSet<String>>,
}

fn set_member(members: &Mutex<HashSet<String>>, path: String, member: bool) {
    let mut members = members.lock();
    if member {
        members.insert(path)
    } else {
        members.remove(&path)
    };
}

fn stubbed_api(stubs: Arc<Stubs>) -> Router {
    let respond = move |request: Request| async move {
        let path = request.uri().path();
        if stubs.hung.lock().contains(path) {
            std::future::pending::<()>().await;
        }
        if stubs.failing.lock().contains(path) {
            return StatusCode::BAD_GATEWAY.into_response();
        }
        if stubs.missing.lock().contains(path) {
            return StatusCode::NOT_FOUND.into_response();
        }
        let stub = stubs.responses.lock().get(path).cloned();
        match stub {
            Some(stub) => Json(stub).into_response(),
            None => {
                report(&Event::UnstubbedRequest { path });
                (StatusCode::INTERNAL_SERVER_ERROR, format!("no stub for {path}")).into_response()
            }
        }
    };
    Router::new().route("/api/{*path}", any(respond))
}

async fn misbehave(State(behaviour): State<Arc<Mutex<RealtimeBehaviour>>>, request: Request, next: Next) -> Response {
    if request.uri().path() != REALTIME_PATH {
        return next.run(request).await;
    }
    let behaviour = *behaviour.lock();
    match behaviour {
        RealtimeBehaviour::Served => next.run(request).await,
        RealtimeBehaviour::HangingHandshake => std::future::pending().await,
        RealtimeBehaviour::Silent => {
            let upgrade = WebSocketUpgrade::from_request(request, &()).await.expect("the client opens a WebSocket");
            upgrade.on_upgrade(|mut socket| async move { while let Some(Ok(_)) = socket.recv().await {} })
        }
    }
}

struct Running {
    port: u16,
    server: JoinHandle<anyhow::Result<()>>,
    shutdown: CancellationToken,
}

struct Stub {
    client: Option<Router>,
    access: Arc<AccessToken>,
    authorized: Arc<AtomicBool>,
    connections: Arc<ConnectionLog>,
    driver: Arc<Driver>,
    events: EventBus,
    network: Arc<Network>,
    realtime: Arc<Mutex<RealtimeBehaviour>>,
    stubs: Arc<Stubs>,
}

impl Stub {
    async fn listen(&self, port: u16) -> anyhow::Result<Running> {
        let authorize = {
            let (access, authorized) = (self.access.clone(), self.authorized.clone());
            move |headers: &axum::http::HeaderMap| authorized.load(Ordering::Relaxed) && access.authorizes(headers)
        };
        let realtime = Arc::new(Realtime::new(
            Arc::new(authorize),
            Arc::new(DrivenHost(self.driver.clone())),
            self.connections.clone(),
        ));
        let api = stubbed_api(self.stubs.clone());
        let site = site(api, self.client.clone(), self.connections.clone(), self.access.clone(), &realtime)
            .layer(from_fn_with_state(self.realtime.clone(), misbehave));
        let listener =
            CuttableListener { listener: TcpListener::bind(("127.0.0.1", port)).await?, network: self.network.clone() };
        let port = listener.local_addr()?.port();
        let shutdown = CancellationToken::new();
        let server = tokio::spawn(serve(
            listener,
            site,
            realtime,
            self.events.subscribe(),
            Vec::new(),
            shutdown.clone().cancelled_owned(),
        ));
        report(&Event::Listening { port });
        Ok(Running { port, server, shutdown })
    }

    fn obey(&self, command: Command, running: &Running) -> anyhow::Result<()> {
        match command {
            Command::Restart => running.shutdown.cancel(),
            Command::SetStub { path, response } => {
                self.stubs.responses.lock().insert(path, response);
            }
            Command::SetReachable { reachable } => self.network.set_reachable(reachable),
            Command::SetAuthorized { authorized } => self.authorized.store(authorized, Ordering::Relaxed),
            Command::SetRealtime { behaviour } => *self.realtime.lock() = behaviour,
            Command::SetHung { path, hung } => set_member(&self.stubs.hung, path, hung),
            Command::SetFailing { path, failing } => set_member(&self.stubs.failing, path, failing),
            Command::SetMissing { path, missing } => set_member(&self.stubs.missing, path, missing),
            Command::SendEvent(event) => self.events.emit(*event),
            Command::Reply { request, value, error } => self.driver.reply(request, value, error)?,
            Command::TerminalOutput { terminal, data } => deliver(&self.driver.terminals, terminal, Ok(data.into())),
            Command::TerminalEnd { terminal, error } => end(&self.driver.terminals, terminal, error),
            Command::LogLines { log, lines } => deliver(&self.driver.logs, log, Ok(lines)),
            Command::LogEnd { log, error } => end(&self.driver.logs, log, error),
        }
        Ok(())
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    let client = std::env::var_os("CRC_CLIENT_DIST").map(|dist| client_files(Path::new(&dist))).transpose()?;
    let stub = Stub {
        client,
        access: AccessToken::new(std::env::var("CRC_ACCESS_TOKEN").unwrap_or_default()),
        authorized: Arc::new(AtomicBool::new(true)),
        connections: Arc::default(),
        driver: Arc::default(),
        events: EventBus::default(),
        network: Arc::default(),
        realtime: Arc::default(),
        stubs: Arc::default(),
    };
    let mut running = stub.listen(0).await?;
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    loop {
        tokio::select! {
            line = lines.next_line() => {
                let Some(line) = line? else { return Ok(()) };
                let command = serde_json::from_str(&line).with_context(|| format!("invalid command {line}"))?;
                stub.obey(command, &running)?;
            }
            ended = &mut running.server => {
                ended??;
                stub.network.cut();
                running = stub.listen(running.port).await?;
            }
        }
    }
}
