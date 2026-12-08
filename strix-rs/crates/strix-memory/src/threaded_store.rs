//! A store that lives on a thread with a large stack.
//!
//! The embedded engine recurses deeply, so it needs more stack than a worker
//! thread has: the default stack is not enough and the process dies with a
//! stack overflow. The real store therefore lives on a thread of its own and
//! every call is forwarded to it, which keeps the engine safe wherever it is
//! used: the agent loop, the tool calls, the recall and the dashboard all
//! talk to the same store without knowing where it runs.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot::Sender;

use crate::client::{MemoryStore, StoreError, SurrealStore};
use crate::config::MemoryConfig;
use crate::events::MemoryEvent;

/// The stack the embedded engine needs.
const STORE_STACK: usize = 32 * 1024 * 1024;

/// What the store thread is asked to do.
enum ThreadedRequest {
    /// Apply the schema.
    ApplySchema(Sender<Result<(), StoreError>>),
    /// Write one artifact.
    Write(Box<MemoryEvent>, Sender<Result<(), StoreError>>),
    /// Write several artifacts.
    WriteBatch(Vec<MemoryEvent>, Sender<Result<usize, StoreError>>),
    /// Read the rows of a query.
    Query(String, usize, Sender<Result<Vec<Value>, StoreError>>),
    /// Read the rows of a query with bound parameters.
    QueryWith(
        String,
        Vec<(String, Value)>,
        usize,
        Sender<Result<Vec<Value>, StoreError>>,
    ),
    /// Ask whether the store answers.
    Reachable(Sender<bool>),
    /// Close the store.
    Shutdown(Sender<Result<(), StoreError>>),
}

/// A store that lives on a thread with a large stack.
pub struct ThreadedStore {
    sender: UnboundedSender<ThreadedRequest>,
}

impl Drop for ThreadedStore {
    fn drop(&mut self) {
        // The store locks its directory while it is open, so the thread is
        // asked to close it before the handle goes away. The answer is only
        // waited for outside a runtime: inside one, blocking would stall the
        // very tasks that have to close the store.
        let (sender, receiver) = tokio::sync::oneshot::channel();
        if self.sender.send(ThreadedRequest::Shutdown(sender)).is_err() {
            return;
        }
        if tokio::runtime::Handle::try_current().is_err() {
            let _ = receiver.blocking_recv();
        }
    }
}

impl ThreadedStore {
    /// Open the store described by the configuration.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Unreachable`] when the instance cannot be
    /// reached or the credentials are refused.
    pub async fn open(config: &MemoryConfig) -> Result<Self, StoreError> {
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let config = config.clone();
        let (reply_sender, reply_receiver) = tokio::sync::oneshot::channel();
        std::thread::Builder::new()
            .name("strix-memory-store".to_owned())
            .stack_size(STORE_STACK)
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        let _ = reply_sender.send(Err(StoreError::Unreachable(format!(
                            "cannot start the store runtime: {error}"
                        ))));
                        return;
                    }
                };
                runtime.block_on(async move {
                    let store = match SurrealStore::open(&config).await {
                        Ok(store) => store,
                        Err(error) => {
                            let _ = reply_sender.send(Err(error));
                            return;
                        }
                    };
                    let _ = reply_sender.send(Ok(()));
                    serve(store, &mut receiver).await;
                });
            })
            .map_err(|error| {
                StoreError::Unreachable(format!("cannot spawn the store thread: {error}"))
            })?;
        match reply_receiver.await {
            Ok(Ok(())) => Ok(Self { sender }),
            Ok(Err(error)) => Err(error),
            Err(_) => Err(StoreError::Unreachable(
                "the store thread died before it answered".to_owned(),
            )),
        }
    }

    /// Send one request to the store thread and wait for its answer.
    async fn call<T>(
        &self,
        build: impl FnOnce(Sender<Result<T, StoreError>>) -> ThreadedRequest,
    ) -> Result<T, StoreError>
    where
        T: Send + 'static,
    {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        if self.sender.send(build(sender)).is_err() {
            return Err(StoreError::Unreachable(
                "the store thread is gone".to_owned(),
            ));
        }
        receiver.await.unwrap_or_else(|_| {
            Err(StoreError::Unreachable(
                "the store thread did not answer".to_owned(),
            ))
        })
    }
}

/// Answer requests until the channel closes.
async fn serve(
    store: SurrealStore,
    receiver: &mut tokio::sync::mpsc::UnboundedReceiver<ThreadedRequest>,
) {
    while let Some(request) = receiver.recv().await {
        match request {
            ThreadedRequest::ApplySchema(reply) => {
                let _ = reply.send(store.apply_schema().await);
            }
            ThreadedRequest::Write(event, reply) => {
                let _ = reply.send(store.write(&event).await);
            }
            ThreadedRequest::WriteBatch(events, reply) => {
                let _ = reply.send(store.write_batch(&events).await);
            }
            ThreadedRequest::Query(sql, limit, reply) => {
                let _ = reply.send(store.query(&sql, limit).await);
            }
            ThreadedRequest::QueryWith(sql, params, limit, reply) => {
                let _ = reply.send(store.query_with(&sql, &params, limit).await);
            }
            ThreadedRequest::Reachable(reply) => {
                let _ = reply.send(store.is_reachable().await);
            }
            ThreadedRequest::Shutdown(reply) => {
                let _ = reply.send(store.shutdown().await);
                break;
            }
        }
    }
}

#[async_trait]
impl MemoryStore for ThreadedStore {
    async fn apply_schema(&self) -> Result<(), StoreError> {
        self.call(ThreadedRequest::ApplySchema).await
    }

    async fn write(&self, event: &MemoryEvent) -> Result<(), StoreError> {
        let event = event.clone();
        self.call(|reply| ThreadedRequest::Write(Box::new(event), reply))
            .await
    }

    async fn write_batch(&self, events: &[MemoryEvent]) -> Result<usize, StoreError> {
        let events = events.to_vec();
        self.call(|reply| ThreadedRequest::WriteBatch(events, reply))
            .await
    }

    async fn query(&self, sql: &str, limit: usize) -> Result<Vec<Value>, StoreError> {
        let sql = sql.to_owned();
        self.call(|reply| ThreadedRequest::Query(sql, limit, reply))
            .await
    }

    async fn query_with(
        &self,
        sql: &str,
        params: &[(String, Value)],
        limit: usize,
    ) -> Result<Vec<Value>, StoreError> {
        let sql = sql.to_owned();
        let params = params.to_vec();
        self.call(|reply| ThreadedRequest::QueryWith(sql, params, limit, reply))
            .await
    }

    async fn is_reachable(&self) -> bool {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        if self
            .sender
            .send(ThreadedRequest::Reachable(sender))
            .is_err()
        {
            return false;
        }
        receiver.await.unwrap_or(false)
    }

    async fn shutdown(&self) -> Result<(), StoreError> {
        self.call(ThreadedRequest::Shutdown).await
    }
}

/// Open the store described by the configuration, on its own thread.
///
/// # Errors
///
/// Returns [`StoreError::Unreachable`] when the instance cannot be reached.
pub async fn open_threaded(config: &MemoryConfig) -> Result<Arc<dyn MemoryStore>, StoreError> {
    ThreadedStore::open(config)
        .await
        .map(|store| Arc::new(store) as Arc<dyn MemoryStore>)
}
