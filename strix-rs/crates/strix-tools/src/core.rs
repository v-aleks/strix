//! Core tools and the registry the agent loop executes.
//!
//! The full Python engine exposes 43 tools. The Rust port starts with the three
//! that are enough to run and evaluate an agent loop: `think` (a no-op planning
//! call), `finish_scan` (the root agent's terminal action) and `wait_for_user`
//! (an interactive pause). The registry and the argument layer are general; the
//! remaining tools arrive with the sandbox, proxy, report and MCP phases.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{json, Value};

use crate::bound::bound_text;
use crate::spec::{OutputLimits, ToolSpec};

/// What the tool may do with the conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Terminal {
    /// The scan is complete; stop the loop.
    ScanFinished,
    /// The agent handed control to the user; stop the loop.
    WaitForUser,
}

/// Context a tool may consult while running.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolContext {
    /// Whether a user is attached to the run.
    pub interactive: bool,
    /// The agent that issued the call, when it belongs to a graph.
    pub agent_id: Option<String>,
    /// Graph depth of the caller (the root is 0).
    pub agent_depth: u32,
}

/// The result of one tool call, before it enters history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolResponse {
    /// The text handed back to the model.
    pub content: String,
    /// Whether the call succeeded.
    pub success: bool,
    /// A stop request, when the tool ended the run.
    pub terminal: Option<Terminal>,
}

impl ToolResponse {
    /// A successful result.
    #[must_use]
    pub fn success(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            success: true,
            terminal: None,
        }
    }

    /// A failed result the model still sees.
    #[must_use]
    pub fn error(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            success: false,
            terminal: None,
        }
    }

    /// Mark this result as terminal.
    #[must_use]
    pub fn terminal(mut self, terminal: Terminal) -> Self {
        self.terminal = Some(terminal);
        self
    }
}

/// A tool the agent can call.
#[async_trait]
pub trait Tool: Send + Sync {
    /// The model-facing definition.
    fn spec(&self) -> &ToolSpec;

    /// Run the tool with already-coerced arguments.
    async fn invoke(&self, args: &Value, context: &ToolContext) -> ToolResponse;

    /// A persistent snapshot of tool-owned state, when the tool has any.
    fn state_snapshot(&self) -> Option<Value> {
        None
    }

    /// The shared state a tool owns, when several tools share one.
    fn state_handle(&self) -> Option<crate::state::SharedToolsState> {
        None
    }
}

/// The set of tools available to one agent.
#[derive(Clone)]
pub struct ToolRegistry {
    tools: Vec<Arc<dyn Tool>>,
    limits: OutputLimits,
}

impl ToolRegistry {
    /// Build the core registry: `think`, `finish_scan`, `wait_for_user`.
    #[must_use]
    pub fn core() -> Self {
        let mut tools: Vec<Arc<dyn Tool>> = vec![
            Arc::new(ThinkTool::new()),
            Arc::new(FinishScanTool::new()),
            Arc::new(WaitForUserTool::new()),
        ];
        tools.extend(crate::state::stateful_tools());
        Self {
            tools,
            limits: OutputLimits::default(),
        }
    }

    /// The shared state of the stateful tools, when the registry has any.
    ///
    /// The memory store is attached to that state, so the notes, todos and
    /// threat models the agents write can be mirrored.
    #[must_use]
    pub fn state(&self) -> Option<crate::state::SharedToolsState> {
        self.tools.iter().find_map(|tool| tool.state_handle())
    }

    /// Use the given result bounds.
    #[must_use]
    pub fn with_limits(mut self, limits: OutputLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Snapshot the first tool that owns persistent state.
    #[must_use]
    pub fn state_snapshot(&self) -> Option<Value> {
        self.tools.iter().find_map(|tool| tool.state_snapshot())
    }

    /// Add a tool. A duplicate name replaces the earlier tool.
    pub fn register(&mut self, tool: Arc<dyn Tool>) {
        let name = tool.spec().name.clone();
        self.tools.retain(|existing| existing.spec().name != name);
        self.tools.push(tool);
    }

    /// The `OpenAI` tool objects for a chat request.
    #[must_use]
    pub fn schemas(&self) -> Vec<Value> {
        self.tools
            .iter()
            .map(|tool| tool.spec().to_openai_tool())
            .collect()
    }

    /// The registered tool names.
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        self.tools
            .iter()
            .map(|tool| tool.spec().name.clone())
            .collect()
    }

    /// Look up a tool definition.
    #[must_use]
    pub fn spec(&self, name: &str) -> Option<&ToolSpec> {
        self.tools
            .iter()
            .find(|tool| tool.spec().name == name)
            .map(|tool| tool.spec())
    }

    /// Execute one call, bounding the result before it enters history.
    ///
    /// An unknown tool is a model-visible error, not a failure of the run.
    pub async fn execute(&self, name: &str, args: &Value, context: &ToolContext) -> ToolResponse {
        let Some(tool) = self.tools.iter().find(|tool| tool.spec().name == name) else {
            return ToolResponse::error(format!(
                "Unknown tool `{name}`. Available tools: {}.",
                self.names().join(", ")
            ));
        };
        let response = tool.invoke(args, context).await;
        ToolResponse {
            content: bound_text(&response.content, self.limits),
            ..response
        }
    }
}

/// The reasoning the model wants to keep.
struct ThinkTool {
    spec: ToolSpec,
}

impl ThinkTool {
    fn new() -> Self {
        Self {
            spec: ToolSpec::new(
                "think",
                "Record a private chain-of-thought note. No side effects, no new info.\n\nUse ``think`` when you need a dedicated space to reason before acting —\nnot as an output channel. It's particularly valuable for:\n\n- **Tool output analysis** — carefully processing the output of a\n  previous tool call before deciding the next step.\n- **Policy-heavy environments** — when you need to follow detailed\n  guidelines (engagement scope, auth boundaries) and verify compliance\n  before each action.\n- **Sequential decision making** — when each action builds on previous\n  ones and mistakes are costly (e.g., destructive operations,\n  irreversible auth changes).\n- **Multi-step exploit planning** — breaking down a complex chain into\n  manageable steps and tracking what's been confirmed vs. assumed.\n\nStructure your thought to be useful: current state, what you've\nconfirmed, your next planned actions, risk assessment. Don't use\n``think`` to chat — use it to plan.",
                json!({
                    "additionalProperties": false,
                    "properties": {
                        "thought": {
                            "description": "The reasoning to record. Must be non-empty.",
                            "title": "Thought",
                            "type": "string"
                        }
                    },
                    "required": ["thought"],
                    "type": "object"
                }),
            ),
        }
    }
}

#[async_trait]
impl Tool for ThinkTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn invoke(&self, args: &Value, _context: &ToolContext) -> ToolResponse {
        let thought = args.get("thought").and_then(Value::as_str).unwrap_or("");
        if thought.trim().is_empty() {
            return ToolResponse::error(
                json!({"success": false, "error": "Thought cannot be empty"}).to_string(),
            );
        }
        ToolResponse::success(json!({"success": true, "message": "Thought recorded"}).to_string())
    }
}

/// The root agent's terminal report action.
struct FinishScanTool {
    spec: ToolSpec,
}

impl FinishScanTool {
    fn new() -> Self {
        let field = |description: &str| json!({"type": "string", "description": description});
        Self {
            spec: ToolSpec::new(
                "finish_scan",
                "Finalize the scan and stop execution. Root agent only. Whatever you pass is \
                 persisted verbatim as the final, customer-facing report, so call it exactly \
                 once with genuine, finished prose. All four fields must be non-empty. Do not \
                 use it as a status probe.",
                json!({
                    "additionalProperties": false,
                    "properties": {
                        "executive_summary": field("Business-level summary for leadership."),
                        "methodology": field("Frameworks, scope and approach."),
                        "technical_analysis": field("Consolidated findings and systemic themes."),
                        "recommendations": field("Prioritized, actionable remediation.")
                    },
                    "required": [
                        "executive_summary",
                        "methodology",
                        "technical_analysis",
                        "recommendations"
                    ],
                    "type": "object"
                }),
            ),
        }
    }

    fn missing_fields(args: &Value) -> Vec<&'static str> {
        [
            "executive_summary",
            "methodology",
            "technical_analysis",
            "recommendations",
        ]
        .into_iter()
        .filter(|field| {
            args.get(*field)
                .and_then(Value::as_str)
                .is_none_or(|value| value.trim().is_empty())
        })
        .collect()
    }
}

#[async_trait]
impl Tool for FinishScanTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn invoke(&self, args: &Value, _context: &ToolContext) -> ToolResponse {
        let missing = Self::missing_fields(args);
        if !missing.is_empty() {
            let content = json!({
                "success": false,
                "error": "Validation failed",
                "errors": missing
                    .iter()
                    .map(|field| format!("{field} cannot be empty"))
                    .collect::<Vec<_>>()
            });
            return ToolResponse::error(content.to_string());
        }
        ToolResponse::success(
            json!({
                "success": true,
                "scan_completed": true,
                "message": "Scan completed",
                "executive_summary": args.get("executive_summary").cloned().unwrap_or(Value::Null),
                "methodology": args.get("methodology").cloned().unwrap_or(Value::Null),
                "technical_analysis": args.get("technical_analysis").cloned().unwrap_or(Value::Null),
                "recommendations": args.get("recommendations").cloned().unwrap_or(Value::Null)
            })
            .to_string(),
        )
        .terminal(Terminal::ScanFinished)
    }
}

/// Hand control back to the user.
struct WaitForUserTool {
    spec: ToolSpec,
}

impl WaitForUserTool {
    fn new() -> Self {
        Self {
            spec: ToolSpec::new(
                "wait_for_user",
                "Hand control to the user and stop. Write your reply as plain text first, then \
                 call this with no arguments. Only available in interactive runs; in an \
                 autonomous run keep working and call finish_scan when done.",
                json!({
                    "additionalProperties": false,
                    "properties": {},
                    "required": [],
                    "type": "object"
                }),
            ),
        }
    }
}

#[async_trait]
impl Tool for WaitForUserTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn invoke(&self, _args: &Value, context: &ToolContext) -> ToolResponse {
        if !context.interactive {
            return ToolResponse::error(
                json!({
                    "success": false,
                    "error": "No user is attached to an autonomous run. Keep working, and call \
                              finish_scan when the task is done."
                })
                .to_string(),
            );
        }
        ToolResponse::success(
            json!({
                "success": true,
                "wait_outcome": "waiting",
                "note": "Parked until the user responds."
            })
            .to_string(),
        )
        .terminal(Terminal::WaitForUser)
    }
}
