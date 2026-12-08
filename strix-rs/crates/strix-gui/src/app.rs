//! Application state, messages and the update loop.
//!
//! The GUI thread never talks to the provider directly: a worker thread runs
//! the agent loop and reports [`strix_agent::AgentEvent`]s through a channel
//! that is drained on every tick, exactly like the native TUI does. The run
//! projection is shared with `strix-tui` so both front-ends interpret events
//! identically.

use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use iced::event;
use iced::keyboard::{self, Key, Modifiers};
use iced::window;
use iced::{Subscription, Task};
use strix_agent::graph::GraphTools;
use strix_agent::{AgentEvent, ControlHandle, RunOutcome, StopReason};
use strix_report::ReportState;
use strix_tui::state::{Activity, TuiState, ACTIVITY_LIMIT};
use strix_tui::{AgentActivity, RunStatus};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::memory_worker::{MemoryWorker, Request, Response};
use crate::panes::artifacts::ArtifactsState;
use crate::panes::findings::FindingsState;
use crate::panes::history::HistoryState;
use crate::panes::launch::WizardState;
use crate::panes::memory::{MemoryRow, MemoryState};
use crate::panes::provider::{ProviderField, ProviderForm, ProviderState};
use crate::theme::{Palette, ThemeMode};
use crate::worker::UiEvent;

/// How often the worker channels are drained.
const TICK: Duration = Duration::from_millis(50);

/// How long a stopped run gets to deliver its outcome before the GUI gives
/// up and reports a cancellation, mirroring the TUI quit grace.
const QUIT_GRACE: Duration = Duration::from_secs(3);

/// How often the graph and report projections are refreshed.
const REFRESH: Duration = Duration::from_millis(500);

/// How many activity lines the feed renders.
pub const ACTIVITY_TAIL: usize = 400;

/// The tabs of the dashboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    /// The live run: status, agent tree, activity feed and controls.
    Monitor,
    /// The findings table with its detail view.
    Findings,
    /// The scan launch wizard.
    Launch,
    /// The provider readiness panel.
    Provider,
    /// The runs recorded under `strix_runs/`.
    History,
    /// The artifacts of the selected run.
    Artifacts,
    /// The `SurrealDB` artifacts of the selected run.
    Memory,
}

impl Tab {
    /// Every tab in display order.
    pub const ALL: [Self; 7] = [
        Self::Monitor,
        Self::Findings,
        Self::Launch,
        Self::Provider,
        Self::History,
        Self::Artifacts,
        Self::Memory,
    ];

    /// The tab title.
    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Self::Monitor => "Monitor",
            Self::Findings => "Findings",
            Self::Launch => "Launch",
            Self::Provider => "Provider",
            Self::History => "History",
            Self::Artifacts => "Artifacts",
            Self::Memory => "Memory",
        }
    }

    /// The next tab in display order.
    #[must_use]
    pub fn next(self) -> Self {
        let index = Self::ALL.iter().position(|tab| *tab == self).unwrap_or(0);
        Self::ALL[(index + 1) % Self::ALL.len()]
    }

    /// The previous tab in display order.
    #[must_use]
    pub fn previous(self) -> Self {
        let index = Self::ALL.iter().position(|tab| *tab == self).unwrap_or(0);
        Self::ALL[(index + Self::ALL.len() - 1) % Self::ALL.len()]
    }
}

/// Messages the GUI reacts to.
#[derive(Debug, Clone)]
pub enum Message {
    /// Periodic drain of the worker channels.
    Tick,
    /// A runtime event, such as the window being closed.
    Runtime(event::Event),
    /// A keyboard event.
    Keyboard(keyboard::Event),
    /// Switch the visible tab.
    SelectTab(Tab),
    /// Show the next tab.
    NextTab,
    /// Show the previous tab.
    PreviousTab,
    /// Pause or resume the agent.
    TogglePause,
    /// Ask the agent to stop.
    StopRun,
    /// Open the steering input.
    OpenSteer,
    /// Close the steering input without sending.
    CloseSteer,
    /// The steering text changed.
    SteerChanged(String),
    /// Send the steering text to the agent.
    SubmitSteer,
    /// Switch the activity feed to the next agent channel.
    CycleChannel,
    /// The findings table selection changed.
    SelectFinding(usize),
    /// Sort the findings by another column.
    SortFindings(crate::panes::findings::SortKey),
    /// A wizard field changed.
    WizardChanged(crate::panes::launch::WizardField, String),
    /// Start the scan the wizard describes.
    StartScan,
    /// The provider check finished.
    ProviderChecked(Result<strix_run::ProviderStatus, String>),
    /// A provider field changed.
    ProviderChanged(ProviderField, String),
    /// Write the provider configuration to the dotenv file.
    SaveProvider,
    /// The provider configuration was written.
    ProviderSaved(Result<String, String>),
    /// Open the memory store of the selected run.
    OpenMemory,
    /// Re-read the memory store.
    ReloadMemory,
    /// The worker answered.
    MemoryAnswered(Response),
    /// Read the rows of another table.
    SelectMemoryTable(String),
    /// A link inside a rendered document was clicked.
    LinkClicked(String),
    /// Refresh the provider status.
    CheckProvider,
    /// Reload the run history.
    ReloadHistory,
    /// Select a run in the history.
    SelectRun(usize),
    /// Select an artifact of the selected run.
    SelectArtifact(usize),
    /// A scan the wizard prepared is ready to attach.
    RunPrepared,
    /// Switch between the dark and the light palette.
    ToggleTheme,
}

/// Where a prepared run waits to be attached to the monitor.
pub type PreparedSlot = Arc<Mutex<Option<Result<crate::run::PreparedRun, String>>>>;

/// The active run the dashboard renders.
pub struct ActiveRun {
    /// Cooperative control over the worker.
    pub control: ControlHandle,
    /// Worker events, drained on every tick.
    pub events: UnboundedReceiver<UiEvent>,
    /// Child agent activity, drained on every tick.
    pub activities: Option<UnboundedReceiver<AgentActivity>>,
    /// Shared report state for findings and progress.
    pub report: Arc<Mutex<ReportState>>,
    /// Agent graph for the tree pane.
    pub graph: GraphTools,
    /// Root agent id used to attribute root events.
    pub root_id: String,
}

/// What one drain pass concluded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Drain {
    /// The run is still going.
    Continue,
    /// The worker delivered its outcome.
    Finished,
    /// The worker died; carry its error message.
    Failed(String),
}

/// Everything the dashboard needs.
pub struct State {
    /// The visible tab.
    pub tab: Tab,
    /// Run projection shared with the TUI semantics.
    pub projection: TuiState,
    /// The active run, when one is running.
    pub run: Option<ActiveRun>,
    /// The findings inspector.
    pub findings: FindingsState,
    /// The launch wizard.
    pub wizard: WizardState,
    /// The provider panel.
    pub provider: ProviderState,
    /// The run history.
    pub history: HistoryState,
    /// The artifact viewer.
    pub artifacts: ArtifactsState,
    /// The memory browser.
    pub memory: MemoryState,
    /// The worker that owns the embedded store.
    pub memory_worker: Option<MemoryWorker>,
    /// Status line of the dashboard.
    pub message: String,
    /// Steering input buffer; `None` when closed.
    pub steer_input: Option<String>,
    /// When the periodic projection refresh is due.
    refresh_at: Option<Instant>,
    /// Run outcome once the worker finished.
    pub outcome: Option<RunOutcome>,
    /// Worker failure message, when any.
    pub worker_error: Option<String>,
    /// Grace deadline after a stop request.
    pub quit_at: Option<Instant>,
    /// Activity log mirror in the run directory.
    pub activity_log: ActivityLog,
    /// Delivers the outcome to `run()` after the window closes.
    pub outcome_tx: Option<std_mpsc::Sender<RunOutcome>>,
    /// Delivers a worker failure to `run()`.
    pub error_tx: Option<std_mpsc::Sender<String>>,
    /// Where a prepared run waits to be attached to the monitor.
    pub prepared: Option<PreparedSlot>,
    /// The colour scheme of the dashboard.
    pub theme_mode: ThemeMode,
}

impl State {
    /// The palette the dashboard draws with.
    #[must_use]
    pub fn palette(&self) -> &'static Palette {
        match self.theme_mode {
            ThemeMode::Dark => &Palette::DARK,
            ThemeMode::Light => &Palette::LIGHT,
        }
    }
}

/// The colour scheme carried by the environment, if any.
fn theme_mode_from_env() -> ThemeMode {
    std::env::var("STRIX_GUI_THEME")
        .ok()
        .and_then(|raw| ThemeMode::parse(&raw))
        .unwrap_or_default()
}

impl State {
    /// Build the dashboard around a run that was prepared elsewhere.
    #[must_use]
    pub fn for_run(
        control: ControlHandle,
        events: UnboundedReceiver<UiEvent>,
        activities: Option<UnboundedReceiver<AgentActivity>>,
        report: Arc<Mutex<ReportState>>,
        graph: GraphTools,
        outcome_tx: Option<std_mpsc::Sender<RunOutcome>>,
        error_tx: Option<std_mpsc::Sender<String>>,
    ) -> Self {
        let (run_name, target, scan_mode, max_turns, budget) = run_metadata(&report);
        let mut projection = TuiState::new(run_name, target, scan_mode, max_turns, budget);
        projection.status = RunStatus::Running;
        projection.refresh_graph(&graph);
        projection.refresh_report(&report);
        let root_id = graph.root_id();
        let activity_log = ActivityLog::open(&report);
        let settings = strix_config::Settings::from_env().unwrap_or_default();
        let form = crate::panes::provider::ProviderForm::from_settings(&settings);
        let env_path = strix_config::env_file::find_dotenv_from(
            &std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")),
        )
        .unwrap_or_else(|| std::path::PathBuf::from(".env"));
        Self {
            tab: Tab::Monitor,
            projection,
            run: Some(ActiveRun {
                control,
                events,
                activities,
                report,
                graph,
                root_id,
            }),
            findings: FindingsState::default(),
            wizard: WizardState::default(),
            provider: ProviderState {
                form: ProviderForm { env_path, ..form },
                ..ProviderState::default()
            },
            history: HistoryState::default(),
            artifacts: ArtifactsState::default(),
            memory: MemoryState::default(),
            memory_worker: None,
            message: String::new(),
            steer_input: None,
            refresh_at: None,
            outcome: None,
            worker_error: None,
            quit_at: None,
            activity_log,
            outcome_tx,
            error_tx,
            prepared: None,
            theme_mode: theme_mode_from_env(),
        }
    }

    /// Build an empty dashboard that can launch its own scans.
    ///
    /// The provider editor starts from the settings the environment carries,
    /// so the form shows what the engine would use right now.
    #[must_use]
    pub fn standalone() -> Self {
        let settings = strix_config::Settings::from_env().unwrap_or_default();
        let form = crate::panes::provider::ProviderForm::from_settings(&settings);
        let env_path = strix_config::env_file::find_dotenv_from(
            &std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")),
        )
        .unwrap_or_else(|| std::path::PathBuf::from(".env"));
        let mut projection = TuiState::new("gui", "gui", "gui", 0, None);
        projection.status = RunStatus::Starting;
        Self {
            tab: Tab::Launch,
            projection,
            run: None,
            findings: FindingsState::default(),
            wizard: WizardState::default(),
            provider: ProviderState {
                form: ProviderForm { env_path, ..form },
                ..ProviderState::default()
            },
            history: HistoryState::default(),
            artifacts: ArtifactsState::default(),
            memory: MemoryState::default(),
            memory_worker: None,
            message: String::new(),
            steer_input: None,
            refresh_at: None,
            outcome: None,
            worker_error: None,
            quit_at: None,
            activity_log: ActivityLog {
                file: None,
                written: 0,
            },
            outcome_tx: None,
            error_tx: None,
            prepared: None,
            theme_mode: theme_mode_from_env(),
        }
    }

    /// Drain the worker channels and refresh the periodic projections.
    pub(crate) fn drain(&mut self) -> Drain {
        let mut conclusion = Drain::Continue;
        // The memory worker answers on its own thread.
        if let Some(worker) = self.memory_worker.as_mut() {
            for response in worker.drain() {
                apply_memory_answer(self, response);
            }
        }
        // The run is taken out of the state so the projection and the log can
        // be updated while the run is borrowed.
        let Some(mut run) = self.run.take() else {
            return conclusion;
        };
        while let Ok(ui_event) = run.events.try_recv() {
            match ui_event {
                UiEvent::Agent(agent_event) => {
                    self.projection.apply_event(&run.root_id, &agent_event);
                    self.activity_log.write_latest(&self.projection);
                }
                UiEvent::Finished(outcome) => {
                    self.projection.apply_outcome(&outcome);
                    self.activity_log.write_latest(&self.projection);
                    self.outcome = Some(outcome.clone());
                    if let Some(sender) = self.outcome_tx.take() {
                        let _ = sender.send(outcome);
                    }
                    conclusion = Drain::Finished;
                }
                UiEvent::Failed(message) => {
                    conclusion = Drain::Failed(message);
                }
            }
        }
        if let Some(receiver) = run.activities.as_mut() {
            while let Ok(activity) = receiver.try_recv() {
                self.projection
                    .register_agent(&activity.agent_id, &activity.agent_name);
                self.projection
                    .apply_event(&activity.agent_id, &activity.event);
                self.activity_log.write_latest(&self.projection);
            }
        }
        if self.last_refresh_due() {
            self.projection.refresh_graph(&run.graph);
            self.projection.refresh_report(&run.report);
            if let Ok(mut saved) = run.report.lock() {
                saved.set_progress(
                    self.projection.turns,
                    self.projection.usage.prompt_tokens,
                    self.projection.usage.completion_tokens,
                    self.projection.status.as_str(),
                );
                let _ = saved.save(false);
            }
        }
        self.run = Some(run);
        conclusion
    }

    /// Whether the periodic projection refresh is due.
    fn last_refresh_due(&mut self) -> bool {
        let due = self.refresh_at.is_none_or(|at| at.elapsed() >= REFRESH);
        if due {
            self.refresh_at = Some(Instant::now());
        }
        due
    }

    /// Ask the worker to stop and start the quit grace.
    pub(crate) fn request_stop(&mut self) {
        if self.outcome.is_some() {
            return;
        }
        if let Some(run) = self.run.as_ref() {
            run.control.stop();
        }
        self.projection.status = RunStatus::Stopping;
        "stopping".clone_into(&mut self.message);
        self.quit_at = Some(Instant::now());
    }

    /// Pause or resume the worker at its next boundary.
    pub(crate) fn toggle_pause(&mut self) {
        if self.outcome.is_some() {
            return;
        }
        let Some(run) = self.run.as_ref() else {
            return;
        };
        if self.projection.status == RunStatus::Paused {
            run.control.resume();
            self.projection.set_paused(false);
        } else if self.quit_at.is_none() {
            run.control.pause();
            self.projection.set_paused(true);
        }
        let _ = run;
    }

    /// Send the buffered steering text, when it is non-empty.
    pub(crate) fn submit_steer(&mut self) {
        let Some(buffer) = self.steer_input.take() else {
            return;
        };
        let text = buffer.trim().to_owned();
        if text.is_empty() {
            return;
        }
        if let Some(run) = self.run.as_ref() {
            run.control.steer(text.clone());
            let root_id = run.root_id.clone();
            self.projection
                .apply_event(&root_id, &AgentEvent::Steered { text });
            self.activity_log.write_latest(&self.projection);
        }
    }

    /// Record a cancellation when the worker never delivered an outcome.
    fn finish_cancelled(&mut self) {
        let outcome = RunOutcome {
            stop: StopReason::Cancelled,
            turns: self.projection.turns,
            usage: self.projection.usage,
            budget_used: self.projection.usage.total_tokens,
            final_text: None,
            error: None,
        };
        self.projection.apply_outcome(&outcome);
        self.outcome = Some(outcome.clone());
        if let Some(sender) = self.outcome_tx.take() {
            let _ = sender.send(outcome);
        }
    }
}

/// The iced update loop.
pub fn update(state: &mut State, message: Message) -> Task<Message> {
    match message {
        Message::Tick => match state.drain() {
            Drain::Continue => {}
            Drain::Finished => return iced::exit(),
            Drain::Failed(error) => {
                state.projection.status = RunStatus::Failed;
                state.projection.error = Some(error.clone());
                state.worker_error = Some(error.clone());
                state.message.clone_from(&error);
                if let Some(sender) = state.error_tx.take() {
                    let _ = sender.send(error);
                }
                return iced::exit();
            }
        },
        Message::Runtime(event::Event::Window(window::Event::Closed)) => {
            if state.outcome.is_some() {
                return iced::exit();
            }
            state.request_stop();
        }
        Message::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => {
            handle_key(state, &key, modifiers);
        }
        Message::Runtime(_) | Message::Keyboard(_) => {}
        Message::ToggleTheme => return crate::run::toggle_theme(state),
        Message::SelectTab(tab) => state.tab = tab,
        Message::NextTab => state.tab = state.tab.next(),
        Message::PreviousTab => state.tab = state.tab.previous(),
        Message::TogglePause => state.toggle_pause(),
        Message::StopRun => state.request_stop(),
        Message::OpenSteer => {
            if state.steer_input.is_none() && state.outcome.is_none() {
                state.steer_input = Some(String::new());
            }
        }
        Message::CloseSteer => state.steer_input = None,
        Message::SteerChanged(text) => {
            if let Some(buffer) = state.steer_input.as_mut() {
                *buffer = text;
            }
        }
        Message::SubmitSteer => state.submit_steer(),
        Message::CycleChannel => state.projection.cycle_activity_channel(),
        Message::SelectFinding(index) => {
            state.findings.select(index);
            state.findings.render_detail(&state.projection.findings);
        }
        Message::SortFindings(key) => state.findings.sort = key,
        Message::WizardChanged(field, value) => state.wizard.set(field, value),
        Message::StartScan => return crate::run::start_scan(state),
        Message::ProviderChecked(result) => state.provider.apply(result),
        Message::ProviderChanged(field, value) => state.provider.form.set(field, value),
        Message::SaveProvider => return crate::run::save_provider(state),
        Message::ProviderSaved(result) => match result {
            Ok(path) => state.provider.saved = Some(format!("saved to {path}")),
            Err(error) => state.provider.saved = Some(format!("not saved: {error}")),
        },
        Message::OpenMemory => return crate::run::open_memory(state),
        Message::ReloadMemory => {
            if state.memory.open {
                state.memory.opening = true;
                if let Some(worker) = state.memory_worker.as_ref() {
                    worker.send(Request::Counts);
                }
            }
        }
        Message::MemoryAnswered(response) => apply_memory_answer(state, response),
        Message::SelectMemoryTable(table) => {
            state.memory.table.clone_from(&table);
            if let Some(worker) = state.memory_worker.as_ref() {
                worker.send(Request::Rows { table, limit: 200 });
            }
        }
        Message::LinkClicked(url) => {
            state.message = format!("link: {url}");
        }
        Message::CheckProvider => {
            state.provider.checking = true;
            return Task::perform(check_provider_status(), |result| {
                Message::ProviderChecked(result)
            });
        }
        Message::ReloadHistory => {
            state.history.reload();
            state
                .artifacts
                .load_for(state.history.selected().map(|run| run.path.as_path()));
        }
        Message::SelectRun(index) => {
            state.history.select(index);
            state
                .artifacts
                .load_for(state.history.selected().map(|run| run.path.as_path()));
        }
        Message::SelectArtifact(index) => state.artifacts.select(index),
        Message::RunPrepared => {
            let prepared = state
                .prepared
                .as_ref()
                .and_then(|slot| slot.lock().ok().and_then(|mut slot| slot.take()));
            if let Some(prepared) = prepared {
                return crate::run::apply_prepared(state, prepared);
            }
        }
    }
    if let Some(started) = state.quit_at {
        if started.elapsed() >= QUIT_GRACE && state.outcome.is_none() {
            state.finish_cancelled();
            return iced::exit();
        }
    }
    Task::none()
}

/// Apply what the memory worker answered.
fn apply_memory_answer(state: &mut State, response: Response) {
    match response {
        Response::Opened { location } => {
            state.memory.opening = false;
            state.memory.error = None;
            let run = state.memory.run.clone().unwrap_or_else(|| location.clone());
            state.memory.apply_store(run);
            if let Some(worker) = state.memory_worker.as_ref() {
                worker.send(Request::Counts);
            }
        }
        Response::Rows(rows) => {
            state.memory.opening = false;
            state.memory.rows = rows
                .into_iter()
                .map(|record| {
                    let id = record
                        .get("id")
                        .map(ToString::to_string)
                        .unwrap_or_default();
                    MemoryRow {
                        title: crate::panes::memory::title_of(&record),
                        detail: crate::panes::memory::detail_of(&record),
                        json: serde_json::to_string_pretty(&record)
                            .unwrap_or_else(|_| record.to_string()),
                        id,
                    }
                })
                .collect();
        }
        Response::Counts(counts) => {
            state.memory.opening = false;
            state.memory.counts = counts;
            if let Some(worker) = state.memory_worker.as_ref() {
                let table = state.memory.table.clone();
                worker.send(Request::Rows { table, limit: 200 });
            }
        }
        Response::Failed(error) => {
            state.memory.opening = false;
            state.memory.error = Some(error);
        }
        Response::Closed => {
            state.memory.opening = false;
        }
    }
}

fn handle_key(state: &mut State, key: &Key, modifiers: Modifiers) {
    match (modifiers.contains(Modifiers::CTRL), key.as_ref()) {
        (true, Key::Character("q")) => state.request_stop(),
        (true, Key::Character("p")) => state.toggle_pause(),
        (true, Key::Character("s")) if state.outcome.is_none() => {
            state.steer_input = Some(String::new());
        }
        (false, Key::Named(keyboard::key::Named::Escape)) => {
            state.steer_input = None;
        }
        (false, Key::Named(keyboard::key::Named::Tab)) => {
            state.tab = state.tab.next();
        }
        _ => {}
    }
}

/// Check the configured provider for the provider panel.
async fn check_provider_status() -> Result<strix_run::ProviderStatus, String> {
    strix_run::check_provider()
        .await
        .map_err(|error| error.to_string())
}

/// The iced subscription: a tick, runtime events and keyboard events.
pub fn subscription(_state: &State) -> Subscription<Message> {
    Subscription::batch([
        iced::time::every(TICK).map(|_| Message::Tick),
        event::listen().map(Message::Runtime),
        keyboard::listen().map(Message::Keyboard),
    ])
}

/// Run metadata extracted from the report record, mirroring the TUI.
pub(crate) fn run_metadata(
    report: &Arc<Mutex<ReportState>>,
) -> (String, String, String, u32, Option<u64>) {
    let Some(state) = report.lock().ok() else {
        return (
            "run".to_owned(),
            "agent".to_owned(),
            "deep".to_owned(),
            40,
            None,
        );
    };
    let record = state.run_record();
    let config = record.get("scan_config");
    let max_turns = config
        .and_then(|config| config.get("max_turns"))
        .and_then(serde_json::Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .unwrap_or(40);
    let budget = config
        .and_then(|config| config.get("budget_tokens"))
        .and_then(serde_json::Value::as_u64);
    let run_name = state.run_name().to_owned();
    let target = record
        .get("targets_info")
        .and_then(serde_json::Value::as_array)
        .and_then(|targets| targets.first())
        .and_then(|target| target.get("target"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("agent")
        .to_owned();
    let scan_mode = record
        .get("scan_mode")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("deep")
        .to_owned();
    (run_name, target, scan_mode, max_turns, budget)
}

/// Mirror of the run activity into `strix_runs/<run>/activity.log`, the same
/// file the TUI writes.
pub struct ActivityLog {
    file: Option<std::fs::File>,
    written: usize,
}

impl ActivityLog {
    /// Open the log of the run directory.
    #[must_use]
    pub fn open(report: &Arc<Mutex<ReportState>>) -> Self {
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

    /// Append the lines the projection produced since the last call.
    pub fn write_latest(&mut self, state: &TuiState) {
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
                activity.success.map_or(String::new(), |ok| {
                    if ok { " [ok]" } else { " [err]" }.to_owned()
                }),
            );
        }
        self.written = state.activities.len();
    }
}

/// Activity lines filtered by the selected channel, newest tail last.
#[must_use]
pub fn activity_tail(projection: &TuiState) -> Vec<&Activity> {
    let filtered: Vec<&Activity> = projection
        .activities
        .iter()
        .filter(|activity| {
            projection
                .selected_agent
                .as_ref()
                .is_none_or(|selected| &activity.agent == selected)
        })
        .collect();
    let len = filtered.len();
    let start = len.saturating_sub(ACTIVITY_TAIL).min(ACTIVITY_LIMIT);
    filtered.into_iter().skip(start).collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;
    use strix_agent::AgentControl;
    use tokio::sync::mpsc;

    struct Harness {
        state: State,
        event_tx: mpsc::UnboundedSender<UiEvent>,
        outcome_rx: std::sync::mpsc::Receiver<RunOutcome>,
        error_rx: std::sync::mpsc::Receiver<String>,
        dir: std::path::PathBuf,
    }

    fn harness() -> Harness {
        let dir = std::env::temp_dir().join(format!(
            "strix-gui-test-{}-{}",
            std::process::id(),
            std::thread::current().name().unwrap_or("test")
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let report = Arc::new(Mutex::new(ReportState::new("test", dir.clone())));
        let (_agent_control, handle) = AgentControl::pair();
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let (outcome_tx, outcome_rx) = std::sync::mpsc::channel();
        let (error_tx, error_rx) = std::sync::mpsc::channel();
        let graph = GraphTools::new("Root Agent");
        let state = State::for_run(
            handle,
            event_rx,
            None,
            report,
            graph,
            Some(outcome_tx),
            Some(error_tx),
        );
        Harness {
            state,
            event_tx,
            outcome_rx,
            error_rx,
            dir,
        }
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn pause_and_resume_toggle_the_status() {
        let mut harness = harness();
        harness.state.toggle_pause();
        assert_eq!(harness.state.projection.status, RunStatus::Paused);
        harness.state.toggle_pause();
        assert_eq!(harness.state.projection.status, RunStatus::Running);
    }

    #[test]
    fn steering_appends_a_steer_line_and_clears_the_buffer() {
        let mut harness = harness();
        harness.state.steer_input = Some("check the login page".to_owned());
        harness.state.submit_steer();
        assert!(harness.state.steer_input.is_none());
        let steers: Vec<_> = harness
            .state
            .projection
            .activities
            .iter()
            .filter(|activity| activity.kind == "steer")
            .collect();
        assert_eq!(steers.len(), 1);
        assert!(steers[0].text.contains("check the login page"));
    }

    #[test]
    fn empty_steering_is_dropped() {
        let mut harness = harness();
        harness.state.steer_input = Some("   ".to_owned());
        harness.state.submit_steer();
        assert!(harness.state.projection.activities.is_empty());
    }

    #[test]
    fn draining_a_finished_outcome_delivers_it() {
        let mut harness = harness();
        let outcome = RunOutcome {
            stop: StopReason::ScanFinished,
            turns: 3,
            usage: strix_llm::Usage::default(),
            budget_used: 0,
            final_text: Some("scan_completed".to_owned()),
            error: None,
        };
        harness
            .event_tx
            .send(UiEvent::Finished(outcome.clone()))
            .expect("send");
        assert_eq!(harness.state.drain(), Drain::Finished);
        assert_eq!(harness.state.outcome, Some(outcome.clone()));
        assert_eq!(harness.state.projection.status, RunStatus::Completed);
        let received = harness.outcome_rx.try_recv().expect("outcome");
        assert_eq!(received, outcome);
    }

    #[test]
    fn draining_a_failed_worker_reports_the_error() {
        let mut harness = harness();
        harness
            .event_tx
            .send(UiEvent::Failed("provider exploded".to_owned()))
            .expect("send");
        let _ = update(&mut harness.state, Message::Tick);
        assert_eq!(
            harness.state.worker_error.as_deref(),
            Some("provider exploded")
        );
        assert_eq!(harness.state.projection.status, RunStatus::Failed);
        assert_eq!(
            harness.error_rx.try_recv().expect("error"),
            "provider exploded"
        );
    }

    #[test]
    fn agent_events_are_attributed_to_the_root() {
        let mut harness = harness();
        harness
            .event_tx
            .send(UiEvent::Agent(AgentEvent::AssistantText(
                "hello".to_owned(),
            )))
            .expect("send");
        harness.state.drain();
        let activities = &harness.state.projection.activities;
        assert_eq!(activities.len(), 1);
        let root_id = harness.state.run.as_ref().expect("run").root_id.clone();
        assert_eq!(activities[0].agent, root_id);
    }

    #[test]
    fn activity_tail_filters_by_channel_and_tails() {
        let mut state = TuiState::new("run", "target", "quick", 10, None);
        for index in 0..(ACTIVITY_TAIL + 50) {
            state.apply_event("root", &AgentEvent::AssistantText(format!("root {index}")));
        }
        state.register_agent("child", "Child Agent");
        state.apply_event("child", &AgentEvent::AssistantText("child line".to_owned()));
        state.selected_agent = Some("child".to_owned());
        let tail = activity_tail(&state);
        assert_eq!(tail.len(), 1);
        assert!(tail[0].text.contains("child line"));

        state.selected_agent = None;
        let tail = activity_tail(&state);
        assert_eq!(tail.len(), ACTIVITY_TAIL);
        assert!(tail.last().expect("last").text.contains("child line"));
        assert!(tail.first().expect("first").text.contains("root 51"));
    }

    #[test]
    fn the_tabs_wrap_around() {
        assert_eq!(Tab::Monitor.next(), Tab::Findings);
        assert_eq!(Tab::Monitor.previous(), Tab::Memory);
        assert_eq!(Tab::Memory.next(), Tab::Monitor);
        assert_eq!(Tab::ALL.len(), 7);
    }

    #[test]
    fn a_stop_request_marks_the_run_stopping() {
        let mut harness = harness();
        harness.state.request_stop();
        assert_eq!(harness.state.projection.status, RunStatus::Stopping);
        assert!(harness.state.quit_at.is_some());
    }
}
