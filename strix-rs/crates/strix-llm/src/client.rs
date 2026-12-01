//! HTTP transport shared by the supported local providers.

use std::path::Path;
use std::time::{Duration, Instant};

use reqwest::header::HeaderMap;
use serde_json::Value;
use strix_config::{ProviderSettings, ToolChoiceMode};

use crate::events::{bound_details, EventBus, LlmCallContext, LlmRequestEvent, Outcome};
use crate::provider::{self, Provider};
use crate::retry::{decide, is_retryable_status, RetryDecision, RetryPolicy};
use crate::stream::{ChatChunk, EventStream, StreamAssembler, StreamError};
use crate::tokenize::count_tokens_or_estimate;
use crate::types::{ChatRequest, ChatResponse};
use crate::{build_chat_request, build_chat_request_with_stream, encode_body, ProviderError};

/// Failures of the provider transport.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// The server could not be reached, or the connection broke.
    #[error("provider transport failure: {0}")]
    Transport(String),
    /// The server answered with an error status.
    #[error("provider returned {status}: {message}")]
    Status {
        /// The HTTP status code.
        status: u16,
        /// The message the server reported.
        message: String,
        /// How long the server asked the caller to wait, when it said so.
        retry_after_secs: Option<u64>,
    },
    /// The server rejected the credentials.
    #[error("provider authentication failed ({status}): {message}")]
    Auth {
        /// The HTTP status code.
        status: u16,
        /// The message the server reported.
        message: String,
    },
    /// The server does not serve the configured model.
    #[error("provider does not serve the configured model ({status}): {message}")]
    ModelNotFound {
        /// The HTTP status code.
        status: u16,
        /// The message the server reported.
        message: String,
    },
    /// The request did not fit into the server's context window.
    #[error("provider context window exhausted: {message}")]
    ContextOverflow {
        /// The context window the server reported, when it named one.
        limit: Option<u32>,
        /// The message the server reported.
        message: String,
    },
    /// The server answered with something that is not a chat completion.
    #[error("provider returned an unusable payload: {0}")]
    Malformed(String),
    /// The stream broke or timed out.
    #[error("stream failure: {0}")]
    Stream(#[from] StreamError),
}

impl From<ProviderError> for ClientError {
    fn from(error: ProviderError) -> Self {
        match error.status {
            Some(status) => classify_status(status, &error.message, None),
            None => Self::Transport(error.message),
        }
    }
}

impl ClientError {
    /// Whether the failure is worth retrying.
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Transport(_) => true,
            Self::Status { status, .. } => is_retryable_status(*status),
            Self::Auth { .. }
            | Self::ModelNotFound { .. }
            | Self::ContextOverflow { .. }
            | Self::Malformed(_)
            | Self::Stream(_) => false,
        }
    }

    /// The HTTP status, when the failure carried one.
    #[must_use]
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Status { status, .. }
            | Self::Auth { status, .. }
            | Self::ModelNotFound { status, .. } => Some(*status),
            Self::Transport(_)
            | Self::ContextOverflow { .. }
            | Self::Malformed(_)
            | Self::Stream(_) => None,
        }
    }

    /// How long the server asked the caller to wait, when it said so.
    #[must_use]
    pub fn retry_after(&self) -> Option<Duration> {
        match self {
            Self::Status {
                retry_after_secs, ..
            } => retry_after_secs.map(Duration::from_secs),
            _ => None,
        }
    }
}

/// A client for one local provider.
#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    settings: ProviderSettings,
    provider: Provider,
    evidence: String,
    retry: RetryPolicy,
    events: EventBus,
}

impl Client {
    /// Build a client for the given provider settings without probing.
    ///
    /// A configured `auto` kind is treated as `llama.cpp` here; production
    /// entry points use [`Client::connect`], which probes the server first.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError::Transport`] when the HTTP client cannot be built,
    /// which happens only for an invalid TLS configuration.
    pub fn new(settings: ProviderSettings) -> Result<Self, ClientError> {
        let http = build_http(&settings)?;
        Ok(Self::with_http(http, settings))
    }

    /// Build a client around an existing HTTP client.
    #[must_use]
    pub fn with_http(http: reqwest::Client, settings: ProviderSettings) -> Self {
        let provider = Provider::from_kind(settings.kind).unwrap_or(Provider::LlamaCpp);
        let evidence = if settings.kind.is_auto() {
            "auto treated as llama.cpp; no probe performed".to_owned()
        } else {
            "explicit STRIX_LLM_PROVIDER; no probe performed".to_owned()
        };
        Self::with_provider(http, settings, provider, evidence)
    }

    /// Build a client and detect which local provider serves `api_base`.
    ///
    /// An explicit `STRIX_LLM_PROVIDER` only verifies that probe; `auto` tries
    /// every candidate base and adopts the one that answered.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError::Transport`] when the HTTP client cannot be built
    /// or no candidate base answered.
    pub async fn connect(settings: ProviderSettings) -> Result<Self, ClientError> {
        let http = build_http(&settings)?;
        let detection = provider::detect(&http, &settings)
            .await
            .map_err(|error| ClientError::Transport(error.to_string()))?;
        let mut resolved = settings;
        resolved.kind = detection.provider.kind();
        detection.api_base.clone_into(&mut resolved.api_base);
        Ok(Self::with_provider(
            http,
            resolved,
            detection.provider,
            detection.evidence,
        ))
    }

    fn with_provider(
        http: reqwest::Client,
        settings: ProviderSettings,
        provider: Provider,
        evidence: String,
    ) -> Self {
        let retry = RetryPolicy {
            max_retries: settings.max_retries,
            base_delay: Duration::from_secs(settings.retry_base_delay_secs.max(1)),
            max_delay: Duration::from_secs(settings.retry_max_delay_secs.max(1)),
        };
        Self {
            http,
            settings,
            provider,
            evidence,
            retry,
            events: EventBus::new(),
        }
    }

    /// The provider settings this client uses.
    #[must_use]
    pub fn settings(&self) -> &ProviderSettings {
        &self.settings
    }

    /// The resolved provider.
    #[must_use]
    pub fn provider(&self) -> Provider {
        self.provider
    }

    /// Why this provider was chosen, for `strix doctor`.
    #[must_use]
    pub fn evidence(&self) -> &str {
        &self.evidence
    }

    /// The base URL the client talks to.
    #[must_use]
    pub fn api_base(&self) -> &str {
        &self.settings.api_base
    }

    /// The event bus every call reports into.
    #[must_use]
    pub fn events(&self) -> &EventBus {
        &self.events
    }

    /// The underlying HTTP client, for the checks that need it.
    #[must_use]
    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    /// The URL of the chat-completions endpoint.
    #[must_use]
    pub fn chat_completions_url(&self) -> String {
        format!(
            "{}/chat/completions",
            self.settings.api_base.trim_end_matches('/')
        )
    }

    /// Send a chat-completions request and read the whole answer.
    ///
    /// Transient failures are retried according to the retry policy.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError::Transport`] when the request fails,
    /// [`ClientError::Status`] when the server reports an error, and
    /// [`ClientError::Malformed`] when the payload is not a chat completion.
    pub async fn chat_completions(
        &self,
        request: &ChatRequest,
        context: &LlmCallContext,
    ) -> Result<ChatResponse, ClientError> {
        let mut body = build_chat_request(
            &request.model,
            &request.messages,
            request.tools.as_deref(),
            &self.settings.extra_body,
            request.parallel_tool_calls,
        );
        self.apply_request_overrides(&mut body, request);
        let encoded = encode_body(&body);
        let call_id = uuid::Uuid::new_v4().to_string();
        let started = Instant::now();

        let mut attempt = 0_u32;
        loop {
            let mut event = LlmRequestEvent::start(
                &call_id,
                &request.model,
                crate::util::api_host(&self.settings.api_base),
                false,
                self.provider.name(),
                &LlmCallContext {
                    agent_id: context.agent_id.clone(),
                    agent_name: context.agent_name.clone(),
                    retry_attempt: attempt,
                },
            );
            event.request_bytes = Some(encoded.len());

            let outcome = self.send_once(&encoded, &mut event).await;
            event.finish(started);

            match outcome {
                Ok(response) => {
                    event.succeed();
                    event.response_id = Some(response.id.clone());
                    event.finish_reason = response
                        .first_choice()
                        .and_then(|choice| choice.finish_reason.clone());
                    event.input_tokens = Some(response.usage.prompt_tokens);
                    event.output_tokens = Some(response.usage.completion_tokens);
                    event.total_tokens = Some(response.usage.billable_tokens());
                    self.events.emit(&event);
                    return Ok(response);
                }
                Err(error) => {
                    let status = error.status();
                    event.outcome = Outcome::Error;
                    event.status_code = status;
                    event.error_type = Some(error_type(&error));
                    event.error_message = Some(error.to_string());
                    event.details = Some(bound_details(&serde_json::json!({
                        "error": error.to_string(),
                    })));
                    self.events.emit(&event);

                    let backoff = match decide(&self.retry, attempt, error.is_retryable()) {
                        RetryDecision::Retry(delay) => delay,
                        RetryDecision::Fail => return Err(error),
                    };
                    let delay = error.retry_after().map_or(backoff, |after| {
                        after.max(backoff).min(self.retry.max_delay)
                    });
                    tracing::warn!("provider call failed ({error}); retrying in {delay:?}");
                    tokio::time::sleep(delay).await;
                    attempt += 1;
                }
            }
        }
    }

    /// Send a chat-completions request and read it as a stream.
    ///
    /// The returned stream yields the chunks the server sent, in order. The
    /// three bounds of a streamed call — first event, idle gap and total
    /// duration — are enforced while reading.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError::Transport`] when the request fails and
    /// [`ClientError::Status`] when the server reports an error.
    pub async fn chat_completions_stream(
        &self,
        request: &ChatRequest,
    ) -> Result<EventStream, ClientError> {
        let mut body = build_chat_request_with_stream(
            &request.model,
            &request.messages,
            request.tools.as_deref(),
            &self.settings.extra_body,
            request.parallel_tool_calls,
            true,
            self.provider.needs_stream_usage_option(),
        );
        self.apply_request_overrides(&mut body, request);
        let encoded = encode_body(&body);

        let request = provider::decorate(
            self.http
                .post(self.chat_completions_url())
                .header("content-type", "application/json")
                .body(encoded),
            &self.settings,
        );

        let response = request
            .send()
            .await
            .map_err(|error| ClientError::Transport(error.to_string()))?;

        let status = response.status();
        if !status.is_success() {
            let retry_after = retry_after_secs(response.headers());
            let text = response.text().await.unwrap_or_default();
            return Err(classify_status(
                status.as_u16(),
                &extract_error_message(&text),
                retry_after,
            ));
        }

        let stream = response.bytes_stream();
        Ok(EventStream::new(Box::pin(stream)))
    }

    /// Read a streamed call to the end and assemble the response.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError::Stream`] when the stream breaks or times out.
    pub async fn chat_completions_streamed(
        &self,
        request: &ChatRequest,
    ) -> Result<ChatResponse, ClientError> {
        let mut stream = self.chat_completions_stream(request).await?;
        let first_event = Duration::from_secs(self.settings.stream_first_event_timeout_secs.max(1));
        let idle = Duration::from_secs(self.settings.stream_idle_timeout_secs.max(1));
        let total = Duration::from_secs(self.settings.stream_total_timeout_secs.max(1));

        let read = async {
            let mut assembler = StreamAssembler::new();
            while let Some(payload) = stream.next_payload(first_event, idle).await? {
                if let Some(Ok(chunk)) = crate::stream::parse_chunk(&payload) {
                    assembler.push(&chunk);
                }
            }
            Ok::<ChatResponse, StreamError>(assembler.finish())
        };

        match tokio::time::timeout(total, read).await {
            Ok(result) => result.map_err(ClientError::Stream),
            Err(_) => Err(ClientError::Stream(StreamError::TotalTimeout(total))),
        }
    }

    /// Probe the provider's health endpoint.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError::Transport`] when the probe fails and
    /// [`ClientError::Status`] when the provider reports an error status.
    pub async fn health(&self) -> Result<(), ClientError> {
        let mut last_status = None;
        let mut last_error = None;
        for url in provider::root_endpoint_urls(&self.settings.api_base, "/health") {
            match provider::decorate(self.http.get(url), &self.settings)
                .send()
                .await
            {
                Ok(response) if response.status().is_success() => return Ok(()),
                Ok(response) => last_status = Some(response.status().as_u16()),
                Err(error) => last_error = Some(error.to_string()),
            }
        }
        if let Some(status) = last_status {
            // A missing health route must not be reported as a missing model.
            return Err(ClientError::Status {
                status,
                message: "the server does not serve this route".to_owned(),
                retry_after_secs: None,
            });
        }
        Err(ClientError::Transport(last_error.unwrap_or_else(|| {
            "no health endpoint answered".to_owned()
        })))
    }

    /// Apply per-request fields that are not part of the shared settings.
    fn apply_request_overrides(&self, body: &mut Value, request: &ChatRequest) {
        if let Some(max_tokens) = request.max_tokens {
            body["max_tokens"] = Value::from(max_tokens);
        }
        self.apply_tool_choice(body);
    }

    /// Force `tool_choice` when the operator asked for it.
    ///
    /// The default stays `auto`: a forced call is a hallucinated call whenever
    /// the model would have answered honestly. The override exists for local
    /// fine-tunes that never pick the tool channel on their own.
    fn apply_tool_choice(&self, body: &mut Value) {
        if self.settings.tool_choice == ToolChoiceMode::Required && body.get("tools").is_some() {
            body["tool_choice"] = Value::String("required".to_owned());
        }
    }

    /// Count the tokens of a text with the server's tokenizer.
    ///
    /// Never fails: a tokenizer that cannot be reached yields an estimate.
    pub async fn count_tokens(&self, text: &str) -> u64 {
        count_tokens_or_estimate(
            &self.http,
            self.provider,
            &self.settings,
            &self.settings.api_base,
            text,
            Duration::from_secs(10),
        )
        .await
    }

    async fn send_once(
        &self,
        encoded: &[u8],
        event: &mut LlmRequestEvent,
    ) -> Result<ChatResponse, ClientError> {
        let request = provider::decorate(
            self.http
                .post(self.chat_completions_url())
                .header("content-type", "application/json")
                .body(encoded.to_vec()),
            &self.settings,
        );

        let response = request
            .send()
            .await
            .map_err(|error| ClientError::Transport(error.to_string()))?;

        let status = response.status();
        event.status_code = Some(status.as_u16());
        event.provider_request_id = provider_request_id(response.headers());
        let retry_after = retry_after_secs(response.headers());

        let text = response
            .text()
            .await
            .map_err(|error| ClientError::Transport(error.to_string()))?;
        event.response_bytes = Some(text.len());

        if !status.is_success() {
            return Err(classify_status(
                status.as_u16(),
                &extract_error_message(&text),
                retry_after,
            ));
        }

        serde_json::from_str::<ChatResponse>(&text)
            .map_err(|error| ClientError::Malformed(error.to_string()))
    }
}

/// Build the HTTP client, adding a private CA bundle when configured.
fn build_http(settings: &ProviderSettings) -> Result<reqwest::Client, ClientError> {
    let timeout = Duration::from_secs(settings.timeout_secs.max(1));
    let mut builder = reqwest::Client::builder().timeout(timeout);
    if let Some(path) = settings.tls_ca_bundle.as_deref() {
        builder = builder.add_root_certificate(load_certificate(path)?);
    }
    builder
        .build()
        .map_err(|err| ClientError::Transport(err.to_string()))
}

fn load_certificate(path: &Path) -> Result<reqwest::Certificate, ClientError> {
    let pem = std::fs::read(path).map_err(|error| {
        ClientError::Transport(format!(
            "cannot read the TLS CA bundle {}: {error}",
            path.display()
        ))
    })?;
    reqwest::Certificate::from_pem(&pem).map_err(|error| {
        ClientError::Transport(format!(
            "cannot parse the TLS CA bundle {}: {error}",
            path.display()
        ))
    })
}

/// Map an HTTP failure onto a typed client error.
#[must_use]
pub fn classify_status(status: u16, message: &str, retry_after_secs: Option<u64>) -> ClientError {
    match status {
        401 | 403 => ClientError::Auth {
            status,
            message: message.to_owned(),
        },
        404 => ClientError::ModelNotFound {
            status,
            message: message.to_owned(),
        },
        400 if is_context_overflow(message) => {
            let limit = provider::vllm::context_limit_from_message(message)
                .or_else(|| provider::llama_cpp::context_limit_from_message(message));
            ClientError::ContextOverflow {
                limit,
                message: message.to_owned(),
            }
        }
        other => ClientError::Status {
            status: other,
            message: message.to_owned(),
            retry_after_secs,
        },
    }
}

/// Whether a `400` body describes a context-window overflow.
fn is_context_overflow(message: &str) -> bool {
    let lowered = message.to_ascii_lowercase();
    lowered.contains("context")
        && (lowered.contains("exceed")
            || lowered.contains("maximum")
            || lowered.contains("too long")
            || lowered.contains("too many tokens"))
}

/// The name of an error, as the request log records it.
fn error_type(error: &ClientError) -> String {
    match error {
        ClientError::Transport(_) => "transport_error".to_owned(),
        ClientError::Status { status, .. } => format!("http_{status}"),
        ClientError::Auth { .. } => "authentication_error".to_owned(),
        ClientError::ModelNotFound { .. } => "model_not_found".to_owned(),
        ClientError::ContextOverflow { .. } => "context_overflow".to_owned(),
        ClientError::Malformed(_) => "malformed_payload".to_owned(),
        ClientError::Stream(_) => "stream_error".to_owned(),
    }
}

/// Extract the error message from an error payload.
///
/// `llama.cpp` reports errors as `{"error": {"message": "..."}}`, vLLM follows
/// `OpenAI` with `{"message": "..."}`, and some proxies report a bare string;
/// all three have to yield something readable.
#[must_use]
pub fn extract_error_message(text: &str) -> String {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return text.trim().to_owned();
    };
    value
        .get("error")
        .and_then(|error| {
            error
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| error.as_str())
        })
        .or_else(|| value.get("message").and_then(Value::as_str))
        .map_or_else(|| text.trim().to_owned(), std::borrow::ToOwned::to_owned)
}

/// The provider's own request identifier, when it sent one.
fn provider_request_id(headers: &HeaderMap) -> Option<String> {
    ["x-request-id", "request-id", "x-amzn-requestid"]
        .iter()
        .find_map(|name| {
            headers
                .get(*name)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned)
        })
}

/// The `Retry-After` delay, when the server sent a numeric one.
fn retry_after_secs(headers: &HeaderMap) -> Option<u64> {
    headers
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
}

/// A chunk of a streamed response, re-exported for convenience.
pub type Chunk = ChatChunk;

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn a_client_error_is_retryable_by_kind() {
        let transport = ClientError::Transport("boom".to_owned());
        assert!(transport.is_retryable());

        let server = ClientError::Status {
            status: 500,
            message: "boom".to_owned(),
            retry_after_secs: None,
        };
        assert!(server.is_retryable());

        let bad_request = ClientError::Status {
            status: 400,
            message: "boom".to_owned(),
            retry_after_secs: None,
        };
        assert!(!bad_request.is_retryable());

        let malformed = ClientError::Malformed("boom".to_owned());
        assert!(!malformed.is_retryable());
    }

    #[test]
    fn error_messages_are_extracted_from_the_provider_payload() {
        let text = "{\"error\": {\"message\": \"exceeded context\"}}";
        assert_eq!(extract_error_message(text), "exceeded context");
    }

    #[test]
    fn a_plain_error_body_is_kept() {
        assert_eq!(extract_error_message("  plain  "), "plain");
    }

    #[test]
    fn a_vllm_style_error_is_extracted() {
        let text = "{\"object\":\"error\",\"message\":\"invalid api key\"}";
        assert_eq!(extract_error_message(text), "invalid api key");
    }

    #[test]
    fn a_context_overflow_is_typed_not_retried() {
        let message = "This model's maximum context length is 4096 tokens. However, you requested 5000 tokens.";
        let error = classify_status(400, message, None);
        match error {
            ClientError::ContextOverflow { limit, .. } => assert_eq!(limit, Some(4_096)),
            other => panic!("expected a context overflow, got {other:?}"),
        }
    }

    #[test]
    fn authentication_failures_are_not_retried() {
        let error = classify_status(401, "invalid api key", None);
        assert!(matches!(error, ClientError::Auth { .. }));
        assert!(!error.is_retryable());
    }

    #[test]
    fn a_required_tool_choice_is_sent_only_with_tools() {
        let settings = ProviderSettings {
            tool_choice: ToolChoiceMode::Required,
            ..ProviderSettings::default()
        };
        let client = Client::new(settings).expect("a client");

        let mut with_tools = serde_json::json!({"tools": [{"type": "function"}]});
        client.apply_tool_choice(&mut with_tools);
        assert_eq!(with_tools["tool_choice"], "required");

        let mut without_tools = serde_json::json!({"messages": []});
        client.apply_tool_choice(&mut without_tools);
        assert!(without_tools.get("tool_choice").is_none());
    }

    #[test]
    fn the_default_tool_choice_is_left_to_the_builder() {
        let client = Client::new(ProviderSettings::default()).expect("a client");
        let mut body = serde_json::json!({"tools": [{"type": "function"}], "tool_choice": "auto"});
        client.apply_tool_choice(&mut body);
        assert_eq!(body["tool_choice"], "auto");
    }

    #[test]
    fn a_retry_after_is_preserved_on_the_error() {
        let error = classify_status(429, "slow down", Some(30));
        assert_eq!(error.retry_after(), Some(Duration::from_secs(30)));
        assert!(error.is_retryable());
    }
}
