//! Caido proxy control inside the sandbox.
//!
//! The container exports `http_proxy`/`https_proxy`/`ALL_PROXY` pointing at
//! Caido on `127.0.0.1:48080`. This module only checks whether the proxy
//! answers and, when a command is configured, starts it in the background. The
//! exact CLI differs between images, so the start command is configuration
//! (`STRIX_CAIDO_COMMAND`), never guessed.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::{CommandRunner, SandboxError};

/// The default Caido port.
pub const DEFAULT_CAIDO_PORT: u16 = 48_080;

/// Whether the proxy is reachable inside the sandbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaidoStatus {
    /// Whether the proxy answered.
    pub reachable: bool,
    /// The probe result or error, for `doctor` and logs.
    pub detail: String,
}

/// Probe the proxy.
///
/// Any HTTP status counts as reachable: Caido answers `401`/`404` before a
/// project is configured, and that still means the process is up.
pub async fn status(runner: &dyn CommandRunner, port: u16) -> CaidoStatus {
    let command =
        format!("curl -s -o /dev/null -w '%{{http_code}}' --max-time 5 http://127.0.0.1:{port}/");
    match runner.run(&command, Duration::from_secs(10), None).await {
        Ok(result) if result.success() => {
            let code = result.stdout.trim();
            if code.is_empty() || code == "000" {
                CaidoStatus {
                    reachable: false,
                    detail: format!("no HTTP answer on 127.0.0.1:{port}"),
                }
            } else {
                CaidoStatus {
                    reachable: true,
                    detail: format!("HTTP {code} on 127.0.0.1:{port}"),
                }
            }
        }
        Ok(result) => CaidoStatus {
            reachable: false,
            detail: result.stderr.trim().to_owned(),
        },
        Err(error) => CaidoStatus {
            reachable: false,
            detail: error.to_string(),
        },
    }
}

/// Start Caido and wait until it answers.
///
/// # Errors
///
/// Returns [`SandboxError::Startup`] when the command fails or the proxy does
/// not become reachable within `timeout`.
pub async fn start(
    runner: &dyn CommandRunner,
    port: u16,
    command: &str,
    timeout: Duration,
) -> Result<CaidoStatus, SandboxError> {
    let launcher = format!("nohup {command} >/tmp/caido.log 2>&1 &");
    let started = runner.run(&launcher, Duration::from_secs(10), None).await?;
    if !started.success() {
        return Err(SandboxError::Startup(format!(
            "Caido did not start: {}",
            started.stderr.trim()
        )));
    }

    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let current = status(runner, port).await;
        if current.reachable {
            return Ok(current);
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(SandboxError::Startup(format!(
                "Caido did not answer on 127.0.0.1:{port} within {timeout:?}: {}",
                current.detail
            )));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use std::sync::Arc;

    use async_trait::async_trait;

    use super::*;
    use crate::ExecResult;

    struct Runner(std::sync::Mutex<Vec<String>>, ExecResult);

    #[async_trait]
    impl CommandRunner for Runner {
        async fn run(
            &self,
            command: &str,
            _timeout: Duration,
            _cwd: Option<&str>,
        ) -> Result<ExecResult, SandboxError> {
            if let Ok(mut guard) = self.0.lock() {
                guard.push(command.to_owned());
            }
            Ok(self.1.clone())
        }
    }

    #[tokio::test]
    async fn an_http_answer_is_reachable() {
        let runner = Runner(
            std::sync::Mutex::new(Vec::new()),
            ExecResult {
                exit_code: 0,
                stdout: "401".to_owned(),
                stderr: String::new(),
            },
        );
        let status = status(&runner, DEFAULT_CAIDO_PORT).await;
        assert!(status.reachable);
        assert!(status.detail.contains("401"));
    }

    #[tokio::test]
    async fn no_http_answer_is_not_reachable() {
        let runner = Runner(
            std::sync::Mutex::new(Vec::new()),
            ExecResult {
                exit_code: 0,
                stdout: "000".to_owned(),
                stderr: String::new(),
            },
        );
        assert!(!status(&runner, DEFAULT_CAIDO_PORT).await.reachable);
    }

    #[tokio::test]
    async fn start_launches_the_configured_command() {
        let runner = Arc::new(Runner(
            std::sync::Mutex::new(Vec::new()),
            ExecResult {
                exit_code: 0,
                stdout: "200".to_owned(),
                stderr: String::new(),
            },
        ));
        let status = start(
            runner.as_ref(),
            DEFAULT_CAIDO_PORT,
            "caido start",
            Duration::from_secs(1),
        )
        .await
        .expect("Caido starts");
        assert!(status.reachable);
        assert!(runner
            .0
            .lock()
            .expect("commands")
            .iter()
            .any(|command| command.contains("caido start")));
    }
}
