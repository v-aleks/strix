//! `strix doctor`: verify the provider configuration before a scan.
//!
//! This is the early CLI slice of the Rust engine. It resolves the settings,
//! detects the local provider, runs the preflight probes and prints a
//! report that is safe to paste into an issue: the API key is only ever shown
//! as "set" or "unset".

use std::path::Path;

use serde::{Deserialize, Serialize};
use strix_config::{ProviderKind, Settings};
use strix_llm::{preflight, Client, PreflightReport};
use strix_memory::MemoryConfig;

/// The full diagnostic report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DoctorReport {
    /// The resolved settings with every secret redacted.
    pub settings: serde_json::Value,
    /// The provider the transport resolved.
    pub provider: ProviderKind,
    /// Which probe identified the provider.
    pub evidence: String,
    /// The preflight checks.
    pub preflight: PreflightReport,
    /// A sample token count, when the tokenizer answered.
    pub tokenizer_sample: Option<u64>,
    /// The state of the agent memory store.
    pub memory: Option<MemoryHealth>,
    /// Whether the engine may start a scan.
    pub ready: bool,
}

/// What the agent memory store reports about itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryHealth {
    /// Whether memory is enabled at all.
    pub enabled: bool,
    /// Whether this build carries a memory backend.
    pub backend: bool,
    /// Where the store lives.
    pub url: String,
    /// Whether the store answers.
    pub reachable: bool,
    /// The version the store reports.
    pub version: Option<String>,
    /// Why the store is not usable, when it is not.
    pub error: Option<String>,
}

/// Run the doctor against the process environment.
///
/// Call [`load_env_file`] first (the CLI does it before starting the async
/// runtime) so a checked-in `.env` never wins over an explicit `export`.
///
/// # Errors
///
/// Returns the human-readable reason when the environment or the provider
/// cannot be resolved. A reachable-but-not-ready server is reported in the
/// returned [`DoctorReport`], not as an error.
pub async fn diagnose() -> Result<DoctorReport, String> {
    let mut settings = Settings::from_env().map_err(|error| error.to_string())?;
    let client = Client::connect(settings.provider.clone())
        .await
        .map_err(|error| error.to_string())?;
    settings.provider = client.settings().clone();
    let preflight = preflight::check(&client).await;
    let tokenizer_sample = if preflight.tokenizer_available {
        Some(client.count_tokens("strix doctor probe").await)
    } else {
        None
    };

    let memory = diagnose_memory(&settings.memory).await;

    Ok(DoctorReport {
        settings: settings.describe_redacted(),
        provider: client.provider().kind(),
        evidence: client.evidence().to_owned(),
        ready: preflight.is_ready(),
        preflight,
        tokenizer_sample,
        memory,
    })
}

/// Check the agent memory store.
///
/// A store that is down is reported, never fatal: memory is an addition to
/// the engine, not a condition for running a scan.
async fn diagnose_memory(settings: &strix_config::MemorySettings) -> Option<MemoryHealth> {
    if !settings.enabled {
        return None;
    }
    let config = MemoryConfig::from_settings(settings);
    let mut health = MemoryHealth {
        enabled: true,
        backend: strix_memory::HAS_SURREAL_BACKEND,
        url: config.url.clone(),
        reachable: false,
        version: None,
        error: None,
    };
    if !strix_memory::HAS_SURREAL_BACKEND {
        health.error = Some("this build carries no memory backend".to_owned());
        return Some(health);
    }
    #[cfg(feature = "surreal")]
    match strix_memory::client::SurrealStore::open(&config).await {
        Ok(store) => {
            health.reachable = store.ping().await;
            if !health.reachable {
                health.error = Some("the store did not answer".to_owned());
            }
        }
        Err(error) => {
            health.error = Some(error.to_string());
        }
    }
    Some(health)
}

/// Render the report for a terminal.
#[must_use]
pub fn render_human(report: &DoctorReport) -> String {
    let mut lines = vec![
        "strix doctor (rust engine)".to_owned(),
        format!("provider: {}", report.provider.as_str()),
        format!("evidence: {}", report.evidence),
    ];
    if let Some(provider) = report.settings.get("provider") {
        if let Some(base) = provider.get("api_base").and_then(serde_json::Value::as_str) {
            lines.push(format!("api base: {base}"));
        }
        if let Some(model) = provider.get("model").and_then(serde_json::Value::as_str) {
            lines.push(format!("model: {model}"));
        }
        if let Some(key) = provider.get("api_key").and_then(serde_json::Value::as_str) {
            lines.push(format!("api key: {key}"));
        }
    }
    match report.preflight.context_window {
        Some(window) => lines.push(format!(
            "context window: {window} ({})",
            report
                .preflight
                .context_window_source
                .as_deref()
                .unwrap_or("unknown source")
        )),
        None => lines.push("context window: unknown".to_owned()),
    }
    lines.push(format!(
        "tokenizer: {}",
        if report.preflight.tokenizer_available {
            "ok"
        } else {
            "unavailable (estimates only)"
        }
    ));
    if let Some(sample) = report.tokenizer_sample {
        lines.push(format!("tokenizer sample: {sample} tokens"));
    }
    if report.preflight.available_models.is_empty() {
        lines.push("models: not reported".to_owned());
    } else {
        lines.push(format!(
            "models: {}",
            report.preflight.available_models.join(", ")
        ));
    }
    if !report.preflight.warnings.is_empty() {
        lines.push("warnings:".to_owned());
        for warning in &report.preflight.warnings {
            lines.push(format!("  - {warning}"));
        }
    }
    if let Some(memory) = &report.memory {
        lines.push(format!(
            "memory: {} ({} backend)",
            if memory.reachable {
                "reachable"
            } else {
                "unreachable"
            },
            if memory.backend { "surreal" } else { "none" }
        ));
        if let Some(error) = &memory.error {
            lines.push(format!("  - {error}"));
        }
    }
    lines.push(format!(
        "ready: {}",
        if report.ready { "yes" } else { "no" }
    ));
    lines.join("\n")
}

/// Render the report as stable JSON.
///
/// # Errors
///
/// Returns an error only when the report cannot be serialized, which cannot
/// happen for the value types it contains.
pub fn render_json(report: &DoctorReport) -> Result<String, String> {
    serde_json::to_string_pretty(report).map_err(|error| error.to_string())
}

/// Read a dotenv-style file into key/value pairs.
///
/// Blank lines and `#` comments are ignored, values may be quoted, and a line
/// without `=` is skipped. Kept pure so it is testable without touching the
/// process environment.
#[must_use]
pub fn parse_env_file(content: &str) -> Vec<(String, String)> {
    content
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let (key, value) = line.split_once('=')?;
            let key = key.trim();
            if key.is_empty() {
                return None;
            }
            let value = value.trim().trim_matches(['"', '\'']);
            Some((key.to_owned(), value.to_owned()))
        })
        .collect()
}

/// Load a dotenv-style file into the process environment.
///
/// Variables that are already set are left untouched.
///
/// # Errors
///
/// Returns a readable error when the file cannot be read.
/// Load `.env` from the current directory or its nearest ancestor.
///
/// Existing environment variables always win, so an explicit `export` is never
/// shadowed by a checked-in file. Returns the path that was loaded, if any.
///
/// # Errors
///
/// Returns an error when a discovered file cannot be read.
pub fn load_default_env() -> Result<Option<std::path::PathBuf>, String> {
    let current = std::env::current_dir().map_err(|error| format!("cannot read cwd: {error}"))?;
    let Some(path) = find_dotenv_from(&current) else {
        return Ok(None);
    };
    load_env_file(&path)?;
    Ok(Some(path))
}

fn find_dotenv_from(start: &Path) -> Option<std::path::PathBuf> {
    let mut directory = Some(start);
    while let Some(current) = directory {
        let candidate = current.join(".env");
        if candidate.is_file() {
            return Some(candidate);
        }
        directory = current.parent();
    }
    None
}

/// Load one dotenv file without overriding variables already in the process.
///
/// # Errors
///
/// Returns an error when the file cannot be read.
pub fn load_env_file(path: &Path) -> Result<(), String> {
    let content = std::fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    for (key, value) in parse_env_file(&content) {
        if std::env::var_os(&key).is_none() {
            std::env::set_var(key, value);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn a_dotenv_is_found_from_a_nested_directory() {
        let root = std::env::temp_dir().join(format!("strix-dotenv-{}", std::process::id()));
        let nested = root.join("a").join("b");
        std::fs::create_dir_all(&nested).expect("dirs");
        std::fs::write(root.join(".env"), "STRIX_LLM=x\n").expect("env");
        assert_eq!(find_dotenv_from(&nested), Some(root.join(".env")));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn an_env_file_skips_comments_and_quotes_values() {
        let parsed = parse_env_file(
            "# comment\nSTRIX_LLM=\"qwen3\"\n\nLLM_API_BASE='http://127.0.0.1:8000/v1'\nbroken\n",
        );
        assert_eq!(
            parsed,
            vec![
                ("STRIX_LLM".to_owned(), "qwen3".to_owned()),
                (
                    "LLM_API_BASE".to_owned(),
                    "http://127.0.0.1:8000/v1".to_owned()
                ),
            ]
        );
    }

    fn sample_report() -> DoctorReport {
        DoctorReport {
            settings: serde_json::json!({
                "provider": {
                    "api_base": "http://127.0.0.1:8000/v1",
                    "model": "qwen3",
                    "api_key": "unset",
                }
            }),
            provider: ProviderKind::Vllm,
            evidence: "GET /version answered 200".to_owned(),
            preflight: PreflightReport {
                provider: ProviderKind::Vllm,
                evidence: "GET /version answered 200".to_owned(),
                healthy: true,
                model_available: true,
                context_window: Some(32_768),
                context_window_source: Some("server".to_owned()),
                tokenizer_available: true,
                available_models: vec!["qwen3".to_owned()],
                warnings: Vec::new(),
            },
            tokenizer_sample: Some(4),
            memory: None,
            ready: true,
        }
    }

    #[test]
    fn the_human_report_names_the_provider_and_readiness() {
        let text = render_human(&sample_report());
        assert!(text.contains("provider: vllm"));
        assert!(text.contains("context window: 32768 (server)"));
        assert!(text.contains("ready: yes"));
        assert!(!text.contains("sk-"));
    }

    #[test]
    fn the_json_report_is_stable_and_structured() {
        let json = render_json(&sample_report()).expect("a report");
        let parsed: serde_json::Value = serde_json::from_str(&json).expect("valid json");
        assert_eq!(parsed["provider"], "vllm");
        assert_eq!(parsed["ready"], true);
        assert_eq!(parsed["preflight"]["context_window"], 32_768);
    }

    #[test]
    fn a_failing_server_is_not_ready() {
        let mut report = sample_report();
        report.ready = false;
        report.preflight.healthy = false;
        report.preflight.warnings = vec!["the provider is unreachable".to_owned()];
        let text = render_human(&report);
        assert!(text.contains("ready: no"));
        assert!(text.contains("the provider is unreachable"));
    }
}
