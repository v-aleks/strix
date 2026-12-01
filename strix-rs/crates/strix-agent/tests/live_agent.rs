#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::missing_panics_doc, clippy::missing_errors_doc)]

//! Live agent loop against the configured provider. Ignored by default.
//!
//! Run with the env file loaded:
//!
//! ```bash
//! cd strix-rs
//! set -a; . ./.env; set +a
//! cargo test -p strix-agent --test live_agent -- --ignored --nocapture
//! ```
//!
//! The test does not demand a particular model behaviour (a local fine-tune may
//! loop or answer in text); it reports what happened and fails only when the
//! transport itself fails.

use std::sync::{Arc, Mutex};

use serde_json::json;
use strix_agent::{Agent, AgentConfig, AgentEvent, StopReason};
use strix_config::Settings;
use strix_llm::{preflight, ChatMessage, Client};

#[tokio::test]
#[ignore = "requires a running local provider"]
async fn the_configured_provider_can_drive_the_agent_loop() {
    let Ok(mut settings) = Settings::from_env() else {
        eprintln!("skip: STRIX_LLM is not set");
        return;
    };
    // Keep the evaluation cheap and bounded; `STRIX_LIVE_MAX_TOKENS` allows a
    // longer reasoning budget without editing the test.
    let max_tokens = std::env::var("STRIX_LIVE_MAX_TOKENS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(1024);
    settings.provider.extra_body = json!({"max_tokens": max_tokens});
    settings.provider.stream_first_event_timeout_secs = 60;
    settings.provider.stream_idle_timeout_secs = 60;
    settings.provider.stream_total_timeout_secs = 180;

    let client = Client::connect(settings.provider.clone())
        .await
        .unwrap_or_else(|error| panic!("cannot connect to the provider: {error}"));
    let report = preflight::check(&client).await;
    assert!(
        report.is_ready(),
        "preflight warnings: {:?}",
        report.warnings
    );

    let config = AgentConfig::from_settings(&settings).with_max_turns(3);
    let mut agent = Agent::new(client, settings, config);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink_seen = Arc::clone(&seen);
    let emit = move |event: &AgentEvent| {
        if let Ok(mut guard) = sink_seen.lock() {
            guard.push(event.clone());
        }
    };

    let outcome = agent
        .run(
            ChatMessage::user(
                "Record one thought about testing example.com, then finish the scan with a \
                 short four-section report.",
            ),
            &emit,
        )
        .await;

    let events = seen.lock().map(|guard| guard.clone()).unwrap_or_default();
    let tool_calls: Vec<String> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ToolCall { name, .. } => Some(name.clone()),
            _ => None,
        })
        .collect();
    let tool_errors = events
        .iter()
        .filter(|event| matches!(event, AgentEvent::ToolResult { success: false, .. }))
        .count();

    eprintln!(
        "stop={} turns={} budget_used={} tool_calls={tool_calls:?} tool_errors={tool_errors} \
         error={:?}",
        outcome.stop.as_str(),
        outcome.turns,
        outcome.budget_used,
        outcome.error
    );
    for event in &events {
        if let AgentEvent::AssistantText(text) = event {
            eprintln!("assistant: {text}");
        }
    }
    eprintln!("final_text={:?}", outcome.final_text);
    eprintln!("messages={:#?}", agent.messages());

    assert_ne!(
        outcome.stop,
        StopReason::ProviderError,
        "the provider call failed: {:?}",
        outcome.error
    );
    if outcome.stop == StopReason::EmptyResponse {
        eprintln!(
            "note: the model spent its output budget before emitting an answer; increase \
             max_tokens or use a tool-capable model"
        );
    }
}
