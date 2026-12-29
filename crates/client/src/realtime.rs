use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

use codee::string::JsonSerdeCodec;
use crc_protocol::{
    AppEvent, CLOSE_UNAUTHORIZED, ClientMessage, Hello, REALTIME_PATH, ServerMessage, StreamId, TerminalSize,
};
use gloo_events::EventListener;
use gloo_timers::callback::{Interval, Timeout};
use js_sys::{Date, Function, Math, Uint8Array};
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_use_websocket::{
    ConnectionReadyState, ReconnectLimit, UseWebSocketError, UseWebSocketOptions, UseWebSocketReturn,
    use_websocket_with_options,
};
use wasm_bindgen::prelude::*;

use crate::api;
use crate::browser::keep_until_cleanup;
use crate::recovery::{Phase, Recovery, Replacement};

const HEARTBEAT_INTERVAL_MS: u64 = 5000;
const RECONNECT_INTERVAL_MS: u64 = 1000;
const CHECK_INTERVAL_MS: u32 = 1000;
const TERMINAL_RETRY_MS: u32 = 3000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionState {
    Connected,
    Disconnected,
    Stuck,
    Refused,
}

enum Notice<'a> {
    Connected,
    NotConnected,
    Message(&'a ServerMessage),
}

type Handler = Rc<dyn Fn(&Notice)>;

struct Socket {
    ready_state: Signal<ConnectionReadyState>,
    open: Box<dyn Fn()>,
    close: Box<dyn Fn()>,
    send: Box<dyn Fn(&ClientMessage)>,
}

struct PageHistory {
    id: String,
    connections: Cell<u32>,
    last_end: RefCell<Option<String>>,
    hung_handshakes: Cell<u32>,
    hidden_since: Cell<Option<i64>>,
    hidden_ms: Cell<i64>,
}

struct Connection {
    socket: OnceCell<Socket>,
    state: Cell<ConnectionState>,
    recovery: RefCell<Recovery>,
    page: PageHistory,
    handlers: RefCell<Vec<(u32, Handler)>>,
    last_handler_id: Cell<u32>,
    last_stream_id: Cell<StreamId>,
}

#[derive(Clone, Copy)]
struct SharedConnection(StoredValue<Rc<Connection>, LocalStorage>);

fn now() -> i64 {
    Date::now() as i64
}

impl PageHistory {
    fn new() -> Self {
        PageHistory {
            id: format!("{:08x}", (Math::random() * f64::from(u32::MAX)) as u32),
            connections: Cell::new(0),
            last_end: RefCell::new(None),
            hung_handshakes: Cell::new(0),
            hidden_since: Cell::new(document().hidden().then(now)),
            hidden_ms: Cell::new(0),
        }
    }

    fn visibility_changed(&self) {
        self.count_hidden_time();
        self.hidden_since.set(document().hidden().then(now));
    }

    fn count_hidden_time(&self) {
        if let Some(since) = self.hidden_since.take() {
            self.hidden_ms.set(self.hidden_ms.get() + (now() - since).max(0));
        }
    }

    fn ended(&self, how: String) {
        self.last_end.borrow_mut().get_or_insert(how);
    }

    fn hello(&self) -> Hello {
        self.visibility_changed();
        self.connections.set(self.connections.get() + 1);
        Hello {
            page_id: self.id.clone(),
            page_connections: self.connections.get(),
            last_end: self.last_end.take(),
            hung_handshakes: self.hung_handshakes.take(),
            hidden_ms: self.hidden_ms.take().unsigned_abs(),
        }
    }
}

impl Connection {
    fn socket(&self) -> &Socket {
        self.socket.get().expect("the socket is set up before anything uses it")
    }

    fn is_connected(&self) -> bool {
        self.state.get() == ConnectionState::Connected
    }

    fn send(&self, message: &ClientMessage) {
        if self.is_connected() {
            (self.socket().send)(message);
        }
    }

    fn next_stream_id(&self) -> StreamId {
        self.last_stream_id.set(self.last_stream_id.get() + 1);
        self.last_stream_id.get()
    }

    fn notify(&self, notice: &Notice) {
        let handlers = self.handlers.borrow().clone();
        for (id, handler) in handlers {
            if self.handlers.borrow().iter().any(|(listening, _)| *listening == id) {
                handler(notice);
            }
        }
    }

    fn not_connected(&self, state: ConnectionState) {
        self.state.set(state);
        self.notify(&Notice::NotConnected);
    }

    fn opened(&self) {
        self.recovery.borrow_mut().heard(now());
        (self.socket().send)(&ClientMessage::Hello(self.page.hello()));
    }

    fn received(&self, message: &ServerMessage) {
        self.recovery.borrow_mut().heard(now());
        if *message == ServerMessage::Welcome {
            self.state.set(ConnectionState::Connected);
            self.notify(&Notice::Connected);
        } else {
            self.notify(&Notice::Message(message));
        }
    }

    fn closed(&self, code: u16) {
        self.recovery.borrow_mut().heard(now());
        self.page.ended(format!("closed with {code}"));
        if code == CLOSE_UNAUTHORIZED {
            (self.socket().close)();
            self.not_connected(ConnectionState::Refused);
        } else {
            self.not_connected(ConnectionState::Disconnected);
        }
    }

    fn replace(&self, why: Replacement) {
        self.page.ended(match why {
            Replacement::HungHandshake => "the handshake hung".to_owned(),
            Replacement::Silent => "the server went silent".to_owned(),
            Replacement::Stale => "stale when the page returned".to_owned(),
        });
        if why == Replacement::HungHandshake {
            self.page.hung_handshakes.set(self.page.hung_handshakes.get() + 1);
        }
        self.recovery.borrow_mut().opening(now());
        (self.socket().open)();
        if self.is_connected() {
            self.not_connected(ConnectionState::Disconnected);
        }
    }

    fn phase(&self) -> Phase {
        match self.socket().ready_state.get_untracked() {
            ConnectionReadyState::Connecting => Phase::Handshaking,
            ConnectionReadyState::Open => Phase::Open,
            ConnectionReadyState::Closing | ConnectionReadyState::Closed => Phase::Closed,
        }
    }

    fn check(self: &Rc<Self>) {
        if document().hidden() || self.state.get() == ConnectionState::Refused {
            return;
        }
        let phase = self.phase();
        let Some(why) = self.recovery.borrow_mut().while_visible(now(), phase) else { return };
        self.replace(why);
        if self.recovery.borrow().handshakes_keep_hanging() {
            let connection = self.clone();
            spawn_local(async move {
                let server_answers = api::fetch_build_id().await.is_ok();
                if server_answers && connection.recovery.borrow().handshakes_keep_hanging() {
                    connection.not_connected(ConnectionState::Stuck);
                }
            });
        }
    }

    fn page_returned(&self) {
        if document().hidden() || self.state.get() == ConnectionState::Refused {
            return;
        }
        let stale = self.recovery.borrow_mut().on_return(now());
        if let Some(why) = stale {
            self.replace(why);
        }
    }
}

pub fn provide_connection() {
    let shared = StoredValue::new_local(Rc::new(Connection {
        socket: OnceCell::new(),
        state: Cell::new(ConnectionState::Disconnected),
        recovery: RefCell::new(Recovery::new(now())),
        page: PageHistory::new(),
        handlers: RefCell::default(),
        last_handler_id: Cell::new(0),
        last_stream_id: Cell::new(0),
    }));
    let options = UseWebSocketOptions::default()
        .immediate(false)
        .reconnect_limit(ReconnectLimit::Infinite)
        .reconnect_interval(RECONNECT_INTERVAL_MS)
        .heartbeat::<ClientMessage, JsonSerdeCodec>(HEARTBEAT_INTERVAL_MS)
        .on_open(move |_| shared.get_value().opened())
        .on_message(move |message: &ServerMessage| shared.get_value().received(message))
        .on_close(move |event| shared.get_value().closed(event.code()))
        .on_error(|error| match error {
            UseWebSocketError::Event(_) => {}
            error => leptos::logging::error!("Invalid message: {error}"),
        });
    let UseWebSocketReturn { ready_state, open, close, send, .. } =
        use_websocket_with_options::<ClientMessage, ServerMessage, JsonSerdeCodec, _, _>(REALTIME_PATH, options);
    let connection = shared.get_value();
    let socket = Socket { ready_state, open: Box::new(open), close: Box::new(close), send: Box::new(send) };
    assert!(connection.socket.set(socket).is_ok(), "the socket is set up once");
    (connection.socket().open)();

    keep_until_cleanup(Interval::new(CHECK_INTERVAL_MS, {
        let connection = connection.clone();
        move || connection.check()
    }));
    keep_until_cleanup(EventListener::new(&document(), "visibilitychange", {
        let connection = connection.clone();
        move |_| {
            connection.page.visibility_changed();
            connection.page_returned();
        }
    }));
    keep_until_cleanup(["pageshow", "online"].map(|event| {
        let connection = connection.clone();
        EventListener::new(&window(), event, move |_| connection.page_returned())
    }));
    provide_context(SharedConnection(shared));
}

fn use_connection() -> Rc<Connection> {
    expect_context::<SharedConnection>().0.get_value()
}

pub struct Listener {
    connection: Rc<Connection>,
    id: u32,
}

impl Listener {
    fn new(connection: &Rc<Connection>, handle: impl Fn(&Notice) + 'static) -> Self {
        let id = connection.last_handler_id.get() + 1;
        connection.last_handler_id.set(id);
        connection.handlers.borrow_mut().push((id, Rc::new(handle)));
        Listener { connection: connection.clone(), id }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.connection.handlers.borrow_mut().retain(|(id, _)| *id != self.id);
    }
}

pub fn watch_connection_state(on_state: impl Fn(ConnectionState) + 'static) -> Listener {
    let connection = use_connection();
    on_state(connection.state.get());
    let watched = connection.clone();
    Listener::new(&connection, move |notice| match notice {
        Notice::Connected | Notice::NotConnected => on_state(watched.state.get()),
        Notice::Message(_) => {}
    })
}

pub fn subscribe_to_events(on_event: impl Fn(AppEvent) + 'static, on_reconnect: impl Fn() + 'static) -> Listener {
    Listener::new(&use_connection(), move |notice| match notice {
        Notice::Connected => on_reconnect(),
        Notice::Message(ServerMessage::App(event)) => on_event((**event).clone()),
        Notice::NotConnected | Notice::Message(_) => {}
    })
}

pub enum LogEvent {
    Opened,
    Lines(Vec<String>),
    Ended,
    Unavailable(String),
}

struct Logs {
    connection: Rc<Connection>,
    id: Cell<StreamId>,
    container_id: String,
    on_event: Box<dyn Fn(LogEvent)>,
}

pub struct LogStream {
    logs: Rc<Logs>,
    _listener: Listener,
}

impl Logs {
    fn open(&self) {
        let stream_id = self.connection.next_stream_id();
        self.id.set(stream_id);
        self.connection.send(&ClientMessage::LogsOpen { stream_id, container_id: self.container_id.clone() });
    }

    fn handle(&self, message: &ServerMessage) {
        let current = self.id.get();
        match message {
            ServerMessage::LogsOpened { stream_id } if *stream_id == current => (self.on_event)(LogEvent::Opened),
            ServerMessage::LogLines { stream_id, lines } if *stream_id == current => {
                self.connection.send(&ClientMessage::Received { stream_id: current });
                (self.on_event)(LogEvent::Lines(lines.clone()));
            }
            ServerMessage::LogEnded { stream_id } if *stream_id == current => (self.on_event)(LogEvent::Ended),
            ServerMessage::StreamFailed { stream_id, reason } if *stream_id == current => {
                (self.on_event)(LogEvent::Unavailable(reason.clone()));
            }
            _ => {}
        }
    }
}

pub fn open_logs(container_id: String, on_event: impl Fn(LogEvent) + 'static) -> LogStream {
    let connection = use_connection();
    let logs =
        Rc::new(Logs { connection: connection.clone(), id: Cell::new(0), container_id, on_event: Box::new(on_event) });
    let listener = Listener::new(&connection, {
        let logs = logs.clone();
        move |notice| match notice {
            Notice::Connected => logs.open(),
            Notice::NotConnected => {
                (logs.on_event)(LogEvent::Unavailable("Failed to connect to log stream".to_owned()));
            }
            Notice::Message(message) => logs.handle(message),
        }
    });
    if connection.is_connected() {
        logs.open();
    }
    LogStream { logs, _listener: listener }
}

impl Drop for LogStream {
    fn drop(&mut self) {
        self.logs.connection.send(&ClientMessage::LogsClose { stream_id: self.logs.id.get() });
        self.logs.id.set(0);
    }
}

pub enum TerminalEvent {
    Opened,
    Output { data: Uint8Array, processed: Function },
    Unavailable(String),
}

struct TerminalStream {
    connection: Rc<Connection>,
    id: Cell<StreamId>,
    container_id: String,
    size: Box<dyn Fn() -> TerminalSize>,
    on_event: Box<dyn Fn(TerminalEvent)>,
    retry: RefCell<Option<Timeout>>,
}

impl TerminalStream {
    fn open(&self) {
        self.retry.take();
        if !self.connection.is_connected() {
            return;
        }
        let stream_id = self.connection.next_stream_id();
        self.id.set(stream_id);
        self.connection.send(&ClientMessage::TerminalOpen {
            stream_id,
            container_id: self.container_id.clone(),
            size: (self.size)(),
        });
    }

    fn unavailable(self: &Rc<Self>, reason: String) {
        (self.on_event)(TerminalEvent::Unavailable(reason));
        let stream = self.clone();
        *self.retry.borrow_mut() = Some(Timeout::new(TERMINAL_RETRY_MS, move || stream.open()));
    }

    fn resize(&self, size: TerminalSize) {
        self.connection.send(&ClientMessage::TerminalResize { stream_id: self.id.get(), size });
    }

    fn handle(self: &Rc<Self>, message: &ServerMessage) {
        let current = self.id.get();
        match message {
            ServerMessage::TerminalOpened { stream_id } if *stream_id == current => {
                (self.on_event)(TerminalEvent::Opened);
                self.resize((self.size)());
            }
            ServerMessage::TerminalOutput { stream_id, data } if *stream_id == current => {
                let connection = self.connection.clone();
                let processed =
                    Closure::once_into_js(move || connection.send(&ClientMessage::Received { stream_id: current }));
                let data = Uint8Array::from(data.as_slice());
                (self.on_event)(TerminalEvent::Output { data, processed: processed.unchecked_into() });
            }
            ServerMessage::TerminalClosed { stream_id, reason } | ServerMessage::StreamFailed { stream_id, reason }
                if *stream_id == current =>
            {
                self.unavailable(reason.clone());
            }
            _ => {}
        }
    }
}

pub struct TerminalConnection {
    stream: Rc<TerminalStream>,
    _listener: Listener,
}

pub fn connect_terminal(
    container_id: String,
    size: impl Fn() -> TerminalSize + 'static,
    on_event: impl Fn(TerminalEvent) + 'static,
) -> TerminalConnection {
    let connection = use_connection();
    let stream = Rc::new(TerminalStream {
        connection: connection.clone(),
        id: Cell::new(0),
        container_id,
        size: Box::new(size),
        on_event: Box::new(on_event),
        retry: RefCell::new(None),
    });
    let listener = Listener::new(&connection, {
        let stream = stream.clone();
        move |notice| match notice {
            Notice::Connected => stream.open(),
            Notice::Message(message) => stream.handle(message),
            Notice::NotConnected => {}
        }
    });
    stream.open();
    TerminalConnection { stream, _listener: listener }
}

impl TerminalConnection {
    pub fn input(&self, data: &str) {
        self.stream
            .connection
            .send(&ClientMessage::TerminalInput { stream_id: self.stream.id.get(), data: data.to_owned() });
    }

    pub fn resize(&self, size: TerminalSize) {
        self.stream.resize(size);
    }
}

impl Drop for TerminalConnection {
    fn drop(&mut self) {
        self.stream.retry.take();
        self.stream.connection.send(&ClientMessage::TerminalClose { stream_id: self.stream.id.get() });
        self.stream.id.set(0);
    }
}
