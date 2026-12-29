use std::collections::HashMap;
use std::convert::Infallible;
use std::future::{self, Future};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use async_trait::async_trait;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::header::{HOST, ORIGIN, USER_AGENT};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use crc_protocol::{AppEvent, TerminalSize, wire};
use futures_util::FutureExt;
use futures_util::future::Either;
use parking_lot::Mutex;
use serde::Serialize;
use serde::de::{DeserializeOwned, IgnoredAny};
use serde_json::Value;
use socketioxide::extract::{AckSender, SocketRef};
use socketioxide::handler::{FromMessageParts, Value as WireValue};
use socketioxide::layer::SocketIoLayer;
use socketioxide::socket::{DisconnectReason, Sid, Socket};
use socketioxide::{SendError, SocketError, SocketIo, TransportType};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use tower::Layer;
use url::{Url, form_urlencoded};

use crate::agents::{ContainerHost, TerminalControl};
use crate::connection_log::{ConnectionEntry, ConnectionEventKind, ConnectionLog};
use crate::socket_streams::{Reservation, SocketStreams, StreamSource, relay};
use crate::validation::is_valid_container_id;

const SOCKET_PATH: &str = "/socket.io";
const PING_INTERVAL: Duration = Duration::from_secs(10);
const PING_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_MESSAGE_BYTES: usize = 1_000_000;
const MAX_QUEUED_PACKETS: usize = 4096;
const MAX_TERMINAL_DIMENSION: u16 = 1000;
const MAX_REFUSAL_BYTES: usize = 1024;

pub type Authorize = Arc<dyn Fn(&HeaderMap) -> bool + Send + Sync>;

struct Terminal {
    control: Arc<dyn TerminalControl>,
    input: UnboundedSender<Bytes>,
    sizes: UnboundedSender<TerminalSize>,
    released: CancellationToken,
}

struct LogSource {
    released: CancellationToken,
}

struct Session {
    terminals: Arc<SocketStreams<Terminal>>,
    logs: Arc<SocketStreams<LogSource>>,
}

struct Shared {
    authorize: Authorize,
    host: Arc<dyn ContainerHost>,
    connections: Arc<ConnectionLog>,
    sessions: Mutex<HashMap<Sid, (SocketRef, Arc<Session>)>>,
    releases: TaskTracker,
    closing: AtomicBool,
}

pub struct Realtime {
    io: SocketIo,
    layer: SocketIoLayer,
    shared: Arc<Shared>,
}

#[derive(Debug, PartialEq)]
enum ClientEvent {
    TerminalOpen { stream_id: u64, container_id: String, size: TerminalSize },
    TerminalInput { stream_id: u64, data: String },
    TerminalResize { stream_id: u64, size: TerminalSize },
    TerminalClose { stream_id: u64 },
    LogsOpen { stream_id: u64, container_id: String },
    LogsClose { stream_id: u64 },
}

struct Received(anyhow::Result<ClientEvent>);

impl Realtime {
    pub fn new(authorize: Authorize, host: Arc<dyn ContainerHost>, connections: Arc<ConnectionLog>) -> Self {
        let (layer, io) = SocketIo::builder()
            .req_path(SOCKET_PATH)
            .ping_interval(PING_INTERVAL)
            .ping_timeout(PING_TIMEOUT)
            .ack_timeout(Duration::MAX)
            .max_buffer_size(MAX_QUEUED_PACKETS)
            .max_payload(MAX_MESSAGE_BYTES as u64)
            .ws_max_message_size(MAX_MESSAGE_BYTES)
            .ws_max_frame_size(MAX_MESSAGE_BYTES)
            .build_layer();
        let shared = Arc::new(Shared {
            authorize,
            host,
            connections,
            sessions: Mutex::default(),
            releases: TaskTracker::new(),
            closing: AtomicBool::new(false),
        });
        let accept = {
            let shared = shared.clone();
            move |socket: SocketRef| {
                accept(&shared, socket);
                future::ready(())
            }
        };
        io.ns("/", accept.clone());
        io.dyn_ns("/", accept).expect("the root path is a valid namespace pattern");
        Realtime { io, layer, shared }
    }

    pub fn attach(&self, router: Router) -> Router {
        let one_engine = self.layer.layer(router);
        Router::new().fallback_service(one_engine).layer(from_fn_with_state(self.shared.clone(), guard_requests))
    }

    pub async fn forward(&self, mut events: UnboundedReceiver<AppEvent>) {
        while let Some(event) = events.recv().await {
            let (name, payload) = (event.name(), event.payload());
            let sockets: Vec<SocketRef> =
                self.shared.sessions.lock().values().map(|(socket, _)| socket.clone()).collect();
            for socket in sockets {
                emit(&socket, name, &payload);
            }
        }
    }

    pub async fn close(&self) {
        self.shared.closing.store(true, Ordering::Relaxed);
        let sessions: Vec<Arc<Session>> =
            self.shared.sessions.lock().values().map(|(_, session)| session.clone()).collect();
        self.io.close().await;
        for session in sessions {
            session.close_all();
        }
        self.shared.releases.close();
        self.shared.releases.wait().await;
    }
}

impl Session {
    fn close_all(&self) {
        self.terminals.close_all();
        self.logs.close_all();
    }
}

fn query_parameter(uri: &Uri, name: &str) -> Option<String> {
    form_urlencoded::parse(uri.query()?.as_bytes()).find(|(key, _)| key == name).map(|(_, value)| value.into_owned())
}

fn is_socket_request(uri: &Uri) -> bool {
    uri.path().strip_prefix(SOCKET_PATH).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn has_session_id(uri: &Uri) -> bool {
    uri.query().is_some_and(|query| query.split('&').any(|parameter| parameter.starts_with("sid=")))
}

fn is_same_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(ORIGIN) else { return true };
    let hostname = |url: &str| Url::parse(url).ok()?.host_str().map(str::to_string);
    let origin = origin.to_str().ok().and_then(hostname);
    let target =
        headers.get(HOST).and_then(|host| host.to_str().ok()).and_then(|host| hostname(&format!("http://{host}")));
    origin.is_some() && origin == target
}

fn user_agent(headers: &HeaderMap) -> Option<String> {
    headers.get(USER_AGENT).map(|agent| String::from_utf8_lossy(agent.as_bytes()).into_owned())
}

fn refusal(code: u8, message: &str) -> Response {
    let body = serde_json::json!({ "code": code, "message": message });
    (StatusCode::FORBIDDEN, axum::Json(body)).into_response()
}

async fn guard_requests(State(shared): State<Arc<Shared>>, request: Request, next: Next) -> Response {
    if !is_socket_request(request.uri()) {
        return next.run(request).await;
    }
    let refused = ConnectionEntry {
        event: ConnectionEventKind::Refused,
        socket_id: None,
        transport: query_parameter(request.uri(), "transport"),
        recovered: None,
        reason: None,
        user_agent: user_agent(request.headers()),
    };
    let refuse = |reason: &str| shared.connections.add(ConnectionEntry { reason: Some(reason.to_string()), ..refused });

    if !is_same_origin(request.headers()) || query_parameter(request.uri(), "j").is_some() {
        refuse("Bad request");
        return StatusCode::FORBIDDEN.into_response();
    }
    if !has_session_id(request.uri()) {
        if shared.closing.load(Ordering::Relaxed) {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        if !(shared.authorize)(request.headers()) {
            refuse("Forbidden");
            return refusal(4, "Forbidden");
        }
    }

    let response = next.run(request).await;
    if response.status() != StatusCode::BAD_REQUEST {
        return response;
    }
    let (parts, body) = response.into_parts();
    let body = to_bytes(body, MAX_REFUSAL_BYTES).await.expect("socketioxide refuses requests with a short body");
    if let Some(message) = refusal_message(&body) {
        refuse(&message);
    }
    Response::from_parts(parts, Body::from(body))
}

fn refusal_message(body: &[u8]) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Refusal {
        message: String,
    }
    serde_json::from_slice::<Refusal>(body).ok().map(|refusal| refusal.message)
}

fn transport_name(transport: TransportType) -> &'static str {
    match transport {
        TransportType::Websocket => "websocket",
        TransportType::Polling => "polling",
    }
}

fn reason_name(reason: DisconnectReason) -> &'static str {
    match reason {
        DisconnectReason::TransportClose | DisconnectReason::TransportError => "transport close",
        DisconnectReason::MultipleHttpPollingError => "transport error",
        DisconnectReason::PacketParsingError => "parse error",
        DisconnectReason::HeartbeatTimeout => "ping timeout",
        DisconnectReason::ClientNSDisconnect => "client namespace disconnect",
        DisconnectReason::ServerNSDisconnect => "server namespace disconnect",
        DisconnectReason::ClosingServer => "server shutting down",
        DisconnectReason::ForcedServerClose => "forced server close",
    }
}

fn describe(socket: &SocketRef, event: ConnectionEventKind, reason: Option<&str>) -> ConnectionEntry {
    ConnectionEntry {
        event,
        socket_id: Some(socket.id.to_string()),
        transport: Some(transport_name(socket.transport_type()).into()),
        recovered: Some(false),
        reason: reason.map(str::to_string),
        user_agent: user_agent(&socket.req_parts().headers),
    }
}

fn accept(shared: &Arc<Shared>, socket: SocketRef) {
    if shared.closing.load(Ordering::Relaxed) {
        return;
    }
    shared.connections.add(describe(&socket, ConnectionEventKind::Connect, None));
    let session = Arc::new(Session {
        terminals: SocketStreams::new(shared.releases.clone()),
        logs: SocketStreams::new(shared.releases.clone()),
    });
    shared.sessions.lock().insert(socket.id, (socket.clone(), session));

    socket.on_fallback({
        let shared = shared.clone();
        move |socket: SocketRef, Received(event): Received, ack: AckSender| {
            let session = shared.sessions.lock().get(&socket.id).map(|(_, session)| session.clone());
            if let Some(session) = session {
                match event {
                    Ok(event) => serve(&shared, &session, socket, event, ack),
                    Err(err) => {
                        eprintln!("Disconnecting socket {}: {err:#}", socket.id);
                        socket.close_connection();
                    }
                }
            }
            future::ready(())
        }
    });
    socket.on_disconnect({
        let shared = shared.clone();
        move |socket: SocketRef, reason: DisconnectReason| {
            shared.connections.add(describe(&socket, ConnectionEventKind::Disconnect, Some(reason_name(reason))));
            if let Some((_, session)) = shared.sessions.lock().remove(&socket.id) {
                session.close_all();
            }
            future::ready(())
        }
    });
}

fn serve(shared: &Arc<Shared>, session: &Arc<Session>, socket: SocketRef, event: ClientEvent, ack: AckSender) {
    match event {
        ClientEvent::TerminalOpen { stream_id, container_id, size } => {
            let reservation = reserve(&session.terminals, stream_id, &container_id);
            tokio::spawn(serve_terminal(shared.host.clone(), socket, reservation, stream_id, container_id, size, ack));
        }
        ClientEvent::TerminalInput { stream_id, data } => {
            if let Some(terminal) = session.terminals.get(stream_id) {
                terminal.input.send(data.into()).ok();
            }
        }
        ClientEvent::TerminalResize { stream_id, size } => {
            if let Some(terminal) = session.terminals.get(stream_id) {
                terminal.sizes.send(size).ok();
            }
        }
        ClientEvent::TerminalClose { stream_id } => {
            session.terminals.close(stream_id);
        }
        ClientEvent::LogsOpen { stream_id, container_id } => {
            let reservation = reserve(&session.logs, stream_id, &container_id);
            tokio::spawn(serve_logs(shared.host.clone(), socket, reservation, stream_id, container_id, ack));
        }
        ClientEvent::LogsClose { stream_id } => {
            session.logs.close(stream_id);
        }
    }
}

type Reserved<Source> = anyhow::Result<(Arc<SocketStreams<Source>>, Reservation<Source>)>;

fn reserve<Source: StreamSource>(
    streams: &Arc<SocketStreams<Source>>,
    stream_id: u64,
    container_id: &str,
) -> Reserved<Source> {
    ensure!(is_valid_container_id(container_id), "Invalid container ID {container_id:?}");
    Ok((streams.clone(), streams.reserve(stream_id)?))
}

async fn serve_terminal(
    host: Arc<dyn ContainerHost>,
    socket: SocketRef,
    reserved: Reserved<Terminal>,
    stream_id: u64,
    container_id: String,
    size: TerminalSize,
    ack: AckSender,
) {
    let mut output = None;
    let opened = async {
        let (terminals, reservation) = reserved?;
        let terminal = reservation
            .open(async {
                let attachment = host.attach_terminal(&container_id, size).await?;
                output = Some(attachment.output);
                Ok(Terminal::drive(stream_id, attachment.control))
            })
            .await?;
        anyhow::Ok(terminal.map(|terminal| (terminals, terminal)))
    }
    .await;
    let (terminals, terminal) = match opened {
        Ok(Some(opened)) => opened,
        Ok(None) => return,
        Err(err) => {
            eprintln!("Failed to open a terminal in container {container_id}: {err:?}");
            return acknowledge(&socket, ack, Some("Failed to open the terminal"));
        }
    };
    acknowledge(&socket, ack, None);
    let output = output.expect("an opened terminal has output");
    let relayed = relay(output, |data| emit_with_ack(&socket, wire::TERMINAL_OUTPUT, &(stream_id, data)));
    match terminal.released.run_until_cancelled(relayed).await {
        None => return,
        Some(Ok(())) => {}
        Some(Err(err)) => eprintln!("Terminal {stream_id} stream failed: {err:?}"),
    }
    let exit_reason = terminal.released.run_until_cancelled(terminal.control.exit_reason());
    let reason = match exit_reason.await {
        None => return,
        Some(Ok(reason)) => reason,
        Some(Err(err)) => {
            eprintln!("Could not tell why terminal {stream_id} ended: {err:?}");
            "The terminal session ended".to_string()
        }
    };
    if terminals.close_source(stream_id, &terminal) {
        emit(&socket, wire::TERMINAL_CLOSED, &(stream_id, reason));
    }
}

async fn serve_logs(
    host: Arc<dyn ContainerHost>,
    socket: SocketRef,
    reserved: Reserved<LogSource>,
    stream_id: u64,
    container_id: String,
    ack: AckSender,
) {
    let mut lines = None;
    let opened = async {
        let (logs, reservation) = reserved?;
        let source = reservation
            .open(async {
                lines = Some(host.open_log_lines(&container_id).await?);
                Ok(LogSource { released: CancellationToken::new() })
            })
            .await?;
        anyhow::Ok(source.map(|source| (logs, source)))
    }
    .await;
    let (logs, source) = match opened {
        Ok(Some(opened)) => opened,
        Ok(None) => return,
        Err(err) => {
            eprintln!("Failed to stream the logs of container {container_id}: {err:?}");
            return acknowledge(&socket, ack, Some("Failed to connect to log stream"));
        }
    };
    acknowledge(&socket, ack, None);
    let lines = lines.expect("an opened log has lines");
    let relayed = relay(lines, |lines| emit_with_ack(&socket, wire::LOG_LINES, &(stream_id, lines)));
    let Some(ended) = source.released.run_until_cancelled(relayed).await else { return };
    if !logs.close_source(stream_id, &source) {
        return;
    }
    if let Err(err) = ended {
        eprintln!("The log stream of container {container_id} failed: {err:?}");
    }
    emit(&socket, wire::LOG_ENDED, &stream_id);
}

impl Terminal {
    fn drive(stream_id: u64, control: Arc<dyn TerminalControl>) -> Self {
        let (input, mut inputs) = unbounded_channel::<Bytes>();
        let (sizes, mut resizes) = unbounded_channel::<TerminalSize>();
        let released = CancellationToken::new();
        tokio::spawn(released.clone().run_until_cancelled_owned({
            let control = control.clone();
            async move {
                while let Some(data) = inputs.recv().await {
                    if let Err(err) = control.write(data).await {
                        eprintln!("Failed to write to terminal {stream_id}: {err:?}");
                        return;
                    }
                }
            }
        }));
        tokio::spawn(released.clone().run_until_cancelled_owned({
            let control = control.clone();
            async move {
                while let Some(size) = resizes.recv().await {
                    if let Err(err) = control.resize(size).await {
                        eprintln!("Failed to resize terminal {stream_id}: {err:?}");
                    }
                }
            }
        }));
        Terminal { control, input, sizes, released }
    }
}

#[async_trait]
impl StreamSource for Terminal {
    async fn dispose(&self) -> anyhow::Result<()> {
        self.released.cancel();
        self.control.dispose().await
    }
}

#[async_trait]
impl StreamSource for LogSource {
    async fn dispose(&self) -> anyhow::Result<()> {
        self.released.cancel();
        Ok(())
    }
}

fn acknowledge(socket: &SocketRef, ack: AckSender, error: Option<&str>) {
    if let Err(err) = ack.send(&error) {
        give_up_on(socket, err);
    }
}

fn emit(socket: &SocketRef, event: &str, data: &impl Serialize) {
    if let Err(err) = socket.emit(event, data) {
        give_up_on(socket, err);
    }
}

fn emit_with_ack<Data: Serialize>(
    socket: &SocketRef,
    event: &str,
    data: &Data,
) -> impl Future<Output = ()> + use<Data> {
    match socket.emit_with_ack::<_, IgnoredAny>(event, data) {
        Ok(acknowledged) => Either::Left(acknowledged.map(|_| ())),
        Err(err) => {
            give_up_on(socket, err);
            Either::Right(future::ready(()))
        }
    }
}

fn give_up_on(socket: &SocketRef, err: SendError) {
    match err {
        SendError::Socket(SocketError::Closed) => {}
        SendError::Socket(SocketError::InternalChannelFull) => {
            eprintln!("Disconnecting socket {}: it stopped reading", socket.id);
            socket.close_connection();
        }
        SendError::Serialize(err) => panic!("events serialize to JSON: {err}"),
    }
}

impl FromMessageParts<socketioxide::adapter::LocalAdapter> for Received {
    type Error = Infallible;

    fn from_message_parts(
        _socket: &Arc<Socket>,
        value: &mut WireValue,
        ack_id: &Option<i64>,
    ) -> Result<Self, Self::Error> {
        let packet = value.as_str().context("not a text packet");
        Ok(Received(packet.and_then(|packet| ClientEvent::parse(packet, ack_id.is_some()))))
    }
}

fn valid_size(size: TerminalSize) -> anyhow::Result<TerminalSize> {
    let valid = |dimension| (1..=MAX_TERMINAL_DIMENSION).contains(&dimension);
    ensure!(valid(size.cols) && valid(size.rows), "terminal size {}x{} is out of range", size.cols, size.rows);
    Ok(size)
}

impl ClientEvent {
    fn parse(packet: &str, expects_ack: bool) -> anyhow::Result<Self> {
        let mut arguments: Vec<Value> = serde_json::from_str(packet)?;
        ensure!(!arguments.is_empty(), "Rejected an event without a name");
        let name = arguments.remove(0);
        let name = name.as_str().context("Rejected an event whose name is not a string")?;
        Self::from_arguments(name, arguments, expects_ack).with_context(|| format!("Rejected '{name}'"))
    }

    fn from_arguments(name: &str, arguments: Vec<Value>, expects_ack: bool) -> anyhow::Result<Self> {
        fn typed<Arguments: DeserializeOwned>(arguments: Vec<Value>) -> anyhow::Result<Arguments> {
            Ok(serde_json::from_value(Value::Array(arguments))?)
        }
        let event = match name {
            wire::TERMINAL_OPEN => {
                let (stream_id, container_id, size) = typed(arguments)?;
                ClientEvent::TerminalOpen { stream_id, container_id, size: valid_size(size)? }
            }
            wire::TERMINAL_INPUT => {
                let (stream_id, data) = typed(arguments)?;
                ClientEvent::TerminalInput { stream_id, data }
            }
            wire::TERMINAL_RESIZE => {
                let (stream_id, size) = typed(arguments)?;
                ClientEvent::TerminalResize { stream_id, size: valid_size(size)? }
            }
            wire::TERMINAL_CLOSE => {
                let (stream_id,) = typed(arguments)?;
                ClientEvent::TerminalClose { stream_id }
            }
            wire::LOGS_OPEN => {
                let (stream_id, container_id) = typed(arguments)?;
                ClientEvent::LogsOpen { stream_id, container_id }
            }
            wire::LOGS_CLOSE => {
                let (stream_id,) = typed(arguments)?;
                ClientEvent::LogsClose { stream_id }
            }
            _ => bail!("unknown event"),
        };
        match (event.is_acknowledged(), expects_ack) {
            (true, false) => bail!("missing acknowledgement"),
            (false, true) => bail!("unexpected acknowledgement"),
            (true, true) | (false, false) => Ok(event),
        }
    }

    fn is_acknowledged(&self) -> bool {
        match self {
            ClientEvent::TerminalOpen { .. } | ClientEvent::LogsOpen { .. } => true,
            ClientEvent::TerminalInput { .. }
            | ClientEvent::TerminalResize { .. }
            | ClientEvent::TerminalClose { .. }
            | ClientEvent::LogsClose { .. } => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: TerminalSize = TerminalSize { cols: 80, rows: 24 };

    #[test]
    fn well_formed_messages_are_parsed() {
        let container_id = "abc".to_string();
        for (packet, expects_ack, event) in [
            (
                r#"["terminal-open",1,"abc",{"cols":80,"rows":24}]"#,
                true,
                ClientEvent::TerminalOpen { stream_id: 1, container_id: container_id.clone(), size: SIZE },
            ),
            (r#"["terminal-input",1,"ls\r"]"#, false, ClientEvent::TerminalInput { stream_id: 1, data: "ls\r".into() }),
            (
                r#"["terminal-resize",0,{"cols":80,"rows":24,"extra":1}]"#,
                false,
                ClientEvent::TerminalResize { stream_id: 0, size: SIZE },
            ),
            (r#"["terminal-close",1]"#, false, ClientEvent::TerminalClose { stream_id: 1 }),
            (r#"["logs-open",7,"abc"]"#, true, ClientEvent::LogsOpen { stream_id: 7, container_id }),
            (r#"["logs-close",7]"#, false, ClientEvent::LogsClose { stream_id: 7 }),
        ] {
            assert_eq!(ClientEvent::parse(packet, expects_ack).unwrap(), event);
        }
    }

    #[test]
    fn malformed_messages_are_rejected() {
        for (packet, expects_ack) in [
            (r#"["terminal-open",1,"abc",{"cols":0,"rows":24}]"#, true),
            (r#"["terminal-open",1,"abc",{"cols":80,"rows":1001}]"#, true),
            (r#"["terminal-open",1,"abc",{"cols":80,"rows":24}]"#, false),
            (r#"["terminal-open",-1,"abc",{"cols":80,"rows":24}]"#, true),
            (r#"["terminal-open",1.5,"abc",{"cols":80,"rows":24}]"#, true),
            (r#"["terminal-input",1,{"data":"x"}]"#, false),
            (r#"["terminal-input",1,{"_placeholder":true,"num":0}]"#, false),
            (r#"["terminal-input",1,"x"]"#, true),
            (r#"["terminal-input",1,"x","y"]"#, false),
            (r#"["terminal-input",1]"#, false),
            (r#"["terminal-close"]"#, false),
            (r#"["toString"]"#, false),
            (r#"["container-removed",{"id":"x"}]"#, false),
            (r#"[1]"#, false),
            (r#"[]"#, false),
        ] {
            assert!(ClientEvent::parse(packet, expects_ack).is_err(), "{packet}");
        }
    }

    fn headers(pairs: &[(axum::http::HeaderName, &str)]) -> HeaderMap {
        pairs.iter().map(|(name, value)| (name.clone(), value.parse().unwrap())).collect()
    }

    #[test]
    fn only_pages_of_the_same_host_are_same_origin() {
        for (origin, host, expected) in [
            (None, Some("crc.example"), true),
            (Some("https://crc.example"), Some("crc.example"), true),
            (Some("https://crc.example"), Some("crc.example:3000"), true),
            (Some("http://[::1]:80"), Some("[::1]:3000"), true),
            (Some("https://evil.example"), Some("crc.example"), false),
            (Some("null"), Some("crc.example"), false),
            (Some("file://"), Some("crc.example"), false),
            (Some("https://crc.example"), Some("a b"), false),
            (Some("https://crc.example"), None, false),
        ] {
            let pairs: Vec<_> =
                origin.map(|origin| (ORIGIN, origin)).into_iter().chain(host.map(|host| (HOST, host))).collect();
            assert_eq!(is_same_origin(&headers(&pairs)), expected, "{origin:?} at {host:?}");
        }
    }

    #[test]
    fn a_session_id_is_recognised_only_where_socketioxide_reads_it() {
        for (uri, expected) in [
            ("/socket.io/?EIO=4&transport=polling&sid=abc", true),
            ("/socket.io/?EIO=4&transport=polling&sid=", true),
            ("/socket.io/?EIO=4&transport=polling", false),
            ("/socket.io/?EIO=4&transport=polling&%73id=abc", false),
            ("/socket.io/", false),
        ] {
            assert_eq!(has_session_id(&uri.parse().unwrap()), expected, "{uri}");
        }
    }
}
