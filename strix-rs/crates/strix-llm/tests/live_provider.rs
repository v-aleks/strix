#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::missing_panics_doc, clippy::missing_errors_doc)]

//! Live smoke test against a running provider. Ignored by default.
//!
//! It reads the same environment variables as the engine, so the checked-in
//! `strix-rs/.env` can be loaded with:
//!
//! ```bash
//! set -a; . ./.env; set +a
//! cargo test -p strix-llm --test live_provider -- --ignored --nocapture
//! ```
//!
//! The test sends one short non-streaming and one short streaming request
//! (`max_tokens` is capped at 64 through `extra_body`) and verifies that the
//! provider is detected, that preflight reports readiness and that both calls
//! report token usage.

use serde_json::json;
use strix_config::Settings;
use strix_config::ToolChoiceMode;
use strix_llm::{preflight, ChatMessage, ChatRequest, Client, LlmCallContext};

#[tokio::test]
#[ignore = "requires a running local provider"]
async fn the_configured_provider_answers_and_reports_usage() {
    let Ok(mut settings) = Settings::from_env() else {
        eprintln!("skip: STRIX_LLM is not set");
        return;
    };
    settings.provider.extra_body = json!({"max_tokens": 64});
    settings.provider.stream_total_timeout_secs = 180;
    settings.provider.stream_first_event_timeout_secs = 60;
    settings.provider.stream_idle_timeout_secs = 60;

    let client = Client::connect(settings.provider.clone())
        .await
        .unwrap_or_else(|error| panic!("cannot connect to the provider: {error}"));
    eprintln!(
        "provider={:?} evidence={} base={}",
        client.provider(),
        client.evidence(),
        client.api_base()
    );

    let report = preflight::check(&client).await;
    eprintln!("preflight: {report:#?}");
    assert!(
        report.is_ready(),
        "the provider is not ready: {:?}",
        report.warnings
    );

    let request = ChatRequest {
        model: settings.provider.model.clone(),
        messages: vec![ChatMessage::user("Say hi in one word.")],
        tools: None,
        parallel_tool_calls: false,
        stream: false,
        max_tokens: None,
    };

    let response = client
        .chat_completions(&request, &LlmCallContext::default())
        .await
        .unwrap_or_else(|error| panic!("non-streaming call failed: {error}"));
    assert!(
        response.usage.total_tokens > 0,
        "the non-streaming call reported no usage"
    );

    let streamed = client
        .chat_completions_streamed(&request)
        .await
        .unwrap_or_else(|error| panic!("streaming call failed: {error}"));
    assert!(
        streamed.usage.total_tokens > 0,
        "the streaming call reported no usage"
    );
    eprintln!(
        "ok: context={:?} tokenizer={} non_stream_tokens={} stream_tokens={}",
        report.context_window,
        report.tokenizer_available,
        response.usage.total_tokens,
        streamed.usage.total_tokens
    );
}

#[tokio::test]
#[ignore = "requires a running local provider and LLM_TOOL_CHOICE=required"]
async fn the_configured_provider_returns_a_structured_tool_call() {
    let Ok(mut settings) = Settings::from_env() else {
        eprintln!("skip: STRIX_LLM is not set");
        return;
    };
    if settings.provider.tool_choice != ToolChoiceMode::Required {
        eprintln!("skip: LLM_TOOL_CHOICE is not required");
        return;
    }
    // A local reasoning model may spend several hundred tokens thinking
    // before it emits the call; keep room for both.
    let max_tokens = std::env::var("STRIX_LIVE_MAX_TOKENS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(1024);
    settings.provider.extra_body = json!({"max_tokens": max_tokens});
    settings.provider.stream_total_timeout_secs = 180;
    settings.provider.stream_first_event_timeout_secs = 60;
    settings.provider.stream_idle_timeout_secs = 60;

    let client = Client::connect(settings.provider.clone())
        .await
        .unwrap_or_else(|error| panic!("cannot connect to the provider: {error}"));

    let request = ChatRequest {
        model: settings.provider.model.clone(),
        messages: vec![ChatMessage::user("Record a thought about SQL injection.")],
        tools: Some(vec![json!({
            "type": "function",
            "function": {
                "name": "think",
                "description": "Record a thought.",
                "parameters": {
                    "type": "object",
                    "properties": {"thought": {"type": "string"}},
                    "required": ["thought"]
                }
            }
        })]),
        parallel_tool_calls: false,
        stream: false,
        max_tokens: None,
    };

    let response = client
        .chat_completions_streamed(&request)
        .await
        .unwrap_or_else(|error| panic!("streaming call failed: {error}"));
    assert!(
        !response.tool_calls().is_empty(),
        "the forced call produced no structured tool_calls; content={:?}",
        response
            .choices
            .first()
            .map(|choice| choice.message.content.clone())
    );
    eprintln!(
        "ok: calls={} usage={:?}",
        response.tool_calls().len(),
        response.usage
    );
}
