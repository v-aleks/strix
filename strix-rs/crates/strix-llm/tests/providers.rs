#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::missing_panics_doc, clippy::missing_errors_doc)]

//! Provider detection and the protocol differences between llama.cpp and vLLM.
//!
//! The same scenario matrix runs against both mock server kinds; the tests here
//! pin the differences the transport must hide from the rest of the engine:
//! the probe surface, the tokenizer shape, streamed usage, the reasoning
//! channel and the wording of a context overflow.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use strix_config::{ProviderKind, ProviderSettings};
use strix_llm::{preflight, ChatMessage, ChatRequest, Client, ClientError, LlmCallContext};
use strix_mock_llm::{serve_ephemeral_with_state, MockState, ServerKind};

fn settings(base: &str, kind: ProviderKind, extra_body: Value) -> ProviderSettings {
    ProviderSettings {
        kind,
        api_base: format!("{base}/v1"),
        api_base_explicit: true,
        model: "mock-model".to_owned(),
        extra_body,
        // Tests must not wait minutes for a timeout.
        stream_first_event_timeout_secs: 1,
        stream_idle_timeout_secs: 1,
        stream_total_timeout_secs: 3,
        retry_base_delay_secs: 1,
        retry_max_delay_secs: 1,
        ..ProviderSettings::default()
    }
}

async fn connect(base: &str, kind: ProviderKind, extra_body: Value) -> Client {
    Client::connect(settings(base, kind, extra_body))
        .await
        .unwrap_or_else(|error| panic!("the mock provider must be detected: {error}"))
}

fn request() -> ChatRequest {
    ChatRequest::new("mock-model", vec![ChatMessage::user("hello")])
}

fn chat_bodies(requests: &[Value]) -> Vec<Value> {
    requests
        .iter()
        .filter_map(|entry| entry.get("body").cloned())
        .collect()
}

async fn start(kind: ServerKind) -> (String, tokio::task::JoinHandle<()>, Arc<MockState>) {
    serve_ephemeral_with_state("mock-model", kind)
        .await
        .unwrap_or_else(|error| panic!("the mock cannot start: {error}"))
}

#[tokio::test]
async fn auto_detection_finds_llama_cpp_by_props() {
    let (base, _handle, _log) = start(ServerKind::LlamaCpp).await;
    let client = connect(&base, ProviderKind::Auto, json!({})).await;
    assert_eq!(client.provider().kind(), ProviderKind::LlamaCpp);
    assert!(client.evidence().contains("/props"));
}

#[tokio::test]
async fn auto_detection_finds_vllm_by_version() {
    let (base, _handle, _log) = start(ServerKind::Vllm).await;
    let client = connect(&base, ProviderKind::Auto, json!({})).await;
    assert_eq!(client.provider().kind(), ProviderKind::Vllm);
    assert!(client.evidence().contains("/version"));
}

#[tokio::test]
async fn an_explicit_kind_does_not_fall_back_to_the_other_provider() {
    let (base, _handle, _log) = start(ServerKind::LlamaCpp).await;
    let result = Client::connect(settings(&base, ProviderKind::Vllm, json!({}))).await;
    assert!(result.is_err(), "llama.cpp must not pass a vLLM probe");
}

#[tokio::test]
async fn the_vllm_tokenizer_is_asked_with_prompt() {
    let (base, _handle, log) = start(ServerKind::Vllm).await;
    let client = connect(&base, ProviderKind::Vllm, json!({})).await;
    assert!(client.count_tokens("hello world").await > 0);

    let requests = log.recorded_requests().await;
    let tokenize = requests
        .iter()
        .find(|entry| entry.get("field").is_some())
        .expect("the tokenizer must have been called");
    assert_eq!(tokenize["field"], "prompt");
}

#[tokio::test]
async fn the_llama_cpp_tokenizer_is_asked_with_content() {
    let (base, _handle, log) = start(ServerKind::LlamaCpp).await;
    let client = connect(&base, ProviderKind::LlamaCpp, json!({})).await;
    assert!(client.count_tokens("hello world").await > 0);

    let requests = log.recorded_requests().await;
    let tokenize = requests
        .iter()
        .find(|entry| entry.get("field").is_some())
        .expect("the tokenizer must have been called");
    assert_eq!(tokenize["field"], "content");
}

#[tokio::test]
async fn a_vllm_stream_requests_usage_explicitly() {
    let (base, _handle, log) = start(ServerKind::Vllm).await;
    let client = connect(&base, ProviderKind::Vllm, json!({})).await;

    let response = client
        .chat_completions_streamed(&request())
        .await
        .unwrap_or_else(|error| panic!("the stream failed: {error}"));
    assert!(response.usage.total_tokens > 0);

    let requests = log.recorded_requests().await;
    let body = chat_bodies(&requests)
        .into_iter()
        .find(|body| body.get("stream") == Some(&Value::Bool(true)))
        .expect("the streamed request must be recorded");
    assert_eq!(body["stream_options"]["include_usage"], true);
}

#[tokio::test]
async fn a_llama_cpp_stream_also_requests_usage() {
    let (base, _handle, log) = start(ServerKind::LlamaCpp).await;
    let client = connect(&base, ProviderKind::LlamaCpp, json!({})).await;

    let response = client
        .chat_completions_streamed(&request())
        .await
        .unwrap_or_else(|error| panic!("the stream failed: {error}"));
    assert!(response.usage.total_tokens > 0);

    let requests = log.recorded_requests().await;
    let body = chat_bodies(&requests)
        .into_iter()
        .find(|body| body.get("stream") == Some(&Value::Bool(true)))
        .expect("the streamed request must be recorded");
    // A studio UI in front of llama.cpp only reports streamed usage when the
    // OpenAI `stream_options` field asks for it, and the stock server ignores
    // the field, so the client always sends it.
    assert_eq!(body["stream_options"]["include_usage"], true);
}

#[tokio::test]
async fn a_studio_ui_is_detected_as_llama_cpp_without_a_health_route() {
    let (base, _handle, _log) = start(ServerKind::Unsloth).await;
    let client = connect(&base, ProviderKind::Auto, json!({})).await;
    assert_eq!(client.provider().kind(), ProviderKind::LlamaCpp);

    let report = preflight::check(&client).await;
    assert!(report.healthy, "a studio probe is a liveness signal");
    assert!(report.model_available);
    assert_eq!(report.context_window, Some(32_768));
    assert_eq!(report.context_window_source.as_deref(), Some("server"));
    assert!(report.tokenizer_available);
    assert!(report.is_ready());
}

#[tokio::test]
async fn a_studio_tokenizer_is_reached_at_the_server_root() {
    let (base, _handle, log) = start(ServerKind::Unsloth).await;
    let client = connect(&base, ProviderKind::LlamaCpp, json!({})).await;

    // 11 characters at the mock's 4-chars-per-token ratio is 3 tokens; the
    // character fallback would give a different number, so this proves the
    // root `/tokenize` endpoint was used instead of the `405` under `/v1`.
    assert_eq!(client.count_tokens("hello world").await, 3);

    let requests = log.recorded_requests().await;
    let tokenize = requests
        .iter()
        .find(|entry| entry.get("field").is_some())
        .expect("the tokenizer must have been called");
    assert_eq!(tokenize["field"], "content");
}

#[tokio::test]
async fn a_studio_stream_reports_usage_when_requested() {
    let (base, _handle, _log) = start(ServerKind::Unsloth).await;
    let client = connect(&base, ProviderKind::LlamaCpp, json!({})).await;

    let response = client
        .chat_completions_streamed(&request())
        .await
        .unwrap_or_else(|error| panic!("the stream failed: {error}"));
    assert!(response.usage.total_tokens > 0);
    assert_eq!(response.tool_calls().len(), 1);
}

#[tokio::test]
async fn a_vllm_reasoning_delta_is_captured_apart_from_the_content() {
    let (base, _handle, _log) = start(ServerKind::Vllm).await;
    let client = connect(
        &base,
        ProviderKind::Vllm,
        json!({"mock_scenario": "reasoning_then_tool_call"}),
    )
    .await;

    let response = client
        .chat_completions_streamed(&request())
        .await
        .unwrap_or_else(|error| panic!("the stream failed: {error}"));
    assert_eq!(
        response.reasoning(),
        Some("The target needs a plain probe first.")
    );
    assert_eq!(response.tool_calls().len(), 1);
    assert_eq!(
        response.choices[0].message.content,
        Value::String(String::new())
    );
}

#[tokio::test]
async fn a_vllm_context_overflow_becomes_a_typed_error() {
    let (base, _handle, _log) = start(ServerKind::Vllm).await;
    let client = connect(
        &base,
        ProviderKind::Vllm,
        json!({"mock_scenario": "context_overflow"}),
    )
    .await;

    let error = client
        .chat_completions(&request(), &LlmCallContext::default())
        .await
        .expect_err("the mock must overflow");
    match error {
        ClientError::ContextOverflow { limit, .. } => assert_eq!(limit, Some(32_768)),
        other => panic!("expected a context overflow, got {other:?}"),
    }
    assert!(!error.is_retryable());
}

#[tokio::test]
async fn a_llama_cpp_context_overflow_becomes_a_typed_error() {
    let (base, _handle, _log) = start(ServerKind::LlamaCpp).await;
    let client = connect(
        &base,
        ProviderKind::LlamaCpp,
        json!({"mock_scenario": "context_overflow"}),
    )
    .await;

    let error = client
        .chat_completions(&request(), &LlmCallContext::default())
        .await
        .expect_err("the mock must overflow");
    match error {
        ClientError::ContextOverflow { limit, .. } => assert_eq!(limit, Some(32_768)),
        other => panic!("expected a context overflow, got {other:?}"),
    }
}

#[tokio::test]
async fn the_request_log_names_the_real_provider() {
    for (kind, expected) in [
        (ServerKind::LlamaCpp, "llama.cpp"),
        (ServerKind::Vllm, "vLLM"),
    ] {
        let (base, _handle, _log) = start(kind).await;
        let client = connect(&base, provider_kind(kind), json!({})).await;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink_seen = Arc::clone(&seen);
        client
            .events()
            .register(Arc::new(move |event: &strix_llm::LlmRequestEvent| {
                if let Ok(mut guard) = sink_seen.lock() {
                    guard.push(event.provider.clone());
                }
            }));

        client
            .chat_completions(&request(), &LlmCallContext::default())
            .await
            .unwrap_or_else(|error| panic!("the call failed: {error}"));

        let providers = seen.lock().map(|guard| guard.clone()).unwrap_or_default();
        assert_eq!(providers, vec![expected.to_owned()]);
    }
}

#[tokio::test]
async fn preflight_reads_the_vllm_context_window_from_models() {
    let (base, _handle, _log) = start(ServerKind::Vllm).await;
    let client = connect(&base, ProviderKind::Vllm, json!({})).await;

    let report = preflight::check(&client).await;
    assert_eq!(report.provider, ProviderKind::Vllm);
    assert!(report.healthy);
    assert!(report.model_available);
    assert_eq!(report.context_window, Some(32_768));
    assert_eq!(report.context_window_source.as_deref(), Some("server"));
    assert!(report.tokenizer_available);
    assert!(report.is_ready());
}

#[tokio::test]
async fn preflight_reads_the_llama_cpp_context_window_from_props() {
    let (base, _handle, _log) = start(ServerKind::LlamaCpp).await;
    let client = connect(&base, ProviderKind::LlamaCpp, json!({})).await;

    let report = preflight::check(&client).await;
    assert_eq!(report.provider, ProviderKind::LlamaCpp);
    assert_eq!(report.context_window, Some(32_768));
    assert_eq!(report.context_window_source.as_deref(), Some("server"));
    assert!(report.tokenizer_available);
    assert!(report.is_ready());
}

#[tokio::test]
async fn a_llama_cpp_request_body_stays_unchanged() {
    let (base, _handle, log) = start(ServerKind::LlamaCpp).await;
    let client = connect(&base, ProviderKind::LlamaCpp, json!({"top_p": 0.9})).await;

    client
        .chat_completions(&request(), &LlmCallContext::default())
        .await
        .unwrap_or_else(|error| panic!("the call failed: {error}"));

    let requests = log.recorded_requests().await;
    let body = chat_bodies(&requests)
        .into_iter()
        .next()
        .expect("the request must be recorded");
    for absent in [
        "stream_options",
        "reasoning_effort",
        "prompt_cache_key",
        "provider",
        "api_key",
    ] {
        assert!(
            body.get(absent).is_none(),
            "{absent} must not reach a local provider"
        );
    }
    assert_eq!(body["top_p"], 0.9);
}

#[tokio::test]
async fn an_unreachable_base_reports_every_candidate() {
    let Err(error) = Client::connect(ProviderSettings {
        kind: ProviderKind::Auto,
        api_base: "http://127.0.0.1:1/v1".to_owned(),
        api_base_explicit: true,
        model: "mock-model".to_owned(),
        preflight_timeout_secs: 1,
        ..ProviderSettings::default()
    })
    .await
    else {
        panic!("nothing answers on that port");
    };
    let message = error.to_string();
    assert!(message.contains("http://127.0.0.1:1/v1"), "{message}");
}

#[tokio::test]
async fn the_streamed_call_keeps_working_with_a_short_idle_bound() {
    // The existing matrix already covers the failure modes; this guards the
    // provider plumbing that changed in this phase.
    let (base, _handle, _log) = start(ServerKind::Vllm).await;
    let client = connect(&base, ProviderKind::Vllm, json!({})).await;
    let outcome = tokio::time::timeout(
        Duration::from_secs(5),
        client.chat_completions_streamed(&request()),
    )
    .await
    .expect("the stream must not hang")
    .expect("the stream must assemble");
    assert_eq!(outcome.tool_calls()[0].name(), "think");
}

fn provider_kind(kind: ServerKind) -> ProviderKind {
    match kind {
        ServerKind::LlamaCpp | ServerKind::Unsloth => ProviderKind::LlamaCpp,
        ServerKind::Vllm => ProviderKind::Vllm,
    }
}
