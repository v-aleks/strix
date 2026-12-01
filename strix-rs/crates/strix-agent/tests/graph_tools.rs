#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(
    clippy::missing_panics_doc,
    clippy::missing_errors_doc,
    clippy::needless_pass_by_value
)]

use async_trait::async_trait;
use serde_json::{json, Value};
use strix_agent::graph::{ChildOutcome, ChildRunner, ChildSpec, GraphTools};
use strix_tools::{ToolContext, ToolRegistry};

struct MockRunner;

#[async_trait]
impl ChildRunner for MockRunner {
    async fn run_child(&self, spec: ChildSpec) -> Result<ChildOutcome, String> {
        Ok(ChildOutcome {
            success: true,
            summary: format!("{} finished {}", spec.name, spec.id),
            findings: vec!["a finding".to_owned()],
            open_items: Vec::new(),
            recommendations: vec!["follow up".to_owned()],
        })
    }
}

fn tools() -> (
    GraphTools,
    ToolRegistry,
    ToolContext,
    tokio::runtime::Runtime,
) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let graph = GraphTools::new("Root Agent");
    graph.set_runner(std::sync::Arc::new(MockRunner));
    let mut registry = ToolRegistry::core();
    graph.register_into(&mut registry);
    let context = ToolContext {
        agent_id: Some(graph.root_id()),
        agent_depth: 0,
        ..ToolContext::default()
    };
    (graph, registry, context, runtime)
}

fn invoke(
    runtime: &tokio::runtime::Runtime,
    registry: &ToolRegistry,
    context: &ToolContext,
    name: &str,
    args: Value,
) -> Value {
    runtime
        .block_on(registry.execute(name, &args, context))
        .content
        .parse()
        .expect("json")
}

#[test]
fn every_graph_tool_schema_matches_the_fixture() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../strix-contracts/tests/fixtures/golden/tool-schemas.json");
    let fixture: Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("fixture")).expect("json");
    let (_, registry, _, _) = tools();
    let schemas = registry.schemas();
    let mut checked = 0;
    for tool in fixture["tools"].as_array().expect("tools") {
        let name = tool["name"].as_str().unwrap_or_default();
        if ![
            "view_agent_graph",
            "send_message_to_agent",
            "wait_for_agents",
            "create_agent",
            "stop_agent",
        ]
        .contains(&name)
        {
            continue;
        }
        let actual = schemas
            .iter()
            .find(|candidate| candidate["function"]["name"] == name)
            .expect("registered schema");
        assert_eq!(
            actual["function"]["description"], tool["description"],
            "{name}"
        );
        assert_eq!(
            actual["function"]["parameters"], tool["parameters"],
            "{name}"
        );
        checked += 1;
    }
    assert_eq!(checked, 5);
}

#[test]
fn a_child_is_created_and_the_graph_is_rendered() {
    let (_graph, registry, context, runtime) = tools();
    let created = invoke(
        &runtime,
        &registry,
        &context,
        "create_agent",
        json!({"name": "Recon", "task": "map the target", "skills": ["xss"], "inherit_context": true}),
    );
    assert_eq!(created["success"], true, "{created}");
    assert_eq!(created["status"], "completed");
    let id = created["agent_id"].as_str().expect("id");
    assert!(created["completion_report"]
        .as_str()
        .expect("report")
        .contains("Recon"));

    let viewed = invoke(&runtime, &registry, &context, "view_agent_graph", json!({}));
    assert_eq!(viewed["success"], true);
    let structure = viewed["graph_structure"].as_str().expect("structure");
    assert!(structure.contains("Recon"));
    assert!(structure.contains("← you"));
    assert!(structure.contains(id));
}

#[test]
fn a_message_can_be_queued_and_read() {
    let (graph, registry, context, runtime) = tools();
    let created = invoke(
        &runtime,
        &registry,
        &context,
        "create_agent",
        json!({"name": "Recon", "task": "map", "skills": null, "inherit_context": true}),
    );
    let id = created["agent_id"].as_str().expect("id");
    let sent = invoke(
        &runtime,
        &registry,
        &context,
        "send_message_to_agent",
        json!({"target_agent_id": id, "message": "check /login", "message_type": "instruction", "priority": "high"}),
    );
    assert_eq!(sent["success"], true);
    {
        let graph_handle = graph.graph();
        let mut graph = graph_handle.lock().expect("graph");
        let inbox = graph.take_inbox(id);
        assert_eq!(inbox.len(), 1);
        assert_eq!(inbox[0].content, "check /login");
    }
}

#[test]
fn a_parent_can_stop_a_child_tree() {
    let (_graph, registry, context, runtime) = tools();
    let parent = invoke(
        &runtime,
        &registry,
        &context,
        "create_agent",
        json!({"name": "Parent", "task": "work", "skills": null, "inherit_context": true}),
    );
    let parent_id = parent["agent_id"].as_str().expect("id");
    let stopped = invoke(
        &runtime,
        &registry,
        &context,
        "stop_agent",
        json!({"target_agent_id": parent_id, "cascade": true, "reason": "test"}),
    );
    assert_eq!(stopped["success"], true);
    assert_eq!(stopped["stopped"].as_array().expect("stopped").len(), 1);
}
