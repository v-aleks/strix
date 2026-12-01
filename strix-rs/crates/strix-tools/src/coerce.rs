//! Argument coercion, ported from `strix.agents.factory`.
//!
//! Local models routinely send an array/object as a JSON string (or a string
//! where an array is expected), and send the literal string `"null"` for an
//! omitted optional filter. The coercion layer fixes the shape before the tool
//! sees it, so a tool does not have to defend against every model quirk.

use std::collections::HashSet;

use serde_json::{Map, Value};

/// Strings a model uses in place of "no value".
const NULLISH_STRINGS: [&str; 4] = ["null", "none", "nil", "undefined"];

/// Tools whose optional filters accept a nullish string.
const QUERY_TOOL_PREFIXES: [&str; 4] = ["list_", "search_", "view_", "get_"];

/// Whether a value is a string that stands in for "no value".
#[must_use]
pub fn is_nullish(value: &Value) -> bool {
    value.as_str().is_some_and(|text| {
        let normalized = text.trim().to_ascii_lowercase();
        NULLISH_STRINGS.contains(&normalized.as_str())
    })
}

/// Whether a tool name belongs to the query family.
#[must_use]
pub fn is_query_tool(name: &str) -> bool {
    QUERY_TOOL_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// The non-null JSON types declared by a schema fragment.
fn schema_types(spec: &Value) -> HashSet<String> {
    let mut types = HashSet::new();
    if let Some(raw) = spec.get("type") {
        match raw {
            Value::String(name) => {
                types.insert(name.clone());
            }
            Value::Array(names) => {
                for name in names {
                    if let Some(name) = name.as_str() {
                        types.insert(name.to_owned());
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(variants) = spec.get("anyOf").and_then(Value::as_array) {
        for variant in variants {
            types.extend(schema_types(variant));
        }
    }
    types.remove("null");
    types
}

/// Whether a schema fragment permits `null`.
#[must_use]
pub fn allows_null(spec: &Value) -> bool {
    match spec.get("type") {
        Some(Value::String(name)) if name == "null" => return true,
        Some(Value::Array(names)) if names.iter().any(|name| name == "null") => return true,
        _ => {}
    }
    spec.get("anyOf")
        .and_then(Value::as_array)
        .is_some_and(|variants| variants.iter().any(allows_null))
}

/// Whether an argument may be omitted (`None`).
fn is_nullable(key: &str, spec: &Value, schema: &Value) -> bool {
    if allows_null(spec) {
        return true;
    }
    schema
        .get("required")
        .and_then(Value::as_array)
        .is_some_and(|required| !required.iter().any(|name| name.as_str() == Some(key)))
}

/// Decode a structured value that arrived as a JSON string.
fn decode_structured(value: &str, types: &HashSet<String>) -> Value {
    let stripped = value.trim();
    if stripped.is_empty() {
        return if types.contains("array") {
            Value::Array(Vec::new())
        } else {
            Value::Object(Map::new())
        };
    }
    let Ok(decoded) = serde_json::from_str::<Value>(stripped) else {
        return Value::String(value.to_owned());
    };
    let wanted_array = types.contains("array");
    let matches = if wanted_array {
        decoded.is_array()
    } else {
        decoded.is_object()
    };
    if matches {
        decoded
    } else {
        Value::String(value.to_owned())
    }
}

/// Coerce one argument value against its schema fragment.
#[must_use]
pub fn coerce_argument(value: &Value, spec: &Value, nullable: bool) -> Value {
    if value.is_null() {
        return Value::Null;
    }
    if nullable && is_nullish(value) {
        return Value::Null;
    }
    let types = schema_types(spec);
    if types.is_empty() {
        return value.clone();
    }
    let structured = types.contains("array") || types.contains("object");
    if (value.is_array() || value.is_object()) && types.contains("string") && !structured {
        return Value::String(serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned()));
    }
    if let Some(text) = value.as_str() {
        if structured && !types.contains("string") {
            return decode_structured(text, &types);
        }
    }
    value.clone()
}

/// Coerce every declared argument of a raw JSON object string.
///
/// A string that is empty, unparseable or not an object is returned verbatim:
/// the caller turns it into a model-visible error instead of guessing.
#[must_use]
pub fn coerce_arguments(raw: &str, schema: &Value, nullish: bool) -> String {
    let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
        return raw.to_owned();
    };
    if properties.is_empty() {
        return raw.to_owned();
    }
    let Ok(Value::Object(payload)) = serde_json::from_str::<Value>(raw) else {
        return raw.to_owned();
    };

    let mut payload = payload;
    let mut changed = false;
    for (key, value) in payload.clone() {
        let Some(spec) = properties.get(&key) else {
            continue;
        };
        let coerced = coerce_argument(&value, spec, nullish && is_nullable(&key, spec, schema));
        if coerced != value {
            payload.insert(key, coerced);
            changed = true;
        }
    }

    if changed {
        serde_json::to_string(&Value::Object(payload)).unwrap_or_else(|_| raw.to_owned())
    } else {
        raw.to_owned()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use serde_json::json;

    use super::*;

    fn schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "text": {"type": "string"},
                "items": {"type": "array", "items": {"type": "string"}},
                "filters": {"type": "object"},
                "status": {"anyOf": [{"type": "string"}, {"type": "null"}]},
                "multi": {"type": ["string", "null"]}
            },
            "required": ["text", "items"]
        })
    }

    #[test]
    fn an_object_sent_where_a_string_is_expected_is_json_encoded() {
        let coerced = coerce_arguments(r#"{"text":{"a":1},"items":[]}"#, &schema(), false);
        let parsed: Value = serde_json::from_str(&coerced).expect("valid json");
        assert_eq!(parsed["text"], "{\"a\":1}");
    }

    #[test]
    fn a_json_string_sent_where_an_array_is_expected_is_decoded() {
        let coerced = coerce_arguments(r#"{"text":"hi","items":"[1,2]"}"#, &schema(), false);
        let parsed: Value = serde_json::from_str(&coerced).expect("valid json");
        assert_eq!(parsed["items"], json!([1, 2]));
    }

    #[test]
    fn an_empty_string_for_an_array_becomes_an_empty_array() {
        let coerced = coerce_arguments(r#"{"text":"hi","items":""}"#, &schema(), false);
        let parsed: Value = serde_json::from_str(&coerced).expect("valid json");
        assert_eq!(parsed["items"], json!([]));
    }

    #[test]
    fn a_nullish_optional_filter_becomes_null_for_query_tools() {
        assert!(is_query_tool("list_todos"));
        assert!(!is_query_tool("think"));
        let coerced = coerce_arguments(
            r#"{"text":"hi","items":[],"status":"null"}"#,
            &schema(),
            true,
        );
        let parsed: Value = serde_json::from_str(&coerced).expect("valid json");
        assert_eq!(parsed["status"], Value::Null);
    }

    #[test]
    fn a_nullish_required_value_is_left_alone() {
        // `text` is required, so a literal "null" is real content.
        let coerced = coerce_arguments(r#"{"text":"null","items":[]}"#, &schema(), true);
        let parsed: Value = serde_json::from_str(&coerced).expect("valid json");
        assert_eq!(parsed["text"], "null");
    }

    #[test]
    fn malformed_json_is_returned_verbatim() {
        let raw = r#"{"text":"#;
        assert_eq!(coerce_arguments(raw, &schema(), false), raw);
    }

    #[test]
    fn nullability_is_read_from_anyof_and_type_arrays() {
        let schema = schema();
        let properties = schema["properties"].as_object().expect("properties");
        assert!(allows_null(&properties["status"]));
        assert!(allows_null(&properties["multi"]));
        assert!(!allows_null(&properties["text"]));
    }

    #[test]
    fn a_nullish_optional_value_is_null_regardless_of_case() {
        assert!(is_nullish(&json!("NULL")));
        assert!(is_nullish(&json!(" none ")));
        assert!(!is_nullish(&json!("nothing")));
        assert!(!is_nullish(&json!(null)));
    }
}
