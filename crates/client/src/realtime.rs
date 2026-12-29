use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crc_protocol::{AppEvent, TerminalSize, wire};
use gloo_timers::callback::Timeout;
use js_sys::{Array, Function, JSON, Object, Uint8Array};
use wasm_bindgen::prelude::*;

use crate::js;

const CONNECT_TIMEOUT_MS: u32 = 10_000;
const TERMINAL_RETRY_MS: u32 = 3000;
const HTTP_FORBIDDEN: f64 = 403.0;

#[wasm_bindgen(module = "/vendor/socket.io-client-4.8.4/socket.io.esm.min.js")]
extern "C" {
    #[derive(Clone)]
    type Socket;

    fn io(options: &Object) -> Socket;

    #[wasm_bindgen(method)]
    fn on(this: &Socket, event: &str, listener: &JsValue);

    #[wasm_bindgen(method)]
    fn off(this: &Socket, event: &str, listener: &JsValue);

    #[wasm_bindgen(method, variadic)]
    fn emit(this: &Socket, event: &str, args: &Array);

    #[wasm_bindgen(method)]
    fn disconnect(this: &Socket);

    #[wasm_bindgen(method, getter)]
    fn connected(this: &Socket) -> bool;
}

type Callback = dyn Fn(JsValue, JsValue, JsValue);

pub struct Listener {
    socket: Socket,
    event: &'static str,
    callback: Closure<Callback>,
}

impl Listener {
    fn new(socket: &Socket, event: &'static str, handle: impl Fn(JsValue, JsValue, JsValue) + 'static) -> Self {
        let callback = Closure::<Callback>::new(handle);
        socket.on(event, callback.as_ref());
        Listener { socket: socket.clone(), event, callback }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.socket.off(self.event, self.callback.as_ref());
    }
}

struct Connection {
    socket: Socket,
    refused: Rc<Cell<bool>>,
    last_stream_id: Cell<u32>,
    _listeners: [Listener; 2],
}

impl Connection {
    fn open() -> Self {
        let socket = io(&js::object(&[
            ("transports", Array::of2(&"websocket".into(), &"polling".into()).into()),
            ("tryAllTransports", true.into()),
            ("timeout", CONNECT_TIMEOUT_MS.into()),
        ]));
        let refused = Rc::new(Cell::new(false));
        let listeners = [
            Listener::new(&socket, "connect", {
                let refused = refused.clone();
                move |_, _, _| refused.set(false)
            }),
            Listener::new(&socket, "connect_error", {
                let refused = refused.clone();
                let socket = socket.clone();
                move |error, _, _| {
                    refused.set(js::get(&error, "description").as_f64() == Some(HTTP_FORBIDDEN));
                    if refused.get() {
                        socket.disconnect();
                    }
                }
            }),
        ];
        Connection { socket, refused, last_stream_id: Cell::new(0), _listeners: listeners }
    }
}

thread_local! {
    static CONNECTION: Connection = Connection::open();
}

fn socket() -> Socket {
    CONNECTION.with(|connection| connection.socket.clone())
}

fn next_stream_id() -> u32 {
    CONNECTION.with(|connection| {
        connection.last_stream_id.set(connection.last_stream_id.get() + 1);
        connection.last_stream_id.get()
    })
}

pub fn connect() {
    CONNECTION.with(|_| ());
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionState {
    Connected,
    Disconnected,
    Refused,
}

pub fn connection_state() -> ConnectionState {
    CONNECTION.with(|connection| match (connection.socket.connected(), connection.refused.get()) {
        (true, _) => ConnectionState::Connected,
        (false, true) => ConnectionState::Refused,
        (false, false) => ConnectionState::Disconnected,
    })
}

pub fn on_connection_state_change(notify: impl Fn() + 'static) -> Vec<Listener> {
    let notify = Rc::new(notify);
    ["connect", "disconnect", "connect_error"]
        .map(|event| {
            let notify = notify.clone();
            Listener::new(&socket(), event, move |_, _, _| notify())
        })
        .into()
}

fn while_connected(notify: impl Fn() + 'static) -> Listener {
    let socket = socket();
    let notify = Rc::new(notify);
    let listener = Listener::new(&socket, "connect", {
        let notify = notify.clone();
        move |_, _, _| notify()
    });
    if socket.connected() {
        notify();
    }
    listener
}

pub fn subscribe_to_events(on_event: impl Fn(AppEvent) + 'static, on_reconnect: impl Fn() + 'static) -> Vec<Listener> {
    let socket = socket();
    let on_event = Rc::new(on_event);
    let mut listeners = vec![Listener::new(&socket, "connect", move |_, _, _| on_reconnect())];
    listeners.extend(AppEvent::NAMES.map(|name| {
        let on_event = on_event.clone();
        Listener::new(&socket, name, move |payload, _, _| match parse_event(name, &payload) {
            Ok(event) => on_event(event),
            Err(error) => leptos::logging::error!("Invalid {name} event: {error}"),
        })
    }));
    listeners
}

fn parse_event(name: &str, payload: &JsValue) -> Result<AppEvent, serde_json::Error> {
    let json = JSON::stringify(payload).ok().and_then(|json| json.as_string()).unwrap_or_default();
    AppEvent::parse(name, serde_json::from_str(&json)?)
}

fn text(value: &JsValue) -> String {
    value.as_string().expect("the server sends reasons and log lines as strings")
}

fn acknowledgement(handle: impl FnOnce(Result<(), String>) + 'static) -> JsValue {
    Closure::once_into_js(move |error: JsValue| {
        handle(if error.is_null() { Ok(()) } else { Err(text(&error)) });
    })
}

fn call(function: &JsValue) {
    let function: &Function = function.unchecked_ref();
    function.call0(&JsValue::NULL).expect("a Socket.IO acknowledgement does not throw");
}

pub enum LogEvent {
    Opened,
    Lines(Vec<String>),
    Ended,
    Unavailable(String),
}

pub struct LogStream {
    id: Rc<Cell<u32>>,
    _listeners: Vec<Listener>,
}

pub fn open_logs(container_id: String, on_event: impl Fn(LogEvent) + 'static) -> LogStream {
    let socket = socket();
    let id = Rc::new(Cell::new(0));
    let on_event = Rc::new(on_event);
    let is_current = {
        let id = id.clone();
        move |stream: &JsValue| stream.as_f64() == Some(f64::from(id.get()))
    };

    let mut listeners = vec![
        Listener::new(&socket, wire::LOG_LINES, {
            let (is_current, on_event) = (is_current.clone(), on_event.clone());
            move |stream, lines, received| {
                call(&received);
                if is_current(&stream) {
                    let lines = Array::from(&lines).iter().map(|line| text(&line)).collect();
                    on_event(LogEvent::Lines(lines));
                }
            }
        }),
        Listener::new(&socket, wire::LOG_ENDED, {
            let on_event = on_event.clone();
            move |stream, _, _| {
                if is_current(&stream) {
                    on_event(LogEvent::Ended);
                }
            }
        }),
    ];
    listeners.extend(on_connection_state_change({
        let (socket, on_event) = (socket.clone(), on_event.clone());
        move || {
            if !socket.connected() {
                on_event(LogEvent::Unavailable("Failed to connect to log stream".to_owned()));
            }
        }
    }));
    listeners.push(while_connected({
        let id = id.clone();
        move || {
            let opening = next_stream_id();
            id.set(opening);
            let acknowledged = acknowledgement({
                let (id, on_event) = (id.clone(), on_event.clone());
                move |result| {
                    if id.get() == opening {
                        on_event(result.map_or_else(LogEvent::Unavailable, |()| LogEvent::Opened));
                    }
                }
            });
            socket.emit(wire::LOGS_OPEN, &Array::of3(&opening.into(), &container_id.as_str().into(), &acknowledged));
        }
    }));
    LogStream { id, _listeners: listeners }
}

impl Drop for LogStream {
    fn drop(&mut self) {
        let socket = socket();
        if socket.connected() {
            socket.emit(wire::LOGS_CLOSE, &Array::of1(&self.id.get().into()));
        }
        self.id.set(0);
    }
}

pub enum TerminalEvent {
    Opened,
    Output { data: Uint8Array, processed: Function },
    Unavailable(String),
}

struct TerminalStream {
    socket: Socket,
    id: Cell<u32>,
    container_id: String,
    size: Box<dyn Fn() -> TerminalSize>,
    on_event: Box<dyn Fn(TerminalEvent)>,
    retry: RefCell<Option<Timeout>>,
}

fn size_object(size: TerminalSize) -> JsValue {
    js::object(&[("cols", size.cols.into()), ("rows", size.rows.into())]).into()
}

impl TerminalStream {
    fn open(self: &Rc<Self>) {
        self.retry.take();
        if !self.socket.connected() {
            return;
        }
        let opening = next_stream_id();
        self.id.set(opening);
        let acknowledged = acknowledgement({
            let stream = self.clone();
            move |result| {
                if stream.id.get() != opening {
                    return;
                }
                match result {
                    Ok(()) => {
                        (stream.on_event)(TerminalEvent::Opened);
                        stream.resize((stream.size)());
                    }
                    Err(reason) => stream.unavailable(reason),
                }
            }
        });
        self.socket.emit(
            wire::TERMINAL_OPEN,
            &Array::of4(
                &opening.into(),
                &self.container_id.as_str().into(),
                &size_object((self.size)()),
                &acknowledged,
            ),
        );
    }

    fn unavailable(self: &Rc<Self>, reason: String) {
        (self.on_event)(TerminalEvent::Unavailable(reason));
        let stream = self.clone();
        *self.retry.borrow_mut() = Some(Timeout::new(TERMINAL_RETRY_MS, move || stream.open()));
    }

    fn send(&self, event: &str, argument: &JsValue) {
        if self.socket.connected() {
            self.socket.emit(event, &Array::of2(&self.id.get().into(), argument));
        }
    }

    fn resize(&self, size: TerminalSize) {
        self.send(wire::TERMINAL_RESIZE, &size_object(size));
    }
}

pub struct TerminalConnection {
    stream: Rc<TerminalStream>,
    _listeners: [Listener; 3],
}

pub fn connect_terminal(
    container_id: String,
    size: impl Fn() -> TerminalSize + 'static,
    on_event: impl Fn(TerminalEvent) + 'static,
) -> TerminalConnection {
    let socket = socket();
    let stream = Rc::new(TerminalStream {
        socket: socket.clone(),
        id: Cell::new(0),
        container_id,
        size: Box::new(size),
        on_event: Box::new(on_event),
        retry: RefCell::new(None),
    });
    let is_current = |stream: &TerminalStream, id: &JsValue| id.as_f64() == Some(f64::from(stream.id.get()));
    let listeners = [
        Listener::new(&socket, wire::TERMINAL_OUTPUT, {
            let stream = stream.clone();
            move |id, data, received| {
                if is_current(&stream, &id) {
                    let processed = received.unchecked_into();
                    (stream.on_event)(TerminalEvent::Output { data: Uint8Array::new(&data), processed });
                } else {
                    call(&received);
                }
            }
        }),
        Listener::new(&socket, wire::TERMINAL_CLOSED, {
            let stream = stream.clone();
            move |id, reason, _| {
                if is_current(&stream, &id) {
                    stream.unavailable(text(&reason));
                }
            }
        }),
        while_connected({
            let stream = stream.clone();
            move || stream.open()
        }),
    ];
    TerminalConnection { stream, _listeners: listeners }
}

impl TerminalConnection {
    pub fn input(&self, data: &str) {
        self.stream.send(wire::TERMINAL_INPUT, &data.into());
    }

    pub fn resize(&self, size: TerminalSize) {
        self.stream.resize(size);
    }
}

impl Drop for TerminalConnection {
    fn drop(&mut self) {
        self.stream.retry.take();
        if self.stream.socket.connected() {
            self.stream.socket.emit(wire::TERMINAL_CLOSE, &Array::of1(&self.stream.id.get().into()));
        }
        self.stream.id.set(0);
    }
}
