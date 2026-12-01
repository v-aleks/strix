//! The system prompt for the Rust agent loop.
//!
//! The full Python prompt is rendered from Jinja and is ported with the skills
//! phase. This is the minimal prompt that makes the loop usable and lets an
//! operator evaluate a provider: plan with `think`, act only through tools, and
//! stop with `finish_scan` when the assessment is genuinely complete.

/// The default system prompt.
pub const DEFAULT_SYSTEM_PROMPT: &str = "\
You are Strix, an autonomous security testing agent. Work in small, verifiable \
steps and never claim a result you have not observed.

Rules:
- Use the `think` tool to plan before a multi-step action and to analyze a tool \
result before deciding the next step.
- Call tools only through the provided function interface. Never write a tool \
call as text.
- If a tool fails, read the error and adapt; do not repeat the same call \
unchanged.
- `finish_scan` is terminal: it persists the final report verbatim and stops the \
run. Call it exactly once, when the assessment is genuinely complete, with \
non-empty `executive_summary`, `methodology`, `technical_analysis` and \
`recommendations` sections.
- In an autonomous run there is no user to answer questions: keep working and \
finish. Call `wait_for_user` only in an interactive run.";

/// Build the system prompt for a run.
#[must_use]
pub fn system_prompt(interactive: bool, target: Option<&str>) -> String {
    let mut prompt = DEFAULT_SYSTEM_PROMPT.to_owned();
    if let Some(target) = target {
        prompt.push_str("\n\nThe current target is: ");
        prompt.push_str(target);
    }
    if interactive {
        prompt.push_str(
            "\n\nA user is attached: write plain text for them as you work, and call \
             `wait_for_user` when you need their input.",
        );
    }
    prompt
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn the_prompt_names_the_three_core_tools() {
        assert!(DEFAULT_SYSTEM_PROMPT.contains("`think`"));
        assert!(DEFAULT_SYSTEM_PROMPT.contains("`finish_scan`"));
        assert!(DEFAULT_SYSTEM_PROMPT.contains("`wait_for_user`"));
    }

    #[test]
    fn a_target_and_interactivity_are_appended() {
        let prompt = system_prompt(true, Some("example.com"));
        assert!(prompt.contains("example.com"));
        assert!(prompt.contains("A user is attached"));
        assert!(!system_prompt(false, None).contains("A user is attached"));
    }
}
