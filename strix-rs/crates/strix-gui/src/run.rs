//! Starting a scan from the dashboard and attaching it to the monitor.

use std::sync::{Arc, Mutex};

use iced::Task;
use strix_agent::{AgentControl, RunOutcome};
use strix_llm::ChatMessage;
use strix_report::ReportState;
use strix_tui::RunStatus;

use crate::app::{ActiveRun, Message, State};
use crate::memory_worker::Request;
use crate::worker::spawn_worker;

/// A run the dashboard prepared itself.
pub struct PreparedRun {
    /// The root agent.
    pub agent: strix_agent::Agent,
    /// The first user message.
    pub input: String,
    /// The shared report state.
    pub report_state: Arc<Mutex<ReportState>>,
    /// The agent graph.
    pub graph_tools: strix_agent::graph::GraphTools,
    /// The child-agent activity channel.
    pub activity_rx: Option<tokio::sync::mpsc::UnboundedReceiver<strix_tui::AgentActivity>>,
    /// The run id.
    pub run_id: String,
}

/// Prepare the scan the wizard describes.
///
/// # Errors
///
/// Returns the validation message of the wizard.
pub async fn prepare_scan(request: strix_run::RunRequest) -> Result<PreparedRun, String> {
    prepare_scan_with(request, strix_config::Settings::default()).await
}

/// Prepare the scan the wizard describes with explicit provider settings.
///
/// # Errors
///
/// Returns the validation message of the wizard.
pub async fn prepare_scan_with(
    request: strix_run::RunRequest,
    settings: strix_config::Settings,
) -> Result<PreparedRun, String> {
    let prepared = strix_run::prepare_with(&request, settings)
        .await
        .map_err(|error| error.to_string())?;
    Ok(PreparedRun {
        agent: prepared.agent,
        input: prepared.input,
        report_state: prepared.report_state,
        graph_tools: prepared.graph_tools,
        activity_rx: prepared.activity_rx,
        run_id: prepared.run_id,
    })
}

/// Start the scan the wizard describes.
///
/// The provider the editor holds is the one the scan talks to: the form is
/// applied on top of the settings the environment carries.
pub fn start_scan(state: &mut State) -> Task<Message> {
    let request = match state.wizard.to_request() {
        Ok(request) => request,
        Err(error) => {
            state.wizard.error = Some(error);
            return Task::none();
        }
    };
    let mut settings = strix_config::Settings::from_env().unwrap_or_default();
    match state.provider.form.to_settings(&settings) {
        Ok(provider) => settings.provider = provider,
        Err(error) => {
            state.wizard.error = Some(error);
            return Task::none();
        }
    }
    state.wizard.error = None;
    "preparing the run…".clone_into(&mut state.message);
    let slot = Arc::new(Mutex::new(None));
    state.prepared = Some(Arc::clone(&slot));
    Task::perform(
        async move {
            let result = prepare_scan_with(request, settings).await;
            if let Ok(mut guard) = slot.lock() {
                *guard = Some(result);
            }
        },
        |()| Message::RunPrepared,
    )
}

/// Attach a prepared run to the monitor and start its worker.
pub fn apply_prepared(state: &mut State, result: Result<PreparedRun, String>) -> Task<Message> {
    let prepared = match result {
        Ok(prepared) => prepared,
        Err(error) => {
            state.wizard.error = Some(error.clone());
            state.message = error;
            return Task::none();
        }
    };

    let (agent_control, handle) = AgentControl::pair();
    let agent = prepared.agent.with_control(agent_control);
    let (event_tx, event_rx) = tokio::sync::mpsc::unbounded_channel();
    if let Err(error) = spawn_worker(agent, ChatMessage::user(prepared.input), event_tx) {
        state.wizard.error = Some(error.to_string());
        state.message = error.to_string();
        return Task::none();
    }

    let graph_tools = prepared.graph_tools;
    let report_state = prepared.report_state;
    let root_id = graph_tools.root_id();
    let (run_name, target, scan_mode, max_turns, budget) = crate::app::run_metadata(&report_state);
    let mut projection = strix_tui::TuiState::new(run_name, target, scan_mode, max_turns, budget);
    projection.status = RunStatus::Running;
    projection.refresh_graph(&graph_tools);
    projection.refresh_report(&report_state);

    state.projection = projection;
    state.activity_log = crate::app::ActivityLog::open(&report_state);
    state.findings = crate::panes::findings::FindingsState::default();
    state.run = Some(ActiveRun {
        control: handle,
        events: event_rx,
        activities: prepared.activity_rx,
        report: report_state,
        graph: graph_tools,
        root_id,
    });
    state.outcome = None;
    state.worker_error = None;
    state.quit_at = None;
    state.tab = crate::app::Tab::Monitor;
    state.message = format!("run {} started", prepared.run_id);
    Task::none()
}

/// Switch between the dark and the light palette.
///
/// The choice is written to the dotenv file so the next start keeps it; a
/// write failure does not stop the switch, it only shows in the status line.
pub fn toggle_theme(state: &mut State) -> Task<Message> {
    use crate::theme::ThemeMode;
    state.theme_mode = match state.theme_mode {
        ThemeMode::Dark => ThemeMode::Light,
        ThemeMode::Light => ThemeMode::Dark,
    };
    let path = state.provider.form.env_path.clone();
    let entries = vec![(
        "STRIX_GUI_THEME".to_owned(),
        state.theme_mode.as_str().to_owned(),
    )];
    match strix_config::env_file::update_env_file(&path, &entries) {
        Ok(()) => state
            .message
            .clone_from(&format!("theme: {}", state.theme_mode.as_str())),
        Err(error) => state.message = format!("theme switched, not saved: {error}"),
    }
    Task::none()
}

/// Write the provider configuration of the editor to the dotenv file.
///
/// # Errors
///
/// Returns the message of the editor when a field cannot be read.
pub fn save_provider(state: &mut State) -> Task<Message> {
    let entries = match state.provider.form.to_env_entries() {
        Ok(entries) => entries,
        Err(error) => {
            state.provider.saved = Some(format!("not saved: {error}"));
            return Task::none();
        }
    };
    let path = state.provider.form.env_path.clone();
    let result = strix_config::env_file::update_env_file(&path, &entries)
        .map(|()| path.display().to_string());
    Task::done(Message::ProviderSaved(result))
}

/// Open the memory store of the selected run.
///
/// The store is embedded: it lives in the run directory and is opened as a
/// file, so no server has to run.
pub fn open_memory(state: &mut State) -> Task<Message> {
    let Some(run) = state.history.selected().cloned() else {
        state.memory.apply_error("select a run first".to_owned());
        return Task::none();
    };
    let location = crate::panes::memory::store_dir(&run.path);
    if !location.is_dir() {
        state
            .memory
            .apply_error(format!("{} keeps no memory store", run.name));
        return Task::none();
    }
    let url = format!("surrealkv://{}", location.display());
    state.memory.opening = true;
    state.memory.error = None;
    state.memory.run = Some(run.name.clone());

    let worker = state
        .memory_worker
        .get_or_insert_with(crate::memory_worker::MemoryWorker::start);
    worker.send(Request::Open {
        url,
        namespace: "strix_memory".to_owned(),
        database: "memory".to_owned(),
    });
    Task::none()
}

/// The outcome of a dashboard-launched run, when one is available.
#[must_use]
pub fn outcome(state: &State) -> Option<RunOutcome> {
    state.outcome.clone()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::prepare_scan_with;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_wizard_prepares_a_runnable_scan() {
        let (base, _server) = strix_mock_llm::serve_ephemeral("mock-model")
            .await
            .expect("mock");
        let mut request = strix_run::RunRequest::scan("https://example.test");
        request.scan_mode = "quick".to_owned();
        request.max_turns = Some(1);
        request.run_name = Some("gui-run".to_owned());
        request.want_activity = true;

        let mut settings = strix_config::Settings::default();
        settings.provider.kind = strix_config::ProviderKind::LlamaCpp;
        settings.provider.api_base = format!("{base}/v1");
        settings.provider.api_base_explicit = true;
        settings.provider.model = "mock-model".to_owned();
        settings.provider.stream_first_event_timeout_secs = 1;
        settings.provider.stream_idle_timeout_secs = 1;
        settings.provider.stream_total_timeout_secs = 3;

        let prepared = prepare_scan_with(request, settings)
            .await
            .expect("prepared");
        assert_eq!(prepared.run_id, "gui-run");
        assert!(prepared.input.contains("example.test"));
        assert!(prepared.activity_rx.is_some());
    }
}
