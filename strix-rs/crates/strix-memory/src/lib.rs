//! Agent memory: every artifact a scan produces, stored in `SurrealDB`.
//!
//! The store mirrors the artifacts a scan writes to disk so a later scan —
//! or an operator — can recall what was already learned about a target. The
//! files under `strix_runs/<run>/` stay the source of truth; this crate is an
//! index over them, never a replacement.
//!
//! The `SurrealDB` client is behind the `surreal` feature. Without it the
//! crate still compiles and every store is a no-op, which keeps the default
//! engine build free of the BSL-licensed client (see `CONTRACT.md` §15).

pub mod briefing;
pub mod client;
pub mod config;
pub mod events;
pub mod query;
pub mod schema;
pub mod sink;
#[cfg(feature = "surreal")]
pub mod threaded_store;

pub use briefing::build_briefing;
pub use client::{MemoryStore, NoopStore, StoreError};
pub use config::MemoryConfig;
pub use events::{
    AgentRecord, ArtifactRecord, CompactionRecord, CoverageRecord, FindingDeleted, FindingRecord,
    HttpExchangeRecord, LlmRequestRecord, MemoryEvent, MessageRecord, NoteRecord, RunFinished,
    RunStarted, ThreatModelRecord, TodoRecord, ToolCallRecord, ToolOutputRecord,
};
pub use query::{MemoryQuery, SearchHit};
pub use sink::{MemorySink, MemoryStats, NoopSink, SurrealSink};

/// Whether this build carries a real `SurrealDB` backend.
pub const HAS_SURREAL_BACKEND: bool = cfg!(feature = "surreal");
