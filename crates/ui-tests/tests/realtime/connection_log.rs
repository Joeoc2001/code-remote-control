use crc_ui_tests::stub::{Connection, Stub};
use crc_ui_tests::until;
use tokio_tungstenite::tungstenite::Message;

use crate::client::Client;
use crate::with_stub;

fn assert_reason(expected: &str, end: impl AsyncFnOnce(&Stub, &Client)) {
    with_stub(async |stub, _| {
        let client = Client::connected(stub).await;
        end(stub, &client).await;
        until("the disconnect", || stub.count(Connection::Disconnected) == 1).await;
        let reason = stub.connections().last().unwrap().reason.clone().unwrap();
        if expected.ends_with(": ") {
            assert!(reason.starts_with(expected) && reason.len() > expected.len(), "{reason}");
        } else {
            assert_eq!(reason, expected);
        }
    });
}

#[test]
fn gives_the_close_code_as_the_reason_when_the_client_closes_the_connection() {
    assert_reason("closed by the client with 3000", async |_, client| client.close(3000));
}

#[test]
fn gives_a_lost_connection_as_the_reason_when_the_network_drops() {
    assert_reason("connection lost: ", async |stub, _| stub.set_reachable(false));
}

#[test]
fn gives_a_malformed_message_as_the_reason_when_the_client_sends_an_unknown_message() {
    assert_reason("malformed message", async |_, client| client.send_raw(Message::text(r#"{"type":"unknown"}"#)));
}

#[test]
fn gives_the_shutdown_as_the_reason_when_the_server_restarts() {
    assert_reason("server shutting down", async |stub, _| stub.restart().await);
}

#[test]
fn a_restarting_server_closes_its_clients_connections_with_a_code_that_is_not_a_refusal() {
    with_stub(async |stub, _| {
        let client = Client::connected(stub).await;
        stub.restart().await;
        assert_eq!(client.closed().await, 1012);
        Client::connected(stub).await;
    });
}
