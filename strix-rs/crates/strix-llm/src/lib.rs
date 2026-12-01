//! `OpenAI`-compatible chat-completions client for local providers.
//!
//! The crate is the whole provider surface of the Rust engine:
//!
//! * provider detection between `llama.cpp` and `vLLM`, and the small protocol
//!   differences between them (tokenizer shape, context window, streamed usage,
//!   reasoning channel);
//! * request assembly against `{api_base}/chat/completions`, with no field a
//!   local provider does not implement;
//! * streaming with three independent bounds — first event, idle gap and total
//!   duration;
//! * retries with exponential backoff for transient failures only;
//! * tool-call hygiene: id synthesis, argument repair, per-turn call cap;
//! * token counting through the server's provider-specific tokenizer;
//! * startup probes (`/health`, `/models`, `/props`, `/version`);
//! * a structured request log with the same event schema the Python engine
//!   emits.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub mod client;
pub mod events;
pub mod preflight;
pub mod provider;
pub mod retry;
pub mod stream;
pub mod tokenize;
pub mod tool_calls;
pub mod types;
pub mod util;

pub use client::{Client, ClientError};
pub use events::{EventBus, LlmCallContext, LlmRequestEvent, Outcome};
pub use preflight::PreflightReport;
pub use provider::{DetectError, Detection, Provider};
pub use retry::RetryPolicy;
pub use stream::{ChatChunk, StreamAssembler, StreamError};
pub use tool_calls::{sanitize_calls, TurnCallIdRewriter, TurnToolCallLimiter};
pub use types::{ChatMessage, ChatRequest, ChatResponse, ToolCall, Usage};

/// Build the request body for a non-streaming chat-completions call.
#[must_use]
pub fn build_chat_request(
    model: &str,
    messages: &[ChatMessage],
    tools: Option<&[Value]>,
    extra_body: &Value,
    parallel_tool_calls: bool,
) -> Value {
    build_chat_request_with_stream(
        model,
        messages,
        tools,
        extra_body,
        parallel_tool_calls,
        false,
        false,
    )
}

/// Build the request body for a chat-completions call.
///
/// `stream` selects the transport: the server sends server-sent events instead
/// of one JSON document. `include_usage` asks a provider that only reports
/// streamed usage on request (`vLLM`) to send it; `llama.cpp` reports it
/// anyway, so the field is not sent there.
///
/// The body is deliberately plain: both supported servers accept the `OpenAI`
/// shape, and every field the Python engine used to send through `LiteLLM` but
/// that a local server ignores (provider routing, reasoning effort, prompt
/// caching) is simply absent.
#[must_use]
pub fn build_chat_request_with_stream(
    model: &str,
    messages: &[ChatMessage],
    tools: Option<&[Value]>,
    extra_body: &Value,
    parallel_tool_calls: bool,
    stream: bool,
    include_usage: bool,
) -> Value {
    let mut body = json!({
        "model": model,
        "messages": messages,
        "stream": stream,
        "parallel_tool_calls": parallel_tool_calls,
    });

    if stream && include_usage {
        body["stream_options"] = json!({"include_usage": true});
    }

    if let Some(tools) = tools {
        if !tools.is_empty() {
            body["tools"] = Value::Array(tools.to_vec());
            // Tool choice is never forced: a local model that must call a tool
            // tends to answer with prose instead, and a forced call produces a
            // hallucinated argument set.
            body["tool_choice"] = json!("auto");
        }
    }

    if let Value::Object(extra) = extra_body {
        if let Some(object) = body.as_object_mut() {
            for (key, value) in extra {
                object.insert(key.clone(), value.clone());
            }
        }
    }

    body
}

/// Serialize a request body for the wire.
#[must_use]
pub fn encode_body(body: &Value) -> Vec<u8> {
    serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec())
}

/// A provider-side failure the caller may retry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderError {
    /// HTTP status, when the failure came with one.
    pub status: Option<u16>,
    /// Message reported by the server, when it reported one.
    pub message: String,
    /// Whether the failure is worth retrying.
    pub retryable: bool,
}

impl ProviderError {
    /// Build a retryable transport error.
    #[must_use]
    pub fn transport(message: impl Into<String>) -> Self {
        Self {
            status: None,
            message: message.into(),
            retryable: true,
        }
    }

    /// Build an error for an HTTP status.
    #[must_use]
    pub fn status(status: u16, message: impl Into<String>) -> Self {
        Self {
            status: Some(status),
            message: message.into(),
            retryable: matches!(status, 408 | 429 | 500 | 502 | 503 | 504),
        }
    }
}

/// The default bounds of a streamed call.
#[must_use]
pub fn default_stream_bounds() -> (Duration, Duration, Duration) {
    (
        Duration::from_secs(120),
        Duration::from_secs(300),
        Duration::from_secs(600),
    )
}
