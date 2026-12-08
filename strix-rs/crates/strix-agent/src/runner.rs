//! The agent loop: model → tool calls → tool results → model.
//!
//! The Python engine delegates this loop to `openai-agents`. The Rust port
//! owns it. One run is a bounded sequence of turns: each turn asks the model for
//! the next action, executes every tool call it requested, appends the results
//! and continues until the model answers without calls, a terminal tool fires,
//! the turn limit is reached or the token budget is exhausted.

use std::collections::HashSet;
use std::sync::Arc;

use serde_json::Value;
use strix_config::{ModelProfile, Settings};
use strix_llm::tool_calls::{describe_malformed_arguments, MALFORMED_ARGUMENTS_KEY};
use strix_llm::util::now_iso8601;
use strix_llm::{sanitize_calls, ChatMessage, ChatRequest, Client, ClientError, ToolCall, Usage};
use strix_memory::{MemoryEvent, MemorySink, MessageRecord, ToolCallRecord};
use strix_tools::{
    coerce_arguments, is_query_tool, OutputLimits, Terminal, ToolContext, ToolRegistry,
    ToolResponse,
};

use crate::budget::Budget;
use crate::compaction;
use crate::control::{AgentControl, ControlCommand};
use crate::prompt::system_prompt;
use crate::sessions::SessionStore;

/// Why the loop stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// The model answered without requesting a tool.
    Completed,
    /// `finish_scan` reported success.
    ScanFinished,
    /// `wait_for_user` parked the run.
    WaitForUser,
    /// The turn limit was reached.
    MaxTurns,
    /// The token budget was exhausted.
    BudgetExhausted,
    /// The provider call failed.
    ProviderError,
    /// The model produced neither text nor a tool call.
    EmptyResponse,
    /// The operator stopped the run.
    Cancelled,
}

impl StopReason {
    /// The stable name used in CLI output and tests.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::ScanFinished => "scan_finished",
            Self::WaitForUser => "wait_for_user",
            Self::MaxTurns => "max_turns",
            Self::BudgetExhausted => "budget_exhausted",
            Self::ProviderError => "provider_error",
            Self::EmptyResponse => "empty_response",
            Self::Cancelled => "cancelled",
        }
    }

    /// Whether the run ended without failing.
    #[must_use]
    pub fn is_clean(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::ScanFinished | Self::WaitForUser
        )
    }
}

/// Configuration for one agent.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentConfig {
    /// The system prompt.
    pub system_prompt: String,
    /// Maximum model turns.
    pub max_turns: u32,
    /// Maximum tokens for the whole run; `None` is unlimited.
    pub max_budget_tokens: Option<u64>,
    /// Whether a user is attached (enables `wait_for_user`).
    pub interactive: bool,
    /// Result bounds applied to every tool output.
    pub output_limits: OutputLimits,
    /// The context window the conversation must fit into.
    pub context_tokens: u32,
}

impl AgentConfig {
    /// Build a configuration from the engine settings.
    #[must_use]
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            system_prompt: system_prompt(false, None),
            max_turns: settings.budget.max_turns,
            max_budget_tokens: settings.budget.max_budget_tokens,
            interactive: false,
            output_limits: OutputLimits {
                max_lines: usize::try_from(settings.context.tool_output_max_lines)
                    .unwrap_or(usize::MAX),
                max_bytes: usize::try_from(settings.context.tool_output_max_bytes)
                    .unwrap_or(usize::MAX),
            },
            context_tokens: settings.context_window(),
        }
    }

    /// Override the system prompt.
    #[must_use]
    pub fn with_system_prompt(mut self, prompt: impl Into<String>) -> Self {
        self.system_prompt = prompt.into();
        self
    }

    /// Override the turn limit.
    #[must_use]
    pub fn with_max_turns(mut self, max_turns: u32) -> Self {
        self.max_turns = max_turns;
        self
    }

    /// Override the token budget.
    #[must_use]
    pub fn with_budget(mut self, tokens: Option<u64>) -> Self {
        self.max_budget_tokens = tokens;
        self
    }

    /// Mark the run interactive.
    #[must_use]
    pub fn interactive(mut self, interactive: bool) -> Self {
        self.interactive = interactive;
        self
    }

    /// Override the context window (normally taken from the server preflight).
    #[must_use]
    pub fn with_context_tokens(mut self, context_tokens: u32) -> Self {
        self.context_tokens = context_tokens;
        self
    }
}

/// What the caller observes while the loop runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentEvent {
    /// A new model turn started (zero-based).
    TurnStarted(u32),
    /// The model wrote plain text.
    AssistantText(String),
    /// The model requested a tool call.
    ToolCall {
        /// The tool name.
        name: String,
        /// The raw argument string.
        arguments: String,
    },
    /// A tool produced a result.
    ToolResult {
        /// The tool name.
        name: String,
        /// Whether the call succeeded.
        success: bool,
        /// The model-facing content.
        content: String,
    },
    /// Token usage after one model response.
    Usage(Usage),
    /// A steering message was accepted.
    Steered {
        /// The operator's message.
        text: String,
    },
    /// The conversation was compacted.
    Compacted {
        /// Messages before compaction.
        before: usize,
        /// Messages after compaction.
        after: usize,
    },
}

/// A sink for [`AgentEvent`].
pub type EventSink<'a> = &'a (dyn Fn(&AgentEvent) + Send + Sync);

/// The result of one run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOutcome {
    /// Why the loop stopped.
    pub stop: StopReason,
    /// How many model turns ran.
    pub turns: u32,
    /// Token usage across the run.
    pub usage: Usage,
    /// Tokens accounted against the budget.
    pub budget_used: u64,
    /// The final assistant text or terminal tool result.
    pub final_text: Option<String>,
    /// The provider error, when the run stopped on one.
    pub error: Option<String>,
}

struct SessionHandle {
    store: SessionStore,
    id: String,
}

/// One running agent with its conversation and budget.
pub struct Agent {
    client: Client,
    settings: Settings,
    registry: ToolRegistry,
    config: AgentConfig,
    messages: Vec<ChatMessage>,
    budget: Budget,
    usage: Usage,
    session: Option<SessionHandle>,
    agent_id: Option<String>,
    agent_depth: u32,
    control: Option<crate::control::AgentControl>,
    /// Where the run's artifacts are mirrored, when memory is enabled.
    memory: Option<Arc<dyn MemorySink>>,
    /// The run this agent belongs to.
    run_id: Option<String>,
    /// How many messages this agent has produced, for their position.
    position: usize,
}

impl Agent {
    /// Build an agent. The registry starts with the core tools.
    #[must_use]
    pub fn new(client: Client, settings: Settings, config: AgentConfig) -> Self {
        let registry = ToolRegistry::core().with_limits(config.output_limits);
        let budget = Budget::new(config.max_budget_tokens);
        Self {
            client,
            settings,
            registry,
            config,
            messages: Vec::new(),
            budget,
            usage: Usage::default(),
            session: None,
            agent_id: None,
            agent_depth: 0,
            control: None,
            memory: None,
            run_id: None,
            position: 0,
        }
    }

    /// Extend a finite budget and let the caller resume the same conversation.
    pub fn extend_budget(&mut self, additional: u64) {
        self.budget.extend(additional);
        if let Some(limit) = self.budget.limit() {
            self.config.max_budget_tokens = Some(limit);
        }
    }

    /// Attach a cooperative control channel.
    #[must_use]
    pub fn with_control(mut self, control: crate::control::AgentControl) -> Self {
        self.control = Some(control);
        self
    }

    /// Attach the agent to a graph node.
    #[must_use]
    pub fn with_agent_identity(mut self, id: impl Into<String>, depth: u32) -> Self {
        self.agent_id = Some(id.into());
        self.agent_depth = depth;
        self
    }

    /// Mirror the agent's work into the memory store.
    ///
    /// Without a sink the agent behaves exactly as before: memory is an
    /// addition to the engine, never a condition for running it.
    #[must_use]
    pub fn with_memory(mut self, sink: Arc<dyn MemorySink>, run_id: impl Into<String>) -> Self {
        self.memory = Some(sink);
        self.run_id = Some(run_id.into());
        self
    }

    /// Use a custom registry.
    #[must_use]
    pub fn with_registry(mut self, registry: ToolRegistry) -> Self {
        self.registry = registry.with_limits(self.config.output_limits);
        self
    }

    /// Continue a previously stored conversation.
    #[must_use]
    pub fn with_messages(mut self, messages: Vec<ChatMessage>) -> Self {
        self.messages = messages;
        self
    }

    /// Persist the conversation to a session store.
    #[must_use]
    pub fn with_session(mut self, store: SessionStore, session_id: impl Into<String>) -> Self {
        self.session = Some(SessionHandle {
            store,
            id: session_id.into(),
        });
        self
    }

    /// The session this agent writes to, when any.
    #[must_use]
    pub fn session_id(&self) -> Option<&str> {
        self.session.as_ref().map(|session| session.id.as_str())
    }

    /// The conversation so far, including the system prompt.
    #[must_use]
    pub fn messages(&self) -> &[ChatMessage] {
        &self.messages
    }

    /// The token budget in use.
    #[must_use]
    pub fn budget(&self) -> &Budget {
        &self.budget
    }

    /// Run until a stop condition. `input` is appended as a user message.
    pub async fn run(&mut self, input: ChatMessage, sink: EventSink<'_>) -> RunOutcome {
        if self.messages.is_empty() {
            let system = ChatMessage::system(self.config.system_prompt.clone());
            self.push_message(system);
        }
        self.push_message(input);

        let profile = self.settings.model_profile();
        let tools = self.registry.schemas();
        let mut turns = 0_u32;
        let mut empty_retry = false;

        loop {
            if let Some(stop) = self.service_control(sink).await {
                return self.outcome(stop, turns, None, None);
            }
            if turns >= self.config.max_turns {
                return self.outcome(StopReason::MaxTurns, turns, None, None);
            }
            if self.budget.is_exhausted() {
                return self.outcome(StopReason::BudgetExhausted, turns, None, None);
            }

            sink(&AgentEvent::TurnStarted(turns));
            if self.settings.context.auto_compact {
                self.compact_conversation(false, sink).await;
            }

            let request = self.build_request(&tools, &profile);
            let mut response = self.client.chat_completions_streamed(&request).await;
            // A provider that types the overflow gets one forced compaction and
            // one retry; otherwise the turn fails as before.
            if matches!(&response, Err(ClientError::ContextOverflow { .. }))
                && self.compact_conversation(true, sink).await
            {
                let retry = self.build_request(&tools, &profile);
                response = self.client.chat_completions_streamed(&retry).await;
            }
            let response = match response {
                Ok(response) => response,
                Err(error) => {
                    return self.outcome(
                        StopReason::ProviderError,
                        turns,
                        None,
                        Some(error.to_string()),
                    );
                }
            };
            self.budget.record(&response.usage);
            self.usage.prompt_tokens += response.usage.prompt_tokens;
            self.usage.completion_tokens += response.usage.completion_tokens;
            self.usage.total_tokens += response.usage.total_tokens;
            sink(&AgentEvent::Usage(self.usage));
            turns += 1;

            let Some(choice) = response.first_choice() else {
                return self.outcome(
                    StopReason::ProviderError,
                    turns,
                    None,
                    Some("the provider returned no choices".to_owned()),
                );
            };
            let mut assistant = choice.message.clone();
            if let Some(text) = assistant.content.as_str() {
                if !text.is_empty() {
                    sink(&AgentEvent::AssistantText(text.to_owned()));
                }
            }

            let calls = response.tool_calls().to_vec();
            if calls.is_empty() {
                let final_text = assistant.content.as_str().map(str::to_owned);
                self.push_message(assistant);
                if final_text.as_deref().unwrap_or("").trim().is_empty() {
                    let finish = choice.finish_reason.clone();
                    if !empty_retry {
                        // Local models sometimes burn the whole completion on
                        // reasoning or emit an empty body when the request is
                        // at the context edge. Compact once and give the model
                        // one chance to continue before declaring failure.
                        empty_retry = true;
                        self.compact_conversation(true, sink).await;
                        self.push_message(ChatMessage::user(
                            "Your previous response was empty. Continue the scan: either call a                              tool, or call finish_scan with the final report. Do not return an                              empty message.",
                        ));
                        continue;
                    }
                    return self.outcome(
                        StopReason::EmptyResponse,
                        turns,
                        None,
                        Some(format!(
                            "the model returned neither text nor tool calls (finish_reason={finish:?})"
                        )),
                    );
                }
                return self.outcome(StopReason::Completed, turns, final_text, None);
            }

            let (cleaned, _report) = sanitize_calls(
                &calls,
                profile.tool_call_id_mode,
                self.history_ids(),
                profile.max_tool_calls_per_turn,
            );
            assistant.tool_calls = Some(cleaned.clone());
            self.push_message(assistant);

            let context = ToolContext {
                interactive: self.config.interactive,
                agent_id: self.agent_id.clone(),
                agent_depth: self.agent_depth,
            };
            for call in &cleaned {
                if let Some(stop) = self.service_control(sink).await {
                    return self.outcome(stop, turns, None, None);
                }
                let response = self.invoke(call, &context, sink).await;
                self.push_message(ChatMessage::tool_result(
                    &call.id,
                    call.name(),
                    &response.content,
                ));
                if let Some(terminal) = response.terminal {
                    let stop = match terminal {
                        Terminal::ScanFinished => StopReason::ScanFinished,
                        Terminal::WaitForUser => StopReason::WaitForUser,
                    };
                    return self.outcome(stop, turns, Some(response.content), None);
                }
            }
        }
    }

    fn build_request(&self, tools: &[Value], profile: &ModelProfile) -> ChatRequest {
        ChatRequest {
            model: self.settings.provider.model.clone(),
            messages: self.messages.clone(),
            tools: Some(tools.to_vec()),
            parallel_tool_calls: profile.supports_parallel_tool_calls,
            stream: false,
            max_tokens: None,
        }
    }

    fn push_message(&mut self, message: ChatMessage) {
        if let Some(session) = self.session.as_mut() {
            if let Err(error) = session
                .store
                .append(&session.id, std::slice::from_ref(&message))
            {
                tracing::warn!("cannot persist a session message: {error}");
            }
        }
        self.record_message(&message);
        self.messages.push(message);
    }

    /// Mirror one message into the memory store.
    ///
    /// The store is written through a queue, so this never waits for the
    /// database and never fails the turn.
    fn record_message(&mut self, message: &ChatMessage) {
        let Some(sink) = self.memory.clone() else {
            return;
        };
        let Some(run_id) = self.run_id.clone() else {
            return;
        };
        let position = self.position;
        self.position += 1;
        let agent_id = self
            .agent_id
            .clone()
            .unwrap_or_else(|| "unknown".to_owned());
        let content = match &message.content {
            serde_json::Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        let tool_calls = message.tool_calls.as_ref().map(|calls| {
            calls
                .iter()
                .map(|call| serde_json::json!({"id": call.id, "name": call.function.name}))
                .collect::<Vec<_>>()
        });
        sink.record(MemoryEvent::Message(MessageRecord {
            run_id,
            session_id: self.agent_id.clone().unwrap_or_else(|| "agent".to_owned()),
            agent_id,
            position,
            role: message.role.clone(),
            content,
            tool_calls,
            token_count: 0,
            created_at: now_iso8601(),
        }));
    }

    /// Apply pending control commands and wait while paused.
    async fn service_control(&mut self, sink: EventSink<'_>) -> Option<StopReason> {
        loop {
            let commands = self
                .control
                .as_mut()
                .map(AgentControl::drain)
                .unwrap_or_default();
            for command in commands {
                match command {
                    ControlCommand::Stop => return Some(StopReason::Cancelled),
                    ControlCommand::Steer(text) => {
                        self.push_message(ChatMessage::user(text.clone()));
                        sink(&AgentEvent::Steered { text });
                    }
                    ControlCommand::Pause | ControlCommand::Resume => {}
                }
            }
            let paused = self.control.as_ref().is_some_and(AgentControl::is_paused);
            if !paused {
                return None;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    /// Compact the conversation when it outgrows the context window.
    async fn compact_conversation(&mut self, force: bool, sink: EventSink<'_>) -> bool {
        let config = self.config.compaction(&self.settings);
        let system = self
            .messages
            .first()
            .filter(|message| message.role == "system")
            .cloned();
        let conversation: Vec<ChatMessage> = if system.is_some() {
            self.messages[1..].to_vec()
        } else {
            self.messages.clone()
        };
        if !force && !compaction::needs_compaction(&conversation, &config) {
            return false;
        }
        let Some(result) = compaction::compact(
            &self.client,
            &self.settings.provider.model,
            &conversation,
            &config,
        )
        .await
        else {
            return false;
        };

        let mut rebuilt = Vec::new();
        if let Some(system) = system {
            rebuilt.push(system);
        }
        rebuilt.extend(result.conversation);
        self.messages = rebuilt;
        if let Some(session) = self.session.as_mut() {
            if let Err(error) = session.store.replace(&session.id, &self.messages) {
                tracing::warn!("cannot persist the compacted session: {error}");
            }
            if let Err(error) = session.store.record_compaction(
                &session.id,
                result.before,
                result.after,
                &result.summary,
            ) {
                tracing::warn!("cannot record the compaction: {error}");
            }
        }
        sink(&AgentEvent::Compacted {
            before: result.before,
            after: result.after,
        });
        true
    }

    /// Execute one tool call, turning every failure into a model-visible result.
    async fn invoke(
        &self,
        call: &ToolCall,
        context: &ToolContext,
        sink: EventSink<'_>,
    ) -> ToolResponse {
        sink(&AgentEvent::ToolCall {
            name: call.name().to_owned(),
            arguments: call.arguments().to_owned(),
        });

        let response = self.execute_call(call, context).await;
        sink(&AgentEvent::ToolResult {
            name: call.name().to_owned(),
            success: response.success,
            content: response.content.clone(),
        });
        self.record_tool_call(call, &response);
        response
    }

    /// Mirror one tool call into the memory store.
    ///
    /// The arguments and the result are the two halves of what the agent
    /// learned; both are stored so a later scan can search for either.
    fn record_tool_call(&self, call: &ToolCall, response: &ToolResponse) {
        let Some(sink) = self.memory.clone() else {
            return;
        };
        let Some(run_id) = self.run_id.clone() else {
            return;
        };
        let agent_id = self
            .agent_id
            .clone()
            .unwrap_or_else(|| "unknown".to_owned());
        let content = response.content.clone();
        let tool_call_id = if call.id.is_empty() {
            call.name().to_owned()
        } else {
            call.id.clone()
        };
        sink.record(MemoryEvent::ToolCall(ToolCallRecord {
            run_id,
            agent_id,
            tool_call_id,
            name: call.name().to_owned(),
            arguments: call.arguments().to_owned(),
            result_preview: content.chars().take(2_000).collect(),
            output_ref: None,
            output_bytes: content.len(),
            success: response.success,
            duration_ms: None,
            created_at: now_iso8601(),
        }));
    }

    async fn execute_call(&self, call: &ToolCall, context: &ToolContext) -> ToolResponse {
        // The hygiene pass repairs a truncated argument string into a JSON
        // object carrying the original under `malformed_arguments`. Such a
        // call was never executed, and the model must re-issue it.
        if let Ok(Value::Object(args)) = serde_json::from_str::<Value>(call.arguments()) {
            if let Some(original) = args.get(MALFORMED_ARGUMENTS_KEY).and_then(Value::as_str) {
                let message =
                    describe_malformed_arguments(call.name(), original).unwrap_or_else(|| {
                        format!(
                            "{}: the tool call was not executed because its arguments were \
                             malformed. Re-issue the call with complete, valid JSON arguments.",
                            call.name()
                        )
                    });
                return ToolResponse::error(message);
            }
        }
        if let Some(message) = describe_malformed_arguments(call.name(), call.arguments()) {
            return ToolResponse::error(message);
        }
        let Some(spec) = self.registry.spec(call.name()) else {
            return ToolResponse::error(format!(
                "Unknown tool `{}`. Available tools: {}.",
                call.name(),
                self.registry.names().join(", ")
            ));
        };

        let raw = if call.arguments().trim().is_empty() {
            "{}"
        } else {
            call.arguments()
        };
        let coerced = coerce_arguments(raw, &spec.parameters, is_query_tool(call.name()));
        let Ok(Value::Object(args)) = serde_json::from_str::<Value>(&coerced) else {
            return ToolResponse::error(format!(
                "{}: arguments must be a JSON object; got {:?}. Re-issue the call with valid JSON.",
                call.name(),
                coerced
            ));
        };

        let missing = missing_required_arguments(spec, &args);
        if !missing.is_empty() {
            return ToolResponse::error(format!(
                "{}: missing required argument(s): {}. Re-issue the call with every required field.",
                call.name(),
                missing.join(", ")
            ));
        }

        self.registry
            .execute(call.name(), &Value::Object(args), context)
            .await
    }

    fn history_ids(&self) -> HashSet<String> {
        self.messages
            .iter()
            .flat_map(|message| message.tool_calls.iter().flatten())
            .map(|call| call.id.clone())
            .collect()
    }

    fn outcome(
        &self,
        stop: StopReason,
        turns: u32,
        final_text: Option<String>,
        error: Option<String>,
    ) -> RunOutcome {
        RunOutcome {
            stop,
            turns,
            usage: self.usage,
            budget_used: self.budget.used(),
            final_text,
            error,
        }
    }
}

fn missing_required_arguments<'a>(
    spec: &'a strix_tools::ToolSpec,
    args: &serde_json::Map<String, Value>,
) -> Vec<&'a str> {
    spec.required()
        .into_iter()
        .filter(|field| {
            args.get(*field).is_none_or(|value| {
                value.is_null()
                    && !spec
                        .argument_schema(field)
                        .is_some_and(strix_tools::coerce::allows_null)
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn clean_stops_are_reported_as_such() {
        assert!(StopReason::Completed.is_clean());
        assert!(StopReason::ScanFinished.is_clean());
        assert!(!StopReason::EmptyResponse.is_clean());
        assert!(!StopReason::MaxTurns.is_clean());
        assert!(!StopReason::ProviderError.is_clean());
    }

    #[test]
    fn a_nullable_required_argument_may_be_null() {
        let spec = strix_tools::ToolSpec::new(
            "list_todos",
            "test",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "status": {"anyOf": [{"type": "string"}, {"type": "null"}]},
                    "priority": {"anyOf": [{"type": "string"}, {"type": "null"}]}
                },
                "required": ["status", "priority"]
            }),
        );
        let args = serde_json::json!({"status": null, "priority": null});
        let Value::Object(args) = args else {
            panic!("an object");
        };
        assert_eq!(missing_required_arguments(&spec, &args), [] as [&str; 0]);

        let missing = serde_json::json!({});
        let Value::Object(missing) = missing else {
            panic!("an object");
        };
        let missing = missing_required_arguments(&spec, &missing);
        assert_eq!(missing.len(), 2);
    }

    #[test]
    fn a_required_non_nullable_argument_may_not_be_null() {
        let spec = strix_tools::ToolSpec::new(
            "create_todo",
            "test",
            serde_json::json!({
                "type": "object",
                "properties": {"todos": {"type": "string"}},
                "required": ["todos"]
            }),
        );
        let Value::Object(args) = serde_json::json!({"todos": null}) else {
            panic!("an object");
        };
        assert_eq!(missing_required_arguments(&spec, &args), vec!["todos"]);
    }

    #[test]
    fn the_default_config_takes_limits_from_settings() {
        let settings = Settings::default();
        let config = AgentConfig::from_settings(&settings);
        assert_eq!(config.max_turns, settings.budget.max_turns);
        assert_eq!(config.max_budget_tokens, None);
        assert!(!config.interactive);
    }
}
