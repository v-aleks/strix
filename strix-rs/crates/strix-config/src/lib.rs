//! Settings and model profiles for the Rust Strix engine.
//!
//! The Python engine resolves a `provider/model` identifier through `LiteLLM`
//! and supports nine cloud providers. The Rust port targets exactly two local
//! servers, both speaking the `OpenAI` chat-completions protocol:
//! `llama.cpp` (`llama-server`) and `vLLM` (`vllm serve`). This crate is the
//! whole provider-resolution surface:
//!
//! * [`ProviderKind`] — which local server the engine talks to, including
//!   `auto`, which the transport resolves with a startup probe.
//! * [`Settings`] — every environment variable the Rust engine reads, with the
//!   Python variable names preserved so existing setups keep working.
//! * [`ModelProfile`] — the per-model quirks a local deployment exposes
//!   (tool-call id behaviour, parallel tool calls, context window).
//!
//! Anything that only existed to support a cloud provider (prompt caching,
//! reasoning effort, provider prefixes, cost tables) is deliberately absent —
//! see `CONTRACT.md` for the full mapping.

pub mod env_file;
pub mod limits;
mod profile;
mod provider;
mod settings;

pub use limits::{DEFAULT_OUTPUT_TOKENS, FALLBACK_CHARS_PER_TOKEN, FALLBACK_CONTEXT_TOKENS};
pub use profile::{ModelProfile, ToolCallIdMode};
pub use provider::{
    normalize_api_base, ProviderKind, ToolChoiceMode, LLAMA_CPP_DEFAULT_API_BASE,
    VLLM_DEFAULT_API_BASE,
};
pub use settings::{
    BudgetSettings, ContextSettings, MemorySettings, ProviderSettings, RuntimeSettings, Settings,
    SettingsError,
};
