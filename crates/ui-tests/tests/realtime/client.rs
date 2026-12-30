use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crc_protocol::{AppEvent, ClientMessage, REALTIME_PATH, ServerMessage, StreamId, TerminalSize};
use crc_ui_tests::stub::Stub;
use crc_ui_tests::until;
use futures_util::{SinkExt, StreamExt};
use parking_lot::Mutex;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderName, HeaderValue};
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::{Error, Message};

use crate::CONTAINER_ID;

pub const SIZE: TerminalSize = TerminalSize { cols: 80, rows: 24 };
const CLOSED_WITHOUT_A_CODE: u16 = 1006;

#[derive(Default)]
struct Seen {
    messages: Vec<ServerMessage>,
    close_code: Option<u16>,
}

pub struct Client {
    outbox: UnboundedSender<Message>,
    seen: Arc<Mutex<Seen>>,
    acknowledging: Arc<AtomicBool>,
}

fn encode(message: &ClientMessage) -> Message {
    Message::text(serde_json::to_string(message).unwrap())
}

impl Client {
    pub async fn connect(stub: &Stub, headers: &[(&'static str, &str)]) -> Result<Self, u16> {
        let mut request = format!("ws://{}{REALTIME_PATH}", stub.address()).into_client_request().unwrap();
        for (name, value) in headers {
            request.headers_mut().insert(HeaderName::from_static(name), HeaderValue::from_str(value).unwrap());
        }
        let (socket, _) = connect_async(request).await.map_err(|err| match err {
            Error::Http(response) => response.status().as_u16(),
            err => panic!("the handshake failed: {err}"),
        })?;
        let (mut sink, mut messages) = socket.split();
        let (outbox, mut queue) = unbounded_channel::<Message>();
        let seen: Arc<Mutex<Seen>> = Arc::default();
        let acknowledging = Arc::new(AtomicBool::new(true));
        tokio::spawn(async move {
            while let Some(message) = queue.recv().await {
                if sink.send(message).await.is_err() {
                    return;
                }
            }
        });
        tokio::spawn({
            let (outbox, seen, acknowledging) = (outbox.downgrade(), seen.clone(), acknowledging.clone());
            async move {
                let mut close_code = CLOSED_WITHOUT_A_CODE;
                while let Some(Ok(message)) = messages.next().await {
                    match message {
                        Message::Text(text) => {
                            let message: ServerMessage = serde_json::from_str(&text).unwrap();
                            if let ServerMessage::TerminalOutput { stream_id, .. }
                            | ServerMessage::LogLines { stream_id, .. } = message
                                && acknowledging.load(Ordering::SeqCst)
                                && let Some(outbox) = outbox.upgrade()
                            {
                                outbox.send(encode(&ClientMessage::Received { stream_id })).ok();
                            }
                            seen.lock().messages.push(message);
                        }
                        Message::Close(Some(frame)) => close_code = frame.code.into(),
                        _ => {}
                    }
                }
                seen.lock().close_code = Some(close_code);
            }
        });
        Ok(Client { outbox, seen, acknowledging })
    }

    pub async fn connected_with(stub: &Stub, headers: &[(&'static str, &str)]) -> Self {
        let client = Client::connect(stub, headers).await.expect("the handshake completes");
        until("the welcome", || !client.received().is_empty() || client.close_code().is_some()).await;
        assert_eq!(client.received(), [ServerMessage::Welcome]);
        assert_eq!(client.close_code(), None);
        client
    }

    pub async fn connected(stub: &Stub) -> Self {
        Client::connected_with(stub, &[]).await
    }

    pub fn stop_acknowledging(&self) {
        self.acknowledging.store(false, Ordering::SeqCst);
    }

    pub fn send(&self, message: ClientMessage) {
        self.send_raw(encode(&message));
    }

    pub fn send_raw(&self, message: Message) {
        self.outbox.send(message).expect("the client can still send");
    }

    pub fn close(&self, code: u16) {
        self.send_raw(Message::Close(Some(CloseFrame { code: code.into(), reason: "".into() })));
    }

    pub fn received(&self) -> Vec<ServerMessage> {
        self.seen.lock().messages.clone()
    }

    pub fn close_code(&self) -> Option<u16> {
        self.seen.lock().close_code
    }

    pub async fn closed(&self) -> u16 {
        until("the connection to close", || self.close_code().is_some()).await;
        self.close_code().unwrap()
    }

    fn pick<T>(&self, pick: impl FnMut(ServerMessage) -> Option<T>) -> Vec<T> {
        self.received().into_iter().filter_map(pick).collect()
    }

    pub fn app_events(&self) -> Vec<AppEvent> {
        self.pick(|message| if let ServerMessage::App(event) = message { Some(*event) } else { None })
    }

    pub fn removed_containers(&self) -> Vec<String> {
        let removed = |event| match event {
            AppEvent::ContainerRemoved(removed) => removed.id,
            other => panic!("unexpected {other:?}"),
        };
        self.app_events().into_iter().map(removed).collect()
    }

    pub fn output_chunks(&self) -> Vec<(StreamId, Vec<u8>)> {
        self.pick(|message| match message {
            ServerMessage::TerminalOutput { stream_id, data } => Some((stream_id, data)),
            _ => None,
        })
    }

    pub fn output(&self) -> Vec<(StreamId, String)> {
        let text = |(stream_id, data)| (stream_id, String::from_utf8(data).unwrap());
        self.output_chunks().into_iter().map(text).collect()
    }

    pub fn log_lines(&self) -> Vec<(StreamId, Vec<String>)> {
        self.pick(|message| match message {
            ServerMessage::LogLines { stream_id, lines } => Some((stream_id, lines)),
            _ => None,
        })
    }

    async fn opened(&self, message: ClientMessage, wanted: StreamId) -> Result<(), String> {
        let seen = self.received().len();
        self.send(message);
        let answer = || {
            self.received().into_iter().skip(seen).find_map(|message| match message {
                ServerMessage::TerminalOpened { stream_id } | ServerMessage::LogsOpened { stream_id }
                    if stream_id == wanted =>
                {
                    Some(Ok(()))
                }
                ServerMessage::StreamFailed { stream_id, reason } if stream_id == wanted => Some(Err(reason)),
                _ => None,
            })
        };
        until("the stream to open or fail", || answer().is_some()).await;
        answer().unwrap()
    }

    pub async fn open_terminal_in(&self, container_id: &str, stream_id: StreamId) -> Result<(), String> {
        let message = ClientMessage::TerminalOpen { stream_id, container_id: container_id.into(), size: SIZE };
        self.opened(message, stream_id).await
    }

    pub async fn open_terminal(&self, stream_id: StreamId) -> Result<(), String> {
        self.open_terminal_in(CONTAINER_ID, stream_id).await
    }

    pub async fn open_logs_in(&self, container_id: &str, stream_id: StreamId) -> Result<(), String> {
        self.opened(ClientMessage::LogsOpen { stream_id, container_id: container_id.into() }, stream_id).await
    }

    pub async fn open_logs(&self, stream_id: StreamId) -> Result<(), String> {
        self.open_logs_in(CONTAINER_ID, stream_id).await
    }
}
