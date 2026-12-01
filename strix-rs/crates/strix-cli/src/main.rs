//! Command-line entry point of the Rust Strix engine.
//!
//! Two commands exist so far: `strix doctor`, which verifies the provider
//! configuration, and `strix agent`, which runs the agent loop against it. The
//! scan CLI itself arrives with a later phase.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use clap::{Parser, Subcommand};
use strix_agent::graph::{coordinator_message, ChildOutcome, ChildRunner, ChildSpec};
use strix_agent::{system_prompt, Agent, AgentConfig, AgentEvent, SessionStore};
use strix_config::Settings;
use strix_integrations::{McpManager, WebTools};
use strix_llm::{preflight, ChatMessage, Client};
use strix_proxy::ProxyTools;
use strix_report::{ReportState, ReportToolset};
use strix_runtime::{caido, Sandbox, SandboxConfig};
use strix_tools::ToolRegistry;

struct CliChildRunner {
    client: Client,
    settings: Settings,
    config: AgentConfig,
    registry: ToolRegistry,
    log: Arc<std::sync::Mutex<Option<std::fs::File>>>,
    activity: Option<tokio::sync::mpsc::UnboundedSender<strix_tui::AgentActivity>>,
}

#[async_trait]
impl ChildRunner for CliChildRunner {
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
                    .with_agent_identity(id, depth);
                let sink = move |event: &AgentEvent| {
                    if let Some(sender) = activity.as_ref() {
                        let _ = sender.send(strix_tui::AgentActivity {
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

#[derive(Debug, Parser)]
#[command(
    name = "strix",
    version,
    about = "Autonomous AI pentesting agent (Rust engine)"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

/// Options shared by `scan` and `tui`.
#[derive(Debug, clap::Args)]
#[allow(clippy::struct_excessive_bools)]
struct ScanOptions {
    /// Target URL, domain, IP or local path (repeatable).
    #[arg(short = 't', long = "target", value_name = "TARGET")]
    targets: Vec<String>,
    /// File with one target per non-empty, non-comment line.
    #[arg(long = "target-list", value_name = "PATH")]
    target_list: Vec<PathBuf>,
    /// Custom instructions for the scan.
    #[arg(short = 'i', long, value_name = "TEXT")]
    instruction: Option<String>,
    /// Read custom instructions from a file.
    #[arg(long = "instruction-file", value_name = "PATH")]
    instruction_file: Option<PathBuf>,
    /// Scan mode: quick, standard or deep.
    #[arg(short = 'm', long = "scan-mode", default_value = "deep")]
    scan_mode: String,
    /// Scope mode: auto, diff or full.
    #[arg(long = "scope-mode", default_value = "auto")]
    scope_mode: String,
    /// Base branch/commit for diff scope.
    #[arg(long = "diff-base", value_name = "REF")]
    diff_base: Option<String>,
    /// Run name (also the directory under `strix_runs/`).
    #[arg(long = "run-name", value_name = "NAME")]
    run_name: Option<String>,
    /// Exit 2 only when a finding is at or above this severity.
    #[arg(long = "fail-on", value_name = "SEVERITY")]
    fail_on: Option<String>,
    /// Headless mode (accepted for CLI compatibility; scans are headless).
    #[arg(short = 'n', long = "non-interactive")]
    non_interactive: bool,
    /// Open the native TUI.
    #[arg(long)]
    tui: bool,
    /// Use ASCII glyphs in the TUI.
    #[arg(long)]
    ascii: bool,
    /// Disable ANSI colors in the TUI.
    #[arg(long = "no-color")]
    no_color: bool,
    /// Maximum model turns for the root agent.
    #[arg(long)]
    max_turns: Option<u32>,
    /// Token budget for the whole run.
    #[arg(long = "budget-tokens")]
    budget_tokens: Option<u64>,
    /// Emit the final outcome as JSON.
    #[arg(long)]
    json: bool,
    /// Run the agent inside the Docker sandbox.
    #[arg(long)]
    sandbox: bool,
    /// Host directory mounted at the sandbox workspace.
    #[arg(long, value_name = "PATH")]
    workspace: Option<PathBuf>,
    /// Directory for report artifacts (default `strix_runs/<run-name>`).
    #[arg(long, value_name = "PATH")]
    run_dir: Option<PathBuf>,
    /// Load a dotenv-style file before reading the environment.
    #[arg(long, value_name = "PATH")]
    env_file: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Check the provider configuration and connectivity before a scan.
    Doctor {
        /// Emit the report as JSON.
        #[arg(long)]
        json: bool,
        /// Load a dotenv-style file before reading the environment.
        #[arg(long, value_name = "PATH")]
        env_file: Option<PathBuf>,
    },
    /// Run a headless scan and write the full artifact set.
    Scan {
        #[command(flatten)]
        options: ScanOptions,
    },
    /// Open the native htop-style terminal UI.
    Tui {
        #[command(flatten)]
        options: ScanOptions,
    },
    /// Run one agent loop against the configured provider.
    Agent {
        /// The user message that starts the run.
        #[arg(long)]
        prompt: Option<String>,
        /// A target to put into the system prompt.
        #[arg(long)]
        target: Option<String>,
        /// Override the system prompt.
        #[arg(long)]
        system: Option<String>,
        /// Maximum model turns.
        #[arg(long)]
        max_turns: Option<u32>,
        /// Token budget for the whole run.
        #[arg(long)]
        budget_tokens: Option<u64>,
        /// Allow `wait_for_user` and interactive guidance.
        #[arg(long)]
        interactive: bool,
        /// Emit the final outcome as JSON instead of a transcript.
        #[arg(long)]
        json: bool,
        /// Run the agent inside the Docker sandbox (requires Docker).
        #[arg(long)]
        sandbox: bool,
        /// Host directory mounted at the sandbox workspace.
        #[arg(long, value_name = "PATH")]
        workspace: Option<PathBuf>,
        /// Start the `Caido` proxy inside the sandbox (needs `STRIX_CAIDO_COMMAND`).
        #[arg(long)]
        caido: bool,
        /// Persist the run to a `SQLite` session database.
        #[arg(long, value_name = "PATH")]
        session: Option<PathBuf>,
        /// Resume an existing session id created in --session.
        #[arg(long, value_name = "ID")]
        resume: Option<String>,
        /// Directory for report artifacts (default `strix_runs/<run-id>`).
        #[arg(long, value_name = "PATH")]
        run_dir: Option<PathBuf>,
        /// Load a dotenv-style file before reading the environment.
        #[arg(long, value_name = "PATH")]
        env_file: Option<PathBuf>,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Some(Command::Doctor { json, env_file }) => run_doctor(json, env_file.as_deref()),
        Some(Command::Scan { options }) => run_scan(options.into(), false),
        Some(Command::Tui { options }) => run_scan(options.into(), true),
        Some(Command::Agent {
            prompt,
            target,
            system,
            max_turns,
            budget_tokens,
            interactive,
            json,
            sandbox,
            workspace,
            caido,
            session,
            resume,
            run_dir,
            env_file,
        }) => run_agent(
            &AgentArgs {
                prompt,
                target,
                system,
                max_turns,
                budget_tokens,
                interactive,
                json,
                sandbox,
                workspace,
                caido,
                session,
                resume,
                run_dir,
                targets: Vec::new(),
                scan_mode: "quick".to_owned(),
                scope_mode: "auto".to_owned(),
                diff_base: None,
                run_name: None,
                fail_on: None,
                instruction: None,
                tui: false,
                ascii: false,
                no_color: false,
            },
            env_file.as_deref(),
        ),
        None => {
            eprintln!(
                "strix (rust engine): run `strix scan --target <target>`, `strix doctor`, or \
                 `strix agent --prompt ...`; see strix-rs/CONTRACT.md"
            );
            ExitCode::FAILURE
        }
    }
}

/// Arguments of the `agent` command, kept out of the enum for readability.
// A CLI argument bag naturally carries several independent switches.
#[allow(clippy::struct_excessive_bools)]
struct AgentArgs {
    prompt: Option<String>,
    target: Option<String>,
    system: Option<String>,
    max_turns: Option<u32>,
    budget_tokens: Option<u64>,
    interactive: bool,
    json: bool,
    sandbox: bool,
    workspace: Option<PathBuf>,
    caido: bool,
    session: Option<PathBuf>,
    resume: Option<String>,
    run_dir: Option<PathBuf>,
    targets: Vec<String>,
    scan_mode: String,
    scope_mode: String,
    diff_base: Option<String>,
    run_name: Option<String>,
    fail_on: Option<String>,
    instruction: Option<String>,
    tui: bool,
    ascii: bool,
    no_color: bool,
}

#[allow(clippy::struct_excessive_bools)]
struct ScanArgs {
    targets: Vec<String>,
    target_list: Vec<PathBuf>,
    instruction: Option<String>,
    instruction_file: Option<PathBuf>,
    scan_mode: String,
    scope_mode: String,
    diff_base: Option<String>,
    run_name: Option<String>,
    fail_on: Option<String>,
    max_turns: Option<u32>,
    budget_tokens: Option<u64>,
    json: bool,
    sandbox: bool,
    workspace: Option<PathBuf>,
    run_dir: Option<PathBuf>,
    env_file: Option<PathBuf>,
    tui: bool,
    ascii: bool,
    no_color: bool,
}

impl From<ScanOptions> for ScanArgs {
    fn from(options: ScanOptions) -> Self {
        Self {
            targets: options.targets,
            target_list: options.target_list,
            instruction: options.instruction,
            instruction_file: options.instruction_file,
            scan_mode: options.scan_mode,
            scope_mode: options.scope_mode,
            diff_base: options.diff_base,
            run_name: options.run_name,
            fail_on: options.fail_on,
            max_turns: options.max_turns,
            budget_tokens: options.budget_tokens,
            json: options.json,
            sandbox: options.sandbox,
            workspace: options.workspace,
            run_dir: options.run_dir,
            env_file: options.env_file,
            tui: options.tui,
            ascii: options.ascii,
            no_color: options.no_color,
        }
    }
}

fn run_doctor(json: bool, env_file: Option<&Path>) -> ExitCode {
    if let Err(error) = load_environment(env_file) {
        eprintln!("strix doctor: {error}");
        return ExitCode::FAILURE;
    }

    let runtime = match runtime() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("strix doctor: {error}");
            return ExitCode::FAILURE;
        }
    };

    let report = match runtime.block_on(strix_cli::doctor::diagnose()) {
        Ok(report) => report,
        Err(error) => {
            eprintln!("strix doctor: {error}");
            eprintln!(
                "hint: start `llama-server` or `vllm serve`, or set LLM_API_BASE / \
                 STRIX_LLM_PROVIDER"
            );
            return ExitCode::FAILURE;
        }
    };

    if json {
        match strix_cli::doctor::render_json(&report) {
            Ok(text) => println!("{text}"),
            Err(error) => {
                eprintln!("strix doctor: cannot render the report: {error}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        println!("{}", strix_cli::doctor::render_human(&report));
    }

    if report.ready {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn run_scan(mut args: ScanArgs, force_tui: bool) -> ExitCode {
    if force_tui {
        args.tui = true;
    }
    if args.tui && args.json {
        eprintln!("strix: --json cannot be combined with the TUI");
        return ExitCode::FAILURE;
    }
    let mut targets = args.targets;
    for path in &args.target_list {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                for line in text.lines() {
                    let line = line.trim();
                    if !line.is_empty() && !line.starts_with('#') {
                        targets.push(line.to_owned());
                    }
                }
            }
            Err(error) => {
                eprintln!(
                    "strix scan: cannot read target list {}: {error}",
                    path.display()
                );
                return ExitCode::FAILURE;
            }
        }
    }
    if targets.is_empty() {
        eprintln!("strix scan: at least one --target or --target-list is required");
        return ExitCode::FAILURE;
    }
    let instruction = if let Some(path) = args.instruction_file.as_deref() {
        if args.instruction.is_some() {
            eprintln!("strix scan: --instruction and --instruction-file are mutually exclusive");
            return ExitCode::FAILURE;
        }
        match std::fs::read_to_string(path) {
            Ok(text) if !text.trim().is_empty() => text.trim().to_owned(),
            Ok(_) => {
                eprintln!("strix scan: instruction file is empty");
                return ExitCode::FAILURE;
            }
            Err(error) => {
                eprintln!("strix scan: cannot read instructions: {error}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        args.instruction.clone().unwrap_or_else(|| {
            format!(
                "Perform a {} security assessment of the target(s) and report every confirmed finding.",
                args.scan_mode
            )
        })
    };
    let fail_on = args.fail_on.as_deref().unwrap_or("info").to_lowercase();
    if !["critical", "high", "medium", "low", "info"].contains(&fail_on.as_str()) {
        eprintln!("strix scan: invalid --fail-on value `{fail_on}`");
        return ExitCode::FAILURE;
    }
    let run_name = args.run_name.unwrap_or_else(|| {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_millis());
        format!("scan-{stamp}")
    });
    let first = targets.remove(0);
    run_agent(
        &AgentArgs {
            prompt: Some(instruction.clone()),
            target: Some(first),
            system: None,
            max_turns: args.max_turns,
            budget_tokens: args.budget_tokens,
            interactive: false,
            json: args.json,
            sandbox: args.sandbox,
            workspace: args.workspace,
            caido: false,
            session: None,
            resume: None,
            run_dir: Some(
                args.run_dir
                    .unwrap_or_else(|| PathBuf::from("strix_runs").join(&run_name)),
            ),
            targets,
            scan_mode: args.scan_mode,
            scope_mode: args.scope_mode,
            diff_base: args.diff_base,
            run_name: Some(run_name),
            fail_on: Some(fail_on),
            instruction: Some(instruction),
            tui: args.tui,
            ascii: args.ascii,
            no_color: args.no_color,
        },
        args.env_file.as_deref(),
    )
}

fn run_agent(args: &AgentArgs, env_file: Option<&Path>) -> ExitCode {
    if let Err(error) = load_environment(env_file) {
        eprintln!("strix agent: {error}");
        return ExitCode::FAILURE;
    }
    let Some(input) = initial_message(args) else {
        eprintln!("strix agent: pass --prompt or --target");
        return ExitCode::FAILURE;
    };

    let settings = match Settings::from_env() {
        Ok(settings) => settings,
        Err(error) => {
            eprintln!("strix agent: {error}");
            return ExitCode::FAILURE;
        }
    };
    let runtime = match runtime() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("strix agent: {error}");
            return ExitCode::FAILURE;
        }
    };

    let client = match runtime.block_on(Client::connect(settings.provider.clone())) {
        Ok(client) => client,
        Err(error) => {
            eprintln!("strix agent: cannot connect to the provider: {error}");
            return ExitCode::FAILURE;
        }
    };
    let report = runtime.block_on(preflight::check(&client));
    if !report.is_ready() {
        eprintln!("strix agent: the provider is not ready");
        for warning in &report.warnings {
            eprintln!("  - {warning}");
        }
        return ExitCode::FAILURE;
    }

    let system = args
        .system
        .clone()
        .unwrap_or_else(|| system_prompt(args.interactive, args.target.as_deref()));
    let context_tokens = report
        .context_window
        .unwrap_or_else(|| settings.context_window());
    let mut config = AgentConfig::from_settings(&settings)
        .with_system_prompt(system.clone())
        .with_context_tokens(context_tokens)
        .interactive(args.interactive);
    if args.system.is_none() && std::env::var("STRIX_FULL_PROMPT").is_ok_and(|value| value == "1") {
        if let Some(prompt) = strix_agent::prompt::render_full_prompt(
            args.interactive,
            args.target.as_deref(),
            true,
            false,
        ) {
            config.system_prompt = prompt;
        }
    }
    if let Some(max_turns) = args.max_turns {
        config = config.with_max_turns(max_turns);
    }
    if let Some(budget) = args.budget_tokens {
        config = config.with_budget(Some(budget));
    }

    let mut resumed = None;
    let mut persisted = None;
    let mut session_id = None;
    if let Some(path) = args.session.as_deref() {
        let store = match SessionStore::open(path) {
            Ok(store) => store,
            Err(error) => {
                eprintln!("strix agent: cannot open the session database: {error}");
                return ExitCode::FAILURE;
            }
        };
        let id = if let Some(resume) = args.resume.as_deref() {
            if !store.session_exists(resume).unwrap_or(false) {
                eprintln!(
                    "strix agent: session {resume} does not exist in {}",
                    path.display()
                );
                return ExitCode::FAILURE;
            }
            match store.load(resume) {
                Ok(messages) => resumed = Some(messages),
                Err(error) => {
                    eprintln!("strix agent: cannot load session {resume}: {error}");
                    return ExitCode::FAILURE;
                }
            }
            resume.to_owned()
        } else {
            match store.create_session(&settings.provider.model) {
                Ok(id) => id,
                Err(error) => {
                    eprintln!("strix agent: cannot create a session: {error}");
                    return ExitCode::FAILURE;
                }
            }
        };
        session_id = Some(id.clone());
        persisted = Some((store, id));
    } else if args.resume.is_some() {
        eprintln!("strix agent: --resume requires --session");
        return ExitCode::FAILURE;
    }

    let run_id = args
        .run_name
        .clone()
        .or_else(|| session_id.clone())
        .unwrap_or_else(|| {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |duration| duration.as_millis());
            format!("run-{stamp}")
        });
    let mut sandbox = None;
    let mut registry: Option<ToolRegistry> = None;
    if args.sandbox {
        let mut sandbox_config = SandboxConfig::from_settings(&settings, &run_id);
        if let Some(workspace) = args.workspace.as_ref() {
            sandbox_config = sandbox_config.with_host_workspace(workspace.clone());
        }
        let started = match runtime.block_on(Sandbox::start(sandbox_config)) {
            Ok(sandbox) => Arc::new(sandbox),
            Err(error) => {
                eprintln!("strix agent: cannot start the Docker sandbox: {error}");
                return ExitCode::FAILURE;
            }
        };
        if args.caido {
            let Some(command) = settings.runtime.caido_command.as_deref() else {
                eprintln!(
                    "strix agent: --caido requires STRIX_CAIDO_COMMAND (for example                      \"caido start\")"
                );
                let _ = runtime.block_on(started.stop());
                return ExitCode::FAILURE;
            };
            let status = runtime.block_on(caido::start(
                started.as_ref(),
                caido::DEFAULT_CAIDO_PORT,
                command,
                std::time::Duration::from_secs(30),
            ));
            match status {
                Ok(status) => eprintln!("caido: {}", status.detail),
                Err(error) => {
                    eprintln!("strix agent: cannot start Caido: {error}");
                    let _ = runtime.block_on(started.stop());
                    return ExitCode::FAILURE;
                }
            }
        } else {
            let status =
                runtime.block_on(caido::status(started.as_ref(), caido::DEFAULT_CAIDO_PORT));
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
        registry = Some(strix_runtime::sandbox_registry(Arc::clone(&started)));
        sandbox = Some(started);
    }

    let report_dir = args
        .run_dir
        .clone()
        .unwrap_or_else(|| PathBuf::from("strix_runs").join(&run_id));
    let mut report_state = ReportState::new(&run_id, report_dir.clone());
    let mut all_targets: Vec<String> = args.targets.clone();
    if let Some(target) = args.target.as_ref() {
        all_targets.insert(0, target.clone());
    }
    if all_targets.is_empty() {
        all_targets.push("agent-run".to_owned());
    }
    report_state.set_targets(serde_json::Value::Array(
        all_targets
            .iter()
            .map(|target| serde_json::json!({"target": target, "type": classify_target(target)}))
            .collect(),
    ));
    report_state.set_scan_mode(&args.scan_mode);
    report_state.set_scope_mode(&args.scope_mode);
    if let Some(instruction) = args.instruction.as_ref() {
        report_state.set_instruction(instruction);
    }
    let diff_scope = if args.scope_mode == "diff" || args.diff_base.is_some() {
        serde_json::json!({
            "active": true,
            "mode": if args.scope_mode == "diff" { "diff" } else { "auto" },
            "base": args.diff_base,
        })
    } else {
        serde_json::json!({"active": false})
    };
    report_state.set_diff_scope(diff_scope.clone());
    report_state.set_scan_config(serde_json::json!({
        "scan_mode": args.scan_mode,
        "scope_mode": args.scope_mode,
        "diff_scope": diff_scope,
        "instruction": args.instruction,
        "max_turns": args.max_turns,
        "budget_tokens": args.budget_tokens,
        "fail_on": args.fail_on,
        "targets": all_targets,
    }));
    let report_toolset = ReportToolset::new(report_state);
    let report_state = report_toolset.state();
    let mut registry = registry.unwrap_or_else(ToolRegistry::core);
    report_toolset.register_into(&mut registry);
    WebTools::new().register_into(&mut registry);
    ProxyTools::new().register_into(&mut registry);
    let mcp = McpManager::from_env();
    mcp.register_into(&mut registry);
    let graph_tools = strix_agent::graph::GraphTools::new("Root Agent");
    graph_tools.register_into(&mut registry);
    let _ = std::fs::create_dir_all(&report_dir);
    let (activity_tx, activity_rx) = if args.tui {
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        (Some(sender), Some(receiver))
    } else {
        (None, None)
    };
    let child_log = Arc::new(std::sync::Mutex::new(
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(report_dir.join("agents.log"))
            .ok(),
    ));
    graph_tools.set_runner(Arc::new(CliChildRunner {
        client: client.clone(),
        settings: settings.clone(),
        config: config.clone(),
        registry: registry.clone(),
        log: child_log,
        activity: activity_tx.clone(),
    }));
    let root_id = graph_tools.root_id();
    let state_registry = registry.clone();

    let mut agent = Agent::new(client, settings, config).with_agent_identity(root_id, 0);
    if let Some(messages) = resumed {
        agent = agent.with_messages(messages);
    }
    if let Some((store, id)) = persisted {
        agent = agent.with_session(store, id);
    }
    agent = agent.with_registry(registry);
    let json = args.json;
    let progress_state = Arc::clone(&report_state);
    let progress_turns = Arc::new(AtomicU32::new(0));
    let sink_turns = Arc::clone(&progress_turns);
    let sink = move |event: &AgentEvent| {
        if let AgentEvent::TurnStarted(turn) = event {
            sink_turns.store(turn.saturating_add(1), Ordering::Relaxed);
        }
        if matches!(
            event,
            AgentEvent::TurnStarted(_) | AgentEvent::ToolResult { .. } | AgentEvent::Usage(_)
        ) {
            if let Ok(mut state) = progress_state.lock() {
                if let AgentEvent::Usage(usage) = event {
                    state.set_progress(
                        sink_turns.load(Ordering::Relaxed),
                        usage.prompt_tokens,
                        usage.completion_tokens,
                        "running",
                    );
                } else {
                    state.set_progress(sink_turns.load(Ordering::Relaxed), 0, 0, "running");
                }
                let _ = state.save(false);
            }
        }
        if json {
            return;
        }
        match event {
            AgentEvent::TurnStarted(turn) => {
                eprintln!("\n--- turn {} ---", turn + 1);
            }
            AgentEvent::AssistantText(text) => println!("{text}"),
            AgentEvent::ToolCall { name, arguments } => {
                println!("-> {name}({arguments})");
            }
            AgentEvent::ToolResult {
                name,
                success,
                content,
            } => {
                let mark = if *success { "ok" } else { "error" };
                println!("<- {name} [{mark}]: {}", preview(content));
            }
            AgentEvent::Compacted { before, after } => {
                eprintln!("--- compacted {before} messages into {after} ---");
            }
            AgentEvent::Usage(_) => {}
            AgentEvent::Steered { text } => {
                eprintln!("--- steer: {text} ---");
            }
        }
    };

    let outcome = if args.tui {
        let config = strix_tui::TuiConfig {
            ascii: args.ascii,
            color: !args.no_color,
        };
        match strix_tui::run(
            agent,
            ChatMessage::user(input),
            Arc::clone(&report_state),
            graph_tools.clone(),
            config,
            activity_rx,
        ) {
            Ok(outcome) => strix_agent::RunOutcome {
                stop: outcome.stop,
                turns: outcome.turns,
                usage: outcome.usage,
                budget_used: outcome.usage.total_tokens,
                final_text: outcome.final_text,
                error: outcome.error,
            },
            Err(error) => {
                if let Ok(mut state) = report_state.lock() {
                    if let Err(save_error) = state.save(false) {
                        eprintln!("warning: could not write report artifacts: {save_error}");
                    }
                }
                graph_tools.stop_all();
                if let Ok(json) = serde_json::to_string_pretty(&graph_tools.snapshot_value()) {
                    let _ = std::fs::write(report_dir.join("agent_graph.json"), json);
                }
                if let Some(snapshot) = state_registry.state_snapshot() {
                    if let Ok(json) = serde_json::to_string_pretty(&snapshot) {
                        let _ = std::fs::write(report_dir.join("agent_state.json"), json);
                    }
                }
                if let Some(sandbox) = sandbox.as_ref() {
                    let _ = runtime.block_on(sandbox.stop());
                }
                let _ = std::fs::write(report_dir.join("tui_error.log"), format!("{error}\n"));
                eprintln!("strix tui: {error}");
                eprintln!(
                    "diagnostics: {}",
                    report_dir.join("tui_error.log").display()
                );
                return ExitCode::FAILURE;
            }
        }
    } else {
        runtime.block_on(agent.run(ChatMessage::user(input), &sink))
    };

    if let Ok(mut state) = report_state.lock() {
        state.set_llm_usage(
            outcome.usage.prompt_tokens,
            outcome.usage.completion_tokens,
            u64::from(outcome.turns),
        );
        if let Some(text) = outcome.final_text.as_deref() {
            if let Ok(serde_json::Value::Object(results)) =
                serde_json::from_str::<serde_json::Value>(text)
            {
                if results
                    .get("scan_completed")
                    .and_then(serde_json::Value::as_bool)
                    == Some(true)
                {
                    state.set_scan_results(serde_json::Value::Object(results));
                }
            }
        }
        if !outcome.stop.is_clean() {
            state.set_stopped(outcome.stop.as_str(), outcome.error.as_deref());
        }
        state.ensure_final_report(outcome.stop.as_str());
        if let Err(error) = state.save(outcome.stop.is_clean()) {
            eprintln!("warning: could not write report artifacts: {error}");
        }
    }

    match outcome.stop {
        strix_agent::StopReason::Cancelled
        | strix_agent::StopReason::ProviderError
        | strix_agent::StopReason::EmptyResponse => graph_tools.stop_all(),
        strix_agent::StopReason::Completed | strix_agent::StopReason::ScanFinished => {
            graph_tools.complete_root(true);
        }
        strix_agent::StopReason::WaitForUser
        | strix_agent::StopReason::MaxTurns
        | strix_agent::StopReason::BudgetExhausted => graph_tools.complete_root(false),
    }
    if let Ok(json) = serde_json::to_string_pretty(&graph_tools.snapshot_value()) {
        let _ = std::fs::write(report_dir.join("agent_graph.json"), json);
    }
    if let Some(snapshot) = state_registry.state_snapshot() {
        if let Ok(json) = serde_json::to_string_pretty(&snapshot) {
            let _ = std::fs::write(report_dir.join("agent_state.json"), json);
        }
    }

    if let Some(sandbox) = sandbox.as_ref() {
        if let Err(error) = runtime.block_on(sandbox.stop()) {
            eprintln!("warning: could not remove the sandbox container: {error}");
        }
    }

    if json {
        let payload = serde_json::json!({
            "stop": outcome.stop.as_str(),
            "turns": outcome.turns,
            "usage": outcome.usage,
            "budget_used": outcome.budget_used,
            "final_text": outcome.final_text,
            "error": outcome.error,
            "session": session_id,
            "sandbox": sandbox.as_ref().map(|sandbox| serde_json::json!({
                "container": sandbox.name(),
                "workspace": sandbox.host_workspace().display().to_string(),
            })),
            "report_dir": report_dir.display().to_string(),
            "mcp_connections": mcp.config().servers.iter().map(|server| &server.name).collect::<Vec<_>>(),
        });
        match serde_json::to_string_pretty(&payload) {
            Ok(text) => println!("{text}"),
            Err(error) => {
                eprintln!("strix agent: cannot render the outcome: {error}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        println!(
            "\nstopped: {} after {} turn(s), {} tokens used",
            outcome.stop.as_str(),
            outcome.turns,
            outcome.budget_used
        );
        if let Some(id) = session_id.as_deref() {
            println!("session: {id}");
        }
        println!("reports: {}", report_dir.display());
        if let Some(error) = &outcome.error {
            eprintln!("error: {error}");
        }
    }

    if let Some(threshold) = args.fail_on.as_deref().filter(|_| !args.tui) {
        let failed = report_state
            .lock()
            .is_ok_and(|state| state.findings_fail(threshold));
        if failed {
            if !args.json {
                eprintln!("fail-on: a finding at or above `{threshold}` was filed");
            }
            return ExitCode::from(2);
        }
        return match outcome.stop {
            strix_agent::StopReason::ProviderError | strix_agent::StopReason::EmptyResponse => {
                ExitCode::FAILURE
            }
            _ => ExitCode::SUCCESS,
        };
    }

    if args.tui {
        return ExitCode::SUCCESS;
    }

    match outcome.stop {
        strix_agent::StopReason::Completed
        | strix_agent::StopReason::ScanFinished
        | strix_agent::StopReason::WaitForUser
        | strix_agent::StopReason::Cancelled => ExitCode::SUCCESS,
        strix_agent::StopReason::ProviderError | strix_agent::StopReason::EmptyResponse => {
            ExitCode::FAILURE
        }
        strix_agent::StopReason::MaxTurns | strix_agent::StopReason::BudgetExhausted => {
            ExitCode::from(2)
        }
    }
}

fn load_environment(explicit: Option<&Path>) -> Result<(), String> {
    if let Some(path) = explicit {
        return strix_cli::doctor::load_env_file(path);
    }
    strix_cli::doctor::load_default_env().map(|_| ())
}

fn classify_target(target: &str) -> &'static str {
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

fn initial_message(args: &AgentArgs) -> Option<String> {
    if let Some(prompt) = args.prompt.as_ref().filter(|text| !text.trim().is_empty()) {
        return Some(prompt.clone());
    }
    args.target
        .as_ref()
        .filter(|target| !target.trim().is_empty())
        .map(|target| format!("Assess the security of this target and report the result: {target}"))
}

fn preview(content: &str) -> String {
    const MAX: usize = 600;
    if content.chars().count() <= MAX {
        return content.to_owned();
    }
    let head: String = content.chars().take(MAX).collect();
    format!("{head}…")
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("cannot start the async runtime: {error}"))
}

#[cfg(test)]
mod tests {
    use super::classify_target;

    #[test]
    fn targets_are_classified_for_run_json() {
        assert_eq!(classify_target("https://lab.lemara.tech"), "url");
        assert_eq!(classify_target("example.com"), "domain");
        assert_eq!(classify_target("127.0.0.1"), "ip");
        assert_eq!(classify_target("git@github.com:org/repo.git"), "repository");
    }
}
