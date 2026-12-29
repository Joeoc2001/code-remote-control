use std::path::Path;

use serde_json::Value;

pub mod fakes;
pub mod fixtures;

pub fn parity(kind: &str) -> Vec<Value> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../fixtures/parity/{kind}.jsonl"));
    let raw = std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display()));
    let cases: Vec<Value> = raw.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert!(!cases.is_empty(), "{kind} has no recorded cases");
    cases
}
