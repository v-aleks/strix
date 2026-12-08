//! Shared run preparation for the Rust Strix engine.
//!
//! Both the CLI and the Iced dashboard need the same pipeline: connect to
//! the provider, build the agent configuration, start the optional Docker
//! sandbox, open the memory store, assemble the tool registry and the agent
//! graph, and create the run directory. That pipeline lives here so the
//! front-ends only decide how the run is presented.

pub mod child;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use strix_agent::graph::GraphTools;
use strix_agent::{Agent, AgentConfig, SessionStore};
use strix_config::Settings;
use strix_integrations::{McpManager, WebTools};
use strix_llm::{preflight, Client};
use strix_memory::MemorySink;
use strix_proxy::ProxyTools;
use strix_report::{ReportState, ReportToolset};
use strix_runtime::{caido, Sandbox, SandboxConfig};
use strix_tools::ToolRegistry;
use strix_tui::AgentActivity;
use thiserror::Error;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

pub use child::RunChildRunner;

/// Why a run could not be prepared.
#[derive(Debug, Error)]
pub enum PrepareError {
    /// The provider could not be reached.
    #[error("cannot connect to the provider: {0}")]
    Provider(String),
    /// The provider answered but is not ready for a scan.
    #[error("the provider is not ready")]
    ProviderNotReady,
    /// The session store could not be opened or used.
    #[error("session: {0}")]
    Session(String),
    /// The Docker sandbox could not be started.
    #[error("sandbox: {0}")]
    Sandbox(String),
    /// The run directory could not be created.
    #[error("run directory: {0}")]
    Io(String),
    /// The configuration is unusable.
    #[error("configuration: {0}")]
    Config(String),
}

/// Everything a front-end needs to describe a run.
#[derive(Debug, Clone, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct RunRequest {
    /// An explicit prompt; overrides the target-derived message.
    pub prompt: Option<String>,
    /// The primary target.
    pub target: Option<String>,
    /// Every target of the scan.
    pub targets: Vec<String>,
    /// A custom system prompt; `None` uses the built-in one.
    pub system: Option<String>,
    /// Whether the agent may ask the operator questions.
    pub interactive: bool,
    /// Maximum model turns for the root agent.
    pub max_turns: Option<u32>,
    /// Token budget for the whole run.
    pub budget_tokens: Option<u64>,
    /// Whether the agent runs inside the Docker sandbox.
    pub sandbox: bool,
    /// Host directory mounted at the sandbox workspace.
    pub workspace: Option<PathBuf>,
    /// Whether Caido should be started inside the sandbox.
    pub caido: bool,
    /// Session database to persist the conversation in.
    pub session: Option<PathBuf>,
    /// Session to resume.
    pub resume: Option<String>,
    /// Run name; also the directory under `strix_runs/`.
    pub run_name: Option<String>,
    /// Explicit run directory; overrides the run name.
    pub run_dir: Option<PathBuf>,
    /// Scan mode: quick, standard or deep.
    pub scan_mode: String,
    /// Scope mode: auto, diff or full.
    pub scope_mode: String,
    /// Base branch or commit for diff scope.
    pub diff_base: Option<String>,
    /// Severity that makes the headless run fail.
    pub fail_on: Option<String>,
    /// Custom instructions for the scan.
    pub instruction: Option<String>,
    /// Whether the front-end consumes the child-agent activity channel.
    pub want_activity: bool,
}

impl RunRequest {
    /// A request for a plain target scan.
    #[must_use]
    pub fn scan(target: impl Into<String>) -> Self {
        Self {
            target: Some(target.into()),
            targets: Vec::new(),
            scan_mode: "deep".to_owned(),
            scope_mode: "auto".to_owned(),
            ..Self::default()
        }
    }

    /// The message the agent receives first.
    #[must_use]
    pub fn initial_message(&self) -> Option<String> {
        if let Some(prompt) = self.prompt.as_ref().filter(|text| !text.trim().is_empty()) {
            return Some(prompt.clone());
        }
        self.target
            .as_ref()
            .filter(|target| !target.trim().is_empty())
            .map(|target| {
                format!("Assess the security of this target and report the result: {target}")
            })
    }
}

/// A prepared run: everything the front-end needs to execute it.
pub struct PreparedRun {
    /// The root agent, ready to run.
    pub agent: Agent,
    /// The first user message.
    pub input: String,
    /// The shared report state.
    pub report_state: Arc<Mutex<ReportState>>,
    /// The agent graph.
    pub graph_tools: GraphTools,
    /// The tool registry, used for the final state snapshot.
    pub registry: ToolRegistry,
    /// The run directory.
    pub report_dir: PathBuf,
    /// The run id.
    pub run_id: String,
    /// Child-agent activity, when the front-end wants it.
    pub activity_rx: Option<UnboundedReceiver<AgentActivity>>,
    /// The sender half of the activity channel.
    pub activity_tx: Option<UnboundedSender<AgentActivity>>,
    /// The Docker sandbox, when one was started.
    pub sandbox: Option<Arc<Sandbox>>,
    /// The provider settings the run was built with.
    pub settings: Settings,
    /// The session id, when the run persists a conversation.
    pub session_id: Option<String>,
    /// The names of the configured MCP servers.
    pub mcp_servers: Vec<String>,
    /// The memory store the run writes to.
    pub memory_store: Arc<dyn strix_memory::MemoryStore>,
    /// Where the store keeps its files.
    pub memory_url: String,
}

impl PreparedRun {
    /// Close the memory store and release the files it holds.
    ///
    /// An embedded store locks its directory, so the GUI can only browse the
    /// artifacts of a run after this has been called.
    pub async fn shutdown_memory(&self) {
        let _ = self.memory_store.shutdown().await;
    }
}

/// Build the pipeline for one run.
///
/// # Errors
///
/// Returns [`PrepareError`] when the provider is unreachable, the session
/// store cannot be used or the sandbox cannot be started.
pub async fn prepare(request: &RunRequest) -> Result<PreparedRun, PrepareError> {
    let settings = Settings::from_env().map_err(|error| PrepareError::Config(error.to_string()))?;
    prepare_with(request, settings).await
}

/// Build the pipeline for one run with explicit provider settings.
///
/// # Errors
///
/// Returns [`PrepareError`] when the provider is unreachable, the session
/// store cannot be used or the sandbox cannot be started.
pub async fn prepare_with(
    request: &RunRequest,
    settings: Settings,
) -> Result<PreparedRun, PrepareError> {
    let client = Client::connect(settings.provider.clone())
        .await
        .map_err(|error| PrepareError::Provider(error.to_string()))?;
    let preflight = preflight::check(&client).await;
    if !preflight.is_ready() {
        return Err(PrepareError::ProviderNotReady);
    }

    let system = request.system.clone().unwrap_or_else(|| {
        strix_agent::system_prompt(request.interactive, request.target.as_deref())
    });
    let context_tokens = preflight
        .context_window
        .unwrap_or_else(|| settings.context_window());
    let briefing = build_briefing(&settings, request.target.as_deref()).await;
    let mut config = AgentConfig::from_settings(&settings)
        .with_system_prompt(system)
        .with_context_tokens(context_tokens)
        .interactive(request.interactive);
    if request.system.is_none() {
        if let Some(prompt) = strix_agent::prompt::render_full_prompt_with_briefing(
            request.interactive,
            request.target.as_deref(),
            true,
            false,
            &briefing,
        ) {
            config.system_prompt = prompt;
        }
    }
    if let Some(max_turns) = request.max_turns {
        config = config.with_max_turns(max_turns);
    }
    if let Some(budget) = request.budget_tokens {
        config = config.with_budget(Some(budget));
    }

    let (resumed, persisted, session_id) = open_session(request, &settings.provider.model)?;

    let run_id = request
        .run_name
        .clone()
        .or_else(|| session_id.clone())
        .unwrap_or_else(|| {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |duration| duration.as_millis());
            format!("run-{stamp}")
        });

    let (sandbox, sandbox_registry) = start_sandbox(request, &settings, &run_id).await?;
    let report_dir = request
        .run_dir
        .clone()
        .unwrap_or_else(|| PathBuf::from("strix_runs").join(&run_id));
    std::fs::create_dir_all(&report_dir).map_err(|error| PrepareError::Io(error.to_string()))?;

    let mut report_state = ReportState::new(&run_id, report_dir.clone());
    let memory_config =
        strix_memory::MemoryConfig::from_settings(&settings.memory).for_run(&report_dir);
    let memory_store: Arc<dyn strix_memory::MemoryStore> =
        strix_memory::sink::store_for(&memory_config).await;
    let memory_url = memory_config.url.clone();
    let memory_sink: Arc<dyn MemorySink> =
        strix_memory::sink::sink_for_store(Arc::clone(&memory_store), &memory_config);
    report_state.with_memory(memory_sink.clone());

    let all_targets = collect_targets(request);
    report_state.set_targets(serde_json::Value::Array(
        all_targets
            .iter()
            .map(|target| {
                serde_json::json!({
                    "target": target,
                    "type": classify_target(target),
                })
            })
            .collect(),
    ));
    report_state.set_scan_mode(&request.scan_mode);
    report_state.set_scope_mode(&request.scope_mode);
    if let Some(instruction) = request.instruction.as_ref() {
        report_state.set_instruction(instruction);
    }
    let diff_scope = if request.scope_mode == "diff" || request.diff_base.is_some() {
        serde_json::json!({
            "active": true,
            "mode": if request.scope_mode == "diff" { "diff" } else { "auto" },
            "base": request.diff_base,
        })
    } else {
        serde_json::json!({"active": false})
    };
    report_state.set_diff_scope(diff_scope.clone());
    report_state.set_scan_config(serde_json::json!({
        "scan_mode": request.scan_mode,
        "scope_mode": request.scope_mode,
        "diff_scope": diff_scope,
        "instruction": request.instruction,
        "max_turns": request.max_turns,
        "budget_tokens": request.budget_tokens,
        "fail_on": request.fail_on,
        "targets": all_targets,
    }));

    let report_toolset = ReportToolset::new(report_state);
    let report_state = report_toolset.state();
    let mut registry = sandbox_registry.unwrap_or_else(ToolRegistry::core);
    if let Some(state) = registry.state() {
        if let Ok(mut state) = state.lock() {
            state.set_memory(memory_sink.clone(), run_id.clone());
        }
    }
    let memory_query = Arc::new(strix_memory::query::MemoryQuery::new(
        Arc::clone(&memory_store),
        memory_config,
    ));
    registry.register(Arc::new(strix_tools::memory::SearchMemoryTool::new(
        memory_query,
    )));
    let proxy_tools = ProxyTools::new();
    proxy_tools.set_memory(memory_sink.clone(), run_id.clone());
    proxy_tools.register_into(&mut registry);
    report_toolset.register_into(&mut registry);
    WebTools::new().register_into(&mut registry);
    let mcp = McpManager::from_env();
    mcp.register_into(&mut registry);

    let graph_tools = GraphTools::new("Root Agent");
    graph_tools.set_memory(memory_sink.clone(), run_id.clone());
    let llm_sink = memory_sink.clone();
    let llm_run_id = run_id.clone();
    client
        .events()
        .register(Arc::new(move |event: &strix_llm::LlmRequestEvent| {
            llm_sink.record(strix_memory::MemoryEvent::LlmRequest(
                strix_memory::LlmRequestRecord {
                    run_id: llm_run_id.clone(),
                    call_id: event.call_id.clone(),
                    provider: event.provider.clone(),
                    model: event.model.clone(),
                    agent_id: event.agent_id.clone(),
                    outcome: match event.outcome {
                        strix_llm::Outcome::Success => "success".to_owned(),
                        strix_llm::Outcome::Error => "error".to_owned(),
                    },
                    status_code: event.status_code,
                    duration_ms: Some(event.duration_ms),
                    ttft_ms: event.time_to_first_token_ms,
                    input_tokens: event.input_tokens,
                    output_tokens: event.output_tokens,
                    retry_attempt: Some(event.retry_attempt),
                    error_type: event.error_type.clone(),
                    created_at: event.started_at.clone(),
                },
            ));
        }));
    graph_tools.register_into(&mut registry);

    let (activity_tx, activity_rx) = if request.want_activity {
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        (Some(sender), Some(receiver))
    } else {
        (None, None)
    };
    let child_log = Arc::new(Mutex::new(
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(report_dir.join("agents.log"))
            .ok(),
    ));
    graph_tools.set_runner(Arc::new(RunChildRunner {
        client: client.clone(),
        settings: settings.clone(),
        config: config.clone(),
        registry: registry.clone(),
        log: child_log,
        activity: activity_tx.clone(),
        memory: memory_sink.clone(),
        run_id: run_id.clone(),
    }));

    let root_id = graph_tools.root_id();
    let mut agent = Agent::new(client, settings.clone(), config)
        .with_agent_identity(root_id, 0)
        .with_memory(memory_sink, run_id.clone());
    if let Some(messages) = resumed {
        agent = agent.with_messages(messages);
    }
    if let Some((store, id)) = persisted {
        agent = agent.with_session(store, id);
    }
    agent = agent.with_registry(registry.clone());

    let input = request
        .initial_message()
        .ok_or_else(|| PrepareError::Config("no target or prompt given".to_owned()))?;

    Ok(PreparedRun {
        agent,
        input,
        memory_store: Arc::clone(&memory_store),
        memory_url,
        session_id,
        mcp_servers: mcp
            .config()
            .servers
            .iter()
            .map(|server| server.name.clone())
            .collect(),
        report_state,
        graph_tools,
        registry,
        report_dir,
        run_id,
        activity_rx,
        activity_tx,
        sandbox,
        settings,
    })
}

/// The conversation to resume, the store to persist it in and its id.
type SessionBundle = (
    Option<Vec<strix_llm::ChatMessage>>,
    Option<(SessionStore, String)>,
    Option<String>,
);

/// Open the session store and load the conversation to resume.
fn open_session(request: &RunRequest, model: &str) -> Result<SessionBundle, PrepareError> {
    let Some(path) = request.session.as_deref() else {
        if request.resume.is_some() {
            return Err(PrepareError::Session(
                "--resume requires --session".to_owned(),
            ));
        }
        return Ok((None, None, None));
    };
    let store =
        SessionStore::open(path).map_err(|error| PrepareError::Session(error.to_string()))?;
    let id = if let Some(resume) = request.resume.as_deref() {
        if !store.session_exists(resume).unwrap_or(false) {
            return Err(PrepareError::Session(format!(
                "session {resume} does not exist in {}",
                path.display()
            )));
        }
        let messages = store
            .load(resume)
            .map_err(|error| PrepareError::Session(error.to_string()))?;
        (
            Some(messages),
            Some((store, resume.to_owned())),
            Some(resume.to_owned()),
        )
    } else {
        let id = store
            .create_session(model)
            .map_err(|error| PrepareError::Session(error.to_string()))?;
        (None, Some((store, id.clone())), Some(id))
    };
    Ok(id)
}

/// Start the optional Docker sandbox and Caido.
async fn start_sandbox(
    request: &RunRequest,
    settings: &Settings,
    run_id: &str,
) -> Result<(Option<Arc<Sandbox>>, Option<ToolRegistry>), PrepareError> {
    if !request.sandbox {
        return Ok((None, None));
    }
    let mut sandbox_config = SandboxConfig::from_settings(settings, run_id);
    if let Some(workspace) = request.workspace.as_ref() {
        sandbox_config = sandbox_config.with_host_workspace(workspace.clone());
    }
    let started = Arc::new(
        Sandbox::start(sandbox_config)
            .await
            .map_err(|error| PrepareError::Sandbox(error.to_string()))?,
    );
    if request.caido {
        let Some(command) = settings.runtime.caido_command.as_deref() else {
            let _ = started.stop().await;
            return Err(PrepareError::Sandbox(
                "--caido requires STRIX_CAIDO_COMMAND".to_owned(),
            ));
        };
        let status = caido::start(
            started.as_ref(),
            caido::DEFAULT_CAIDO_PORT,
            command,
            std::time::Duration::from_secs(30),
        )
        .await;
        match status {
            Ok(status) => eprintln!("caido: {}", status.detail),
            Err(error) => {
                let _ = started.stop().await;
                return Err(PrepareError::Sandbox(format!(
                    "cannot start Caido: {error}"
                )));
            }
        }
    } else {
        let status = caido::status(started.as_ref(), caido::DEFAULT_CAIDO_PORT).await;
        if !status.reachable {
            eprintln!(
                "warning: the sandbox proxy is not reachable ({}); commands that honor \
                 http_proxy will fail until Caido is started",
                status.detail
            );
        }
    }
    eprintln!(
        "sandbox: {} (workspace {})",
        started.name(),
        started.host_workspace().display()
    );
    let registry = strix_runtime::sandbox_registry(Arc::clone(&started));
    Ok((Some(started), Some(registry)))
}

/// Every target of the run, primary first.
fn collect_targets(request: &RunRequest) -> Vec<String> {
    let mut targets = request.targets.clone();
    if let Some(target) = request.target.as_ref() {
        targets.insert(0, target.clone());
    }
    if targets.is_empty() {
        targets.push("agent-run".to_owned());
    }
    targets
}

/// The kind of a target, as recorded in `run.json`.
#[must_use]
pub fn classify_target(target: &str) -> &'static str {
    if target.starts_with("http://") || target.starts_with("https://") {
        "url"
    } else if target.starts_with("git@")
        || target.to_ascii_lowercase().ends_with(".git")
        || target.starts_with("git+")
    {
        "repository"
    } else if Path::new(target).exists() {
        "local_code"
    } else if target.parse::<std::net::IpAddr>().is_ok() {
        "ip"
    } else {
        "domain"
    }
}

/// What earlier scans already learned about the target.
///
/// The briefing is empty when memory is off, when the store is unreachable
/// or when nothing was found: a missing briefing is never an error.
async fn build_briefing(settings: &Settings, target: Option<&str>) -> String {
    if !settings.memory.enabled {
        return String::new();
    }
    let Some(target) = target else {
        return String::new();
    };
    let config = strix_memory::MemoryConfig::from_settings(&settings.memory);
    let store = strix_memory::sink::store_for(&config).await;
    let query = strix_memory::query::MemoryQuery::new(store, config.clone());
    strix_memory::build_briefing(&query, target, config.briefing_chars).await
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn targets_are_classified_for_run_json() {
        assert_eq!(classify_target("https://lab.lemara.tech"), "url");
        assert_eq!(classify_target("example.com"), "domain");
        assert_eq!(classify_target("127.0.0.1"), "ip");
        assert_eq!(classify_target("git@github.com:org/repo.git"), "repository");
    }

    #[test]
    fn the_initial_message_prefers_the_prompt() {
        let mut request = RunRequest::scan("example.com");
        assert!(request
            .initial_message()
            .expect("message")
            .contains("example.com"));
        request.prompt = Some("just think".to_owned());
        assert_eq!(request.initial_message().as_deref(), Some("just think"));
    }

    #[test]
    fn an_empty_prompt_falls_back_to_the_target() {
        let mut request = RunRequest::scan("example.com");
        request.prompt = Some("   ".to_owned());
        assert!(request
            .initial_message()
            .expect("message")
            .contains("example.com"));
    }

    #[test]
    fn targets_are_collected_with_the_primary_first() {
        let mut request = RunRequest::scan("example.com");
        request.targets = vec!["a.test".to_owned()];
        assert_eq!(
            collect_targets(&request),
            vec!["example.com".to_owned(), "a.test".to_owned()]
        );
    }
}

/// The provider status the dashboard shows before a scan starts.
#[derive(Debug, Clone)]
pub struct ProviderStatus {
    /// The configured provider kind.
    pub kind: String,
    /// The configured model.
    pub model: String,
    /// The API base the engine talks to.
    pub api_base: String,
    /// The preflight report of the provider.
    pub report: preflight::PreflightReport,
    /// Whether the memory store is enabled.
    pub memory_enabled: bool,
}

/// Check the configured provider without starting a scan.
///
/// # Errors
///
/// Returns [`PrepareError::Config`] when the settings are unusable and
/// [`PrepareError::Provider`] when the server cannot be reached.
pub async fn check_provider() -> Result<ProviderStatus, PrepareError> {
    let settings = Settings::from_env().map_err(|error| PrepareError::Config(error.to_string()))?;
    let client = Client::connect(settings.provider.clone())
        .await
        .map_err(|error| PrepareError::Provider(error.to_string()))?;
    let report = preflight::check(&client).await;
    Ok(ProviderStatus {
        kind: format!("{:?}", settings.provider.kind),
        model: settings.provider.model.clone(),
        api_base: settings.provider.api_base.clone(),
        report,
        memory_enabled: settings.memory.enabled,
    })
}
