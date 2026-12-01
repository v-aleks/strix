//! Finding store, SARIF 2.1.0 emitter, coverage ledger and artifact writers.
//!
//! This is the phase-7 core of the Rust port: the artifacts a scan leaves behind
//! must match the Python engine's output. The golden fixtures in
//! `strix-contracts` are the contract, normalized only for timestamps and run
//! ids.

pub mod coverage;
pub mod sarif;
pub mod state;
pub mod tools;
pub mod writer;

pub use coverage::{build_coverage_document, write_coverage, CoverageEntry};
pub use sarif::{build_sarif_document, write_sarif};
pub use state::{empty_llm_usage, vulnerability_markdown, ReportError, ReportState};
pub use tools::{report_registry, ReportToolset};
pub use writer::render_vulnerability_md;

/// The Python release whose artifacts this port must reproduce.
pub const STRIX_VERSION: &str = "1.7.1";

/// The Python engine's display timestamp format.
#[must_use]
pub fn now_display() -> String {
    chrono::Utc::now()
        .format("%Y-%m-%d %H:%M:%S UTC")
        .to_string()
}
