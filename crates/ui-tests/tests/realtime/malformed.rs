use tokio_tungstenite::tungstenite::Message;

use crate::client::Client;
use crate::{CONTAINER_ID, with_stub};

fn assert_disconnects(message: Message) {
    with_stub(async |stub, streams| {
        let client = Client::connected(stub).await;
        client.send_raw(message);
        client.closed().await;
        assert_eq!(streams.terminals().len(), 0);
        Client::connected(stub).await;
    });
}

#[test]
fn a_terminal_size_out_of_range_disconnects_the_sender_without_harming_the_server() {
    let open = format!(
        r#"{{"type":"terminal-open","streamId":1,"containerId":"{CONTAINER_ID}","size":{{"cols":0,"rows":24}}}}"#
    );
    assert_disconnects(Message::text(open));
}

#[test]
fn a_terminal_without_a_size_disconnects_the_sender_without_harming_the_server() {
    let open = format!(r#"{{"type":"terminal-open","streamId":1,"containerId":"{CONTAINER_ID}"}}"#);
    assert_disconnects(Message::text(open));
}

#[test]
fn input_that_is_not_text_disconnects_the_sender_without_harming_the_server() {
    assert_disconnects(Message::text(r#"{"type":"terminal-input","streamId":1,"data":{"data":"x"}}"#));
}

#[test]
fn an_unknown_type_disconnects_the_sender_without_harming_the_server() {
    assert_disconnects(Message::text(r#"{"type":"toString"}"#));
}

#[test]
fn text_that_is_not_json_disconnects_the_sender_without_harming_the_server() {
    assert_disconnects(Message::text("not JSON"));
}

#[test]
fn a_binary_message_disconnects_the_sender_without_harming_the_server() {
    assert_disconnects(Message::binary(vec![1, 2, 3]));
}

#[test]
fn a_message_over_the_size_limit_disconnects_the_sender_without_harming_the_server() {
    assert_disconnects(Message::text("x".repeat(1_000_001)));
}
