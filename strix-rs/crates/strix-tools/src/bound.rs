//! Bound oversized tool results before they enter history.
//!
//! Port of `strix/tools/output_store.py` without the sandbox spill: the Rust
//! engine has no workspace yet, so a large result is reduced to a head/tail
//! preview with a truncation notice.

use crate::spec::OutputLimits;

const TRUNCATION_NOTICE: &str = "[... {lines} lines ({bytes} bytes) truncated ...]";

/// Take at most `max_bytes` from the start of `text` without splitting a char.
fn take_prefix(text: &str, max_bytes: usize) -> &str {
    let mut budget = 0;
    for (index, character) in text.char_indices() {
        let size = character.len_utf8();
        if budget + size > max_bytes {
            return &text[..index];
        }
        budget += size;
    }
    text
}

/// Take at most `max_bytes` from the end of `text` without splitting a char.
fn take_suffix(text: &str, max_bytes: usize) -> &str {
    let mut budget = 0;
    for (index, character) in text.char_indices().rev() {
        let size = character.len_utf8();
        if budget + size > max_bytes {
            return &text[index + size..];
        }
        budget += size;
    }
    text
}

struct HeadTail {
    head: String,
    tail: String,
    dropped_lines: usize,
    dropped_bytes: usize,
}

fn head_tail(text: &str, limits: OutputLimits) -> Option<HeadTail> {
    let lines: Vec<&str> = text.split('\n').collect();
    let total_bytes = text.len();
    if lines.len() <= limits.max_lines && total_bytes <= limits.max_bytes {
        return None;
    }

    // Reserve room for the notice; `+4` covers the two blank separators.
    let notice_overhead = TRUNCATION_NOTICE.len() + 40 + 4;
    let byte_budget = limits.max_bytes.saturating_sub(notice_overhead).max(2);

    let head_lines = (limits.max_lines / 2).max(1);
    let tail_lines = limits.max_lines.saturating_sub(head_lines);
    let head_text = lines[..head_lines.min(lines.len())].join("\n");
    let tail_text = if tail_lines > 0 {
        lines[lines.len().saturating_sub(tail_lines)..].join("\n")
    } else {
        String::new()
    };

    let half = (byte_budget / 2).max(1);
    let head = take_prefix(&head_text, half).to_owned();
    let tail = if tail_text.is_empty() {
        String::new()
    } else {
        take_suffix(&tail_text, half).to_owned()
    };

    let kept_lines = head.split('\n').count()
        + if tail.is_empty() {
            0
        } else {
            tail.split('\n').count()
        };
    let dropped_lines = lines.len().saturating_sub(kept_lines);
    let dropped_bytes = total_bytes.saturating_sub(head.len() + tail.len());
    Some(HeadTail {
        head,
        tail,
        dropped_lines,
        dropped_bytes,
    })
}

/// Return `text` unchanged when it fits, else a head/tail preview.
#[must_use]
pub fn bound_text(text: &str, limits: OutputLimits) -> String {
    let Some(parts) = head_tail(text, limits) else {
        return text.to_owned();
    };
    let notice = TRUNCATION_NOTICE
        .replace("{lines}", &parts.dropped_lines.to_string())
        .replace("{bytes}", &parts.dropped_bytes.to_string());
    if parts.tail.is_empty() {
        format!("{}\n\n{notice}", parts.head)
    } else {
        format!("{}\n\n{notice}\n\n{}", parts.head, parts.tail)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    fn limits(max_lines: usize, max_bytes: usize) -> OutputLimits {
        OutputLimits {
            max_lines,
            max_bytes,
        }
    }

    #[test]
    fn a_small_result_is_unchanged() {
        assert_eq!(bound_text("hello", limits(10, 100)), "hello");
    }

    #[test]
    fn a_long_result_keeps_a_head_and_a_tail() {
        let text = (0..100)
            .map(|n| format!("line {n}\n"))
            .collect::<Vec<_>>()
            .concat();
        let bounded = bound_text(&text, limits(10, 10_000));
        assert!(bounded.starts_with("line 0\n"));
        assert!(bounded.contains("truncated"));
        assert!(bounded.contains("line 99"));
        assert!(bounded.len() < text.len());
    }

    #[test]
    fn a_wide_line_is_cut_by_bytes_without_splitting_chars() {
        let text = "ä".repeat(10_000);
        let bounded = bound_text(&text, limits(100, 200));
        assert!(bounded.len() <= 400);
        assert!(bounded.contains("truncated"));
    }

    #[test]
    fn the_default_limits_match_the_python_defaults() {
        let defaults = OutputLimits::default();
        assert_eq!(defaults.max_lines, 2_000);
        assert_eq!(defaults.max_bytes, 50 * 1024);
    }
}
