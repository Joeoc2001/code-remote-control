use std::collections::VecDeque;
use std::sync::Arc;

use axum::routing::get;
use axum::{Json, Router};
use chrono::Utc;
use crc_protocol::time::iso;
use parking_lot::Mutex;
use serde::Serialize;

pub const CONNECTION_RECORDS_RETAINED: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ConnectionEventKind {
    Connect,
    Disconnect,
    Refused,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionEntry {
    pub event: ConnectionEventKind,
    pub socket_id: Option<String>,
    pub transport: Option<String>,
    pub recovered: Option<bool>,
    pub reason: Option<String>,
    pub user_agent: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ConnectionRecord {
    pub at: String,
    #[serde(flatten)]
    pub entry: ConnectionEntry,
}

#[derive(Default)]
pub struct ConnectionLog {
    records: Mutex<VecDeque<ConnectionRecord>>,
}

impl ConnectionLog {
    pub fn add(&self, entry: ConnectionEntry) {
        let record = ConnectionRecord { at: iso(Utc::now()), entry };
        println!("[connection] {}", serde_json::to_string(&record).expect("connection records serialize to JSON"));
        let mut records = self.records.lock();
        records.push_back(record);
        if records.len() > CONNECTION_RECORDS_RETAINED {
            records.pop_front();
        }
    }

    pub fn recent(&self) -> Vec<ConnectionRecord> {
        self.records.lock().iter().cloned().collect()
    }
}

pub fn connections_router(connections: Arc<ConnectionLog>) -> Router {
    Router::new().route("/api/connections", get(move || async move { Json(connections.recent()) }))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn connect(socket_id: &str) -> ConnectionEntry {
        ConnectionEntry {
            event: ConnectionEventKind::Connect,
            socket_id: Some(socket_id.into()),
            transport: Some("websocket".into()),
            recovered: Some(false),
            reason: None,
            user_agent: None,
        }
    }

    #[test]
    fn records_keep_the_json_shape_of_the_typescript_server() {
        let log = ConnectionLog::default();
        log.add(connect("a"));
        let mut record = serde_json::to_value(&log.recent()[0]).unwrap();
        let at = record.as_object_mut().unwrap().remove("at").unwrap();
        assert!(crc_protocol::time::parse_iso(at.as_str().unwrap()).is_ok());
        assert_eq!(
            record,
            json!({
                "event": "connect",
                "socketId": "a",
                "transport": "websocket",
                "recovered": false,
                "reason": null,
                "userAgent": null,
            })
        );
    }

    #[test]
    fn only_the_most_recent_records_are_retained() {
        let log = ConnectionLog::default();
        for index in 0..CONNECTION_RECORDS_RETAINED + 2 {
            log.add(connect(&index.to_string()));
        }
        let recent = log.recent();
        assert_eq!(recent.len(), CONNECTION_RECORDS_RETAINED);
        assert_eq!(recent[0].entry.socket_id.as_deref(), Some("2"));
    }
}
