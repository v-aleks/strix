//! Settings read from the process environment.
//!
//! The Python engine resolves a `provider/model` identifier through `LiteLLM`.
//! The Rust port talks to local servers only, so it resolves the provider kind
//! itself: an explicit `STRIX_LLM_PROVIDER`, or `auto` with a probe at startup.
//! Every Python variable name is preserved so an existing setup keeps working.

use std::collections::BTreeMap;
use std::env;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::limits::{DEFAULT_OUTPUT_TOKENS, FALLBACK_CONTEXT_TOKENS};
use crate::profile::ModelProfile;
use crate::provider::{normalize_api_base, ProviderKind, ToolChoiceMode};

/// Errors raised while resolving settings from the environment.
#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    /// A variable was present but could not be parsed into the expected type.
    #[error("invalid value for {name}: {reason}")]
    InvalidValue {
        /// The offending variable.
        name: String,
        /// Why the value was rejected.
        reason: String,
    },
    /// A required variable was missing.
    #[error("{name} is required but not set")]
    Missing {
        /// The missing variable.
        name: String,
    },
    /// `STRIX_LLM_PROVIDER` named a provider the engine does not implement.
    #[error("unsupported STRIX_LLM_PROVIDER value {value:?}; use auto, llama_cpp or vllm")]
    UnsupportedProvider {
        /// The value that was supplied.
        value: String,
    },
}

/// Tool-output bounds, mirroring the Python `ContextSettings`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextSettings {
    /// Whether the engine compacts the conversation on overflow.
    pub auto_compact: bool,
    /// Tokens reserved for the model's own answer when deciding to compact.
    pub compact_buffer_tokens: u32,
    /// Tokens kept from the tail of the conversation after compaction.
    pub keep_tokens: u32,
    /// Maximum tool-output tokens handed back to the model.
    pub tool_output_max_tokens: u32,
    /// Maximum tool-output lines handed back to the model.
    pub tool_output_max_lines: u32,
    /// Maximum tool-output bytes handed back to the model.
    pub tool_output_max_bytes: u32,
}

impl Default for ContextSettings {
    fn default() -> Self {
        Self {
            auto_compact: true,
            compact_buffer_tokens: 20_000,
            keep_tokens: 8_000,
            tool_output_max_tokens: 8_000,
            tool_output_max_lines: 2_000,
            tool_output_max_bytes: 50 * 1024,
        }
    }
}

/// Budget and turn limits.
///
/// The Python engine budgets in US dollars against `LiteLLM`'s price table. A
/// local provider costs nothing, so the Rust engine budgets in tokens and
/// keeps the dollar path only for operators who price their hardware.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BudgetSettings {
    /// Maximum tokens the whole scan may consume. `None` means unlimited.
    pub max_budget_tokens: Option<u64>,
    /// Maximum number of model turns per agent.
    pub max_turns: u32,
    /// Fraction of the budget reserved for the root agent; sub-agents stop at
    /// `1 - reserve`.
    pub subagent_reserve: f64,
    /// Optional price per million input tokens, for dollar-denominated budgets.
    pub input_cost_per_mtok: Option<f64>,
    /// Optional price per million output tokens.
    pub output_cost_per_mtok: Option<f64>,
    /// Optional price per million cached input tokens.
    pub cached_input_cost_per_mtok: Option<f64>,
    /// Maximum budget in US dollars, when the operator prefers that unit.
    pub max_budget_usd: Option<f64>,
}

impl Default for BudgetSettings {
    fn default() -> Self {
        Self {
            max_budget_tokens: None,
            max_turns: 500,
            subagent_reserve: 0.10,
            input_cost_per_mtok: None,
            output_cost_per_mtok: None,
            cached_input_cost_per_mtok: None,
            max_budget_usd: None,
        }
    }
}

/// Provider connection settings for a local llama.cpp or vLLM server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderSettings {
    /// Which local server the engine talks to; `auto` probes at startup.
    pub kind: ProviderKind,
    /// Base URL of the OpenAI-compatible server, including the `/v1` prefix.
    pub api_base: String,
    /// Whether the base URL came from the environment rather than a default.
    ///
    /// An explicit base is never replaced by a probe of another address.
    pub api_base_explicit: bool,
    /// Optional API key. Local servers do not check it by default, but the
    /// field is sent when present so a reverse proxy or `--api-key` can require
    /// one.
    pub api_key: Option<String>,
    /// Model name as the server knows it.
    pub model: String,
    /// Extra headers sent with every request.
    pub extra_headers: BTreeMap<String, String>,
    /// Extra top-level JSON fields merged into every request body.
    pub extra_body: serde_json::Value,
    /// Whether streaming is used. Disable for servers with unreliable SSE.
    pub streaming: bool,
    /// Whether tool calls are forced (`required`) or left to the model.
    pub tool_choice: ToolChoiceMode,
    /// Per-request timeout in seconds.
    pub timeout_secs: u64,
    /// Timeout for the very first streamed event.
    pub stream_first_event_timeout_secs: u64,
    /// Maximum gap between two streamed events.
    pub stream_idle_timeout_secs: u64,
    /// Maximum total duration of one streamed response.
    pub stream_total_timeout_secs: u64,
    /// Timeout of a startup probe (`/health`, `/models`, `/props`, `/version`).
    pub preflight_timeout_secs: u64,
    /// Number of retries for transient provider failures.
    pub max_retries: u32,
    /// Base delay of the retry backoff, in seconds.
    pub retry_base_delay_secs: u64,
    /// Maximum delay of the retry backoff, in seconds.
    pub retry_max_delay_secs: u64,
    /// Optional PEM bundle used for HTTPS endpoints with a private CA.
    pub tls_ca_bundle: Option<PathBuf>,
    /// Profile override supplied by the operator, as JSON.
    pub profile_override: Option<serde_json::Value>,
    /// Operator override of the per-turn tool-call cap.
    pub max_tool_calls_per_turn_override: Option<usize>,
}

impl Default for ProviderSettings {
    fn default() -> Self {
        Self {
            kind: ProviderKind::Auto,
            api_base: ProviderKind::Auto.default_api_base().to_owned(),
            api_base_explicit: false,
            api_key: None,
            model: String::new(),
            extra_headers: BTreeMap::new(),
            extra_body: serde_json::Value::Null,
            streaming: true,
            tool_choice: ToolChoiceMode::Auto,
            timeout_secs: 300,
            stream_first_event_timeout_secs: 120,
            stream_idle_timeout_secs: 300,
            stream_total_timeout_secs: 600,
            preflight_timeout_secs: 30,
            max_retries: 5,
            retry_base_delay_secs: 2,
            retry_max_delay_secs: 90,
            tls_ca_bundle: None,
            profile_override: None,
            max_tool_calls_per_turn_override: None,
        }
    }
}

impl ProviderSettings {
    /// Resolve the effective model profile.
    ///
    /// The detected family profile is the baseline; provider defaults and then
    /// the operator override replace the fields they declare.
    #[must_use]
    pub fn model_profile(&self) -> ModelProfile {
        let mut profile = ModelProfile::detect(&self.model).with_provider_defaults(self.kind);
        if let Some(value) = self.profile_override.as_ref() {
            match serde_json::from_value::<ModelProfile>(value.clone()) {
                Ok(override_profile) => profile = profile.merged_with(&override_profile),
                Err(_) => {
                    tracing::warn!(
                        "STRIX_MODEL_PROFILE is not a valid profile object; using detection"
                    );
                }
            }
        }
        if let Some(cap) = self.max_tool_calls_per_turn_override {
            profile.max_tool_calls_per_turn = cap;
        }
        profile
    }

    /// The context window this provider configuration resolves to.
    #[must_use]
    pub fn context_window(&self) -> u32 {
        self.model_profile()
            .context_tokens
            .unwrap_or(FALLBACK_CONTEXT_TOKENS)
    }

    /// Every base URL worth probing, in order.
    ///
    /// An explicit base is the only candidate: the operator said where the
    /// server is, and silently trying another port would hide a typo.
    #[must_use]
    pub fn candidate_api_bases(&self) -> Vec<String> {
        if self.api_base_explicit {
            return vec![self.api_base.clone()];
        }
        self.kind
            .candidate_api_bases()
            .iter()
            .map(|base| normalize_api_base(base))
            .collect()
    }
}

/// Sandbox settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeSettings {
    /// Sandbox container image.
    pub image: String,
    /// Whether the Docker sandbox is mandatory. It always is in this product.
    pub sandbox_required: bool,
    /// Maximum number of images kept in a conversation.
    pub max_context_images: u32,
    /// Root of the workspace inside the container.
    pub workspace_root: String,
    /// Host directory mounted at `workspace_root`; `None` picks a run directory.
    pub host_workspace: Option<PathBuf>,
    /// Container memory limit in MiB.
    pub memory_limit_mb: u64,
    /// Container CPU limit, in whole cores.
    pub cpu_count: u32,
    /// Container process limit.
    pub pids_limit: i64,
    /// Proxy URL exported to the container; an empty value disables it.
    pub proxy_url: Option<String>,
    /// Host name the container uses to reach the host.
    pub host_gateway: String,
    /// Optional command that starts Caido inside the sandbox.
    pub caido_command: Option<String>,
}

impl Default for RuntimeSettings {
    fn default() -> Self {
        Self {
            image: "ghcr.io/usestrix/strix-sandbox:1.4.0".to_owned(),
            sandbox_required: true,
            max_context_images: 3,
            workspace_root: "/workspace".to_owned(),
            host_workspace: None,
            memory_limit_mb: 4_096,
            cpu_count: 2,
            pids_limit: 512,
            proxy_url: Some("http://127.0.0.1:48080".to_owned()),
            host_gateway: "host.docker.internal".to_owned(),
            caido_command: None,
        }
    }
}

/// Agent memory settings.
///
/// The store keeps every artifact a scan produces so a later scan can recall
/// what was already learned about a target. It is off by default: the engine
/// behaves exactly as before until an operator turns it on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemorySettings {
    /// Whether memory is written at all.
    pub enabled: bool,
    /// Store location: `surrealkv://…`, `mem://` or `ws://host:port`.
    ///
    /// An empty value means "alongside the run": the store lives in the run
    /// directory, so unrelated scans never share memory.
    pub url: String,
    /// Namespace the artifacts live in.
    pub namespace: String,
    /// Database inside the namespace.
    pub database: String,
    /// User for a remote store; `None` for an embedded one.
    pub user: Option<String>,
    /// Password that goes with the user.
    pub pass: Option<String>,
    /// Request timeout, seconds.
    pub timeout_secs: u64,
    /// How many events may wait in the writer queue.
    pub queue_capacity: usize,
    /// How many events are written in one round trip.
    pub batch_size: usize,
    /// Largest single field value kept, bytes.
    pub max_field_bytes: usize,
    /// Largest chunk of a tool output kept in one record, bytes.
    pub chunk_bytes: usize,
    /// How many records a recall returns.
    pub recall_limit: usize,
    /// How large the prior-knowledge briefing may grow, characters.
    pub briefing_chars: usize,
    /// Whether full tool outputs are stored at all.
    pub store_outputs: bool,
}

impl Default for MemorySettings {
    fn default() -> Self {
        Self {
            enabled: false,
            url: String::new(),
            namespace: "strix".to_owned(),
            database: "memory".to_owned(),
            user: None,
            pass: None,
            timeout_secs: 10,
            queue_capacity: 4_096,
            batch_size: 32,
            max_field_bytes: 64 * 1_024,
            chunk_bytes: 256 * 1_024,
            recall_limit: 10,
            briefing_chars: 2_000,
            store_outputs: true,
        }
    }
}

/// Full engine settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    /// Provider connection.
    pub provider: ProviderSettings,
    /// Context and compaction behaviour.
    pub context: ContextSettings,
    /// Budget and turn limits.
    pub budget: BudgetSettings,
    /// Sandbox configuration.
    pub runtime: RuntimeSettings,
    /// Agent memory store.
    pub memory: MemorySettings,
    /// Whether the LLM dedupe pass runs on every filed finding.
    pub dedupe_enabled: bool,
    /// Whether telemetry is sent. Off by default in the Rust port.
    pub telemetry_enabled: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            provider: ProviderSettings::default(),
            context: ContextSettings::default(),
            budget: BudgetSettings::default(),
            runtime: RuntimeSettings::default(),
            memory: MemorySettings::default(),
            dedupe_enabled: true,
            telemetry_enabled: false,
        }
    }
}

impl Settings {
    /// Resolve settings from the process environment.
    ///
    /// Python variable names are reused so that an existing `STRIX_LLM` /
    /// `LLM_API_BASE` setup keeps working unchanged.
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError::InvalidValue`] when a variable is present but
    /// malformed, [`SettingsError::Missing`] when `STRIX_LLM` is absent, and
    /// [`SettingsError::UnsupportedProvider`] when the provider name is unknown.
    pub fn from_env() -> Result<Self, SettingsError> {
        let mut settings = Self::default();

        let model = env::var("STRIX_LLM")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| SettingsError::Missing {
                name: "STRIX_LLM".to_owned(),
            })?;
        settings.provider.model = model;

        if let Some(raw) = env_text("STRIX_LLM_PROVIDER") {
            settings.provider.kind = ProviderKind::parse(&raw)
                .ok_or(SettingsError::UnsupportedProvider { value: raw })?;
        }

        if let Some(base) = first_env(&[
            "LLM_API_BASE",
            "LLM_BASE_URL",
            "OPENAI_BASE_URL",
            "OPENAI_API_BASE",
        ]) {
            settings.provider.api_base = normalize_api_base(&base);
            settings.provider.api_base_explicit = true;
        } else {
            let default_base = settings.provider.kind.default_api_base();
            default_base.clone_into(&mut settings.provider.api_base);
        }

        if let Some(key) = first_env(&["LLM_API_KEY", "OPENAI_API_KEY"]) {
            settings.provider.api_key = Some(key);
        }
        if let Some(raw) = env_text("LLM_EXTRA_HEADERS") {
            settings.provider.extra_headers = parse_json_map("LLM_EXTRA_HEADERS", &raw)?;
        }
        if let Some(raw) = env_text("LLM_EXTRA_BODY") {
            settings.provider.extra_body =
                serde_json::from_str(&raw).map_err(|err| SettingsError::InvalidValue {
                    name: "LLM_EXTRA_BODY".to_owned(),
                    reason: err.to_string(),
                })?;
        }
        if let Some(value) = env_text("LLM_DISABLE_STREAMING") {
            settings.provider.streaming = !truthy(&value);
        }
        if let Some(raw) = env_text("LLM_TOOL_CHOICE") {
            settings.provider.tool_choice =
                ToolChoiceMode::parse(&raw).ok_or(SettingsError::InvalidValue {
                    name: "LLM_TOOL_CHOICE".to_owned(),
                    reason: "use auto or required".to_owned(),
                })?;
        }
        if let Some(value) = env_u64("LLM_TIMEOUT")? {
            settings.provider.timeout_secs = value;
        }
        if let Some(value) = env_u64("LLM_STREAM_FIRST_EVENT_TIMEOUT")? {
            settings.provider.stream_first_event_timeout_secs = value;
        }
        if let Some(value) = env_u64("LLM_STREAM_IDLE_TIMEOUT")? {
            settings.provider.stream_idle_timeout_secs = value;
        }
        if let Some(value) = env_u64("LLM_STREAM_TOTAL_TIMEOUT")? {
            settings.provider.stream_total_timeout_secs = value;
        }
        if let Some(value) = env_u64("LLM_PREFLIGHT_TIMEOUT")? {
            settings.provider.preflight_timeout_secs = value;
        }
        if let Some(value) = env_u64("LLM_MAX_RETRIES")? {
            settings.provider.max_retries =
                u32::try_from(value).map_err(|_| SettingsError::InvalidValue {
                    name: "LLM_MAX_RETRIES".to_owned(),
                    reason: format!("{value} does not fit into 32 bits"),
                })?;
        }
        if let Some(value) = env_u64("LLM_RETRY_BASE_DELAY")? {
            settings.provider.retry_base_delay_secs = value;
        }
        if let Some(value) = env_u64("LLM_RETRY_MAX_DELAY")? {
            settings.provider.retry_max_delay_secs = value;
        }
        if let Some(value) = env_text("STRIX_TLS_CA_BUNDLE") {
            settings.provider.tls_ca_bundle = Some(PathBuf::from(value));
        }
        if let Some(value) = env_u64("LLM_MAX_TOOL_CALLS_PER_TURN")? {
            settings.provider.max_tool_calls_per_turn_override = Some(
                usize::try_from(value).map_err(|_| SettingsError::InvalidValue {
                    name: "LLM_MAX_TOOL_CALLS_PER_TURN".to_owned(),
                    reason: format!("{value} does not fit into usize"),
                })?,
            );
        }
        if let Some(value) = env_u64("STRIX_MAX_BUDGET_TOKENS")? {
            settings.budget.max_budget_tokens = Some(value);
        }
        if let Some(value) = env_f64("STRIX_MAX_BUDGET")? {
            settings.budget.max_budget_usd = Some(value);
        }
        if let Some(value) = env_u32("STRIX_MAX_TURNS")? {
            settings.budget.max_turns = value;
        }
        if let Some(value) = env_f64("STRIX_LLM_INPUT_COST_PER_MTOK")? {
            settings.budget.input_cost_per_mtok = Some(value);
        }
        if let Some(value) = env_f64("STRIX_LLM_OUTPUT_COST_PER_MTOK")? {
            settings.budget.output_cost_per_mtok = Some(value);
        }
        if let Some(value) = env_f64("STRIX_LLM_CACHED_INPUT_COST_PER_MTOK")? {
            settings.budget.cached_input_cost_per_mtok = Some(value);
        }
        if let Some(value) = env_text("STRIX_CONTEXT_AUTO_COMPACT") {
            settings.context.auto_compact = truthy(&value);
        }
        if let Some(value) = env_u32("STRIX_CONTEXT_KEEP_TOKENS")? {
            settings.context.keep_tokens = value;
        }
        if let Some(value) = env_u32("STRIX_CONTEXT_BUFFER_TOKENS")? {
            settings.context.compact_buffer_tokens = value;
        }
        if let Some(value) = env_u32("STRIX_TOOL_OUTPUT_MAX_TOKENS")? {
            settings.context.tool_output_max_tokens = value;
        }
        if let Some(value) = env_u32("STRIX_TOOL_OUTPUT_MAX_LINES")? {
            settings.context.tool_output_max_lines = value;
        }
        if let Some(value) = env_u32("STRIX_TOOL_OUTPUT_MAX_BYTES")? {
            settings.context.tool_output_max_bytes = value;
        }
        if let Some(value) = env_text("STRIX_IMAGE") {
            settings.runtime.image = value;
        }
        if let Some(value) = env_u32("STRIX_MAX_CONTEXT_IMAGES")? {
            settings.runtime.max_context_images = value;
        }
        if let Some(value) = env_text("STRIX_HOST_WORKSPACE") {
            settings.runtime.host_workspace = Some(PathBuf::from(value));
        }
        if let Some(value) = env_u64("STRIX_SANDBOX_MEMORY_MB")? {
            settings.runtime.memory_limit_mb = value;
        }
        if let Some(value) = env_u32("STRIX_SANDBOX_CPUS")? {
            settings.runtime.cpu_count = value.max(1);
        }
        if let Some(value) = env_u64("STRIX_SANDBOX_PIDS")? {
            settings.runtime.pids_limit = i64::try_from(value).unwrap_or(i64::MAX);
        }
        if let Ok(raw) = env::var("STRIX_PROXY_URL") {
            let value = raw.trim();
            // An empty value explicitly disables the proxy exported into the
            // sandbox, which is useful for a sandbox used without Caido.
            settings.runtime.proxy_url = (!value.is_empty() && !value.eq_ignore_ascii_case("none"))
                .then(|| value.to_owned());
        }
        if let Some(value) = env_text("STRIX_HOST_GATEWAY") {
            settings.runtime.host_gateway = value;
        }
        if let Some(value) = env_text("STRIX_CAIDO_COMMAND") {
            settings.runtime.caido_command = Some(value);
        }
        if let Some(value) = env_text("STRIX_DEDUPE_ENABLED") {
            settings.dedupe_enabled = truthy(&value);
        }
        if let Some(value) = env_text("STRIX_TELEMETRY") {
            settings.telemetry_enabled = truthy(&value);
        }
        if let Some(value) = env_text("STRIX_MODEL_PROFILE") {
            settings.provider.profile_override = Some(parse_profile_override(&value));
        }
        if let Some(value) = env_text("STRIX_MEMORY_ENABLED") {
            settings.memory.enabled = truthy(&value);
        }
        if let Some(value) = env_text("STRIX_MEMORY_URL") {
            settings.memory.url = value;
        }
        if let Some(value) = env_text("STRIX_MEMORY_USER") {
            settings.memory.user = Some(value);
        }
        if let Some(value) = env_text("STRIX_MEMORY_PASS") {
            settings.memory.pass = Some(value);
        }
        if let Some(value) = env_text("STRIX_MEMORY_NAMESPACE") {
            settings.memory.namespace = value;
        }
        if let Some(value) = env_text("STRIX_MEMORY_DATABASE") {
            settings.memory.database = value;
        }
        if let Some(value) = env_u64("STRIX_MEMORY_TIMEOUT_SECS")? {
            settings.memory.timeout_secs = value;
        }
        if let Some(value) = env_u64("STRIX_MEMORY_QUEUE_CAPACITY")? {
            settings.memory.queue_capacity = usize::try_from(value).unwrap_or(usize::MAX);
        }
        if let Some(value) = env_u64("STRIX_MEMORY_BATCH_SIZE")? {
            settings.memory.batch_size = usize::try_from(value).unwrap_or(usize::MAX);
        }
        if let Some(value) = env_u64("STRIX_MEMORY_MAX_FIELD_BYTES")? {
            settings.memory.max_field_bytes = usize::try_from(value).unwrap_or(usize::MAX);
        }
        if let Some(value) = env_u64("STRIX_MEMORY_CHUNK_BYTES")? {
            settings.memory.chunk_bytes = usize::try_from(value).unwrap_or(usize::MAX);
        }
        if let Some(value) = env_u64("STRIX_MEMORY_RECALL_LIMIT")? {
            settings.memory.recall_limit = usize::try_from(value).unwrap_or(usize::MAX);
        }
        if let Some(value) = env_u64("STRIX_MEMORY_BRIEFING_CHARS")? {
            settings.memory.briefing_chars = usize::try_from(value).unwrap_or(usize::MAX);
        }
        if let Some(value) = env_text("STRIX_MEMORY_STORE_OUTPUTS") {
            settings.memory.store_outputs = truthy(&value);
        }

        Ok(settings)
    }

    /// Resolve the effective model profile.
    #[must_use]
    pub fn model_profile(&self) -> ModelProfile {
        self.provider.model_profile()
    }

    /// Context window in tokens.
    #[must_use]
    pub fn context_window(&self) -> u32 {
        self.provider.context_window()
    }

    /// Maximum output tokens per turn.
    #[must_use]
    pub fn output_limit(&self) -> u32 {
        self.model_profile()
            .max_output_tokens
            .unwrap_or(DEFAULT_OUTPUT_TOKENS)
    }

    /// The settings as a JSON object with every secret redacted.
    ///
    /// Used by `strix doctor`: an operator sees the exact configuration the
    /// engine resolved without the API key ever reaching a terminal or a log.
    #[must_use]
    pub fn describe_redacted(&self) -> serde_json::Value {
        let mut profile =
            serde_json::to_value(self.model_profile()).unwrap_or(serde_json::Value::Null);
        if let Some(object) = profile.as_object_mut() {
            if let Some(value) = object
                .get("temperature")
                .and_then(serde_json::Value::as_f64)
            {
                object.insert(
                    "temperature".to_owned(),
                    serde_json::json!((value * 100.0).round() / 100.0),
                );
            }
        }
        serde_json::json!({
            "provider": {
                "kind": self.provider.kind.as_str(),
                "api_base": self.provider.api_base,
                "api_key": if self.provider.api_key.is_some() { "set" } else { "unset" },
                "model": self.provider.model,
                "streaming": self.provider.streaming,
                "tool_choice": self.provider.tool_choice.as_str(),
                "timeout_secs": self.provider.timeout_secs,
                "preflight_timeout_secs": self.provider.preflight_timeout_secs,
                "retries": self.provider.max_retries,
                "tls_ca_bundle": self.provider.tls_ca_bundle.as_ref().map(|path| path.display().to_string()),
                "extra_headers": self.provider.extra_headers.keys().collect::<Vec<_>>(),
                "profile": profile,
            },
            "context": self.context,
            "budget": self.budget,
            "runtime": self.runtime,
            "memory": {
                "enabled": self.memory.enabled,
                "url": self.memory.url,
                "namespace": self.memory.namespace,
                "database": self.memory.database,
                "user": self.memory.user.as_deref().unwrap_or("unset"),
                "pass": if self.memory.pass.is_some() { "set" } else { "unset" },
                "timeout_secs": self.memory.timeout_secs,
                "queue_capacity": self.memory.queue_capacity,
                "batch_size": self.memory.batch_size,
                "max_field_bytes": self.memory.max_field_bytes,
                "chunk_bytes": self.memory.chunk_bytes,
                "recall_limit": self.memory.recall_limit,
                "briefing_chars": self.memory.briefing_chars,
                "store_outputs": self.memory.store_outputs,
            },
            "dedupe_enabled": self.dedupe_enabled,
            "telemetry_enabled": self.telemetry_enabled,
        })
    }
}

/// Read a non-empty environment variable as text.
fn env_text(name: &str) -> Option<String> {
    env::var(name).ok().filter(|value| !value.trim().is_empty())
}

/// Read an environment variable as an unsigned integer.
fn env_u64(name: &str) -> Result<Option<u64>, SettingsError> {
    env_text(name).map(|raw| parse_u64(name, &raw)).transpose()
}

/// Read an environment variable as a 32-bit unsigned integer.
fn env_u32(name: &str) -> Result<Option<u32>, SettingsError> {
    env_text(name)
        .map(|raw| {
            parse_u64(name, &raw).and_then(|value| {
                u32::try_from(value).map_err(|_| SettingsError::InvalidValue {
                    name: name.to_owned(),
                    reason: format!("{value} does not fit into 32 bits"),
                })
            })
        })
        .transpose()
}

/// Read an environment variable as a floating-point number.
fn env_f64(name: &str) -> Result<Option<f64>, SettingsError> {
    env_text(name).map(|raw| parse_f64(name, &raw)).transpose()
}

fn first_env(names: &[&str]) -> Option<String> {
    names
        .iter()
        .find_map(|name| env::var(name).ok().filter(|value| !value.trim().is_empty()))
}

fn truthy(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn parse_u64(name: &str, raw: &str) -> Result<u64, SettingsError> {
    raw.trim()
        .parse::<u64>()
        .map_err(|err| SettingsError::InvalidValue {
            name: name.to_owned(),
            reason: err.to_string(),
        })
}

fn parse_f64(name: &str, raw: &str) -> Result<f64, SettingsError> {
    raw.trim()
        .parse::<f64>()
        .map_err(|err| SettingsError::InvalidValue {
            name: name.to_owned(),
            reason: err.to_string(),
        })
}

fn parse_json_map(name: &str, raw: &str) -> Result<BTreeMap<String, String>, SettingsError> {
    let parsed: serde_json::Value =
        serde_json::from_str(raw).map_err(|err| SettingsError::InvalidValue {
            name: name.to_owned(),
            reason: err.to_string(),
        })?;
    let object = parsed
        .as_object()
        .ok_or_else(|| SettingsError::InvalidValue {
            name: name.to_owned(),
            reason: "expected a JSON object".to_owned(),
        })?;
    object
        .iter()
        .map(|(key, value)| {
            let text = match value {
                serde_json::Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            Ok((key.clone(), text))
        })
        .collect()
}

fn parse_profile_override(raw: &str) -> serde_json::Value {
    let trimmed = raw.trim();
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) {
        return value;
    }
    // A bare family name selects the built-in heuristics for that family.
    let profile = ModelProfile::detect(trimmed);
    serde_json::to_value(profile).unwrap_or(serde_json::Value::Null)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn truthy_parsing() {
        assert!(truthy("1"));
        assert!(truthy("TRUE"));
        assert!(truthy("yes"));
        assert!(!truthy("0"));
        assert!(!truthy(""));
    }

    #[test]
    fn profile_override_from_family_name() {
        let value = parse_profile_override("gemma");
        let profile = serde_json::from_value::<ModelProfile>(value).unwrap();
        assert_eq!(profile.family, "gemma");
    }

    #[test]
    fn a_redacted_description_hides_the_key() {
        let mut settings = Settings::default();
        settings.provider.api_key = Some("sk-secret".to_owned());
        let described = settings.describe_redacted();
        assert_eq!(described["provider"]["api_key"], "set");
        assert!(!described.to_string().contains("sk-secret"));
    }

    #[test]
    fn an_explicit_base_is_the_only_probe_candidate() {
        let settings = ProviderSettings {
            api_base: "http://127.0.0.1:9000/v1".to_owned(),
            api_base_explicit: true,
            ..ProviderSettings::default()
        };
        assert_eq!(
            settings.candidate_api_bases(),
            vec!["http://127.0.0.1:9000/v1".to_owned()]
        );
    }

    #[test]
    fn an_auto_base_probes_both_defaults() {
        let settings = ProviderSettings {
            api_base_explicit: false,
            ..ProviderSettings::default()
        };
        assert_eq!(settings.candidate_api_bases().len(), 2);
    }

    #[test]
    fn the_per_turn_cap_override_wins_over_the_profile() {
        let mut settings = Settings::default();
        settings.provider.model = "gemma-3-27b".to_owned();
        settings.provider.max_tool_calls_per_turn_override = Some(4);
        assert_eq!(settings.model_profile().max_tool_calls_per_turn, 4);
    }

    #[test]
    fn vllm_gets_server_generated_ids() {
        let mut settings = Settings::default();
        settings.provider.kind = ProviderKind::Vllm;
        settings.provider.model = "qwen3-coder".to_owned();
        assert_eq!(
            settings.model_profile().tool_call_id_mode,
            crate::profile::ToolCallIdMode::Server
        );
    }
}
