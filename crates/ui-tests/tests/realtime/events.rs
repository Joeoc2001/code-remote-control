use crc_protocol::{AppEvent, RemovedId};
use crc_ui_tests::stub::{Connection, Stub};
use crc_ui_tests::until;

use crate::client::Client;
use crate::with_stub;

fn remove(stub: &Stub, id: &str) {
    stub.send(AppEvent::ContainerRemoved(RemovedId { id: id.into() }));
}

#[test]
fn reach_every_connected_client() {
    with_stub(async |stub, _| {
        let both = tokio::join!(Client::connected(stub), Client::connected(stub));
        remove(stub, "gone");
        for client in [both.0, both.1] {
            until("the event", || !client.app_events().is_empty()).await;
            assert_eq!(client.app_events(), [AppEvent::ContainerRemoved(RemovedId { id: "gone".into() })]);
        }
    });
}

#[test]
fn missed_while_disconnected_are_not_replayed() {
    with_stub(async |stub, _| {
        let (first, witness) = (Client::connected(stub).await, Client::connected(stub).await);
        remove(stub, "before");
        until("the first event", || first.app_events().len() == 1).await;
        first.close(1000);
        until("the disconnect", || stub.count(Connection::Disconnected) == 1).await;
        remove(stub, "during");
        until("the event during the disconnect", || witness.removed_containers() == ["before", "during"]).await;

        let second = Client::connected(stub).await;
        remove(stub, "after");
        until("the event after the reconnect", || !second.app_events().is_empty()).await;
        assert_eq!(first.removed_containers(), ["before"]);
        assert_eq!(second.removed_containers(), ["after"]);
    });
}

#[test]
fn reach_a_client_in_a_burst_in_order() {
    with_stub(async |stub, _| {
        let client = Client::connected(stub).await;
        let sent: Vec<String> = (0..2000).map(|index| index.to_string()).collect();
        for id in &sent {
            remove(stub, id);
        }
        until("every event", || client.app_events().len() == sent.len()).await;
        assert_eq!(client.removed_containers(), sent);
    });
}
