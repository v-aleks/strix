//! The worker that owns the embedded `SurrealDB` store.
//!
//! The embedded engine recurses deeply, so it needs a thread with a large
//! stack; the default stack of a worker thread is not enough and the process
//! dies with a stack overflow. The worker therefore owns the store on a
//! thread of its own and answers queries over a channel, so the GUI thread
//! never touches the engine.

use std::sync::Arc;

use strix_memory::client::MemoryStore;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

/// The stack the embedded engine needs.
const BIG_STACK: usize = 32 * 1024 * 1024;

/// What the worker is asked to do.
#[derive(Debug, Clone)]
pub enum Request {
    /// Open the store at a URL.
    Open {
        /// The store URL, `surrealkv://…` for an embedded one.
        url: String,
        /// The namespace the artifacts live in.
        namespace: String,
        /// The database inside the namespace.
        database: String,
    },
    /// Read the rows of a table.
    Rows {
        /// The table to read.
        table: String,
        /// How many rows to read.
        limit: usize,
    },
    /// Read how many records every table holds.
    Counts,
    /// Close the store.
    Close,
}

/// What the worker answers.
#[derive(Debug, Clone)]
pub enum Response {
    /// The store was opened.
    Opened {
        /// Where the store keeps its files.
        location: String,
    },
    /// The rows of a table.
    Rows(Vec<serde_json::Value>),
    /// How many records every table holds.
    Counts(Vec<(String, usize)>),
    /// Something went wrong.
    Failed(String),
    /// The worker was closed.
    Closed,
}

/// A worker that owns an embedded store.
pub struct MemoryWorker {
    sender: UnboundedSender<Request>,
    receiver: UnboundedReceiver<Response>,
}

impl MemoryWorker {
    /// Start the worker thread.
    #[must_use]
    pub fn start() -> Self {
        let (sender, receiver) = mpsc::unbounded_channel::<Request>();
        let (answer_sender, answer_receiver) = mpsc::unbounded_channel::<Response>();
        std::thread::Builder::new()
            .name("strix-memory".to_owned())
            .stack_size(BIG_STACK)
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        let _ = answer_sender.send(Response::Failed(format!(
                            "cannot start the memory runtime: {error}"
                        )));
                        return;
                    }
                };
                runtime.block_on(serve(answer_sender, receiver));
            })
            .ok();
        Self {
            sender,
            receiver: answer_receiver,
        }
    }

    /// Ask the worker to do something.
    pub fn send(&self, request: Request) {
        let _ = self.sender.send(request);
    }

    /// Take what the worker answered so far.
    pub fn drain(&mut self) -> Vec<Response> {
        let mut answers = Vec::new();
        while let Ok(response) = self.receiver.try_recv() {
            answers.push(response);
        }
        answers
    }
}

/// The tables the worker counts.
const TABLES: [&str; 14] = [
    "run",
    "agent",
    "message",
    "compaction",
    "tool_call",
    "tool_output",
    "finding",
    "coverage",
    "note",
    "todo",
    "threat_model",
    "http_exchange",
    "llm_request",
    "artifact",
];

/// Answer requests until the channel closes.
async fn serve(sender: UnboundedSender<Response>, mut receiver: mpsc::UnboundedReceiver<Request>) {
    let mut store: Option<Arc<dyn MemoryStore>> = None;
    while let Some(request) = receiver.recv().await {
        match request {
            Request::Open {
                url,
                namespace,
                database,
            } => match open_store(&url, &namespace, &database).await {
                Ok(handle) => {
                    store = Some(handle);
                    let _ = sender.send(Response::Opened { location: url });
                }
                Err(error) => {
                    store = None;
                    let _ = sender.send(Response::Failed(error));
                }
            },
            Request::Rows { table, limit } => {
                let Some(store) = store.as_ref() else {
                    let _ = sender.send(Response::Failed("the store is not open".to_owned()));
                    continue;
                };
                let sql = format!("SELECT * FROM {table} LIMIT {limit};");
                match store.query(&sql, limit).await {
                    Ok(rows) => {
                        let _ = sender.send(Response::Rows(rows));
                    }
                    Err(error) => {
                        let _ = sender.send(Response::Failed(error.to_string()));
                    }
                }
            }
            Request::Counts => {
                let Some(store) = store.as_ref() else {
                    let _ = sender.send(Response::Failed("the store is not open".to_owned()));
                    continue;
                };
                let mut counts = Vec::new();
                for table in TABLES {
                    let sql = format!("SELECT count() AS total FROM {table} GROUP ALL;");
                    let total = store
                        .query(&sql, 1)
                        .await
                        .ok()
                        .and_then(|rows| {
                            rows.first()
                                .and_then(|row| row.get("total"))
                                .and_then(serde_json::Value::as_u64)
                        })
                        .unwrap_or(0);
                    let total = usize::try_from(total).unwrap_or(usize::MAX);
                    counts.push((table.to_owned(), total));
                }
                let _ = sender.send(Response::Counts(counts));
            }
            Request::Close => {
                if let Some(store) = store.as_ref() {
                    let _ = store.shutdown().await;
                }
                store = None;
                let _ = sender.send(Response::Closed);
            }
        }
    }
    if let Some(store) = store.as_ref() {
        let _ = store.shutdown().await;
    }
}

/// Open the store at a URL.
///
/// # Errors
///
/// Returns a message when the store cannot be opened, for example because the
/// directory is locked by a scan that is still running.
#[cfg(feature = "memory")]
pub async fn open_store(
    url: &str,
    namespace: &str,
    database: &str,
) -> Result<Arc<dyn MemoryStore>, String> {
    use strix_memory::client::SurrealStore;
    use strix_memory::config::MemoryConfig;

    let config = MemoryConfig {
        enabled: true,
        url: url.to_owned(),
        namespace: namespace.to_owned(),
        database: database.to_owned(),
        user: None,
        pass: None,
        timeout_secs: 10,
        queue_capacity: 64,
        batch_size: 8,
        max_field_bytes: 65_536,
        chunk_bytes: 262_144,
        recall_limit: 50,
        briefing_chars: 2_000,
        store_outputs: true,
    };
    // The store may still be locked for a moment after the run that wrote it
    // finished, so the open is retried for a few seconds.
    let mut last = String::new();
    for attempt in 0..12 {
        match SurrealStore::open(&config).await {
            Ok(store) => return Ok(Arc::new(store) as Arc<dyn MemoryStore>),
            Err(error) => {
                last = error.to_string();
                if !last.contains("locked") {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(
                    250 * u64::try_from(attempt + 1).unwrap_or(1),
                ))
                .await;
            }
        }
    }
    Err(last)
}

/// Open the store at a URL.
///
/// # Errors
///
/// Always fails: this build carries no memory backend.
#[cfg(not(feature = "memory"))]
pub async fn open_store(
    _url: &str,
    _namespace: &str,
    _database: &str,
) -> Result<Arc<dyn MemoryStore>, String> {
    Err("this build carries no memory backend; rebuild with the `memory` feature".to_owned())
}

#[cfg(all(test, feature = "memory"))]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;
    use std::time::Duration;

    #[test]
    fn the_worker_reads_an_embedded_store() {
        let dir = std::env::temp_dir().join(format!(
            "strix-gui-memory-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let url = format!("surrealkv://{}", dir.display());

        // Fill the store first, then close it: the embedded engine locks its
        // directory while it is open.
        {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime");
            runtime.block_on(async {
                use strix_memory::config::MemoryConfig;
                use strix_memory::events::{FindingRecord, MemoryEvent};

                let config = MemoryConfig {
                    enabled: true,
                    url: url.clone(),
                    namespace: "strix_memory".to_owned(),
                    database: "memory".to_owned(),
                    user: None,
                    pass: None,
                    timeout_secs: 10,
                    queue_capacity: 64,
                    batch_size: 8,
                    max_field_bytes: 65_536,
                    chunk_bytes: 262_144,
                    recall_limit: 50,
                    briefing_chars: 2_000,
                    store_outputs: true,
                };
                // The store opens on a thread with a large stack: the
                // embedded engine needs more than a test thread has.
                let store = strix_memory::sink::store_for(&config).await;
                store.apply_schema().await.expect("schema");
                store
                    .write(&MemoryEvent::Finding(FindingRecord {
                        run_id: "run-file".to_owned(),
                        finding_id: "vuln-0001".to_owned(),
                        title: "Reflected XSS".to_owned(),
                        severity: "high".to_owned(),
                        finding_class: "dynamic".to_owned(),
                        target: Some("https://example.test".to_owned()),
                        description: "The query is echoed back.".to_owned(),
                        impact: None,
                        evidence: None,
                        remediation: None,
                        cvss: None,
                        cwe: None,
                        cve: None,
                        code_locations: None,
                        agent_id: None,
                        agent_name: None,
                        deleted: false,
                        update_history: None,
                        created_at: "2026-12-08T10:00:00Z".to_owned(),
                        updated_at: "2026-12-08T10:00:00Z".to_owned(),
                    }))
                    .await
                    .expect("write");
                store.shutdown().await.expect("shutdown");
            });
        }

        // The worker opens the same file and answers.
        let mut worker = MemoryWorker::start();
        worker.send(Request::Open {
            url,
            namespace: "strix_memory".to_owned(),
            database: "memory".to_owned(),
        });

        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        let mut counts: Vec<(String, usize)> = Vec::new();
        let mut rows: Vec<serde_json::Value> = Vec::new();
        while std::time::Instant::now() < deadline {
            for response in worker.drain() {
                match response {
                    Response::Opened { .. } => {
                        worker.send(Request::Counts);
                    }
                    Response::Counts(found) => {
                        counts = found;
                        worker.send(Request::Rows {
                            table: "finding".to_owned(),
                            limit: 50,
                        });
                    }
                    Response::Rows(found) => rows = found,
                    Response::Failed(error) => panic!("the worker failed: {error}"),
                    Response::Closed => {}
                }
            }
            if !rows.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }

        let findings = counts
            .iter()
            .find(|(table, _)| table == "finding")
            .map_or(0, |(_, count)| *count);
        assert_eq!(findings, 1);
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].get("title").and_then(serde_json::Value::as_str),
            Some("Reflected XSS")
        );

        let _ = std::fs::remove_dir_all(dir);
    }
}
