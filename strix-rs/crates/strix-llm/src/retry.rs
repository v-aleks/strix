//! Retry policy for provider calls.
//!
//! A local server fails in two very different ways: it refuses the request
//! (HTTP 400 — the request itself is wrong, retrying changes nothing), or it
//! fails transiently (HTTP 429, 5xx, a dropped connection). Only the second
//! kind is worth retrying.

use std::time::Duration;

/// How many times a failed call may be repeated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Maximum number of retries after the first attempt.
    pub max_retries: u32,
    /// Delay before the first retry.
    pub base_delay: Duration,
    /// Upper bound of the delay between retries.
    pub max_delay: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 5,
            base_delay: Duration::from_secs(2),
            max_delay: Duration::from_secs(90),
        }
    }
}

impl RetryPolicy {
    /// Build a policy that never retries.
    #[must_use]
    pub fn none() -> Self {
        Self {
            max_retries: 0,
            ..Self::default()
        }
    }

    /// The delay before the given retry attempt (0-based).
    ///
    /// The delay grows exponentially and is capped; no jitter is added, so a
    /// test that waits for a retry sees a deterministic delay.
    #[must_use]
    pub fn delay_for(&self, attempt: u32) -> Duration {
        if attempt == 0 {
            return Duration::ZERO;
        }
        let factor = 2_u32.saturating_pow(attempt.saturating_sub(1));
        let delay = self.base_delay.saturating_mul(factor);
        delay.min(self.max_delay)
    }
}

/// Whether an HTTP status is worth retrying.
#[must_use]
pub fn is_retryable_status(status: u16) -> bool {
    matches!(status, 408 | 425 | 429 | 500 | 502 | 503 | 504)
}

/// Whether a transport failure is worth retrying.
///
/// A connection that could not be established or that broke mid-flight is
/// transient for a local server: it is restarting, or the port is not ready
/// yet.
#[must_use]
pub fn is_retryable_transport(_message: &str) -> bool {
    true
}

/// What to do after a failed attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryDecision {
    /// Try again after the given delay.
    Retry(Duration),
    /// Give up.
    Fail,
}

/// Decide whether another attempt is warranted.
#[must_use]
pub fn decide(policy: &RetryPolicy, attempt: u32, retryable: bool) -> RetryDecision {
    if !retryable || attempt >= policy.max_retries {
        return RetryDecision::Fail;
    }
    RetryDecision::Retry(policy.delay_for(attempt + 1))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn client_errors_are_not_retried() {
        assert!(!is_retryable_status(400));
        assert!(!is_retryable_status(401));
        assert!(!is_retryable_status(404));
    }

    #[test]
    fn server_errors_are_retried() {
        assert!(is_retryable_status(429));
        assert!(is_retryable_status(500));
        assert!(is_retryable_status(503));
    }

    #[test]
    fn the_delay_grows_and_is_capped() {
        let policy = RetryPolicy {
            max_retries: 10,
            base_delay: Duration::from_secs(2),
            max_delay: Duration::from_secs(10),
        };
        assert_eq!(policy.delay_for(0), Duration::ZERO);
        assert_eq!(policy.delay_for(1), Duration::from_secs(2));
        assert_eq!(policy.delay_for(2), Duration::from_secs(4));
        assert_eq!(policy.delay_for(3), Duration::from_secs(8));
        assert_eq!(policy.delay_for(4), Duration::from_secs(10));
    }

    #[test]
    fn a_non_retryable_failure_stops_immediately() {
        let policy = RetryPolicy::default();
        assert_eq!(decide(&policy, 0, false), RetryDecision::Fail);
    }

    #[test]
    fn retries_stop_after_the_limit() {
        let policy = RetryPolicy {
            max_retries: 2,
            ..RetryPolicy::default()
        };
        assert!(matches!(decide(&policy, 0, true), RetryDecision::Retry(_)));
        assert!(matches!(decide(&policy, 1, true), RetryDecision::Retry(_)));
        assert_eq!(decide(&policy, 2, true), RetryDecision::Fail);
    }
}
