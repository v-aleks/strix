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

/// Render the full Python system prompt from the embedded Jinja templates.
///
/// The minimal [`DEFAULT_SYSTEM_PROMPT`] remains the default for local models;
/// this renderer is available for callers that want the complete Python
/// guidance and skill catalog. `<cache_point>` markers are removed, matching
/// the Python post-processing.
#[must_use]
pub fn render_full_prompt(
    interactive: bool,
    target: Option<&str>,
    is_root: bool,
    parallel_tool_calls: bool,
) -> Option<String> {
    render_full_prompt_with_briefing(interactive, target, is_root, parallel_tool_calls, "")
}

/// Render the full prompt, with a prior-knowledge briefing in front of it.
///
/// The briefing carries what earlier scans already learned about the target,
/// so the agent does not repeat work that is already closed.
#[must_use]
pub fn render_full_prompt_with_briefing(
    interactive: bool,
    target: Option<&str>,
    is_root: bool,
    parallel_tool_calls: bool,
    briefing: &str,
) -> Option<String> {
    use minijinja::{context, AutoEscape, Environment, UndefinedBehavior};
    use std::collections::BTreeMap;

    let mut env = Environment::new();
    env.set_undefined_behavior(UndefinedBehavior::Chainable);
    env.set_auto_escape_callback(|_| AutoEscape::None);
    env.add_template(
        "system_prompt.jinja",
        include_str!("../assets/prompts/system_prompt.jinja"),
    )
    .ok()?;
    env.add_template("scope.jinja", include_str!("../assets/prompts/scope.jinja"))
        .ok()?;
    env.add_function("get_skill", |name: String| {
        strix_skills::load(&name)
            .map(|skill| skill.content)
            .unwrap_or_default()
    });
    let authorized: Vec<serde_json::Value> = target
        .map(|target| {
            vec![serde_json::json!({"type": "url", "value": target, "workspace_path": null})]
        })
        .unwrap_or_default();
    let rendered = env
        .get_template("system_prompt.jinja")
        .ok()?
        .render(context! {
            is_root,
            interactive,
            parallel_tool_calls,
            coverage_tools => true,
            report_tool => "create_vulnerability_report",
            shared_skill_names => Vec::<String>::new(),
            requested_skill_names => Vec::<String>::new(),
            available_skills => BTreeMap::<String, Vec<serde_json::Value>>::new(),
            include_scope => true,
            supports_images => true,
            system_prompt_context => serde_json::json!({
                "authorized_targets": authorized,
                "mcp_available": false,
                "mcp_connections": [],
            }),
        })
        .ok()?;
    let mut rendered = rendered.replace("<cache_point>", "").trim().to_owned();
    if !briefing.trim().is_empty() {
        rendered = format!("{briefing}\n\n{rendered}");
    }
    Some(rendered)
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
    fn the_full_python_prompt_renders_with_embedded_skills() {
        let prompt = render_full_prompt(false, Some("https://lab.lemara.tech"), true, false)
            .expect("rendered prompt");
        assert!(prompt.contains("advanced AI application security validation agent"));
        assert!(prompt.contains("https://lab.lemara.tech"));
        assert!(prompt.contains("YOU ARE THE ROOT AGENT"));
        assert!(!prompt.contains("<cache_point>"));
    }

    #[test]
    fn a_target_and_interactivity_are_appended() {
        let prompt = system_prompt(true, Some("example.com"));
        assert!(prompt.contains("example.com"));
        assert!(prompt.contains("A user is attached"));
        assert!(!system_prompt(false, None).contains("A user is attached"));
    }
}
