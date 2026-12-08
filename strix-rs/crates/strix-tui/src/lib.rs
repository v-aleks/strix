//! Native Rust terminal UI for the Strix engine.
//!
//! **Deprecated.** The terminal UI is superseded by the Iced dashboard
//! (`strix-gui`): `strix dashboard` replaces `strix tui` and is the only
//! front-end that is being developed. The front-end entry points below are
//! kept for one more release so existing scripts keep working; the projection
//! types ([`state::TuiState`] and friends) stay undeprecated, because the
//! dashboard reuses them.
//!
//! The UI is deliberately small and htop-like: a status header, the agent tree,
//! a dense activity feed, a findings table and a key bar. It talks to the agent
//! through the cooperative [`strix_agent::AgentControl`] channel and never
//! requires a Go sidecar or an out-of-process protocol.

// The crate itself is deprecated: its own front-end code may use the
// deprecated items without noise, while downstream users still see the note.
#![allow(deprecated)]

pub mod controller;
pub mod input;
pub mod state;
pub mod theme;
pub mod ui;

pub use controller::AgentActivity;
#[allow(deprecated)]
pub use controller::{run, TuiConfig, TuiError, TuiOutcome};
pub use state::{Pane, RunStatus, TuiState};
