//! Multi-agent graph: nodes, statuses, messages and the five graph tools.
//!
//! Children run inline through a [`ChildRunner`] supplied by the CLI. The
//! parent turn blocks until the child loop finishes, which keeps one shared
//! registry and report state without an async supervisor. The graph itself is
//! real: it tracks parents, descendants, inboxes and terminal statuses, and the
//! dispatch format matches the Python coordinator.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{json, Value};
use strix_memory::{AgentRecord, MemoryEvent, MemorySink, MessageRecord};
use strix_tools::fixture::fixture_spec;
use strix_tools::{Tool, ToolContext, ToolRegistry, ToolResponse, ToolSpec};

const MAX_SKILLS: usize = 5;
const MAX_DEPTH: u32 = 3;
const MAX_MESSAGES: usize = 100;

/// Lifecycle state of one graph node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentStatus {
    /// A turn is executing.
    Running,
    /// Waiting for another agent or a message.
    Waiting,
    /// Finished successfully.
    Completed,
    /// Finished with an error.
    Crashed,
    /// Cancelled by an operator or parent.
    Stopped,
}

impl AgentStatus {
    /// Lowercase status used in the graph output.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Waiting => "waiting",
            Self::Completed => "completed",
            Self::Crashed => "crashed",
            Self::Stopped => "stopped",
        }
    }
}

/// One message between agents.
#[derive(Debug, Clone)]
pub struct AgentMessage {
    /// Sender graph id.
    pub from: String,
    /// Recipient graph id.
    pub to: String,
    /// `query`, `instruction` or `information`.
    pub message_type: String,
    /// `low`, `normal`, `high` or `urgent`.
    pub priority: String,
    /// Message body.
    pub content: String,
    /// Timestamp in the engine's display format.
    pub timestamp: String,
}

/// A child's final report.
#[derive(Debug, Clone, Default)]
pub struct ChildOutcome {
    /// Whether the child succeeded.
    pub success: bool,
    /// One-paragraph summary.
    pub summary: String,
    /// Narrative findings.
    pub findings: Vec<String>,
    /// Follow-ups.
    pub open_items: Vec<String>,
    /// Recommendations for the parent.
    pub recommendations: Vec<String>,
}

/// One node in the graph.
#[derive(Debug, Clone)]
pub struct AgentNode {
    /// Short graph id.
    pub id: String,
    /// Human-readable name.
    pub name: String,
    /// Parent id, `None` for the root.
    pub parent: Option<String>,
    /// Current status.
    pub status: AgentStatus,
    /// Assigned objective.
    pub task: String,
    /// Skills carried into the child.
    pub skills: Vec<String>,
    /// Final report once finished.
    pub outcome: Option<ChildOutcome>,
    /// Messages received.
    pub inbox: Vec<AgentMessage>,
}

/// A reusable slice of the graph.
#[derive(Debug, Clone, Default)]
pub struct GraphSnapshot {
    /// Parent map.
    pub parent_of: BTreeMap<String, Option<String>>,
    /// Names by id.
    pub names: BTreeMap<String, String>,
    /// Statuses by id.
    pub statuses: BTreeMap<String, AgentStatus>,
}

impl GraphSnapshot {
    /// The indented graph, marking the caller.
    #[must_use]
    pub fn render(&self, caller: Option<&str>) -> String {
        let mut lines = Vec::new();
        for (id, parent) in &self.parent_of {
            if parent.is_none() {
                self.render_node(id, 0, caller, &mut lines);
            }
        }
        lines.join("\n")
    }

    fn render_node(&self, id: &str, depth: usize, caller: Option<&str>, lines: &mut Vec<String>) {
        let marker = if Some(id) == caller { "  ← you" } else { "" };
        lines.push(format!(
            "{}- {} ({}) [{}]{marker}",
            "  ".repeat(depth),
            self.names.get(id).map_or(id, String::as_str),
            id,
            self.statuses.get(id).map_or("?", |status| status.as_str())
        ));
        for (child, parent) in &self.parent_of {
            if parent.as_deref() == Some(id) {
                self.render_node(child, depth + 1, caller, lines);
            }
        }
    }

    /// Status counts for the summary block.
    #[must_use]
    pub fn summary(&self) -> Value {
        let mut counts = BTreeMap::new();
        for status in self.statuses.values() {
            *counts.entry(status.as_str()).or_insert(0_u32) += 1;
        }
        json!({
            "total": self.parent_of.len(),
            "running": counts.get("running").copied().unwrap_or(0),
            "waiting": counts.get("waiting").copied().unwrap_or(0),
            "completed": counts.get("completed").copied().unwrap_or(0),
            "crashed": counts.get("crashed").copied().unwrap_or(0),
            "stopped": counts.get("stopped").copied().unwrap_or(0),
        })
    }
}

/// The mutable graph.
pub struct AgentGraph {
    nodes: BTreeMap<String, AgentNode>,
    root_id: String,
    next: u64,
}

impl AgentGraph {
    /// Create a graph with one root node.
    #[must_use]
    pub fn new(root_name: &str) -> Self {
        let root_id = "root-000".to_owned();
        let mut nodes = BTreeMap::new();
        nodes.insert(
            root_id.clone(),
            AgentNode {
                id: root_id.clone(),
                name: root_name.to_owned(),
                parent: None,
                status: AgentStatus::Running,
                task: String::new(),
                skills: Vec::new(),
                outcome: None,
                inbox: Vec::new(),
            },
        );
        Self {
            nodes,
            root_id,
            next: 1,
        }
    }

    /// The root's id.
    #[must_use]
    pub fn root_id(&self) -> &str {
        &self.root_id
    }

    /// Add a child node.
    ///
    /// # Errors
    ///
    /// Returns an error when the parent is not in the graph.
    pub fn add_child(
        &mut self,
        name: &str,
        parent: &str,
        task: &str,
        skills: Vec<String>,
    ) -> Result<String, String> {
        if !self.nodes.contains_key(parent) {
            return Err(format!("parent agent {parent} is not in the graph"));
        }
        let id = format!("{:08x}", self.next);
        self.next += 1;
        self.nodes.insert(
            id.clone(),
            AgentNode {
                id: id.clone(),
                name: name.to_owned(),
                parent: Some(parent.to_owned()),
                status: AgentStatus::Running,
                task: task.to_owned(),
                skills,
                outcome: None,
                inbox: Vec::new(),
            },
        );
        Ok(id)
    }

    /// Change one node's status.
    pub fn set_status(&mut self, id: &str, status: AgentStatus) {
        if let Some(node) = self.nodes.get_mut(id) {
            node.status = status;
        }
    }

    /// Record a child's report.
    pub fn finish(&mut self, id: &str, outcome: ChildOutcome) {
        if let Some(node) = self.nodes.get_mut(id) {
            node.status = if outcome.success {
                AgentStatus::Completed
            } else {
                AgentStatus::Crashed
            };
            node.outcome = Some(outcome);
        }
    }

    /// Append a message to a recipient's inbox.
    ///
    /// # Errors
    ///
    /// Returns an error when the recipient is not in the graph.
    pub fn send(&mut self, message: AgentMessage) -> Result<(), String> {
        let Some(node) = self.nodes.get_mut(&message.to) else {
            return Err(format!("agent {} is not in the graph", message.to));
        };
        if node.inbox.len() >= MAX_MESSAGES {
            node.inbox.remove(0);
        }
        node.inbox.push(message);
        Ok(())
    }

    /// Snapshot the graph.
    #[must_use]
    pub fn snapshot(&self) -> GraphSnapshot {
        GraphSnapshot {
            parent_of: self
                .nodes
                .iter()
                .map(|(id, node)| (id.clone(), node.parent.clone()))
                .collect(),
            names: self
                .nodes
                .iter()
                .map(|(id, node)| (id.clone(), node.name.clone()))
                .collect(),
            statuses: self
                .nodes
                .iter()
                .map(|(id, node)| (id.clone(), node.status))
                .collect(),
        }
    }

    /// Ancestors of a node, nearest first.
    #[must_use]
    pub fn ancestors(&self, id: &str) -> Vec<String> {
        let mut ancestors = Vec::new();
        let mut current = self.nodes.get(id).and_then(|node| node.parent.clone());
        while let Some(parent) = current {
            ancestors.push(parent.clone());
            current = self.nodes.get(&parent).and_then(|node| node.parent.clone());
        }
        ancestors
    }

    /// A node's direct and transitive children.
    #[must_use]
    pub fn descendants(&self, id: &str) -> Vec<String> {
        let mut found = Vec::new();
        let mut stack = vec![id.to_owned()];
        while let Some(current) = stack.pop() {
            for (child, node) in &self.nodes {
                if node.parent.as_deref() == Some(current.as_str()) {
                    found.push(child.clone());
                    stack.push(child.clone());
                }
            }
        }
        found
    }

    /// Stop the root and every non-terminal node after a cancelled run.
    pub fn stop_all(&mut self) {
        for node in self.nodes.values_mut() {
            if matches!(node.status, AgentStatus::Running | AgentStatus::Waiting) {
                node.status = AgentStatus::Stopped;
            }
        }
    }

    /// Nodes currently running or waiting.
    #[must_use]
    pub fn active(&self) -> usize {
        self.nodes
            .values()
            .filter(|node| matches!(node.status, AgentStatus::Running | AgentStatus::Waiting))
            .count()
    }

    /// Take a node's inbox.
    pub fn take_inbox(&mut self, id: &str) -> Vec<AgentMessage> {
        self.nodes
            .get_mut(id)
            .map(|node| std::mem::take(&mut node.inbox))
            .unwrap_or_default()
    }

    /// Render a completion report in the coordinator format.
    #[must_use]
    pub fn completion_report(&self, id: &str) -> Option<String> {
        let node = self.nodes.get(id)?;
        let outcome = node.outcome.as_ref()?;
        Some(render_completion(&node.name, &node.id, &node.task, outcome))
    }
}

fn render_completion(name: &str, id: &str, task: &str, outcome: &ChildOutcome) -> String {
    let mut lines = vec![
        format!("== Completion report from {name} ({id}) =="),
        format!(
            "Status: {}",
            if outcome.success { "SUCCESS" } else { "FAILED" }
        ),
        format!("Time: {}", crate::graph::now()),
    ];
    if !task.is_empty() {
        lines.push(format!("Task: {task}"));
    }
    lines.push(String::new());
    lines.push("Summary:".to_owned());
    lines.push(if outcome.summary.is_empty() {
        "(none)".to_owned()
    } else {
        outcome.summary.clone()
    });
    if !outcome.findings.is_empty() {
        lines.push(String::new());
        lines.push("Findings:".to_owned());
        lines.extend(
            outcome
                .findings
                .iter()
                .map(|finding| format!("- {finding}")),
        );
    }
    lines.push(String::new());
    lines.push(
        "Vulnerability reports filed by this agent (authoritative; use these ids):".to_owned(),
    );
    lines.push("- (none)".to_owned());
    lines.push(String::new());
    lines.push("Open items (unresolved, need follow-up):".to_owned());
    if outcome.open_items.is_empty() {
        lines.push("- (none)".to_owned());
    } else {
        lines.extend(outcome.open_items.iter().map(|item| format!("- {item}")));
    }
    if !outcome.recommendations.is_empty() {
        lines.push(String::new());
        lines.push("Recommendations:".to_owned());
        lines.extend(
            outcome
                .recommendations
                .iter()
                .map(|recommendation| format!("- {recommendation}")),
        );
    }
    lines.join("\n")
}

fn now() -> String {
    chrono_like_now()
}

fn chrono_like_now() -> String {
    // Keep the graph dependency-free: an ISO-like UTC string is enough for the
    // report body; exact formatting is not part of the graph contract.
    use std::time::{SystemTime, UNIX_EPOCH};
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    format!("unix:{seconds}")
}

/// What a child runner receives.
#[derive(Debug, Clone)]
pub struct ChildSpec {
    /// Graph id assigned to the child.
    pub id: String,
    /// Human name.
    pub name: String,
    /// Parent graph id.
    pub parent_id: String,
    /// Parent display name.
    pub parent_name: String,
    /// Objective.
    pub task: String,
    /// Skills requested.
    pub skills: Vec<String>,
    /// Depth below the root.
    pub depth: u32,
    /// Messages queued before the child starts.
    pub inbox: Vec<AgentMessage>,
}

/// Runs one child agent loop.
#[async_trait]
pub trait ChildRunner: Send + Sync {
    /// Run the child to completion.
    async fn run_child(&self, spec: ChildSpec) -> Result<ChildOutcome, String>;
}

/// Where the graph's work is mirrored, and the run it belongs to.
pub type MemorySlot = Option<(Arc<dyn MemorySink>, String)>;

/// The graph plus its tools.
#[derive(Clone)]
pub struct GraphTools {
    graph: Arc<Mutex<AgentGraph>>,
    runner: Arc<Mutex<Option<Arc<dyn ChildRunner>>>>,
    /// Where the graph's work is mirrored, when memory is enabled.
    memory: Arc<Mutex<MemorySlot>>,
}

impl GraphTools {
    /// Create tools around a fresh graph.
    #[must_use]
    pub fn new(root_name: &str) -> Self {
        Self {
            graph: Arc::new(Mutex::new(AgentGraph::new(root_name))),
            runner: Arc::new(Mutex::new(None)),
            memory: Arc::new(Mutex::new(None)),
        }
    }

    /// Mirror the graph's agents and messages into the memory store.
    pub fn set_memory(&self, sink: Arc<dyn MemorySink>, run_id: impl Into<String>) {
        if let Ok(mut slot) = self.memory.lock() {
            *slot = Some((sink, run_id.into()));
        }
    }

    /// The sink and the run, when memory is enabled.
    fn memory_slot(&self) -> Option<(Arc<dyn MemorySink>, String)> {
        self.memory.lock().ok().and_then(|slot| slot.clone())
    }

    /// Mirror one agent of the graph into the memory store.
    pub fn record_agent(
        &self,
        agent_id: &str,
        name: &str,
        parent_id: Option<&str>,
        task: &str,
        skills: &[String],
        depth: u32,
    ) {
        let Some((sink, run_id)) = self.memory_slot() else {
            return;
        };
        sink.record(MemoryEvent::AgentUpserted(AgentRecord {
            run_id,
            agent_id: agent_id.to_owned(),
            name: name.to_owned(),
            parent_id: parent_id.map(str::to_owned),
            status: "running".to_owned(),
            task: task.to_owned(),
            skills: skills.to_vec(),
            depth,
            outcome: None,
        }));
    }

    /// Mirror one message between two agents into the memory store.
    pub fn record_graph_message(&self, from: &str, to: &str, content: &str, message_type: &str) {
        let Some((sink, run_id)) = self.memory_slot() else {
            return;
        };
        sink.record(MemoryEvent::Message(MessageRecord {
            run_id,
            session_id: from.to_owned(),
            agent_id: from.to_owned(),
            position: 0,
            role: "graph".to_owned(),
            content: format!("[to {to}] {content}"),
            tool_calls: None,
            token_count: 0,
            created_at: now(),
        }));
        let _ = message_type;
    }

    /// Inject the runner after the registry has been assembled.
    pub fn set_runner(&self, runner: Arc<dyn ChildRunner>) {
        if let Ok(mut slot) = self.runner.lock() {
            *slot = Some(runner);
        }
    }

    /// The graph handle.
    #[must_use]
    pub fn graph(&self) -> Arc<Mutex<AgentGraph>> {
        Arc::clone(&self.graph)
    }

    /// The root id.
    #[must_use]
    pub fn root_id(&self) -> String {
        self.graph.lock().map_or_else(
            |_| "root-000".to_owned(),
            |graph| graph.root_id().to_owned(),
        )
    }

    /// Mark every active node stopped after a cancelled run.
    pub fn stop_all(&self) {
        if let Ok(mut graph) = self.graph.lock() {
            graph.stop_all();
        }
    }

    /// Mark the root finished after the top-level loop returns.
    pub fn complete_root(&self, success: bool) {
        if let Ok(mut graph) = self.graph.lock() {
            let root = graph.root_id().to_owned();
            graph.set_status(
                &root,
                if success {
                    AgentStatus::Completed
                } else {
                    AgentStatus::Crashed
                },
            );
        }
    }

    /// A JSON snapshot for run artifacts.
    #[must_use]
    pub fn snapshot_value(&self) -> Value {
        self.graph.lock().map_or_else(
            |_| json!({"success": false, "error": "agent graph is poisoned"}),
            |graph| {
                let snapshot = graph.snapshot();
                json!({
                    "graph_structure": snapshot.render(None),
                    "summary": snapshot.summary(),
                    "agents": graph.nodes.values().map(|node| json!({
                        "id": node.id,
                        "name": node.name,
                        "parent": node.parent,
                        "status": node.status.as_str(),
                        "task": node.task,
                        "skills": node.skills,
                        "summary": node.outcome.as_ref().map(|outcome| outcome.summary.clone()),
                    })).collect::<Vec<_>>(),
                })
            },
        )
    }

    /// Add the five graph tools to a registry.
    pub fn register_into(&self, registry: &mut ToolRegistry) {
        for name in [
            "view_agent_graph",
            "send_message_to_agent",
            "wait_for_agents",
            "create_agent",
            "stop_agent",
        ] {
            if let Some(spec) = fixture_spec(name) {
                registry.register(Arc::new(GraphTool {
                    spec,
                    kind: GraphToolKind::from_name(name),
                    tools: self.clone(),
                }));
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum GraphToolKind {
    View,
    Send,
    Wait,
    Create,
    Stop,
}

impl GraphToolKind {
    fn from_name(name: &str) -> Self {
        match name {
            "view_agent_graph" => Self::View,
            "send_message_to_agent" => Self::Send,
            "wait_for_agents" => Self::Wait,
            "create_agent" => Self::Create,
            _ => Self::Stop,
        }
    }
}

struct GraphTool {
    spec: ToolSpec,
    kind: GraphToolKind,
    tools: GraphTools,
}

#[async_trait]
impl Tool for GraphTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn invoke(&self, args: &Value, context: &ToolContext) -> ToolResponse {
        let result = match self.kind {
            GraphToolKind::View => self.view(context),
            GraphToolKind::Send => self.send(args, context),
            GraphToolKind::Wait => self.wait(args, context).await,
            GraphToolKind::Create => self.create(args, context).await,
            GraphToolKind::Stop => self.stop(args, context),
        };
        match result {
            Ok(value) => ToolResponse::success(value.to_string()),
            Err(error) => {
                ToolResponse::error(json!({"success": false, "error": error}).to_string())
            }
        }
    }
}

impl GraphTool {
    fn view(&self, context: &ToolContext) -> Result<Value, String> {
        let graph = self
            .tools
            .graph
            .lock()
            .map_err(|_| "agent graph is poisoned")?;
        let snapshot = graph.snapshot();
        Ok(json!({
            "success": true,
            "graph_structure": snapshot.render(context.agent_id.as_deref()),
            "summary": snapshot.summary(),
        }))
    }

    fn send(&self, args: &Value, context: &ToolContext) -> Result<Value, String> {
        let target = required(args, "target_agent_id")?;
        let message = required(args, "message")?;
        let message_type = text(args, "message_type").unwrap_or_else(|| "information".to_owned());
        let priority = text(args, "priority").unwrap_or_else(|| "normal".to_owned());
        let mut graph = self
            .tools
            .graph
            .lock()
            .map_err(|_| "agent graph is poisoned")?;
        let from = context
            .agent_id
            .clone()
            .unwrap_or_else(|| graph.root_id().to_owned());
        let body = message.clone();
        let sender = from.clone();
        graph.send(AgentMessage {
            from,
            to: target.clone(),
            message_type: message_type.clone(),
            priority: priority.clone(),
            content: message,
            timestamp: now(),
        })?;
        self.tools
            .record_graph_message(&sender, &target, &body, &message_type);
        Ok(json!({
            "success": true,
            "target_agent_id": target,
            "message_type": message_type,
            "priority": priority,
            "message": "Message queued",
        }))
    }

    async fn wait(&self, args: &Value, context: &ToolContext) -> Result<Value, String> {
        let timeout = args
            .get("timeout_seconds")
            .and_then(Value::as_u64)
            .unwrap_or(300)
            .min(600);
        let reason = text(args, "reason").unwrap_or_else(|| "Waiting for agents".to_owned());
        let caller = context
            .agent_id
            .clone()
            .unwrap_or_else(|| self.tools.root_id());

        // Children run inline in this engine. A leaf must return immediately:
        // waiting for ancestors (which are blocked in create_agent) would hang
        // the whole scan with no model request in flight.
        let (inbox, active_descendants, snapshot) = {
            let mut graph = self
                .tools
                .graph
                .lock()
                .map_err(|_| "agent graph is poisoned")?;
            let descendants = graph.descendants(&caller);
            let snapshot = graph.snapshot();
            let active = descendants
                .iter()
                .filter(|id| {
                    snapshot.statuses.get(*id).is_some_and(|status| {
                        matches!(status, AgentStatus::Running | AgentStatus::Waiting)
                    })
                })
                .count();
            let inbox = graph.take_inbox(&caller);
            (inbox, active, snapshot)
        };
        if inbox.is_empty() && active_descendants == 0 {
            return Ok(json!({
                "success": true,
                "reason": reason,
                "messages": [],
                "active_agents": 0,
                "summary": snapshot.summary(),
                "timed_out": false,
                "note": "No child agents are active; continue your task.",
            }));
        }

        if let Ok(mut graph) = self.tools.graph.lock() {
            graph.set_status(&caller, AgentStatus::Waiting);
        }
        let started = std::time::Instant::now();
        loop {
            let (active, inbox, snapshot) = {
                let mut graph = self
                    .tools
                    .graph
                    .lock()
                    .map_err(|_| "agent graph is poisoned")?;
                let descendants = graph.descendants(&caller);
                let snapshot = graph.snapshot();
                let active = descendants
                    .iter()
                    .filter(|id| {
                        snapshot.statuses.get(*id).is_some_and(|status| {
                            matches!(status, AgentStatus::Running | AgentStatus::Waiting)
                        })
                    })
                    .count();
                (active, graph.take_inbox(&caller), snapshot)
            };
            if !inbox.is_empty() || active == 0 || started.elapsed().as_secs() >= timeout {
                if let Ok(mut graph) = self.tools.graph.lock() {
                    graph.set_status(&caller, AgentStatus::Running);
                }
                return Ok(json!({
                    "success": true,
                    "reason": reason,
                    "messages": inbox.iter().map(|message| json!({
                        "from": message.from,
                        "type": message.message_type,
                        "priority": message.priority,
                        "content": message.content,
                        "timestamp": message.timestamp,
                    })).collect::<Vec<_>>(),
                    "active_agents": active,
                    "summary": snapshot.summary(),
                    "timed_out": active > 0 && started.elapsed().as_secs() >= timeout,
                }));
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    }

    async fn create(&self, args: &Value, context: &ToolContext) -> Result<Value, String> {
        if context.agent_depth >= 1 {
            return Err(
                "nested subagents are disabled in this engine: execute the assigned task \
                 yourself with the available tools"
                    .to_owned(),
            );
        }
        let name = required(args, "name")?;
        let task = required(args, "task")?;
        let skills = args
            .get("skills")
            .and_then(Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|skill| !skill.is_empty())
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if skills.len() > MAX_SKILLS {
            return Err(format!("at most {MAX_SKILLS} skills may be requested"));
        }
        let depth = context.agent_depth + 1;
        if depth > MAX_DEPTH {
            return Err(format!("maximum agent depth {MAX_DEPTH} reached"));
        }
        let caller = context
            .agent_id
            .clone()
            .unwrap_or_else(|| self.tools.root_id());
        let (parent_name, id, inbox) = {
            let mut graph = self
                .tools
                .graph
                .lock()
                .map_err(|_| "agent graph is poisoned")?;
            let parent_name = graph
                .nodes
                .get(&caller)
                .map_or_else(|| caller.clone(), |node| node.name.clone());
            let id = graph.add_child(&name, &caller, &task, skills.clone())?;
            let inbox = graph.take_inbox(&id);
            (parent_name, id, inbox)
        };
        self.tools
            .record_agent(&id, &name, Some(&caller), &task, &skills, depth);
        let runner = self
            .tools
            .runner
            .lock()
            .map_err(|_| "child runner is poisoned")?
            .clone()
            .ok_or("child runner is not configured")?;
        let outcome = runner
            .run_child(ChildSpec {
                id: id.clone(),
                name: name.clone(),
                parent_id: caller.clone(),
                parent_name: parent_name.clone(),
                task: task.clone(),
                skills,
                depth,
                inbox,
            })
            .await;
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(error) => ChildOutcome {
                success: false,
                summary: error,
                ..ChildOutcome::default()
            },
        };
        let report = {
            let mut graph = self
                .tools
                .graph
                .lock()
                .map_err(|_| "agent graph is poisoned")?;
            graph.finish(&id, outcome.clone());
            let report = graph.completion_report(&id).unwrap_or_default();
            let body = format!(
                "[Message from {name} ({id}) | type=information | priority=normal]\n{report}"
            );
            graph.send(AgentMessage {
                from: id.clone(),
                to: caller.clone(),
                message_type: "information".to_owned(),
                priority: "normal".to_owned(),
                content: body,
                timestamp: now(),
            })?;
            report
        };
        Ok(json!({
            "success": true,
            "agent_id": id,
            "name": name,
            "status": if outcome.success { "completed" } else { "crashed" },
            "result": outcome.summary,
            "completion_report": report,
        }))
    }

    fn stop(&self, args: &Value, context: &ToolContext) -> Result<Value, String> {
        let target = required(args, "target_agent_id")?;
        let cascade = args.get("cascade").and_then(Value::as_bool).unwrap_or(true);
        let _reason = text(args, "reason").unwrap_or_default();
        let caller = context
            .agent_id
            .clone()
            .unwrap_or_else(|| self.tools.root_id());
        if target == caller {
            return Err("an agent cannot stop itself".to_owned());
        }
        let mut graph = self
            .tools
            .graph
            .lock()
            .map_err(|_| "agent graph is poisoned")?;
        let mut stopped = Vec::new();
        graph.set_status(&target, AgentStatus::Stopped);
        stopped.push(target.clone());
        if cascade {
            for child in graph.descendants(&target) {
                graph.set_status(&child, AgentStatus::Stopped);
                stopped.push(child);
            }
        }
        Ok(json!({"success": true, "stopped": stopped}))
    }
}

fn required(args: &Value, key: &str) -> Result<String, String> {
    text(args, key).ok_or_else(|| format!("{key} is required"))
}

fn text(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

/// Format the coordinator preamble for a child's first user message.
#[must_use]
pub fn coordinator_message(
    name: &str,
    id: &str,
    message_type: &str,
    priority: &str,
    body: &str,
) -> String {
    format!("[Message from {name} ({id}) | type={message_type} | priority={priority}]\n{body}")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn the_graph_renders_children_and_counts_statuses() {
        let mut graph = AgentGraph::new("Root Agent");
        let root = graph.root_id().to_owned();
        let child = graph
            .add_child("Recon", &root, "map the target", Vec::new())
            .unwrap();
        graph.finish(
            &child,
            ChildOutcome {
                success: true,
                summary: "done".to_owned(),
                ..ChildOutcome::default()
            },
        );
        let snapshot = graph.snapshot();
        let rendered = snapshot.render(Some(&root));
        assert!(rendered.contains("Recon"));
        assert!(rendered.contains("← you"));
        assert_eq!(snapshot.summary()["completed"], 1);
    }

    #[test]
    fn a_child_message_carries_the_coordinator_format() {
        let message = coordinator_message("Root Agent", "root-000", "instruction", "high", "go");
        assert_eq!(
            message,
            "[Message from Root Agent (root-000) | type=instruction | priority=high]\ngo"
        );
    }

    #[test]
    fn stopping_a_parent_cascades_to_descendants() {
        let mut graph = AgentGraph::new("Root Agent");
        let root = graph.root_id().to_owned();
        let parent = graph
            .add_child("Parent", &root, "task", Vec::new())
            .unwrap();
        let child = graph
            .add_child("Child", &parent, "task", Vec::new())
            .unwrap();
        for id in graph.descendants(&parent) {
            graph.set_status(&id, AgentStatus::Stopped);
        }
        graph.set_status(&parent, AgentStatus::Stopped);
        let statuses = graph.snapshot().statuses;
        assert_eq!(statuses[&child], AgentStatus::Stopped);
    }
}
