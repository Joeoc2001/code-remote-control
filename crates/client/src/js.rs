use js_sys::{Array, Object, Reflect};
use wasm_bindgen::JsValue;

pub fn object(entries: &[(&str, JsValue)]) -> Object {
    let pairs: Array = entries.iter().map(|(key, value)| Array::of2(&(*key).into(), value)).collect();
    Object::from_entries(&pairs).expect("an array of pairs is a valid list of entries")
}

pub fn get(target: &JsValue, key: &str) -> JsValue {
    Reflect::get(target, &key.into()).expect("reading a property of an object does not throw")
}

pub fn set(target: &JsValue, key: &str, value: &JsValue) {
    Reflect::set(target, &key.into(), value).expect("writing a property of an object does not throw");
}
