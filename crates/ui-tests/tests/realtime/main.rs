mod client;
mod connection_log;
mod events;
mod handshake;
mod liveness;
mod logs;
mod malformed;
mod sources;
mod terminals;

use std::sync::Arc;

use crc_ui_tests::browser::run;
use crc_ui_tests::stub::{Streams, Stub, StubOptions};

use crate::sources::FakeStreams;

const CONTAINER_ID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn with_stub(test: impl AsyncFnOnce(&Stub, &FakeStreams)) {
    let streams = Arc::new(FakeStreams::default());
    with_streams(streams.clone(), async |stub| test(stub, &streams).await);
}

fn with_streams(streams: Arc<dyn Streams>, test: impl AsyncFnOnce(&Stub)) {
    run(async {
        let stub = Stub::start(StubOptions { streams, ..StubOptions::default() }).await;
        test(&stub).await;
        stub.check().await;
    });
}
