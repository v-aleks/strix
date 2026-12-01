//! Tool definitions: the JSON shape the model sees.

use serde_json::{json, Map, Value};

/// One tool as the model sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolSpec {
    /// The function name.
    pub name: String,
    /// The description shown to the model.
    pub description: String,
    /// The JSON schema of the arguments.
    pub parameters: Value,
}

impl ToolSpec {
    /// Build a spec.
    #[must_use]
    pub fn new(name: impl Into<String>, description: impl Into<String>, parameters: Value) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            parameters,
        }
    }

    /// The `OpenAI` chat-completions tool object.
    #[must_use]
    pub fn to_openai_tool(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": self.name,
                "description": self.description,
                "parameters": self.parameters,
            }
        })
    }

    /// The declared properties of the argument schema.
    #[must_use]
    pub fn properties(&self) -> Option<&Map<String, Value>> {
        self.parameters.get("properties").and_then(Value::as_object)
    }

    /// The required argument names.
    #[must_use]
    pub fn required(&self) -> Vec<&str> {
        self.parameters
            .get("required")
            .and_then(Value::as_array)
            .map(|names| names.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default()
    }

    /// The schema of one argument, when declared.
    #[must_use]
    pub fn argument_schema(&self, name: &str) -> Option<&Value> {
        self.properties()
            .and_then(|properties| properties.get(name))
    }
}

/// The output limits applied to a tool result before it enters history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputLimits {
    /// Maximum lines kept from the head and tail.
    pub max_lines: usize,
    /// Maximum bytes of the joined preview.
    pub max_bytes: usize,
}

impl Default for OutputLimits {
    fn default() -> Self {
        Self {
            max_lines: 2_000,
            max_bytes: 50 * 1024,
        }
    }
}
