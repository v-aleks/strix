//! `vLLM` specifics: `/version`, `/v1/models`, and the `/tokenize` body shape.

use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};
use strix_config::ProviderSettings;

use super::decorate;
use crate::tokenize::TokenizeError;

/// The `/version` payload of a vLLM server.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Version {
    /// The vLLM version string.
    #[serde(default)]
    pub version: Option<String>,
}

/// The `/v1/models` payload.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct ModelList {
    /// The served models.
    #[serde(default)]
    pub data: Vec<ModelEntry>,
}

/// One served model.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct ModelEntry {
    /// The model identifier.
    #[serde(default)]
    pub id: String,
    /// The context window the server was started with, on builds that report it.
    #[serde(default)]
    pub max_model_len: Option<u32>,
}

/// The `/tokenize` payload.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct TokenizeResponse {
    /// The number of tokens, reported by vLLM directly.
    #[serde(default)]
    pub count: Option<u64>,
    /// The context window the server was started with.
    #[serde(default)]
    pub max_model_len: Option<u32>,
    /// The token ids, reported by some builds.
    #[serde(default)]
    pub tokens: Option<Vec<Value>>,
}

/// Fetch `/version`, or `None` when the server does not answer it.
pub async fn fetch_version(
    http: &reqwest::Client,
    api_base: &str,
    settings: &ProviderSettings,
    timeout: Duration,
) -> Option<Version> {
    let url = format!("{}/version", api_base.trim_end_matches('/'));
    let request = decorate(http.get(url).timeout(timeout), settings);
    let response = request.send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    response.json::<Version>().await.ok()
}

/// Whether the server answers `/version`, which `llama.cpp` does not.
pub async fn probe(
    http: &reqwest::Client,
    api_base: &str,
    settings: &ProviderSettings,
    timeout: Duration,
) -> bool {
    fetch_version(http, api_base, settings, timeout)
        .await
        .is_some()
}

/// Fetch the served models.
pub async fn fetch_models(
    http: &reqwest::Client,
    api_base: &str,
    settings: &ProviderSettings,
    timeout: Duration,
) -> Option<Vec<ModelEntry>> {
    let url = format!("{}/models", api_base.trim_end_matches('/'));
    let request = decorate(http.get(url).timeout(timeout), settings);
    let response = request.send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let list = response.json::<ModelList>().await.ok()?;
    Some(list.data)
}

/// The context window of the configured model, from `/v1/models`.
#[must_use]
pub fn context_window(entries: &[ModelEntry], model: &str) -> Option<u32> {
    entries
        .iter()
        .find(|entry| entry.id == model)
        .or_else(|| entries.first())
        .and_then(|entry| entry.max_model_len)
}

/// Count tokens with the vLLM `/tokenize` endpoint.
///
/// # Errors
///
/// Returns [`TokenizeError`] when the endpoint is unreachable or answers with
/// neither a `count` nor a token array.
pub async fn count_tokens(
    http: &reqwest::Client,
    api_base: &str,
    settings: &ProviderSettings,
    text: &str,
    timeout: Duration,
) -> Result<u64, TokenizeError> {
    let url = format!("{}/tokenize", api_base.trim_end_matches('/'));
    let body = json!({"model": settings.model, "prompt": text});
    let request = decorate(http.post(url).timeout(timeout).json(&body), settings);
    let response = request
        .send()
        .await
        .map_err(|error| TokenizeError::Unreachable(error.to_string()))?;
    if !response.status().is_success() {
        return Err(TokenizeError::Unreachable(format!(
            "the tokenizer answered with status {}",
            response.status().as_u16()
        )));
    }
    let payload = response
        .json::<TokenizeResponse>()
        .await
        .map_err(|error| TokenizeError::Malformed(error.to_string()))?;
    if let Some(count) = payload.count {
        return Ok(count);
    }
    if let Some(tokens) = payload.tokens {
        return Ok(u64::try_from(tokens.len()).unwrap_or(u64::MAX));
    }
    Err(TokenizeError::Malformed(
        "the response carried neither count nor tokens".to_owned(),
    ))
}

/// Parse a context limit out of a vLLM error message.
#[must_use]
pub fn context_limit_from_message(message: &str) -> Option<u32> {
    let lowered = message.to_ascii_lowercase();
    let marker = "maximum context length is ";
    let index = lowered.find(marker)?;
    let rest = &lowered[index + marker.len()..];
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse::<u32>().ok()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn the_context_window_comes_from_the_served_model() {
        let entries = vec![
            ModelEntry {
                id: "other-model".to_owned(),
                max_model_len: Some(4_096),
            },
            ModelEntry {
                id: "wanted-model".to_owned(),
                max_model_len: Some(32_768),
            },
        ];
        assert_eq!(context_window(&entries, "wanted-model"), Some(32_768));
    }

    #[test]
    fn an_unknown_model_falls_back_to_the_first_served_one() {
        let entries = vec![ModelEntry {
            id: "only-model".to_owned(),
            max_model_len: Some(8_192),
        }];
        assert_eq!(context_window(&entries, "missing"), Some(8_192));
    }

    #[test]
    fn the_tokenize_response_prefers_count_but_accepts_tokens() {
        let counted: TokenizeResponse =
            serde_json::from_str(r#"{"count":42,"max_model_len":4096}"#).unwrap();
        assert_eq!(counted.count, Some(42));
        let listed: TokenizeResponse =
            serde_json::from_str(r#"{"tokens":[1,2,3],"max_model_len":4096}"#).unwrap();
        assert_eq!(listed.tokens.map(|tokens| tokens.len()), Some(3));
    }

    #[test]
    fn the_context_limit_is_extracted_from_the_openai_style_error() {
        let message =
            "This model's maximum context length is 4096 tokens. However, you requested 5000 tokens.";
        assert_eq!(context_limit_from_message(message), Some(4_096));
    }

    #[test]
    fn an_unrelated_error_has_no_limit() {
        assert_eq!(context_limit_from_message("invalid api key"), None);
    }
}
