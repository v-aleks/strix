//! Tool registry, JSON schemas and argument coercion for the agent loop.
//!
//! The layer is a port of the Python `strix.agents.factory` wrapper chain:
//! arguments are coerced to the declared schema before the tool sees them, a
//! failing tool returns a model-visible error instead of failing the turn, and
//! an oversized result is reduced to a head/tail preview.
//!
//! The core registry ships with `think`, `finish_scan` and `wait_for_user` —
//! enough to run an agent loop against a real provider. The remaining tools
//! arrive with the sandbox, proxy, report and MCP phases.

pub mod bound;
pub mod coerce;
pub mod core;
pub mod fixture;
pub mod memory;
pub mod spec;
mod state;

pub use bound::bound_text;
pub use coerce::{coerce_argument, coerce_arguments, is_nullish, is_query_tool};
pub use core::{Terminal, Tool, ToolContext, ToolRegistry, ToolResponse};
pub use spec::{OutputLimits, ToolSpec};

/// The number of tools the Python engine exposes, for parity reporting.
pub const BASE_TOOL_COUNT: usize = 43;
