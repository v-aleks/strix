//! `exec_command`: the shell tool the agent uses inside the sandbox.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use strix_tools::{Tool, ToolContext, ToolResponse, ToolSpec};

use crate::{CommandRunner, ExecResult};

/// The default command timeout.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);
/// The largest timeout a model may request.
pub const MAX_TIMEOUT: Duration = Duration::from_secs(600);

/// Run a shell command inside the sandbox container.
pub struct ExecCommandTool {
    runner: Arc<dyn CommandRunner>,
    spec: ToolSpec,
    workspace: String,
    proxy_url: Option<String>,
    default_timeout: Duration,
}

impl ExecCommandTool {
    /// Build the tool around a command runner.
    #[must_use]
    pub fn new(runner: Arc<dyn CommandRunner>) -> Self {
        Self::with_context(runner, "/workspace", None)
    }

    /// Build the tool with the workspace path and proxy shown in the prompt.
    #[must_use]
    pub fn with_context(
        runner: Arc<dyn CommandRunner>,
        workspace: impl Into<String>,
        proxy_url: Option<String>,
    ) -> Self {
        let workspace = workspace.into();
        let proxy_note = proxy_url.as_ref().map_or_else(String::new, |proxy| {
            format!(
                " HTTP(S) traffic is routed through the sandbox proxy at {proxy}; do not disable \
                 it unless a command must bypass the proxy."
            )
        });
        let description = format!(
            "Run a shell command inside the isolated security sandbox. The target workspace is \
             mounted at `{workspace}` and artifacts written there are saved on the host. Use this \
             for reconnaissance, scanners, and file operations.{proxy_note}"
        );
        let spec = ToolSpec::new(
            "exec_command",
            description,
            json!({
                "additionalProperties": false,
                "properties": {
                    "command": {
                        "description": "The shell command to run.",
                        "type": "string"
                    },
                    "timeout": {
                        "description": "Timeout in seconds (1-600, default 120).",
                        "type": "integer"
                    },
                    "cwd": {
                        "description": "Absolute working directory inside the sandbox.",
                        "type": "string"
                    }
                },
                "required": ["command"],
                "type": "object"
            }),
        );
        Self {
            runner,
            spec,
            workspace,
            proxy_url,
            default_timeout: DEFAULT_TIMEOUT,
        }
    }

    /// The workspace path shown in the tool description.
    #[must_use]
    pub fn workspace(&self) -> &str {
        &self.workspace
    }

    /// The proxy URL shown in the tool description.
    #[must_use]
    pub fn proxy_url(&self) -> Option<&str> {
        self.proxy_url.as_deref()
    }
}

#[async_trait::async_trait]
impl Tool for ExecCommandTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn invoke(&self, args: &Value, _context: &ToolContext) -> ToolResponse {
        let Some(command) = args.get("command").and_then(Value::as_str) else {
            return ToolResponse::error("exec_command: `command` is required");
        };
        if command.trim().is_empty() {
            return ToolResponse::error("exec_command: `command` cannot be empty");
        }
        let timeout = args
            .get("timeout")
            .and_then(Value::as_u64)
            .map_or(self.default_timeout, |seconds| {
                Duration::from_secs(seconds.clamp(1, MAX_TIMEOUT.as_secs()))
            });
        let cwd = args.get("cwd").and_then(Value::as_str);
        if let Some(cwd) = cwd {
            if !cwd.starts_with('/') {
                return ToolResponse::error(
                    "exec_command: `cwd` must be an absolute path inside the sandbox",
                );
            }
        }

        match self.runner.run(command, timeout, cwd).await {
            Ok(result) => format_result(&result),
            Err(error) => ToolResponse::error(format!("exec_command failed: {error}")),
        }
    }
}

fn format_result(result: &ExecResult) -> ToolResponse {
    let output = format!(
        "exit_code: {}\nstdout:\n{}\nstderr:\n{}",
        result.exit_code,
        result.stdout.trim_end(),
        result.stderr.trim_end()
    );
    if result.success() {
        ToolResponse::success(output)
    } else {
        ToolResponse::error(output)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use async_trait::async_trait;
    use strix_tools::Tool;

    use super::*;
    use crate::SandboxError;

    struct FakeRunner {
        result: ExecResult,
    }

    #[async_trait]
    impl CommandRunner for FakeRunner {
        async fn run(
            &self,
            _command: &str,
            _timeout: Duration,
            _cwd: Option<&str>,
        ) -> Result<ExecResult, SandboxError> {
            Ok(self.result.clone())
        }
    }

    fn tool(result: ExecResult) -> ExecCommandTool {
        ExecCommandTool::new(Arc::new(FakeRunner { result }))
    }

    #[tokio::test]
    async fn a_successful_command_reports_its_output() {
        let tool = tool(ExecResult {
            exit_code: 0,
            stdout: "hello\n".to_owned(),
            stderr: String::new(),
        });
        let response = tool
            .invoke(&json!({"command": "echo hello"}), &ToolContext::default())
            .await;
        assert!(response.success);
        assert!(response.content.contains("exit_code: 0"));
        assert!(response.content.contains("hello"));
    }

    #[tokio::test]
    async fn a_failing_command_is_a_model_visible_error() {
        let tool = tool(ExecResult {
            exit_code: 2,
            stdout: String::new(),
            stderr: "not found".to_owned(),
        });
        let response = tool
            .invoke(&json!({"command": "missing"}), &ToolContext::default())
            .await;
        assert!(!response.success);
        assert!(response.content.contains("exit_code: 2"));
        assert!(response.content.contains("not found"));
    }

    #[tokio::test]
    async fn the_command_must_be_present_and_absolute_cwd_only() {
        let tool = tool(ExecResult {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
        });
        assert!(
            !tool
                .invoke(&json!({}), &ToolContext::default())
                .await
                .success
        );
        assert!(
            !tool
                .invoke(
                    &json!({"command": "ls", "cwd": "relative"}),
                    &ToolContext::default()
                )
                .await
                .success
        );
    }

    #[test]
    fn the_description_names_the_workspace_and_proxy() {
        let tool = ExecCommandTool::with_context(
            Arc::new(FakeRunner {
                result: ExecResult {
                    exit_code: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                },
            }),
            "/workspace",
            Some("http://127.0.0.1:48080".to_owned()),
        );
        let description = &tool.spec().description;
        assert!(description.contains("/workspace"));
        assert!(description.contains("127.0.0.1:48080"));
        assert_eq!(tool.workspace(), "/workspace");
    }
}
