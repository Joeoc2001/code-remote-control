use serde::{Deserialize, Serialize};

use crate::container::{ManagedContainer, TerminalSize};
use crate::task::{QuickPrompt, Task, WatchedRepo};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RemovedId {
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", content = "payload", rename_all = "kebab-case")]
pub enum AppEvent {
    ContainerUpdated(ManagedContainer),
    ContainerRemoved(RemovedId),
    TaskUpdated(Box<Task>),
    TaskRemoved(RemovedId),
    QuickPromptUpdated(QuickPrompt),
    QuickPromptRemoved(RemovedId),
    WatchedRepoUpdated(WatchedRepo),
    WatchedRepoRemoved(RemovedId),
}

pub type StreamId = u32;

pub const REALTIME_PATH: &str = "/api/realtime";
pub const CLOSE_UNAUTHORIZED: u16 = 4401;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hello {
    pub page_id: String,
    pub page_connections: u32,
    pub last_end: Option<String>,
    pub hung_handshakes: u32,
    pub hidden_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", rename_all_fields = "camelCase")]
pub enum ClientMessage {
    Hello(Hello),
    #[default]
    Heartbeat,
    TerminalOpen {
        stream_id: StreamId,
        container_id: String,
        size: TerminalSize,
    },
    TerminalInput {
        stream_id: StreamId,
        data: String,
    },
    TerminalResize {
        stream_id: StreamId,
        size: TerminalSize,
    },
    TerminalClose {
        stream_id: StreamId,
    },
    LogsOpen {
        stream_id: StreamId,
        container_id: String,
    },
    LogsClose {
        stream_id: StreamId,
    },
    Received {
        stream_id: StreamId,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", rename_all_fields = "camelCase")]
pub enum ServerMessage {
    Welcome,
    Heartbeat,
    App(Box<AppEvent>),
    TerminalOpened {
        stream_id: StreamId,
    },
    TerminalOutput {
        stream_id: StreamId,
        #[serde(with = "base64_bytes")]
        data: Vec<u8>,
    },
    TerminalClosed {
        stream_id: StreamId,
        reason: String,
    },
    LogsOpened {
        stream_id: StreamId,
    },
    LogLines {
        stream_id: StreamId,
        lines: Vec<String>,
    },
    LogEnded {
        stream_id: StreamId,
    },
    StreamFailed {
        stream_id: StreamId,
        reason: String,
    },
}

mod base64_bytes {
    use base64::prelude::{BASE64_STANDARD, Engine};
    use serde::de::Error;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&BASE64_STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        BASE64_STANDARD.decode(String::deserialize(deserializer)?).map_err(D::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    const SIZE: TerminalSize = TerminalSize { cols: 80, rows: 24 };

    fn assert_wire<Message>(message: Message, wire: Value)
    where
        Message: Serialize + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug,
    {
        assert_eq!(serde_json::to_value(&message).unwrap(), wire);
        assert_eq!(serde_json::from_str::<Message>(&wire.to_string()).unwrap(), message);
    }

    #[test]
    fn client_messages_survive_the_wire() {
        let container_id = || "abc".to_string();
        let hello = Hello {
            page_id: "p1".into(),
            page_connections: 2,
            last_end: Some("closed with 1006".into()),
            hung_handshakes: 1,
            hidden_ms: 1500,
        };
        for (message, wire) in [
            (
                ClientMessage::Hello(hello),
                json!({ "type": "hello", "pageId": "p1", "pageConnections": 2, "lastEnd": "closed with 1006", "hungHandshakes": 1, "hiddenMs": 1500 }),
            ),
            (ClientMessage::default(), json!({ "type": "heartbeat" })),
            (
                ClientMessage::TerminalOpen { stream_id: 1, container_id: container_id(), size: SIZE },
                json!({ "type": "terminal-open", "streamId": 1, "containerId": "abc", "size": { "cols": 80, "rows": 24 } }),
            ),
            (
                ClientMessage::TerminalInput { stream_id: 1, data: "ls\r".into() },
                json!({ "type": "terminal-input", "streamId": 1, "data": "ls\r" }),
            ),
            (
                ClientMessage::TerminalResize { stream_id: 0, size: SIZE },
                json!({ "type": "terminal-resize", "streamId": 0, "size": { "cols": 80, "rows": 24 } }),
            ),
            (ClientMessage::TerminalClose { stream_id: 1 }, json!({ "type": "terminal-close", "streamId": 1 })),
            (
                ClientMessage::LogsOpen { stream_id: 7, container_id: container_id() },
                json!({ "type": "logs-open", "streamId": 7, "containerId": "abc" }),
            ),
            (ClientMessage::LogsClose { stream_id: 7 }, json!({ "type": "logs-close", "streamId": 7 })),
            (ClientMessage::Received { stream_id: 7 }, json!({ "type": "received", "streamId": 7 })),
        ] {
            assert_wire(message, wire);
        }
    }

    #[test]
    fn server_messages_survive_the_wire() {
        for (message, wire) in [
            (ServerMessage::Welcome, json!({ "type": "welcome" })),
            (ServerMessage::Heartbeat, json!({ "type": "heartbeat" })),
            (
                ServerMessage::App(Box::new(AppEvent::TaskRemoved(RemovedId { id: "t".into() }))),
                json!({ "type": "app", "event": "task-removed", "payload": { "id": "t" } }),
            ),
            (ServerMessage::TerminalOpened { stream_id: 1 }, json!({ "type": "terminal-opened", "streamId": 1 })),
            (
                ServerMessage::TerminalOutput { stream_id: 1, data: vec![0xe2, 0x9c] },
                json!({ "type": "terminal-output", "streamId": 1, "data": "4pw=" }),
            ),
            (
                ServerMessage::TerminalClosed { stream_id: 1, reason: "gone".into() },
                json!({ "type": "terminal-closed", "streamId": 1, "reason": "gone" }),
            ),
            (ServerMessage::LogsOpened { stream_id: 7 }, json!({ "type": "logs-opened", "streamId": 7 })),
            (
                ServerMessage::LogLines { stream_id: 7, lines: vec!["one".into(), "two".into()] },
                json!({ "type": "log-lines", "streamId": 7, "lines": ["one", "two"] }),
            ),
            (ServerMessage::LogEnded { stream_id: 7 }, json!({ "type": "log-ended", "streamId": 7 })),
            (
                ServerMessage::StreamFailed { stream_id: 7, reason: "no".into() },
                json!({ "type": "stream-failed", "streamId": 7, "reason": "no" }),
            ),
        ] {
            assert_wire(message, wire);
        }
    }

    #[test]
    fn malformed_client_messages_are_rejected() {
        for wire in [
            r#"{"type":"terminal-open","streamId":-1,"containerId":"abc","size":{"cols":80,"rows":24}}"#,
            r#"{"type":"terminal-open","streamId":1.5,"containerId":"abc","size":{"cols":80,"rows":24}}"#,
            r#"{"type":"terminal-open","streamId":1,"containerId":"abc"}"#,
            r#"{"type":"terminal-input","streamId":1,"data":{"data":"x"}}"#,
            r#"{"type":"terminal-input","streamId":1}"#,
            r#"{"type":"terminal-close"}"#,
            r#"{"type":"toString"}"#,
            r#"{"type":"app","event":"container-removed","payload":{"id":"x"}}"#,
            "{}",
            "",
        ] {
            assert!(serde_json::from_str::<ClientMessage>(wire).is_err(), "{wire}");
        }
    }
}
