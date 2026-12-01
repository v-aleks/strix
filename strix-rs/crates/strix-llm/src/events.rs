//! Structured record of every provider call.
//!
//! Port of `strix/llm/request_log.py`. One event per HTTP attempt, whatever
//! the outcome. The typed fields are the common ground every provider shares
//! (status, ids, timing, sizes, tokens); everything else travels free-form in
//! `details`, with every value bounded.
//!
//! Raw request and response bodies are never captured: prompts and
//! completions are only ever measured for their size.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::util::now_iso8601;

/// The outcome of an attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// The provider answered.
    Success,
    /// The attempt failed.
    Error,
}

/// Who is making the call.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmCallContext {
    /// The agent the call is attributed to.
    pub agent_id: Option<String>,
    /// The name of that agent.
    pub agent_name: Option<String>,
    /// The zero-based retry attempt.
    pub retry_attempt: u32,
}

/// One attempt against the provider.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LlmRequestEvent {
    /// The identifier of this attempt.
    pub call_id: String,
    /// The transport route; always `local` for the Rust engine.
    pub route: String,
    /// The provider name.
    pub provider: String,
    /// The model the call was made against.
    pub model: String,
    /// The host the call went to.
    pub api_host: Option<String>,
    /// Whether the call was streamed.
    pub streaming: bool,
    /// The outcome.
    pub outcome: Outcome,
    /// The HTTP status, when there was one.
    pub status_code: Option<u16>,
    /// The provider's own request identifier.
    pub provider_request_id: Option<String>,
    /// The response identifier.
    pub response_id: Option<String>,
    /// The error type, when the attempt failed.
    pub error_type: Option<String>,
    /// The error message, when the attempt failed.
    pub error_message: Option<String>,
    /// When the attempt started.
    pub started_at: String,
    /// When the attempt finished.
    pub finished_at: String,
    /// How long the attempt took.
    pub duration_ms: u64,
    /// Tokens in the prompt.
    pub input_tokens: Option<u64>,
    /// Tokens in the completion.
    pub output_tokens: Option<u64>,
    /// Tokens in the completion that the server billed as cached.
    pub cached_input_tokens: Option<u64>,
    /// Total tokens.
    pub total_tokens: Option<u64>,
    /// The agent the call is attributed to.
    pub agent_id: Option<String>,
    /// The name of that agent.
    pub agent_name: Option<String>,
    /// The zero-based retry attempt.
    pub retry_attempt: u32,
    /// The size of the serialized request body.
    pub request_bytes: Option<usize>,
    /// The size of the response body.
    pub response_bytes: Option<usize>,
    /// How long the first token took; streamed calls only.
    pub time_to_first_token_ms: Option<u64>,
    /// Why the model stopped.
    pub finish_reason: Option<String>,
    /// Every response header the provider sent.
    pub response_headers: Option<BTreeMap<String, String>>,
    /// Free-form details: request parameters, usage, error body.
    pub details: Option<Value>,
}

impl LlmRequestEvent {
    /// Start a new event for a call.
    #[must_use]
    pub fn start(
        call_id: &str,
        model: &str,
        api_host: Option<String>,
        streaming: bool,
        provider: &str,
        context: &LlmCallContext,
    ) -> Self {
        Self {
            call_id: call_id.to_owned(),
            route: "local".to_owned(),
            provider: provider.to_owned(),
            model: model.to_owned(),
            api_host,
            streaming,
            outcome: Outcome::Error,
            status_code: None,
            provider_request_id: None,
            response_id: None,
            error_type: None,
            error_message: None,
            started_at: now_iso8601(),
            finished_at: now_iso8601(),
            duration_ms: 0,
            input_tokens: None,
            output_tokens: None,
            cached_input_tokens: None,
            total_tokens: None,
            agent_id: context.agent_id.clone(),
            agent_name: context.agent_name.clone(),
            retry_attempt: context.retry_attempt,
            request_bytes: None,
            response_bytes: None,
            time_to_first_token_ms: None,
            finish_reason: None,
            response_headers: None,
            details: None,
        }
    }

    /// Close the event, computing its duration.
    pub fn finish(&mut self, started: std::time::Instant) {
        self.finished_at = now_iso8601();
        self.duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    }

    /// Mark the event as successful.
    pub fn succeed(&mut self) {
        self.outcome = Outcome::Success;
    }

    /// The event as a plain JSON object.
    #[must_use]
    pub fn to_dict(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// A sink that receives request events.
pub type EventSink = Arc<dyn Fn(&LlmRequestEvent) + Send + Sync>;

/// The registry of event sinks.
#[derive(Clone, Default)]
pub struct EventBus {
    sinks: Arc<Mutex<Vec<EventSink>>>,
}

impl EventBus {
    /// Create an empty bus.
    #[must_use]
    pub fn new() -> Self {
        Self {
            sinks: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Register a sink.
    pub fn register(&self, sink: EventSink) {
        if let Ok(mut sinks) = self.sinks.lock() {
            sinks.push(sink);
        }
    }

    /// Deliver an event to every sink.
    pub fn emit(&self, event: &LlmRequestEvent) {
        let Ok(sinks) = self.sinks.lock() else {
            return;
        };
        for sink in sinks.iter() {
            sink(event);
        }
    }
}

/// Bound a free-form value so a hostile provider cannot blow up the log.
///
/// Strings are truncated, collections are truncated, and nesting is limited.
#[must_use]
pub fn bound_details(value: &Value) -> Value {
    bound_value(value, 0)
}

/// The maximum length of a bounded string.
pub const MAX_STRING_CHARS: usize = 2_000;

/// The maximum number of entries in a bounded collection.
pub const MAX_COLLECTION_ITEMS: usize = 50;

/// The maximum nesting depth of a bounded value.
pub const MAX_DEPTH: usize = 4;

fn bound_value(value: &Value, depth: usize) -> Value {
    if depth > MAX_DEPTH {
        return Value::String("<truncated>".to_owned());
    }
    match value {
        Value::String(text) => {
            if text.chars().count() > MAX_STRING_CHARS {
                let head: String = text.chars().take(MAX_STRING_CHARS).collect();
                Value::String(format!("{head}…"))
            } else {
                Value::String(text.clone())
            }
        }
        Value::Array(items) => {
            let mut bounded: Vec<Value> = items
                .iter()
                .take(MAX_COLLECTION_ITEMS)
                .map(|item| bound_value(item, depth + 1))
                .collect();
            if items.len() > MAX_COLLECTION_ITEMS {
                bounded.push(Value::String("<truncated>".to_owned()));
            }
            Value::Array(bounded)
        }
        Value::Object(map) => {
            let mut bounded = serde_json::Map::new();
            for (key, item) in map.iter().take(MAX_COLLECTION_ITEMS) {
                bounded.insert(key.clone(), bound_value(item, depth + 1));
            }
            if map.len() > MAX_COLLECTION_ITEMS {
                bounded.insert(
                    "<truncated>".to_owned(),
                    Value::String("<truncated>".to_owned()),
                );
            }
            Value::Object(bounded)
        }
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;
    use serde_json::json;

    #[test]
    fn an_event_starts_as_an_error_and_can_succeed() {
        let context = LlmCallContext::default();
        let mut event = LlmRequestEvent::start(
            "call-1",
            "qwen3",
            Some("127.0.0.1".to_owned()),
            false,
            "llama.cpp",
            &context,
        );
        assert_eq!(event.outcome, Outcome::Error);
        event.succeed();
        assert_eq!(event.outcome, Outcome::Success);
    }

    #[test]
    fn long_strings_are_bounded() {
        let long = "x".repeat(MAX_STRING_CHARS + 100);
        let bounded = bound_details(&json!({"body": long}));
        let body = bounded["body"].as_str().expect("a string");
        assert!(body.chars().count() <= MAX_STRING_CHARS + 1);
    }

    #[test]
    fn long_collections_are_bounded() {
        let items: Vec<Value> = (0..MAX_COLLECTION_ITEMS + 10).map(Value::from).collect();
        let bounded = bound_details(&json!({"items": items}));
        assert_eq!(
            bounded["items"].as_array().map(Vec::len),
            Some(MAX_COLLECTION_ITEMS + 1)
        );
    }

    #[test]
    fn deep_nesting_is_bounded() {
        let mut value = json!({"leaf": 1});
        for _ in 0..10 {
            value = json!({"nested": value});
        }
        let bounded = bound_details(&value);
        assert!(bounded.to_string().contains("<truncated>"));
    }

    #[test]
    fn the_bus_delivers_to_every_sink() {
        let bus = EventBus::new();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink_seen = Arc::clone(&seen);
        bus.register(Arc::new(move |event: &LlmRequestEvent| {
            if let Ok(mut guard) = sink_seen.lock() {
                guard.push(event.call_id.clone());
            }
        }));
        let context = LlmCallContext::default();
        bus.emit(&LlmRequestEvent::start(
            "call-9",
            "qwen3",
            None,
            false,
            "llama.cpp",
            &context,
        ));
        let delivered = seen.lock().map_or(0, |guard| guard.len());
        assert_eq!(delivered, 1);
    }
}
