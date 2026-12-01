#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::missing_panics_doc, clippy::missing_errors_doc)]

use serde_json::{json, Value};
use strix_integrations::mcp::McpServerConfig;
use strix_integrations::{McpConfig, McpManager};
use strix_tools::{ToolContext, ToolRegistry};

fn registry() -> ToolRegistry {
    let config = McpConfig {
        servers: vec![McpServerConfig {
            name: "mock".to_owned(),
            command: env!("CARGO_BIN_EXE_mcp_mock").to_owned(),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            description: "mock provider".to_owned(),
        }],
    };
    let manager = McpManager::new(config);
    let mut registry = ToolRegistry::core();
    manager.register_into(&mut registry);
    registry
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

#[allow(clippy::needless_pass_by_value)]
fn invoke(
    runtime: &tokio::runtime::Runtime,
    registry: &ToolRegistry,
    name: &str,
    args: Value,
) -> Value {
    runtime
        .block_on(registry.execute(name, &args, &ToolContext::default()))
        .content
        .parse()
        .expect("json")
}

#[test]
fn a_mock_connection_is_listed_with_its_tools() {
    let runtime = runtime();
    let registry = registry();
    let listed = invoke(&runtime, &registry, "list_mcps", json!({}));
    assert_eq!(listed["success"], true);
    assert_eq!(listed["connections"][0]["id"], "mock");
    assert_eq!(listed["connections"][0]["tool_count"], 2);
}

#[test]
fn a_tool_can_be_found_schematized_and_called() {
    let runtime = runtime();
    let registry = registry();
    let found = invoke(
        &runtime,
        &registry,
        "search_mcp_tools",
        json!({"connection": "mock", "query": "echo text", "limit": 5}),
    );
    assert_eq!(found["success"], true);
    let names: Vec<&str> = found["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(names.contains(&"echo"));

    let schema = invoke(
        &runtime,
        &registry,
        "get_mcp_tool_schema",
        json!({"connection": "mock", "tool": "echo"}),
    );
    assert_eq!(schema["tool"]["input_schema"]["required"][0], "text");

    let called = invoke(
        &runtime,
        &registry,
        "call_mcp",
        json!({"connection": "mock", "tool": "echo", "arguments": {"text": "hello"}}),
    );
    assert_eq!(called["success"], true, "call: {called}");
    assert_eq!(called["output"], "hello");

    let sum = invoke(
        &runtime,
        &registry,
        "call_mcp",
        json!({"connection": "mock", "tool": "add", "arguments": {"a": 2, "b": 3}}),
    );
    assert_eq!(sum["output"], "5");
}

#[test]
fn an_unknown_connection_is_a_model_visible_error() {
    let runtime = runtime();
    let registry = registry();
    let result = invoke(
        &runtime,
        &registry,
        "call_mcp",
        json!({"connection": "nope", "tool": "echo", "arguments": {}}),
    );
    assert_eq!(result["success"], false);
    assert!(result["error"].as_str().expect("error").contains("unknown"));
}
