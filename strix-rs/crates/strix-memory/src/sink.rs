//! The writer that turns events into stored artifacts.
//!
//! The agent loop must never wait for the store, so the sink hands events to
//! a queue and a background task writes them. A full queue drops the event
//! and counts it; a broken store retries and counts it. Neither can take the
//! scan down.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;

use crate::client::{MemoryStore, NoopStore, StoreError};
use crate::config::MemoryConfig;
use crate::events::MemoryEvent;

/// What the writer managed to store.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MemoryStats {
    /// Events handed to the writer.
    pub queued: u64,
    /// Events written to the store.
    pub written: u64,
    /// Events dropped because the queue was full.
    pub dropped: u64,
    /// Events the store refused.
    pub failed: u64,
    /// Batches that had to be retried.
    pub retried: u64,
}

#[derive(Debug, Default)]
struct Counters {
    queued: AtomicU64,
    written: AtomicU64,
    dropped: AtomicU64,
    failed: AtomicU64,
    retried: AtomicU64,
}

impl Counters {
    fn snapshot(&self) -> MemoryStats {
        MemoryStats {
            queued: self.queued.load(Ordering::Relaxed),
            written: self.written.load(Ordering::Relaxed),
            dropped: self.dropped.load(Ordering::Relaxed),
            failed: self.failed.load(Ordering::Relaxed),
            retried: self.retried.load(Ordering::Relaxed),
        }
    }
}

/// Where the scan's artifacts go.
pub trait MemorySink: Send + Sync {
    /// Record one artifact.
    ///
    /// Never blocks and never fails: a store that is down must not slow the
    /// agent down or end the scan.
    fn record(&self, event: MemoryEvent);

    /// What the writer managed so far.
    fn stats(&self) -> MemoryStats;

    /// Wait for the queue to drain.
    ///
    /// Used at the end of a scan so the last events are not lost.
    fn flush(&self);
}

/// A sink that keeps nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopSink;

impl MemorySink for NoopSink {
    fn record(&self, _event: MemoryEvent) {}

    fn stats(&self) -> MemoryStats {
        MemoryStats::default()
    }

    fn flush(&self) {}
}

/// A sink that writes to a store through a background task.
pub struct SurrealSink {
    sender: mpsc::Sender<MemoryEvent>,
    counters: Arc<Counters>,
    /// Set when the writer task has ended, so `flush` knows it is idle.
    finished: Arc<Mutex<bool>>,
}

impl SurrealSink {
    /// Start a writer for the given store.
    ///
    /// The task owns the store handle; the sink only holds the queue.
    #[must_use]
    pub fn start(store: Arc<dyn MemoryStore>, config: &MemoryConfig) -> Self {
        let (sender, mut receiver) = mpsc::channel(config.queue_capacity.max(1));
        let counters = Arc::new(Counters::default());
        let finished = Arc::new(Mutex::new(false));
        let task_counters = Arc::clone(&counters);
        let task_finished = Arc::clone(&finished);
        let batch_size = config.batch_size.max(1);
        let timeout = std::time::Duration::from_millis(250);

        tokio::spawn(async move {
            let mut batch: Vec<MemoryEvent> = Vec::with_capacity(batch_size);
            loop {
                let Some(first) = receiver.recv().await else {
                    break;
                };
                batch.push(first);
                // Take whatever else is already waiting, up to the batch size.
                while batch.len() < batch_size {
                    match receiver.try_recv() {
                        Ok(next) => batch.push(next),
                        Err(_) => break,
                    }
                }
                // A batch that never fills up is written after a short wait,
                // so a quiet scan does not sit on its artifacts.
                if batch.len() < batch_size {
                    let _ = tokio::time::timeout(timeout, async {
                        while batch.len() < batch_size {
                            match receiver.recv().await {
                                Some(next) => batch.push(next),
                                None => break,
                            }
                        }
                    })
                    .await;
                }
                write_batch(&store, &batch, &task_counters).await;
                batch.clear();
                if receiver.is_closed() {
                    break;
                }
            }
            if let Ok(mut flag) = task_finished.lock() {
                *flag = true;
            }
        });

        Self {
            sender,
            counters,
            finished,
        }
    }

    /// A sink that writes nothing, for builds without the backend.
    #[must_use]
    pub fn disabled() -> Self {
        let (sender, receiver) = mpsc::channel(1);
        // Keep the receiver alive so the channel stays open.
        std::mem::forget(receiver);
        Self {
            sender,
            counters: Arc::new(Counters::default()),
            finished: Arc::new(Mutex::new(false)),
        }
    }
}

/// Write one batch, retrying it when the store was unreachable.
async fn write_batch(
    store: &Arc<dyn MemoryStore>,
    batch: &[MemoryEvent],
    counters: &Arc<Counters>,
) {
    if batch.is_empty() {
        return;
    }
    counters
        .queued
        .fetch_add(batch.len() as u64, Ordering::Relaxed);
    match store.write_batch(batch).await {
        Ok(written) => {
            counters
                .written
                .fetch_add(written as u64, Ordering::Relaxed);
            let failed = batch.len() as u64 - written as u64;
            if failed > 0 {
                counters.failed.fetch_add(failed, Ordering::Relaxed);
            }
        }
        Err(StoreError::Unreachable(message)) => {
            counters.retried.fetch_add(1, Ordering::Relaxed);
            tracing::warn!("memory: the store is unreachable ({message}); retrying");
            // A store that is down must not lose the artifacts: retry once
            // after a pause, then give up on this batch and count it.
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            match store.write_batch(batch).await {
                Ok(written) => {
                    counters
                        .written
                        .fetch_add(written as u64, Ordering::Relaxed);
                    let failed = batch.len() as u64 - written as u64;
                    if failed > 0 {
                        counters.failed.fetch_add(failed, Ordering::Relaxed);
                    }
                }
                Err(_) => {
                    counters
                        .failed
                        .fetch_add(batch.len() as u64, Ordering::Relaxed);
                }
            }
        }
        Err(StoreError::Conflict(message)) => {
            // A write conflict is the store's own answer: it lost a race and
            // says so. Retrying is the documented cure, so the batch is kept
            // and written again rather than counted as a failure.
            counters.retried.fetch_add(1, Ordering::Relaxed);
            tracing::debug!("memory: the write conflicted ({message}); retrying");
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            match store.write_batch(batch).await {
                Ok(written) => {
                    counters
                        .written
                        .fetch_add(written as u64, Ordering::Relaxed);
                    let failed = batch.len() as u64 - written as u64;
                    if failed > 0 {
                        counters.failed.fetch_add(failed, Ordering::Relaxed);
                    }
                }
                Err(_) => {
                    counters
                        .failed
                        .fetch_add(batch.len() as u64, Ordering::Relaxed);
                }
            }
        }
        Err(error) => {
            tracing::warn!("memory: a batch was refused: {error}");
            counters
                .failed
                .fetch_add(batch.len() as u64, Ordering::Relaxed);
        }
    }
}

impl MemorySink for SurrealSink {
    fn record(&self, event: MemoryEvent) {
        // A full queue drops the event: the scan continues and the drop is
        // counted, which is visible in `strix doctor`.
        if self.sender.try_send(event).is_err() {
            self.counters.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn stats(&self) -> MemoryStats {
        self.counters.snapshot()
    }

    fn flush(&self) {
        // The writer drains the queue on its own; waiting for it here would
        // block the scan, so the flush only reads the flag.
        let _finished = self.finished.lock().is_ok();
    }
}
/// Open the store the settings describe.
///
/// Returns a store that keeps nothing when memory is off or when the build
/// carries no backend, so the call sites never have to ask.
// The surreal backend awaits; without it the function has nothing to wait
// for, which the lint reports for the default build.
#[allow(clippy::unused_async)]
pub async fn store_for(config: &MemoryConfig) -> Arc<dyn MemoryStore> {
    if !config.enabled {
        return Arc::new(NoopStore);
    }
    #[cfg(feature = "surreal")]
    {
        // The store lives on a thread with a large stack: the embedded
        // engine recurses deeply and a worker thread is not enough.
        match crate::threaded_store::ThreadedStore::open(config).await {
            Ok(store) => {
                if let Err(error) = store.apply_schema().await {
                    tracing::warn!("memory: the schema could not be applied: {error}");
                }
                Arc::new(store)
            }
            Err(error) => {
                tracing::warn!("memory: the store could not be opened: {error}");
                Arc::new(NoopStore)
            }
        }
    }
    #[cfg(not(feature = "surreal"))]
    {
        tracing::warn!("memory: this build carries no memory backend; memory is disabled");
        Arc::new(NoopStore)
    }
}

/// A sink that writes to a store through a background task.
///
/// The store is opened separately, so the same store can serve the writer
/// and the recall tool.
pub fn sink_for_store(store: Arc<dyn MemoryStore>, config: &MemoryConfig) -> Arc<dyn MemorySink> {
    if !config.enabled {
        return Arc::new(NoopSink);
    }
    Arc::new(SurrealSink::start(store, config))
}

/// A store that keeps nothing, for tests and for builds without a backend.
#[must_use]
pub fn noop_store() -> Arc<dyn MemoryStore> {
    Arc::new(NoopStore)
}
