#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::missing_panics_doc, clippy::missing_errors_doc)]

//! The agent loop against the mock provider.
//!
//! These tests pin the four ways a run can end (plain answer, terminal tool,
//! turn limit, budget) and that tool failures stay model-visible instead of
//! breaking the run.

use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use strix_agent::{Agent, AgentConfig, AgentControl, AgentEvent, SessionStore, StopReason};
use strix_config::{ProviderKind, Settings};
use strix_llm::types::ToolCallFunction;
use strix_llm::{ChatMessage, Client, ToolCall};
use strix_mock_llm::serve_ephemeral;

fn settings(base: &str, extra_body: Value) -> Settings {
    let mut settings = Settings::default();
    settings.provider.kind = ProviderKind::LlamaCpp;
    settings.provider.api_base = format!("{base}/v1");
    settings.provider.api_base_explicit = true;
    settings.provider.model = String::from("mock-model");
    settings.provider.extra_body = extra_body;
    settings.provider.stream_first_event_timeout_secs = 1;
    settings.provider.stream_idle_timeout_secs = 1;
    settings.provider.stream_total_timeout_secs = 3;
    settings.provider.retry_base_delay_secs = 1;
    settings.provider.retry_max_delay_secs = 1;
    settings.budget.max_turns = 10;
    settings
}

fn agent(base: &str, scenario: &str) -> Agent {
    let settings = settings(base, json!({"mock_scenario": scenario}));
    let client = Client::new(settings.provider.clone()).expect("a client");
    let config = AgentConfig::from_settings(&settings).with_max_turns(10);
    Agent::new(client, settings, config)
}

type Seen = Arc<Mutex<Vec<AgentEvent>>>;

fn sink(seen: &Seen) -> impl Fn(&AgentEvent) + Send + Sync {
    let seen = Arc::clone(seen);
    move |event: &AgentEvent| {
        if let Ok(mut guard) = seen.lock() {
            guard.push(event.clone());
        }
    }
}

#[tokio::test]
async fn a_tool_call_then_plain_text_completes_the_run() {
    let (base, _handle) = serve_ephemeral("mock-model").await.unwrap();
    let mut agent = agent(&base, "tool_then_text");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let emit = sink(&seen);

    let outcome = agent.run(ChatMessage::user("plan the scan"), &emit).await;

    assert_eq!(outcome.stop, StopReason::Completed);
    assert_eq!(outcome.turns, 2);
    assert!(outcome.budget_used > 0);
    assert!(outcome
        .final_text
        .as_deref()
        .unwrap_or_default()
        .contains("No tool call needed"));

    let events = seen.lock().expect("events").clone();
    assert!(events
        .iter()
        .any(|event| matches!(event, AgentEvent::ToolCall { name, .. } if name == "think")));
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::ToolResult { name, success: true, .. } if name == "think"
    )));

    // The conversation must contain the assistant call and its tool result.
    let messages = agent.messages();
    assert!(messages.iter().any(|message| message.role == "tool"));
}

#[tokio::test]
async fn finish_scan_ends_the_run_with_its_result() {
    let (base, _handle) = serve_ephemeral("mock-model").await.unwrap();
    let mut agent = agent(&base, "finish_scan");

    let seen = Arc::new(Mutex::new(Vec::new()));
    let emit = sink(&seen);
    let outcome = agent.run(ChatMessage::user("finish now"), &emit).await;

    assert_eq!(outcome.stop, StopReason::ScanFinished);
    assert_eq!(outcome.turns, 1);
    assert!(outcome
        .final_text
        .as_deref()
        .unwrap_or_default()
        .contains("scan_completed"));
}

#[tokio::test]
async fn an_unbounded_tool_loop_stops_at_the_turn_limit() {
    let (base, _handle) = serve_ephemeral("mock-model").await.unwrap();
    let settings = settings(&base, json!({"mock_scenario": "tool_call_ok"}));
    let client = Client::new(settings.provider.clone()).unwrap();
    let config = AgentConfig::from_settings(&settings).with_max_turns(3);
    let mut agent = Agent::new(client, settings, config);

    let seen = Arc::new(Mutex::new(Vec::new()));
    let emit = sink(&seen);
    let outcome = agent.run(ChatMessage::user("loop"), &emit).await;
    assert_eq!(outcome.stop, StopReason::MaxTurns);
    assert_eq!(outcome.turns, 3);
}

#[tokio::test]
async fn a_tiny_budget_stops_before_the_next_turn() {
    let (base, _handle) = serve_ephemeral("mock-model").await.unwrap();
    let settings = settings(&base, json!({"mock_scenario": "tool_then_text"}));
    let client = Client::new(settings.provider.clone()).unwrap();
    let config = AgentConfig::from_settings(&settings)
        .with_max_turns(10)
        .with_budget(Some(1));
    let mut agent = Agent::new(client, settings, config);

    let seen = Arc::new(Mutex::new(Vec::new()));
    let emit = sink(&seen);
    let outcome = agent.run(ChatMessage::user("run"), &emit).await;
    assert_eq!(outcome.stop, StopReason::BudgetExhausted);
    assert_eq!(outcome.turns, 1);
}

#[tokio::test]
async fn an_unknown_tool_is_a_model_visible_error_and_the_run_continues() {
    let (base, _handle) = serve_ephemeral("mock-model").await.unwrap();
    let settings = settings(&base, json!({"mock_scenario": "unknown_tool"}));
    let client = Client::new(settings.provider.clone()).unwrap();
    let config = AgentConfig::from_settings(&settings).with_max_turns(2);
    let mut agent = Agent::new(client, settings, config);

    let seen = Arc::new(Mutex::new(Vec::new()));
    let emit = sink(&seen);
    let outcome = agent.run(ChatMessage::user("call it"), &emit).await;
    assert_eq!(outcome.stop, StopReason::MaxTurns);
    let tool_messages: Vec<_> = agent
        .messages()
        .iter()
        .filter(|message| message.role == "tool")
        .collect();
    assert_eq!(tool_messages.len(), 2);
    assert!(tool_messages[0]
        .content
        .as_str()
        .unwrap_or_default()
        .contains("Unknown tool"));
}

#[tokio::test]
async fn truncated_arguments_are_reported_instead_of_executed() {
    let (base, _handle) = serve_ephemeral("mock-model").await.unwrap();
    let settings = settings(
        &base,
        json!({"mock_scenario": "tool_call_truncated_arguments"}),
    );
    let client = Client::new(settings.provider.clone()).unwrap();
    let config = AgentConfig::from_settings(&settings).with_max_turns(1);
    let mut agent = Agent::new(client, settings, config);

    let seen = Arc::new(Mutex::new(Vec::new()));
    let emit = sink(&seen);
    let outcome = agent.run(ChatMessage::user("call it"), &emit).await;
    assert_eq!(outcome.stop, StopReason::MaxTurns);
    let tool_message = agent
        .messages()
        .iter()
        .find(|message| message.role == "tool")
        .expect("a tool result");
    assert!(
        tool_message
            .content
            .as_str()
            .unwrap_or_default()
            .contains("was not executed"),
        "tool content was {:?}",
        tool_message.content
    );
}

#[tokio::test]
async fn the_default_system_prompt_is_the_first_message() {
    let (base, _handle) = serve_ephemeral("mock-model").await.unwrap();
    let mut agent = agent(&base, "tool_then_text");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let emit = sink(&seen);
    agent.run(ChatMessage::user("hello"), &emit).await;
    assert_eq!(agent.messages()[0].role, "system");
    assert!(agent.messages()[0]
        .content
        .as_str()
        .unwrap_or_default()
        .contains("Strix"));
}

#[tokio::test]
async fn a_short_timeout_reports_a_provider_error() {
    let settings = settings("http://127.0.0.1:1", json!({}));
    let client = Client::new(settings.provider.clone()).unwrap();
    let config = AgentConfig::from_settings(&settings)
        .with_max_turns(1)
        .with_budget(None);
    let mut agent = Agent::new(client, settings, config);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let emit = sink(&seen);
    let outcome = agent.run(ChatMessage::user("hello"), &emit).await;
    assert_eq!(outcome.stop, StopReason::ProviderError);
    assert!(outcome.error.is_some());
}

#[tokio::test]
async fn an_empty_answer_is_not_reported_as_completion() {
    let (base, _handle) = serve_ephemeral("mock-model").await.unwrap();
    let mut agent = agent(&base, "empty_response");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let emit = sink(&seen);
    let outcome = agent.run(ChatMessage::user("hello"), &emit).await;
    assert_eq!(outcome.stop, StopReason::EmptyResponse);
    assert!(outcome.error.is_some());
}

fn long_conversation() -> Vec<ChatMessage> {
    let mut messages = vec![ChatMessage::system("you are strix")];
    for index in 0..16 {
        let id = format!("call_hist_{index}");
        messages.push(ChatMessage::user(format!(
            "step {index}: {}",
            "investigate the target ".repeat(20)
        )));
        messages.push(ChatMessage {
            role: "assistant".to_owned(),
            content: Value::String(String::new()),
            tool_calls: Some(vec![ToolCall {
                id: id.clone(),
                function: ToolCallFunction {
                    name: "think".to_owned(),
                    arguments: "{\"thought\":\"plan\"}".to_owned(),
                },
            }]),
            tool_call_id: None,
            name: None,
        });
        messages.push(ChatMessage::tool_result(
            &id,
            "think",
            format!("{{\"note\":\"{}\"}}", "observed ".repeat(20)),
        ));
    }
    messages
}

#[tokio::test]
async fn a_session_persists_the_conversation() {
    let (base, _handle) = serve_ephemeral("mock-model").await.unwrap();
    let path = std::env::temp_dir().join(format!("strix-agent-session-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let store = SessionStore::open(&path).expect("a store");
    let session_id = store.create_session("mock-model").expect("a session");

    let settings = settings(&base, json!({"mock_scenario": "tool_then_text"}));
    let client = Client::new(settings.provider.clone()).unwrap();
    let config = AgentConfig::from_settings(&settings).with_max_turns(3);
    let mut agent = Agent::new(client, settings, config).with_session(store, session_id.clone());

    let seen = Arc::new(Mutex::new(Vec::new()));
    let emit = sink(&seen);
    let outcome = agent.run(ChatMessage::user("persist this"), &emit).await;
    assert_eq!(outcome.stop, StopReason::Completed);
    drop(agent);

    let store = SessionStore::open(&path).expect("reopen");
    let loaded = store.load(&session_id).expect("load");
    assert_eq!(loaded[0].role, "system");
    assert!(loaded.iter().any(|message| message.role == "tool"));
    let sessions = store.list_sessions().expect("list");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].messages, loaded.len());
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn an_oversized_conversation_is_compacted_before_the_call() {
    let (base, _handle) = serve_ephemeral("mock-model").await.unwrap();
    let mut settings = settings(&base, json!({"mock_scenario": "text_only"}));
    settings.context.keep_tokens = 80;
    settings.context.compact_buffer_tokens = 100;
    settings.context.auto_compact = true;
    settings.provider.profile_override = Some(json!({
        "family": "test",
        "max_output_tokens": 32
    }));

    let client = Client::new(settings.provider.clone()).unwrap();
    let config = AgentConfig::from_settings(&settings)
        .with_max_turns(1)
        .with_context_tokens(1_500);
    let mut agent = Agent::new(client, settings, config).with_messages(long_conversation());

    let seen = Arc::new(Mutex::new(Vec::new()));
    let emit = sink(&seen);
    let outcome = agent.run(ChatMessage::user("continue"), &emit).await;
    assert_eq!(outcome.stop, StopReason::Completed);

    let events = seen.lock().expect("events").clone();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, AgentEvent::Compacted { .. })),
        "compaction must fire: {events:?}"
    );
    assert_eq!(agent.messages()[0].role, "system");
    let checkpoint = agent.messages()[1].content.as_str().unwrap_or_default();
    assert!(checkpoint.starts_with("<conversation-checkpoint>"));
    assert!(checkpoint.len() > 20);
}

#[tokio::test]
async fn a_context_overflow_forces_compaction_and_a_retry() {
    let (base, _handle) = serve_ephemeral("mock-model").await.unwrap();
    let mut settings = settings(&base, json!({"mock_scenario": "overflow_then_ok"}));
    settings.context.keep_tokens = 80;
    settings.context.compact_buffer_tokens = 100;
    settings.context.auto_compact = false;
    settings.provider.profile_override = Some(json!({
        "family": "test",
        "max_output_tokens": 32
    }));

    let client = Client::new(settings.provider.clone()).unwrap();
    let config = AgentConfig::from_settings(&settings)
        .with_max_turns(1)
        .with_context_tokens(1_500);
    let mut agent = Agent::new(client, settings, config).with_messages(long_conversation());

    let seen = Arc::new(Mutex::new(Vec::new()));
    let emit = sink(&seen);
    let outcome = agent.run(ChatMessage::user("continue"), &emit).await;
    assert_eq!(outcome.stop, StopReason::Completed, "{:?}", outcome.error);
    let events = seen.lock().expect("events").clone();
    assert!(events
        .iter()
        .any(|event| matches!(event, AgentEvent::Compacted { .. })));
    assert_eq!(agent.messages()[0].role, "system");
    assert!(agent.messages()[1]
        .content
        .as_str()
        .unwrap_or_default()
        .starts_with("<conversation-checkpoint>"));
}

#[tokio::test]
async fn a_paused_run_resumes_and_finishes() {
    let (base, _handle) = serve_ephemeral("mock-model").await.unwrap();
    let mut agent = agent(&base, "tool_then_text");
    let (control, handle) = AgentControl::pair();
    agent = agent.with_control(control);
    handle.pause();
    let resume = async move {
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        handle.resume();
    };
    let seen = Arc::new(Mutex::new(Vec::new()));
    let emit = sink(&seen);
    let (outcome, ()) = tokio::join!(agent.run(ChatMessage::user("pause me"), &emit), resume);
    assert_eq!(outcome.stop, StopReason::Completed);
    assert_eq!(outcome.turns, 2);
}

#[tokio::test]
async fn a_steering_message_enters_the_conversation() {
    let (base, _handle) = serve_ephemeral("mock-model").await.unwrap();
    let mut agent = agent(&base, "tool_then_text");
    let (control, handle) = AgentControl::pair();
    agent = agent.with_control(control);
    handle.steer("also check /admin");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let emit = sink(&seen);
    let outcome = agent.run(ChatMessage::user("plan the scan"), &emit).await;
    assert_eq!(outcome.stop, StopReason::Completed);
    let messages = agent.messages();
    assert!(messages.iter().any(|message| {
        message.role == "user" && message.content.as_str() == Some("also check /admin")
    }));
    assert!(seen.lock().expect("events").iter().any(|event| matches!(
        event,
        AgentEvent::Steered { text } if text == "also check /admin"
    )));
}

#[tokio::test]
async fn a_stop_request_cancels_before_the_first_turn() {
    let (base, _handle) = serve_ephemeral("mock-model").await.unwrap();
    let mut agent = agent(&base, "tool_then_text");
    let (control, handle) = AgentControl::pair();
    agent = agent.with_control(control);
    handle.stop();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let emit = sink(&seen);
    let outcome = agent.run(ChatMessage::user("stop me"), &emit).await;
    assert_eq!(outcome.stop, StopReason::Cancelled);
    assert_eq!(outcome.turns, 0);
}

#[tokio::test]
async fn a_stalled_stream_is_reported_as_a_provider_error() {
    let (base, _handle) = serve_ephemeral("mock-model").await.unwrap();
    let mut agent = agent(&base, "stall_after_first_chunk");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let emit = sink(&seen);
    let outcome = agent.run(ChatMessage::user("stall"), &emit).await;
    assert_eq!(outcome.stop, StopReason::ProviderError);
    assert!(outcome.error.is_some());
}
