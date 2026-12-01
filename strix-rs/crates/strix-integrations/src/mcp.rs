//! MCP client and the five generic dispatch tools.
//!
//! Servers are configured with `STRIX_MCP_SERVERS` (a JSON array) or
//! `STRIX_MCP_CONFIG` (a path to the same array). Each entry is
//! `{"name","command","args","env","description"}`. Connections are lazy: the
//! first catalog request starts the process and performs the MCP handshake.

use std::collections::BTreeMap;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};
use strix_tools::fixture::fixture_spec;
use strix_tools::{Tool, ToolContext, ToolRegistry, ToolResponse, ToolSpec};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;
use tokio::time::timeout;

const PROTOCOL_VERSION: &str = "2024-11-05";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_LINE_BYTES: usize = 4_000_000;

/// One MCP server definition.
#[derive(Debug, Clone, Deserialize)]
pub struct McpServerConfig {
    /// Connection id used by the dispatch tools.
    pub name: String,
    /// Executable to start.
    pub command: String,
    /// Command arguments.
    #[serde(default)]
    pub args: Vec<String>,
    /// Extra environment variables.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Human-readable description.
    #[serde(default)]
    pub description: String,
}

/// The full MCP configuration.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct McpConfig {
    /// Configured servers.
    #[serde(default)]
    pub servers: Vec<McpServerConfig>,
}

impl McpConfig {
    /// Load from `STRIX_MCP_SERVERS` or `STRIX_MCP_CONFIG`.
    #[must_use]
    pub fn from_env() -> Self {
        if let Ok(raw) = std::env::var("STRIX_MCP_SERVERS") {
            if let Ok(servers) = serde_json::from_str::<Vec<McpServerConfig>>(&raw) {
                return Self { servers };
            }
        }
        if let Ok(path) = std::env::var("STRIX_MCP_CONFIG") {
            if let Ok(raw) = std::fs::read_to_string(path) {
                if let Ok(servers) = serde_json::from_str::<Vec<McpServerConfig>>(&raw) {
                    return Self { servers };
                }
            }
        }
        Self::default()
    }

    /// True when no server is configured.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.servers.is_empty()
    }
}

#[derive(Debug, Clone)]
struct McpToolInfo {
    name: String,
    description: String,
    schema: Value,
}

#[derive(Default)]
struct ServerState {
    session: Option<Session>,
    tools: Option<Vec<McpToolInfo>>,
}

struct Session {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl Session {
    async fn start(config: &McpServerConfig) -> Result<Self, String> {
        let mut command = Command::new(&config.command);
        command
            .args(&config.args)
            .envs(&config.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = command
            .spawn()
            .map_err(|error| format!("cannot start MCP server `{}`: {error}", config.name))?;
        let stdin = child.stdin.take().ok_or("MCP stdin unavailable")?;
        let stdout = child.stdout.take().ok_or("MCP stdout unavailable")?;
        let mut session = Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 1,
        };
        session.initialize().await?;
        Ok(session)
    }

    async fn initialize(&mut self) -> Result<(), String> {
        let result = self
            .request(
                "initialize",
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": {"name": "strix", "version": env!("CARGO_PKG_VERSION")}
                }),
            )
            .await?;
        if result.get("protocolVersion").is_none() {
            return Err("MCP server did not return a protocol version".to_owned());
        }
        self.notify("notifications/initialized", json!({})).await?;
        Ok(())
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        let message = json!({"jsonrpc": "2.0", "method": method, "params": params});
        let mut line = message.to_string();
        line.push('\n');
        self.stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|error| format!("MCP write failed: {error}"))?;
        self.stdin
            .flush()
            .await
            .map_err(|error| format!("MCP flush failed: {error}"))
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let mut line = message.to_string();
        line.push('\n');
        self.stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|error| format!("MCP write failed: {error}"))?;
        self.stdin
            .flush()
            .await
            .map_err(|error| format!("MCP flush failed: {error}"))?;

        loop {
            let mut response = String::new();
            let read = timeout(REQUEST_TIMEOUT, self.stdout.read_line(&mut response))
                .await
                .map_err(|_| format!("MCP request `{method}` timed out"))?
                .map_err(|error| format!("MCP read failed: {error}"))?;
            if read == 0 {
                return Err(format!("MCP server closed during `{method}`"));
            }
            if response.len() > MAX_LINE_BYTES {
                return Err("MCP response is too large".to_owned());
            }
            let Ok(value) = serde_json::from_str::<Value>(&response) else {
                continue;
            };
            if value.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = value.get("error") {
                return Err(format!("MCP error: {error}"));
            }
            return Ok(value.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    async fn list_tools(&mut self) -> Result<Vec<McpToolInfo>, String> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let params = cursor
                .as_ref()
                .map_or_else(|| json!({}), |cursor| json!({"cursor": cursor}));
            let result = self.request("tools/list", params).await?;
            for tool in result
                .get("tools")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let Some(name) = tool.get("name").and_then(Value::as_str) else {
                    continue;
                };
                tools.push(McpToolInfo {
                    name: name.to_owned(),
                    description: tool
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    schema: tool
                        .get("inputSchema")
                        .cloned()
                        .unwrap_or_else(|| json!({"type": "object"})),
                });
            }
            cursor = result
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        Ok(tools)
    }

    async fn call_tool(&mut self, name: &str, arguments: Value) -> Result<Value, String> {
        self.request("tools/call", json!({"name": name, "arguments": arguments}))
            .await
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

/// Shared MCP manager; one lazy session per configured server.
#[derive(Clone)]
pub struct McpManager {
    config: Arc<McpConfig>,
    servers: Arc<Mutex<BTreeMap<String, Arc<Mutex<ServerState>>>>>,
}

impl McpManager {
    /// Build a manager from a parsed config.
    #[must_use]
    pub fn new(config: McpConfig) -> Self {
        Self {
            config: Arc::new(config),
            servers: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    /// Build from the environment.
    #[must_use]
    pub fn from_env() -> Self {
        Self::new(McpConfig::from_env())
    }

    /// The configured connections.
    #[must_use]
    pub fn config(&self) -> &McpConfig {
        &self.config
    }

    async fn server(&self, name: &str) -> Result<Arc<Mutex<ServerState>>, String> {
        let mut servers = self.servers.lock().await;
        if let Some(server) = servers.get(name) {
            return Ok(Arc::clone(server));
        }
        let config = self
            .config
            .servers
            .iter()
            .find(|server| server.name == name)
            .ok_or_else(|| format!("unknown MCP connection `{name}`"))?;
        let server = Arc::new(Mutex::new(ServerState::default()));
        servers.insert(name.to_owned(), Arc::clone(&server));
        let _ = config;
        Ok(server)
    }

    async fn catalog(&self, name: &str) -> Result<Vec<McpToolInfo>, String> {
        let state = self.server(name).await?;
        let mut state = state.lock().await;
        if let Some(tools) = state.tools.as_ref() {
            return Ok(tools.clone());
        }
        let config = self
            .config
            .servers
            .iter()
            .find(|server| server.name == name)
            .ok_or_else(|| format!("unknown MCP connection `{name}`"))?;
        if state.session.is_none() {
            state.session = Some(Session::start(config).await?);
        }
        let tools = state
            .session
            .as_mut()
            .ok_or("MCP session unavailable")?
            .list_tools()
            .await?;
        state.tools = Some(tools.clone());
        Ok(tools)
    }

    async fn list(&self) -> Vec<Value> {
        let mut entries = Vec::new();
        for config in &self.config.servers {
            let (tool_count, dead) = match self.catalog(&config.name).await {
                Ok(tools) => (json!(tools.len()), false),
                Err(_) => (Value::Null, true),
            };
            entries.push(json!({
                "id": config.name,
                "name": config.name,
                "description": config.description,
                "tool_count": tool_count,
                "dead": dead,
            }));
        }
        entries
    }

    async fn search(&self, name: &str, query: &str, limit: usize) -> Result<Vec<Value>, String> {
        let tools = self.catalog(name).await?;
        let words: Vec<String> = query
            .to_lowercase()
            .split(|character: char| !character.is_alphanumeric())
            .filter(|word| word.len() > 1)
            .map(str::to_owned)
            .collect();
        let mut ranked: Vec<(usize, &McpToolInfo)> = tools
            .iter()
            .map(|tool| {
                let haystack = format!("{} {}", tool.name, tool.description).to_lowercase();
                let score = words.iter().filter(|word| haystack.contains(*word)).count();
                (score, tool)
            })
            .collect();
        ranked.sort_by(|left, right| {
            right
                .0
                .cmp(&left.0)
                .then_with(|| left.1.name.cmp(&right.1.name))
        });
        Ok(ranked
            .into_iter()
            .filter(|(score, _)| *score > 0 || words.is_empty())
            .take(limit.clamp(1, 20))
            .map(|(_, tool)| {
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "active": true,
                })
            })
            .collect())
    }

    async fn schema(&self, name: &str, tool: &str) -> Result<Value, String> {
        let tools = self.catalog(name).await?;
        tools
            .iter()
            .find(|candidate| candidate.name == tool)
            .map(|candidate| {
                json!({
                    "name": candidate.name,
                    "description": candidate.description,
                    "input_schema": candidate.schema,
                })
            })
            .ok_or_else(|| format!("tool `{tool}` not found on `{name}`"))
    }

    async fn describe(&self, name: &str) -> Result<Value, String> {
        let tools = self.catalog(name).await?;
        Ok(json!({
            "connection": name,
            "tools": tools.iter().map(|tool| json!({
                "name": tool.name,
                "description": tool.description,
                "input_schema": tool.schema,
            })).collect::<Vec<_>>(),
        }))
    }

    async fn call(&self, name: &str, tool: &str, arguments: Value) -> Result<Value, String> {
        let state = self.server(name).await?;
        let mut state = state.lock().await;
        if state.session.is_none() {
            let config = self
                .config
                .servers
                .iter()
                .find(|server| server.name == name)
                .ok_or_else(|| format!("unknown MCP connection `{name}`"))?;
            state.session = Some(Session::start(config).await?);
        }
        let result = state
            .session
            .as_mut()
            .ok_or("MCP session unavailable")?
            .call_tool(tool, arguments)
            .await?;
        let is_error = result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut texts = Vec::new();
        if let Some(content) = result.get("content").and_then(Value::as_array) {
            for item in content {
                if let Some(text) = item.get("text").and_then(Value::as_str) {
                    texts.push(text.to_owned());
                }
            }
        }
        let output = if texts.is_empty() {
            result.to_string()
        } else {
            texts.join("\n")
        };
        Ok(json!({"success": !is_error, "output": output, "is_error": is_error}))
    }

    /// Add the five MCP dispatch tools to a registry.
    pub fn register_into(&self, registry: &mut ToolRegistry) {
        for name in [
            "list_mcps",
            "search_mcp_tools",
            "get_mcp_tool_schema",
            "describe_mcp",
            "call_mcp",
        ] {
            if let Some(spec) = fixture_spec(name) {
                registry.register(std::sync::Arc::new(McpDispatchTool {
                    spec,
                    kind: McpToolKind::from_name(name),
                    manager: self.clone(),
                }));
            }
        }
    }

    /// The MCP tools as a registry.
    #[must_use]
    pub fn registry(&self) -> ToolRegistry {
        let mut registry = ToolRegistry::core();
        self.register_into(&mut registry);
        registry
    }
}

#[derive(Debug, Clone, Copy)]
enum McpToolKind {
    List,
    Search,
    Schema,
    Describe,
    Call,
}

impl McpToolKind {
    fn from_name(name: &str) -> Self {
        match name {
            "list_mcps" => Self::List,
            "search_mcp_tools" => Self::Search,
            "get_mcp_tool_schema" => Self::Schema,
            "describe_mcp" => Self::Describe,
            _ => Self::Call,
        }
    }
}

struct McpDispatchTool {
    spec: ToolSpec,
    kind: McpToolKind,
    manager: McpManager,
}

#[async_trait]
impl Tool for McpDispatchTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn invoke(&self, args: &Value, _context: &ToolContext) -> ToolResponse {
        let result = match self.kind {
            McpToolKind::List => Ok(json!({
                "success": true,
                "connections": self.manager.list().await,
            })),
            McpToolKind::Search => {
                let connection = required(args, "connection");
                let query = required(args, "query");
                let limit = usize::try_from(args.get("limit").and_then(Value::as_u64).unwrap_or(8))
                    .unwrap_or(20);
                match (connection, query) {
                    (Ok(connection), Ok(query)) => self
                        .manager
                        .search(&connection, &query, limit)
                        .await
                        .map(|tools| json!({"success": true, "tools": tools})),
                    (Err(error), _) | (_, Err(error)) => Err(error),
                }
            }
            McpToolKind::Schema => match (required(args, "connection"), required(args, "tool")) {
                (Ok(connection), Ok(tool)) => self
                    .manager
                    .schema(&connection, &tool)
                    .await
                    .map(|schema| json!({"success": true, "tool": schema})),
                (Err(error), _) | (_, Err(error)) => Err(error),
            },
            McpToolKind::Describe => match required(args, "connection") {
                Ok(connection) => self
                    .manager
                    .describe(&connection)
                    .await
                    .map(|catalog| json!({"success": true, "catalog": catalog})),
                Err(error) => Err(error),
            },
            McpToolKind::Call => {
                let connection = required(args, "connection");
                let tool = required(args, "tool");
                let arguments = args
                    .get("arguments")
                    .filter(|value| !value.is_null())
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                match (connection, tool) {
                    (Ok(connection), Ok(tool)) => {
                        self.manager.call(&connection, &tool, arguments).await
                    }
                    (Err(error), _) | (_, Err(error)) => Err(error),
                }
            }
        };
        match result {
            Ok(value) => ToolResponse::success(value.to_string()),
            Err(error) => {
                ToolResponse::error(json!({"success": false, "error": error}).to_string())
            }
        }
    }
}

fn required(args: &Value, key: &str) -> Result<String, String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| format!("{key} is required"))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn an_empty_environment_has_no_connections() {
        let config = McpConfig::default();
        assert!(config.is_empty());
        assert_eq!(McpManager::new(config).config().servers.len(), 0);
    }

    #[test]
    fn a_server_entry_parses_its_command_and_environment() {
        let config: McpConfig = serde_json::from_str(
            r#"{"servers":[{"name":"fs","command":"npx","args":["-y","server"],"env":{"A":"1"},"description":"files"}]}"#,
        )
        .expect("config");
        assert_eq!(config.servers[0].name, "fs");
        assert_eq!(config.servers[0].args[1], "server");
        assert_eq!(config.servers[0].env["A"], "1");
    }
}
