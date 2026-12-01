//! Mock local server (`llama.cpp` or `vLLM`) used by the Rust test suite.
//!
//! The Python engine had no test that ever talked to a real provider, so its
//! behaviour against an OpenAI-compatible server was unverified. The Rust port
//! closes that gap: this mock reproduces the quirks that locally served
//! models actually exhibit, and the Rust client is required to survive every
//! one of them.
//!
//! Scenarios are selected per request through a header (`X-Mock-Scenario`) or
//! through the `mock_scenario` field of the request body, so a single test can
//! mix scenarios across turns.
//!
//! Endpoints:
//!
//! * `POST /v1/chat/completions` — streaming and non-streaming chat completions.
//! * `GET  /v1/models` — model listing.
//! * `GET  /v1/props` — server properties (context size and friends).
//! * `POST /tokenize` — tokenizer endpoint.
//! * `GET  /health` — readiness probe.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::Mutex;

/// Scenario that shapes the next response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scenario {
    /// A single well-formed tool call with a usable id.
    ToolCallOk,
    /// A tool call whose id is an empty string.
    ToolCallEmptyId,
    /// Two tool calls sharing the same id.
    ToolCallDuplicateIds,
    /// A tool call whose arguments are a truncated JSON fragment.
    ToolCallTruncatedArguments,
    /// Two tool calls in one turn, with per-turn ids `0` and `1`.
    ToolCallParallel,
    /// A plain text answer with no tool call.
    TextOnly,
    /// A `finish_reason` of `length`, i.e. the answer was cut off.
    FinishLength,
    /// HTTP 400 with a context-window message.
    ContextOverflow,
    /// HTTP 500.
    ServerError,
    /// HTTP 429.
    RateLimited,
    /// A stream that sends the first chunk and then stalls forever.
    StallAfterFirstChunk,
    /// The first N requests fail with HTTP 500, the next one succeeds.
    ///
    /// The count comes from the `x-mock-fail-count` header (default 1).
    TransientThenOk,
    /// The first chunk is delayed, so the client's first-event timeout fires.
    ///
    /// The delay comes from the `x-mock-delay-ms` header (default 2000 ms).
    SlowFirstEvent,
    /// Every chunk after the first is delayed, so the idle timeout fires.
    SlowBetweenEvents,
    /// A reasoning delta precedes the tool call on servers with a reasoning
    /// parser (`vLLM --reasoning-parser`).
    ReasoningThenToolCall,
    /// Odd turns call a tool, even turns answer with text: a two-turn agent loop.
    ToolThenText,
    /// A well-formed `finish_scan` call with all four sections filled.
    FinishScan,
    /// A call to a tool the agent does not have.
    UnknownTool,
    /// No tool call, no text, `finish_reason = "length"`: the context was spent
    /// before the model produced an answer.
    EmptyResponse,
    /// The first request fails with a context-overflow `400`, later ones answer
    /// with plain text: the agent must compact and retry.
    OverflowThenOk,
    /// First turn calls `exec_command` (writes artifacts to `/workspace`), the
    /// next answers with text. Used by the sandbox acceptance test.
    ExecCommandThenText,
    /// First turn files a vulnerability report, the next answers with text.
    ReportThenText,
    AgentThenText,
}

impl Scenario {
    /// Parse a scenario name.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let normalized = raw.trim().to_ascii_lowercase().replace('-', "_");
        match normalized.as_str() {
            "tool_call_ok" => Some(Self::ToolCallOk),
            "tool_call_empty_id" => Some(Self::ToolCallEmptyId),
            "tool_call_duplicate_ids" => Some(Self::ToolCallDuplicateIds),
            "tool_call_truncated_arguments" => Some(Self::ToolCallTruncatedArguments),
            "tool_call_parallel" => Some(Self::ToolCallParallel),
            "text_only" => Some(Self::TextOnly),
            "finish_length" => Some(Self::FinishLength),
            "context_overflow" => Some(Self::ContextOverflow),
            "server_error" => Some(Self::ServerError),
            "rate_limited" => Some(Self::RateLimited),
            "stall_after_first_chunk" => Some(Self::StallAfterFirstChunk),
            "transient_then_ok" => Some(Self::TransientThenOk),
            "slow_first_event" => Some(Self::SlowFirstEvent),
            "slow_between_events" => Some(Self::SlowBetweenEvents),
            "reasoning_then_tool_call" => Some(Self::ReasoningThenToolCall),
            "tool_then_text" => Some(Self::ToolThenText),
            "finish_scan" => Some(Self::FinishScan),
            "unknown_tool" => Some(Self::UnknownTool),
            "empty_response" => Some(Self::EmptyResponse),
            "overflow_then_ok" => Some(Self::OverflowThenOk),
            "exec_command_then_text" => Some(Self::ExecCommandThenText),
            "report_then_text" => Some(Self::ReportThenText),
            "agent_then_text" => Some(Self::AgentThenText),
            _ => None,
        }
    }

    /// The canonical name of this scenario.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ToolCallOk => "tool_call_ok",
            Self::ToolCallEmptyId => "tool_call_empty_id",
            Self::ToolCallDuplicateIds => "tool_call_duplicate_ids",
            Self::ToolCallTruncatedArguments => "tool_call_truncated_arguments",
            Self::ToolCallParallel => "tool_call_parallel",
            Self::TextOnly => "text_only",
            Self::FinishLength => "finish_length",
            Self::ContextOverflow => "context_overflow",
            Self::ServerError => "server_error",
            Self::RateLimited => "rate_limited",
            Self::StallAfterFirstChunk => "stall_after_first_chunk",
            Self::TransientThenOk => "transient_then_ok",
            Self::SlowFirstEvent => "slow_first_event",
            Self::SlowBetweenEvents => "slow_between_events",
            Self::ReasoningThenToolCall => "reasoning_then_tool_call",
            Self::ToolThenText => "tool_then_text",
            Self::FinishScan => "finish_scan",
            Self::UnknownTool => "unknown_tool",
            Self::EmptyResponse => "empty_response",
            Self::OverflowThenOk => "overflow_then_ok",
            Self::ExecCommandThenText => "exec_command_then_text",
            Self::ReportThenText => "report_then_text",
            Self::AgentThenText => "agent_then_text",
        }
    }

    /// Every scenario the mock can produce.
    #[must_use]
    pub fn all() -> &'static [Self] {
        &[
            Self::ToolCallOk,
            Self::ToolCallEmptyId,
            Self::ToolCallDuplicateIds,
            Self::ToolCallTruncatedArguments,
            Self::ToolCallParallel,
            Self::TextOnly,
            Self::FinishLength,
            Self::ContextOverflow,
            Self::ServerError,
            Self::RateLimited,
            Self::StallAfterFirstChunk,
            Self::TransientThenOk,
            Self::SlowFirstEvent,
            Self::SlowBetweenEvents,
            Self::ReasoningThenToolCall,
            Self::ToolThenText,
            Self::FinishScan,
            Self::UnknownTool,
            Self::EmptyResponse,
            Self::OverflowThenOk,
            Self::ExecCommandThenText,
            Self::ReportThenText,
            Self::AgentThenText,
        ]
    }
}

/// Which local server the mock emulates.
///
/// The transport is shared; only the probe surface and a few fields differ, so
/// one mock serves both providers and a third shape reproduces the quirks of a
/// studio UI in front of llama.cpp.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ServerKind {
    /// Emulate stock `llama-server`: `/props` and `/tokenize` live at the
    /// server root, `/health` answers, and streamed usage arrives inline.
    #[default]
    LlamaCpp,
    /// Emulate `vllm serve`: `/version` answers, `/props` does not, and usage
    /// is sent only when `stream_options.include_usage` asks for it.
    Vllm,
    /// Emulate a llama.cpp build behind a studio UI (observed with Unsloth
    /// Studio): `/props` answers at the root **and** under `/v1`, `/version`
    /// answers only at the root, `/health` is absent, `/v1/tokenize` is `405`,
    /// and the model list reports `context_length` instead of `max_model_len`.
    Unsloth,
}

impl ServerKind {
    /// The canonical name of the emulated server.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LlamaCpp => "llama_cpp",
            Self::Vllm => "vllm",
            Self::Unsloth => "unsloth",
        }
    }
}

/// Shared state: the turn counter and the recorded requests.
#[derive(Debug, Default)]
pub struct MockState {
    requests: Mutex<Vec<Value>>,
    turn: Mutex<u64>,
    failures: Mutex<std::collections::HashMap<&'static str, u32>>,
}

impl MockState {
    /// Number of requests the mock has served.
    pub async fn request_count(&self) -> usize {
        self.requests.lock().await.len()
    }

    /// Every request body the mock has seen.
    pub async fn recorded_requests(&self) -> Vec<Value> {
        self.requests.lock().await.clone()
    }

    /// Count a failure for a scenario and report whether it should fail.
    async fn should_fail(&self, scenario: Scenario, allowed_failures: u32) -> bool {
        let mut guard = self.failures.lock().await;
        let counter = guard.entry(scenario.as_str()).or_insert(0);
        if *counter < allowed_failures {
            *counter += 1;
            true
        } else {
            false
        }
    }

    /// How many times a scenario has failed so far.
    pub async fn failure_count(&self, scenario: Scenario) -> u32 {
        self.failures
            .lock()
            .await
            .get(scenario.as_str())
            .copied()
            .unwrap_or(0)
    }

    async fn next_turn(&self) -> u64 {
        let mut guard = self.turn.lock().await;
        *guard += 1;
        *guard
    }
}

/// Application state of the mock.
#[derive(Clone)]
pub struct AppState {
    state: Arc<MockState>,
    model: String,
    kind: ServerKind,
}

impl AppState {
    /// Create a state serving the given model name as `llama.cpp`.
    #[must_use]
    pub fn new(model: &str) -> Self {
        Self::new_with_kind(model, ServerKind::LlamaCpp)
    }

    /// Create a state serving the given model name as the given server kind.
    #[must_use]
    pub fn new_with_kind(model: &str, kind: ServerKind) -> Self {
        Self {
            state: Arc::new(MockState::default()),
            model: model.to_owned(),
            kind,
        }
    }

    /// The emulated server kind.
    #[must_use]
    pub fn kind(&self) -> ServerKind {
        self.kind
    }

    /// Access the recorded request log.
    #[must_use]
    pub fn state(&self) -> Arc<MockState> {
        Arc::clone(&self.state)
    }
}

/// Build the mock router.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/v1/chat/completions", post(chat_completions))
        .route("/chat/completions", post(chat_completions))
        .route("/v1/models", get(models))
        .route("/models", get(models))
        .route("/v1/props", get(props))
        .route("/props", get(props))
        .route("/v1/version", get(version))
        .route("/version", get(version))
        .route("/tokenize", post(tokenize))
        .route("/v1/tokenize", post(tokenize))
        .route("/health", get(health))
        .route("/v1/health", get(health))
        .route("/", get(health))
        .with_state(state)
}

/// Start the mock server on an ephemeral port and return its base URL.
///
/// # Errors
///
/// Returns an error when the listener cannot be bound.
pub async fn serve_ephemeral(model: &str) -> anyhow::Result<(String, tokio::task::JoinHandle<()>)> {
    serve_ephemeral_kind(model, ServerKind::LlamaCpp).await
}

/// Start a mock server of the given kind on an ephemeral port.
///
/// # Errors
///
/// Returns an error when the listener cannot be bound.
pub async fn serve_ephemeral_kind(
    model: &str,
    kind: ServerKind,
) -> anyhow::Result<(String, tokio::task::JoinHandle<()>)> {
    let (base, handle, _state) = serve_ephemeral_with_state(model, kind).await?;
    Ok((base, handle))
}

/// Start a mock server of the given kind and return its request log.
///
/// Tests that need to inspect the exact body the client sent use this form;
/// the plain [`serve_ephemeral_kind`] is enough when only the response matters.
///
/// # Errors
///
/// Returns an error when the listener cannot be bound.
pub async fn serve_ephemeral_with_state(
    model: &str,
    kind: ServerKind,
) -> anyhow::Result<(String, tokio::task::JoinHandle<()>, Arc<MockState>)> {
    let state = AppState::new_with_kind(model, kind);
    let log = state.state();
    let app = router(state);
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), handle, log))
}

async fn health(State(state): State<AppState>) -> axum::response::Response {
    if state.kind == ServerKind::Unsloth {
        return (
            axum::http::StatusCode::NOT_FOUND,
            axum::Json(json!({"error": "not found"})),
        )
            .into_response();
    }
    (axum::http::StatusCode::OK, "OK").into_response()
}

async fn version(State(state): State<AppState>, uri: axum::http::Uri) -> axum::response::Response {
    let at_root = uri.path() == "/version";
    let answers = match state.kind {
        ServerKind::LlamaCpp => false,
        ServerKind::Vllm | ServerKind::Unsloth => at_root,
    };
    if !answers {
        return (
            axum::http::StatusCode::NOT_FOUND,
            axum::Json(json!({"error": "not found"})),
        )
            .into_response();
    }
    axum::Json(json!({"version": "0.0.0-mock"})).into_response()
}

async fn models(State(state): State<AppState>) -> impl IntoResponse {
    let mut entry = json!({
        "id": state.model,
        "object": "model",
        "owned_by": "mock",
    });
    match state.kind {
        ServerKind::LlamaCpp => {}
        ServerKind::Vllm => entry["max_model_len"] = json!(32_768),
        ServerKind::Unsloth => {
            entry["context_length"] = json!(32_768);
            entry["max_context_length"] = json!(32_768);
            entry["loaded"] = json!(true);
        }
    }
    axum::Json(json!({"object": "list", "data": [entry]}))
}

async fn props(State(state): State<AppState>, uri: axum::http::Uri) -> axum::response::Response {
    let at_root = uri.path() == "/props";
    let answers = match state.kind {
        ServerKind::LlamaCpp => at_root,
        ServerKind::Vllm => false,
        ServerKind::Unsloth => true,
    };
    if !answers {
        return (
            axum::http::StatusCode::NOT_FOUND,
            axum::Json(json!({"error": "not found"})),
        )
            .into_response();
    }
    axum::Json(json!({
        "model_path": format!("/models/{}.gguf", state.model),
        "n_ctx": 32_768,
        "default_generation_settings": {"n_ctx": 32_768},
        "chat_template": "{{ bos }}{{ messages }}{{ eos }}",
    }))
    .into_response()
}

async fn tokenize(
    State(state): State<AppState>,
    uri: axum::http::Uri,
    body: Option<axum::Json<Value>>,
) -> impl IntoResponse {
    let at_root = uri.path() == "/tokenize";
    match state.kind {
        ServerKind::LlamaCpp | ServerKind::Vllm if !at_root => {
            return (
                axum::http::StatusCode::NOT_FOUND,
                axum::Json(json!({"error": "not found"})),
            )
                .into_response();
        }
        ServerKind::Unsloth if !at_root => {
            return (
                axum::http::StatusCode::METHOD_NOT_ALLOWED,
                axum::Json(json!({"error": "method not allowed"})),
            )
                .into_response();
        }
        _ => {}
    }
    let payload = body.map_or_else(|| json!({}), |json| json.0);
    let field = match state.kind {
        ServerKind::LlamaCpp | ServerKind::Unsloth => "content",
        ServerKind::Vllm => "prompt",
    };
    let text = payload
        .get(field)
        .and_then(Value::as_str)
        .unwrap_or_default();
    let count = text.chars().count().div_ceil(4);
    state
        .state
        .requests
        .lock()
        .await
        .push(json!({"tokenize": text.len(), "field": field}));
    let mut response = json!({"tokens": (0..count).collect::<Vec<usize>>()});
    if state.kind == ServerKind::Vllm {
        response["count"] = json!(count);
        response["max_model_len"] = json!(32_768);
    }
    axum::Json(response).into_response()
}

/// Read a numeric header.
fn header_number(headers: &HeaderMap, name: &str, default: u32) -> u32 {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(default)
}

/// Pick the scenario for this request.
fn resolve_scenario(headers: &HeaderMap, body: &Value) -> Scenario {
    if let Some(raw) = headers.get("x-mock-scenario").and_then(|v| v.to_str().ok()) {
        if let Some(scenario) = Scenario::parse(raw) {
            return scenario;
        }
    }
    if let Some(raw) = body.get("mock_scenario").and_then(Value::as_str) {
        if let Some(scenario) = Scenario::parse(raw) {
            return scenario;
        }
    }
    Scenario::ToolCallOk
}

async fn chat_completions(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Option<axum::Json<Value>>,
) -> axum::response::Response {
    let body = body.map_or_else(|| json!({}), |json| json.0);
    let scenario = resolve_scenario(&headers, &body);
    let turn = state.state.next_turn().await;
    let scenario = match scenario {
        Scenario::ToolThenText if turn % 2 == 1 => Scenario::ToolCallOk,
        Scenario::ExecCommandThenText if turn % 2 == 1 => Scenario::ExecCommandThenText,
        Scenario::ReportThenText if turn % 2 == 1 => Scenario::ReportThenText,
        Scenario::AgentThenText if turn == 1 => Scenario::AgentThenText,
        Scenario::ToolThenText
        | Scenario::ExecCommandThenText
        | Scenario::ReportThenText
        | Scenario::AgentThenText => Scenario::TextOnly,
        other => other,
    };
    let fail_count = body
        .get("mock_fail_count")
        .and_then(Value::as_u64)
        .map_or_else(
            || header_number(&headers, "x-mock-fail-count", 1),
            |value| u32::try_from(value).unwrap_or(u32::MAX),
        );
    let delay_ms = body
        .get("mock_delay_ms")
        .and_then(Value::as_u64)
        .map_or_else(
            || header_number(&headers, "x-mock-delay-ms", 2_000),
            |value| u32::try_from(value).unwrap_or(u32::MAX),
        );
    state
        .state
        .requests
        .lock()
        .await
        .push(json!({"turn": turn, "scenario": scenario.as_str(), "body": body}));

    match scenario {
        Scenario::ContextOverflow => {
            let payload = match state.kind {
                ServerKind::LlamaCpp | ServerKind::Unsloth => json!({
                    "error": {
                        "message": "the request exceeds the available context size (32768 tokens)",
                        "type": "exceed_context_size_error",
                        "code": 400,
                    }
                }),
                ServerKind::Vllm => json!({
                    "object": "error",
                    "message": "This model's maximum context length is 32768 tokens. However, you requested 40000 tokens.",
                    "type": "BadRequestError",
                    "code": 400,
                }),
            };
            return (axum::http::StatusCode::BAD_REQUEST, axum::Json(payload)).into_response();
        }
        Scenario::ServerError => {
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(json!({"error": {"message": "internal server error", "code": 500}})),
            )
                .into_response();
        }
        Scenario::OverflowThenOk if state.state.should_fail(scenario, fail_count).await => {
            let payload = match state.kind {
                ServerKind::Vllm => json!({
                    "object": "error",
                    "message": "This model's maximum context length is 32768 tokens. However, you requested 40000 tokens.",
                    "type": "BadRequestError",
                    "code": 400,
                }),
                ServerKind::LlamaCpp | ServerKind::Unsloth => json!({
                    "error": {
                        "message": "the request exceeds the available context size (32768 tokens)",
                        "type": "exceed_context_size_error",
                        "code": 400,
                    }
                }),
            };
            return (axum::http::StatusCode::BAD_REQUEST, axum::Json(payload)).into_response();
        }
        Scenario::TransientThenOk if state.state.should_fail(scenario, fail_count).await => {
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(json!({"error": {"message": "temporary failure", "code": 500}})),
            )
                .into_response();
        }
        Scenario::RateLimited => {
            return (
                axum::http::StatusCode::TOO_MANY_REQUESTS,
                axum::Json(json!({"error": {"message": "rate limit exceeded", "code": 429}})),
            )
                .into_response();
        }
        _ => {}
    }

    let streaming = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let include_usage = body
        .get("stream_options")
        .and_then(|options| options.get("include_usage"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    if streaming {
        stream_response(
            &state.model,
            scenario,
            turn,
            delay_ms,
            state.kind,
            include_usage,
        )
    } else {
        non_streaming_response(&state.model, scenario, turn, state.kind)
    }
}

/// Tool calls the mock emits per scenario.
fn tool_calls(scenario: Scenario) -> Vec<Value> {
    match scenario {
        Scenario::EmptyResponse | Scenario::OverflowThenOk => Vec::new(),
        Scenario::ExecCommandThenText => {
            let command = "printf 'phase6-inside' > /workspace/check.txt &&                            printf 'http_proxy=%s\\nHOST_GATEWAY=%s\\n' \"$http_proxy\"                            \"$HOST_GATEWAY\" > /workspace/env.txt && cat /workspace/check.txt";
            let arguments = json!({"command": command}).to_string();
            vec![json!({
                "index": 0,
                "id": "call_exec",
                "type": "function",
                "function": {"name": "exec_command", "arguments": arguments}
            })]
        }
        Scenario::ToolCallEmptyId => vec![json!({
            "index": 0,
            "id": "",
            "type": "function",
            "function": {"name": "think", "arguments": "{\"thought\": \"check the target\"}"}
        })],
        Scenario::ToolCallDuplicateIds => vec![
            json!({
                "index": 0,
                "id": "call_duplicate",
                "type": "function",
                "function": {"name": "think", "arguments": "{\"thought\": \"first\"}"}
            }),
            json!({
                "index": 1,
                "id": "call_duplicate",
                "type": "function",
                "function": {"name": "think", "arguments": "{\"thought\": \"second\"}"}
            }),
        ],
        Scenario::ToolCallTruncatedArguments => vec![json!({
            "index": 0,
            "id": "call_truncated",
            "type": "function",
            "function": {"name": "create_todo", "arguments": "{\"todos\": [{\"title\": \"half a call"}
        })],
        Scenario::ToolCallParallel => vec![
            json!({
                "index": 0,
                "id": "0",
                "type": "function",
                "function": {"name": "think", "arguments": "{\"thought\": \"parallel one\"}"}
            }),
            json!({
                "index": 1,
                "id": "1",
                "type": "function",
                "function": {"name": "think", "arguments": "{\"thought\": \"parallel two\"}"}
            }),
        ],
        Scenario::UnknownTool => vec![json!({
            "index": 0,
            "id": "call_unknown",
            "type": "function",
            "function": {"name": "no_such_tool", "arguments": "{}"}
        })],
        Scenario::FinishScan => vec![json!({
            "index": 0,
            "id": "call_finish",
            "type": "function",
            "function": {
                "name": "finish_scan",
                "arguments": "{\"executive_summary\": \"Mock summary.\", \"methodology\": \"Mock methodology.\", \"technical_analysis\": \"Mock analysis.\", \"recommendations\": \"Mock recommendations.\"}"
            }
        })],
        Scenario::AgentThenText => vec![json!({
            "index": 0,
            "id": "call_agent",
            "type": "function",
            "function": {
                "name": "create_agent",
                "arguments": json!({
                    "name": "Recon Child",
                    "task": "Summarize the target.",
                    "skills": null,
                    "inherit_context": true
                }).to_string()
            }
        })],
        Scenario::ReportThenText => {
            let arguments = json!({
                "title": "SQL injection in login",
                "description": "Input is concatenated into a query.",
                "impact": "Authentication bypass.",
                "target": "https://example.test/app",
                "technical_analysis": "The login handler concatenates the username.",
                "poc_description": "Send a quote in the username.",
                "poc_script_code": "curl -d \"user=' OR 1=1 --\" https://example.test/login",
                "remediation_steps": "Use parameterized queries.",
                "evidence": "A 200 response with an admin session.",
                "assumptions": "The target is in scope.",
                "counterevidence": "No WAF was observed.",
                "confidence": "high",
                "severity_change_conditions": "Severity drops if the input is parameterized.",
                "fix_effort": "medium",
                "cwe": "CWE-89",
                "cvss_breakdown": {
                    "attack_vector": "N", "attack_complexity": "L",
                    "privileges_required": "N", "user_interaction": "N",
                    "scope": "U", "confidentiality": "H", "integrity": "H",
                    "availability": "H"
                }
            })
            .to_string();
            vec![json!({
                "index": 0,
                "id": "call_report",
                "type": "function",
                "function": {"name": "create_vulnerability_report", "arguments": arguments}
            })]
        }
        _ => vec![json!({
            "index": 0,
            "id": "call_ok",
            "type": "function",
            "function": {"name": "think", "arguments": "{\"thought\": \"probing\"}"}
        })],
    }
}

fn finish_reason(scenario: Scenario) -> &'static str {
    match scenario {
        Scenario::TextOnly | Scenario::OverflowThenOk => "stop",
        Scenario::FinishLength | Scenario::EmptyResponse => "length",
        _ => "tool_calls",
    }
}

fn non_streaming_response(
    model: &str,
    scenario: Scenario,
    turn: u64,
    kind: ServerKind,
) -> axum::response::Response {
    let mut message = json!({"role": "assistant", "content": ""});
    let calls = tool_calls(scenario);
    if !calls.is_empty() {
        message["tool_calls"] = Value::Array(calls);
    }
    if matches!(scenario, Scenario::TextOnly | Scenario::OverflowThenOk) {
        message["content"] = json!("No tool call needed; the answer is plain text.");
    }
    if scenario == Scenario::ReasoningThenToolCall && kind == ServerKind::Vllm {
        message["reasoning_content"] = json!("The target needs a plain probe first.");
    }

    let payload = json!({
        "id": format!("chatcmpl-mock-{turn}"),
        "object": "chat.completion",
        "created": 1_700_000_000 + turn,
        "model": model,
        "choices": [{
            "index": 0,
            "message": message,
            "finish_reason": finish_reason(scenario),
        }],
        "usage": {
            "prompt_tokens": 100 + turn,
            "completion_tokens": 20,
            "total_tokens": 120 + turn,
        }
    });

    (axum::http::StatusCode::OK, axum::Json(payload)).into_response()
}

fn stream_response(
    model: &str,
    scenario: Scenario,
    turn: u64,
    delay_ms: u32,
    kind: ServerKind,
    include_usage: bool,
) -> axum::response::Response {
    let model = model.to_owned();
    let stream = async_stream::stream! {
        let id = format!("chatcmpl-mock-{turn}");
        let mut calls = tool_calls(scenario);
        let finish = finish_reason(scenario);

        if scenario == Scenario::SlowFirstEvent {
            tokio::time::sleep(Duration::from_millis(u64::from(delay_ms))).await;
        }

        let first = json!({
            "id": id,
            "object": "chat.completion.chunk",
            "created": 1_700_000_000 + turn,
            "model": model,
            "choices": [{
                "index": 0,
                "delta": {"role": "assistant", "content": ""},
                "finish_reason": Value::Null,
            }]
        });
        yield Ok::<String, std::io::Error>(format!("data: {first}\n\n"));

        if scenario == Scenario::StallAfterFirstChunk {
            // Never send anything else: the client must hit its idle timeout.
            tokio::time::sleep(Duration::from_secs(3_600)).await;
            return;
        }

        if scenario == Scenario::ReasoningThenToolCall && kind == ServerKind::Vllm {
            let reasoning = json!({
                "id": id,
                "object": "chat.completion.chunk",
                "created": 1_700_000_000 + turn,
                "model": "mock-model",
                "choices": [{
                    "index": 0,
                    "delta": {"reasoning_content": "The target needs a plain probe first."},
                    "finish_reason": Value::Null,
                }]
            });
            yield Ok(format!("data: {reasoning}\n\n"));
        }

        if matches!(scenario, Scenario::TextOnly | Scenario::OverflowThenOk) {
            let delta = json!({
                "id": id,
                "object": "chat.completion.chunk",
                "created": 1_700_000_000 + turn,
                "model": "mock-model",
                "choices": [{
                    "index": 0,
                    "delta": {"content": "No tool call needed; the answer is plain text."},
                    "finish_reason": Value::Null,
                }]
            });
            yield Ok(format!("data: {delta}\n\n"));
        } else {
            for call in calls.drain(..) {
                if scenario == Scenario::SlowBetweenEvents {
                    tokio::time::sleep(Duration::from_millis(u64::from(delay_ms))).await;
                }
                let delta = json!({
                    "id": id,
                    "object": "chat.completion.chunk",
                    "created": 1_700_000_000 + turn,
                    "model": "mock-model",
                    "choices": [{
                        "index": call.get("index").cloned().unwrap_or(json!(0)),
                        "delta": {"tool_calls": [call]},
                        "finish_reason": Value::Null,
                    }]
                });
                yield Ok(format!("data: {delta}\n\n"));
            }
        }

        let usage = json!({
            "prompt_tokens": 100 + turn,
            "completion_tokens": 20,
            "total_tokens": 120 + turn,
        });
        let finish_chunk = json!({
            "id": id,
            "object": "chat.completion.chunk",
            "created": 1_700_000_000 + turn,
            "model": "mock-model",
            "choices": [{"index": 0, "delta": {}, "finish_reason": finish}],
        });
        match kind {
            // llama.cpp reports usage inline in the finish chunk.
            ServerKind::LlamaCpp => {
                let mut inline = finish_chunk.clone();
                inline["usage"] = usage.clone();
                yield Ok(format!("data: {inline}\n\n"));
            }
            // The OpenAI convention: finish chunk first, then a usage-only
            // chunk when the request asked for it.
            ServerKind::Vllm | ServerKind::Unsloth => {
                yield Ok(format!("data: {finish_chunk}\n\n"));
                if include_usage {
                    let usage_chunk = json!({
                        "id": id,
                        "object": "chat.completion.chunk",
                        "created": 1_700_000_000 + turn,
                        "model": "mock-model",
                        "choices": [],
                        "usage": usage,
                        "timings": {"predicted_n": 20},
                    });
                    yield Ok(format!("data: {usage_chunk}\n\n"));
                }
            }
        }
        yield Ok("data: [DONE]\n\n".to_owned());
    };

    let body = axum::body::Body::from_stream(stream);
    let headers = [
        (axum::http::header::CONTENT_TYPE, "text/event-stream"),
        (axum::http::header::CACHE_CONTROL, "no-cache"),
    ];
    let mut response = axum::response::Response::new(body);
    for (name, value) in headers {
        if let Ok(header_value) = value.parse() {
            response.headers_mut().insert(name, header_value);
        }
    }
    response
}
