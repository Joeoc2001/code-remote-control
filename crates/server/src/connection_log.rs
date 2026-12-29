use std::collections::VecDeque;
use std::sync::Arc;

use axum::routing::get;
use axum::{Json, Router};
use chrono::Utc;
use crc_protocol::Hello;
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
    pub reason: Option<String>,
    pub user_agent: Option<String>,
    #[serde(flatten)]
    pub hello: Option<Hello>,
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
            reason: None,
            user_agent: None,
            hello: Some(Hello {
                page_id: "page".into(),
                page_connections: 2,
                last_end: Some("closed with 1006".into()),
                hung_handshakes: 0,
                hidden_ms: 1500,
            }),
        }
    }

    #[test]
    fn records_tell_which_page_connected_and_how_its_last_connection_ended() {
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
                "reason": null,
                "userAgent": null,
                "pageId": "page",
                "pageConnections": 2,
                "lastEnd": "closed with 1006",
                "hungHandshakes": 0,
                "hiddenMs": 1500,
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
