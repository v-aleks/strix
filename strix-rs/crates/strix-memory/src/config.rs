//! Memory configuration: how to reach the store and how much to keep.
//!
//! Every value comes from `strix-config`'s [`MemorySettings`], so the engine
//! reads one source of truth for the environment.

use std::path::PathBuf;

use strix_config::MemorySettings;

/// Where the store lives and how it behaves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryConfig {
    /// Whether memory is written at all.
    pub enabled: bool,
    /// The store location: `surrealkv://…`, `mem://` or `ws://host:port`.
    pub url: String,
    /// Namespace and database the artifacts live in.
    pub namespace: String,
    /// The database inside the namespace.
    pub database: String,
    /// Credentials for a remote store; `None` for an embedded one.
    pub user: Option<String>,
    /// The password that goes with [`MemoryConfig::user`].
    pub pass: Option<String>,
    /// Request timeout, seconds.
    pub timeout_secs: u64,
    /// How many events may wait in the writer queue.
    pub queue_capacity: usize,
    /// How many events are written in one round trip.
    pub batch_size: usize,
    /// Largest single field value kept, bytes.
    pub max_field_bytes: usize,
    /// Largest chunk of a tool output kept in one record, bytes.
    pub chunk_bytes: usize,
    /// How many records a recall returns.
    pub recall_limit: usize,
    /// How large the prior-knowledge briefing may grow, characters.
    pub briefing_chars: usize,
    /// Whether full tool outputs are stored at all.
    pub store_outputs: bool,
}

impl MemoryConfig {
    /// Build a configuration from the engine settings.
    ///
    /// An empty `url` means "alongside the run": the caller passes the run
    /// directory through [`MemoryConfig::for_run`].
    #[must_use]
    pub fn from_settings(settings: &MemorySettings) -> Self {
        Self {
            enabled: settings.enabled,
            url: settings.url.clone(),
            namespace: settings.namespace.clone(),
            database: settings.database.clone(),
            user: settings.user.clone(),
            pass: settings.pass.clone(),
            timeout_secs: settings.timeout_secs,
            queue_capacity: settings.queue_capacity,
            batch_size: settings.batch_size,
            max_field_bytes: settings.max_field_bytes,
            chunk_bytes: settings.chunk_bytes,
            recall_limit: settings.recall_limit,
            briefing_chars: settings.briefing_chars,
            store_outputs: settings.store_outputs,
        }
    }

    /// Point the configuration at a run directory.
    ///
    /// Without an explicit URL the store lives inside the run, so a scan
    /// carries its own memory and nothing leaks between unrelated scans.
    #[must_use]
    pub fn for_run(mut self, run_dir: &std::path::Path) -> Self {
        if self.url.is_empty() {
            let path: PathBuf = run_dir.join("memory");
            self.url = format!("surrealkv://{}", path.display());
        }
        self
    }

    /// Whether the store is reachable over the network.
    #[must_use]
    pub fn is_remote(&self) -> bool {
        self.url.starts_with("ws://")
            || self.url.starts_with("wss://")
            || self.url.starts_with("http://")
            || self.url.starts_with("https://")
    }

    /// Whether the store lives in memory only and dies with the process.
    #[must_use]
    pub fn is_ephemeral(&self) -> bool {
        self.url.starts_with("mem://")
    }
}
