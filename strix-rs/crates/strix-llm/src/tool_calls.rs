//! Tool-call hygiene.
//!
//! Port of `strix/config/tool_call_ids.py`, `tool_call_arguments.py` and
//! `tool_call_limits.py`. Three problems are solved here, all of them common
//! with locally served models:
//!
//! 1. **Missing or duplicated ids.** Some servers omit the id or restart a
//!    per-turn counter, so the same id appears twice in one conversation.
//!    Strict servers then reject the whole turn — and because the malformed
//!    history is replayed on every retry, the agent never recovers.
//! 2. **Truncated arguments.** A stream cut off mid-call leaves an argument
//!    string that is not a JSON object. The call itself fails safely, but the
//!    raw string is recorded in the session and every later request is
//!    rejected with `arguments must be valid JSON`.
//! 3. **Unbounded fan-out.** A degenerate generation can queue hundreds of
//!    tool calls at once, which stops the agent from reacting to anything.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};
use strix_config::ToolCallIdMode;

use crate::types::ToolCall;

/// The key under which unparsable arguments are preserved for the model.
pub const MALFORMED_ARGUMENTS_KEY: &str = "malformed_arguments";

/// Generate a fresh tool-call id.
#[must_use]
pub fn new_call_id() -> String {
    format!("call_{}", uuid::Uuid::new_v4().simple())
}

/// Rewrite the ids of one turn's tool calls.
///
/// A turn's tool calls surface more than once (streamed deltas, then the
/// assembled response), so the same original id must always map to the same
/// replacement within the turn.
#[derive(Debug, Clone)]
pub struct TurnCallIdRewriter {
    history: HashSet<String>,
    used: HashSet<String>,
    positions: HashMap<String, usize>,
    remap: HashMap<String, String>,
    blank_remap: HashMap<String, String>,
    mode: ToolCallIdMode,
}

impl TurnCallIdRewriter {
    /// Build a rewriter.
    ///
    /// `history_ids` holds the ids already present in the conversation: an id
    /// that collides with one of them has to be replaced, because the server
    /// counts the whole history when it validates a request.
    #[must_use]
    pub fn new(mode: ToolCallIdMode, history_ids: HashSet<String>) -> Self {
        Self {
            history: history_ids,
            used: HashSet::new(),
            positions: HashMap::new(),
            remap: HashMap::new(),
            blank_remap: HashMap::new(),
            mode,
        }
    }

    /// The ids this rewriter has handed out.
    #[must_use]
    pub fn used_ids(&self) -> &HashSet<String> {
        &self.used
    }

    /// Rewrite one tool call.
    ///
    /// `position` is the index of the call inside the turn; it is what tells
    /// two parallel calls apart when the server gives them the same id.
    #[must_use]
    pub fn rewrite(&mut self, call: &ToolCall, position: usize) -> ToolCall {
        let original = call.id.clone();
        if original.is_empty() {
            return self.rewrite_blank(call, position);
        }

        if self.mode == ToolCallIdMode::Positional {
            // The server restarts its counter every turn, so an id from this
            // turn is only meaningful together with its position.
            return self.rewrite_positional(call, &original, position);
        }

        match self.positions.get(&original) {
            // The same call seen again: keep its id so the answer still pairs.
            Some(seen) if *seen == position => call.clone(),
            // A different call carrying an id that is already taken.
            Some(_) => self.replace(call, &original, position),
            None => {
                if self.history.contains(&original) {
                    self.replace(call, &original, position)
                } else {
                    self.used.insert(original.clone());
                    self.positions.insert(original, position);
                    call.clone()
                }
            }
        }
    }

    fn replace(&mut self, call: &ToolCall, original: &str, position: usize) -> ToolCall {
        let replacement = new_call_id();
        self.remap
            .insert(format!("{original}#{position}"), replacement.clone());
        self.used.insert(replacement.clone());
        self.positions.insert(original.to_owned(), position);
        let mut rewritten = call.clone();
        rewritten.id = replacement;
        rewritten
    }

    /// Rewrite a call whose id is a per-turn counter value.
    fn rewrite_positional(&mut self, call: &ToolCall, original: &str, position: usize) -> ToolCall {
        let key = format!("{original}#{position}");
        let replacement = if let Some(existing) = self.blank_remap.get(&key) {
            existing.clone()
        } else {
            let fresh = new_call_id();
            self.blank_remap.insert(key, fresh.clone());
            self.used.insert(fresh.clone());
            fresh
        };
        let mut rewritten = call.clone();
        rewritten.id = replacement;
        rewritten
    }

    /// Give a call without an id one that stays the same on every sighting.
    fn rewrite_blank(&mut self, call: &ToolCall, position: usize) -> ToolCall {
        let key = format!("blank#{position}");
        let replacement = if let Some(existing) = self.blank_remap.get(&key) {
            existing.clone()
        } else {
            let fresh = new_call_id();
            self.blank_remap.insert(key, fresh.clone());
            self.used.insert(fresh.clone());
            fresh
        };
        let mut rewritten = call.clone();
        rewritten.id = replacement;
        rewritten
    }

    /// Rewrite every tool call of a turn.
    #[must_use]
    pub fn rewrite_all(&mut self, calls: &[ToolCall]) -> Vec<ToolCall> {
        calls
            .iter()
            .enumerate()
            .map(|(position, call)| self.rewrite(call, position))
            .collect()
    }
}

/// Repair tool-call arguments so that a strict server accepts them.
///
/// Returns `None` when the arguments are already a JSON object and need no
/// repair.
#[must_use]
pub fn repair_arguments(arguments: &str) -> Option<String> {
    if arguments.trim().is_empty() {
        return Some("{}".to_owned());
    }
    match serde_json::from_str::<Value>(arguments) {
        Ok(value) if value.is_object() => None,
        _ => {
            let mut payload = Map::new();
            payload.insert(
                MALFORMED_ARGUMENTS_KEY.to_owned(),
                Value::String(arguments.to_owned()),
            );
            Some(Value::Object(payload).to_string())
        }
    }
}

/// A model-facing message explaining that a call did not run.
///
/// A tool call whose arguments do not parse is almost always one the stream
/// cut off, so the model is told the call never ran and must be re-issued
/// whole — instead of receiving a generic parse error.
#[must_use]
pub fn describe_malformed_arguments(tool_name: &str, arguments: &str) -> Option<String> {
    if arguments.trim().is_empty() {
        return None;
    }
    let detail = match serde_json::from_str::<Value>(arguments) {
        Ok(value) => {
            if value.is_object() {
                return None;
            }
            format!("expected a JSON object, got {}", json_type_name(&value))
        }
        Err(error) => error.to_string(),
    };
    Some(format!(
        "{tool_name}: the tool call was not executed because its arguments were \
         truncated or otherwise not valid JSON ({detail}). The response was likely \
         cut off mid-call. Re-issue the call with complete, valid JSON arguments."
    ))
}

/// The JSON type name of a parsed value, as the Python message phrases it.
fn json_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "list",
        Value::Object(_) => "object",
    }
}

/// Decide, once per call, whether a turn's tool call is within the limit.
///
/// The decision is cached per call id, so a call that surfaces twice is not
/// counted twice.
#[derive(Debug, Clone)]
pub struct TurnToolCallLimiter {
    limit: usize,
    decisions: HashMap<String, bool>,
    kept: usize,
    dropped: usize,
}

impl TurnToolCallLimiter {
    /// Build a limiter. A limit of zero disables it.
    #[must_use]
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            decisions: HashMap::new(),
            kept: 0,
            dropped: 0,
        }
    }

    /// Whether the limiter is active.
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.limit > 0
    }

    /// How many calls were dropped.
    #[must_use]
    pub fn dropped(&self) -> usize {
        self.dropped
    }

    /// Decide whether a call is allowed.
    pub fn allow(&mut self, call: &ToolCall) -> bool {
        if !self.enabled() {
            return true;
        }
        if let Some(decided) = self.decisions.get(&call.id) {
            return *decided;
        }
        let allowed = self.kept < self.limit;
        if allowed {
            self.kept += 1;
        } else {
            self.dropped += 1;
        }
        self.decisions.insert(call.id.clone(), allowed);
        allowed
    }

    /// Keep only the calls within the limit.
    #[must_use]
    pub fn filter(&mut self, calls: &[ToolCall]) -> Vec<ToolCall> {
        calls
            .iter()
            .filter(|call| self.allow(call))
            .cloned()
            .collect()
    }
}

/// Apply the full hygiene pipeline to one turn's tool calls.
///
/// Returns the cleaned calls and a report of what had to be fixed, so the
/// caller can log what the model got wrong.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HygieneReport {
    /// How many ids were replaced.
    pub rewritten_ids: usize,
    /// How many argument strings were repaired.
    pub repaired_arguments: usize,
    /// How many calls were dropped by the limiter.
    pub dropped_calls: usize,
}

/// Clean one turn's tool calls.
///
/// The history is only consulted for membership, so the hasher of the set does
/// not matter.
#[must_use]
#[allow(clippy::implicit_hasher)]
pub fn sanitize_calls(
    calls: &[ToolCall],
    mode: ToolCallIdMode,
    history_ids: HashSet<String>,
    limit: usize,
) -> (Vec<ToolCall>, HygieneReport) {
    // The history is only consulted for membership, so the hasher does not
    // matter here.
    let mut report = HygieneReport::default();

    let mut rewriter = TurnCallIdRewriter::new(mode, history_ids);
    let mut rewritten: Vec<ToolCall> = calls
        .iter()
        .enumerate()
        .map(|(position, call)| {
            let cleaned = rewriter.rewrite(call, position);
            if cleaned.id != call.id {
                report.rewritten_ids += 1;
            }
            cleaned
        })
        .collect();

    for call in &mut rewritten {
        if let Some(repaired) = repair_arguments(call.arguments()) {
            call.function.arguments = repaired;
            report.repaired_arguments += 1;
        }
    }

    let mut limiter = TurnToolCallLimiter::new(limit);
    let before = rewritten.len();
    rewritten = limiter.filter(&rewritten);
    report.dropped_calls = before - rewritten.len();

    (rewritten, report)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;
    use crate::types::ToolCallFunction;

    fn call(id: &str, arguments: &str) -> ToolCall {
        ToolCall {
            id: id.to_owned(),
            function: ToolCallFunction {
                name: "think".to_owned(),
                arguments: arguments.to_owned(),
            },
        }
    }

    #[test]
    fn blank_id_gets_a_fresh_one() {
        let mut rewriter = TurnCallIdRewriter::new(ToolCallIdMode::Synthesize, HashSet::new());
        let cleaned = rewriter.rewrite(&call("", "{}"), 0);
        assert!(cleaned.id.starts_with("call_"));
    }

    #[test]
    fn a_blank_id_keeps_its_replacement_across_sightings() {
        let mut rewriter = TurnCallIdRewriter::new(ToolCallIdMode::Synthesize, HashSet::new());
        let first = rewriter.rewrite(&call("", "{}"), 0);
        let second = rewriter.rewrite(&call("", "{}"), 0);
        assert_eq!(first.id, second.id);
    }

    #[test]
    fn two_blank_calls_at_different_positions_get_different_ids() {
        let mut rewriter = TurnCallIdRewriter::new(ToolCallIdMode::Synthesize, HashSet::new());
        let first = rewriter.rewrite(&call("", "{}"), 0);
        let second = rewriter.rewrite(&call("", "{}"), 1);
        assert_ne!(first.id, second.id);
    }

    #[test]
    fn a_duplicate_id_is_replaced() {
        let mut rewriter = TurnCallIdRewriter::new(ToolCallIdMode::Synthesize, HashSet::new());
        let first = rewriter.rewrite(&call("call_same", "{}"), 0);
        let second = rewriter.rewrite(&call("call_same", "{}"), 1);
        assert_ne!(first.id, second.id);
    }

    #[test]
    fn an_id_already_in_the_history_is_replaced() {
        let history = HashSet::from(["call_old".to_owned()]);
        let mut rewriter = TurnCallIdRewriter::new(ToolCallIdMode::Synthesize, history);
        let cleaned = rewriter.rewrite(&call("call_old", "{}"), 0);
        assert_ne!(cleaned.id, "call_old");
    }

    #[test]
    fn positional_mode_rewrites_every_id() {
        let mut rewriter = TurnCallIdRewriter::new(ToolCallIdMode::Positional, HashSet::new());
        let cleaned = rewriter.rewrite(&call("0", "{}"), 0);
        assert_ne!(cleaned.id, "0");
        assert!(cleaned.id.starts_with("call_"));
    }

    #[test]
    fn valid_object_arguments_are_left_alone() {
        assert_eq!(repair_arguments("{\"a\": 1}"), None);
    }

    #[test]
    fn empty_arguments_become_an_empty_object() {
        assert_eq!(repair_arguments("   "), Some("{}".to_owned()));
    }

    #[test]
    fn truncated_arguments_keep_the_original_text() {
        let repaired = repair_arguments("{\"todos\": [{\"title\": \"half").expect("repair");
        let parsed: Value = serde_json::from_str(&repaired).expect("valid json");
        assert_eq!(
            parsed[MALFORMED_ARGUMENTS_KEY],
            Value::String("{\"todos\": [{\"title\": \"half".to_owned())
        );
    }

    #[test]
    fn a_json_array_is_not_an_object() {
        let repaired = repair_arguments("[1, 2]").expect("repair");
        assert!(repaired.contains(MALFORMED_ARGUMENTS_KEY));
    }

    #[test]
    fn malformed_arguments_produce_a_recovery_message() {
        let message =
            describe_malformed_arguments("create_todo", "{\"a\":").expect("a message is produced");
        assert!(message.starts_with("create_todo:"));
        assert!(message.contains("Re-issue the call"));
    }

    #[test]
    fn valid_arguments_produce_no_message() {
        assert_eq!(describe_malformed_arguments("think", "{}"), None);
    }

    #[test]
    fn the_limiter_keeps_the_first_calls() {
        let mut limiter = TurnToolCallLimiter::new(2);
        let calls: Vec<ToolCall> = (0..5).map(|i| call(&format!("call_{i}"), "{}")).collect();
        let kept = limiter.filter(&calls);
        assert_eq!(kept.len(), 2);
        assert_eq!(limiter.dropped(), 3);
    }

    #[test]
    fn the_limiter_is_disabled_by_a_zero_limit() {
        let mut limiter = TurnToolCallLimiter::new(0);
        let calls: Vec<ToolCall> = (0..5).map(|i| call(&format!("call_{i}"), "{}")).collect();
        assert_eq!(limiter.filter(&calls).len(), 5);
    }

    #[test]
    fn sanitize_reports_what_it_fixed() {
        let calls = vec![
            call("", "{\"a\": 1"),
            call("call_dup", "{}"),
            call("call_dup", "{}"),
        ];
        let (cleaned, report) =
            sanitize_calls(&calls, ToolCallIdMode::Synthesize, HashSet::new(), 2);
        assert_eq!(cleaned.len(), 2);
        assert_eq!(report.rewritten_ids, 2);
        assert_eq!(report.repaired_arguments, 1);
        assert_eq!(report.dropped_calls, 1);
        assert!(cleaned
            .iter()
            .all(|c| serde_json::from_str::<Value>(c.arguments()).is_ok()));
    }
}
