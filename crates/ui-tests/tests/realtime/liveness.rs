use std::time::Duration;

use crc_protocol::{AppEvent, REALTIME_PATH, RemovedId};
use crc_ui_tests::stub::{Connection, Stub};
use crc_ui_tests::{until, until_within};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::client::Client;
use crate::with_stub;

const SILENCE_LIMIT: Duration = Duration::from_secs(25);

async fn connect_without_answering_pings(stub: &Stub) -> TcpStream {
    let mut socket = TcpStream::connect(stub.address()).await.unwrap();
    let handshake = [
        &format!("GET {REALTIME_PATH} HTTP/1.1"),
        &format!("Host: {}", stub.address()),
        "Connection: Upgrade",
        "Upgrade: websocket",
        "Sec-WebSocket-Version: 13",
        "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==",
        "\r\n",
    ];
    socket.write_all(handshake.join("\r\n").as_bytes()).await.unwrap();
    let mut status = [0; 12];
    socket.read_exact(&mut status).await.unwrap();
    assert_eq!(str::from_utf8(&status).unwrap(), "HTTP/1.1 101");
    until("the connect", || stub.events() == [Connection::Connected]).await;
    socket
}

async fn disconnect_reason(stub: &Stub, limit: Duration) -> String {
    until_within(limit, "the disconnect", || stub.count(Connection::Disconnected) == 1).await;
    stub.connections().last().unwrap().reason.clone().unwrap()
}

#[test]
fn drops_a_client_it_has_not_heard_from_for_25_s() {
    with_stub(async |stub, _| {
        let started = tokio::time::Instant::now();
        let mut socket = connect_without_answering_pings(stub).await;
        let reading = tokio::spawn(async move { tokio::io::copy(&mut socket, &mut tokio::io::sink()).await });
        let reason = disconnect_reason(stub, SILENCE_LIMIT + Duration::from_secs(5)).await;
        assert_eq!(reason, "nothing received for 25 s");
        assert!(started.elapsed() >= SILENCE_LIMIT);
        reading.abort();
    });
}

#[test]
fn keeps_a_client_whose_page_is_suspended_in_the_background_but_whose_browser_still_answers_pings() {
    with_stub(async |stub, _| {
        let client = Client::connected(stub).await;
        tokio::time::sleep(SILENCE_LIMIT + Duration::from_secs(5)).await;
        assert_eq!(stub.events(), [Connection::Connected]);
        assert_eq!(client.close_code(), None);
    });
}

#[test]
fn drops_a_client_that_stops_reading() {
    with_stub(async |stub, _| {
        let socket = connect_without_answering_pings(stub).await;
        let id = "x".repeat(4000);
        for _ in 0..10_000 {
            stub.send(AppEvent::ContainerRemoved(RemovedId { id: id.clone() }));
        }
        assert_eq!(disconnect_reason(stub, Duration::from_secs(20)).await, "the client stopped reading");
        drop(socket);
    });
}
