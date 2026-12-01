#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::missing_panics_doc, clippy::missing_errors_doc)]

//! The core tool registry, its schemas and its terminal semantics.

use serde_json::{json, Value};
use strix_tools::{Terminal, ToolContext, ToolRegistry};

fn registry() -> ToolRegistry {
    ToolRegistry::core()
}

#[tokio::test]
async fn the_think_schema_matches_the_python_golden_fixture() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../strix-contracts/tests/fixtures/golden/tool-schemas.json"
    );
    let raw = std::fs::read_to_string(path).expect("the golden fixture must exist");
    let fixture: Value = serde_json::from_str(&raw).expect("the fixture must be JSON");
    let expected = fixture["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .find(|tool| tool["name"] == "think")
        .expect("think in the fixture");

    let actual = registry()
        .schemas()
        .into_iter()
        .find(|tool| tool["function"]["name"] == "think")
        .expect("think in the registry");
    assert_eq!(actual["function"]["name"], expected["name"]);
    assert_eq!(actual["function"]["description"], expected["description"]);
    assert_eq!(actual["function"]["parameters"], expected["parameters"]);
}

#[tokio::test]
async fn the_core_registry_exposes_the_lifecycle_tools() {
    let names = registry().names();
    assert!(names.iter().any(|name| name == "think"));
    assert!(names.iter().any(|name| name == "finish_scan"));
    assert!(names.iter().any(|name| name == "wait_for_user"));
}

#[tokio::test]
async fn think_rejects_an_empty_thought() {
    let registry = registry();
    let response = registry
        .execute("think", &json!({"thought": "   "}), &ToolContext::default())
        .await;
    assert!(!response.success);
    assert!(response.content.contains("Thought cannot be empty"));
    assert!(response.terminal.is_none());
}

#[tokio::test]
async fn think_records_a_thought() {
    let registry = registry();
    let response = registry
        .execute(
            "think",
            &json!({"thought": "plan the scan"}),
            &ToolContext::default(),
        )
        .await;
    assert!(response.success);
    assert!(response.content.contains("Thought recorded"));
}

#[tokio::test]
async fn finish_scan_validates_every_section() {
    let registry = registry();
    let response = registry
        .execute(
            "finish_scan",
            &json!({
                "executive_summary": "done",
                "methodology": "",
                "technical_analysis": "x",
                "recommendations": "y"
            }),
            &ToolContext::default(),
        )
        .await;
    assert!(!response.success);
    assert_eq!(response.terminal, None);
    assert!(response.content.contains("methodology cannot be empty"));
}

#[tokio::test]
async fn a_complete_finish_scan_ends_the_run() {
    let registry = registry();
    let response = registry
        .execute(
            "finish_scan",
            &json!({
                "executive_summary": "No critical findings.",
                "methodology": "OWASP WSTG.",
                "technical_analysis": "Only informational issues.",
                "recommendations": "Harden headers."
            }),
            &ToolContext::default(),
        )
        .await;
    assert!(response.success);
    assert_eq!(response.terminal, Some(Terminal::ScanFinished));
    assert!(response.content.contains("scan_completed"));
}

#[tokio::test]
async fn wait_for_user_is_only_available_interactively() {
    let registry = registry();
    let autonomous = registry
        .execute("wait_for_user", &json!({}), &ToolContext::default())
        .await;
    assert!(!autonomous.success);
    assert_eq!(autonomous.terminal, None);

    let interactive = registry
        .execute(
            "wait_for_user",
            &json!({}),
            &ToolContext { interactive: true },
        )
        .await;
    assert!(interactive.success);
    assert_eq!(interactive.terminal, Some(Terminal::WaitForUser));
}

#[tokio::test]
async fn an_unknown_tool_is_a_model_visible_error() {
    let registry = registry();
    let response = registry
        .execute("no_such_tool", &json!({}), &ToolContext::default())
        .await;
    assert!(!response.success);
    assert!(response.content.contains("Unknown tool"));
    assert!(response.content.contains("think"));
}

struct BigTool {
    spec: strix_tools::ToolSpec,
}

#[async_trait::async_trait]
impl strix_tools::Tool for BigTool {
    fn spec(&self) -> &strix_tools::ToolSpec {
        &self.spec
    }

    async fn invoke(&self, _args: &Value, _context: &ToolContext) -> strix_tools::ToolResponse {
        strix_tools::ToolResponse::success("x".repeat(2_000))
    }
}

#[tokio::test]
async fn a_large_result_is_bounded_before_it_enters_history() {
    let mut registry = registry().with_limits(strix_tools::OutputLimits {
        max_lines: 2,
        max_bytes: 200,
    });
    registry.register(std::sync::Arc::new(BigTool {
        spec: strix_tools::ToolSpec::new("big", "test", json!({"type": "object"})),
    }));
    let response = registry
        .execute("big", &json!({}), &ToolContext::default())
        .await;
    assert!(response.content.contains("truncated"));
    assert!(response.content.len() < 2_000);
}
