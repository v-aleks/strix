//! Context-window and output limits used when the server does not report them.

/// Fallback context window when neither profile nor server reports one.
pub const FALLBACK_CONTEXT_TOKENS: u32 = 200_000;
/// Fallback per-turn output cap.
pub const DEFAULT_OUTPUT_TOKENS: u32 = 8_192;
/// Characters-per-token ratio used by the tokenizer fallback.
pub const FALLBACK_CHARS_PER_TOKEN: f64 = 3.5;
