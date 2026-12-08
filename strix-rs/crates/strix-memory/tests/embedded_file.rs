#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The store against an **embedded** `SurrealDB`, without a server.
//!
//! The engine keeps its memory in a file: `surrealkv://<path>` opens the
//! `SurrealKV` engine inside the process, so no server has to run and no port
//! has to be free. These tests prove that the file mode works end to end:
//! the schema is applied, artifacts are written and read back, and the files
//! really land on disk.
//!
//! The embedded engine recurses deeply, so it needs a thread with a large
//! stack; the default 2 MiB of a worker thread is not enough and the process
//! dies with a stack overflow.
//!
//! ```bash
//! cargo test -p strix-memory --features surreal --test embedded_file
//! ```

#![cfg(feature = "surreal")]

use strix_memory::client::{MemoryStore, SurrealStore};
use strix_memory::config::MemoryConfig;
use strix_memory::events::{FindingRecord, MemoryEvent, NoteRecord};

/// The stack the embedded engine needs.
const BIG_STACK: usize = 32 * 1024 * 1024;

fn config(root: &std::path::Path) -> MemoryConfig {
    MemoryConfig {
        enabled: true,
        url: format!("surrealkv://{}", root.display()),
        namespace: "strix_test".to_owned(),
        database: "memory_test".to_owned(),
        user: None,
        pass: None,
        timeout_secs: 10,
        queue_capacity: 64,
        batch_size: 8,
        max_field_bytes: 65_536,
        chunk_bytes: 262_144,
        recall_limit: 10,
        briefing_chars: 2_000,
        store_outputs: true,
    }
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "strix-embedded-{tag}-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    dir
}

/// Run a body on a thread with a stack big enough for the embedded engine.
fn with_big_stack<F: FnOnce() + Send + 'static>(body: F) {
    std::thread::Builder::new()
        .stack_size(BIG_STACK)
        .spawn(body)
        .expect("thread")
        .join()
        .expect("join");
}

/// Run an async body on a current-thread runtime inside a big-stack thread.
fn run_async<F, Fut>(body: F)
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()>,
{
    with_big_stack(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(body());
    });
}

#[test]
fn an_embedded_store_writes_and_reads_artifacts() {
    run_async(|| async {
        let dir = temp_dir("basic");
        let store = SurrealStore::open(&config(&dir)).await.expect("open");
        store.apply_schema().await.expect("schema");

        let finding = MemoryEvent::Finding(FindingRecord {
            run_id: "run-file".to_owned(),
            finding_id: "vuln-0001".to_owned(),
            title: "Reflected XSS".to_owned(),
            severity: "high".to_owned(),
            finding_class: "dynamic".to_owned(),
            target: Some("https://example.test".to_owned()),
            description: "The query parameter is echoed back.".to_owned(),
            impact: Some("A script runs in the victim's session.".to_owned()),
            evidence: Some("GET /?q=<script>alert(1)</script>".to_owned()),
            remediation: Some("Escape the output.".to_owned()),
            cvss: Some(7.5),
            cwe: Some("CWE-79".to_owned()),
            cve: None,
            code_locations: None,
            agent_id: Some("root".to_owned()),
            agent_name: Some("Root Agent".to_owned()),
            deleted: false,
            update_history: None,
            created_at: "2026-12-08T10:00:00Z".to_owned(),
            updated_at: "2026-12-08T10:00:00Z".to_owned(),
        });
        store.write(&finding).await.expect("write");

        let rows = store
            .query_with(
                "SELECT title, severity, target FROM finding WHERE run_id = $run;",
                &[("run".to_owned(), serde_json::json!("run-file"))],
                10,
            )
            .await
            .expect("query");
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].get("title").and_then(|value| value.as_str()),
            Some("Reflected XSS")
        );
        assert_eq!(
            rows[0].get("severity").and_then(|value| value.as_str()),
            Some("high")
        );

        let _ = std::fs::remove_dir_all(dir);
    });
}

#[test]
fn an_embedded_store_keeps_its_data_on_disk() {
    run_async(|| async {
        let dir = temp_dir("ondisk");
        {
            let store = SurrealStore::open(&config(&dir)).await.expect("open");
            store.apply_schema().await.expect("schema");
            let note = MemoryEvent::Note(NoteRecord {
                run_id: "run-file".to_owned(),
                note_id: "note-0001".to_owned(),
                agent_id: "root".to_owned(),
                title: "Admin panel".to_owned(),
                content: "The admin panel lives under /admin.".to_owned(),
                category: "endpoint".to_owned(),
                tags: vec!["admin".to_owned()],
                created_at: "2026-12-08T10:00:00Z".to_owned(),
            });
            store.write(&note).await.expect("write");
            // The embedded store locks its directory; the lock is released
            // once the store is shut down.
            store.shutdown().await.expect("shutdown");
        }

        // The store was closed with the handle; the files must be there.
        // The store root is the directory the URL points at.
        let files = walk(&dir);
        assert!(!files.is_empty(), "the store wrote nothing to disk");

        // A second handle reads the same data back.
        let store = SurrealStore::open(&config(&dir)).await.expect("reopen");
        let rows = store
            .query("SELECT title, content FROM note;", 10)
            .await
            .expect("query");
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].get("title").and_then(|value| value.as_str()),
            Some("Admin panel")
        );

        let _ = std::fs::remove_dir_all(dir);
    });
}

#[test]
fn a_second_handle_on_the_same_file_is_refused() {
    run_async(|| async {
        let dir = temp_dir("lock");
        let _first = SurrealStore::open(&config(&dir)).await.expect("open");
        // The embedded engine locks its directory, so a second process cannot
        // open the same file. The GUI must therefore browse the memory of a
        // run that has finished, not of one that is still running.
        let second = SurrealStore::open(&config(&dir)).await;
        assert!(second.is_err(), "the store was opened twice");

        let _ = std::fs::remove_dir_all(dir);
    });
}

fn walk(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(root) else {
        return found;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path.is_dir() {
            found.extend(walk(&path));
        } else {
            found.push(path);
        }
    }
    found
}
