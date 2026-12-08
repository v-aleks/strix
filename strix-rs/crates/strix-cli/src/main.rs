//! Command-line entry point of the Rust Strix engine.
//!
//! Two commands exist so far: `strix doctor`, which verifies the provider
//! configuration, and `strix agent`, which runs the agent loop against it. The
//! scan CLI itself arrives with a later phase.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use clap::{Parser, Subcommand};
use strix_agent::AgentEvent;
use strix_llm::ChatMessage;
use strix_report::ReportState;
use strix_run::{PreparedRun, RunRequest};
use strix_runtime::Sandbox;
use strix_tools::ToolRegistry;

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

/// Which front-end drives a scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UiMode {
    /// Headless scan with console output.
    Headless,
    /// Native terminal UI.
    Tui,
    /// Native Iced dashboard.
    Gui,
}

/// Options shared by `scan`, `tui` and `gui`.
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
    /// Open the native Iced dashboard (requires the `gui` feature).
    #[arg(long)]
    gui: bool,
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
    /// Open the native Iced dashboard.
    #[cfg(feature = "gui")]
    Gui {
        #[command(flatten)]
        options: ScanOptions,
    },
    /// Open the standalone Iced dashboard: launch scans, browse runs and
    /// artifacts.
    #[cfg(feature = "gui")]
    Dashboard,
    /// Render the dashboard offscreen into a PNG.
    #[cfg(feature = "gui")]
    Screenshot {
        /// Where the image is written.
        #[arg(long, default_value = "strix-dashboard.png")]
        output: PathBuf,
        /// The width of the image.
        #[arg(long, default_value_t = 1280)]
        width: u32,
        /// The height of the image.
        #[arg(long, default_value_t = 800)]
        height: u32,
        /// The tab to render.
        #[arg(long, default_value = "launch")]
        tab: String,
        /// The colour scheme to render.
        #[arg(long, default_value = "dark")]
        theme: String,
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
        Some(Command::Scan { options }) => run_scan(options.into(), UiMode::Headless),
        Some(Command::Tui { options }) => run_scan(options.into(), UiMode::Tui),
        #[cfg(feature = "gui")]
        Some(Command::Gui { options }) => run_scan(options.into(), UiMode::Gui),
        #[cfg(feature = "gui")]
        Some(Command::Dashboard) => run_dashboard(),
        #[cfg(feature = "gui")]
        Some(Command::Screenshot {
            output,
            width,
            height,
            tab,
            theme,
        }) => run_screenshot(&output, width, height, &tab, &theme),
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
                gui: false,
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
    gui: bool,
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
    gui: bool,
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
            gui: options.gui,
            ascii: options.ascii,
            no_color: options.no_color,
        }
    }
}

/// Open the standalone dashboard; it prepares its own runs.
#[cfg(feature = "gui")]
fn run_dashboard() -> ExitCode {
    if let Err(error) = load_environment(None) {
        eprintln!("strix dashboard: {error}");
        return ExitCode::FAILURE;
    }
    match strix_gui::run_dashboard() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("strix dashboard: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Render the dashboard offscreen into a PNG.
#[cfg(feature = "gui")]
fn run_screenshot(output: &Path, width: u32, height: u32, tab: &str, theme: &str) -> ExitCode {
    if let Err(error) = load_environment(None) {
        eprintln!("strix screenshot: {error}");
        return ExitCode::FAILURE;
    }
    let runtime = match runtime() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("strix screenshot: {error}");
            return ExitCode::FAILURE;
        }
    };
    let Some(tab) = strix_gui::StartTab::parse(tab) else {
        eprintln!("strix screenshot: unknown tab");
        return ExitCode::FAILURE;
    };
    let Some(mode) = strix_gui::theme::ThemeMode::parse(theme) else {
        eprintln!("strix screenshot: unknown theme");
        return ExitCode::FAILURE;
    };
    let mut state = strix_gui::State::standalone();
    state.tab = tab.tab();
    state.theme_mode = mode;
    let shot = match runtime.block_on(strix_gui::screenshot::render(&state, width, height)) {
        Ok(shot) => shot,
        Err(error) => {
            eprintln!("strix screenshot: {error}");
            return ExitCode::FAILURE;
        }
    };
    match shot.write_png(output) {
        Ok(()) => {
            println!("{}", output.display());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("strix screenshot: {error}");
            ExitCode::FAILURE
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

fn run_scan(mut args: ScanArgs, mode: UiMode) -> ExitCode {
    args.tui = args.tui || matches!(mode, UiMode::Tui);
    args.gui = args.gui || matches!(mode, UiMode::Gui);
    if args.gui && !cfg!(feature = "gui") {
        eprintln!("strix: the GUI was not compiled in; rebuild with the `gui` feature");
        return ExitCode::FAILURE;
    }
    if (args.tui || args.gui) && args.json {
        eprintln!("strix: --json cannot be combined with the TUI or GUI");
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
            gui: args.gui,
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

    let request = RunRequest {
        prompt: args.prompt.clone(),
        target: args.target.clone(),
        targets: args.targets.clone(),
        system: args.system.clone(),
        interactive: args.interactive,
        max_turns: args.max_turns,
        budget_tokens: args.budget_tokens,
        sandbox: args.sandbox,
        workspace: args.workspace.clone(),
        caido: args.caido,
        session: args.session.clone(),
        resume: args.resume.clone(),
        run_name: args.run_name.clone(),
        run_dir: args.run_dir.clone(),
        scan_mode: args.scan_mode.clone(),
        scope_mode: args.scope_mode.clone(),
        diff_base: args.diff_base.clone(),
        fail_on: args.fail_on.clone(),
        instruction: args.instruction.clone(),
        want_activity: args.tui || args.gui,
    };

    let runtime = match runtime() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("strix agent: {error}");
            return ExitCode::FAILURE;
        }
    };

    let prepared = match runtime.block_on(strix_run::prepare(&request)) {
        Ok(prepared) => prepared,
        Err(error) => {
            eprintln!("strix agent: {error}");
            if matches!(error, strix_run::PrepareError::ProviderNotReady) {
                eprintln!(
                    "hint: start `llama-server` or `vllm serve`, or set LLM_API_BASE / \
                     STRIX_LLM_PROVIDER"
                );
            }
            return ExitCode::FAILURE;
        }
    };

    run_prepared(prepared, args, &runtime)
}

/// Execute a prepared run with the front-end the arguments selected.
fn run_prepared(
    prepared: PreparedRun,
    args: &AgentArgs,
    runtime: &tokio::runtime::Runtime,
) -> ExitCode {
    let PreparedRun {
        agent,
        input,
        report_state,
        graph_tools,
        registry,
        report_dir,
        activity_rx,
        sandbox,
        session_id,
        mcp_servers,
        memory_store,
        ..
    } = prepared;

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

    let end_context = RunEndContext {
        report_state: &report_state,
        graph_tools: &graph_tools,
        state_registry: &registry,
        sandbox: sandbox.as_ref(),
        report_dir: &report_dir,
        runtime,
    };
    let mut agent = agent;
    let outcome = if args.gui {
        match gui_front_end(agent, input, activity_rx, &end_context) {
            Some(outcome) => outcome,
            None => return ExitCode::FAILURE,
        }
    } else if args.tui {
        eprintln!(
            "warning: `strix tui` is deprecated and will be removed; \
             use `strix dashboard` instead"
        );
        #[allow(deprecated)]
        let config = strix_tui::TuiConfig {
            ascii: args.ascii,
            color: !args.no_color,
        };
        #[allow(deprecated)]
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
                record_front_end_failure("tui", &error.to_string(), &end_context);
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
    if let Some(snapshot) = registry.state_snapshot() {
        if let Ok(json) = serde_json::to_string_pretty(&snapshot) {
            let _ = std::fs::write(report_dir.join("agent_state.json"), json);
        }
    }

    if let Some(sandbox) = sandbox.as_ref() {
        if let Err(error) = runtime.block_on(sandbox.stop()) {
            eprintln!("warning: could not remove the sandbox container: {error}");
        }
    }
    // The memory store locks its directory while it is open; releasing it
    // lets the dashboard read the artifacts of this run.
    let _ = runtime.block_on(memory_store.shutdown());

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
            "mcp_connections": mcp_servers,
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

    if let Some(threshold) = args.fail_on.as_deref().filter(|_| !args.tui && !args.gui) {
        let failed = report_state
            .lock()
            .is_ok_and(|state| state.findings_fail(threshold));
        if failed {
            if !json {
                eprintln!("fail-on: a finding at or above `{threshold}` was filed");
            }
            return ExitCode::from(2);
        }
    }

    if args.tui || args.gui {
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

/// A short, single-line preview of a tool payload.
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

/// Everything a run needs to persist its end state after a front-end stops.
struct RunEndContext<'a> {
    report_state: &'a Arc<Mutex<ReportState>>,
    graph_tools: &'a strix_agent::graph::GraphTools,
    state_registry: &'a ToolRegistry,
    sandbox: Option<&'a Arc<Sandbox>>,
    report_dir: &'a Path,
    runtime: &'a tokio::runtime::Runtime,
}

/// Persist diagnostics and shut everything down after a front-end failure.
fn record_front_end_failure(label: &str, error: &str, context: &RunEndContext<'_>) {
    if let Ok(mut state) = context.report_state.lock() {
        if let Err(save_error) = state.save(false) {
            eprintln!("warning: could not write report artifacts: {save_error}");
        }
    }
    context.graph_tools.stop_all();
    if let Ok(json) = serde_json::to_string_pretty(&context.graph_tools.snapshot_value()) {
        let _ = std::fs::write(context.report_dir.join("agent_graph.json"), json);
    }
    if let Some(snapshot) = context.state_registry.state_snapshot() {
        if let Ok(json) = serde_json::to_string_pretty(&snapshot) {
            let _ = std::fs::write(context.report_dir.join("agent_state.json"), json);
        }
    }
    if let Some(sandbox) = context.sandbox {
        let _ = context.runtime.block_on(sandbox.stop());
    }
    let log_path = context.report_dir.join(format!("{label}_error.log"));
    let _ = std::fs::write(&log_path, format!("{error}\n"));
    eprintln!("strix {label}: {error}");
    eprintln!("diagnostics: {}", log_path.display());
}

/// Run the native Iced dashboard front-end.
#[cfg(feature = "gui")]
fn gui_front_end(
    agent: strix_agent::Agent,
    input: String,
    activity_rx: Option<tokio::sync::mpsc::UnboundedReceiver<strix_tui::AgentActivity>>,
    context: &RunEndContext<'_>,
) -> Option<strix_agent::RunOutcome> {
    match strix_gui::run(
        agent,
        ChatMessage::user(input),
        Arc::clone(context.report_state),
        context.graph_tools.clone(),
        activity_rx,
    ) {
        Ok(outcome) => Some(strix_agent::RunOutcome {
            stop: outcome.stop,
            turns: outcome.turns,
            usage: outcome.usage,
            budget_used: outcome.usage.total_tokens,
            final_text: outcome.final_text,
            error: outcome.error,
        }),
        Err(error) => {
            record_front_end_failure("gui", &error.to_string(), context);
            None
        }
    }
}

/// Stub kept so `run_agent` compiles without the `gui` feature; `run_scan`
/// rejects `--gui` before this point in that configuration.
#[cfg(not(feature = "gui"))]
#[allow(unused_variables, clippy::needless_pass_by_value)]
fn gui_front_end(
    _agent: strix_agent::Agent,
    _input: String,
    _activity_rx: Option<tokio::sync::mpsc::UnboundedReceiver<strix_tui::AgentActivity>>,
    _context: &RunEndContext<'_>,
) -> Option<strix_agent::RunOutcome> {
    None
}

#[cfg(test)]
mod tests {
    use strix_run::classify_target;

    #[test]
    fn targets_are_classified_for_run_json() {
        assert_eq!(classify_target("https://lab.lemara.tech"), "url");
        assert_eq!(classify_target("example.com"), "domain");
        assert_eq!(classify_target("127.0.0.1"), "ip");
        assert_eq!(classify_target("git@github.com:org/repo.git"), "repository");
    }
}
