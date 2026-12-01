//! `llama.cpp` specifics: `/props` and the `/tokenize` body shape.

use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};
use strix_config::ProviderSettings;

use super::decorate;
use crate::tokenize::TokenizeError;

/// The `/props` payload of a `llama-server`.
///
/// The context size lives in `default_generation_settings.n_ctx` on current
/// builds; some older builds report it at the top level as well, so both are
/// accepted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Props {
    /// Top-level context size, reported by some builds.
    #[serde(default)]
    pub n_ctx: Option<u32>,
    /// Generation defaults, where current builds put the context size.
    #[serde(default)]
    pub default_generation_settings: Option<GenerationSettings>,
    /// The chat template the server uses.
    #[serde(default)]
    pub chat_template: Option<String>,
}

/// Generation defaults reported by `/props`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct GenerationSettings {
    /// The context size the server was started with.
    #[serde(default)]
    pub n_ctx: Option<u32>,
}

impl Props {
    /// The context window the server reports, wherever the build puts it.
    #[must_use]
    pub fn context_window(&self) -> Option<u32> {
        self.default_generation_settings
            .as_ref()
            .and_then(|settings| settings.n_ctx)
            .or(self.n_ctx)
    }
}

/// Fetch `/props`, or `None` when the server does not answer it.
pub async fn fetch_props(
    http: &reqwest::Client,
    api_base: &str,
    settings: &ProviderSettings,
    timeout: Duration,
) -> Option<Props> {
    let url = format!("{}/props", api_base.trim_end_matches('/'));
    let request = decorate(http.get(url).timeout(timeout), settings);
    let response = request.send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    response.json::<Props>().await.ok()
}

/// Whether the server answers `/props`, which only `llama.cpp` does.
pub async fn probe(
    http: &reqwest::Client,
    api_base: &str,
    settings: &ProviderSettings,
    timeout: Duration,
) -> bool {
    fetch_props(http, api_base, settings, timeout)
        .await
        .is_some()
}

/// Count tokens with the `llama.cpp` `/tokenize` endpoint.
///
/// # Errors
///
/// Returns [`TokenizeError`] when the endpoint is unreachable or answers with
/// something other than a token array.
pub async fn count_tokens(
    http: &reqwest::Client,
    api_base: &str,
    settings: &ProviderSettings,
    text: &str,
    timeout: Duration,
) -> Result<u64, TokenizeError> {
    let url = format!("{}/tokenize", api_base.trim_end_matches('/'));
    let request = decorate(
        http.post(url)
            .timeout(timeout)
            .json(&json!({"content": text})),
        settings,
    );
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
    let payload: Value = response
        .json()
        .await
        .map_err(|error| TokenizeError::Malformed(error.to_string()))?;
    let count = payload
        .get("tokens")
        .and_then(Value::as_array)
        .map(Vec::len)
        .ok_or_else(|| {
            TokenizeError::Malformed("the response carried no token array".to_owned())
        })?;
    Ok(u64::try_from(count).unwrap_or(u64::MAX))
}

/// Parse a context window out of a server error message.
#[must_use]
pub fn context_limit_from_message(message: &str) -> Option<u32> {
    let lowered = message.to_ascii_lowercase();
    if !lowered.contains("exceed_context_size")
        && !lowered.contains("exceeds the available context")
    {
        return None;
    }
    extract_number(&lowered)
}

fn extract_number(text: &str) -> Option<u32> {
    let digits: String = text
        .chars()
        .skip_while(|character| !character.is_ascii_digit())
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse::<u32>().ok()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn the_context_window_is_read_from_the_nested_object() {
        let props: Props = serde_json::from_str(
            r#"{"default_generation_settings":{"n_ctx":16384},"model_path":"/m.gguf"}"#,
        )
        .unwrap();
        assert_eq!(props.context_window(), Some(16_384));
    }

    #[test]
    fn a_legacy_top_level_context_window_still_works() {
        let props: Props = serde_json::from_str(r#"{"n_ctx":4096}"#).unwrap();
        assert_eq!(props.context_window(), Some(4_096));
    }

    #[test]
    fn an_empty_props_has_no_context_window() {
        let props: Props = serde_json::from_str("{}").unwrap();
        assert_eq!(props.context_window(), None);
    }

    #[test]
    fn the_context_limit_is_extracted_from_an_error() {
        let message = "the request exceeds the available context size, try increasing it (4096)";
        assert_eq!(context_limit_from_message(message), Some(4_096));
    }

    #[test]
    fn an_unrelated_error_has_no_limit() {
        assert_eq!(context_limit_from_message("invalid api key"), None);
    }
}
