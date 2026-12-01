//! Wire types of the chat-completions protocol.

use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;

/// One message of the conversation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    /// `system`, `user`, `assistant` or `tool`.
    pub role: String,
    /// The message body.
    pub content: Value,
    /// Tool calls attached to an assistant message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    /// The tool call this message answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// The tool name this message answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl ChatMessage {
    /// A plain text message.
    #[must_use]
    pub fn text(role: &str, content: impl Into<String>) -> Self {
        Self {
            role: role.to_owned(),
            content: Value::String(content.into()),
            tool_calls: None,
            tool_call_id: None,
            name: None,
        }
    }

    /// A user message.
    #[must_use]
    pub fn user(content: impl Into<String>) -> Self {
        Self::text("user", content)
    }

    /// A system message.
    #[must_use]
    pub fn system(content: impl Into<String>) -> Self {
        Self::text("system", content)
    }

    /// A tool-result message answering the given call.
    #[must_use]
    pub fn tool_result(call_id: &str, name: &str, content: impl Into<String>) -> Self {
        Self {
            role: "tool".to_owned(),
            content: Value::String(content.into()),
            tool_calls: None,
            tool_call_id: Some(call_id.to_owned()),
            name: Some(name.to_owned()),
        }
    }
}

/// A tool call requested by the model.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ToolCall {
    /// The call identifier. May be empty — local servers often omit it.
    #[serde(default)]
    pub id: String,
    /// The tool name and arguments.
    pub function: ToolCallFunction,
}

impl Serialize for ToolCall {
    /// Serialize with the `type` field the `OpenAI` protocol requires.
    ///
    /// The Python SDK adds `"type": "function"` to every tool call in the
    /// assistant history; without it a strict server rejects the next turn.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut state = serializer.serialize_struct("ToolCall", 3)?;
        state.serialize_field("id", &self.id)?;
        state.serialize_field("type", "function")?;
        state.serialize_field("function", &self.function)?;
        state.end()
    }
}

impl ToolCall {
    /// The tool name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.function.name
    }

    /// The raw argument string, which may be truncated or invalid JSON.
    #[must_use]
    pub fn arguments(&self) -> &str {
        &self.function.arguments
    }
}

/// The function part of a tool call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallFunction {
    /// The tool name.
    pub name: String,
    /// The raw argument string.
    pub arguments: String,
}

/// A chat-completions request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatRequest {
    /// The model name as the server knows it.
    pub model: String,
    /// The conversation.
    pub messages: Vec<ChatMessage>,
    /// Tool definitions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<Value>>,
    /// Whether the server may answer with more than one tool call.
    #[serde(default)]
    pub parallel_tool_calls: bool,
    /// Whether the response is streamed.
    #[serde(default)]
    pub stream: bool,
    /// Optional cap on generated tokens for this call.
    ///
    /// Used by the compaction summary, which must never generate a full answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
}

impl ChatRequest {
    /// A non-streaming request.
    #[must_use]
    pub fn new(model: &str, messages: Vec<ChatMessage>) -> Self {
        Self {
            model: model.to_owned(),
            messages,
            tools: None,
            parallel_tool_calls: false,
            stream: false,
            max_tokens: None,
        }
    }
}

/// Token accounting reported by the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Usage {
    /// Tokens in the prompt.
    #[serde(default)]
    pub prompt_tokens: u64,
    /// Tokens in the completion.
    #[serde(default)]
    pub completion_tokens: u64,
    /// Sum of both.
    #[serde(default)]
    pub total_tokens: u64,
}

impl Usage {
    /// The number of tokens a local provider bills for.
    ///
    /// A local provider has no cached-input concept, so the total is the
    /// prompt plus the completion.
    #[must_use]
    pub fn billable_tokens(&self) -> u64 {
        if self.total_tokens > 0 {
            self.total_tokens
        } else {
            self.prompt_tokens + self.completion_tokens
        }
    }
}

/// A chat-completions response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatResponse {
    /// The response identifier.
    #[serde(default)]
    pub id: String,
    /// The model that produced the answer.
    #[serde(default)]
    pub model: String,
    /// The choices the server returned.
    #[serde(default)]
    pub choices: Vec<ChatChoice>,
    /// Token accounting.
    #[serde(default)]
    pub usage: Usage,
    /// Reasoning text the model emitted alongside the answer, when the server
    /// exposes a reasoning channel (`vLLM --reasoning-parser`, thinking models).
    /// It is kept for inspection and accounting, never fed back as content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
}

/// One choice of a chat-completions response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatChoice {
    /// The assistant message.
    pub message: ChatMessage,
    /// Why the model stopped.
    #[serde(default)]
    pub finish_reason: Option<String>,
}

impl ChatResponse {
    /// The first choice, when the server returned one.
    #[must_use]
    pub fn first_choice(&self) -> Option<&ChatChoice> {
        self.choices.first()
    }

    /// The reasoning text of the first choice, when the server reported one.
    #[must_use]
    pub fn reasoning(&self) -> Option<&str> {
        self.reasoning.as_deref()
    }

    /// The tool calls of the first choice.
    #[must_use]
    pub fn tool_calls(&self) -> &[ToolCall] {
        self.first_choice()
            .and_then(|choice| choice.message.tool_calls.as_deref())
            .unwrap_or(&[])
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn a_tool_call_serializes_with_its_type() {
        let call = ToolCall {
            id: "call_1".to_owned(),
            function: ToolCallFunction {
                name: "think".to_owned(),
                arguments: "{}".to_owned(),
            },
        };
        let value = serde_json::to_value(&call).expect("serializable");
        assert_eq!(value["type"], "function");
        assert_eq!(value["id"], "call_1");
        assert_eq!(value["function"]["name"], "think");
    }

    #[test]
    fn a_tool_call_without_the_type_still_deserializes() {
        let call: ToolCall =
            serde_json::from_str(r#"{"id":"x","function":{"name":"think","arguments":"{}"}}"#)
                .expect("a tool call");
        assert_eq!(call.id, "x");
    }
}
