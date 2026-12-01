//! TUI projection of the run: metadata, agents, activity and findings.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use strix_agent::graph::GraphTools;
use strix_agent::{AgentEvent, RunOutcome, StopReason};
use strix_llm::Usage;
use strix_report::ReportState;

/// Upper bound on the activity ring.
pub const ACTIVITY_LIMIT: usize = 2_000;

/// Which pane owns keyboard scrolling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    /// Agent tree.
    Agents,
    /// Tool/text activity.
    Activity,
    /// Findings table.
    Findings,
}

impl Pane {
    /// Next pane in Tab order.
    #[must_use]
    pub fn next(self) -> Self {
        match self {
            Self::Agents => Self::Activity,
            Self::Activity => Self::Findings,
            Self::Findings => Self::Agents,
        }
    }

    /// Previous pane in Tab order.
    #[must_use]
    pub fn previous(self) -> Self {
        match self {
            Self::Agents => Self::Findings,
            Self::Activity => Self::Agents,
            Self::Findings => Self::Activity,
        }
    }
}

/// High-level run state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus {
    /// Worker is starting.
    Starting,
    /// Agent loop is running.
    Running,
    /// Operator paused the worker.
    Paused,
    /// Stop requested; waiting for the worker boundary.
    Stopping,
    /// Finished successfully.
    Completed,
    /// Finished with an error.
    Failed,
    /// Stopped by the operator.
    Cancelled,
}

impl RunStatus {
    /// Lowercase label for the header.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Stopping => "stopping",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

/// One agent row from the graph snapshot.
#[derive(Debug, Clone)]
pub struct AgentRow {
    /// Graph id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Parent id.
    pub parent: Option<String>,
    /// Graph status.
    pub status: String,
    /// One-line objective.
    pub task: String,
    /// Indent depth.
    pub depth: usize,
}

/// One activity line.
#[derive(Debug, Clone)]
pub struct Activity {
    /// Wall-clock time for display.
    pub time: String,
    /// Agent that produced it (root by default).
    pub agent: String,
    /// Kind: turn, text, tool, result, compaction, steer, system.
    pub kind: String,
    /// Body/preview.
    pub text: String,
    /// Tool success, when the line is a result.
    pub success: Option<bool>,
    /// Tool duration.
    pub duration_ms: Option<u128>,
    /// Correlation key for a tool call awaiting its result.
    pub pending_tool: Option<String>,
}

/// One finding row.
#[derive(Debug, Clone)]
pub struct FindingRow {
    /// Report id.
    pub id: String,
    /// Lowercase severity.
    pub severity: String,
    /// Title.
    pub title: String,
    /// Target or endpoint.
    pub target: String,
}

/// Everything the renderer needs.
pub struct TuiState {
    /// Run name.
    pub run_name: String,
    /// First target.
    pub target: String,
    /// Scan mode.
    pub scan_mode: String,
    /// Start instant.
    pub started: Instant,
    /// Current status.
    pub status: RunStatus,
    /// Turns executed.
    pub turns: u32,
    /// Turn cap.
    pub max_turns: u32,
    /// Cumulative usage.
    pub usage: Usage,
    /// Token budget.
    pub budget: Option<u64>,
    /// Graph rows.
    pub agents: Vec<AgentRow>,
    /// Display names by agent id.
    pub agent_names: BTreeMap<String, String>,
    /// Activity channel filter; `None` shows all agents.
    pub selected_agent: Option<String>,
    /// Activity ring (newest last).
    pub activities: VecDeque<Activity>,
    /// Findings.
    pub findings: Vec<FindingRow>,
    /// Selected pane.
    pub focus: Pane,
    /// Scroll offset per pane.
    pub scroll: [u16; 3],
    /// Whether activity follows the tail.
    pub follow: bool,
    /// Help overlay.
    pub help_open: bool,
    /// Steer input buffer; `None` when closed.
    pub steer_input: Option<String>,
    /// Status line message.
    pub message: String,
    /// Last error.
    pub error: Option<String>,
    /// Sequence for pending tool correlation.
    sequence: u64,
}

impl TuiState {
    /// Build the initial projection.
    #[must_use]
    pub fn new(
        run_name: impl Into<String>,
        target: impl Into<String>,
        scan_mode: impl Into<String>,
        max_turns: u32,
        budget: Option<u64>,
    ) -> Self {
        Self {
            run_name: run_name.into(),
            target: target.into(),
            scan_mode: scan_mode.into(),
            started: Instant::now(),
            status: RunStatus::Starting,
            turns: 0,
            max_turns,
            usage: Usage::default(),
            budget,
            agents: Vec::new(),
            agent_names: BTreeMap::new(),
            selected_agent: None,
            activities: VecDeque::new(),
            findings: Vec::new(),
            focus: Pane::Agents,
            scroll: [0; 3],
            follow: true,
            help_open: false,
            steer_input: None,
            message: "starting".to_owned(),
            error: None,
            sequence: 0,
        }
    }

    /// Seconds since the run started.
    #[must_use]
    pub fn elapsed_seconds(&self) -> u64 {
        self.started.elapsed().as_secs()
    }

    /// Apply one agent event.
    pub fn apply_event(&mut self, agent: &str, event: &AgentEvent) {
        self.status = RunStatus::Running;
        "running".clone_into(&mut self.message);
        match event {
            AgentEvent::TurnStarted(turn) => {
                self.turns = turn.saturating_add(1);
                self.push(agent, "turn", format!("turn {}", self.turns), None, None);
            }
            AgentEvent::AssistantText(text) => {
                self.push(agent, "text", text.clone(), None, None);
            }
            AgentEvent::ToolCall { name, arguments } => {
                self.sequence += 1;
                let key = format!("{}:{}:{}", agent, name, self.sequence);
                self.push_pending(agent, "tool", format!("{name} {arguments}"), key);
            }
            AgentEvent::ToolResult {
                name,
                success,
                content,
            } => {
                self.close_tool(agent, name, *success, content);
            }
            AgentEvent::Usage(usage) => {
                self.usage = *usage;
            }
            AgentEvent::Steered { text } => {
                self.push(agent, "steer", text.clone(), None, None);
            }
            AgentEvent::Compacted { before, after } => {
                self.push(
                    agent,
                    "compaction",
                    format!("compacted {before} messages into {after}"),
                    None,
                    None,
                );
            }
        }
    }

    fn push_pending(&mut self, agent: &str, kind: &str, text: String, key: String) {
        if self.activities.len() >= ACTIVITY_LIMIT {
            self.activities.pop_front();
        }
        self.activities.push_back(Activity {
            time: now_clock(),
            agent: agent.to_owned(),
            kind: kind.to_owned(),
            text,
            success: None,
            duration_ms: None,
            pending_tool: Some(key),
        });
        self.follow = true;
    }

    fn push(
        &mut self,
        agent: &str,
        kind: &str,
        text: String,
        success: Option<bool>,
        duration_ms: Option<u128>,
    ) {
        if self.activities.len() >= ACTIVITY_LIMIT {
            self.activities.pop_front();
        }
        self.activities.push_back(Activity {
            time: now_clock(),
            agent: agent.to_owned(),
            kind: kind.to_owned(),
            text,
            success,
            duration_ms,
            pending_tool: None,
        });
        self.follow = true;
    }

    fn close_tool(&mut self, agent: &str, name: &str, success: bool, text: &str) {
        // The pending call may be from any agent; tools on one worker are
        // sequential, so the newest pending name match is the right one.
        let found = self.activities.iter().rposition(|activity| {
            activity.pending_tool.is_some()
                && activity.agent == agent
                && activity.text.starts_with(name)
        });
        if let Some(index) = found {
            if let Some(activity) = self.activities.get_mut(index) {
                activity.pending_tool = None;
                activity.success = Some(success);
                activity.text = format!("{name} {text}");
            }
        } else {
            self.push(
                agent,
                "result",
                format!("{name} {text}"),
                Some(success),
                None,
            );
        }
    }

    /// Remember a display name for an agent id.
    pub fn register_agent(&mut self, id: &str, name: &str) {
        self.agent_names.insert(id.to_owned(), name.to_owned());
    }

    /// Channels available for the activity pane, root first.
    #[must_use]
    pub fn activity_channels(&self) -> Vec<String> {
        let mut channels = BTreeSet::new();
        for activity in &self.activities {
            channels.insert(activity.agent.clone());
        }
        for agent in &self.agents {
            channels.insert(agent.id.clone());
        }
        channels.into_iter().collect()
    }

    /// Switch the activity pane to the next agent channel (All → each agent).
    pub fn cycle_activity_channel(&mut self) {
        let channels = self.activity_channels();
        let next = match self
            .selected_agent
            .as_ref()
            .and_then(|selected| channels.iter().position(|channel| channel == selected))
        {
            Some(index) => {
                let next = index + 1;
                if next >= channels.len() {
                    None
                } else {
                    channels.get(next).cloned()
                }
            }
            None => channels.first().cloned(),
        };
        self.selected_agent = next;
        self.scroll[Pane::Activity as usize] = 0;
        self.follow = true;
    }

    /// Mark the run finished.
    pub fn apply_outcome(&mut self, outcome: &RunOutcome) {
        self.turns = self.turns.max(outcome.turns);
        self.usage = outcome.usage;
        self.status = match outcome.stop {
            StopReason::Completed | StopReason::ScanFinished | StopReason::WaitForUser => {
                RunStatus::Completed
            }
            StopReason::Cancelled => RunStatus::Cancelled,
            _ => RunStatus::Failed,
        };
        self.error.clone_from(&outcome.error);
        outcome.stop.as_str().clone_into(&mut self.message);
    }

    /// Refresh the agent tree from the graph.
    pub fn refresh_graph(&mut self, graph: &GraphTools) {
        let snapshot = graph.snapshot_value();
        let Some(agents) = snapshot.get("agents").and_then(serde_json::Value::as_array) else {
            return;
        };
        let parents: std::collections::BTreeMap<String, Option<String>> = agents
            .iter()
            .filter_map(|agent| {
                Some((
                    agent.get("id")?.as_str()?.to_owned(),
                    agent
                        .get("parent")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned),
                ))
            })
            .collect();
        let mut rows: Vec<AgentRow> = agents
            .iter()
            .filter_map(|agent| {
                Some(AgentRow {
                    id: agent.get("id")?.as_str()?.to_owned(),
                    name: agent.get("name")?.as_str()?.to_owned(),
                    parent: agent
                        .get("parent")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned),
                    status: agent
                        .get("status")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("?")
                        .to_owned(),
                    task: agent
                        .get("task")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    depth: 0,
                })
            })
            .collect();
        rows.sort_by(|left, right| left.id.cmp(&right.id));
        for row in &mut rows {
            let mut depth = 0;
            let mut current = row.parent.clone();
            while let Some(parent) = current {
                depth += 1;
                current = parents.get(&parent).cloned().flatten();
                if depth > 8 {
                    break;
                }
            }
            row.depth = depth;
        }
        for row in &rows {
            self.agent_names.insert(row.id.clone(), row.name.clone());
        }
        self.agents = rows;
    }

    /// Refresh findings from shared report state.
    pub fn refresh_report(&mut self, report: &Arc<Mutex<ReportState>>) {
        let Ok(state) = report.lock() else {
            return;
        };
        self.findings = state
            .findings()
            .iter()
            .filter_map(|finding| {
                Some(FindingRow {
                    id: finding.get("id")?.as_str()?.to_owned(),
                    severity: finding
                        .get("severity")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("info")
                        .to_owned(),
                    title: finding
                        .get("title")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    target: finding
                        .get("endpoint")
                        .or_else(|| finding.get("target"))
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                })
            })
            .collect();
    }

    /// Toggle pause state locally.
    pub fn set_paused(&mut self, paused: bool) {
        if paused {
            self.status = RunStatus::Paused;
            "paused".clone_into(&mut self.message);
        } else if self.status == RunStatus::Paused {
            self.status = RunStatus::Running;
            "running".clone_into(&mut self.message);
        }
    }

    /// Scroll the focused pane.
    pub fn scroll_by(&mut self, delta: i16) {
        let index = self.focus as usize;
        let current = self.scroll[index];
        self.scroll[index] = if delta.is_negative() {
            current.saturating_sub(delta.unsigned_abs())
        } else {
            current.saturating_add(u16::try_from(delta).unwrap_or(0))
        };
        if self.focus == Pane::Activity && delta.is_negative() {
            self.follow = false;
        }
    }

    /// Scroll the focused pane to the top.
    pub fn scroll_top(&mut self) {
        self.scroll[self.focus as usize] = 0;
        if self.focus == Pane::Activity {
            self.follow = false;
        }
    }

    /// Scroll the focused pane to the bottom.
    pub fn scroll_bottom(&mut self) {
        self.scroll[self.focus as usize] = u16::MAX;
        if self.focus == Pane::Activity {
            self.follow = true;
        }
    }

    /// Number of visible activity lines.
    #[must_use]
    pub fn activity_slice(&self, height: usize) -> Vec<&Activity> {
        let filtered: Vec<&Activity> = self
            .activities
            .iter()
            .filter(|activity| {
                self.selected_agent
                    .as_ref()
                    .map_or(true, |selected| &activity.agent == selected)
            })
            .collect();
        let len = filtered.len();
        let start = if self.follow {
            len.saturating_sub(height)
        } else {
            usize::from(self.scroll[Pane::Activity as usize]).min(len)
        };
        filtered.into_iter().skip(start).take(height).collect()
    }
}

fn now_clock() -> String {
    chrono::Local::now().format("%H:%M:%S").to_string()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn tool_calls_and_results_correlate() {
        let mut state = TuiState::new("run", "https://example.test", "quick", 10, None);
        state.apply_event(
            "root",
            &AgentEvent::ToolCall {
                name: "think".to_owned(),
                arguments: "{\"thought\":\"x\"}".to_owned(),
            },
        );
        state.apply_event(
            "root",
            &AgentEvent::ToolResult {
                name: "think".to_owned(),
                success: true,
                content: "ok".to_owned(),
            },
        );
        assert_eq!(state.activities.len(), 1);
        assert_eq!(state.activities[0].success, Some(true));
        assert!(state.activities[0].text.contains("ok"));
    }

    #[test]
    fn the_activity_ring_is_bounded() {
        let mut state = TuiState::new("run", "t", "quick", 10, None);
        for turn in 0..(ACTIVITY_LIMIT + 25) {
            state.apply_event(
                "root",
                &AgentEvent::TurnStarted(u32::try_from(turn).unwrap_or(u32::MAX)),
            );
        }
        assert_eq!(state.activities.len(), ACTIVITY_LIMIT);
    }

    #[test]
    fn panes_cycle_in_both_directions() {
        assert_eq!(Pane::Agents.next(), Pane::Activity);
        assert_eq!(Pane::Activity.next(), Pane::Findings);
        assert_eq!(Pane::Findings.next(), Pane::Agents);
        assert_eq!(Pane::Agents.previous(), Pane::Findings);
    }
}

#[cfg(test)]
mod channel_tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn activity_can_be_filtered_to_one_agent() {
        let mut state = TuiState::new("run", "t", "quick", 10, None);
        state.register_agent("root-000", "Root Agent");
        state.register_agent("00000001", "Recon");
        state.apply_event(
            "root-000",
            &AgentEvent::AssistantText("root line".to_owned()),
        );
        state.apply_event(
            "00000001",
            &AgentEvent::AssistantText("child line".to_owned()),
        );
        assert_eq!(state.activity_slice(10).len(), 2);
        state.selected_agent = Some("00000001".to_owned());
        let lines = state.activity_slice(10);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].text.contains("child line"));
        state.cycle_activity_channel();
        assert!(state.selected_agent.is_some());
    }

    #[test]
    fn full_assistant_text_is_kept_not_previewed() {
        let mut state = TuiState::new("run", "t", "quick", 10, None);
        let long = "x".repeat(5_000);
        state.apply_event("root-000", &AgentEvent::AssistantText(long.clone()));
        assert_eq!(state.activities.back().expect("activity").text, long);
    }
}
