use crc_protocol::time::{Instant, from_ms};
use js_sys::Date;
use leptos::prelude::*;
use wasm_bindgen::JsValue;
use web_sys::{ScrollIntoViewOptions, ScrollLogicalPosition};

use crate::js;

pub fn keep_until_cleanup<T: 'static>(value: T) {
    StoredValue::new_local(value);
}

pub fn confirm(message: &str) -> bool {
    window().confirm_with_message(message).expect("the page may open dialogs")
}

fn date(timestamp: &str) -> Date {
    Date::new(&timestamp.into())
}

pub fn format_timestamp(timestamp: &str) -> String {
    date(timestamp).to_locale_string("default", &JsValue::UNDEFINED).into()
}

pub fn clock_time(ms: i64) -> String {
    let options = js::object(&[("hour", "2-digit".into()), ("minute", "2-digit".into()), ("hourCycle", "h23".into())]);
    Date::new(&(ms as f64).into()).to_locale_time_string_with_options("default", &options).into()
}

pub fn scroll_to_centre(id: &str) {
    if let Some(element) = document().get_element_by_id(id) {
        let options = ScrollIntoViewOptions::new();
        options.set_block(ScrollLogicalPosition::Center);
        element.scroll_into_view_with_scroll_into_view_options(&options);
    }
}

pub fn now() -> Instant {
    from_ms(Date::now() as i64)
}
