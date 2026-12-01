//! Agent loop, budget and tool execution for the Rust engine.
//!
//! This is the phase-4 core: the loop that turns a provider into an agent.
//! It runs with the tool registry from `strix-tools`, stops on a terminal tool,
//! on a plain-text answer, on the turn limit or on the token budget, and
//! reports every step through [`AgentEvent`] so a CLI or a TUI can render it.
//!
//! Sessions, context compaction, the multi-agent graph and the full tool set
//! arrive in later phases; this crate is structured so they plug into the loop
//! rather than replace it.

pub mod budget;
pub mod compaction;
pub mod control;
pub mod graph;
pub mod prompt;
pub mod runner;
pub mod sessions;

pub use budget::Budget;
pub use compaction::{CompactionConfig, CompactionResult};
pub use control::{AgentControl, ControlCommand, ControlHandle};
pub use prompt::{system_prompt, DEFAULT_SYSTEM_PROMPT};
pub use runner::{Agent, AgentConfig, AgentEvent, EventSink, RunOutcome, StopReason};
pub use sessions::{SessionInfo, SessionStore};

/// The default turn limit, matching the Python engine.
pub const MAX_TURNS_DEFAULT: u32 = 500;
