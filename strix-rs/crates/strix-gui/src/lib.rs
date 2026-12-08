//! Native Iced dashboard for the Rust Strix engine.
//!
//! The GUI mirrors the native TUI projection ([`strix_tui::TuiState`]) and
//! talks to the agent through the cooperative [`strix_agent::AgentControl`]
//! channel. It runs a scan the CLI prepared, or prepares one itself from the
//! launch wizard, and adds a findings inspector, a provider panel, run history
//! and a read-only artifact viewer.
//!
//! [`strix_agent::AgentControl`]: strix_agent::AgentControl

pub mod app;
pub mod error;
pub mod memory_worker;
pub mod panes;
pub mod run;
pub mod screenshot;
pub mod theme;
pub mod view;
pub mod worker;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use strix_agent::graph::GraphTools;
use strix_agent::{Agent, AgentControl, RunOutcome};
use strix_llm::ChatMessage;
use strix_report::ReportState;
use strix_tui::AgentActivity;
use tokio::sync::mpsc;

pub use app::{Message, State, Tab};
pub use error::{GuiError, GuiResult};

/// What the GUI returned to the caller.
#[derive(Debug, Clone)]
pub struct GuiOutcome {
    /// Why the worker stopped (or `Cancelled` on a forced quit).
    pub stop: strix_agent::StopReason,
    /// Turns executed.
    pub turns: u32,
    /// Cumulative token usage.
    pub usage: strix_llm::Usage,
    /// Final terminal tool output, when the worker produced one.
    pub final_text: Option<String>,
    /// Provider/agent error, when the worker reported one.
    pub error: Option<String>,
}

impl From<RunOutcome> for GuiOutcome {
    fn from(outcome: RunOutcome) -> Self {
        Self {
            stop: outcome.stop,
            turns: outcome.turns,
            usage: outcome.usage,
            final_text: outcome.final_text,
            error: outcome.error,
        }
    }
}

/// Run the agent in a worker thread and render the Iced dashboard on this
/// thread, mirroring [`strix_tui::run`].
///
/// # Errors
///
/// Returns [`GuiError::NoDisplay`] when no window server is available,
/// [`GuiError::Graphics`] when no renderer can be created and
/// [`GuiError::Worker`] when the agent worker thread dies.
pub fn run(
    agent: Agent,
    input: ChatMessage,
    report: Arc<Mutex<ReportState>>,
    graph: GraphTools,
    activities: Option<mpsc::UnboundedReceiver<AgentActivity>>,
) -> GuiResult<GuiOutcome> {
    let (agent_control, handle) = AgentControl::pair();
    let agent = agent.with_control(agent_control);
    let (event_tx, event_rx) = mpsc::unbounded_channel();
    let worker = worker::spawn_worker(agent, input, event_tx)?;

    let (outcome_tx, outcome_rx) = std::sync::mpsc::channel();
    let (error_tx, error_rx) = std::sync::mpsc::channel();
    let state = State::for_run(
        handle,
        event_rx,
        activities,
        report,
        graph,
        Some(outcome_tx),
        Some(error_tx),
    );

    let result = run_app(state);

    // The worker is only joined through its outcome channel; a forced quit
    // deliberately detaches it, exactly like the TUI does.
    let _ = &worker;

    if let Ok(error) = error_rx.try_recv() {
        return Err(GuiError::Worker(error));
    }
    result?;
    match outcome_rx.recv_timeout(Duration::from_secs(3)) {
        Ok(outcome) => Ok(GuiOutcome::from(outcome)),
        Err(_) => Err(GuiError::Worker(
            "agent worker exited without an outcome".to_owned(),
        )),
    }
}

/// The tab the standalone dashboard opens on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartTab {
    /// The live run.
    Monitor,
    /// The findings.
    Findings,
    /// The launch wizard.
    Launch,
    /// The provider editor.
    Provider,
    /// The run history.
    History,
    /// The artifacts.
    Artifacts,
    /// The memory browser.
    Memory,
}

impl StartTab {
    /// The tab this one maps to.
    #[must_use]
    pub fn tab(self) -> Tab {
        match self {
            Self::Monitor => Tab::Monitor,
            Self::Findings => Tab::Findings,
            Self::Launch => Tab::Launch,
            Self::Provider => Tab::Provider,
            Self::History => Tab::History,
            Self::Artifacts => Tab::Artifacts,
            Self::Memory => Tab::Memory,
        }
    }

    /// Parse a tab name.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "monitor" => Some(Self::Monitor),
            "findings" => Some(Self::Findings),
            "launch" => Some(Self::Launch),
            "provider" => Some(Self::Provider),
            "history" => Some(Self::History),
            "artifacts" => Some(Self::Artifacts),
            "memory" => Some(Self::Memory),
            _ => None,
        }
    }
}

/// Open the standalone dashboard: no scan runs until the user starts one.
///
/// # Errors
///
/// Returns [`GuiError::NoDisplay`] when no window server is available and
/// [`GuiError::Graphics`] when no renderer can be created.
pub fn run_dashboard() -> GuiResult<()> {
    let state = State::standalone();
    run_app(state)?;
    Ok(())
}

/// Open the standalone dashboard on a given tab.
///
/// # Errors
///
/// Returns [`GuiError::NoDisplay`] when no window server is available and
/// [`GuiError::Graphics`] when no renderer can be created.
pub fn run_dashboard_on(tab: StartTab) -> GuiResult<()> {
    let mut state = State::standalone();
    state.tab = tab.tab();
    run_app(state)?;
    Ok(())
}

/// Run the iced application for a prepared state.
fn run_app(state: State) -> GuiResult<()> {
    // The builder boots exactly once and its boot closure must be `Fn`, so
    // the prepared state travels through a shared cell; the fallback branch
    // is unreachable in practice.
    let boot_state = Arc::new(Mutex::new(Some(state)));
    let boot_cell = Arc::clone(&boot_state);
    let result = iced::application(
        move || {
            let taken = boot_cell.lock().ok().and_then(|mut guard| guard.take());
            match taken {
                Some(state) => (state, iced::Task::none()),
                None => (State::standalone(), iced::Task::none()),
            }
        },
        app::update,
        view::view,
    )
    .title("Strix")
    .window(iced::window::Settings {
        size: iced::Size::new(1280.0, 800.0),
        min_size: Some(iced::Size::new(860.0, 540.0)),
        ..iced::window::Settings::default()
    })
    .subscription(app::subscription)
    .theme(|state: &State| theme::theme(state.theme_mode))
    .run();
    result.map_err(GuiError::from)
}
