//! Tool schemas taken from the Python golden fixture.
//!
//! The fixture is the contract for the 43 base tools; embedding it means a
//! schema cannot silently drift from Python. The subset implemented here uses
//! the exact `description` and `parameters` objects the Python engine exports.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::spec::ToolSpec;

/// The golden schema export from the Python engine.
pub const GOLDEN_SCHEMAS: &str =
    include_str!("../../strix-contracts/tests/fixtures/golden/tool-schemas.json");

/// Tools implemented in the Rust port so far (everything except `think`, which
/// is hand-written for historical reasons).
pub const STATEFUL_TOOL_NAMES: &[&str] = &[
    "load_skill",
    "create_todo",
    "list_todos",
    "update_todo",
    "mark_todo_done",
    "mark_todo_pending",
    "delete_todo",
    "create_note",
    "list_notes",
    "get_note",
    "update_note",
    "delete_note",
    "record_coverage",
    "update_coverage",
    "list_coverage",
    "get_threat_model",
    "save_threat_model",
    "amend_threat_model",
];

/// Parse the embedded fixture into tool specs.
///
/// A malformed embedded asset is a programming error; the registry falls back
/// to the hand-written tools rather than panicking.
#[must_use]
pub fn fixture_specs() -> BTreeMap<String, ToolSpec> {
    let mut specs = BTreeMap::new();
    let Ok(value) = serde_json::from_str::<Value>(GOLDEN_SCHEMAS) else {
        return specs;
    };
    let Some(tools) = value.get("tools").and_then(Value::as_array) else {
        return specs;
    };
    for tool in tools {
        let Some(name) = tool.get("name").and_then(Value::as_str) else {
            continue;
        };
        if !STATEFUL_TOOL_NAMES.contains(&name) {
            continue;
        }
        let description = tool
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let parameters = tool
            .get("parameters")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({"type": "object"}));
        specs.insert(
            name.to_owned(),
            ToolSpec::new(name, description, parameters),
        );
    }
    specs
}

/// Look up one tool schema from the fixture by name.
#[must_use]
pub fn fixture_spec(name: &str) -> Option<ToolSpec> {
    let value = serde_json::from_str::<Value>(GOLDEN_SCHEMAS).ok()?;
    let tools = value.get("tools")?.as_array()?;
    let tool = tools
        .iter()
        .find(|tool| tool.get("name").and_then(Value::as_str) == Some(name))?;
    Some(ToolSpec::new(
        name,
        tool.get("description")
            .and_then(Value::as_str)
            .unwrap_or_default(),
        tool.get("parameters")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({"type": "object"})),
    ))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn every_stateful_tool_has_a_golden_schema() {
        let specs = fixture_specs();
        for name in STATEFUL_TOOL_NAMES {
            assert!(specs.contains_key(*name), "missing schema for {name}");
        }
        assert_eq!(specs.len(), STATEFUL_TOOL_NAMES.len());
    }

    #[test]
    fn the_exported_schemas_are_the_fixture_objects() {
        let specs = fixture_specs();
        let todo = &specs["create_todo"];
        assert_eq!(todo.name, "create_todo");
        assert!(todo.description.contains("Create one or many todos"));
        assert_eq!(todo.required(), vec!["todos"]);
    }
}
