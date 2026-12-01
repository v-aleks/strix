#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::missing_panics_doc, clippy::missing_errors_doc)]

//! Integration tests over the mock `llama-server`.
//!
//! These tests pin the behaviour of the mock itself, so the Rust LLM client
//! can be developed against a stable, documented target. Every failure mode
//! the Rust client must survive has a scenario here.

use std::time::Duration;

use serde_json::{json, Value};
use strix_mock_llm::{serve_ephemeral, serve_ephemeral_kind, Scenario, ServerKind};

async fn post(base: &str, body: Value) -> reqwest::Response {
    reqwest::Client::new()
        .post(format!("{base}/v1/chat/completions"))
        .json(&body)
        .send()
        .await
        .unwrap_or_else(|err| panic!("request failed: {err}"))
}

#[tokio::test]
async fn health_and_models_are_served() {
    let (base, _handle) = serve_ephemeral("mock-model").await.unwrap();
    let client = reqwest::Client::new();

    let health = client.get(format!("{base}/health")).send().await.unwrap();
    assert_eq!(health.status(), 200);

    let models = client
        .get(format!("{base}/v1/models"))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(models["data"][0]["id"], "mock-model");

    let props = client
        .get(format!("{base}/props"))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(props["n_ctx"], 32_768);
}

#[tokio::test]
async fn non_streaming_tool_call_is_well_formed() {
    let (base, _handle) = serve_ephemeral("mock-model").await.unwrap();
    let response = post(
        &base,
        json!({
            "model": "mock-model",
            "messages": [{"role": "user", "content": "hello"}],
            "stream": false,
        }),
    )
    .await;
    assert_eq!(response.status(), 200);
    let body = response.json::<Value>().await.unwrap();
    assert_eq!(body["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(
        body["choices"][0]["message"]["tool_calls"][0]["id"],
        "call_ok"
    );
}

#[tokio::test]
async fn streaming_emits_sse_and_done_marker() {
    let (base, _handle) = serve_ephemeral("mock-model").await.unwrap();
    let response = post(
        &base,
        json!({
            "model": "mock-model",
            "messages": [{"role": "user", "content": "hello"}],
            "stream": true,
        }),
    )
    .await;
    assert_eq!(response.status(), 200);
    let text = response.text().await.unwrap();
    assert!(text.starts_with("data: "));
    assert!(text.contains("data: [DONE]"));
    assert!(text.contains("\"tool_calls\""));
}

#[tokio::test]
async fn empty_tool_call_id_is_served() {
    let (base, _handle) = serve_ephemeral("mock-model").await.unwrap();
    let response = post(
        &base,
        json!({
            "model": "mock-model",
            "messages": [],
            "mock_scenario": "tool_call_empty_id",
        }),
    )
    .await;
    let body = response.json::<Value>().await.unwrap();
    assert_eq!(body["choices"][0]["message"]["tool_calls"][0]["id"], "");
}

#[tokio::test]
async fn duplicate_tool_call_ids_are_served() {
    let (base, _handle) = serve_ephemeral("mock-model").await.unwrap();
    let response = post(
        &base,
        json!({
            "model": "mock-model",
            "messages": [],
            "mock_scenario": "tool_call_duplicate_ids",
        }),
    )
    .await;
    let body = response.json::<Value>().await.unwrap();
    let calls = body["choices"][0]["message"]["tool_calls"]
        .as_array()
        .unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0]["id"], calls[1]["id"]);
}

#[tokio::test]
async fn truncated_arguments_are_served() {
    let (base, _handle) = serve_ephemeral("mock-model").await.unwrap();
    let response = post(
        &base,
        json!({
            "model": "mock-model",
            "messages": [],
            "mock_scenario": "tool_call_truncated_arguments",
        }),
    )
    .await;
    let body = response.json::<Value>().await.unwrap();
    let arguments = body["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"]
        .as_str()
        .unwrap();
    assert!(serde_json::from_str::<Value>(arguments).is_err());
}

#[tokio::test]
async fn parallel_tool_calls_are_served() {
    let (base, _handle) = serve_ephemeral("mock-model").await.unwrap();
    let response = post(
        &base,
        json!({
            "model": "mock-model",
            "messages": [],
            "mock_scenario": "tool_call_parallel",
        }),
    )
    .await;
    let body = response.json::<Value>().await.unwrap();
    let calls = body["choices"][0]["message"]["tool_calls"]
        .as_array()
        .unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0]["id"], "0");
    assert_eq!(calls[1]["id"], "1");
}

#[tokio::test]
async fn finish_reason_length_is_served() {
    let (base, _handle) = serve_ephemeral("mock-model").await.unwrap();
    let response = post(
        &base,
        json!({
            "model": "mock-model",
            "messages": [],
            "mock_scenario": "finish_length",
        }),
    )
    .await;
    let body = response.json::<Value>().await.unwrap();
    assert_eq!(body["choices"][0]["finish_reason"], "length");
}

#[tokio::test]
async fn context_overflow_returns_400() {
    let (base, _handle) = serve_ephemeral("mock-model").await.unwrap();
    let response = post(
        &base,
        json!({
            "model": "mock-model",
            "messages": [],
            "mock_scenario": "context_overflow",
        }),
    )
    .await;
    assert_eq!(response.status(), 400);
    let body = response.json::<Value>().await.unwrap();
    assert_eq!(body["error"]["type"], "exceed_context_size_error");
}

#[tokio::test]
async fn server_error_returns_500() {
    let (base, _handle) = serve_ephemeral("mock-model").await.unwrap();
    let response = post(
        &base,
        json!({
            "model": "mock-model",
            "messages": [],
            "mock_scenario": "server_error",
        }),
    )
    .await;
    assert_eq!(response.status(), 500);
}

#[tokio::test]
async fn rate_limit_returns_429() {
    let (base, _handle) = serve_ephemeral("mock-model").await.unwrap();
    let response = post(
        &base,
        json!({
            "model": "mock-model",
            "messages": [],
            "mock_scenario": "rate_limited",
        }),
    )
    .await;
    assert_eq!(response.status(), 429);
}

#[tokio::test]
async fn stalled_stream_never_completes() {
    let (base, _handle) = serve_ephemeral("mock-model").await.unwrap();
    let response = post(
        &base,
        json!({
            "model": "mock-model",
            "messages": [],
            "stream": true,
            "mock_scenario": "stall_after_first_chunk",
        }),
    )
    .await;
    assert_eq!(response.status(), 200);

    // The client must be able to give up: reading the stream with a timeout
    // has to fail rather than hang forever.
    let outcome = tokio::time::timeout(Duration::from_millis(500), response.text()).await;
    assert!(outcome.is_err(), "a stalled stream must not deliver a body");
}

#[tokio::test]
async fn every_scenario_name_round_trips() {
    for scenario in Scenario::all() {
        let parsed = Scenario::parse(scenario.as_str());
        assert_eq!(parsed, Some(*scenario));
    }
    assert_eq!(Scenario::parse("not-a-scenario"), None);
}

#[tokio::test]
async fn requests_are_recorded_for_inspection() {
    let (base, _handle) = serve_ephemeral("mock-model").await.unwrap();
    post(
        &base,
        json!({
            "model": "mock-model",
            "messages": [{"role": "user", "content": "hello"}],
        }),
    )
    .await;
    // The recording state is per-server; the count is observable through a
    // second request's turn number.
    let response = post(
        &base,
        json!({
            "model": "mock-model",
            "messages": [],
        }),
    )
    .await;
    let body = response.json::<Value>().await.unwrap();
    assert_eq!(body["id"], "chatcmpl-mock-2");
}

#[tokio::test]
async fn vllm_serves_version_and_a_context_aware_model_list() {
    let (base, _handle) = serve_ephemeral_kind("mock-model", ServerKind::Vllm)
        .await
        .unwrap();
    let client = reqwest::Client::new();

    let version = client
        .get(format!("{base}/version"))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(version["version"], "0.0.0-mock");

    let models = client
        .get(format!("{base}/v1/models"))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(models["data"][0]["max_model_len"], 32_768);
}

#[tokio::test]
async fn vllm_does_not_serve_props_and_llama_does_not_serve_version() {
    let (vllm, _vllm_handle) = serve_ephemeral_kind("mock-model", ServerKind::Vllm)
        .await
        .unwrap();
    let (llama, _llama_handle) = serve_ephemeral("mock-model").await.unwrap();
    let client = reqwest::Client::new();

    assert_eq!(
        client
            .get(format!("{vllm}/v1/props"))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        client
            .get(format!("{llama}/version"))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
}

#[tokio::test]
async fn vllm_tokenize_reads_prompt_and_returns_count() {
    let (base, _handle) = serve_ephemeral_kind("mock-model", ServerKind::Vllm)
        .await
        .unwrap();
    let response = reqwest::Client::new()
        .post(format!("{base}/tokenize"))
        .json(&json!({"model": "mock-model", "prompt": "hello world"}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(response["count"], 3);
    assert_eq!(response["max_model_len"], 32_768);
}

#[tokio::test]
async fn vllm_stream_usage_is_sent_only_when_asked() {
    let (base, _handle) = serve_ephemeral_kind("mock-model", ServerKind::Vllm)
        .await
        .unwrap();

    let without = post(
        &base,
        json!({
            "model": "mock-model",
            "messages": [],
            "stream": true,
        }),
    )
    .await
    .text()
    .await
    .unwrap();
    assert!(!without.contains("\"usage\""), "{without}");

    let with = post(
        &base,
        json!({
            "model": "mock-model",
            "messages": [],
            "stream": true,
            "stream_options": {"include_usage": true},
        }),
    )
    .await
    .text()
    .await
    .unwrap();
    assert!(with.contains("\"usage\""), "{with}");
}

#[tokio::test]
async fn the_reasoning_scenario_round_trips_through_the_parser() {
    assert_eq!(
        Scenario::parse("reasoning_then_tool_call"),
        Some(Scenario::ReasoningThenToolCall)
    );
}

#[tokio::test]
async fn the_studio_kind_matches_the_observed_server() {
    let (base, _handle) = serve_ephemeral_kind("mock-model", ServerKind::Unsloth)
        .await
        .unwrap();
    let client = reqwest::Client::new();

    // No health route at either level; the provider probe is the liveness signal.
    assert_eq!(
        client
            .get(format!("{base}/health"))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        client
            .get(format!("{base}/v1/health"))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );

    // `/props` answers at the root and under `/v1`; `/version` only at the root.
    assert_eq!(
        client
            .get(format!("{base}/props"))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client
            .get(format!("{base}/v1/props"))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client
            .get(format!("{base}/version"))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client
            .get(format!("{base}/v1/version"))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );

    // The root tokenizer answers; the `/v1` one is method-not-allowed.
    assert_eq!(
        client
            .post(format!("{base}/tokenize"))
            .json(&json!({"content": "hello world"}))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client
            .post(format!("{base}/v1/tokenize"))
            .json(&json!({"content": "hello world"}))
            .send()
            .await
            .unwrap()
            .status(),
        405
    );

    // The model list reports `context_length`, not `max_model_len`.
    let models = client
        .get(format!("{base}/v1/models"))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(models["data"][0]["context_length"], 32_768);
    assert!(models["data"][0].get("max_model_len").is_none());
}
