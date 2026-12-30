use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::bail;
use async_trait::async_trait;
use bytes::Bytes;
use crc_protocol::{ClientMessage, ServerMessage, TerminalSize};
use crc_server::agents::{TerminalAttachment, TerminalControl};
use crc_ui_tests::stub::Streams;
use crc_ui_tests::until;
use tokio::sync::Notify;

use crate::client::{Client, SIZE};
use crate::sources::{FakeStreams, FakeTerminal};
use crate::{CONTAINER_ID, with_streams, with_stub};

const MAX_UNACKNOWLEDGED_CHUNKS: usize = 32;
const REFUSED: &str = "Failed to open the terminal";

#[test]
fn carry_input_output_and_sizes_to_the_containers_terminal() {
    with_stub(async |stub, streams| {
        let client = Client::connected(stub).await;
        client.open_terminal(1).await.unwrap();
        let terminal = streams.terminal(0);

        terminal.print("prompt ✻");
        until("output", || !client.output().is_empty()).await;
        assert_eq!(client.output(), [(1, "prompt ✻".to_string())]);

        let resized = TerminalSize { cols: 100, rows: 40 };
        client.send(ClientMessage::TerminalInput { stream_id: 1, data: "ls\r".into() });
        client.send(ClientMessage::TerminalResize { stream_id: 1, size: resized });
        until("the input and resize", || terminal.sizes().len() == 2 && terminal.input().len() == 1).await;
        assert_eq!(terminal.input(), ["ls\r"]);
        assert_eq!(terminal.sizes(), [SIZE, resized]);
    });
}

#[test]
fn carry_output_that_splits_a_character_between_chunks() {
    with_stub(async |stub, streams| {
        let client = Client::connected(stub).await;
        client.open_terminal(1).await.unwrap();
        let (first, rest) = "✻".as_bytes().split_at(1);
        streams.terminal(0).print(first);
        until("the first byte", || client.output_chunks().len() == 1).await;
        streams.terminal(0).print(rest);
        until("the other bytes", || client.output_chunks().len() == 2).await;
        assert_eq!(client.output_chunks(), [(1, first.to_vec()), (1, rest.to_vec())]);
    });
}

#[test]
fn only_send_output_to_the_socket_that_opened_them() {
    with_stub(async |stub, streams| {
        let (owner, other) = tokio::join!(Client::connected(stub), Client::connected(stub));
        owner.open_terminal(1).await.unwrap();
        other.open_terminal(1).await.unwrap();
        streams.terminal(0).print("private");
        streams.terminal(1).print("elsewhere");
        until("output", || owner.output().len() + other.output().len() == 2).await;
        assert_eq!(owner.output(), [(1, "private".to_string())]);
        assert_eq!(other.output(), [(1, "elsewhere".to_string())]);
    });
}

#[test]
fn are_released_when_closed() {
    with_stub(async |stub, streams| {
        let client = Client::connected(stub).await;
        client.open_terminal(1).await.unwrap();
        client.send(ClientMessage::TerminalClose { stream_id: 1 });
        until("the terminal to be released", || streams.terminal(0).is_disposed()).await;
    });
}

#[test]
fn are_released_when_disconnected() {
    with_stub(async |stub, streams| {
        let client = Client::connected(stub).await;
        client.open_terminal(1).await.unwrap();
        client.close(1000);
        until("the terminal to be released", || streams.terminal(0).is_disposed()).await;
    });
}

#[derive(Default)]
struct SlowToRelease(Arc<AtomicBool>);

#[async_trait]
impl TerminalControl for SlowToRelease {
    async fn write(&self, _data: Bytes) -> anyhow::Result<()> {
        Ok(())
    }

    async fn resize(&self, _size: TerminalSize) -> anyhow::Result<()> {
        Ok(())
    }

    async fn exit_reason(&self) -> anyhow::Result<String> {
        bail!("the terminal does not end")
    }

    async fn dispose(&self) -> anyhow::Result<()> {
        tokio::time::sleep(Duration::from_millis(200)).await;
        self.0.store(true, Ordering::SeqCst);
        Ok(())
    }
}

#[async_trait]
impl Streams for SlowToRelease {
    async fn attach_terminal(&self, _container_id: &str, size: TerminalSize) -> anyhow::Result<TerminalAttachment> {
        let (_, attachment) = FakeTerminal::attach(size);
        Ok(TerminalAttachment { control: Arc::new(SlowToRelease(self.0.clone())), ..attachment })
    }
}

#[test]
fn are_released_before_the_server_finishes_closing() {
    let released = Arc::new(AtomicBool::new(false));
    with_streams(Arc::new(SlowToRelease(released.clone())), async |stub| {
        Client::connected(stub).await.open_terminal(1).await.unwrap();
        stub.restart().await;
        assert!(released.load(Ordering::SeqCst));
    });
}

#[test]
fn report_why_they_ended_and_are_released() {
    with_stub(async |stub, streams| {
        let client = Client::connected(stub).await;
        client.open_terminal(1).await.unwrap();
        streams.terminal(0).end();
        let closed = ServerMessage::TerminalClosed { stream_id: 1, reason: "tmux exited".into() };
        until("the reason", || client.received().contains(&closed)).await;
        until("the terminal to be released", || streams.terminal(0).is_disposed()).await;
    });
}

struct Unopenable;

#[async_trait]
impl Streams for Unopenable {
    async fn attach_terminal(&self, _container_id: &str, _size: TerminalSize) -> anyhow::Result<TerminalAttachment> {
        bail!("Container is not managed by CRC")
    }
}

#[test]
fn report_a_container_that_cannot_be_opened() {
    with_streams(Arc::new(Unopenable), async |stub| {
        let client = Client::connected(stub).await;
        assert_eq!(client.open_terminal(1).await, Err(REFUSED.to_string()));
        assert_eq!(client.close_code(), None);
    });
}

#[derive(Default)]
struct SlowToOpen {
    streams: FakeStreams,
    opening: Notify,
}

#[async_trait]
impl Streams for SlowToOpen {
    async fn attach_terminal(&self, container_id: &str, size: TerminalSize) -> anyhow::Result<TerminalAttachment> {
        let attachment = self.streams.attach_terminal(container_id, size).await?;
        self.opening.notified().await;
        Ok(attachment)
    }
}

#[test]
fn are_released_when_closed_while_still_opening_without_saying_they_opened() {
    let slow = Arc::new(SlowToOpen::default());
    with_streams(slow.clone(), async |stub| {
        let client = Client::connected(stub).await;
        client.send(ClientMessage::TerminalOpen { stream_id: 1, container_id: CONTAINER_ID.into(), size: SIZE });
        client.send(ClientMessage::TerminalClose { stream_id: 1 });
        until("the terminal to start opening", || slow.streams.terminals().len() == 1).await;
        assert_eq!(client.open_terminal_in("../etc", 2).await, Err(REFUSED.to_string()));
        slow.opening.notify_one();
        until("the terminal to be released", || slow.streams.terminal(0).is_disposed()).await;
        assert!(!client.received().contains(&ServerMessage::TerminalOpened { stream_id: 1 }));
    });
}

#[test]
fn refuse_a_stream_id_that_is_already_open_keeping_the_first() {
    with_stub(async |stub, streams| {
        let client = Client::connected(stub).await;
        client.open_terminal(1).await.unwrap();
        assert_eq!(client.open_terminal(1).await, Err(REFUSED.to_string()));
        streams.terminal(0).print("still here");
        until("output", || client.output().len() == 1).await;
        assert_eq!(streams.terminals().len(), 1);
    });
}

#[test]
fn wait_for_a_client_that_has_not_acknowledged_then_deliver_the_rest_in_order() {
    with_stub(async |stub, streams| {
        let client = Client::connected(stub).await;
        client.stop_acknowledging();
        client.open_terminal(1).await.unwrap();
        let chunks: Vec<(u32, String)> = (0..100).map(|index| (1, format!("chunk {index}"))).collect();
        for (_, chunk) in &chunks {
            streams.terminal(0).print(chunk.clone());
        }
        until("the first chunks", || client.output().len() >= MAX_UNACKNOWLEDGED_CHUNKS).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(client.output().len(), MAX_UNACKNOWLEDGED_CHUNKS);

        let mut acknowledged = 0;
        until("the rest", || {
            let received = client.output().len();
            for _ in acknowledged..received {
                client.send(ClientMessage::Received { stream_id: 1 });
            }
            acknowledged = received;
            received == chunks.len()
        })
        .await;
        assert_eq!(client.output(), chunks);
    });
}

#[test]
fn refuse_an_invalid_container_id_without_dropping_the_connection() {
    with_stub(async |stub, streams| {
        let client = Client::connected(stub).await;
        assert_eq!(client.open_terminal_in("../etc", 1).await, Err(REFUSED.to_string()));
        assert_eq!(client.open_logs_in("../etc", 2).await, Err("Failed to connect to log stream".to_string()));
        assert_eq!((streams.terminals().len(), streams.opened_logs(), client.close_code()), (0, 0, None));
    });
}
