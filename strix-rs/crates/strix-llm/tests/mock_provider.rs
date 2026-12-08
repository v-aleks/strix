#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::missing_panics_doc, clippy::missing_errors_doc)]

//! The Rust client against the mock `llama-server`.
//!
//! This is where the phase-1 acceptance criteria are checked: every failure
//! mode the local provider exhibits has to be survivable.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use strix_config::{ProviderSettings, ToolCallIdMode};
use strix_llm::{
    preflight, tokenize, ChatMessage, ChatRequest, Client, ClientError, LlmCallContext,
    LlmRequestEvent,
};

fn settings(base: &str, extra_body: Value) -> ProviderSettings {
    ProviderSettings {
        api_base: format!("{base}/v1"),
        model: "mock-model".to_owned(),
        extra_body,
        // Tests must not wait minutes for a timeout.
        stream_first_event_timeout_secs: 1,
        stream_idle_timeout_secs: 1,
        stream_total_timeout_secs: 3,
        retry_base_delay_secs: 1,
        retry_max_delay_secs: 2,
        ..ProviderSettings::default()
    }
}

fn client(base: &str, extra_body: Value) -> Client {
    let settings = settings(base, extra_body);
    Client::new(settings).unwrap_or_else(|err| panic!("client cannot be built: {err}"))
}

fn request() -> ChatRequest {
    ChatRequest::new("mock-model", vec![ChatMessage::user("hello")])
}

#[tokio::test]
async fn health_probe_succeeds_against_the_mock() {
    let (base, _handle) = strix_mock_llm::serve_ephemeral("mock-model").await.unwrap();
    let client = client(&base, json!({}));
    client
        .health()
        .await
        .unwrap_or_else(|err| panic!("health probe failed: {err}"));
}

#[tokio::test]
async fn chat_completion_returns_the_tool_call() {
    let (base, _handle) = strix_mock_llm::serve_ephemeral("mock-model").await.unwrap();
    let client = client(&base, json!({}));

    let response = client
        .chat_completions(&request(), &LlmCallContext::default())
        .await
        .unwrap_or_else(|err| panic!("call failed: {err}"));

    assert_eq!(response.choices.len(), 1);
    assert_eq!(response.tool_calls().len(), 1);
    assert_eq!(response.tool_calls()[0].name(), "think");
    assert!(response.usage.billable_tokens() > 0);
}

#[tokio::test]
async fn a_transient_failure_is_retried_until_it_succeeds() {
    let (base, _handle) = strix_mock_llm::serve_ephemeral("mock-model").await.unwrap();
    let client = client(
        &base,
        json!({"mock_scenario": "transient_then_ok", "mock_fail_count": 1}),
    );

    let response = client
        .chat_completions(&request(), &LlmCallContext::default())
        .await
        .unwrap_or_else(|err| panic!("the call should have been retried: {err}"));
    assert_eq!(response.tool_calls().len(), 1);
}

#[tokio::test]
async fn a_client_error_is_not_retried() {
    let (base, _handle) = strix_mock_llm::serve_ephemeral("mock-model").await.unwrap();
    let client = client(&base, json!({"mock_scenario": "context_overflow"}));

    let error = client
        .chat_completions(&request(), &LlmCallContext::default())
        .await
        .expect_err("a context overflow must not look like a success");
    match error {
        ClientError::ContextOverflow { limit, message } => {
            assert_eq!(limit, Some(32_768));
            assert!(message.contains("context size"), "message was {message}");
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

#[tokio::test]
async fn a_stalled_stream_fails_on_the_first_event_timeout() {
    let (base, _handle) = strix_mock_llm::serve_ephemeral("mock-model").await.unwrap();
    let client = client(
        &base,
        json!({"mock_scenario": "slow_first_event", "mock_delay_ms": 5_000}),
    );

    let error = client
        .chat_completions_streamed(&request())
        .await
        .expect_err("a stalled stream must not succeed");
    assert!(
        matches!(error, ClientError::Stream(_)),
        "unexpected error: {error:?}"
    );
}

#[tokio::test]
async fn a_streamed_call_is_assembled_into_a_response() {
    let (base, _handle) = strix_mock_llm::serve_ephemeral("mock-model").await.unwrap();
    let client = client(&base, json!({}));

    let response = client
        .chat_completions_streamed(&request())
        .await
        .unwrap_or_else(|err| panic!("the stream failed: {err}"));
    assert_eq!(response.tool_calls().len(), 1);
    assert_eq!(response.tool_calls()[0].name(), "think");
    assert_eq!(
        response.choices[0].finish_reason.as_deref(),
        Some("tool_calls")
    );
}

#[tokio::test]
async fn every_call_is_recorded_in_the_request_log() {
    let (base, _handle) = strix_mock_llm::serve_ephemeral("mock-model").await.unwrap();
    let client = client(&base, json!({}));

    let events: Arc<Mutex<Vec<LlmRequestEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_events = Arc::clone(&events);
    client
        .events()
        .register(Arc::new(move |event: &LlmRequestEvent| {
            if let Ok(mut guard) = sink_events.lock() {
                guard.push(event.clone());
            }
        }));

    let context = LlmCallContext {
        agent_id: Some("agent-1".to_owned()),
        agent_name: Some("Root Agent".to_owned()),
        retry_attempt: 0,
    };
    client
        .chat_completions(&request(), &context)
        .await
        .unwrap_or_else(|err| panic!("call failed: {err}"));

    let recorded = events.lock().map(|guard| guard.clone()).unwrap_or_default();
    assert_eq!(recorded.len(), 1);
    let event = &recorded[0];
    assert_eq!(event.route, "local");
    assert_eq!(event.provider, "llama.cpp");
    assert_eq!(event.status_code, Some(200));
    assert_eq!(event.agent_id.as_deref(), Some("agent-1"));
    assert_eq!(event.agent_name.as_deref(), Some("Root Agent"));
    assert_eq!(event.finish_reason.as_deref(), Some("tool_calls"));
    assert!(event.duration_ms < 60_000);
}

#[tokio::test]
async fn a_retried_call_produces_one_event_per_attempt() {
    let (base, _handle) = strix_mock_llm::serve_ephemeral("mock-model").await.unwrap();
    let client = client(
        &base,
        json!({"mock_scenario": "transient_then_ok", "mock_fail_count": 1}),
    );

    let events: Arc<Mutex<Vec<LlmRequestEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_events = Arc::clone(&events);
    client
        .events()
        .register(Arc::new(move |event: &LlmRequestEvent| {
            if let Ok(mut guard) = sink_events.lock() {
                guard.push(event.clone());
            }
        }));

    client
        .chat_completions(&request(), &LlmCallContext::default())
        .await
        .unwrap_or_else(|err| panic!("call failed: {err}"));

    let recorded = events.lock().map(|guard| guard.clone()).unwrap_or_default();
    assert_eq!(recorded.len(), 2, "one event per attempt");
    assert_eq!(recorded[0].retry_attempt, 0);
    assert_eq!(recorded[1].retry_attempt, 1);
}

#[tokio::test]
async fn the_tokenizer_counts_the_tokens_of_a_text() {
    let (base, _handle) = strix_mock_llm::serve_ephemeral("mock-model").await.unwrap();
    let client = client(&base, json!({}));

    let count = client.count_tokens("hello world").await;
    assert!(count > 0, "the server tokenizer returned {count}");
}

#[tokio::test]
async fn the_tokenizer_falls_back_to_an_estimate() {
    // No server: the estimate must keep the budget check conservative.
    let client = client("http://127.0.0.1:1/v1", json!({}));
    let count = client.count_tokens(&"a".repeat(350)).await;
    assert!(count >= 100, "the estimate returned {count}");
}

#[tokio::test]
async fn preflight_reports_the_server_state() {
    let (base, _handle) = strix_mock_llm::serve_ephemeral("mock-model").await.unwrap();
    let client = client(&base, json!({}));

    let report = preflight::check(&client).await;

    assert!(report.healthy);
    assert!(report.model_available);
    assert_eq!(report.context_window, Some(32_768));
    assert!(report.is_ready());
}

#[tokio::test]
async fn preflight_reports_an_unreachable_server() {
    let client = client("http://127.0.0.1:1/v1", json!({}));
    let report = preflight::check(&client).await;

    assert!(!report.healthy);
    assert!(!report.is_ready());
    assert_ne!(report.warnings, [] as [String; 0]);
}

#[tokio::test]
async fn a_blank_tool_call_id_is_synthesized() {
    let (base, _handle) = strix_mock_llm::serve_ephemeral("mock-model").await.unwrap();
    let client = client(&base, json!({"mock_scenario": "tool_call_empty_id"}));

    let response = client
        .chat_completions(&request(), &LlmCallContext::default())
        .await
        .unwrap_or_else(|err| panic!("call failed: {err}"));

    let calls = response.tool_calls();
    assert_eq!(calls[0].id, "", "the server sent a blank id");
    let (cleaned, report) = strix_llm::sanitize_calls(
        calls,
        ToolCallIdMode::Synthesize,
        std::collections::HashSet::new(),
        8,
    );
    assert_eq!(report.rewritten_ids, 1);
    assert!(cleaned[0].id.starts_with("call_"));
}

#[tokio::test]
async fn duplicate_tool_call_ids_are_renumbered() {
    let (base, _handle) = strix_mock_llm::serve_ephemeral("mock-model").await.unwrap();
    let client = client(&base, json!({"mock_scenario": "tool_call_duplicate_ids"}));

    let response = client
        .chat_completions(&request(), &LlmCallContext::default())
        .await
        .unwrap_or_else(|err| panic!("call failed: {err}"));

    let calls = response.tool_calls();
    assert_eq!(calls.len(), 2);
    let (cleaned, report) = strix_llm::sanitize_calls(
        calls,
        ToolCallIdMode::Synthesize,
        std::collections::HashSet::new(),
        8,
    );
    assert_eq!(report.rewritten_ids, 1);
    assert_ne!(cleaned[0].id, cleaned[1].id);
}

#[tokio::test]
async fn truncated_arguments_are_repaired() {
    let (base, _handle) = strix_mock_llm::serve_ephemeral("mock-model").await.unwrap();
    let client = client(
        &base,
        json!({"mock_scenario": "tool_call_truncated_arguments"}),
    );

    let response = client
        .chat_completions(&request(), &LlmCallContext::default())
        .await
        .unwrap_or_else(|err| panic!("call failed: {err}"));

    let calls = response.tool_calls();
    assert!(serde_json::from_str::<Value>(calls[0].arguments()).is_err());
    let (cleaned, report) = strix_llm::sanitize_calls(
        calls,
        ToolCallIdMode::Synthesize,
        std::collections::HashSet::new(),
        8,
    );
    assert_eq!(report.repaired_arguments, 1);
    assert!(serde_json::from_str::<Value>(cleaned[0].arguments()).is_ok());
}

#[tokio::test]
async fn request_body_omits_cloud_provider_features() {
    let body = strix_llm::build_chat_request(
        "qwen3-coder-30b",
        &[ChatMessage::system("you are a pentester")],
        Some(&[json!({"type": "function", "function": {"name": "think"}})]),
        &json!({"top_p": 0.9}),
        false,
    );

    assert_eq!(body["model"], "qwen3-coder-30b");
    assert_eq!(body["parallel_tool_calls"], false);
    assert_eq!(body["tool_choice"], "auto");
    assert_eq!(body["top_p"], 0.9);

    // The features a local provider does not implement must not be sent.
    for absent in [
        "reasoning_effort",
        "prompt_cache_key",
        "cached_tokens",
        "provider",
        "api_key",
    ] {
        assert!(
            body.get(absent).is_none(),
            "{absent} must not be sent to a local provider"
        );
    }
}

#[tokio::test]
async fn the_tokenizer_endpoint_is_used_when_available() {
    let (base, _handle) = strix_mock_llm::serve_ephemeral("mock-model").await.unwrap();
    let http = reqwest::Client::new();
    let settings = ProviderSettings {
        api_base: format!("{base}/v1"),
        model: "mock-model".to_owned(),
        ..ProviderSettings::default()
    };
    let count = tokenize::count_tokens(
        &http,
        strix_llm::Provider::LlamaCpp,
        &settings,
        &settings.api_base,
        "hello world",
        Duration::from_secs(5),
    )
    .await
    .unwrap_or_else(|err| panic!("tokenizer failed: {err}"));
    assert!(count > 0);
}
