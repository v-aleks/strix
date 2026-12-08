//! The child-agent runner shared by every front-end.
//!
//! Subagents are spawned by the graph tools; the runner starts a child agent
//! with its own current-thread runtime, mirrors its events into the run log
//! and reports them to the optional activity channel the front-end consumes.

use std::io::Write;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use strix_agent::graph::{coordinator_message, ChildOutcome, ChildRunner, ChildSpec};
use strix_agent::{Agent, AgentConfig, AgentEvent};
use strix_config::Settings;
use strix_llm::{ChatMessage, Client};
use strix_tools::ToolRegistry;
use strix_tui::AgentActivity;
use tokio::sync::mpsc::UnboundedSender;

/// Runs one child agent for the agent graph.
pub struct RunChildRunner {
    /// The provider client.
    pub client: Client,
    /// The provider settings.
    pub settings: Settings,
    /// The agent configuration the root was built with.
    pub config: AgentConfig,
    /// The tool registry the child inherits.
    pub registry: ToolRegistry,
    /// Where the child's work is mirrored.
    pub log: Arc<Mutex<Option<std::fs::File>>>,
    /// The activity channel the front-end consumes.
    pub activity: Option<UnboundedSender<AgentActivity>>,
    /// The memory sink the child's work is recorded in.
    pub memory: Arc<dyn strix_memory::MemorySink>,
    /// The run the child belongs to.
    pub run_id: String,
}

#[async_trait]
impl ChildRunner for RunChildRunner {
    async fn run_child(&self, spec: ChildSpec) -> Result<ChildOutcome, String> {
        let input = coordinator_message(
            &spec.parent_name,
            &spec.parent_id,
            "instruction",
            "normal",
            &spec.task,
        );
        let client = self.client.clone();
        let settings = self.settings.clone();
        let mut config = self.config.clone();
        let log = Arc::clone(&self.log);
        let activity = self.activity.clone();
        let agent_id = spec.id.clone();
        let agent_name = spec.name.clone();
        config.system_prompt.push_str(
            "\n\nYou are a SUBAGENT, not the root orchestrator. Execute the assigned task \
             yourself using the available tools. Do not call create_agent: nested subagents \
             are disabled. When the task is done, call finish_scan with a report of what you \
             actually observed.",
        );
        let registry = self.registry.clone();
        let memory = Arc::clone(&self.memory);
        let run_id = self.run_id.clone();
        let id = spec.id.clone();
        let depth = spec.depth;
        let joined = tokio::task::spawn_blocking(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|error| format!("child runtime: {error}"))?;
            let outcome = runtime.block_on(async move {
                let mut child = Agent::new(client, settings, config)
                    .with_registry(registry)
                    .with_agent_identity(id, depth)
                    .with_memory(memory, run_id);
                let sink = move |event: &AgentEvent| {
                    if let Some(sender) = activity.as_ref() {
                        let _ = sender.send(AgentActivity {
                            agent_id: agent_id.clone(),
                            agent_name: agent_name.clone(),
                            event: event.clone(),
                        });
                    }
                    let Ok(mut guard) = log.lock() else {
                        return;
                    };
                    let Some(file) = guard.as_mut() else {
                        return;
                    };
                    let line = match event {
                        AgentEvent::TurnStarted(turn) => format!("turn {}", turn + 1),
                        AgentEvent::AssistantText(text) => {
                            format!("text {}", preview(text))
                        }
                        AgentEvent::ToolCall { name, arguments } => {
                            format!("tool {name} {}", preview(arguments))
                        }
                        AgentEvent::ToolResult {
                            name,
                            success,
                            content,
                        } => format!(
                            "result {name} [{}] {}",
                            if *success { "ok" } else { "error" },
                            preview(content)
                        ),
                        AgentEvent::Usage(_) => return,
                        AgentEvent::Steered { text } => format!("steer {text}"),
                        AgentEvent::Compacted { before, after } => {
                            format!("compaction {before}->{after}")
                        }
                    };
                    let _ = writeln!(file, "{agent_id} {agent_name} {line}");
                };
                child.run(ChatMessage::user(input), &sink).await
            });
            Ok::<ChildOutcome, String>(ChildOutcome {
                success: matches!(
                    outcome.stop,
                    strix_agent::StopReason::Completed | strix_agent::StopReason::ScanFinished
                ),
                summary: outcome.final_text.unwrap_or_else(|| {
                    format!("child stopped with reason {}", outcome.stop.as_str())
                }),
                findings: Vec::new(),
                open_items: Vec::new(),
                recommendations: Vec::new(),
            })
        })
        .await
        .map_err(|error| format!("child task failed: {error}"))??;
        Ok(joined)
    }
}

/// A short, single-line preview of a tool payload.
fn preview(content: &str) -> String {
    const MAX: usize = 600;
    if content.chars().count() <= MAX {
        return content.to_owned();
    }
    let head: String = content.chars().take(MAX).collect();
    format!("{head}…")
}
