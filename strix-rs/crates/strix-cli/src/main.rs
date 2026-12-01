//! Command-line entry point of the Rust Strix engine.
//!
//! Two commands exist so far: `strix doctor`, which verifies the provider
//! configuration, and `strix agent`, which runs the agent loop against it. The
//! scan CLI itself arrives with a later phase.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand};
use strix_agent::{system_prompt, Agent, AgentConfig, AgentEvent, SessionStore};
use strix_config::Settings;
use strix_llm::{preflight, ChatMessage, Client};
use strix_report::{ReportState, ReportToolset};
use strix_runtime::{caido, Sandbox, SandboxConfig};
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
            },
            env_file.as_deref(),
        ),
        None => {
            eprintln!(
                "strix (rust engine): scans are not implemented yet — run `strix doctor` or \
                 `strix agent --prompt ...`, or see strix-rs/CONTRACT.md"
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
}

fn run_doctor(json: bool, env_file: Option<&Path>) -> ExitCode {
    if let Some(path) = env_file {
        if let Err(error) = strix_cli::doctor::load_env_file(path) {
            eprintln!("strix doctor: {error}");
            return ExitCode::FAILURE;
        }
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

fn run_agent(args: &AgentArgs, env_file: Option<&Path>) -> ExitCode {
    if let Some(path) = env_file {
        if let Err(error) = strix_cli::doctor::load_env_file(path) {
            eprintln!("strix agent: {error}");
            return ExitCode::FAILURE;
        }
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
        .with_system_prompt(system)
        .with_context_tokens(context_tokens)
        .interactive(args.interactive);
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

    let run_id = session_id.clone().unwrap_or_else(|| {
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
    report_state.set_targets(serde_json::json!([{
        "target": args.target.clone().unwrap_or_else(|| "agent-run".to_owned()),
        "type": "url",
    }]));
    report_state.set_scan_mode("quick");
    report_state.set_scope_mode("auto");
    let report_toolset = ReportToolset::new(report_state);
    let report_state = report_toolset.state();
    let mut registry = registry.unwrap_or_else(ToolRegistry::core);
    report_toolset.register_into(&mut registry);

    let mut agent = Agent::new(client, settings, config);
    if let Some(messages) = resumed {
        agent = agent.with_messages(messages);
    }
    if let Some((store, id)) = persisted {
        agent = agent.with_session(store, id);
    }
    agent = agent.with_registry(registry);
    let json = args.json;
    let sink = move |event: &AgentEvent| {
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
        }
    };

    let outcome = runtime.block_on(agent.run(ChatMessage::user(input), &sink));

    if let Ok(mut state) = report_state.lock() {
        state.set_llm_usage(
            outcome.usage.prompt_tokens,
            outcome.usage.completion_tokens,
            u64::from(outcome.turns),
        );
        if let Err(error) = state.save(outcome.stop.is_clean()) {
            eprintln!("warning: could not write report artifacts: {error}");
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

    match outcome.stop {
        strix_agent::StopReason::Completed
        | strix_agent::StopReason::ScanFinished
        | strix_agent::StopReason::WaitForUser => ExitCode::SUCCESS,
        strix_agent::StopReason::ProviderError | strix_agent::StopReason::EmptyResponse => {
            ExitCode::FAILURE
        }
        strix_agent::StopReason::MaxTurns | strix_agent::StopReason::BudgetExhausted => {
            ExitCode::from(2)
        }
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
