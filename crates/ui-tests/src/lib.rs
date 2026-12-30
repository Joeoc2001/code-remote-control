pub mod app;
pub mod browser;
pub mod fixtures;
pub mod page;
pub mod stub;

use std::time::{Duration, Instant};

const POLL_INTERVAL: Duration = Duration::from_millis(10);

pub async fn until(what: &str, condition: impl FnMut() -> bool) -> Duration {
    until_within(Duration::from_secs(15), what, condition).await
}

pub async fn until_within(limit: Duration, what: &str, mut condition: impl FnMut() -> bool) -> Duration {
    let started = Instant::now();
    while !condition() {
        assert!(started.elapsed() < limit, "timed out after {limit:?} waiting for {what}");
        tokio::time::sleep(POLL_INTERVAL).await;
    }
    started.elapsed()
}
