//! The events a scan produces, in the shape the store keeps them.
//!
//! One event mirrors one artifact: a finding, a note, a tool call. The
//! payload is deliberately flat and JSON-shaped, because it is written to a
//! document store and read back by a query, not by Rust code.

use serde::{Deserialize, Serialize};

/// Build a record, leaving out the fields that were never set.
///
/// A JSON `null` is not the same thing as an absent field: `SurrealDB` stores
/// `NULL`, and an `option<…>` field refuses it. So an unset value is left
/// out of the record instead of being sent as `null`.
fn record(fields: serde_json::Value) -> serde_json::Value {
    let serde_json::Value::Object(fields) = fields else {
        return fields;
    };
    serde_json::Value::Object(
        fields
            .into_iter()
            .filter(|(_, value)| !value.is_null())
            .collect(),
    )
}

/// One artifact a scan produced.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MemoryEvent {
    /// A scan started.
    RunStarted(RunStarted),
    /// A scan finished.
    RunFinished(RunFinished),
    /// An agent appeared in the graph, or changed.
    AgentUpserted(AgentRecord),
    /// An agent finished its work.
    AgentFinished(AgentRecord),
    /// One message of a conversation.
    Message(MessageRecord),
    /// A conversation was compacted.
    Compaction(CompactionRecord),
    /// A tool was called.
    ToolCall(ToolCallRecord),
    /// A chunk of a tool's output.
    ToolOutput(ToolOutputRecord),
    /// A finding was filed.
    Finding(FindingRecord),
    /// A finding was revised.
    FindingUpdated(FindingRecord),
    /// A finding was withdrawn.
    FindingDeleted(FindingDeleted),
    /// A surface was covered.
    Coverage(CoverageRecord),
    /// A note was written.
    Note(NoteRecord),
    /// A todo was written.
    Todo(TodoRecord),
    /// A threat model was saved.
    ThreatModel(ThreatModelRecord),
    /// An HTTP exchange was captured.
    HttpExchange(HttpExchangeRecord),
    /// A provider call was made.
    LlmRequest(LlmRequestRecord),
    /// A run artifact was written to disk.
    Artifact(ArtifactRecord),
}

impl MemoryEvent {
    /// The table this event belongs to.
    #[must_use]
    pub fn table(&self) -> &'static str {
        match self {
            Self::RunStarted(_) | Self::RunFinished(_) => "run",
            Self::AgentUpserted(_) | Self::AgentFinished(_) => "agent",
            Self::Message(_) => "message",
            Self::Compaction(_) => "compaction",
            Self::ToolCall(_) => "tool_call",
            Self::ToolOutput(_) => "tool_output",
            Self::Finding(_) | Self::FindingUpdated(_) | Self::FindingDeleted(_) => "finding",
            Self::Coverage(_) => "coverage",
            Self::Note(_) => "note",
            Self::Todo(_) => "todo",
            Self::ThreatModel(_) => "threat_model",
            Self::HttpExchange(_) => "http_exchange",
            Self::LlmRequest(_) => "llm_request",
            Self::Artifact(_) => "artifact",
        }
    }

    /// The record this event writes, as a JSON object.
    ///
    /// Returns `None` for events that only change an existing record.
    #[must_use]
    pub fn payload(&self) -> Option<serde_json::Value> {
        match self {
            Self::RunStarted(record) => Some(record.to_json()),
            Self::RunFinished(record) => Some(record.to_json()),
            Self::AgentUpserted(record) | Self::AgentFinished(record) => Some(record.to_json()),
            Self::Message(record) => Some(record.to_json()),
            Self::Compaction(record) => Some(record.to_json()),
            Self::ToolCall(record) => Some(record.to_json()),
            Self::ToolOutput(record) => Some(record.to_json()),
            Self::Finding(record) | Self::FindingUpdated(record) => Some(record.to_json()),
            Self::FindingDeleted(record) => Some(record.to_json()),
            Self::Coverage(record) => Some(record.to_json()),
            Self::Note(record) => Some(record.to_json()),
            Self::Todo(record) => Some(record.to_json()),
            Self::ThreatModel(record) => Some(record.to_json()),
            Self::HttpExchange(record) => Some(record.to_json()),
            Self::LlmRequest(record) => Some(record.to_json()),
            Self::Artifact(record) => Some(record.to_json()),
        }
    }

    /// The key the record is stored under, unique inside its table.
    #[must_use]
    pub fn record_key(&self) -> String {
        match self {
            Self::RunStarted(record) => record.run_id.clone(),
            Self::RunFinished(record) => record.run_id.clone(),
            Self::AgentUpserted(record) | Self::AgentFinished(record) => record.agent_id.clone(),
            Self::Message(record) => format!("{}-{}", record.session_id, record.position),
            Self::Compaction(record) => format!("{}-{}", record.session_id, record.created_at),
            Self::ToolCall(record) => record.tool_call_id.clone(),
            Self::ToolOutput(record) => format!("{}-{}", record.tool_call_id, record.seq),
            Self::Finding(record) | Self::FindingUpdated(record) => record.finding_id.clone(),
            Self::FindingDeleted(record) => record.finding_id.clone(),
            Self::Coverage(record) => record.entry_id.clone(),
            Self::Note(record) => record.note_id.clone(),
            Self::Todo(record) => record.todo_id.clone(),
            Self::ThreatModel(record) => format!("{}-{}", record.run_id, record.target),
            Self::HttpExchange(record) => record.exchange_id.clone(),
            Self::LlmRequest(record) => record.call_id.clone(),
            Self::Artifact(record) => record.path.clone(),
        }
    }
}

/// A scan that started.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunStarted {
    /// The run identifier.
    pub run_id: String,
    /// The human-readable run name.
    pub run_name: String,
    /// When the scan started.
    pub started_at: String,
    /// The targets under assessment.
    pub targets: Vec<String>,
    /// The scan mode.
    pub scan_mode: String,
    /// The scope mode.
    pub scope_mode: String,
    /// The model that ran the scan.
    pub model: String,
    /// Where the artifacts are written on disk.
    pub artifact_dir: String,
}

/// A scan that finished.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunFinished {
    /// The run identifier.
    pub run_id: String,
    /// When the scan ended.
    pub ended_at: String,
    /// Why it ended.
    pub status: String,
    /// Token and cost accounting.
    pub usage: serde_json::Value,
    /// The final report summary.
    pub summary: Option<String>,
}

impl RunStarted {
    /// The record as the store keeps it.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        record(serde_json::json!({
            "run_id": self.run_id,
            "run_name": self.run_name,
            "status": "running",
            "started_at": self.started_at,
            "ended_at": serde_json::Value::Null,
            "targets": self.targets,
            "scan_mode": self.scan_mode,
            "scope_mode": self.scope_mode,
            "model": self.model,
            "usage": serde_json::json!({}),
            "artifact_dir": self.artifact_dir,
            "summary": serde_json::Value::Null,
        }))
    }
}

impl RunFinished {
    /// The record as the store keeps it.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        record(serde_json::json!({
            "run_id": self.run_id,
            "status": self.status,
            "ended_at": self.ended_at,
            "usage": self.usage,
            "summary": self.summary,
        }))
    }
}

/// One agent in the graph.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentRecord {
    /// The run this agent belongs to.
    pub run_id: String,
    /// The agent identifier.
    pub agent_id: String,
    /// The agent name.
    pub name: String,
    /// The parent agent, absent for the root.
    pub parent_id: Option<String>,
    /// The agent status.
    pub status: String,
    /// The assigned objective.
    pub task: String,
    /// The skills the agent carried.
    pub skills: Vec<String>,
    /// How deep the agent sits in the graph.
    pub depth: u32,
    /// The agent's final report.
    pub outcome: Option<serde_json::Value>,
}

impl AgentRecord {
    /// The record as the store keeps it.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        record(serde_json::json!({
            "run_id": self.run_id,
            "agent_id": self.agent_id,
            "name": self.name,
            "parent_id": self.parent_id,
            "status": self.status,
            "task": self.task,
            "skills": self.skills,
            "depth": self.depth,
            "outcome": self.outcome,
        }))
    }
}

/// One message of a conversation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MessageRecord {
    /// The run this message belongs to.
    pub run_id: String,
    /// The session (agent) the message is part of.
    pub session_id: String,
    /// The agent that produced it.
    pub agent_id: String,
    /// Its position in the conversation.
    pub position: usize,
    /// `system`, `user`, `assistant` or `tool`.
    pub role: String,
    /// The message text.
    pub content: String,
    /// The tool calls the message asked for.
    pub tool_calls: Option<Vec<serde_json::Value>>,
    /// The estimated token count.
    pub token_count: usize,
    /// When the message was recorded.
    pub created_at: String,
}

impl MessageRecord {
    /// The record as the store keeps it.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        record(serde_json::json!({
            "run_id": self.run_id,
            "session_id": self.session_id,
            "agent_id": self.agent_id,
            "position": self.position,
            "role": self.role,
            "content": self.content,
            "tool_calls": self.tool_calls,
            "token_count": self.token_count,
            "created_at": self.created_at,
        }))
    }
}

/// A conversation that was compacted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompactionRecord {
    /// The run this compaction belongs to.
    pub run_id: String,
    /// The session that was compacted.
    pub session_id: String,
    /// How many messages there were before.
    pub messages_before: usize,
    /// How many messages there are after.
    pub messages_after: usize,
    /// The summary that replaced the older turns.
    pub summary: String,
    /// When the compaction happened.
    pub created_at: String,
}

impl CompactionRecord {
    /// The record as the store keeps it.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        record(serde_json::json!({
            "run_id": self.run_id,
            "session_id": self.session_id,
            "messages_before": self.messages_before,
            "messages_after": self.messages_after,
            "summary": self.summary,
            "created_at": self.created_at,
        }))
    }
}

/// One tool call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallRecord {
    /// The run this call belongs to.
    pub run_id: String,
    /// The agent that made the call.
    pub agent_id: String,
    /// A unique identifier for the call.
    pub tool_call_id: String,
    /// The tool name.
    pub name: String,
    /// The arguments, as JSON text.
    pub arguments: String,
    /// What the model saw of the result.
    pub result_preview: String,
    /// Where the full output lives on disk, when it was spilled.
    pub output_ref: Option<String>,
    /// The size of the full output.
    pub output_bytes: usize,
    /// Whether the call succeeded.
    pub success: bool,
    /// How long the call took, milliseconds.
    pub duration_ms: Option<u64>,
    /// When the call was made.
    pub created_at: String,
}

impl ToolCallRecord {
    /// The record as the store keeps it.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        record(serde_json::json!({
            "run_id": self.run_id,
            "agent_id": self.agent_id,
            "tool_call_id": self.tool_call_id,
            "name": self.name,
            "arguments": self.arguments,
            "result_preview": self.result_preview,
            "output_ref": self.output_ref,
            "output_bytes": self.output_bytes,
            "success": self.success,
            "duration_ms": self.duration_ms,
            "created_at": self.created_at,
        }))
    }
}

/// A chunk of a tool's output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolOutputRecord {
    /// The run this chunk belongs to.
    pub run_id: String,
    /// The call the output belongs to.
    pub tool_call_id: String,
    /// The chunk number, from zero.
    pub seq: usize,
    /// The chunk text.
    pub chunk: String,
    /// Whether this is the last chunk of the output.
    pub last: bool,
}

impl ToolOutputRecord {
    /// The record as the store keeps it.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        record(serde_json::json!({
            "run_id": self.run_id,
            "tool_call_id": self.tool_call_id,
            "seq": self.seq,
            "chunk": self.chunk,
            "last": self.last,
        }))
    }
}

/// One finding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FindingRecord {
    /// The run this finding belongs to.
    pub run_id: String,
    /// The finding identifier, `vuln-NNNN`.
    pub finding_id: String,
    /// The finding headline.
    pub title: String,
    /// `critical`, `high`, `medium`, `low` or `info`.
    pub severity: String,
    /// `dynamic` or `dependency_cve`.
    pub finding_class: String,
    /// What was found on.
    pub target: Option<String>,
    /// The finding body.
    pub description: String,
    /// What it means for the target.
    pub impact: Option<String>,
    /// The proof.
    pub evidence: Option<String>,
    /// How to fix it.
    pub remediation: Option<String>,
    /// The CVSS score.
    pub cvss: Option<f64>,
    /// The CWE identifier.
    pub cwe: Option<String>,
    /// The CVE identifier.
    pub cve: Option<String>,
    /// Where in the code the finding sits.
    pub code_locations: Option<Vec<serde_json::Value>>,
    /// The agent that filed it.
    pub agent_id: Option<String>,
    /// The agent that filed it.
    pub agent_name: Option<String>,
    /// Whether the finding was withdrawn.
    pub deleted: bool,
    /// The revision history.
    pub update_history: Option<Vec<serde_json::Value>>,
    /// When the finding was filed.
    pub created_at: String,
    /// When the finding was last changed.
    pub updated_at: String,
}

impl FindingRecord {
    /// The record as the store keeps it.
    ///
    /// The `search_text` field is computed by the database itself, so the
    /// full-text index covers the title, the description and the evidence
    /// without a second index per column.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        record(serde_json::json!({
            "run_id": self.run_id,
            "finding_id": self.finding_id,
            "title": self.title,
            "severity": self.severity,
            "finding_class": self.finding_class,
            "target": self.target,
            "description": self.description,
            "impact": self.impact,
            "evidence": self.evidence,
            "remediation": self.remediation,
            "cvss": self.cvss,
            "cwe": self.cwe,
            "cve": self.cve,
            "code_locations": self.code_locations,
            "agent_id": self.agent_id,
            "agent_name": self.agent_name,
            "deleted": self.deleted,
            "update_history": self.update_history,
            "created_at": self.created_at,
            "updated_at": self.updated_at,
        }))
    }
}

/// A finding that was withdrawn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FindingDeleted {
    /// The run the finding belonged to.
    pub run_id: String,
    /// The finding identifier.
    pub finding_id: String,
    /// When it was withdrawn.
    pub deleted_at: String,
    /// Why it was withdrawn.
    pub reason: String,
}

impl FindingDeleted {
    /// The record as the store keeps it.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        record(serde_json::json!({
            "run_id": self.run_id,
            "finding_id": self.finding_id,
            "deleted": true,
            "updated_at": self.deleted_at,
            "deletion_reason": self.reason,
        }))
    }
}

/// One covered surface.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CoverageRecord {
    /// The run this entry belongs to.
    pub run_id: String,
    /// The entry identifier.
    pub entry_id: String,
    /// The endpoint, route, file or component reviewed.
    pub surface: String,
    /// The risk class the surface was tested for.
    pub risk_area: String,
    /// One of the five ledger outcomes.
    pub outcome: String,
    /// How the outcome is known.
    pub evidence: String,
    /// The agent that recorded it.
    pub recorded_by: String,
    /// Earlier outcomes, when the row was revised.
    pub previous_outcomes: Option<Vec<String>>,
    /// When the entry was last changed.
    pub updated_at: String,
}

impl CoverageRecord {
    /// The record as the store keeps it.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        record(serde_json::json!({
            "run_id": self.run_id,
            "entry_id": self.entry_id,
            "surface": self.surface,
            "risk_area": self.risk_area,
            "outcome": self.outcome,
            "evidence": self.evidence,
            "recorded_by": self.recorded_by,
            "previous_outcomes": self.previous_outcomes,
            "updated_at": self.updated_at,
        }))
    }
}

/// One note.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NoteRecord {
    /// The run this note belongs to.
    pub run_id: String,
    /// The note identifier.
    pub note_id: String,
    /// The agent that wrote it.
    pub agent_id: String,
    /// The note headline.
    pub title: String,
    /// The note body.
    pub content: String,
    /// The note category.
    pub category: String,
    /// The note tags.
    pub tags: Vec<String>,
    /// When the note was written.
    pub created_at: String,
}

impl NoteRecord {
    /// The record as the store keeps it.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        record(serde_json::json!({
            "run_id": self.run_id,
            "note_id": self.note_id,
            "agent_id": self.agent_id,
            "title": self.title,
            "content": self.content,
            "category": self.category,
            "tags": self.tags,
            "created_at": self.created_at,
        }))
    }
}

/// One todo.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TodoRecord {
    /// The run this todo belongs to.
    pub run_id: String,
    /// The todo identifier.
    pub todo_id: String,
    /// The agent that owns it.
    pub agent_id: String,
    /// The todo headline.
    pub title: String,
    /// The todo detail.
    pub description: Option<String>,
    /// `low`, `normal`, `high` or `critical`.
    pub priority: String,
    /// `pending`, `in_progress` or `done`.
    pub status: String,
    /// When the todo was created.
    pub created_at: String,
}

impl TodoRecord {
    /// The record as the store keeps it.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        record(serde_json::json!({
            "run_id": self.run_id,
            "todo_id": self.todo_id,
            "agent_id": self.agent_id,
            "title": self.title,
            "description": self.description,
            "priority": self.priority,
            "status": self.status,
            "created_at": self.created_at,
        }))
    }
}

/// One threat model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThreatModelRecord {
    /// The run this threat model belongs to.
    pub run_id: String,
    /// The target the model describes.
    pub target: String,
    /// The model text.
    pub content: String,
    /// The amendments appended to it.
    pub amendments: Option<Vec<serde_json::Value>>,
    /// When the model was last changed.
    pub updated_at: String,
}

impl ThreatModelRecord {
    /// The record as the store keeps it.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        record(serde_json::json!({
            "run_id": self.run_id,
            "target": self.target,
            "content": self.content,
            "amendments": self.amendments,
            "updated_at": self.updated_at,
        }))
    }
}

/// One captured HTTP exchange.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HttpExchangeRecord {
    /// The run this exchange belongs to.
    pub run_id: String,
    /// The exchange identifier.
    pub exchange_id: String,
    /// The HTTP method.
    pub method: String,
    /// The URL that was called.
    pub url: String,
    /// The response status.
    pub status: Option<u16>,
    /// The request headers.
    pub request_headers: Option<serde_json::Value>,
    /// The request body.
    pub request_body: Option<String>,
    /// The response headers.
    pub response_headers: Option<serde_json::Value>,
    /// The response body.
    pub response_body: Option<String>,
    /// How long the call took, milliseconds.
    pub duration_ms: Option<u64>,
    /// When the exchange happened.
    pub created_at: String,
}

impl HttpExchangeRecord {
    /// The record as the store keeps it.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        record(serde_json::json!({
            "run_id": self.run_id,
            "exchange_id": self.exchange_id,
            "method": self.method,
            "url": self.url,
            "status": self.status,
            "request_headers": self.request_headers,
            "request_body": self.request_body,
            "response_headers": self.response_headers,
            "response_body": self.response_body,
            "duration_ms": self.duration_ms,
            "created_at": self.created_at,
        }))
    }
}

/// One provider call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LlmRequestRecord {
    /// The run this call belongs to.
    pub run_id: String,
    /// The attempt identifier.
    pub call_id: String,
    /// The provider that served the call.
    pub provider: String,
    /// The model that was called.
    pub model: String,
    /// The agent that made the call.
    pub agent_id: Option<String>,
    /// `success` or `error`.
    pub outcome: String,
    /// The HTTP status.
    pub status_code: Option<u16>,
    /// How long the call took, milliseconds.
    pub duration_ms: Option<u64>,
    /// How long the first token took, milliseconds.
    pub ttft_ms: Option<u64>,
    /// Tokens in the prompt.
    pub input_tokens: Option<u64>,
    /// Tokens in the completion.
    pub output_tokens: Option<u64>,
    /// Which retry attempt this was.
    pub retry_attempt: Option<u32>,
    /// The error kind, when the call failed.
    pub error_type: Option<String>,
    /// When the call was made.
    pub created_at: String,
}

impl LlmRequestRecord {
    /// The record as the store keeps it.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        record(serde_json::json!({
            "run_id": self.run_id,
            "call_id": self.call_id,
            "provider": self.provider,
            "model": self.model,
            "agent_id": self.agent_id,
            "outcome": self.outcome,
            "status_code": self.status_code,
            "duration_ms": self.duration_ms,
            "ttft_ms": self.ttft_ms,
            "input_tokens": self.input_tokens,
            "output_tokens": self.output_tokens,
            "retry_attempt": self.retry_attempt,
            "error_type": self.error_type,
            "created_at": self.created_at,
        }))
    }
}

/// One artifact written to disk.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArtifactRecord {
    /// The run this artifact belongs to.
    pub run_id: String,
    /// The path, relative to the run directory.
    pub path: String,
    /// What the artifact is: `run.json`, `sarif`, `markdown` and so on.
    pub kind: String,
    /// Its size in bytes.
    pub bytes: u64,
    /// Its content hash.
    pub sha256: String,
    /// When it was written.
    pub created_at: String,
}

impl ArtifactRecord {
    /// The record as the store keeps it.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        record(serde_json::json!({
            "run_id": self.run_id,
            "path": self.path,
            "kind": self.kind,
            "bytes": self.bytes,
            "sha256": self.sha256,
            "created_at": self.created_at,
        }))
    }
}
