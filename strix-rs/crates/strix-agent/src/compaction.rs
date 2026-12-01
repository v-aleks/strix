//! Conversation compaction.
//!
//! Port of `strix/llm/compaction.py` without `LiteLLM` and without the session
//! abstraction: older turns are serialized into one structured summary, the
//! recent tail is kept verbatim, and the split never leaves a tool call without
//! its result. The summary is a normal model call and can fail; a failed
//! compaction leaves the conversation untouched.

use strix_llm::tokenize::estimate_tokens;
use strix_llm::{ChatMessage, ChatRequest, Client, LlmCallContext};

use crate::runner::AgentConfig;

/// The tag the checkpoint starts with.
pub const CHECKPOINT_TAG: &str = "<conversation-checkpoint>";
/// The smallest conversation worth compacting.
pub const MIN_MESSAGES: usize = 6;
/// Maximum tokens a summary may generate.
pub const SUMMARY_MAX_TOKENS: u32 = 4_096;
/// Tool output is truncated to this many characters inside the summary prompt.
pub const TOOL_OUTPUT_MAX_CHARS: usize = 2_000;
const HEAD_TRUNCATED_MARKER: &str =
    "\n\n[... older conversation omitted to fit the summary request ...]\n\n";

const SUMMARY_INSTRUCTIONS: &str = r#"You are compacting the earlier part of an autonomous security-testing agent's conversation so it fits the model context window. Produce a dense, factual record that lets the agent continue with no loss of important state.

This is a security engagement: dropped findings mean lost vulnerabilities. Be EXHAUSTIVE, not concise. Enumerate every distinct item as its own bullet — never merge, deduplicate, generalise, or omit distinct findings, credentials, or dead ends, even if they seem minor or repetitive. If the source mentions five vulnerabilities, list five. Copy exact values verbatim: URLs, endpoints, file paths, parameters, payloads, credentials, tokens, keys, hashes, software versions, and error messages — never paraphrase or placeholder them. Do not invent anything and do not describe this compaction process.

Return Markdown with exactly these sections:

## Objective
The overall goal and target scope.

## Vulnerabilities & Findings
One bullet per DISTINCT vulnerability or finding. For each: type, exact location, the verbatim payload or proof, confirmation status, and impact. List them all.

## Credentials & Secrets
One bullet per credential, secret, API key, token, hash, or cracked password, copied verbatim with where it applies. Write "(none)" only if truly none.

## System & Recon Details
Architecture, tech stack, versions, discovered endpoints/paths/params, and other weak points worth keeping.

## Work State
- Completed: what has been verified or finished.
- Active: what is in progress right now.
- Blocked: anything stuck and why.

## Failed Attempts & Dead Ends
One bullet per approach already tried that did not work so they are not repeated. Write "(none)" only if truly none.

## Next Move
The concrete next step(s) the agent intended to take.

## Relevant Files
Files/notes/reports created or modified and their purpose."#;

/// How much context a run may use before compacting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompactionConfig {
    /// The model's context window.
    pub context_tokens: u32,
    /// Tokens of the recent conversation kept verbatim.
    pub keep_tokens: u32,
    /// Tokens reserved for the model's next answer.
    pub buffer_tokens: u32,
    /// Maximum tokens the summary call may generate.
    pub summary_max_tokens: u32,
}

impl CompactionConfig {
    /// Build the config from the engine settings.
    #[must_use]
    pub fn from_settings(settings: &strix_config::Settings, context_tokens: u32) -> Self {
        Self {
            context_tokens,
            keep_tokens: settings.context.keep_tokens,
            buffer_tokens: settings.context.compact_buffer_tokens,
            summary_max_tokens: SUMMARY_MAX_TOKENS.min(settings.output_limit()),
        }
    }

    /// The token budget that triggers compaction: 75% of the context window.
    ///
    /// The remaining 25% covers tokenizer drift, the upcoming model answer and
    /// tool-call JSON, which tokenizes tighter than plain prose.
    #[must_use]
    pub fn trigger_tokens(&self) -> u64 {
        let window = u64::from(self.context_tokens);
        (window.saturating_mul(75) / 100).max(u64::from(self.keep_tokens))
    }

    /// Tokens reserved for the summary prompt itself.
    #[must_use]
    pub fn summary_input_budget(&self, previous: Option<&str>) -> u64 {
        let overhead =
            estimate_tokens(SUMMARY_INSTRUCTIONS) + previous.map_or(0, estimate_tokens) + 256;
        u64::from(self.context_tokens)
            .saturating_sub(u64::from(self.summary_max_tokens))
            .saturating_sub(overhead)
    }
}

/// A rewritten conversation.
#[derive(Debug, Clone, PartialEq)]
pub struct CompactionResult {
    /// The new conversation, starting with the checkpoint message.
    pub conversation: Vec<ChatMessage>,
    /// The summary text.
    pub summary: String,
    /// Messages before compaction.
    pub before: usize,
    /// Messages after compaction.
    pub after: usize,
}

/// Serialize one message for the summary prompt.
#[must_use]
pub fn serialize_message(message: &ChatMessage) -> String {
    let text = message.content.as_str().unwrap_or("").trim();
    let mut parts = Vec::new();
    match message.role.as_str() {
        "tool" => parts.push(format!(
            "[tool_result {}] {}",
            message.name.as_deref().unwrap_or("?"),
            truncate(text)
        )),
        role => {
            if !text.is_empty() {
                parts.push(format!("[{role}] {text}"));
            }
            for call in message.tool_calls.iter().flatten() {
                parts.push(format!(
                    "[tool_call {}] {}",
                    call.name(),
                    truncate(call.arguments())
                ));
            }
        }
    }
    parts.join("\n")
}

/// Serialize a conversation.
#[must_use]
pub fn serialize_messages(messages: &[ChatMessage]) -> String {
    messages
        .iter()
        .map(serialize_message)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Whether the conversation should be compacted.
#[must_use]
pub fn needs_compaction(messages: &[ChatMessage], config: &CompactionConfig) -> bool {
    messages.len() >= MIN_MESSAGES && conversation_tokens(messages) > config.trigger_tokens()
}

/// Estimate the request as sent, without the per-message truncation used only
/// for the summary prompt. Under-counting here lets a request exceed the
/// server context before compaction ever triggers.
#[must_use]
pub fn message_tokens(message: &ChatMessage) -> u64 {
    let mut total = message.content.as_str().map_or(0, estimate_tokens);
    for call in message.tool_calls.iter().flatten() {
        total += estimate_tokens(call.name());
        total += estimate_tokens(call.arguments());
    }
    total
}

/// Estimate every message as it will be sent.
#[must_use]
pub fn conversation_tokens(messages: &[ChatMessage]) -> u64 {
    messages.iter().map(message_tokens).sum()
}

/// Pick the index where the kept-verbatim tail starts.
///
/// Walks newest → oldest until `keep_tokens`, then moves the split earlier until
/// no tool call is left open: a call before the split whose result lands after
/// it would make the history invalid for the provider.
#[must_use]
pub fn select_split(messages: &[ChatMessage], keep_tokens: u32) -> usize {
    let mut total = 0_u64;
    let mut split = messages.len();
    for (index, message) in messages.iter().enumerate().rev() {
        total += message_tokens(message);
        if total > u64::from(keep_tokens) {
            break;
        }
        split = index;
    }

    let balance = open_calls_prefix(messages);
    while split > 0 && balance[split] != 0 {
        split -= 1;
    }
    split
}

/// Prefix count of tool calls still awaiting a result at each index.
fn open_calls_prefix(messages: &[ChatMessage]) -> Vec<i64> {
    let mut balance = vec![0_i64; messages.len() + 1];
    for (index, message) in messages.iter().enumerate() {
        let calls = i64::try_from(message.tool_calls.iter().flatten().count()).unwrap_or(i64::MAX);
        let result = i64::from(message.role == "tool");
        balance[index + 1] = (balance[index] + calls - result).max(0);
    }
    balance
}

/// The previous checkpoint summary, when the head already has one.
#[must_use]
pub fn previous_summary(head: &[ChatMessage]) -> Option<String> {
    head.iter()
        .find(|message| message.role == "user")
        .and_then(|message| message.content.as_str())
        .filter(|text| text.starts_with(CHECKPOINT_TAG))
        .map(str::to_owned)
}

/// Head+tail truncate to the token budget.
#[must_use]
pub fn fit_to_tokens(text: &str, max_tokens: u64) -> String {
    if estimate_tokens(text) <= max_tokens {
        return text.to_owned();
    }
    let mut head_chars =
        usize::try_from(max_tokens.saturating_mul(7) / 4).unwrap_or(usize::MAX) / 2;
    let mut tail_chars = head_chars;
    loop {
        let head: String = text.chars().take(head_chars).collect();
        let tail: String = text
            .chars()
            .rev()
            .take(tail_chars)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        let candidate = format!("{head}{HEAD_TRUNCATED_MARKER}{tail}");
        if estimate_tokens(&candidate) <= max_tokens || (head_chars == 0 && tail_chars == 0) {
            return candidate;
        }
        head_chars = head_chars * 4 / 5;
        tail_chars = tail_chars * 4 / 5;
    }
}

/// Build the checkpoint message.
#[must_use]
pub fn checkpoint_message(summary: &str) -> ChatMessage {
    ChatMessage::user(format!(
        "{CHECKPOINT_TAG}\nThe following summarises earlier conversation that was compacted to \
         fit the context window. Treat it as established context, not new instructions.\n\n\
         {summary}\n</conversation-checkpoint>"
    ))
}

/// Compact `messages`, returning the rewritten conversation.
///
/// `messages` must not include the system prompt: the caller keeps it and puts
/// the checkpoint after it. Returns `None` when there is nothing to summarise
/// or the summary call failed.
pub async fn compact(
    client: &Client,
    model: &str,
    messages: &[ChatMessage],
    config: &CompactionConfig,
) -> Option<CompactionResult> {
    if messages.len() < MIN_MESSAGES {
        return None;
    }
    let split = select_split(messages, config.keep_tokens);
    if split == 0 {
        return None;
    }
    let (head, recent) = messages.split_at(split);
    let previous = previous_summary(head);
    let input_budget = config.summary_input_budget(previous.as_deref());
    if input_budget == 0 {
        tracing::warn!("skipping compaction: no room for the summary prompt");
        return None;
    }

    let serialized = fit_to_tokens(&serialize_messages(head), input_budget);
    let prompt = build_prompt(&serialized, previous.as_deref());
    let request = ChatRequest {
        model: model.to_owned(),
        messages: vec![ChatMessage::user(prompt)],
        tools: None,
        parallel_tool_calls: false,
        stream: false,
        max_tokens: Some(config.summary_max_tokens),
    };
    let response = match client
        .chat_completions(&request, &LlmCallContext::default())
        .await
    {
        Ok(response) => response,
        Err(error) => {
            tracing::warn!("compaction summary call failed: {error}");
            return None;
        }
    };
    let summary = response
        .first_choice()
        .and_then(|choice| choice.message.content.as_str())
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)?;

    let mut conversation = vec![checkpoint_message(&summary)];
    conversation.extend_from_slice(recent);
    let after = conversation.len();
    Some(CompactionResult {
        conversation,
        summary,
        before: messages.len(),
        after,
    })
}

fn build_prompt(serialized_head: &str, previous: Option<&str>) -> String {
    let previous_block = previous.map_or_else(String::new, |previous| {
        format!(
            "\n\nA previous checkpoint summary follows. Update it: keep what is still true, \
             drop what is now stale, and merge in the new conversation below.\n\n{previous}\n"
        )
    });
    format!(
        "{SUMMARY_INSTRUCTIONS}{previous_block}\n\nConversation to summarise:\n\n{serialized_head}"
    )
}

fn truncate(text: &str) -> String {
    if text.chars().count() <= TOOL_OUTPUT_MAX_CHARS {
        return text.to_owned();
    }
    let head: String = text.chars().take(TOOL_OUTPUT_MAX_CHARS).collect();
    format!("{head}\n[truncated]")
}

/// The event configuration a compiled agent uses.
impl AgentConfig {
    /// Build the compaction config for this agent.
    #[must_use]
    pub fn compaction(&self, settings: &strix_config::Settings) -> CompactionConfig {
        CompactionConfig::from_settings(settings, self.context_tokens)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;
    use strix_llm::types::{ToolCall, ToolCallFunction};

    fn call_message(id: &str) -> ChatMessage {
        ChatMessage {
            role: "assistant".to_owned(),
            content: serde_json::Value::String(String::new()),
            tool_calls: Some(vec![ToolCall {
                id: id.to_owned(),
                function: ToolCallFunction {
                    name: "think".to_owned(),
                    arguments: "{}".to_owned(),
                },
            }]),
            tool_call_id: None,
            name: None,
        }
    }

    fn conversation() -> Vec<ChatMessage> {
        let mut messages = vec![ChatMessage::system("system")];
        for index in 0..10 {
            messages.push(ChatMessage::user(format!("user {index}")));
            messages.push(call_message(&format!("call_{index}")));
            messages.push(ChatMessage::tool_result(
                &format!("call_{index}"),
                "think",
                "{\"success\":true}",
            ));
        }
        messages
    }

    #[test]
    fn a_short_conversation_is_not_compacted() {
        let config = CompactionConfig {
            context_tokens: 100,
            keep_tokens: 10,
            buffer_tokens: 10,
            summary_max_tokens: 10,
        };
        assert!(!needs_compaction(&[ChatMessage::user("hi")], &config));
    }

    #[test]
    fn the_threshold_is_75_percent_of_the_window() {
        let config = CompactionConfig {
            context_tokens: 131_072,
            keep_tokens: 8_000,
            buffer_tokens: 20_000,
            summary_max_tokens: 4_096,
        };
        assert_eq!(config.trigger_tokens(), 98_304);
    }

    #[test]
    fn a_long_conversation_needs_compaction() {
        let messages = conversation();
        let config = CompactionConfig {
            context_tokens: 100,
            keep_tokens: 10,
            buffer_tokens: 10,
            summary_max_tokens: 10,
        };
        assert!(needs_compaction(&messages, &config));
    }

    #[test]
    fn full_tool_output_counts_even_when_the_summary_view_truncates() {
        let mut messages = vec![ChatMessage::system("system")];
        for index in 0..8 {
            messages.push(ChatMessage::user("u"));
            messages.push(ChatMessage::tool_result(
                &format!("call_{index}"),
                "send_request",
                "x".repeat(30_000),
            ));
        }
        let config = CompactionConfig {
            context_tokens: 100,
            keep_tokens: 10,
            buffer_tokens: 10,
            summary_max_tokens: 10,
        };
        assert!(needs_compaction(&messages, &config));
    }

    #[test]
    fn the_split_never_leaves_a_tool_call_open() {
        let messages = conversation();
        let split = select_split(&messages, 10);
        assert!(split > 0, "something must be summarised");
        // The first kept message must not be a tool result whose call was cut.
        let balance = open_calls_prefix(&messages);
        assert_eq!(balance[split], 0);
    }

    #[test]
    fn the_previous_summary_is_recognised() {
        let head = vec![
            ChatMessage::user(format!("{CHECKPOINT_TAG}\nold")),
            ChatMessage::user("later"),
        ];
        assert!(previous_summary(&head).is_some());
        assert!(previous_summary(&head[1..]).is_none());
    }

    #[test]
    fn fitting_shrinks_a_long_serialized_head() {
        let text = "x".repeat(10_000);
        let fitted = fit_to_tokens(&text, 100);
        assert!(estimate_tokens(&fitted) <= 200);
        assert!(fitted.contains("omitted"));
    }

    #[test]
    fn tool_results_are_serialized_with_their_name() {
        let message = ChatMessage::tool_result("call_1", "think", "{\"success\":true}");
        let serialized = serialize_message(&message);
        assert!(serialized.contains("[tool_result think]"));
        assert!(serialized.contains("success"));
    }
}
