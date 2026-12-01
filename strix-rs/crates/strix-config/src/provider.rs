//! Provider selection: which local server the engine talks to.
//!
//! The Rust engine speaks the `OpenAI` chat-completions protocol to exactly two
//! kinds of local server: `llama.cpp` (`llama-server`) and `vLLM`. They differ
//! in the probes they answer, the shape of their tokenizer endpoint, the source
//! of the context window and the way streamed usage is reported, so the kind is
//! part of the settings rather than something the transport guesses on every
//! request.
//!
//! [`ProviderKind::Auto`] defers the decision to [`crate::Settings`] consumers:
//! the transport probes the server once and caches the answer.

use serde::{Deserialize, Serialize};

/// Default base URL of a `llama-server` instance.
pub const LLAMA_CPP_DEFAULT_API_BASE: &str = "http://127.0.0.1:8080/v1";

/// Default base URL of a `vllm serve` instance.
pub const VLLM_DEFAULT_API_BASE: &str = "http://127.0.0.1:8000/v1";

/// How the request asks the model to use tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolChoiceMode {
    /// The model decides whether to call a tool.
    #[default]
    Auto,
    /// Every turn must contain a tool call.
    ///
    /// Some locally served fine-tunes only emit structured calls when forced;
    /// for them `auto` produces a call as plain text and the agent cannot make
    /// progress. Off by default because a forced call is a hallucinated call
    /// whenever the model would have answered honestly.
    Required,
}

impl ToolChoiceMode {
    /// Parse the value of `LLM_TOOL_CHOICE`.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "required" | "force" => Some(Self::Required),
            _ => None,
        }
    }

    /// The wire value.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Required => "required",
        }
    }
}

/// A local provider the Rust engine speaks to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    /// Detect the provider from the server's own probes.
    #[default]
    Auto,
    /// `llama.cpp` (`llama-server`).
    LlamaCpp,
    /// `vLLM` (`vllm serve`).
    Vllm,
}

impl ProviderKind {
    /// Parse the value of `STRIX_LLM_PROVIDER`.
    ///
    /// Accepts `auto`, `llama_cpp`/`llamacpp`/`llama`, and `vllm`, in any case.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let normalized = raw.trim().to_ascii_lowercase().replace(['-', ' '], "_");
        match normalized.as_str() {
            "auto" => Some(Self::Auto),
            "llama_cpp" | "llamacpp" | "llama.cpp" | "llama" => Some(Self::LlamaCpp),
            "vllm" | "v_llm" => Some(Self::Vllm),
            _ => None,
        }
    }

    /// The canonical name used in settings, logs and the request journal.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::LlamaCpp => "llama_cpp",
            Self::Vllm => "vllm",
        }
    }

    /// The provider name as the request journal records it.
    ///
    /// `Auto` has no name until the server is probed.
    #[must_use]
    pub fn provider_name(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::LlamaCpp => Some("llama.cpp"),
            Self::Vllm => Some("vLLM"),
        }
    }

    /// Whether the provider is decided at runtime.
    #[must_use]
    pub fn is_auto(self) -> bool {
        matches!(self, Self::Auto)
    }

    /// Default base URL of this provider.
    ///
    /// `Auto` starts from the `llama.cpp` address; the transport probes the
    /// `vLLM` address when the first one does not answer.
    #[must_use]
    pub fn default_api_base(self) -> &'static str {
        match self {
            Self::Auto | Self::LlamaCpp => LLAMA_CPP_DEFAULT_API_BASE,
            Self::Vllm => VLLM_DEFAULT_API_BASE,
        }
    }

    /// Every base URL worth probing for this kind, in order.
    #[must_use]
    pub fn candidate_api_bases(self) -> &'static [&'static str] {
        match self {
            Self::Auto => &[LLAMA_CPP_DEFAULT_API_BASE, VLLM_DEFAULT_API_BASE],
            Self::LlamaCpp => &[LLAMA_CPP_DEFAULT_API_BASE],
            Self::Vllm => &[VLLM_DEFAULT_API_BASE],
        }
    }
}

/// Normalize a configured base URL.
///
/// A bare `host:port` gets an `http://` scheme, and an empty path gets the `/v1`
/// prefix every local OpenAI-compatible server serves. A non-empty path is kept
/// verbatim so a reverse proxy mounted elsewhere keeps working.
#[must_use]
pub fn normalize_api_base(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return LLAMA_CPP_DEFAULT_API_BASE.to_owned();
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("http://{trimmed}")
    };
    let without_trailing = with_scheme.trim_end_matches('/');
    let path_start = without_trailing
        .find("://")
        .map(|index| index + 3)
        .and_then(|start| without_trailing[start..].find('/').map(|path| start + path));
    match path_start {
        None => format!("{without_trailing}/v1"),
        Some(_) => without_trailing.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn parses_every_spelling_of_a_provider_name() {
        assert_eq!(ProviderKind::parse("auto"), Some(ProviderKind::Auto));
        assert_eq!(
            ProviderKind::parse("LLAMA_CPP"),
            Some(ProviderKind::LlamaCpp)
        );
        assert_eq!(
            ProviderKind::parse("llamacpp"),
            Some(ProviderKind::LlamaCpp)
        );
        assert_eq!(
            ProviderKind::parse("llama.cpp"),
            Some(ProviderKind::LlamaCpp)
        );
        assert_eq!(ProviderKind::parse(" vllm "), Some(ProviderKind::Vllm));
        assert_eq!(ProviderKind::parse("openai"), None);
    }

    #[test]
    fn each_kind_knows_its_default_base() {
        assert_eq!(
            ProviderKind::LlamaCpp.default_api_base(),
            "http://127.0.0.1:8080/v1"
        );
        assert_eq!(
            ProviderKind::Vllm.default_api_base(),
            "http://127.0.0.1:8000/v1"
        );
        assert_eq!(ProviderKind::Auto.candidate_api_bases().len(), 2);
        assert_eq!(ProviderKind::Vllm.candidate_api_bases().len(), 1);
    }

    #[test]
    fn a_base_without_a_path_gets_the_openai_prefix() {
        assert_eq!(
            normalize_api_base("http://127.0.0.1:8000"),
            "http://127.0.0.1:8000/v1"
        );
        assert_eq!(
            normalize_api_base("127.0.0.1:8000"),
            "http://127.0.0.1:8000/v1"
        );
        assert_eq!(
            normalize_api_base("http://127.0.0.1:8000/"),
            "http://127.0.0.1:8000/v1"
        );
    }

    #[test]
    fn an_explicit_path_is_kept_verbatim() {
        assert_eq!(
            normalize_api_base("http://127.0.0.1:8000/v1/"),
            "http://127.0.0.1:8000/v1"
        );
        assert_eq!(
            normalize_api_base("https://gateway.example/openai/v1"),
            "https://gateway.example/openai/v1"
        );
    }

    #[test]
    fn an_empty_base_falls_back_to_the_llama_cpp_address() {
        assert_eq!(normalize_api_base("  "), LLAMA_CPP_DEFAULT_API_BASE);
        assert_eq!(
            normalize_api_base("  "),
            ProviderKind::LlamaCpp.default_api_base()
        );
    }
}
