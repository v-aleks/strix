//! Server-sent-events parsing for streamed chat completions.
//!
//! A streamed call has three independent bounds:
//!
//! * the **first-event timeout** — the server accepted the request but never
//!   started answering;
//! * the **idle timeout** — the stream stopped mid-answer;
//! * the **total timeout** — the whole call took too long.
//!
//! Without them a stalled server hangs the scan forever, which is exactly
//! what a local server does when it runs out of memory.

use std::time::Duration;

use bytes::Bytes;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One chunk of a streamed chat completion.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatChunk {
    /// The response identifier.
    #[serde(default)]
    pub id: String,
    /// The model that produced the answer.
    #[serde(default)]
    pub model: String,
    /// The choices the server sent.
    #[serde(default)]
    pub choices: Vec<ChunkChoice>,
    /// Token accounting, when the server reported it.
    #[serde(default)]
    pub usage: Option<crate::types::Usage>,
}

/// One choice of a streamed chunk.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChunkChoice {
    /// The index of the choice.
    #[serde(default)]
    pub index: u32,
    /// The incremental payload.
    #[serde(default)]
    pub delta: ChunkDelta,
    /// Why the model stopped, on the final chunk.
    #[serde(default)]
    pub finish_reason: Option<String>,
}

/// The incremental payload of a chunk.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChunkDelta {
    /// The role, on the first chunk.
    #[serde(default)]
    pub role: Option<String>,
    /// The text content.
    #[serde(default)]
    pub content: Option<String>,
    /// The tool calls, complete or partial.
    #[serde(default)]
    pub tool_calls: Option<Vec<ToolCallDelta>>,
    /// Reasoning text, on servers with a reasoning parser (vLLM).
    #[serde(default)]
    pub reasoning_content: Option<String>,
    /// Reasoning text under the newer field name.
    #[serde(default)]
    pub reasoning: Option<String>,
}

/// A tool call as it arrives in a stream.
///
/// Servers send a tool call either in one piece or split across chunks: the
/// name and the arguments arrive as fragments that have to be concatenated.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallDelta {
    /// The index of the call inside the turn.
    #[serde(default)]
    pub index: u32,
    /// The call identifier, possibly empty.
    #[serde(default)]
    pub id: Option<String>,
    /// The function part.
    #[serde(default)]
    pub function: Option<ToolCallFunctionDelta>,
}

/// The function part of a streamed tool call.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ToolCallFunctionDelta {
    /// The tool name, possibly a fragment.
    #[serde(default)]
    pub name: Option<String>,
    /// The arguments, possibly a fragment.
    #[serde(default)]
    pub arguments: Option<String>,
}

/// The errors a stream can end with.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StreamError {
    /// The server sent something that is not a chat chunk.
    #[error("malformed stream chunk: {0}")]
    Malformed(String),
    /// The server sent no first event in time.
    #[error("the provider sent no first event within {0:?}")]
    FirstEventTimeout(Duration),
    /// The stream paused for too long.
    #[error("the provider stream stalled for more than {0:?}")]
    IdleTimeout(Duration),
    /// The stream took too long in total.
    #[error("the provider stream exceeded {0:?} in total")]
    TotalTimeout(Duration),
    /// The connection broke.
    #[error("stream transport failure: {0}")]
    Transport(String),
}

/// Split a raw SSE payload into its `data:` lines.
///
/// The parser accepts `\n\n` and `\r\n\r\n` as event separators and ignores
/// comment lines starting with `:`.
#[must_use]
pub fn parse_events(buffer: &str) -> Vec<String> {
    buffer
        .replace("\r\n", "\n")
        .split("\n\n")
        .filter_map(|block| {
            let mut data = Vec::new();
            for line in block.split('\n') {
                if line.starts_with(':') {
                    continue;
                }
                if let Some(rest) = line.strip_prefix("data:") {
                    data.push(rest.trim_start().to_owned());
                }
            }
            if data.is_empty() {
                None
            } else {
                Some(data.join("\n"))
            }
        })
        .collect()
}

/// Parse one `data:` payload into a chunk.
///
/// The `[DONE]` marker is reported as `None`.
#[must_use]
pub fn parse_chunk(payload: &str) -> Option<Result<ChatChunk, StreamError>> {
    let trimmed = payload.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed == "[DONE]" {
        return None;
    }
    Some(
        serde_json::from_str::<ChatChunk>(trimmed)
            .map_err(|error| StreamError::Malformed(error.to_string())),
    )
}

/// Assembles streamed chunks into a complete response.
#[derive(Debug, Default)]
pub struct StreamAssembler {
    id: String,
    model: String,
    content: String,
    tool_calls: Vec<AccumulatedToolCall>,
    finish_reason: Option<String>,
    usage: Option<crate::types::Usage>,
    reasoning: String,
}

#[derive(Debug, Default)]
struct AccumulatedToolCall {
    index: u32,
    id: String,
    name: String,
    arguments: String,
}

impl StreamAssembler {
    /// Create an empty assembler.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Fold one chunk into the response being assembled.
    pub fn push(&mut self, chunk: &ChatChunk) {
        if !chunk.id.is_empty() {
            self.id.clone_from(&chunk.id);
        }
        if !chunk.model.is_empty() {
            self.model.clone_from(&chunk.model);
        }
        if let Some(usage) = chunk.usage {
            self.usage = Some(usage);
        }
        for choice in &chunk.choices {
            if let Some(reason) = &choice.finish_reason {
                self.finish_reason = Some(reason.clone());
            }
            if let Some(content) = &choice.delta.content {
                self.content.push_str(content);
            }
            if let Some(reasoning) = &choice.delta.reasoning_content {
                self.reasoning.push_str(reasoning);
            } else if let Some(reasoning) = &choice.delta.reasoning {
                self.reasoning.push_str(reasoning);
            }
            for call in choice.delta.tool_calls.iter().flatten() {
                self.push_tool_call(call);
            }
        }
    }

    fn push_tool_call(&mut self, delta: &ToolCallDelta) {
        let position = self
            .tool_calls
            .iter()
            .position(|call| call.index == delta.index)
            .unwrap_or_else(|| {
                self.tool_calls.push(AccumulatedToolCall {
                    index: delta.index,
                    ..AccumulatedToolCall::default()
                });
                self.tool_calls.len() - 1
            });
        let call = &mut self.tool_calls[position];
        if let Some(id) = &delta.id {
            if !id.is_empty() {
                call.id.clone_from(id);
            }
        }
        if let Some(function) = &delta.function {
            if let Some(name) = &function.name {
                call.name.push_str(name);
            }
            if let Some(arguments) = &function.arguments {
                call.arguments.push_str(arguments);
            }
        }
    }

    /// The assembled response.
    #[must_use]
    pub fn finish(self) -> crate::types::ChatResponse {
        use crate::types::{ChatChoice, ChatMessage, ToolCall, ToolCallFunction};

        let tool_calls = self
            .tool_calls
            .into_iter()
            .filter(|call| !call.name.is_empty())
            .map(|call| ToolCall {
                id: call.id,
                function: ToolCallFunction {
                    name: call.name,
                    arguments: call.arguments,
                },
            })
            .collect::<Vec<_>>();

        let message = ChatMessage {
            role: "assistant".to_owned(),
            content: Value::String(self.content),
            tool_calls: (!tool_calls.is_empty()).then_some(tool_calls),
            tool_call_id: None,
            name: None,
        };

        crate::types::ChatResponse {
            id: self.id,
            model: self.model,
            choices: vec![ChatChoice {
                message,
                finish_reason: self.finish_reason,
            }],
            usage: self.usage.unwrap_or_default(),
            reasoning: (!self.reasoning.is_empty()).then_some(self.reasoning),
        }
    }
}

/// A byte stream that yields SSE payloads.
pub struct EventStream {
    inner: futures_util::stream::BoxStream<'static, Result<Bytes, reqwest::Error>>,
    buffer: String,
    finished: bool,
}

impl EventStream {
    /// Wrap a byte stream.
    #[must_use]
    pub fn new(
        inner: futures_util::stream::BoxStream<'static, Result<Bytes, reqwest::Error>>,
    ) -> Self {
        Self {
            inner,
            buffer: String::new(),
            finished: false,
        }
    }

    /// Read the next `data:` payload, waiting at most `idle` for it.
    ///
    /// The first payload is bound by `first_event`; every later one by `idle`.
    ///
    /// # Errors
    ///
    /// Returns [`StreamError::FirstEventTimeout`] when the server sends no
    /// first event in time, [`StreamError::IdleTimeout`] when the stream
    /// pauses for too long, and [`StreamError::Transport`] when the
    /// connection breaks.
    pub async fn next_payload(
        &mut self,
        first_event: Duration,
        idle: Duration,
    ) -> Result<Option<String>, StreamError> {
        let mut seen_any = false;
        loop {
            if let Some(payload) = self.take_buffered() {
                return Ok(Some(payload));
            }
            if self.finished {
                return Ok(None);
            }
            let bound = if seen_any { idle } else { first_event };
            let next = tokio::time::timeout(bound, self.inner.next()).await;
            match next {
                Err(_) => {
                    return Err(if seen_any {
                        StreamError::IdleTimeout(idle)
                    } else {
                        StreamError::FirstEventTimeout(first_event)
                    });
                }
                Ok(None) => {
                    self.finished = true;
                    if let Some(payload) = self.take_buffered() {
                        return Ok(Some(payload));
                    }
                    return Ok(None);
                }
                Ok(Some(Err(error))) => {
                    return Err(StreamError::Transport(error.to_string()));
                }
                Ok(Some(Ok(bytes))) => {
                    seen_any = true;
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    self.buffer.push_str(&text);
                }
            }
        }
    }

    fn take_buffered(&mut self) -> Option<String> {
        let events = parse_events(&self.buffer);
        if events.is_empty() {
            return None;
        }
        // Keep the tail that may still hold a partial event.
        let consumed = self.buffer.len() - self.buffer.rfind("\n\n").map_or(0, |index| index + 2);
        let consumed = if consumed == 0 {
            self.buffer.len()
        } else {
            consumed
        };
        self.buffer = self.buffer[consumed..].to_owned();
        events.into_iter().next()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn parses_a_single_event() {
        let events = parse_events("data: {\"a\":1}\n\n");
        assert_eq!(events, vec!["{\"a\":1}".to_owned()]);
    }

    #[test]
    fn parses_several_events() {
        let events = parse_events("data: one\n\ndata: two\n\n");
        assert_eq!(events, vec!["one".to_owned(), "two".to_owned()]);
    }

    #[test]
    fn ignores_comments() {
        let events = parse_events(": keep-alive\n\ndata: one\n\n");
        assert_eq!(events, vec!["one".to_owned()]);
    }

    #[test]
    fn the_done_marker_is_not_a_chunk() {
        assert!(parse_chunk("[DONE]").is_none());
    }

    #[test]
    fn a_chunk_is_parsed() {
        let chunk = parse_chunk("{\"id\":\"x\",\"choices\":[]}").expect("a chunk");
        let chunk = chunk.expect("no error");
        assert_eq!(chunk.id, "x");
    }

    #[test]
    fn a_broken_chunk_is_an_error() {
        let chunk = parse_chunk("{not json").expect("a chunk");
        assert!(chunk.is_err());
    }

    #[test]
    fn the_assembler_joins_content() {
        let mut assembler = StreamAssembler::new();
        for text in ["Hel", "lo"] {
            let chunk = ChatChunk {
                id: "id".to_owned(),
                model: "m".to_owned(),
                choices: vec![ChunkChoice {
                    index: 0,
                    delta: ChunkDelta {
                        role: None,
                        content: Some(text.to_owned()),
                        tool_calls: None,
                        reasoning_content: None,
                        reasoning: None,
                    },
                    finish_reason: None,
                }],
                usage: None,
            };
            assembler.push(&chunk);
        }
        let response = assembler.finish();
        assert_eq!(
            response.choices[0].message.content,
            Value::String("Hello".to_owned())
        );
    }

    #[test]
    fn the_assembler_joins_split_tool_calls() {
        let mut assembler = StreamAssembler::new();
        let mut push = |index: u32, id: Option<&str>, name: Option<&str>, args: Option<&str>| {
            assembler.push(&ChatChunk {
                id: "id".to_owned(),
                model: "m".to_owned(),
                choices: vec![ChunkChoice {
                    index: 0,
                    delta: ChunkDelta {
                        role: None,
                        content: None,
                        tool_calls: Some(vec![ToolCallDelta {
                            index,
                            id: id.map(str::to_owned),
                            function: Some(ToolCallFunctionDelta {
                                name: name.map(str::to_owned),
                                arguments: args.map(str::to_owned),
                            }),
                        }]),
                        reasoning_content: None,
                        reasoning: None,
                    },
                    finish_reason: None,
                }],
                usage: None,
            });
        };
        push(0, Some("call_1"), Some("think"), Some("{\"a\":"));
        push(0, None, None, Some(" 1}"));
        let response = assembler.finish();
        assert_eq!(response.tool_calls().len(), 1);
        assert_eq!(response.tool_calls()[0].arguments(), "{\"a\": 1}");
    }

    #[test]
    fn the_assembler_keeps_the_finish_reason() {
        let mut assembler = StreamAssembler::new();
        assembler.push(&ChatChunk {
            id: "id".to_owned(),
            model: "m".to_owned(),
            choices: vec![ChunkChoice {
                index: 0,
                delta: ChunkDelta::default(),
                finish_reason: Some("tool_calls".to_owned()),
            }],
            usage: None,
        });
        let response = assembler.finish();
        assert_eq!(
            response.choices[0].finish_reason.as_deref(),
            Some("tool_calls")
        );
    }
}
