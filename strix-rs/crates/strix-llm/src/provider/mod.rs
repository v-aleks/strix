//! Provider detection and capabilities.
//!
//! Both supported servers answer the `OpenAI` chat-completions protocol, so the
//! transport is shared. What differs is discoverable from the server itself:
//! `llama.cpp` answers `/props` and serves `/tokenize` with a `content` body,
//! while `vLLM` answers `/version`, has no `/props`, and tokenizes with a
//! `model`/`prompt` body. Detection runs once per client and its evidence is
//! shown by `strix doctor`.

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
    /// `llama.cpp` reports usage in the final chunk on its own; `vLLM` follows
    /// the `OpenAI` convention and only sends it when `stream_options` asks.
    #[must_use]
    pub fn needs_stream_usage_option(self) -> bool {
        matches!(self, Self::Vllm)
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

/// Decide which provider serves the configured base URL.
///
/// An explicit `STRIX_LLM_PROVIDER` trusts the operator and only verifies that
/// the server answers the expected probe. `Auto` tries every candidate base in
/// order: `/props` (llama.cpp), then `/version` (vLLM), then `/health` (either,
/// conservatively reported as llama.cpp).
///
/// # Errors
///
/// Returns [`DetectError`] when no candidate base answered.
pub async fn detect(
    http: &reqwest::Client,
    settings: &ProviderSettings,
) -> Result<Detection, DetectError> {
    let timeout = Duration::from_secs(settings.preflight_timeout_secs.max(1));
    let candidates = settings.candidate_api_bases();
    let mut details = Vec::new();

    for base in candidates {
        match settings.kind {
            ProviderKind::LlamaCpp => {
                if llama_cpp::probe(http, &base, settings, timeout).await {
                    return Ok(Detection {
                        provider: Provider::LlamaCpp,
                        api_base: base,
                        evidence: "GET /props answered 200".to_owned(),
                    });
                }
                details.push(format!("{base}: /props did not answer"));
            }
            ProviderKind::Vllm => {
                if vllm::probe(http, &base, settings, timeout).await {
                    return Ok(Detection {
                        provider: Provider::Vllm,
                        api_base: base,
                        evidence: "GET /version answered 200".to_owned(),
                    });
                }
                details.push(format!("{base}: /version did not answer"));
            }
            ProviderKind::Auto => {
                if llama_cpp::probe(http, &base, settings, timeout).await {
                    return Ok(Detection {
                        provider: Provider::LlamaCpp,
                        api_base: base,
                        evidence: "GET /props answered 200".to_owned(),
                    });
                }
                if vllm::probe(http, &base, settings, timeout).await {
                    return Ok(Detection {
                        provider: Provider::Vllm,
                        api_base: base,
                        evidence: "GET /version answered 200".to_owned(),
                    });
                }
                details.push(format!("{base}: neither /props nor /version answered"));
            }
        }
    }

    Err(DetectError {
        bases: settings.candidate_api_bases().join(", "),
        details: details.join("; "),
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
    fn vllm_needs_the_usage_option_and_llama_does_not() {
        assert!(Provider::Vllm.needs_stream_usage_option());
        assert!(!Provider::LlamaCpp.needs_stream_usage_option());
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
}
