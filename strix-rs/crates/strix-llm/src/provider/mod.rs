//! Provider detection and capabilities.
//!
//! Both supported servers answer the `OpenAI` chat-completions protocol, so the
//! transport is shared. What differs is discoverable from the server itself:
//! `llama.cpp` answers `/props` and serves `/tokenize` with a `content` body,
//! while `vLLM` answers `/version`, has no `/props`, and tokenizes with a
//! `model`/`prompt` body. Detection runs once per client and its evidence is
//! shown by `strix doctor`.
//!
//! Server-level endpoints (`/props`, `/version`, `/health`, `/tokenize`) live at
//! the **server root**, not under the `/v1` API prefix that the user configures.
//! A base of `http://host:8888/v1` therefore probes `http://host:8888/props`.
//! Some gateways also expose those endpoints under `/v1`; the helpers here try
//! the root first and fall back to the configured base.

use std::time::Duration;

use reqwest::RequestBuilder;
use strix_config::{ProviderKind, ProviderSettings};

pub mod llama_cpp;
pub mod vllm;

/// A resolved provider. There is no `Auto` here: the transport never builds a
/// body for an undecided provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    /// `llama.cpp` (`llama-server`).
    LlamaCpp,
    /// `vLLM` (`vllm serve`).
    Vllm,
}

impl Provider {
    /// The configured kind this provider resolves to.
    #[must_use]
    pub fn kind(self) -> ProviderKind {
        match self {
            Self::LlamaCpp => ProviderKind::LlamaCpp,
            Self::Vllm => ProviderKind::Vllm,
        }
    }

    /// The name recorded in the request journal.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::LlamaCpp => "llama.cpp",
            Self::Vllm => "vLLM",
        }
    }

    /// Whether a streamed request has to ask for usage explicitly.
    ///
    /// Both servers only report streamed usage when `stream_options` asks; the
    /// client therefore always sends it. The method stays because the transport
    /// reads it, and a future provider may report usage unconditionally.
    #[must_use]
    pub fn needs_stream_usage_option(self) -> bool {
        true
    }

    /// Resolve an explicit kind. `Auto` has no provider until detection.
    #[must_use]
    pub fn from_kind(kind: ProviderKind) -> Option<Self> {
        match kind {
            ProviderKind::Auto => None,
            ProviderKind::LlamaCpp => Some(Self::LlamaCpp),
            ProviderKind::Vllm => Some(Self::Vllm),
        }
    }
}

/// The provider chosen for a client, with the evidence that chose it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detection {
    /// The resolved provider.
    pub provider: Provider,
    /// The base URL that answered.
    pub api_base: String,
    /// Which probe answered, for `strix doctor`.
    pub evidence: String,
}

/// Why no provider could be detected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("no provider answered at {bases}; {details}")]
pub struct DetectError {
    /// Every base URL that was probed.
    pub bases: String,
    /// What each probe reported.
    pub details: String,
}

/// What a provider probe reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeStatus {
    /// The endpoint answered with a usable payload.
    Answered,
    /// The server rejected the credentials.
    Unauthorized(u16),
    /// The endpoint is not served by this server.
    NotFound,
    /// The server could not be reached.
    Unreachable,
    /// The server answered with another status.
    Other(u16),
}

impl ProbeStatus {
    /// Classify an HTTP status.
    #[must_use]
    pub fn from_status(status: u16) -> Self {
        match status {
            200..=299 => Self::Answered,
            401 | 403 => Self::Unauthorized(status),
            404 | 405 => Self::NotFound,
            other => Self::Other(other),
        }
    }

    /// Whether the probe answered.
    #[must_use]
    pub fn is_answered(self) -> bool {
        matches!(self, Self::Answered)
    }

    /// A short explanation for the detection error.
    #[must_use]
    pub fn describe(self) -> String {
        match self {
            Self::Answered => "answered".to_owned(),
            Self::Unauthorized(status) => format!("authentication rejected (HTTP {status})"),
            Self::NotFound => "not served".to_owned(),
            Self::Unreachable => "unreachable".to_owned(),
            Self::Other(status) => format!("answered HTTP {status}"),
        }
    }
}

/// The server root of an API base: `http://host:8888/v1` → `http://host:8888`.
///
/// Server-level endpoints live here, while chat-completions and the model list
/// live under the `/v1` prefix.
#[must_use]
pub fn server_root(api_base: &str) -> &str {
    let trimmed = api_base.trim_end_matches('/');
    trimmed.strip_suffix("/v1").unwrap_or(trimmed)
}

/// Candidate URLs for a server-level endpoint, root first.
///
/// The configured API base is tried second: a gateway may expose `/props`
/// under `/v1` even though the stock servers do not.
#[must_use]
pub(crate) fn root_endpoint_urls(api_base: &str, path: &str) -> Vec<String> {
    let base = api_base.trim_end_matches('/');
    let mut urls = vec![format!("{}{path}", server_root(base))];
    let api_url = format!("{base}{path}");
    if !urls.iter().any(|url| url == &api_url) {
        urls.push(api_url);
    }
    urls
}

/// Candidate URLs for an API endpoint, API base first.
#[must_use]
pub(crate) fn api_endpoint_urls(api_base: &str, path: &str) -> Vec<String> {
    let base = api_base.trim_end_matches('/');
    let mut urls = vec![format!("{base}{path}")];
    let root_url = format!("{}{path}", server_root(base));
    if !urls.iter().any(|url| url == &root_url) {
        urls.push(root_url);
    }
    urls
}

/// Decide which provider serves the configured base URL.
///
/// An explicit `STRIX_LLM_PROVIDER` trusts the operator and only verifies that
/// the server answers the expected probe. `Auto` tries every candidate base in
/// order: `/props` (llama.cpp), then `/version` (vLLM).
///
/// # Errors
///
/// Returns [`DetectError`] when no candidate base answered, including the
/// rejection reason when the server refused the credentials.
pub async fn detect(
    http: &reqwest::Client,
    settings: &ProviderSettings,
) -> Result<Detection, DetectError> {
    let timeout = Duration::from_secs(settings.preflight_timeout_secs.max(1));
    let candidates = settings.candidate_api_bases();
    let mut details = Vec::new();
    let mut unauthorized = false;

    for base in candidates {
        match settings.kind {
            ProviderKind::LlamaCpp => {
                let status = llama_cpp::probe(http, &base, settings, timeout).await;
                if status.is_answered() {
                    return Ok(Detection {
                        provider: Provider::LlamaCpp,
                        api_base: base,
                        evidence: "GET /props answered 200".to_owned(),
                    });
                }
                unauthorized |= matches!(status, ProbeStatus::Unauthorized(_));
                details.push(format!("{base}: /props {}", status.describe()));
            }
            ProviderKind::Vllm => {
                let status = vllm::probe(http, &base, settings, timeout).await;
                if status.is_answered() {
                    return Ok(Detection {
                        provider: Provider::Vllm,
                        api_base: base,
                        evidence: "GET /version answered 200".to_owned(),
                    });
                }
                unauthorized |= matches!(status, ProbeStatus::Unauthorized(_));
                details.push(format!("{base}: /version {}", status.describe()));
            }
            ProviderKind::Auto => {
                let llama = llama_cpp::probe(http, &base, settings, timeout).await;
                if llama.is_answered() {
                    return Ok(Detection {
                        provider: Provider::LlamaCpp,
                        api_base: base,
                        evidence: "GET /props answered 200".to_owned(),
                    });
                }
                let vllm = vllm::probe(http, &base, settings, timeout).await;
                if vllm.is_answered() {
                    return Ok(Detection {
                        provider: Provider::Vllm,
                        api_base: base,
                        evidence: "GET /version answered 200".to_owned(),
                    });
                }
                unauthorized |= matches!(llama, ProbeStatus::Unauthorized(_))
                    || matches!(vllm, ProbeStatus::Unauthorized(_));
                details.push(format!(
                    "{base}: /props {}, /version {}",
                    llama.describe(),
                    vllm.describe()
                ));
            }
        }
    }

    let hint = if unauthorized {
        " (the server rejected the credentials; check LLM_API_KEY)"
    } else {
        ""
    };
    Err(DetectError {
        bases: settings.candidate_api_bases().join(", "),
        details: format!("{}{hint}", details.join("; ")),
    })
}

/// Add authentication and operator headers to a request.
pub(crate) fn decorate(builder: RequestBuilder, settings: &ProviderSettings) -> RequestBuilder {
    let mut builder = builder;
    if let Some(key) = settings.api_key.as_ref() {
        builder = builder.bearer_auth(key);
    }
    for (name, value) in &settings.extra_headers {
        builder = builder.header(name, value);
    }
    builder
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn every_provider_asks_for_streamed_usage() {
        assert!(Provider::Vllm.needs_stream_usage_option());
        assert!(Provider::LlamaCpp.needs_stream_usage_option());
    }

    #[test]
    fn auto_has_no_provider_until_detection() {
        assert_eq!(Provider::from_kind(ProviderKind::Auto), None);
        assert_eq!(
            Provider::from_kind(ProviderKind::Vllm),
            Some(Provider::Vllm)
        );
    }

    #[test]
    fn provider_names_match_the_journal() {
        assert_eq!(Provider::LlamaCpp.name(), "llama.cpp");
        assert_eq!(Provider::Vllm.name(), "vLLM");
    }

    #[test]
    fn the_server_root_drops_the_api_prefix() {
        assert_eq!(
            server_root("http://127.0.0.1:8888/v1"),
            "http://127.0.0.1:8888"
        );
        assert_eq!(
            server_root("https://gateway.example/openai/v1/"),
            "https://gateway.example/openai"
        );
        assert_eq!(
            server_root("http://127.0.0.1:8888"),
            "http://127.0.0.1:8888"
        );
    }

    #[test]
    fn server_endpoints_are_tried_at_the_root_first() {
        let urls = root_endpoint_urls("http://127.0.0.1:8888/v1", "/props");
        assert_eq!(
            urls,
            vec![
                "http://127.0.0.1:8888/props".to_owned(),
                "http://127.0.0.1:8888/v1/props".to_owned()
            ]
        );
    }

    #[test]
    fn a_base_without_a_prefix_is_not_probed_twice() {
        let urls = root_endpoint_urls("http://127.0.0.1:8888", "/props");
        assert_eq!(urls, vec!["http://127.0.0.1:8888/props".to_owned()]);
    }

    #[test]
    fn statuses_are_classified_for_detection() {
        assert_eq!(ProbeStatus::from_status(200), ProbeStatus::Answered);
        assert_eq!(
            ProbeStatus::from_status(401),
            ProbeStatus::Unauthorized(401)
        );
        assert_eq!(ProbeStatus::from_status(405), ProbeStatus::NotFound);
        assert_eq!(ProbeStatus::from_status(500), ProbeStatus::Other(500));
        assert_eq!(ProbeStatus::Unreachable.describe(), "unreachable");
    }
}
