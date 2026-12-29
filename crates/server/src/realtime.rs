use std::collections::{HashMap, VecDeque};
use std::fmt::{self, Display};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, ensure};
use async_trait::async_trait;
use axum::Router;
use axum::extract::State;
use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket, WebSocketUpgrade, close_code};
use axum::http::header::{HOST, ORIGIN, USER_AGENT};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use bytes::Bytes;
use crc_protocol::{
    AppEvent, CLOSE_UNAUTHORIZED, ClientMessage, Hello, REALTIME_PATH, ServerMessage, StreamId, TerminalSize,
};
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use parking_lot::Mutex;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::mpsc::{Receiver, Sender, UnboundedReceiver, UnboundedSender, channel, unbounded_channel};
use tokio::sync::oneshot;
use tokio::time::{Instant, interval_at, timeout};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use url::Url;
use uuid::Uuid;

use crate::agents::{ContainerHost, TerminalControl};
use crate::connection_log::{ConnectionEntry, ConnectionEventKind, ConnectionLog};
use crate::socket_streams::{Reservation, SocketStreams, StreamSource, relay};
use crate::validation::is_valid_container_id;

const PING_INTERVAL: Duration = Duration::from_secs(10);
const SILENCE_LIMIT: Duration = Duration::from_secs(25);
const CLOSE_DEADLINE: Duration = Duration::from_secs(2);
const MAX_MESSAGE_BYTES: usize = 1_000_000;
const MAX_QUEUED_MESSAGES: usize = 4096;
const MAX_TERMINAL_DIMENSION: u16 = 1000;

pub type Authorize = Arc<dyn Fn(&HeaderMap) -> bool + Send + Sync>;

struct Terminal {
    control: Arc<dyn TerminalControl>,
    input: UnboundedSender<Bytes>,
    sizes: UnboundedSender<TerminalSize>,
}

struct OpenStream {
    terminal: Option<Terminal>,
    unacknowledged: Mutex<VecDeque<oneshot::Sender<()>>>,
    released: CancellationToken,
}

type Streams = Arc<SocketStreams<OpenStream>>;

struct Peer {
    outbox: Sender<Message>,
    stopped_reading: CancellationToken,
    streams: Streams,
}

struct Shared {
    authorize: Authorize,
    host: Arc<dyn ContainerHost>,
    connections: Arc<ConnectionLog>,
    peers: Mutex<HashMap<Uuid, Arc<Peer>>>,
    tasks: TaskTracker,
    closing: CancellationToken,
}

pub struct Realtime {
    shared: Arc<Shared>,
}

#[derive(Debug)]
enum End {
    ClosedByClient(u16),
    Lost(String),
    Silent,
    Malformed(anyhow::Error),
    StoppedReading,
    ShuttingDown,
}

impl Display for End {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            End::ClosedByClient(code) => write!(f, "closed by the client with {code}"),
            End::Lost(error) => write!(f, "connection lost: {error}"),
            End::Silent => write!(f, "nothing received for {} s", SILENCE_LIMIT.as_secs()),
            End::Malformed(_) => write!(f, "malformed message"),
            End::StoppedReading => write!(f, "the client stopped reading"),
            End::ShuttingDown => write!(f, "server shutting down"),
        }
    }
}

impl End {
    fn close_code(&self) -> u16 {
        match self {
            End::ClosedByClient(_) | End::Lost(_) => close_code::NORMAL,
            End::Silent | End::StoppedReading => close_code::AGAIN,
            End::Malformed(_) => close_code::POLICY,
            End::ShuttingDown => close_code::RESTART,
        }
    }
}

impl Realtime {
    pub fn new(authorize: Authorize, host: Arc<dyn ContainerHost>, connections: Arc<ConnectionLog>) -> Self {
        Realtime {
            shared: Arc::new(Shared {
                authorize,
                host,
                connections,
                peers: Mutex::default(),
                tasks: TaskTracker::new(),
                closing: CancellationToken::new(),
            }),
        }
    }

    pub fn attach(&self, router: Router) -> Router {
        router.merge(Router::new().route(REALTIME_PATH, any(accept)).with_state(self.shared.clone()))
    }

    pub async fn forward(&self, mut events: UnboundedReceiver<AppEvent>) {
        while let Some(event) = events.recv().await {
            let encoded = encode(&ServerMessage::App(Box::new(event)));
            for peer in self.shared.peers.lock().values() {
                peer.send_encoded(encoded.clone());
            }
        }
    }

    pub async fn close(&self) {
        self.shared.closing.cancel();
        self.shared.tasks.close();
        self.shared.tasks.wait().await;
    }
}

fn encode(message: &ServerMessage) -> Utf8Bytes {
    serde_json::to_string(message).expect("messages serialize to JSON").into()
}

impl Peer {
    fn send(&self, message: &ServerMessage) {
        self.send_encoded(encode(message));
    }

    fn send_encoded(&self, encoded: Utf8Bytes) {
        if let Err(TrySendError::Full(_)) = self.outbox.try_send(Message::Text(encoded)) {
            self.stopped_reading.cancel();
        }
    }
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

async fn accept(State(shared): State<Arc<Shared>>, headers: HeaderMap, upgrade: WebSocketUpgrade) -> Response {
    let user_agent = user_agent(&headers);
    if !is_same_origin(&headers) {
        shared.refuse("another site's page", user_agent);
        return StatusCode::FORBIDDEN.into_response();
    }
    if shared.closing.is_cancelled() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let authorized = (shared.authorize)(&headers);
    let unfinished = shared.tasks.token();
    upgrade
        .max_message_size(MAX_MESSAGE_BYTES)
        .max_frame_size(MAX_MESSAGE_BYTES)
        .on_failed_upgrade(|err| eprintln!("A WebSocket handshake was not completed: {err}"))
        .on_upgrade(move |socket| async move {
            let _unfinished = unfinished;
            let (mut sink, mut messages) = socket.split();
            let code = if authorized {
                shared.serve(&mut sink, &mut messages, user_agent).await.close_code()
            } else {
                shared.refuse("unauthorized", user_agent);
                CLOSE_UNAUTHORIZED
            };
            say_goodbye(sink, messages, code).await;
        })
}

async fn say_goodbye(mut sink: SplitSink<WebSocket, Message>, mut messages: SplitStream<WebSocket>, code: u16) {
    let goodbye = async {
        sink.send(Message::Close(Some(CloseFrame { code, reason: Utf8Bytes::default() }))).await.ok();
        while let Some(Ok(_)) = messages.next().await {}
    };
    timeout(CLOSE_DEADLINE, goodbye).await.ok();
}

async fn receive(messages: &mut SplitStream<WebSocket>) -> Result<ClientMessage, End> {
    loop {
        let message = timeout(SILENCE_LIMIT, messages.next()).await.map_err(|_| End::Silent)?;
        match message {
            None => return Err(End::Lost("the stream ended".to_string())),
            Some(Err(err)) => return Err(End::Lost(err.to_string())),
            Some(Ok(Message::Text(text))) => {
                return serde_json::from_str(&text).map_err(|err| End::Malformed(err.into()));
            }
            Some(Ok(Message::Binary(_))) => return Err(End::Malformed(anyhow!("a binary message"))),
            Some(Ok(Message::Close(frame))) => {
                return Err(End::ClosedByClient(frame.map_or(close_code::STATUS, |frame| frame.code)));
            }
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
        }
    }
}

async fn send_queued(sink: &mut SplitSink<WebSocket, Message>, mut queue: Receiver<Message>) -> End {
    let mut pings = interval_at(Instant::now() + PING_INTERVAL, PING_INTERVAL);
    loop {
        let message = tokio::select! {
            Some(message) = queue.recv() => message,
            _ = pings.tick() => Message::Ping(Bytes::new()),
        };
        if let Err(err) = sink.send(message).await {
            return End::Lost(err.to_string());
        }
    }
}

impl Shared {
    fn refuse(&self, reason: &str, user_agent: Option<String>) {
        self.connections.add(ConnectionEntry {
            event: ConnectionEventKind::Refused,
            socket_id: None,
            reason: Some(reason.to_string()),
            user_agent,
            hello: None,
        });
    }

    async fn serve(
        self: &Arc<Self>,
        sink: &mut SplitSink<WebSocket, Message>,
        messages: &mut SplitStream<WebSocket>,
        user_agent: Option<String>,
    ) -> End {
        let hello = match self.closing.run_until_cancelled(receive(messages)).await {
            Some(Ok(ClientMessage::Hello(hello))) => hello,
            unexpected => {
                let end = match unexpected {
                    None => End::ShuttingDown,
                    Some(Ok(_)) => End::Malformed(anyhow!("the first message was not a hello")),
                    Some(Err(end)) => end,
                };
                self.refuse(&format!("{end} before saying hello"), user_agent);
                return end;
            }
        };

        let id = Uuid::new_v4();
        let describe = |event, reason: Option<String>, hello: Option<Hello>| ConnectionEntry {
            event,
            socket_id: Some(id.to_string()),
            reason,
            user_agent: user_agent.clone(),
            hello,
        };
        self.connections.add(describe(ConnectionEventKind::Connect, None, Some(hello.clone())));
        let (outbox, queue) = channel(MAX_QUEUED_MESSAGES);
        let peer = Arc::new(Peer {
            outbox,
            stopped_reading: CancellationToken::new(),
            streams: SocketStreams::new(self.tasks.clone()),
        });
        self.peers.lock().insert(id, peer.clone());
        peer.send(&ServerMessage::Welcome);

        let end = tokio::select! {
            biased;
            () = self.closing.cancelled() => End::ShuttingDown,
            () = peer.stopped_reading.cancelled() => End::StoppedReading,
            end = self.answer(&peer, messages) => end,
            end = send_queued(sink, queue) => end,
        };

        if let End::Malformed(err) = &end {
            eprintln!("Disconnecting socket {id}: {err:#}");
        }
        self.peers.lock().remove(&id);
        self.connections.add(describe(ConnectionEventKind::Disconnect, Some(end.to_string()), Some(hello)));
        peer.streams.close_all();
        end
    }

    async fn answer(&self, peer: &Arc<Peer>, messages: &mut SplitStream<WebSocket>) -> End {
        loop {
            let handled = match receive(messages).await {
                Ok(message) => self.handle(peer, message).map_err(End::Malformed),
                Err(end) => Err(end),
            };
            if let Err(end) = handled {
                return end;
            }
        }
    }

    fn handle(&self, peer: &Arc<Peer>, message: ClientMessage) -> anyhow::Result<()> {
        let streams = &peer.streams;
        match message {
            ClientMessage::Hello(_) => return Err(anyhow!("a second hello")),
            ClientMessage::Heartbeat => peer.send(&ServerMessage::Heartbeat),
            ClientMessage::TerminalOpen { stream_id, container_id, size } => {
                let size = valid_size(size)?;
                let reserved = reserve(streams, stream_id, &container_id);
                tokio::spawn(serve_terminal(self.host.clone(), peer.clone(), reserved, stream_id, container_id, size));
            }
            ClientMessage::TerminalInput { stream_id, data } => {
                if let Some(OpenStream { terminal: Some(terminal), .. }) = streams.get(stream_id).as_deref() {
                    terminal.input.send(data.into()).ok();
                }
            }
            ClientMessage::TerminalResize { stream_id, size } => {
                let size = valid_size(size)?;
                if let Some(OpenStream { terminal: Some(terminal), .. }) = streams.get(stream_id).as_deref() {
                    terminal.sizes.send(size).ok();
                }
            }
            ClientMessage::LogsOpen { stream_id, container_id } => {
                let reserved = reserve(streams, stream_id, &container_id);
                tokio::spawn(serve_logs(self.host.clone(), peer.clone(), reserved, stream_id, container_id));
            }
            ClientMessage::TerminalClose { stream_id } | ClientMessage::LogsClose { stream_id } => {
                streams.close(stream_id);
            }
            ClientMessage::Received { stream_id } => {
                if let Some(stream) = streams.get(stream_id) {
                    stream.acknowledge();
                }
            }
        }
        Ok(())
    }
}

fn reserve(streams: &Streams, stream_id: StreamId, container_id: &str) -> anyhow::Result<Reservation<OpenStream>> {
    ensure!(is_valid_container_id(container_id), "Invalid container ID {container_id:?}");
    streams.reserve(stream_id)
}

async fn serve_terminal(
    host: Arc<dyn ContainerHost>,
    peer: Arc<Peer>,
    reserved: anyhow::Result<Reservation<OpenStream>>,
    stream_id: StreamId,
    container_id: String,
    size: TerminalSize,
) {
    let mut opened = None;
    let stream = async {
        let attach = async {
            let attachment = host.attach_terminal(&container_id, size).await?;
            opened = Some((attachment.output, attachment.control.clone()));
            Ok(OpenStream::terminal(stream_id, attachment.control))
        };
        reserved?.open(attach).await
    }
    .await;
    let stream = match stream {
        Ok(Some(stream)) => stream,
        Ok(None) => return,
        Err(err) => {
            eprintln!("Failed to open a terminal in container {container_id}: {err:?}");
            let reason = "Failed to open the terminal".to_string();
            return peer.send(&ServerMessage::StreamFailed { stream_id, reason });
        }
    };
    peer.send(&ServerMessage::TerminalOpened { stream_id });
    let (output, control) = opened.expect("an opened terminal has output");
    let relayed =
        relay(output, |data| stream.send(&peer, &ServerMessage::TerminalOutput { stream_id, data: data.into() }));
    match stream.released.run_until_cancelled(relayed).await {
        None => return,
        Some(Ok(())) => {}
        Some(Err(err)) => eprintln!("Terminal {stream_id} stream failed: {err:?}"),
    }
    let reason = match stream.released.run_until_cancelled(control.exit_reason()).await {
        None => return,
        Some(Ok(reason)) => reason,
        Some(Err(err)) => {
            eprintln!("Could not tell why terminal {stream_id} ended: {err:?}");
            "The terminal session ended".to_string()
        }
    };
    if peer.streams.close_source(stream_id, &stream) {
        peer.send(&ServerMessage::TerminalClosed { stream_id, reason });
    }
}

async fn serve_logs(
    host: Arc<dyn ContainerHost>,
    peer: Arc<Peer>,
    reserved: anyhow::Result<Reservation<OpenStream>>,
    stream_id: StreamId,
    container_id: String,
) {
    let mut lines = None;
    let stream = async {
        let follow = async {
            lines = Some(host.open_log_lines(&container_id).await?);
            Ok(OpenStream::new(None))
        };
        reserved?.open(follow).await
    }
    .await;
    let stream = match stream {
        Ok(Some(stream)) => stream,
        Ok(None) => return,
        Err(err) => {
            eprintln!("Failed to stream the logs of container {container_id}: {err:?}");
            let reason = "Failed to connect to log stream".to_string();
            return peer.send(&ServerMessage::StreamFailed { stream_id, reason });
        }
    };
    peer.send(&ServerMessage::LogsOpened { stream_id });
    let lines = lines.expect("an opened log has lines");
    let relayed = relay(lines, |lines| stream.send(&peer, &ServerMessage::LogLines { stream_id, lines }));
    let Some(ended) = stream.released.run_until_cancelled(relayed).await else { return };
    if !peer.streams.close_source(stream_id, &stream) {
        return;
    }
    if let Err(err) = ended {
        eprintln!("The log stream of container {container_id} failed: {err:?}");
    }
    peer.send(&ServerMessage::LogEnded { stream_id });
}

impl OpenStream {
    fn new(terminal: Option<Terminal>) -> Self {
        OpenStream { terminal, unacknowledged: Mutex::default(), released: CancellationToken::new() }
    }

    fn terminal(stream_id: StreamId, control: Arc<dyn TerminalControl>) -> Self {
        let (input, mut inputs) = unbounded_channel::<Bytes>();
        let (sizes, mut resizes) = unbounded_channel::<TerminalSize>();
        let stream = OpenStream::new(Some(Terminal { control: control.clone(), input, sizes }));
        tokio::spawn(stream.released.clone().run_until_cancelled_owned({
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
        tokio::spawn(stream.released.clone().run_until_cancelled_owned(async move {
            while let Some(size) = resizes.recv().await {
                if let Err(err) = control.resize(size).await {
                    eprintln!("Failed to resize terminal {stream_id}: {err:?}");
                }
            }
        }));
        stream
    }

    fn send(&self, peer: &Peer, message: &ServerMessage) -> oneshot::Receiver<()> {
        let (acknowledge, acknowledged) = oneshot::channel();
        self.unacknowledged.lock().push_back(acknowledge);
        peer.send(message);
        acknowledged
    }

    fn acknowledge(&self) {
        if let Some(acknowledge) = self.unacknowledged.lock().pop_front() {
            acknowledge.send(()).ok();
        }
    }
}

#[async_trait]
impl StreamSource for OpenStream {
    async fn dispose(&self) -> anyhow::Result<()> {
        self.released.cancel();
        match &self.terminal {
            Some(terminal) => terminal.control.dispose().await,
            None => Ok(()),
        }
    }
}

fn valid_size(size: TerminalSize) -> anyhow::Result<TerminalSize> {
    let valid = |dimension| (1..=MAX_TERMINAL_DIMENSION).contains(&dimension);
    ensure!(valid(size.cols) && valid(size.rows), "terminal size {}x{} is out of range", size.cols, size.rows);
    Ok(size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_sizes_out_of_range_are_rejected() {
        for (cols, rows, expected) in [(80, 24, true), (1000, 1, true), (0, 24, false), (80, 1001, false)] {
            assert_eq!(valid_size(TerminalSize { cols, rows }).is_ok(), expected, "{cols}x{rows}");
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
}
