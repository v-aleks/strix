//! Preflight checks against the provider.
//!
//! Before a scan starts, the engine verifies that the server is up, that the
//! configured model exists, how large its context window is and whether its
//! tokenizer answers. Failing here is much cheaper than failing twenty minutes
//! into a scan.
//!
//! The checks are provider-aware: a `vLLM` server is not warned about the
//! missing `/props` endpoint, and a `llama.cpp` server is not asked for
//! `/version`.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use strix_config::ProviderKind;

use crate::client::Client;
use crate::provider::{llama_cpp, vllm, Provider};
use crate::tokenize;

pub use crate::provider::llama_cpp::Props as ServerProps;
pub use crate::provider::vllm::{ModelEntry, ModelList};

/// The outcome of a preflight check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreflightReport {
    /// The provider that answered.
    pub provider: ProviderKind,
    /// Which probe identified the provider.
    pub evidence: String,
    /// Whether the server answered.
    pub healthy: bool,
    /// Whether the configured model is served.
    pub model_available: bool,
    /// The context window the engine will use.
    pub context_window: Option<u32>,
    /// Where the context window came from: `server`, `profile` or `default`.
    pub context_window_source: Option<String>,
    /// Whether the server's tokenizer answered.
    pub tokenizer_available: bool,
    /// The models the server serves.
    pub available_models: Vec<String>,
    /// Problems that do not stop the scan.
    pub warnings: Vec<String>,
}

impl PreflightReport {
    /// Whether the scan may start.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.healthy && self.model_available
    }
}

/// Run the preflight checks for a resolved client.
///
/// Never fails: a server that cannot be reached yields a report with
/// `healthy = false` and an explanatory warning.
pub async fn check(client: &Client) -> PreflightReport {
    let timeout = Duration::from_secs(client.settings().preflight_timeout_secs.max(1));
    let provider = client.provider();
    let mut report = PreflightReport {
        provider: provider.kind(),
        evidence: client.evidence().to_owned(),
        healthy: false,
        model_available: false,
        context_window: None,
        context_window_source: None,
        tokenizer_available: false,
        available_models: Vec::new(),
        warnings: Vec::new(),
    };

    let health = client.health().await;
    let mut probe_answered = false;
    match provider {
        Provider::LlamaCpp => {
            if let Some(props) =
                llama_cpp::fetch_props(client.http(), client.api_base(), client.settings(), timeout)
                    .await
            {
                probe_answered = true;
                if let Some(window) = props.context_window() {
                    report.context_window = Some(window);
                    report.context_window_source = Some("server".to_owned());
                }
            } else {
                report.warnings.push(
                    "GET /props did not answer; the context window falls back to the profile"
                        .to_owned(),
                );
            }
        }
        Provider::Vllm => {
            if let Some(entries) =
                vllm::fetch_models(client.http(), client.api_base(), client.settings(), timeout)
                    .await
            {
                probe_answered = true;
                report.available_models = entries
                    .iter()
                    .map(|entry| entry.id.clone())
                    .filter(|id| !id.is_empty())
                    .collect();
                if let Some(window) = vllm::context_window(&entries, &client.settings().model) {
                    report.context_window = Some(window);
                    report.context_window_source = Some("server".to_owned());
                }
            }
        }
    }

    if report.available_models.is_empty() {
        report.available_models = fetch_model_ids(client, timeout).await;
    }
    if report.available_models.is_empty() {
        report
            .warnings
            .push("the model list is unavailable; the scan starts without it".to_owned());
        report.model_available = true;
    } else {
        report.model_available = report
            .available_models
            .iter()
            .any(|id| id == &client.settings().model);
        if !report.model_available {
            report.warnings.push(format!(
                "the provider does not serve {}; it serves {}",
                client.settings().model,
                report.available_models.join(", ")
            ));
        }
    }

    match (
        &health,
        probe_answered || !report.available_models.is_empty(),
    ) {
        (Ok(()), _) => report.healthy = true,
        (Err(_), true) => {
            // Some local servers do not serve `/health` at all (for example a
            // llama.cpp build behind a studio UI). A provider-specific probe
            // that answered is a stronger liveness signal than a missing route.
            report.healthy = true;
            report.warnings.push(
                "GET /health is not served; readiness is based on the provider's own probe"
                    .to_owned(),
            );
        }
        (Err(error), false) => report
            .warnings
            .push(format!("the provider is unreachable: {error}")),
    }

    if report.context_window.is_none() {
        let profile = client.settings().model_profile();
        if let Some(window) = profile.context_tokens {
            report.context_window = Some(window);
            report.context_window_source = Some("profile".to_owned());
        } else {
            report.context_window = Some(client.settings().context_window());
            report.context_window_source = Some("default".to_owned());
            report.warnings.push(format!(
                "the context window is unknown; using the conservative fallback of {} tokens",
                client.settings().context_window()
            ));
        }
    }

    report.tokenizer_available = tokenize::count_tokens(
        client.http(),
        provider,
        client.settings(),
        client.api_base(),
        "strix preflight",
        Duration::from_secs(5),
    )
    .await
    .is_ok();
    if !report.tokenizer_available {
        report.warnings.push(
            "the tokenizer did not answer; token counts fall back to the character estimate"
                .to_owned(),
        );
    }

    report
}

/// Fetch the served model ids through the shared `/models` endpoint.
async fn fetch_model_ids(client: &Client, timeout: Duration) -> Vec<String> {
    let url = format!("{}/models", client.api_base().trim_end_matches('/'));
    let request =
        crate::provider::decorate(client.http().get(url).timeout(timeout), client.settings());
    let Ok(response) = request.send().await else {
        return Vec::new();
    };
    if !response.status().is_success() {
        return Vec::new();
    }
    let Ok(payload) = response.json::<Value>().await else {
        return Vec::new();
    };
    payload
        .get("data")
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| entry.get("id").and_then(Value::as_str))
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn readiness_requires_a_server_and_a_served_model() {
        let report = PreflightReport {
            provider: ProviderKind::LlamaCpp,
            evidence: "GET /props answered 200".to_owned(),
            healthy: true,
            model_available: true,
            context_window: Some(8_192),
            context_window_source: Some("server".to_owned()),
            tokenizer_available: true,
            available_models: vec!["m".to_owned()],
            warnings: Vec::new(),
        };
        assert!(report.is_ready());

        let missing = PreflightReport {
            model_available: false,
            ..report
        };
        assert!(!missing.is_ready());
    }

    #[test]
    fn a_report_serializes_with_the_provider_name() {
        let report = PreflightReport {
            provider: ProviderKind::Vllm,
            evidence: "GET /version answered 200".to_owned(),
            healthy: true,
            model_available: true,
            context_window: Some(32_768),
            context_window_source: Some("server".to_owned()),
            tokenizer_available: true,
            available_models: vec!["qwen3".to_owned()],
            warnings: Vec::new(),
        };
        let json = serde_json::to_value(&report).expect("a report");
        assert_eq!(json["provider"], "vllm");
        assert_eq!(json["context_window"], 32_768);
    }
}
