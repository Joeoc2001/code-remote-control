use std::rc::Rc;

use crc_protocol::TerminalSize;
use js_sys::{Array, Function, JsString, Object, Uint8Array};
use leptos::html::Div;
use leptos::prelude::*;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{HtmlDocument, HtmlElement, ResizeObserver};

use crate::browser::keep_until_cleanup;
use crate::components::layout::ReloadPrompt;
use crate::hooks::use_connection_state;
use crate::js;
use crate::realtime::{ConnectionState, TerminalConnection, TerminalEvent, connect_terminal};

const FONT_SIZE_PX: u32 = 13;
const FALLBACK_FONT: &str = "monospace";
const TERMINAL_FONT: &str = "\"JetBrainsMono Nerd Font Mono\"";

const BACKGROUND: &str = "#2b2b2b";
const THEME: [(&str, &str); 19] = [
    ("foreground", "#d2d2d2"),
    ("background", BACKGROUND),
    ("cursor", "#adadad"),
    ("black", "#000000"),
    ("red", "#d81e00"),
    ("green", "#5ea702"),
    ("yellow", "#cfae00"),
    ("blue", "#427ab3"),
    ("magenta", "#89658e"),
    ("cyan", "#00a7aa"),
    ("white", "#dbded8"),
    ("brightBlack", "#686a66"),
    ("brightRed", "#f54235"),
    ("brightGreen", "#99e343"),
    ("brightYellow", "#fdeb61"),
    ("brightBlue", "#84b0d8"),
    ("brightMagenta", "#bc94b7"),
    ("brightCyan", "#37e6e8"),
    ("brightWhite", "#f1f1f0"),
];

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name = Terminal)]
    type XTerm;

    #[wasm_bindgen(constructor, js_class = "Terminal")]
    fn new(options: &Object) -> XTerm;

    #[wasm_bindgen(method, js_name = loadAddon)]
    fn load_addon(this: &XTerm, addon: &JsValue);

    #[wasm_bindgen(method)]
    fn open(this: &XTerm, parent: &HtmlElement);

    #[wasm_bindgen(method)]
    fn focus(this: &XTerm);

    #[wasm_bindgen(method)]
    fn reset(this: &XTerm);

    #[wasm_bindgen(method)]
    fn write(this: &XTerm, data: &Uint8Array, processed: &Function);

    #[wasm_bindgen(method)]
    fn dispose(this: &XTerm);

    #[wasm_bindgen(method, js_name = hasSelection)]
    fn has_selection(this: &XTerm) -> bool;

    #[wasm_bindgen(method, js_name = onData)]
    fn on_data(this: &XTerm, listener: &JsValue);

    #[wasm_bindgen(method, js_name = onResize)]
    fn on_resize(this: &XTerm, listener: &JsValue);

    #[wasm_bindgen(method, js_name = onSelectionChange)]
    fn on_selection_change(this: &XTerm, listener: &JsValue);

    #[wasm_bindgen(method, getter)]
    fn cols(this: &XTerm) -> u16;

    #[wasm_bindgen(method, getter)]
    fn rows(this: &XTerm) -> u16;

    #[wasm_bindgen(method, getter)]
    fn options(this: &XTerm) -> JsValue;

    #[wasm_bindgen(method, getter)]
    fn unicode(this: &XTerm) -> JsValue;

    #[wasm_bindgen(js_name = FitAddon, js_namespace = FitAddon)]
    type Fit;

    #[wasm_bindgen(constructor, js_class = "FitAddon", js_namespace = FitAddon)]
    fn new() -> Fit;

    #[wasm_bindgen(method)]
    fn fit(this: &Fit);

    #[wasm_bindgen(js_name = WebLinksAddon, js_namespace = WebLinksAddon)]
    type WebLinks;

    #[wasm_bindgen(constructor, js_class = "WebLinksAddon", js_namespace = WebLinksAddon)]
    fn new() -> WebLinks;

    #[wasm_bindgen(js_name = Unicode11Addon, js_namespace = Unicode11Addon)]
    type Unicode11;

    #[wasm_bindgen(constructor, js_class = "Unicode11Addon", js_namespace = Unicode11Addon)]
    fn new() -> Unicode11;
}

struct Emulator {
    xterm: XTerm,
    fit: Fit,
}

impl Emulator {
    fn open(host: &HtmlElement) -> Self {
        let theme = THEME.map(|(name, colour)| (name, colour.into()));
        let xterm = XTerm::new(&js::object(&[
            ("allowProposedApi", true.into()),
            ("fontFamily", FALLBACK_FONT.into()),
            ("fontSize", FONT_SIZE_PX.into()),
            ("scrollback", 0.into()),
            ("theme", js::object(&theme).into()),
        ]));
        let fit = Fit::new();
        xterm.load_addon(&fit);
        xterm.load_addon(&WebLinks::new());
        xterm.load_addon(&Unicode11::new());
        js::set(&xterm.unicode(), "activeVersion", &"11".into());
        xterm.open(host);
        fit.fit();
        xterm.focus();
        Emulator { xterm, fit }
    }

    fn size(&self) -> TerminalSize {
        TerminalSize { cols: self.xterm.cols(), rows: self.xterm.rows() }
    }

    fn use_font(&self, family: &str) {
        js::set(&self.xterm.options(), "fontFamily", &family.into());
        self.fit.fit();
    }
}

struct TerminalSession {
    emulator: Rc<Emulator>,
    resize_observer: ResizeObserver,
    _connection: Rc<TerminalConnection>,
    _listeners: [Closure<dyn Fn(JsValue)>; 4],
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        self.resize_observer.disconnect();
        self.emulator.xterm.dispose();
    }
}

fn copy_selection() {
    let document: HtmlDocument = document().unchecked_into();
    document.exec_command("copy").expect("the page may ask to copy its selection");
}

async fn load_terminal_font() -> Result<(), JsValue> {
    JsFuture::from(document().fonts().load(&format!("{FONT_SIZE_PX}px {TERMINAL_FONT}"))).await?;
    Ok(())
}

impl TerminalSession {
    fn start(host: &HtmlElement, container_id: String, unavailable: RwSignal<Option<String>>) -> Self {
        let emulator = Rc::new(Emulator::open(host));
        let connection = Rc::new(connect_terminal(
            container_id,
            {
                let emulator = emulator.clone();
                move || emulator.size()
            },
            {
                let emulator = emulator.clone();
                move |event| match event {
                    TerminalEvent::Opened => {
                        emulator.xterm.reset();
                        unavailable.set(None);
                    }
                    TerminalEvent::Output { data, processed } => emulator.xterm.write(&data, &processed),
                    TerminalEvent::Unavailable(reason) => unavailable.set(Some(reason)),
                }
            },
        ));

        let typed = Closure::<dyn Fn(JsValue)>::new({
            let connection = connection.clone();
            move |data: JsValue| connection.input(&String::from(data.unchecked_into::<JsString>()))
        });
        let resized = Closure::<dyn Fn(JsValue)>::new({
            let (connection, emulator) = (connection.clone(), emulator.clone());
            move |_| connection.resize(emulator.size())
        });
        let selected = Closure::<dyn Fn(JsValue)>::new({
            let emulator = emulator.clone();
            move |_| {
                if emulator.xterm.has_selection() {
                    copy_selection();
                }
            }
        });
        let host_resized = Closure::<dyn Fn(JsValue)>::new({
            let emulator = emulator.clone();
            move |_| emulator.fit.fit()
        });
        emulator.xterm.on_data(typed.as_ref());
        emulator.xterm.on_resize(resized.as_ref());
        emulator.xterm.on_selection_change(selected.as_ref());
        let resize_observer = ResizeObserver::new(host_resized.as_ref().unchecked_ref())
            .expect("a function is a valid ResizeObserver callback");
        resize_observer.observe(host);

        let waiting = Rc::downgrade(&connection);
        let styled = emulator.clone();
        spawn_local(async move {
            match load_terminal_font().await {
                Ok(()) => {
                    if waiting.upgrade().is_some() {
                        styled.use_font(&format!("{TERMINAL_FONT}, {FALLBACK_FONT}"));
                    }
                }
                Err(error) => {
                    web_sys::console::error(&Array::of2(&"Failed to load the terminal font:".into(), &error));
                }
            }
        });

        TerminalSession {
            emulator,
            resize_observer,
            _connection: connection,
            _listeners: [typed, resized, selected, host_resized],
        }
    }
}

#[component]
pub fn Terminal(container_id: String) -> impl IntoView {
    let host = NodeRef::<Div>::new();
    let unavailable = RwSignal::new(None);
    let connection = use_connection_state();

    Effect::new(move |_| {
        if let Some(host) = host.get() {
            keep_until_cleanup(TerminalSession::start(&host, container_id.clone(), unavailable));
        }
    });

    let notice = move || match connection.get() {
        ConnectionState::Refused => Some("The server refused the connection — sign in again, then reload".into_any()),
        ConnectionState::Disconnected => Some("Reconnecting…".into_any()),
        ConnectionState::Stuck => Some(view! { <ReloadPrompt /> }.into_any()),
        ConnectionState::Connected => unavailable.get().map(|reason| format!("{reason} — retrying…").into_any()),
    };

    view! {
        <div class="relative flex-1 min-h-0 w-full" style=("background-color", BACKGROUND)>
            <div
                node_ref=host
                role="application"
                aria-label="Agent terminal"
                class="absolute inset-0 overflow-hidden"
            ></div>
            {move || {
                notice()
                    .map(|notice| {
                        view! {
                            <div
                                role="status"
                                class="absolute inset-x-0 top-0 z-10 bg-amber-900/90 px-4 py-2 text-center text-sm text-amber-200"
                            >
                                {notice}
                            </div>
                        }
                    })
            }}
        </div>
    }
}
