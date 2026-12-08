#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The store layer: statement building, record ids and error handling.

use strix_memory::client::{record_key, schema_query, upsert_statement};
use strix_memory::events::{
    AgentRecord, FindingRecord, MemoryEvent, NoteRecord, RunStarted, ToolCallRecord,
};

fn finding() -> MemoryEvent {
    MemoryEvent::Finding(FindingRecord {
        run_id: "run-1".to_owned(),
        finding_id: "vuln-0001".to_owned(),
        title: "SQLi in /api/login".to_owned(),
        severity: "high".to_owned(),
        finding_class: "dynamic".to_owned(),
        target: Some("https://example.test".to_owned()),
        description: "A description".to_owned(),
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
        created_at: "2026-12-07T10:00:00Z".to_owned(),
        updated_at: "2026-12-07T10:00:00Z".to_owned(),
    })
}

#[test]
fn a_record_key_keeps_only_safe_characters() {
    assert_eq!(record_key("finding", "vuln-0001"), "finding:vuln-0001");
    // A key that came from a model cannot break out of the record id.
    assert_eq!(record_key("note", "a b;c"), "note:abc");
    assert_eq!(record_key("note", ""), "note:x");
}

#[test]
fn the_upsert_binds_its_record_id() {
    // The record id is bound as a parameter: written out, a key with a dash
    // in it (`vuln-0001`) is read as a subtraction.
    assert_eq!(upsert_statement(), "UPSERT $rid CONTENT $payload;");
}

#[test]
fn the_schema_covers_every_table_the_events_use() {
    let schema = schema_query();
    for table in [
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
    ] {
        assert!(
            schema.contains(&format!("DEFINE TABLE IF NOT EXISTS {table} ")),
            "the schema must define {table}"
        );
    }
}

#[test]
fn the_schema_is_idempotent() {
    // Applying the same script twice must not fail, so every definition
    // carries IF NOT EXISTS.
    let schema = schema_query();
    for statement in schema.split(';').filter(|part| !part.trim().is_empty()) {
        let trimmed = statement.trim();
        assert!(
            trimmed.contains("IF NOT EXISTS"),
            "definition without IF NOT EXISTS: {trimmed}"
        );
    }
}

#[test]
fn the_searchable_tables_define_their_search_column() {
    // The full-text index covers one column only, so each searchable table
    // keeps a computed `search_text` column and indexes that one.
    let schema = schema_query();
    for table in ["finding", "coverage", "note"] {
        assert!(
            schema.contains(&format!(
                "DEFINE FIELD IF NOT EXISTS search_text ON {table} "
            )),
            "{table} must keep a computed search_text column"
        );
        assert!(
            schema.contains(&format!(
                "DEFINE INDEX IF NOT EXISTS {table}_search ON {table} FIELDS search_text"
            )),
            "{table} must index search_text"
        );
    }
}

#[test]
fn an_event_knows_its_table_and_key() {
    let event = finding();
    assert_eq!(event.table(), "finding");
    assert_eq!(event.record_key(), "vuln-0001");
    assert!(event.payload().is_some());
}

#[test]
fn a_note_is_keyed_by_its_identifier() {
    let event = MemoryEvent::Note(NoteRecord {
        run_id: "run-1".to_owned(),
        note_id: "abc123".to_owned(),
        agent_id: "root-000".to_owned(),
        title: "A note".to_owned(),
        content: "Body".to_owned(),
        category: "general".to_owned(),
        tags: vec!["x".to_owned()],
        created_at: "2026-12-07T10:00:00Z".to_owned(),
    });
    assert_eq!(event.table(), "note");
    assert_eq!(event.record_key(), "abc123");
}

#[test]
fn a_message_is_keyed_by_its_position() {
    let event = MemoryEvent::Message(strix_memory::events::MessageRecord {
        run_id: "run-1".to_owned(),
        session_id: "root-000".to_owned(),
        agent_id: "root-000".to_owned(),
        position: 7,
        role: "assistant".to_owned(),
        content: "Hello".to_owned(),
        tool_calls: None,
        token_count: 12,
        created_at: "2026-12-07T10:00:00Z".to_owned(),
    });
    assert_eq!(event.table(), "message");
    assert_eq!(event.record_key(), "root-000-7");
}

#[test]
fn a_run_is_keyed_by_its_identifier() {
    let event = MemoryEvent::RunStarted(RunStarted {
        run_id: "run-1".to_owned(),
        run_name: "scan".to_owned(),
        started_at: "2026-12-07T10:00:00Z".to_owned(),
        targets: vec!["https://example.test".to_owned()],
        scan_mode: "deep".to_owned(),
        scope_mode: "auto".to_owned(),
        model: "qwen3".to_owned(),
        artifact_dir: "strix_runs/run-1".to_owned(),
    });
    assert_eq!(event.table(), "run");
    assert_eq!(event.record_key(), "run-1");
}

#[test]
fn a_tool_call_is_keyed_by_its_call_identifier() {
    let event = MemoryEvent::ToolCall(ToolCallRecord {
        run_id: "run-1".to_owned(),
        agent_id: "root-000".to_owned(),
        tool_call_id: "call_1".to_owned(),
        name: "exec_command".to_owned(),
        arguments: "{}".to_owned(),
        result_preview: "exit_code: 0".to_owned(),
        output_ref: None,
        output_bytes: 12,
        success: true,
        duration_ms: Some(5),
        created_at: "2026-12-07T10:00:00Z".to_owned(),
    });
    assert_eq!(event.table(), "tool_call");
    assert_eq!(event.record_key(), "call_1");
}

#[test]
fn an_agent_is_keyed_by_its_identifier() {
    let event = MemoryEvent::AgentUpserted(AgentRecord {
        run_id: "run-1".to_owned(),
        agent_id: "root-000".to_owned(),
        name: "Root Agent".to_owned(),
        parent_id: None,
        status: "running".to_owned(),
        task: "Assess the target".to_owned(),
        skills: vec!["xss".to_owned()],
        depth: 0,
        outcome: None,
    });
    assert_eq!(event.table(), "agent");
    assert_eq!(event.record_key(), "root-000");
}
