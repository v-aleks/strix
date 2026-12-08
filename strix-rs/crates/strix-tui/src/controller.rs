//! Terminal lifecycle, worker thread and the event loop.

use std::io;
use std::panic;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use strix_agent::graph::GraphTools;
use strix_agent::{Agent, AgentControl, AgentEvent, RunOutcome, StopReason};
use strix_llm::ChatMessage;
use strix_report::ReportState;
use thiserror::Error;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

use crate::input::{handle_key, Action};
use crate::state::{RunStatus, TuiState};
use crate::theme::Theme;
use crate::ui;

/// One event emitted by a child agent.
#[derive(Debug, Clone)]
pub struct AgentActivity {
    /// Child graph id.
    pub agent_id: String,
    /// Child display name.
    pub agent_name: String,
    /// Event itself.
    pub event: AgentEvent,
}

/// Configuration for the native TUI.
#[deprecated(
    since = "0.2.0",
    note = "the terminal UI is superseded by the Iced dashboard; use `strix dashboard`"
)]
#[derive(Debug, Clone, Copy)]
pub struct TuiConfig {
    /// Use ASCII glyphs.
    pub ascii: bool,
    /// Use ANSI colors.
    pub color: bool,
}

impl Default for TuiConfig {
    fn default() -> Self {
        Self {
            ascii: false,
            color: true,
        }
    }
}

/// What the TUI returned to the caller.
#[deprecated(
    since = "0.2.0",
    note = "the terminal UI is superseded by the Iced dashboard; use `strix dashboard`"
)]
#[derive(Debug, Clone)]
pub struct TuiOutcome {
    /// Why the worker stopped (or `Cancelled` on a forced quit).
    pub stop: StopReason,
    /// Turns executed.
    pub turns: u32,
    /// Cumulative token usage.
    pub usage: strix_llm::Usage,
    /// Final terminal tool output, when the worker produced one.
    pub final_text: Option<String>,
    /// Provider/agent error, when the worker reported one.
    pub error: Option<String>,
}

/// Errors that prevent the TUI from running.
#[deprecated(
    since = "0.2.0",
    note = "the terminal UI is superseded by the Iced dashboard; use `strix dashboard`"
)]
#[derive(Debug, Error)]
pub enum TuiError {
    /// Terminal I/O failed.
    #[error("terminal I/O: {0}")]
    Io(#[from] io::Error),
    /// The worker thread failed.
    #[error("agent worker: {0}")]
    Worker(String),
    /// The process has no terminal attached.
    #[error("stdout is not a terminal; use `strix scan --non-interactive`")]
    NotTty,
}

enum UiEvent {
    Agent(AgentEvent),
    Finished(RunOutcome),
    Failed(String),
}

struct ActivityLog {
    file: Option<std::fs::File>,
    written: usize,
}

impl ActivityLog {
    fn open(report: &Arc<Mutex<ReportState>>) -> Self {
        let path = report
            .lock()
            .ok()
            .map(|state| state.run_dir().join("activity.log"));
        let file = path.and_then(|path| {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .ok()
        });
        Self { file, written: 0 }
    }

    fn write_latest(&mut self, state: &TuiState) {
        use std::io::Write;
        let Some(file) = self.file.as_mut() else {
            return;
        };
        if state.activities.len() < self.written {
            self.written = 0;
        }
        for activity in state.activities.iter().skip(self.written) {
            let _ = writeln!(
                file,
                "{} {} {}{}",
                activity.time,
                activity.kind,
                activity.text,
                activity
                    .success
                    .map_or(String::new(), |ok| if ok { " [ok]" } else { " [err]" }
                        .to_owned())
            );
        }
        self.written = state.activities.len();
    }
}

struct TerminalGuard {
    active: bool,
}

impl TerminalGuard {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        execute!(io::stdout(), EnterAlternateScreen, crossterm::cursor::Hide)?;
        Ok(Self { active: true })
    }

    fn restore(&mut self) {
        if self.active {
            let _ = disable_raw_mode();
            let _ = execute!(io::stdout(), LeaveAlternateScreen, crossterm::cursor::Show);
            self.active = false;
        }
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

/// Run the agent in a worker thread and render the native TUI on this thread.
///
/// # Errors
///
/// Returns [`TuiError`] when the terminal cannot be initialized or the worker
/// thread dies without producing an outcome.
#[deprecated(
    since = "0.2.0",
    note = "the terminal UI is superseded by the Iced dashboard; use `strix dashboard`"
)]
#[allow(clippy::needless_pass_by_value)]
pub fn run(
    agent: Agent,
    input: ChatMessage,
    report: Arc<Mutex<ReportState>>,
    graph: GraphTools,
    config: TuiConfig,
    activities: Option<UnboundedReceiver<AgentActivity>>,
) -> Result<TuiOutcome, TuiError> {
    if !io::IsTerminal::is_terminal(&io::stdout()) {
        return Err(TuiError::NotTty);
    }

    let control = AgentControl::pair();
    let (agent_control, handle) = control;
    let agent = agent.with_control(agent_control);
    let (event_tx, event_rx) = mpsc::unbounded_channel();

    let worker = spawn_worker(agent, input, event_tx)?;

    let mut guard = TerminalGuard::enter()?;
    let main_thread = std::thread::current().id();
    let previous_hook = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        // A worker panic is caught and reported as TuiError; restoring the
        // terminal from that thread would corrupt the still-running screen.
        if std::thread::current().id() == main_thread {
            let _ = disable_raw_mode();
            let _ = execute!(io::stdout(), LeaveAlternateScreen, crossterm::cursor::Show);
            previous_hook(info);
        }
    }));

    let result = event_loop(&report, &graph, config, &handle, event_rx, activities);
    guard.restore();
    let _ = panic::take_hook();

    // The worker is joined only when the event loop has already observed its
    // outcome; a forced quit deliberately detaches it.
    let _ = &worker;
    result
}

fn panic_text(payload: &Box<dyn std::any::Any + Send>) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|text| (*text).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".to_owned())
}

fn spawn_worker(
    mut agent: Agent,
    input: ChatMessage,
    event_tx: UnboundedSender<UiEvent>,
) -> Result<std::thread::JoinHandle<()>, TuiError> {
    std::thread::Builder::new()
        .name("strix-agent".to_owned())
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|error| format!("cannot start the worker runtime: {error}"))?;
                let sink_tx = event_tx.clone();
                let sink = move |event: &AgentEvent| {
                    let _ = sink_tx.send(UiEvent::Agent(event.clone()));
                };
                let outcome = runtime.block_on(agent.run(input, &sink));
                // Send the outcome before dropping the runtime: shutdown can
                // race a still-draining IO task, and the UI must see the finish
                // even if that drop panics.
                let _ = event_tx.send(UiEvent::Finished(outcome));
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(runtime)));
                Ok::<(), String>(())
            }));
            if let Err(payload) = result {
                let _ = event_tx.send(UiEvent::Failed(format!(
                    "worker panicked: {}",
                    panic_text(&payload)
                )));
            }
        })
        .map_err(|error| TuiError::Worker(format!("cannot spawn the agent worker thread: {error}")))
}

fn event_loop(
    report: &Arc<Mutex<ReportState>>,
    graph: &GraphTools,
    config: TuiConfig,
    handle: &strix_agent::ControlHandle,
    mut events: UnboundedReceiver<UiEvent>,
    mut activities: Option<UnboundedReceiver<AgentActivity>>,
) -> Result<TuiOutcome, TuiError> {
    let theme = Theme::new(config.ascii, config.color);
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    let (max_turns, budget) = report.lock().map_or((40, None), |state| {
        let record = state.run_record();
        let config = record.get("scan_config");
        (
            config
                .and_then(|config| config.get("max_turns"))
                .and_then(serde_json::Value::as_u64)
                .and_then(|value| u32::try_from(value).ok())
                .unwrap_or(40),
            config
                .and_then(|config| config.get("budget_tokens"))
                .and_then(serde_json::Value::as_u64),
        )
    });
    let mut activity_log = ActivityLog::open(report);
    let root_id = graph.root_id();
    let mut state = TuiState::new(
        report
            .lock()
            .map_or_else(|_| "run".to_owned(), |state| state.run_name().to_owned()),
        report
            .lock()
            .ok()
            .and_then(|state| {
                state
                    .run_record()
                    .get("targets_info")
                    .and_then(serde_json::Value::as_array)
                    .and_then(|targets| targets.first())
                    .and_then(|target| target.get("target"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "agent".to_owned()),
        report
            .lock()
            .ok()
            .and_then(|state| {
                state
                    .run_record()
                    .get("scan_mode")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "deep".to_owned()),
        max_turns,
        budget,
    );
    state.status = RunStatus::Running;
    state.refresh_graph(graph);
    state.refresh_report(report);

    let mut finished: Option<RunOutcome> = None;
    let mut quit_at: Option<Instant> = None;
    let mut last_refresh = Instant::now();

    loop {
        let mut disconnected = false;
        loop {
            match events.try_recv() {
                Ok(event) => match event {
                    UiEvent::Agent(event) => {
                        state.apply_event(&root_id, &event);
                        activity_log.write_latest(&state);
                    }
                    UiEvent::Finished(outcome) => {
                        state.apply_outcome(&outcome);
                        finished = Some(outcome);
                    }
                    UiEvent::Failed(message) => {
                        state.status = RunStatus::Failed;
                        state.error = Some(message.clone());
                        return Err(TuiError::Worker(message));
                    }
                },
                Err(tokio::sync::mpsc::error::TryRecvError::Empty) => break,
                Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
        if let Some(receiver) = activities.as_mut() {
            while let Ok(activity) = receiver.try_recv() {
                state.register_agent(&activity.agent_id, &activity.agent_name);
                state.apply_event(&activity.agent_id, &activity.event);
                activity_log.write_latest(&state);
            }
        }
        if disconnected && finished.is_none() {
            return Err(TuiError::Worker(
                "agent worker exited without an outcome".to_owned(),
            ));
        }
        if last_refresh.elapsed() >= Duration::from_millis(500) {
            state.refresh_graph(graph);
            state.refresh_report(report);
            last_refresh = Instant::now();
            if let Ok(mut saved) = report.lock() {
                saved.set_progress(
                    state.turns,
                    state.usage.prompt_tokens,
                    state.usage.completion_tokens,
                    state.status.as_str(),
                );
                let _ = saved.save(false);
            }
        }
        terminal.draw(|frame| ui::render(frame, &state, theme))?;

        if let Some(outcome) = finished.as_ref() {
            return Ok(TuiOutcome {
                stop: outcome.stop,
                turns: outcome.turns,
                usage: outcome.usage,
                final_text: outcome.final_text.clone(),
                error: outcome.error.clone(),
            });
        }
        if let Some(started) = quit_at {
            if started.elapsed() >= Duration::from_secs(3) {
                return Ok(TuiOutcome {
                    stop: StopReason::Cancelled,
                    turns: state.turns,
                    usage: state.usage,
                    final_text: None,
                    error: None,
                });
            }
        }

        if event::poll(Duration::from_millis(100))? {
            if let Event::Key(key) = event::read()? {
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                match handle_key(&mut state, key) {
                    Action::Quit => {
                        if quit_at.is_some() {
                            return Ok(TuiOutcome {
                                stop: StopReason::Cancelled,
                                turns: state.turns,
                                usage: state.usage,
                                final_text: None,
                                error: None,
                            });
                        }
                        quit_at = Some(Instant::now());
                        state.status = RunStatus::Stopping;
                        "stopping".clone_into(&mut state.message);
                        handle.stop();
                    }
                    Action::TogglePause => {
                        if state.status == RunStatus::Paused {
                            handle.resume();
                            state.set_paused(false);
                        } else if quit_at.is_none() {
                            handle.pause();
                            state.set_paused(true);
                        }
                    }
                    Action::Steer(text) => {
                        handle.steer(text.clone());
                        state.apply_event(&root_id, &AgentEvent::Steered { text });
                    }
                    Action::Focus(pane) => state.focus = pane,
                    Action::CycleActivity => state.cycle_activity_channel(),
                    Action::Scroll(delta) => state.scroll_by(delta),
                    Action::Top => state.scroll_top(),
                    Action::Bottom => state.scroll_bottom(),
                    Action::None => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;
    use strix_agent::AgentConfig;
    use strix_config::{ProviderKind, Settings};
    use strix_llm::Client;

    #[test]
    fn the_activity_log_creates_the_run_directory() {
        let dir = std::env::temp_dir().join(format!(
            "strix-tui-activity-{}-{}",
            std::process::id(),
            std::thread::current().name().unwrap_or("test")
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let report = Arc::new(Mutex::new(ReportState::new("activity", dir.clone())));
        let mut log = ActivityLog::open(&report);
        let mut state = TuiState::new("activity", "target", "quick", 10, None);
        state.apply_event("root", &AgentEvent::AssistantText("saved line".to_owned()));
        log.write_latest(&state);
        let text = std::fs::read_to_string(dir.join("activity.log")).expect("log");
        assert!(text.contains("saved line"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_finish_scan_outcome_is_delivered_to_the_ui() {
        let (base, _server) = strix_mock_llm::serve_ephemeral("mock-model").await.unwrap();
        let mut settings = Settings::default();
        settings.provider.kind = ProviderKind::LlamaCpp;
        settings.provider.api_base = format!("{base}/v1");
        settings.provider.api_base_explicit = true;
        settings.provider.model = "mock-model".to_owned();
        settings.provider.extra_body = serde_json::json!({"mock_scenario": "finish_scan"});
        settings.provider.stream_first_event_timeout_secs = 1;
        settings.provider.stream_idle_timeout_secs = 1;
        settings.provider.stream_total_timeout_secs = 3;
        let client = Client::new(settings.provider.clone()).expect("client");
        let config = AgentConfig::from_settings(&settings);
        let agent = Agent::new(client, settings, config);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let worker = spawn_worker(agent, ChatMessage::user("finish"), tx).expect("worker");
        let deadline = std::time::Duration::from_secs(10);
        loop {
            let event = tokio::time::timeout(deadline, rx.recv())
                .await
                .expect("worker timed out")
                .expect("event");
            match event {
                UiEvent::Finished(outcome) => {
                    assert_eq!(outcome.stop, StopReason::ScanFinished);
                    assert!(outcome
                        .final_text
                        .as_deref()
                        .unwrap_or_default()
                        .contains("scan_completed"));
                    break;
                }
                UiEvent::Failed(error) => panic!("worker failed: {error}"),
                UiEvent::Agent(_) => {}
            }
        }
        worker.join().expect("worker join");
    }
}
