use std::sync::Arc;

use crc_protocol::{ClientMessage, ServerMessage};
use crc_ui_tests::stub::NoStreams;
use crc_ui_tests::until;

use crate::client::Client;
use crate::{with_streams, with_stub};

#[test]
fn report_a_container_that_cannot_be_opened() {
    with_streams(Arc::new(NoStreams), async |stub| {
        let client = Client::connected(stub).await;
        assert_eq!(client.open_logs(1).await, Err("Failed to connect to log stream".to_string()));
    });
}

#[test]
fn deliver_lines_then_say_the_log_ended() {
    with_stub(async |stub, streams| {
        let client = Client::connected(stub).await;
        client.open_logs(7).await.unwrap();
        streams.log(&["one", "two"]);
        streams.log(&["three"]);
        streams.end_log();
        until("the end", || client.received().contains(&ServerMessage::LogEnded { stream_id: 7 })).await;
        let expected = [vec!["one", "two"], vec!["three"]];
        assert_eq!(client.log_lines(), expected.map(|lines| (7, lines.into_iter().map(String::from).collect())));
        assert_eq!(client.received().last(), Some(&ServerMessage::LogEnded { stream_id: 7 }));
    });
}

#[test]
fn release_the_containers_stream_when_closed() {
    with_stub(async |stub, streams| {
        let client = Client::connected(stub).await;
        client.open_logs(7).await.unwrap();
        client.send(ClientMessage::LogsClose { stream_id: 7 });
        until("the log stream to be released", || streams.log_is_released()).await;
    });
}

#[test]
fn release_the_containers_stream_when_disconnected() {
    with_stub(async |stub, streams| {
        let client = Client::connected(stub).await;
        client.open_logs(7).await.unwrap();
        client.close(1000);
        until("the log stream to be released", || streams.log_is_released()).await;
    });
}
