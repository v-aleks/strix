//! Docker sandbox lifecycle, workspace materialization and Caido control.
//!
//! The Python engine shell capabilities live in a Docker container. The Rust
//! port owns the same lifecycle explicitly: one long-lived container running
//! `tail -f /dev/null`, the host workspace bind-mounted at `/workspace`, the
//! proxy exported into the container, and one `exec` call per tool invocation.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bollard::container::{
    Config, CreateContainerOptions, LogOutput, RemoveContainerOptions, StartContainerOptions,
};
use bollard::exec::{CreateExecOptions, StartExecOptions, StartExecResults};
use bollard::image::CreateImageOptions;
use bollard::models::{HostConfig, HostConfigLogConfig};
use bollard::Docker;
use futures_util::StreamExt;

pub mod caido;
pub mod tool;

pub use caido::CaidoStatus;
pub use tool::ExecCommandTool;

/// The default sandbox image.
pub const DEFAULT_SANDBOX_IMAGE: &str = "ghcr.io/usestrix/strix-sandbox:1.4.0";

/// Failures of the sandbox lifecycle.
#[derive(Debug, thiserror::Error)]
pub enum SandboxError {
    /// The Docker daemon could not be reached or answered with an error.
    #[error("docker failure: {0}")]
    Docker(#[from] bollard::errors::Error),
    /// The container did not start or answer within the expected time.
    #[error("sandbox startup failure: {0}")]
    Startup(String),
    /// A command exceeded its time bound.
    #[error("command timed out after {0:?}")]
    Timeout(Duration),
    /// The host workspace could not be created.
    #[error("workspace failure: {0}")]
    Workspace(String),
}

/// Everything needed to create one sandbox container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxConfig {
    /// Container image.
    pub image: String,
    /// Container name.
    pub name: String,
    /// Host directory mounted into the container.
    pub host_workspace: PathBuf,
    /// Mount point inside the container.
    pub container_workspace: String,
    /// Proxy URL exported to the container; `None` disables proxy variables.
    pub proxy_url: Option<String>,
    /// Hostname the container uses to reach the host.
    pub host_gateway: String,
    /// Memory limit in MiB.
    pub memory_limit_mb: u64,
    /// CPU limit in whole cores.
    pub cpu_count: u32,
    /// Process limit.
    pub pids_limit: i64,
    /// Host user id exported to the container, when known.
    pub host_uid: Option<String>,
    /// Host group id exported to the container, when known.
    pub host_gid: Option<String>,
}

impl SandboxConfig {
    /// Build the container configuration for a run.
    ///
    /// Without an explicit `STRIX_HOST_WORKSPACE`, the workspace lives under
    /// `strix_runs/<run-id>/workspace` in the current directory.
    #[must_use]
    pub fn from_settings(settings: &strix_config::Settings, run_id: &str) -> Self {
        let host_workspace = settings.runtime.host_workspace.clone().unwrap_or_else(|| {
            std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join("strix_runs")
                .join(run_id)
                .join("workspace")
        });
        Self {
            image: settings.runtime.image.clone(),
            name: format!("strix-{run_id}"),
            host_workspace,
            container_workspace: settings.runtime.workspace_root.clone(),
            proxy_url: settings
                .runtime
                .proxy_url
                .clone()
                .filter(|url| !url.trim().is_empty()),
            host_gateway: settings.runtime.host_gateway.clone(),
            memory_limit_mb: settings.runtime.memory_limit_mb,
            cpu_count: settings.runtime.cpu_count,
            pids_limit: settings.runtime.pids_limit,
            host_uid: std::env::var("STRIX_HOST_UID").ok(),
            host_gid: std::env::var("STRIX_HOST_GID").ok(),
        }
    }

    /// Override the host workspace directory.
    #[must_use]
    pub fn with_host_workspace(mut self, path: impl Into<PathBuf>) -> Self {
        self.host_workspace = path.into();
        self
    }

    /// The environment exported into the container.
    #[must_use]
    pub fn container_env(&self) -> Vec<String> {
        let mut env = Vec::new();
        if let Some(proxy) = self.proxy_url.as_ref() {
            env.push(format!("http_proxy={proxy}"));
            env.push(format!("https_proxy={proxy}"));
            env.push(format!("ALL_PROXY={proxy}"));
            env.push("NO_PROXY=localhost,127.0.0.1".to_owned());
        }
        env.push(format!("HOST_GATEWAY={}", self.host_gateway));
        if let Some(uid) = self.host_uid.as_ref() {
            env.push(format!("STRIX_HOST_UID={uid}"));
        }
        if let Some(gid) = self.host_gid.as_ref() {
            env.push(format!("STRIX_HOST_GID={gid}"));
        }
        env
    }

    /// The bind mount in Docker's `host:container` form.
    #[must_use]
    pub fn bind_mount(&self) -> String {
        format!(
            "{}:{}",
            self.host_workspace.display(),
            self.container_workspace
        )
    }

    fn host_config(&self) -> HostConfig {
        let memory =
            i64::try_from(self.memory_limit_mb.saturating_mul(1024 * 1024)).unwrap_or(i64::MAX);
        let nano_cpus = i64::from(self.cpu_count.max(1)).saturating_mul(1_000_000_000);
        let mut log_options = HashMap::new();
        log_options.insert("max-size".to_owned(), "10m".to_owned());
        log_options.insert("max-file".to_owned(), "3".to_owned());
        HostConfig {
            binds: Some(vec![self.bind_mount()]),
            cap_add: Some(vec!["NET_ADMIN".to_owned(), "NET_RAW".to_owned()]),
            extra_hosts: Some(vec![format!("{}:host-gateway", self.host_gateway)]),
            log_config: Some(HostConfigLogConfig {
                typ: Some("json-file".to_owned()),
                config: Some(log_options),
            }),
            memory: Some(memory),
            nano_cpus: Some(nano_cpus),
            pids_limit: Some(self.pids_limit),
            ..HostConfig::default()
        }
    }
}

/// One running sandbox container.
pub struct Sandbox {
    docker: Docker,
    name: String,
    config: SandboxConfig,
}

/// The result of one command inside the sandbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecResult {
    /// Process exit code (`-1` when Docker could not report one).
    pub exit_code: i64,
    /// Captured standard output.
    pub stdout: String,
    /// Captured standard error.
    pub stderr: String,
}

impl ExecResult {
    /// Whether the command succeeded.
    #[must_use]
    pub fn success(&self) -> bool {
        self.exit_code == 0
    }
}

/// Anything that can run a command in the sandbox, so tools and tests share one
/// interface.
#[async_trait::async_trait]
pub trait CommandRunner: Send + Sync {
    /// Run `command` inside the container.
    async fn run(
        &self,
        command: &str,
        timeout: Duration,
        cwd: Option<&str>,
    ) -> Result<ExecResult, SandboxError>;
}

impl Sandbox {
    /// Connect to the local Docker daemon.
    ///
    /// # Errors
    ///
    /// Returns [`SandboxError::Docker`] when the socket cannot be reached.
    pub fn connect() -> Result<Docker, SandboxError> {
        Ok(Docker::connect_with_local_defaults()?)
    }

    /// Check whether Docker is reachable and the daemon answers.
    pub async fn is_available() -> bool {
        match Self::connect() {
            Ok(docker) => docker.ping().await.is_ok(),
            Err(_) => false,
        }
    }

    /// Create and start the sandbox container.
    ///
    /// # Errors
    ///
    /// Returns [`SandboxError`] when the image cannot be pulled, the workspace
    /// cannot be created, or the container cannot be started.
    pub async fn start(config: SandboxConfig) -> Result<Self, SandboxError> {
        let docker = Self::connect()?;
        docker.ping().await?;
        std::fs::create_dir_all(&config.host_workspace)
            .map_err(|error| SandboxError::Workspace(error.to_string()))?;
        // Tools with large output spill it here so the model sees a preview and
        // the full result stays readable inside the container.
        let spill = config.host_workspace.join(".tool-output");
        std::fs::create_dir_all(&spill)
            .map_err(|error| SandboxError::Workspace(error.to_string()))?;
        ensure_image(&docker, &config.image).await?;

        let options = CreateContainerOptions {
            name: config.name.clone(),
            platform: None,
        };
        let container = Config {
            image: Some(config.image.clone()),
            cmd: Some(vec![
                "tail".to_owned(),
                "-f".to_owned(),
                "/dev/null".to_owned(),
            ]),
            working_dir: Some(config.container_workspace.clone()),
            env: Some(config.container_env()),
            host_config: Some(config.host_config()),
            tty: Some(false),
            attach_stdout: Some(false),
            attach_stderr: Some(false),
            ..Config::default()
        };
        let created = docker.create_container(Some(options), container).await?;
        if let Err(error) = docker
            .start_container(&created.id, None::<StartContainerOptions<String>>)
            .await
        {
            let _ = docker
                .remove_container(
                    &created.id,
                    Some(RemoveContainerOptions {
                        force: true,
                        ..RemoveContainerOptions::default()
                    }),
                )
                .await;
            return Err(SandboxError::Startup(format!(
                "container did not start: {error}"
            )));
        }
        Ok(Self {
            docker,
            name: created.id,
            config,
        })
    }

    /// The container id.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The host workspace path.
    #[must_use]
    pub fn host_workspace(&self) -> &Path {
        &self.config.host_workspace
    }

    /// The container configuration.
    #[must_use]
    pub fn config(&self) -> &SandboxConfig {
        &self.config
    }

    /// Stop and remove the container.
    ///
    /// Idempotent: a container that is already gone is not an error.
    ///
    /// # Errors
    ///
    /// Returns [`SandboxError::Docker`] for a daemon failure other than a
    /// missing container.
    pub async fn stop(&self) -> Result<(), SandboxError> {
        match self
            .docker
            .remove_container(
                &self.name,
                Some(RemoveContainerOptions {
                    force: true,
                    ..RemoveContainerOptions::default()
                }),
            )
            .await
        {
            Ok(())
            | Err(bollard::errors::Error::DockerResponseServerError {
                status_code: 404, ..
            }) => Ok(()),
            Err(error) => Err(SandboxError::Docker(error)),
        }
    }
}

#[async_trait::async_trait]
impl CommandRunner for Sandbox {
    async fn run(
        &self,
        command: &str,
        timeout: Duration,
        cwd: Option<&str>,
    ) -> Result<ExecResult, SandboxError> {
        let exec = self
            .docker
            .create_exec(
                &self.name,
                CreateExecOptions {
                    cmd: Some(vec!["sh".to_owned(), "-lc".to_owned(), command.to_owned()]),
                    attach_stdout: Some(true),
                    attach_stderr: Some(true),
                    working_dir: cwd.map(str::to_owned),
                    ..CreateExecOptions::default()
                },
            )
            .await?;

        let started = self
            .docker
            .start_exec(&exec.id, None::<StartExecOptions>)
            .await?;
        let StartExecResults::Attached { mut output, .. } = started else {
            return Err(SandboxError::Startup(
                "the exec session detached unexpectedly".to_owned(),
            ));
        };

        let collected = async {
            let mut stdout = String::new();
            let mut stderr = String::new();
            while let Some(item) = output.next().await {
                match item? {
                    LogOutput::StdOut { message } | LogOutput::Console { message } => {
                        stdout.push_str(&String::from_utf8_lossy(&message));
                    }
                    LogOutput::StdErr { message } => {
                        stderr.push_str(&String::from_utf8_lossy(&message));
                    }
                    LogOutput::StdIn { .. } => {}
                }
            }
            Ok::<_, bollard::errors::Error>((stdout, stderr))
        };
        let (stdout, stderr) = tokio::time::timeout(timeout, collected)
            .await
            .map_err(|_| SandboxError::Timeout(timeout))??;

        let inspect = self.docker.inspect_exec(&exec.id).await?;
        Ok(ExecResult {
            exit_code: inspect.exit_code.unwrap_or(-1),
            stdout,
            stderr,
        })
    }
}

async fn ensure_image(docker: &Docker, image: &str) -> Result<(), SandboxError> {
    if docker.inspect_image(image).await.is_ok() {
        return Ok(());
    }
    tracing::info!("pulling the sandbox image {image}");
    let options = CreateImageOptions {
        from_image: image.to_owned(),
        ..CreateImageOptions::default()
    };
    let mut stream = docker.create_image(Some(options), None, None);
    while let Some(item) = stream.next().await {
        item?;
    }
    Ok(())
}

/// Build the sandbox tool set for an agent: command execution plus the core
/// lifecycle tools.
#[must_use]
pub fn sandbox_registry(sandbox: Arc<Sandbox>) -> strix_tools::ToolRegistry {
    let mut registry = strix_tools::ToolRegistry::core();
    register_exec_tool(&mut registry, sandbox);
    registry
}

/// Add `exec_command` to an existing registry.
pub fn register_exec_tool(registry: &mut strix_tools::ToolRegistry, sandbox: Arc<Sandbox>) {
    let workspace = sandbox.config().container_workspace.clone();
    let proxy = sandbox.config().proxy_url.clone();
    registry.register(Arc::new(ExecCommandTool::with_context(
        sandbox, workspace, proxy,
    )));
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    fn config() -> SandboxConfig {
        SandboxConfig {
            image: "alpine:3.20".to_owned(),
            name: "strix-test".to_owned(),
            host_workspace: PathBuf::from("/tmp/strix-workspace"),
            container_workspace: "/workspace".to_owned(),
            proxy_url: Some("http://127.0.0.1:48080".to_owned()),
            host_gateway: "host.docker.internal".to_owned(),
            memory_limit_mb: 256,
            cpu_count: 1,
            pids_limit: 128,
            host_uid: Some("501".to_owned()),
            host_gid: Some("20".to_owned()),
        }
    }

    #[test]
    fn the_container_environment_exports_proxy_and_host_identity() {
        let env = config().container_env();
        assert!(env.contains(&"http_proxy=http://127.0.0.1:48080".to_owned()));
        assert!(env.contains(&"https_proxy=http://127.0.0.1:48080".to_owned()));
        assert!(env.contains(&"ALL_PROXY=http://127.0.0.1:48080".to_owned()));
        assert!(env.contains(&"NO_PROXY=localhost,127.0.0.1".to_owned()));
        assert!(env.contains(&"HOST_GATEWAY=host.docker.internal".to_owned()));
        assert!(env.contains(&"STRIX_HOST_UID=501".to_owned()));
        assert!(env.contains(&"STRIX_HOST_GID=20".to_owned()));
    }

    #[test]
    fn a_disabled_proxy_does_not_export_proxy_variables() {
        let mut config = config();
        config.proxy_url = None;
        let env = config.container_env();
        assert!(!env.iter().any(|value| value.starts_with("http_proxy=")));
        assert!(!env.iter().any(|value| value.starts_with("ALL_PROXY=")));
    }

    #[test]
    fn the_bind_mount_uses_the_host_workspace() {
        assert_eq!(
            config().bind_mount(),
            "/tmp/strix-workspace:/workspace".to_owned()
        );
    }

    #[test]
    fn the_settings_build_a_run_workspace_and_limits() {
        let settings = strix_config::Settings::default();
        let config = SandboxConfig::from_settings(&settings, "run-1");
        assert_eq!(config.name, "strix-run-1");
        assert!(config
            .host_workspace
            .ends_with(Path::new("strix_runs/run-1/workspace")));
        assert_eq!(config.memory_limit_mb, 4_096);
        assert_eq!(config.cpu_count, 2);
        assert_eq!(config.pids_limit, 512);
    }
}
