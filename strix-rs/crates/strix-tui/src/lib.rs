//! Native Rust terminal UI for the Strix engine.
//!
//! The UI is deliberately small and htop-like: a status header, the agent tree,
//! a dense activity feed, a findings table and a key bar. It talks to the agent
//! through the cooperative [`strix_agent::AgentControl`] channel and never
//! requires a Go sidecar or an out-of-process protocol.

pub mod controller;
pub mod input;
pub mod state;
pub mod theme;
pub mod ui;

pub use controller::{run, AgentActivity, TuiConfig, TuiError, TuiOutcome};
pub use state::{Pane, RunStatus, TuiState};
