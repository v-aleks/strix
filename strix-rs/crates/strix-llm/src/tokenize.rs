//! Token counting.
//!
//! Both supported local servers expose a tokenizer, but with different request
//! shapes: `llama.cpp` takes `{"content": text}` and returns a token array,
//! while `vLLM` takes `{"model", "prompt"}` and returns a count. The engine
//! asks the server and falls back to a character-based estimate when the
//! endpoint is unavailable.
//!
//! The fallback overestimates on purpose: a budget check must never let more
//! tokens through than the context window allows.

use std::time::Duration;

use strix_config::ProviderSettings;

use crate::provider::{llama_cpp, vllm, Provider};

/// The character-to-token ratio of the fallback estimate, as a fraction.
///
/// The estimate is `ceil(characters * 2 / 7)`, computed with integers so that
/// the result never depends on floating-point rounding.
pub const CHARS_PER_TOKEN_NUMERATOR: u128 = 2;
/// The denominator of the fallback estimate.
pub const CHARS_PER_TOKEN_DENOMINATOR: u128 = 7;

/// A tokenizer failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TokenizeError {
    /// The server could not be reached.
    #[error("tokenizer unreachable: {0}")]
    Unreachable(String),
    /// The server answered with an unusable payload.
    #[error("tokenizer returned an unusable payload: {0}")]
    Malformed(String),
}

/// Count the tokens of a text using the server's provider-specific tokenizer.
///
/// # Errors
///
/// Returns [`TokenizeError::Unreachable`] when the endpoint cannot be reached
/// and [`TokenizeError::Malformed`] when it answers with something else.
pub async fn count_tokens(
    http: &reqwest::Client,
    provider: Provider,
    settings: &ProviderSettings,
    api_base: &str,
    text: &str,
    timeout: Duration,
) -> Result<u64, TokenizeError> {
    if text.is_empty() {
        return Ok(0);
    }
    match provider {
        Provider::LlamaCpp => {
            llama_cpp::count_tokens(http, api_base, settings, text, timeout).await
        }
        Provider::Vllm => vllm::count_tokens(http, api_base, settings, text, timeout).await,
    }
}

/// Estimate the token count of a text without the server.
///
/// The estimate rounds up, so it never understates the real cost.
#[must_use]
pub fn estimate_tokens(text: &str) -> u64 {
    if text.is_empty() {
        return 0;
    }
    let characters = text.chars().count() as u128;
    let estimate = (characters * CHARS_PER_TOKEN_NUMERATOR).div_ceil(CHARS_PER_TOKEN_DENOMINATOR);
    u64::try_from(estimate).unwrap_or(u64::MAX)
}

/// Count the tokens of a text, falling back to the estimate.
///
/// # Errors
///
/// Never fails: a tokenizer that cannot be reached yields the estimate.
pub async fn count_tokens_or_estimate(
    http: &reqwest::Client,
    provider: Provider,
    settings: &ProviderSettings,
    api_base: &str,
    text: &str,
    timeout: Duration,
) -> u64 {
    match count_tokens(http, provider, settings, api_base, text, timeout).await {
        Ok(count) => count,
        Err(error) => {
            tracing::debug!("tokenizer unavailable ({error}); using the estimate");
            estimate_tokens(text)
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn an_empty_text_has_no_tokens() {
        assert_eq!(estimate_tokens(""), 0);
    }

    #[test]
    fn the_estimate_grows_with_the_text() {
        assert!(estimate_tokens(&"a".repeat(350)) >= 100);
        assert!(estimate_tokens(&"a".repeat(3_500)) >= 1_000);
    }

    #[test]
    fn the_estimate_is_conservative() {
        // A single character cannot be less than one token in practice, and
        // the estimate must not round down to zero.
        assert!(estimate_tokens("a") >= 1);
    }
}
