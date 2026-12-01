//! Command-line entry point of the Rust Strix engine.
//!
//! Phase 0 shipped a stub; the provider phase adds `strix doctor`, which is the
//! first useful command because it verifies that the engine can reach the
//! configured local LLM server. The scan CLI itself arrives with a later phase.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};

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
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Some(Command::Doctor { json, env_file }) => run_doctor(json, env_file.as_deref()),
        None => {
            eprintln!(
                "strix (rust engine): scans are not implemented yet — run `strix doctor` \
                 or see strix-rs/CONTRACT.md"
            );
            ExitCode::FAILURE
        }
    }
}

fn run_doctor(json: bool, env_file: Option<&Path>) -> ExitCode {
    // Load the dotenv file before the runtime exists: `set_var` must not race
    // the worker threads the runtime starts.
    if let Some(path) = env_file {
        if let Err(error) = strix_cli::doctor::load_env_file(path) {
            eprintln!("strix doctor: {error}");
            return ExitCode::FAILURE;
        }
    }

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("strix doctor: cannot start the async runtime: {error}");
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
