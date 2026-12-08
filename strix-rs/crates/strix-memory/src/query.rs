//! Reading memory back.
//!
//! Two questions are asked of the store: "what did we already learn about
//! this target?" and "what does the store know about X?". Both go through
//! the same query layer, so they share the error handling and the limits.

use serde_json::Value;

use crate::client::{MemoryStore, StoreError};
use crate::config::MemoryConfig;
use crate::schema::SEARCHABLE_TABLES;

/// One record a recall returned.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    /// The table the record came from.
    pub table: String,
    /// The record's identifier.
    pub id: String,
    /// A short headline for the record.
    pub title: String,
    /// The run the record belongs to.
    pub run_id: String,
    /// A preview of the record's text.
    pub snippet: String,
    /// The relevance score, when the search produced one.
    pub score: Option<f64>,
    /// The severity, for a finding.
    pub severity: Option<String>,
}

impl SearchHit {
    /// The record as JSON, for the agent to read.
    #[must_use]
    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "table": self.table,
            "id": self.id,
            "title": self.title,
            "run_id": self.run_id,
            "snippet": self.snippet,
            "score": self.score,
            "severity": self.severity,
        })
    }
}

/// Reads memory back out of a store.
pub struct MemoryQuery {
    store: std::sync::Arc<dyn MemoryStore>,
    config: MemoryConfig,
}

impl MemoryQuery {
    /// Build a reader for the given store.
    #[must_use]
    pub fn new(store: std::sync::Arc<dyn MemoryStore>, config: MemoryConfig) -> Self {
        Self { store, config }
    }

    /// Search the searchable tables for a phrase.
    ///
    /// The full-text index covers a computed `search_text` column, so one
    /// query per table is enough. The phrase is bound as a parameter, never
    /// pasted into the statement.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] when the store cannot be reached or the
    /// statement is refused.
    pub async fn search(&self, phrase: &str, limit: usize) -> Result<Vec<SearchHit>, StoreError> {
        let trimmed = phrase.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let limit = limit.min(self.config.recall_limit.max(1));
        let mut hits = Vec::new();
        for table in SEARCHABLE_TABLES {
            let sql = format!(
                "SELECT id, search::score(1) AS score FROM {table} \
                 WHERE search_text @1@ $phrase ORDER BY score DESC LIMIT {limit};"
            );
            let rows = self
                .store
                .query_with(
                    &sql,
                    &[("phrase".to_owned(), Value::String(trimmed.to_owned()))],
                    limit,
                )
                .await?;
            for row in rows {
                let id = row.get("id").map(ToString::to_string).unwrap_or_default();
                let score = row.get("score").and_then(Value::as_f64);
                let details = self
                    .store
                    .query_with(
                        &format!("SELECT * FROM {table} WHERE id = $id;"),
                        &[("id".to_owned(), Value::String(id.clone()))],
                        1,
                    )
                    .await?;
                let record = details.first().cloned().unwrap_or(Value::Null);
                hits.push(SearchHit {
                    table: (*table).to_owned(),
                    id,
                    title: title_of(&record),
                    run_id: record
                        .get("run_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    snippet: snippet_of(&record),
                    score,
                    severity: record
                        .get("severity")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                });
            }
        }
        hits.sort_by(|left, right| {
            right
                .score
                .partial_cmp(&left.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        hits.truncate(limit);
        Ok(hits)
    }

    /// What earlier runs already found on a target.
    ///
    /// The target is matched loosely, because the same target is written
    /// differently across runs (`https://example.com`, `example.com`,
    /// `https://example.com/`).
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] when the store cannot be reached.
    pub async fn prior_findings(
        &self,
        target: &str,
        limit: usize,
    ) -> Result<Vec<SearchHit>, StoreError> {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let limit = limit.min(self.config.recall_limit.max(1));
        let sql = format!(
            "SELECT id, finding_id, title, severity, run_id, target, created_at, deleted \
             FROM finding WHERE string::contains(string::lowercase($target), \
             string::lowercase(target)) AND deleted = false \
             ORDER BY created_at DESC LIMIT {limit};"
        );
        let rows = self
            .store
            .query_with(
                &sql,
                &[("target".to_owned(), Value::String(trimmed.to_owned()))],
                limit,
            )
            .await?;
        Ok(rows
            .into_iter()
            .map(|row| SearchHit {
                table: "finding".to_owned(),
                id: row
                    .get("finding_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                title: row
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                run_id: row
                    .get("run_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                snippet: row
                    .get("target")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                score: None,
                severity: row
                    .get("severity")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            })
            .collect())
    }

    /// What earlier runs wrote down about a target.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] when the store cannot be reached.
    pub async fn prior_notes(
        &self,
        target: &str,
        limit: usize,
    ) -> Result<Vec<SearchHit>, StoreError> {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let limit = limit.min(self.config.recall_limit.max(1));
        let sql = format!(
            "SELECT id, title, content, run_id, category FROM note \
             WHERE string::contains(string::lowercase($content), string::lowercase($target)) \
             ORDER BY created_at DESC LIMIT {limit};"
        );
        let rows = self
            .store
            .query_with(
                &sql,
                &[("content".to_owned(), Value::String(trimmed.to_owned()))],
                limit,
            )
            .await?;
        Ok(rows
            .into_iter()
            .map(|row| SearchHit {
                table: "note".to_owned(),
                id: row.get("id").map(ToString::to_string).unwrap_or_default(),
                title: row
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                run_id: row
                    .get("run_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                snippet: row
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                score: None,
                severity: None,
            })
            .collect())
    }
}

/// The headline of a record, whichever field carries it.
fn title_of(record: &Value) -> String {
    for field in ["title", "surface", "target", "name"] {
        if let Some(text) = record.get(field).and_then(Value::as_str) {
            if !text.is_empty() {
                return text.to_owned();
            }
        }
    }
    String::new()
}

/// A short preview of a record's text.
fn snippet_of(record: &Value) -> String {
    for field in ["content", "description", "evidence", "surface"] {
        if let Some(text) = record.get(field).and_then(Value::as_str) {
            if !text.is_empty() {
                let trimmed: String = text.chars().take(280).collect();
                return trimmed;
            }
        }
    }
    String::new()
}
