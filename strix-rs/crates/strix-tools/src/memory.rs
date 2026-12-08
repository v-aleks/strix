//! The `search_memory` tool the agent uses to recall earlier work.
//!
//! The schema is hand-written rather than taken from the Python fixture:
//! the tool exists only in the Rust port, so it must not appear in the
//! golden tool set the contract test pins.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{json, Value};

use strix_memory::query::{MemoryQuery, SearchHit};

use crate::{Tool, ToolContext, ToolResponse, ToolSpec};

/// The tool the agent calls to search its memory.
pub struct SearchMemoryTool {
    spec: ToolSpec,
    query: Arc<MemoryQuery>,
}

impl SearchMemoryTool {
    /// Build the tool around a reader.
    #[must_use]
    pub fn new(query: Arc<MemoryQuery>) -> Self {
        Self {
            spec: ToolSpec::new(
                "search_memory",
                "Search what earlier scans already learned. Use it before repeating work: \
                 pass the target, an endpoint, a technique or a piece of evidence, and get \
                 back the findings, notes and coverage that earlier runs recorded about it. \
                 Returns matches from every run, newest first.",
                json!({
                    "type": "object",
                    "properties": {
                        "query": {
                            "description": "What to look for: a target, an endpoint, a \
                                            technique, a parameter or a payload.",
                            "type": "string"
                        },
                        "limit": {
                            "description": "How many matches to return (1-50, default 10).",
                            "type": "integer"
                        }
                    },
                    "required": ["query"],
                    "additionalProperties": false
                }),
            ),
            query,
        }
    }
}

#[async_trait]
impl Tool for SearchMemoryTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn invoke(&self, args: &Value, _context: &ToolContext) -> ToolResponse {
        let phrase = args
            .get("query")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let Some(phrase) = phrase else {
            return ToolResponse::error(
                json!({"success": false, "error": "query is required"}).to_string(),
            );
        };
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .and_then(|value| usize::try_from(value).ok())
            .unwrap_or(10)
            .clamp(1, 50);
        match self.query.search(phrase, limit).await {
            Ok(hits) => {
                let found = hits.len();
                let payload = json!({
                    "success": true,
                    "query": phrase,
                    "count": found,
                    "matches": hits.iter().map(SearchHit::to_json).collect::<Vec<_>>(),
                });
                ToolResponse::success(payload.to_string())
            }
            Err(error) => ToolResponse::error(
                json!({"success": false, "error": error.to_string()}).to_string(),
            ),
        }
    }
}
