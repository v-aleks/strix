//! The store the memory is kept in.
//!
//! Two facts about `SurrealDB` 4.0.2 shape this file, both verified against a
//! live server:
//!
//! * a query whose **statement** fails does not fail the query — the error
//!   arrives from `take()` or from `check()`, and `take_errors()` stays
//!   empty. Every write therefore checks each statement it issued, and a
//!   statement that failed is retried on its own so it cannot take the rest
//!   of the batch down;
//! * the `surrealdb` crate is only available with the `surreal` feature, so
//!   the store is written twice: the real one and a no-op for builds without
//!   the backend.

use async_trait::async_trait;
use serde_json::Value;

use crate::events::MemoryEvent;
use crate::schema;

/// What went wrong while talking to the store.
#[derive(Debug, Clone, thiserror::Error)]
pub enum StoreError {
    /// The store could not be reached.
    #[error("memory store is unreachable: {0}")]
    Unreachable(String),
    /// A statement was refused.
    #[error("memory store rejected a statement: {0}")]
    Rejected(String),
    /// The store answered with something unexpected.
    #[error("memory store returned an unexpected result: {0}")]
    Unexpected(String),
    /// The store refused the write because it conflicted with another one.
    ///
    /// `SurrealDB` answers a write that lost a race with `Transaction conflict:
    /// Transaction write conflict. This transaction can be retried`, so the
    /// caller may try again.
    #[error("memory store write conflicted: {0}")]
    Conflict(String),
}

/// A place artifacts are kept and read back from.
#[async_trait]
pub trait MemoryStore: Send + Sync {
    /// Apply the schema, creating anything that is missing.
    async fn apply_schema(&self) -> Result<(), StoreError>;

    /// Write one artifact.
    async fn write(&self, event: &MemoryEvent) -> Result<(), StoreError>;

    /// Write several artifacts, isolating the ones that fail.
    ///
    /// Returns how many were written. A statement that fails is retried on
    /// its own, so one bad record never costs the whole batch.
    async fn write_batch(&self, events: &[MemoryEvent]) -> Result<usize, StoreError>;

    /// Run a read query and return its rows.
    async fn query(&self, sql: &str, limit: usize) -> Result<Vec<Value>, StoreError>;

    /// Run a read query with bound parameters and return its rows.
    ///
    /// The parameters are bound, never pasted into the statement, so a value
    /// that came from a model cannot become part of the query.
    async fn query_with(
        &self,
        sql: &str,
        params: &[(String, Value)],
        limit: usize,
    ) -> Result<Vec<Value>, StoreError>;

    /// Whether the store is reachable right now.
    async fn is_reachable(&self) -> bool;

    /// Close the store and release the files it holds.
    ///
    /// An embedded store locks its directory, so the lock is only released
    /// once the store is shut down: whoever wants to read the artifacts
    /// afterwards has to wait for this.
    async fn shutdown(&self) -> Result<(), StoreError>;
}

/// A store that keeps nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopStore;

#[async_trait]
impl MemoryStore for NoopStore {
    async fn apply_schema(&self) -> Result<(), StoreError> {
        Ok(())
    }

    async fn write(&self, _event: &MemoryEvent) -> Result<(), StoreError> {
        Ok(())
    }

    async fn write_batch(&self, _events: &[MemoryEvent]) -> Result<usize, StoreError> {
        Ok(0)
    }

    async fn query(&self, _sql: &str, _limit: usize) -> Result<Vec<Value>, StoreError> {
        Ok(Vec::new())
    }

    async fn query_with(
        &self,
        _sql: &str,
        _params: &[(String, Value)],
        _limit: usize,
    ) -> Result<Vec<Value>, StoreError> {
        Ok(Vec::new())
    }

    async fn is_reachable(&self) -> bool {
        false
    }

    async fn shutdown(&self) -> Result<(), StoreError> {
        Ok(())
    }
}

/// The statement that writes one artifact.
///
/// The record id is bound as a parameter rather than pasted into the
/// statement: a key with a dash in it (`vuln-0001`) is read as a subtraction
/// when it is written out, and a key that came from a model must never reach
/// the parser at all.
#[must_use]
pub fn upsert_statement() -> &'static str {
    "UPSERT $rid CONTENT $payload;"
}

/// The key a record is stored under.
///
/// Keys are reduced to characters a record id accepts, so a key that came
/// from a model cannot break out of the id.
#[must_use]
pub fn record_key(table: &str, key: &str) -> String {
    let safe: String = key
        .chars()
        .filter(|character| character.is_ascii_alphanumeric() || *character == '-')
        .take(120)
        .collect();
    if safe.is_empty() {
        format!("{table}:x")
    } else {
        format!("{table}:{safe}")
    }
}

/// The statements that create the schema, joined into one query.
#[must_use]
pub fn schema_query() -> String {
    schema::schema_statements().join("\n")
}

#[cfg(feature = "surreal")]
mod real {
    use std::sync::Arc;

    use async_trait::async_trait;
    use serde_json::Value;
    use surrealdb::engine::any::{self, Any};
    use surrealdb::opt::auth::Root;
    use surrealdb::Surreal;

    use super::{MemoryStore, StoreError};
    use crate::config::MemoryConfig;
    use crate::events::MemoryEvent;

    /// A store backed by a real `SurrealDB` instance.
    ///
    /// The handle is cloned, never reconnected: a second connection to the
    /// same embedded directory is refused (`…/LOCK is already locked by
    /// another process`), and one handle serves every agent of the run.
    #[derive(Clone)]
    pub struct SurrealStore {
        db: Arc<Surreal<Any>>,
    }

    impl SurrealStore {
        /// Open the store described by the configuration.
        ///
        /// # Errors
        ///
        /// Returns [`StoreError::Unreachable`] when the instance cannot be
        /// reached or the credentials are refused.
        pub async fn open(config: &MemoryConfig) -> Result<Self, StoreError> {
            let db: Surreal<Any> = any::connect(&config.url)
                .await
                .map_err(|error| StoreError::Unreachable(error.to_string()))?;
            if let (Some(user), Some(pass)) = (&config.user, &config.pass) {
                db.signin(Root {
                    username: user.clone(),
                    password: pass.clone(),
                })
                .await
                .map_err(|error| StoreError::Unreachable(error.to_string()))?;
            }
            // Selecting the namespace creates it, and two runs that start
            // at once can race for it, so the selection is retried.
            let mut attempt = 0u32;
            loop {
                match db.use_ns(&config.namespace).use_db(&config.database).await {
                    Ok(_) => break,
                    Err(error) => {
                        let error = classify(&error);
                        if matches!(error, StoreError::Conflict(_)) && attempt < 5 {
                            attempt += 1;
                            tokio::time::sleep(std::time::Duration::from_millis(
                                50 * u64::from(attempt),
                            ))
                            .await;
                            continue;
                        }
                        return Err(error);
                    }
                }
            }
            Ok(Self { db: Arc::new(db) })
        }

        /// The underlying handle.
        #[must_use]
        pub fn handle(&self) -> &Surreal<Any> {
            &self.db
        }

        /// Whether the instance answers.
        pub async fn ping(&self) -> bool {
            self.db.version().await.is_ok()
        }
    }

    /// The record id a record is stored under.
    fn record_id(table: &str, key: &str) -> surrealdb::types::RecordId {
        let full = super::record_key(table, key);
        let (table, id) = full.split_once(':').unwrap_or((table, key));
        surrealdb::types::RecordId::new(table, id)
    }

    /// Classify a statement error.
    fn classify(error: &surrealdb::Error) -> StoreError {
        if error.is_connection() {
            StoreError::Unreachable(error.message().to_owned())
        } else if is_write_conflict(error.message()) {
            StoreError::Conflict(error.message().to_owned())
        } else {
            StoreError::Rejected(error.message().to_owned())
        }
    }

    /// Whether an error is the retryable write conflict.
    fn is_write_conflict(message: &str) -> bool {
        message.contains("Transaction conflict") || message.contains("write conflict")
    }

    #[async_trait]
    impl MemoryStore for SurrealStore {
        async fn apply_schema(&self) -> Result<(), StoreError> {
            let statements = super::schema_query();
            // Several runs can start at once and race for the same schema, so
            // a conflict is retried rather than reported.
            let mut attempt = 0u32;
            loop {
                let results = self
                    .db
                    .query(&statements)
                    .await
                    .map_err(|error| classify(&error))?;
                // A statement that fails does not fail the query, so the schema
                // is checked explicitly.
                match results.check() {
                    Ok(_) => return Ok(()),
                    Err(error) => {
                        let error = classify(&error);
                        if matches!(error, StoreError::Conflict(_)) && attempt < 5 {
                            attempt += 1;
                            tokio::time::sleep(std::time::Duration::from_millis(
                                50 * u64::from(attempt),
                            ))
                            .await;
                            continue;
                        }
                        return Err(error);
                    }
                }
            }
        }

        async fn write(&self, event: &MemoryEvent) -> Result<(), StoreError> {
            let Some(payload) = event.payload() else {
                return Ok(());
            };
            let record = record_id(event.table(), &event.record_key());
            let mut results = self
                .db
                .query(super::upsert_statement())
                .bind(("rid", record))
                .bind(("payload", payload))
                .await
                .map_err(|error| classify(&error))?;
            // The statement may fail without failing the query, so its own
            // result is checked.
            results
                .take::<Vec<Value>>(0)
                .map_err(|error| classify(&error))?;
            Ok(())
        }

        async fn write_batch(&self, events: &[MemoryEvent]) -> Result<usize, StoreError> {
            if events.is_empty() {
                return Ok(0);
            }
            let mut written = 0usize;
            let mut statement = String::new();
            let mut keys: Vec<String> = Vec::with_capacity(events.len());
            let mut payloads: Vec<Value> = Vec::with_capacity(events.len());
            for (index, event) in events.iter().enumerate() {
                let Some(payload) = event.payload() else {
                    continue;
                };
                keys.push(format!("r{index}"));
                payloads.push(payload);
                statement.push_str(super::upsert_statement());
            }
            if payloads.is_empty() {
                return Ok(0);
            }
            let mut query = self.db.query(statement);
            for (index, ((key, payload), event)) in keys
                .iter()
                .zip(payloads.iter())
                .zip(events.iter())
                .enumerate()
            {
                // The record id is bound as a parameter, so a key with a dash
                // in it is never read as an expression.
                query = query.bind((key.as_str(), record_id(event.table(), &event.record_key())));
                query = query.bind((format!("p{index}").as_str(), payload.clone()));
            }
            let mut results = query.await.map_err(|error| classify(&error))?;
            // Each statement is checked on its own: one failure must not take
            // the rest of the batch with it.
            for index in 0..payloads.len() {
                match results.take::<Vec<Value>>(index) {
                    Ok(_) => written += 1,
                    Err(error) => {
                        tracing::warn!("memory: a statement failed, retrying it alone: {error}");
                        if let Some(event) = events.get(index) {
                            if self.write(event).await.is_ok() {
                                written += 1;
                            }
                        }
                    }
                }
            }
            Ok(written)
        }

        async fn query(&self, sql: &str, limit: usize) -> Result<Vec<Value>, StoreError> {
            self.query_with(sql, &[], limit).await
        }

        async fn query_with(
            &self,
            sql: &str,
            params: &[(String, Value)],
            limit: usize,
        ) -> Result<Vec<Value>, StoreError> {
            let mut query = self.db.query(sql);
            for (name, value) in params {
                query = query.bind((name.as_str(), value.clone()));
            }
            let mut results = query.await.map_err(|error| classify(&error))?;
            let rows = results
                .take::<Vec<Value>>(0)
                .map_err(|error| classify(&error))?;
            Ok(rows.into_iter().take(limit).collect())
        }

        async fn is_reachable(&self) -> bool {
            self.db.version().await.is_ok()
        }

        async fn shutdown(&self) -> Result<(), StoreError> {
            self.db
                .shutdown()
                .await
                .map_err(|error| StoreError::Unreachable(error.to_string()))
        }
    }
}

#[cfg(feature = "surreal")]
pub use crate::threaded_store::ThreadedStore;
#[cfg(feature = "surreal")]
pub use real::SurrealStore;
