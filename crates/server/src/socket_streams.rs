use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;

use anyhow::bail;
use async_trait::async_trait;
use crc_protocol::StreamId;
use futures_util::stream::{BoxStream, FuturesUnordered};
use futures_util::{FutureExt, StreamExt};
use parking_lot::Mutex;
use tokio_util::task::TaskTracker;
use tokio_util::task::task_tracker::TaskTrackerToken;

const MAX_UNACKNOWLEDGED_CHUNKS: usize = 32;

#[async_trait]
pub trait StreamSource: Send + Sync + 'static {
    async fn dispose(&self) -> anyhow::Result<()>;
}

struct Entry<Source> {
    opening: u64,
    source: Option<Arc<Source>>,
}

struct Entries<Source> {
    openings: u64,
    by_stream: HashMap<StreamId, Entry<Source>>,
}

pub struct SocketStreams<Source> {
    entries: Mutex<Entries<Source>>,
    releases: TaskTracker,
}

pub struct Reservation<Source> {
    streams: Arc<SocketStreams<Source>>,
    stream_id: StreamId,
    opening: u64,
    _unsettled: TaskTrackerToken,
}

impl<Source: StreamSource> SocketStreams<Source> {
    pub fn new(releases: TaskTracker) -> Arc<Self> {
        Arc::new(SocketStreams { entries: Mutex::new(Entries { openings: 0, by_stream: HashMap::new() }), releases })
    }

    pub fn reserve(self: &Arc<Self>, stream_id: StreamId) -> anyhow::Result<Reservation<Source>> {
        let mut entries = self.entries.lock();
        if entries.by_stream.contains_key(&stream_id) {
            bail!("Stream {stream_id} is already open");
        }
        entries.openings += 1;
        let opening = entries.openings;
        entries.by_stream.insert(stream_id, Entry { opening, source: None });
        Ok(Reservation { streams: self.clone(), stream_id, opening, _unsettled: self.releases.token() })
    }

    pub fn get(&self, stream_id: StreamId) -> Option<Arc<Source>> {
        self.entries.lock().by_stream.get(&stream_id)?.source.clone()
    }

    pub fn holds(&self, stream_id: StreamId, source: &Arc<Source>) -> bool {
        self.get(stream_id).is_some_and(|held| Arc::ptr_eq(&held, source))
    }

    pub fn close(&self, stream_id: StreamId) -> bool {
        let Some(entry) = self.entries.lock().by_stream.remove(&stream_id) else { return false };
        if let Some(source) = entry.source {
            self.release(source);
        }
        true
    }

    pub fn close_source(&self, stream_id: StreamId, source: &Arc<Source>) -> bool {
        self.holds(stream_id, source) && self.close(stream_id)
    }

    pub fn close_all(&self) {
        let stream_ids: Vec<StreamId> = self.entries.lock().by_stream.keys().copied().collect();
        for stream_id in stream_ids {
            self.close(stream_id);
        }
    }

    fn release(&self, source: Arc<Source>) {
        self.releases.spawn(async move {
            if let Err(err) = source.dispose().await {
                eprintln!("Failed to release a stream: {err:?}");
            }
        });
    }
}

impl<Source: StreamSource> Reservation<Source> {
    pub async fn open(
        self,
        opener: impl Future<Output = anyhow::Result<Source>>,
    ) -> anyhow::Result<Option<Arc<Source>>> {
        let opened = opener.await;
        let mut entries = self.streams.entries.lock();
        let entry = entries.by_stream.get_mut(&self.stream_id).filter(|entry| entry.opening == self.opening);
        match (opened, entry) {
            (Ok(source), Some(entry)) => Ok(Some(entry.source.insert(Arc::new(source)).clone())),
            (Ok(source), None) => {
                self.streams.release(Arc::new(source));
                Ok(None)
            }
            (Err(err), entry) => {
                if entry.is_some() {
                    entries.by_stream.remove(&self.stream_id);
                }
                Err(err)
            }
        }
    }
}

pub async fn relay<Chunk, Received: Future>(
    mut chunks: BoxStream<'static, anyhow::Result<Chunk>>,
    send: impl Fn(Chunk) -> Received,
) -> anyhow::Result<()> {
    let mut unacknowledged = FuturesUnordered::new();
    loop {
        tokio::select! {
            biased;
            Some(()) = unacknowledged.next(), if !unacknowledged.is_empty() => {}
            chunk = chunks.next(), if unacknowledged.len() < MAX_UNACKNOWLEDGED_CHUNKS => match chunk {
                Some(chunk) => unacknowledged.push(send(chunk?).map(|_| ())),
                None => return Ok(()),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use anyhow::anyhow;
    use futures_util::stream;
    use tokio::sync::oneshot;

    use super::*;

    #[derive(Clone, Default)]
    struct Source(Arc<AtomicUsize>);

    impl Source {
        fn disposed(&self) -> usize {
            self.0.load(Ordering::Relaxed)
        }
    }

    #[async_trait]
    impl StreamSource for Source {
        async fn dispose(&self) -> anyhow::Result<()> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
    }

    async fn settled(releases: &TaskTracker) {
        releases.close();
        releases.wait().await;
    }

    async fn open(streams: &Arc<SocketStreams<Source>>, stream_id: StreamId) -> anyhow::Result<Source> {
        let source = Source::default();
        streams.reserve(stream_id)?.open(async { Ok(source.clone()) }).await?;
        Ok(source)
    }

    #[tokio::test]
    async fn disposes_a_source_that_finishes_opening_after_its_stream_was_closed() {
        let releases = TaskTracker::new();
        let streams = SocketStreams::new(releases.clone());
        let opened = Source::default();
        let (finish_opening, opening_finished) = oneshot::channel();
        let opening = streams.reserve(1).unwrap().open(async { Ok(opening_finished.await?) });

        assert!(streams.close(1));
        finish_opening.send(opened.clone()).ok().unwrap();

        assert!(opening.await.unwrap().is_none());
        settled(&releases).await;
        assert_eq!(opened.disposed(), 1);
        assert!(streams.get(1).is_none());
    }

    #[tokio::test]
    async fn a_late_source_does_not_take_over_a_stream_id_opened_again() {
        let releases = TaskTracker::new();
        let streams = SocketStreams::new(releases.clone());
        let late = streams.reserve(1).unwrap();
        assert!(streams.close(1));
        let current = open(&streams, 1).await.unwrap();

        let source = Source::default();
        assert!(late.open(async { Ok(source.clone()) }).await.unwrap().is_none());
        settled(&releases).await;
        assert_eq!((source.disposed(), current.disposed()), (1, 0));
        assert!(Arc::ptr_eq(&streams.get(1).unwrap().0, &current.0));
    }

    #[tokio::test]
    async fn is_not_settled_while_a_source_is_still_opening() {
        let releases = TaskTracker::new();
        let streams = SocketStreams::<Source>::new(releases.clone());
        let reservation = streams.reserve(1).unwrap();
        streams.close_all();
        assert!(settled(&releases).now_or_never().is_none());

        let source = Source::default();
        reservation.open(async { Ok(source.clone()) }).await.unwrap();
        settled(&releases).await;
        assert_eq!(source.disposed(), 1);
    }

    #[tokio::test]
    async fn disposes_each_source_once_however_often_it_is_closed() {
        let releases = TaskTracker::new();
        let streams = SocketStreams::new(releases.clone());
        let first = open(&streams, 1).await.unwrap();
        let second = open(&streams, 2).await.unwrap();

        assert!(streams.close(1));
        assert!(!streams.close(1));
        streams.close_all();
        streams.close_all();
        settled(&releases).await;

        assert_eq!((first.disposed(), second.disposed()), (1, 1));
    }

    #[tokio::test]
    async fn refuses_to_open_a_stream_id_twice_and_frees_the_id_when_opening_fails() {
        let streams = SocketStreams::<Source>::new(TaskTracker::new());
        let failed = streams.reserve(1).unwrap().open(async { Err(anyhow!("no such container")) }).await;
        assert_eq!(failed.err().unwrap().to_string(), "no such container");
        open(&streams, 1).await.unwrap();
        assert_eq!(open(&streams, 1).await.err().unwrap().to_string(), "Stream 1 is already open");
    }

    #[tokio::test]
    async fn stops_reading_while_the_client_has_not_acknowledged_then_delivers_the_rest_in_order() {
        let received = Arc::new(Mutex::new(Vec::new()));
        let acknowledgements = Arc::new(Mutex::new(Vec::new()));
        let relaying = tokio::spawn(relay(stream::iter((0..100).map(Ok)).boxed(), {
            let (received, acknowledgements) = (received.clone(), acknowledgements.clone());
            move |chunk: usize| {
                let (acknowledge, acknowledged) = oneshot::channel::<()>();
                received.lock().push(chunk);
                acknowledgements.lock().push(acknowledge);
                acknowledged
            }
        }));
        tokio::task::yield_now().await;
        assert_eq!(received.lock().len(), MAX_UNACKNOWLEDGED_CHUNKS);
        tokio::task::yield_now().await;
        assert_eq!(received.lock().len(), MAX_UNACKNOWLEDGED_CHUNKS);

        while received.lock().len() < 100 {
            assert!(!acknowledgements.lock().is_empty(), "the relay never resumed");
            acknowledgements.lock().remove(0).send(()).unwrap();
            tokio::task::yield_now().await;
        }
        acknowledgements.lock().clear();
        relaying.await.unwrap().unwrap();
        assert_eq!(*received.lock(), (0..100).collect::<Vec<_>>());
    }
}
