//! The database schema the store keeps.
//!
//! Two facts shape this file, both verified against `SurrealDB` 4.0.2:
//!
//! * a `FULLTEXT` index covers **one** column only — `FIELDS title, body`
//!   is a parse error (`Expected one column, found 2`), so every searchable
//!   table keeps a computed `search_text` column and indexes that one;
//! * `DEFINE … IF NOT EXISTS` is idempotent, so the same script can be
//!   applied on every start without touching the stored data.

/// The analyzer the full-text indexes use.
pub const ANALYZER: &str = "DEFINE ANALYZER IF NOT EXISTS memory_analyzer \
     TOKENIZERS blank,class FILTERS lowercase,ascii,snowball(english);";

/// The tables and their indexes, in the order they must be created.
pub const SCHEMA: &[&str] = &[
    // --- run -----------------------------------------------------------------
    "DEFINE TABLE IF NOT EXISTS run SCHEMAFULL;\
     DEFINE FIELD IF NOT EXISTS run_id ON run TYPE string;\
     DEFINE FIELD IF NOT EXISTS run_name ON run TYPE option<string>;\
     DEFINE FIELD IF NOT EXISTS status ON run TYPE string;\
     DEFINE FIELD IF NOT EXISTS started_at ON run TYPE option<string>;\
     DEFINE FIELD IF NOT EXISTS ended_at ON run TYPE option<string>;\
     DEFINE FIELD IF NOT EXISTS targets ON run TYPE option<array>;\
     DEFINE FIELD IF NOT EXISTS scan_mode ON run TYPE option<string>;\
     DEFINE FIELD IF NOT EXISTS scope_mode ON run TYPE option<string>;\
     DEFINE FIELD IF NOT EXISTS model ON run TYPE option<string>;\
     DEFINE FIELD IF NOT EXISTS usage ON run TYPE any;\
     DEFINE FIELD IF NOT EXISTS artifact_dir ON run TYPE option<string>;\
     DEFINE FIELD IF NOT EXISTS summary ON run TYPE option<string>;\
     DEFINE INDEX IF NOT EXISTS run_id_idx ON run FIELDS run_id UNIQUE;",
    // --- agent ---------------------------------------------------------------
    "DEFINE TABLE IF NOT EXISTS agent SCHEMAFULL;\
     DEFINE FIELD IF NOT EXISTS run_id ON agent TYPE string;\
     DEFINE FIELD IF NOT EXISTS agent_id ON agent TYPE string;\
     DEFINE FIELD IF NOT EXISTS name ON agent TYPE string;\
     DEFINE FIELD IF NOT EXISTS parent_id ON agent TYPE option<string>;\
     DEFINE FIELD IF NOT EXISTS status ON agent TYPE string;\
     DEFINE FIELD IF NOT EXISTS task ON agent TYPE string;\
     DEFINE FIELD IF NOT EXISTS skills ON agent TYPE array;\
     DEFINE FIELD IF NOT EXISTS depth ON agent TYPE int;\
     DEFINE FIELD IF NOT EXISTS outcome ON agent TYPE option<object>;\
     DEFINE INDEX IF NOT EXISTS agent_id_idx ON agent FIELDS agent_id UNIQUE;\
     DEFINE INDEX IF NOT EXISTS agent_run_idx ON agent FIELDS run_id;",
    // --- message -------------------------------------------------------------
    "DEFINE TABLE IF NOT EXISTS message SCHEMAFULL;\
     DEFINE FIELD IF NOT EXISTS run_id ON message TYPE string;\
     DEFINE FIELD IF NOT EXISTS session_id ON message TYPE string;\
     DEFINE FIELD IF NOT EXISTS agent_id ON message TYPE string;\
     DEFINE FIELD IF NOT EXISTS position ON message TYPE int;\
     DEFINE FIELD IF NOT EXISTS role ON message TYPE string;\
     DEFINE FIELD IF NOT EXISTS content ON message TYPE string;\
     DEFINE FIELD IF NOT EXISTS tool_calls ON message TYPE option<array>;\
     DEFINE FIELD IF NOT EXISTS token_count ON message TYPE int;\
     DEFINE FIELD IF NOT EXISTS created_at ON message TYPE string;\
     DEFINE INDEX IF NOT EXISTS message_session_idx ON message FIELDS run_id, session_id, position;",
    // --- compaction ----------------------------------------------------------
    "DEFINE TABLE IF NOT EXISTS compaction SCHEMAFULL;\
     DEFINE FIELD IF NOT EXISTS run_id ON compaction TYPE string;\
     DEFINE FIELD IF NOT EXISTS session_id ON compaction TYPE string;\
     DEFINE FIELD IF NOT EXISTS messages_before ON compaction TYPE int;\
     DEFINE FIELD IF NOT EXISTS messages_after ON compaction TYPE int;\
     DEFINE FIELD IF NOT EXISTS summary ON compaction TYPE string;\
     DEFINE FIELD IF NOT EXISTS created_at ON compaction TYPE string;",
    // --- tool call -----------------------------------------------------------
    "DEFINE TABLE IF NOT EXISTS tool_call SCHEMAFULL;\
     DEFINE FIELD IF NOT EXISTS run_id ON tool_call TYPE string;\
     DEFINE FIELD IF NOT EXISTS agent_id ON tool_call TYPE string;\
     DEFINE FIELD IF NOT EXISTS tool_call_id ON tool_call TYPE string;\
     DEFINE FIELD IF NOT EXISTS name ON tool_call TYPE string;\
     DEFINE FIELD IF NOT EXISTS arguments ON tool_call TYPE string;\
     DEFINE FIELD IF NOT EXISTS result_preview ON tool_call TYPE string;\
     DEFINE FIELD IF NOT EXISTS output_ref ON tool_call TYPE option<string>;\
     DEFINE FIELD IF NOT EXISTS output_bytes ON tool_call TYPE int;\
     DEFINE FIELD IF NOT EXISTS success ON tool_call TYPE bool;\
     DEFINE FIELD IF NOT EXISTS duration_ms ON tool_call TYPE option<int>;\
     DEFINE FIELD IF NOT EXISTS created_at ON tool_call TYPE string;\
     DEFINE INDEX IF NOT EXISTS tool_call_run_idx ON tool_call FIELDS run_id, created_at;\
     DEFINE INDEX IF NOT EXISTS tool_call_name_idx ON tool_call FIELDS name;",
    // --- tool output ---------------------------------------------------------
    "DEFINE TABLE IF NOT EXISTS tool_output SCHEMAFULL;\
     DEFINE FIELD IF NOT EXISTS run_id ON tool_output TYPE string;\
     DEFINE FIELD IF NOT EXISTS tool_call_id ON tool_output TYPE string;\
     DEFINE FIELD IF NOT EXISTS seq ON tool_output TYPE int;\
     DEFINE FIELD IF NOT EXISTS chunk ON tool_output TYPE string;\
     DEFINE FIELD IF NOT EXISTS last ON tool_output TYPE bool;",
    // --- finding -------------------------------------------------------------
    "DEFINE TABLE IF NOT EXISTS finding SCHEMAFULL;\
     DEFINE FIELD IF NOT EXISTS run_id ON finding TYPE string;\
     DEFINE FIELD IF NOT EXISTS finding_id ON finding TYPE string;\
     DEFINE FIELD IF NOT EXISTS title ON finding TYPE string;\
     DEFINE FIELD IF NOT EXISTS severity ON finding TYPE string;\
     DEFINE FIELD IF NOT EXISTS finding_class ON finding TYPE string;\
     DEFINE FIELD IF NOT EXISTS target ON finding TYPE option<string>;\
     DEFINE FIELD IF NOT EXISTS description ON finding TYPE string;\
     DEFINE FIELD IF NOT EXISTS impact ON finding TYPE option<string>;\
     DEFINE FIELD IF NOT EXISTS evidence ON finding TYPE option<string>;\
     DEFINE FIELD IF NOT EXISTS remediation ON finding TYPE option<string>;\
     DEFINE FIELD IF NOT EXISTS cvss ON finding TYPE option<float>;\
     DEFINE FIELD IF NOT EXISTS cwe ON finding TYPE option<string>;\
     DEFINE FIELD IF NOT EXISTS cve ON finding TYPE option<string>;\
     DEFINE FIELD IF NOT EXISTS code_locations ON finding TYPE option<array>;\
     DEFINE FIELD IF NOT EXISTS agent_id ON finding TYPE option<string>;\
     DEFINE FIELD IF NOT EXISTS agent_name ON finding TYPE option<string>;\
     DEFINE FIELD IF NOT EXISTS deleted ON finding TYPE bool;\
     DEFINE FIELD IF NOT EXISTS update_history ON finding TYPE option<array>;\
     DEFINE FIELD IF NOT EXISTS created_at ON finding TYPE string;\
     DEFINE FIELD IF NOT EXISTS updated_at ON finding TYPE string;\
     DEFINE FIELD IF NOT EXISTS search_text ON finding \
         VALUE string::concat($title, ' ', $description, ' ', $evidence);\
     DEFINE INDEX IF NOT EXISTS finding_search ON finding FIELDS search_text \
         FULLTEXT ANALYZER memory_analyzer BM25(1.2,0.75);\
     DEFINE INDEX IF NOT EXISTS finding_run_idx ON finding FIELDS run_id;\
     DEFINE INDEX IF NOT EXISTS finding_sev_idx ON finding FIELDS severity;",
    // --- coverage ------------------------------------------------------------
    "DEFINE TABLE IF NOT EXISTS coverage SCHEMAFULL;\
     DEFINE FIELD IF NOT EXISTS run_id ON coverage TYPE string;\
     DEFINE FIELD IF NOT EXISTS entry_id ON coverage TYPE string;\
     DEFINE FIELD IF NOT EXISTS surface ON coverage TYPE string;\
     DEFINE FIELD IF NOT EXISTS risk_area ON coverage TYPE string;\
     DEFINE FIELD IF NOT EXISTS outcome ON coverage TYPE string;\
     DEFINE FIELD IF NOT EXISTS evidence ON coverage TYPE string;\
     DEFINE FIELD IF NOT EXISTS recorded_by ON coverage TYPE string;\
     DEFINE FIELD IF NOT EXISTS previous_outcomes ON coverage TYPE option<array>;\
     DEFINE FIELD IF NOT EXISTS updated_at ON coverage TYPE string;\
     DEFINE FIELD IF NOT EXISTS search_text ON coverage VALUE string::concat($surface, ' ', $evidence);\
     DEFINE INDEX IF NOT EXISTS coverage_search ON coverage FIELDS search_text \
         FULLTEXT ANALYZER memory_analyzer BM25(1.2,0.75);\
     DEFINE INDEX IF NOT EXISTS coverage_run_idx ON coverage FIELDS run_id;",
    // --- note ----------------------------------------------------------------
    "DEFINE TABLE IF NOT EXISTS note SCHEMAFULL;\
     DEFINE FIELD IF NOT EXISTS run_id ON note TYPE string;\
     DEFINE FIELD IF NOT EXISTS note_id ON note TYPE string;\
     DEFINE FIELD IF NOT EXISTS agent_id ON note TYPE string;\
     DEFINE FIELD IF NOT EXISTS title ON note TYPE string;\
     DEFINE FIELD IF NOT EXISTS content ON note TYPE string;\
     DEFINE FIELD IF NOT EXISTS category ON note TYPE string;\
     DEFINE FIELD IF NOT EXISTS tags ON note TYPE array;\
     DEFINE FIELD IF NOT EXISTS created_at ON note TYPE string;\
     DEFINE FIELD IF NOT EXISTS search_text ON note VALUE string::concat($title, ' ', $content);\
     DEFINE INDEX IF NOT EXISTS note_search ON note FIELDS search_text \
         FULLTEXT ANALYZER memory_analyzer BM25(1.2,0.75);\
     DEFINE INDEX IF NOT EXISTS note_run_idx ON note FIELDS run_id;",
    // --- todo ----------------------------------------------------------------
    "DEFINE TABLE IF NOT EXISTS todo SCHEMAFULL;\
     DEFINE FIELD IF NOT EXISTS run_id ON todo TYPE string;\
     DEFINE FIELD IF NOT EXISTS todo_id ON todo TYPE string;\
     DEFINE FIELD IF NOT EXISTS agent_id ON todo TYPE string;\
     DEFINE FIELD IF NOT EXISTS title ON todo TYPE string;\
     DEFINE FIELD IF NOT EXISTS description ON todo TYPE option<string>;\
     DEFINE FIELD IF NOT EXISTS priority ON todo TYPE string;\
     DEFINE FIELD IF NOT EXISTS status ON todo TYPE string;\
     DEFINE FIELD IF NOT EXISTS created_at ON todo TYPE string;",
    // --- threat model --------------------------------------------------------
    "DEFINE TABLE IF NOT EXISTS threat_model SCHEMAFULL;\
     DEFINE FIELD IF NOT EXISTS run_id ON threat_model TYPE string;\
     DEFINE FIELD IF NOT EXISTS target ON threat_model TYPE string;\
     DEFINE FIELD IF NOT EXISTS content ON threat_model TYPE string;\
     DEFINE FIELD IF NOT EXISTS amendments ON threat_model TYPE option<array>;\
     DEFINE FIELD IF NOT EXISTS updated_at ON threat_model TYPE string;",
    // --- http exchange -------------------------------------------------------
    "DEFINE TABLE IF NOT EXISTS http_exchange SCHEMAFULL;\
     DEFINE FIELD IF NOT EXISTS run_id ON http_exchange TYPE string;\
     DEFINE FIELD IF NOT EXISTS exchange_id ON http_exchange TYPE string;\
     DEFINE FIELD IF NOT EXISTS method ON http_exchange TYPE string;\
     DEFINE FIELD IF NOT EXISTS url ON http_exchange TYPE string;\
     DEFINE FIELD IF NOT EXISTS status ON http_exchange TYPE option<int>;\
     DEFINE FIELD IF NOT EXISTS request_headers ON http_exchange TYPE option<object>;\
     DEFINE FIELD IF NOT EXISTS request_body ON http_exchange TYPE option<string>;\
     DEFINE FIELD IF NOT EXISTS response_headers ON http_exchange TYPE option<object>;\
     DEFINE FIELD IF NOT EXISTS response_body ON http_exchange TYPE option<string>;\
     DEFINE FIELD IF NOT EXISTS duration_ms ON http_exchange TYPE option<int>;\
     DEFINE FIELD IF NOT EXISTS created_at ON http_exchange TYPE string;\
     DEFINE INDEX IF NOT EXISTS exchange_run_idx ON http_exchange FIELDS run_id, created_at;",
    // --- llm request ---------------------------------------------------------
    "DEFINE TABLE IF NOT EXISTS llm_request SCHEMAFULL;\
     DEFINE FIELD IF NOT EXISTS run_id ON llm_request TYPE string;\
     DEFINE FIELD IF NOT EXISTS call_id ON llm_request TYPE string;\
     DEFINE FIELD IF NOT EXISTS provider ON llm_request TYPE string;\
     DEFINE FIELD IF NOT EXISTS model ON llm_request TYPE string;\
     DEFINE FIELD IF NOT EXISTS agent_id ON llm_request TYPE option<string>;\
     DEFINE FIELD IF NOT EXISTS outcome ON llm_request TYPE string;\
     DEFINE FIELD IF NOT EXISTS status_code ON llm_request TYPE option<int>;\
     DEFINE FIELD IF NOT EXISTS duration_ms ON llm_request TYPE option<int>;\
     DEFINE FIELD IF NOT EXISTS ttft_ms ON llm_request TYPE option<int>;\
     DEFINE FIELD IF NOT EXISTS input_tokens ON llm_request TYPE option<int>;\
     DEFINE FIELD IF NOT EXISTS output_tokens ON llm_request TYPE option<int>;\
     DEFINE FIELD IF NOT EXISTS retry_attempt ON llm_request TYPE option<int>;\
     DEFINE FIELD IF NOT EXISTS error_type ON llm_request TYPE option<string>;\
     DEFINE FIELD IF NOT EXISTS created_at ON llm_request TYPE string;\
     DEFINE INDEX IF NOT EXISTS llm_req_run_idx ON llm_request FIELDS run_id, created_at;",
    // --- artifact ------------------------------------------------------------
    "DEFINE TABLE IF NOT EXISTS artifact SCHEMAFULL;\
     DEFINE FIELD IF NOT EXISTS run_id ON artifact TYPE string;\
     DEFINE FIELD IF NOT EXISTS path ON artifact TYPE string;\
     DEFINE FIELD IF NOT EXISTS kind ON artifact TYPE string;\
     DEFINE FIELD IF NOT EXISTS bytes ON artifact TYPE int;\
     DEFINE FIELD IF NOT EXISTS sha256 ON artifact TYPE string;\
     DEFINE FIELD IF NOT EXISTS created_at ON artifact TYPE string;\
     DEFINE INDEX IF NOT EXISTS artifact_run_idx ON artifact FIELDS run_id;",
];

/// The tables a recall can search.
pub const SEARCHABLE_TABLES: &[&str] = &["finding", "coverage", "note"];

/// Every statement that defines the schema, in order.
#[must_use]
pub fn schema_statements() -> Vec<String> {
    let mut statements = vec![ANALYZER.to_owned()];
    statements.extend(SCHEMA.iter().map(|statement| (*statement).to_owned()));
    statements
}
