#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The writer: a full queue drops, a broken store never blocks the scan.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use strix_memory::client::{MemoryStore, StoreError};
use strix_memory::config::MemoryConfig;
use strix_memory::events::{MemoryEvent, NoteRecord};
use strix_memory::sink::{MemorySink, NoopSink, SurrealSink};

/// A store that records what it was asked to write.
#[derive(Default)]
struct FakeStore {
    written: Mutex<Vec<MemoryEvent>>,
    batches: AtomicUsize,
    fail: Mutex<bool>,
    fail_with: Mutex<Option<StoreError>>,
}

#[async_trait]
impl MemoryStore for FakeStore {
    async fn apply_schema(&self) -> Result<(), StoreError> {
        Ok(())
    }

    async fn write(&self, event: &MemoryEvent) -> Result<(), StoreError> {
        self.written
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(event.clone());
        Ok(())
    }

    async fn write_batch(&self, events: &[MemoryEvent]) -> Result<usize, StoreError> {
        self.batches.fetch_add(1, Ordering::Relaxed);
        let failure = self
            .fail_with
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(error) = failure {
            return Err(error);
        }
        if *self
            .fail
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            return Err(StoreError::Unreachable("the store is down".to_owned()));
        }
        let mut written = self
            .written
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        written.extend(events.iter().cloned());
        Ok(events.len())
    }

    async fn query(&self, _sql: &str, _limit: usize) -> Result<Vec<serde_json::Value>, StoreError> {
        Ok(Vec::new())
    }

    async fn query_with(
        &self,
        _sql: &str,
        _params: &[(String, serde_json::Value)],
        _limit: usize,
    ) -> Result<Vec<serde_json::Value>, StoreError> {
        Ok(Vec::new())
    }

    async fn shutdown(&self) -> Result<(), StoreError> {
        Ok(())
    }

    async fn is_reachable(&self) -> bool {
        !*self
            .fail
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn note(id: &str) -> MemoryEvent {
    MemoryEvent::Note(NoteRecord {
        run_id: "run-1".to_owned(),
        note_id: id.to_owned(),
        agent_id: "root-000".to_owned(),
        title: "A note".to_owned(),
        content: "Body".to_owned(),
        category: "general".to_owned(),
        tags: vec![],
        created_at: "2026-12-07T10:00:00Z".to_owned(),
    })
}

fn config(queue_capacity: usize, batch_size: usize) -> MemoryConfig {
    MemoryConfig {
        enabled: true,
        url: "mem://".to_owned(),
        namespace: "strix".to_owned(),
        database: "memory".to_owned(),
        user: None,
        pass: None,
        timeout_secs: 10,
        queue_capacity,
        batch_size,
        max_field_bytes: 1024,
        chunk_bytes: 1024,
        recall_limit: 10,
        briefing_chars: 2_000,
        store_outputs: true,
    }
}

#[tokio::test]
async fn events_reach_the_store() {
    let store = Arc::new(FakeStore::default());
    let sink = SurrealSink::start(store.clone(), &config(64, 4));
    for index in 0..4 {
        sink.record(note(&format!("n{index}")));
    }
    // The writer batches on its own; give it a moment to drain.
    for _ in 0..50 {
        if !store
            .written
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(
        store
            .written
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len(),
        4
    );
}

#[tokio::test]
async fn a_full_queue_drops_instead_of_blocking() {
    let store = Arc::new(FakeStore::default());
    // A queue of one and a batch of one: the writer takes the first event
    // and never drains fast enough for the rest.
    let sink = SurrealSink::start(store, &config(1, 1));
    for index in 0..500 {
        sink.record(note(&format!("n{index}")));
    }
    let stats = sink.stats();
    assert!(
        stats.dropped > 0,
        "a full queue must drop events, got {stats:?}"
    );
}

#[tokio::test]
async fn a_broken_store_never_fails_the_scan() {
    let store = Arc::new(FakeStore::default());
    *store
        .fail
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
    let sink = SurrealSink::start(store, &config(64, 2));
    sink.record(note("n1"));
    // The record call returns at once, whatever the store does.
    for _ in 0..20 {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let stats = sink.stats();
    assert!(
        stats.queued > 0,
        "the event must have been queued: {stats:?}"
    );
}

#[tokio::test]
async fn a_refused_batch_is_counted_as_failed() {
    let store = Arc::new(FakeStore::default());
    *store
        .fail_with
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) =
        Some(StoreError::Rejected("nope".to_owned()));
    let sink = SurrealSink::start(store, &config(64, 2));
    sink.record(note("n1"));
    for _ in 0..50 {
        if sink.stats().failed > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let stats = sink.stats();
    assert!(
        stats.failed > 0,
        "a refused batch must be counted: {stats:?}"
    );
}

#[tokio::test]
async fn a_noop_sink_keeps_nothing_and_never_fails() {
    let sink = NoopSink;
    sink.record(note("n1"));
    let stats = sink.stats();
    assert_eq!(stats.queued, 0);
    assert_eq!(stats.written, 0);
    sink.flush();
}

#[tokio::test]
async fn a_disabled_sink_accepts_events_without_writing_them() {
    let sink = SurrealSink::disabled();
    sink.record(note("n1"));
    assert_eq!(sink.stats().written, 0);
}
