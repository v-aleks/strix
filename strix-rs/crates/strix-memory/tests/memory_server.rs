#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The store against a live `SurrealDB` 4 instance.
//!
//! These tests need a server. Set `STRIX_MEMORY_TESTS=1` and point
//! `STRIX_MEMORY_URL` at an instance to run them:
//!
//! ```bash
//! surreal db start --user root --pass root --bind 127.0.0.1:18000 \
//!     surrealkv:///tmp/strix-memory-test
//! STRIX_MEMORY_TESTS=1 STRIX_MEMORY_URL=ws://127.0.0.1:18000 \
//!     cargo test -p strix-memory --features surreal
//! ```
//!
//! Without the flag the tests are skipped, so the default build stays
//! runnable anywhere.

#![cfg(feature = "surreal")]

use strix_memory::client::{MemoryStore, SurrealStore};
use strix_memory::config::MemoryConfig;
use strix_memory::events::{
    FindingRecord, MemoryEvent, NoteRecord, RunFinished, RunStarted, ToolCallRecord,
};

fn config() -> Option<MemoryConfig> {
    if std::env::var("STRIX_MEMORY_TESTS").ok().as_deref() != Some("1") {
        return None;
    }
    let url =
        std::env::var("STRIX_MEMORY_URL").unwrap_or_else(|_| "ws://127.0.0.1:18000".to_owned());
    Some(MemoryConfig {
        enabled: true,
        url,
        namespace: "strix_test".to_owned(),
        database: "memory_test".to_owned(),
        user: Some("root".to_owned()),
        pass: Some("root".to_owned()),
        timeout_secs: 10,
        queue_capacity: 64,
        batch_size: 8,
        max_field_bytes: 65_536,
        chunk_bytes: 262_144,
        recall_limit: 10,
        briefing_chars: 2_000,
        store_outputs: true,
    })
}

fn finding(id: &str, title: &str, severity: &str) -> MemoryEvent {
    MemoryEvent::Finding(FindingRecord {
        run_id: "run-live".to_owned(),
        finding_id: id.to_owned(),
        title: title.to_owned(),
        severity: severity.to_owned(),
        finding_class: "dynamic".to_owned(),
        target: Some("https://example.test".to_owned()),
        description: "A description of the finding".to_owned(),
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

#[tokio::test]
async fn the_schema_applies_and_survives_a_second_run() {
    let Some(config) = config() else {
        return;
    };
    let store = SurrealStore::open(&config)
        .await
        .unwrap_or_else(|error| panic!("a store: {error}"));
    store
        .apply_schema()
        .await
        .unwrap_or_else(|error| panic!("the schema applies: {error}"));
    // Applying it again must not fail: every definition is idempotent.
    store
        .apply_schema()
        .await
        .unwrap_or_else(|error| panic!("the schema applies twice: {error}"));
}

#[tokio::test]
async fn an_artifact_round_trips() {
    let Some(config) = config() else {
        return;
    };
    let store = SurrealStore::open(&config)
        .await
        .unwrap_or_else(|error| panic!("a store: {error}"));
    store
        .apply_schema()
        .await
        .unwrap_or_else(|error| panic!("the schema applies: {error}"));
    store
        .write(&finding("vuln-0001", "SQLi in /api/login", "high"))
        .await
        .unwrap_or_else(|error| panic!("the finding is written: {error}"));

    let rows = store
        .query(
            "SELECT finding_id, title, severity FROM finding WHERE finding_id = 'vuln-0001';",
            10,
        )
        .await
        .unwrap_or_else(|error| panic!("the finding reads back: {error}"));
    assert_eq!(rows.len(), 1, "the finding must be there: {rows:?}");
    assert_eq!(rows[0]["title"], "SQLi in /api/login");
    assert_eq!(rows[0]["severity"], "high");
}

#[tokio::test]
async fn a_batch_is_written_and_one_bad_record_does_not_cost_the_rest() {
    let Some(config) = config() else {
        return;
    };
    let store = SurrealStore::open(&config)
        .await
        .unwrap_or_else(|error| panic!("a store: {error}"));
    store
        .apply_schema()
        .await
        .unwrap_or_else(|error| panic!("the schema applies: {error}"));

    let batch = vec![
        finding("vuln-0002", "First", "low"),
        // A finding with no title cannot be written: the schema demands one.
        MemoryEvent::Finding(FindingRecord {
            run_id: "run-live".to_owned(),
            finding_id: "vuln-0003".to_owned(),
            title: String::new(),
            severity: "low".to_owned(),
            finding_class: "dynamic".to_owned(),
            target: None,
            description: "x".to_owned(),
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
        }),
        finding("vuln-0004", "Third", "medium"),
    ];
    let written = store
        .write_batch(&batch)
        .await
        .expect("the batch is written");
    assert!(
        written >= 2,
        "the good records must survive one bad one, wrote {written} of 3"
    );

    let rows = store
        .query(
            "SELECT finding_id FROM finding WHERE run_id = 'run-live';",
            20,
        )
        .await
        .unwrap_or_else(|error| panic!("the findings read back: {error}"));
    assert!(
        rows.iter().any(|row| row["finding_id"] == "vuln-0002"),
        "the first finding must be there: {rows:?}"
    );
}

#[tokio::test]
async fn a_full_text_search_finds_a_finding_by_its_title() {
    let Some(config) = config() else {
        return;
    };
    let store = SurrealStore::open(&config)
        .await
        .unwrap_or_else(|error| panic!("a store: {error}"));
    store
        .apply_schema()
        .await
        .unwrap_or_else(|error| panic!("the schema applies: {error}"));
    store
        .write(&finding(
            "vuln-search",
            "Cross site scripting in the profile page",
            "medium",
        ))
        .await
        .unwrap_or_else(|error| panic!("the finding is written: {error}"));

    // The searchable column is computed by the database, so the query names
    // it and lets the index do the work.
    let rows = store
        .query(
            "SELECT finding_id, search::score(1) AS score FROM finding \
             WHERE search_text @1@ $phrase ORDER BY score DESC;",
            10,
        )
        .await
        .unwrap_or_else(|error| panic!("the search runs: {error}"));
    assert!(!rows.is_empty(), "the search must find the finding");
}

#[tokio::test]
async fn a_run_is_written_and_finished() {
    let Some(config) = config() else {
        return;
    };
    let store = SurrealStore::open(&config)
        .await
        .unwrap_or_else(|error| panic!("a store: {error}"));
    store
        .apply_schema()
        .await
        .unwrap_or_else(|error| panic!("the schema applies: {error}"));
    store
        .write(&MemoryEvent::RunStarted(RunStarted {
            run_id: "run-live".to_owned(),
            run_name: "live".to_owned(),
            started_at: "2026-12-07T10:00:00Z".to_owned(),
            targets: vec!["https://example.test".to_owned()],
            scan_mode: "deep".to_owned(),
            scope_mode: "auto".to_owned(),
            model: "qwen3".to_owned(),
            artifact_dir: "strix_runs/run-live".to_owned(),
        }))
        .await
        .unwrap_or_else(|error| panic!("the run is written: {error}"));
    store
        .write(&MemoryEvent::RunFinished(RunFinished {
            run_id: "run-live".to_owned(),
            ended_at: "2026-12-07T10:30:00Z".to_owned(),
            status: "completed".to_owned(),
            usage: serde_json::json!({"requests": 12}),
            summary: Some("All good".to_owned()),
        }))
        .await
        .unwrap_or_else(|error| panic!("the run is finished: {error}"));

    let rows = store
        .query(
            "SELECT status, summary FROM run WHERE run_id = 'run-live';",
            5,
        )
        .await
        .unwrap_or_else(|error| panic!("the run reads back: {error}"));
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], "completed");
}

#[tokio::test]
async fn a_note_and_a_tool_call_are_written() {
    let Some(config) = config() else {
        return;
    };
    let store = SurrealStore::open(&config)
        .await
        .unwrap_or_else(|error| panic!("a store: {error}"));
    store
        .apply_schema()
        .await
        .unwrap_or_else(|error| panic!("the schema applies: {error}"));
    store
        .write(&MemoryEvent::Note(NoteRecord {
            run_id: "run-live".to_owned(),
            note_id: "note-live".to_owned(),
            agent_id: "root-000".to_owned(),
            title: "The login endpoint answers 200".to_owned(),
            content: "The /api/login endpoint answers 200 for empty input".to_owned(),
            category: "general".to_owned(),
            tags: vec!["recon".to_owned()],
            created_at: "2026-12-07T10:00:00Z".to_owned(),
        }))
        .await
        .unwrap_or_else(|error| panic!("the note is written: {error}"));
    store
        .write(&MemoryEvent::ToolCall(ToolCallRecord {
            run_id: "run-live".to_owned(),
            agent_id: "root-000".to_owned(),
            tool_call_id: "call-live".to_owned(),
            name: "exec_command".to_owned(),
            arguments: "{\"command\":\"curl\"}".to_owned(),
            result_preview: "exit_code: 0".to_owned(),
            output_ref: None,
            output_bytes: 10,
            success: true,
            duration_ms: Some(12),
            created_at: "2026-12-07T10:00:00Z".to_owned(),
        }))
        .await
        .unwrap_or_else(|error| panic!("the tool call is written: {error}"));

    let notes = store
        .query("SELECT title FROM note WHERE note_id = 'note-live';", 5)
        .await
        .unwrap_or_else(|error| panic!("the note reads back: {error}"));
    assert_eq!(notes.len(), 1);
    let calls = store
        .query(
            "SELECT name FROM tool_call WHERE tool_call_id = 'call-live';",
            5,
        )
        .await
        .unwrap_or_else(|error| panic!("the tool call reads back: {error}"));
    assert_eq!(calls.len(), 1);
}
