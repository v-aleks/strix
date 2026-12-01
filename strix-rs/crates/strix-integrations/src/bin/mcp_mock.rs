//! A tiny MCP stdio server used by the integration tests.

use std::io::{BufRead, Write};

use serde_json::{json, Value};

fn main() {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let id = message.get("id").cloned();
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            continue;
        };
        let result = match method {
            "initialize" => json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "mcp-mock", "version": "0.1.0"}
            }),
            "tools/list" => json!({"tools": [
                {
                    "name": "echo",
                    "description": "Echo text back",
                    "inputSchema": {
                        "type": "object",
                        "properties": {"text": {"type": "string"}},
                        "required": ["text"]
                    }
                },
                {
                    "name": "add",
                    "description": "Add two integers",
                    "inputSchema": {
                        "type": "object",
                        "properties": {"a": {"type": "integer"}, "b": {"type": "integer"}},
                        "required": ["a", "b"]
                    }
                }
            ]}),
            "tools/call" => {
                let params = message.get("params").cloned().unwrap_or_default();
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let arguments = params.get("arguments").cloned().unwrap_or_default();
                match name {
                    "echo" => json!({
                        "content": [{"type": "text", "text": arguments.get("text").and_then(Value::as_str).unwrap_or("")}],
                        "isError": false
                    }),
                    "add" => {
                        let a = arguments.get("a").and_then(Value::as_i64).unwrap_or(0);
                        let b = arguments.get("b").and_then(Value::as_i64).unwrap_or(0);
                        json!({
                            "content": [{"type": "text", "text": (a + b).to_string()}],
                            "isError": false
                        })
                    }
                    _ => json!({
                        "content": [{"type": "text", "text": "unknown tool"}],
                        "isError": true
                    }),
                }
            }
            _ => {
                if let Some(id) = id {
                    let response = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": {"code": -32601, "message": format!("unknown method {method}")}
                    });
                    let _ = writeln!(stdout, "{response}");
                    let _ = stdout.flush();
                }
                continue;
            }
        };
        if let Some(id) = id {
            let response = json!({"jsonrpc": "2.0", "id": id, "result": result});
            let _ = writeln!(stdout, "{response}");
            let _ = stdout.flush();
        }
    }
}
