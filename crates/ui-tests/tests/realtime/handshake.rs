use std::sync::Arc;
use std::time::Duration;

use crc_protocol::{CLOSE_UNAUTHORIZED, ClientMessage, REALTIME_PATH};
use crc_ui_tests::browser::run;
use crc_ui_tests::stub::{Connection, ConnectionRecord, Stub, StubOptions};
use crc_ui_tests::until;
use reqwest::header::{COOKIE, LOCATION, SET_COOKIE};
use reqwest::redirect::Policy;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::client::{Client, SIZE};
use crate::sources::FakeStreams;
use crate::{CONTAINER_ID, with_stub};

const ACCESS_TOKEN: &str = "s3cret";

fn with_token(test: impl AsyncFnOnce(&Stub, &FakeStreams)) {
    run(async {
        let streams = Arc::new(FakeStreams::default());
        let options = StubOptions { access_token: ACCESS_TOKEN, streams: streams.clone(), ..StubOptions::default() };
        let stub = Stub::start(options).await;
        test(&stub, &streams).await;
        stub.check().await;
    });
}

#[test]
fn is_refused_without_or_with_wrong_credentials_saying_so_and_recorded() {
    with_token(async |stub, streams| {
        for headers in [&[][..], &[("authorization", "Bearer wrong")], &[("cookie", "crc_access=wrong")]] {
            let client = Client::connect(stub, headers).await.unwrap();
            client.send(ClientMessage::TerminalOpen { stream_id: 1, container_id: CONTAINER_ID.into(), size: SIZE });
            assert_eq!(client.closed().await, CLOSE_UNAUTHORIZED, "{headers:?}");
            assert_eq!(client.received(), []);
        }
        let refusal = ConnectionRecord { event: Connection::Refused, reason: Some("unauthorized".into()) };
        assert_eq!(stub.connections(), vec![refusal; 3]);
        assert_eq!(streams.terminals().len(), 0);
    });
}

#[test]
fn is_accepted_with_credentials() {
    with_token(async |stub, _| {
        Client::connected_with(stub, &[("authorization", &format!("Bearer {ACCESS_TOKEN}"))]).await;
    });
}

#[test]
fn is_accepted_with_the_cookie_the_access_token_was_exchanged_for() {
    with_token(async |stub, _| {
        stub.respond("/api/containers", json!([]));
        let http =
            reqwest::Client::builder().redirect(Policy::none()).timeout(Duration::from_secs(10)).build().unwrap();
        let containers = format!("{}/api/containers", stub.origin());
        assert_eq!(http.get(&containers).send().await.unwrap().status(), 401);

        let exchange = http.get(format!("{containers}?access_token={ACCESS_TOKEN}&page=1")).send().await.unwrap();
        assert_eq!(exchange.status(), 302);
        assert_eq!(exchange.headers()[LOCATION], "/api/containers?page=1");
        let set_cookie = exchange.headers()[SET_COOKIE].to_str().unwrap();
        assert!(!set_cookie.to_lowercase().contains("domain"), "{set_cookie}");
        assert!(set_cookie.contains("HttpOnly"), "{set_cookie}");
        let cookie = set_cookie.split(';').next().unwrap();

        Client::connected_with(stub, &[("cookie", cookie)]).await;
        assert_eq!(http.get(&containers).header(COOKIE, cookie).send().await.unwrap().status(), 200);
    });
}

#[test]
fn is_refused_from_another_sites_page_before_the_upgrade() {
    with_stub(async |stub, _| {
        for origin in ["https://evil.example", "null"] {
            assert_eq!(Client::connect(stub, &[("origin", origin)]).await.err(), Some(403), "{origin}");
        }
        until("the refusals", || stub.events() == [Connection::Refused, Connection::Refused]).await;
        Client::connected_with(stub, &[("origin", &stub.origin())]).await;
    });
}

#[test]
fn is_refused_when_the_host_header_is_malformed_leaving_the_server_running() {
    with_stub(async |stub, _| {
        let mut socket = TcpStream::connect(stub.address()).await.unwrap();
        let handshake = [
            &format!("GET {REALTIME_PATH} HTTP/1.1"),
            "Host: a b",
            &format!("Origin: {}", stub.origin()),
            "Connection: Upgrade",
            "Upgrade: websocket",
            "Sec-WebSocket-Version: 13",
            "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==",
            "\r\n",
        ];
        socket.write_all(handshake.join("\r\n").as_bytes()).await.unwrap();
        let mut status = [0; 12];
        socket.read_exact(&mut status).await.unwrap();
        assert_eq!(str::from_utf8(&status).unwrap(), "HTTP/1.1 403");
        Client::connected_with(stub, &[("origin", &stub.origin())]).await;
    });
}
