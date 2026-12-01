//! Token budget for one agent run.
//!
//! The Python engine pauses when its dollar or token budget is exhausted. The
//! Rust port has no pause/resume yet, so the loop stops with
//! [`crate::StopReason::BudgetExhausted`] and the caller decides what to do.

use strix_llm::Usage;

/// Usage accumulated by one agent run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Budget {
    limit: Option<u64>,
    used: u64,
}

impl Budget {
    /// Build a budget. `None` means unlimited.
    #[must_use]
    pub fn new(limit: Option<u64>) -> Self {
        Self { limit, used: 0 }
    }

    /// The configured limit.
    #[must_use]
    pub fn limit(&self) -> Option<u64> {
        self.limit
    }

    /// Tokens consumed so far.
    #[must_use]
    pub fn used(&self) -> u64 {
        self.used
    }

    /// Extend a finite limit by `additional` tokens.
    pub fn extend(&mut self, additional: u64) {
        if let Some(limit) = self.limit {
            self.limit = Some(limit.saturating_add(additional));
        }
    }

    /// Account for one provider response.
    pub fn record(&mut self, usage: &Usage) {
        self.used += usage.billable_tokens();
    }

    /// Whether the limit has been reached.
    #[must_use]
    pub fn is_exhausted(&self) -> bool {
        self.limit.is_some_and(|limit| self.used >= limit)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    fn usage(prompt: u64, completion: u64) -> Usage {
        Usage {
            prompt_tokens: prompt,
            completion_tokens: completion,
            total_tokens: prompt + completion,
        }
    }

    #[test]
    fn an_unlimited_budget_is_never_exhausted() {
        let mut budget = Budget::new(None);
        budget.record(&usage(1_000_000, 1_000_000));
        assert!(!budget.is_exhausted());
        assert_eq!(budget.used(), 2_000_000);
    }

    #[test]
    fn a_limit_can_be_extended_after_exhaustion() {
        let mut budget = Budget::new(Some(100));
        budget.record(&usage(80, 30));
        assert!(budget.is_exhausted());
        budget.extend(50);
        assert!(!budget.is_exhausted());
        assert_eq!(budget.limit(), Some(150));
    }

    #[test]
    fn the_budget_stops_at_the_limit() {
        let mut budget = Budget::new(Some(100));
        budget.record(&usage(40, 20));
        assert!(!budget.is_exhausted());
        budget.record(&usage(30, 20));
        assert!(budget.is_exhausted());
        assert_eq!(budget.used(), 110);
    }
}
