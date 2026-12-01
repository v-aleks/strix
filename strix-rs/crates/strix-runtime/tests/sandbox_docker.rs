#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::missing_panics_doc, clippy::missing_errors_doc)]

//! Docker integration for the sandbox. Gated because CI has no Docker daemon.
//!
//! ```bash
//! STRIX_DOCKER_TESTS=1 cargo test -p strix-runtime --test sandbox_docker
//! ```

use std::time::Duration;

use strix_runtime::{CommandRunner, Sandbox, SandboxConfig};

#[tokio::test]
async fn the_sandbox_runs_a_command_and_mounts_the_workspace() {
    if std::env::var("STRIX_DOCKER_TESTS").is_err() {
        eprintln!("skip: set STRIX_DOCKER_TESTS=1 and start Docker to run this test");
        return;
    }
    // `/tmp` is shared with Docker Desktop by default; the per-user temp dir
    // under /var/folders often is not.
    let host = std::path::PathBuf::from(format!("/tmp/strix-sandbox-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&host);
    let config = SandboxConfig {
        image: std::env::var("STRIX_DOCKER_TEST_IMAGE")
            .unwrap_or_else(|_| "alpine:3.20".to_owned()),
        name: format!("strix-test-{}", std::process::id()),
        host_workspace: host.clone(),
        container_workspace: "/workspace".to_owned(),
        proxy_url: None,
        host_gateway: "host.docker.internal".to_owned(),
        memory_limit_mb: 256,
        cpu_count: 1,
        pids_limit: 128,
        host_uid: None,
        host_gid: None,
    };

    let sandbox = Sandbox::start(config).await.expect("the sandbox starts");
    let result = sandbox
        .run(
            "printf hi > /workspace/out.txt && cat /workspace/out.txt",
            Duration::from_secs(30),
            None,
        )
        .await
        .expect("the command runs");
    assert!(result.success(), "stderr: {}", result.stderr);
    assert_eq!(result.stdout.trim(), "hi");
    assert_eq!(
        std::fs::read_to_string(host.join("out.txt")).expect("the artifact is on the host"),
        "hi"
    );
    assert!(
        host.join(".tool-output").is_dir(),
        "the spill directory must exist on the host"
    );

    // The extra host entry and the added capabilities are both observable from
    // inside the container.
    let hosts = sandbox
        .run("cat /etc/hosts", Duration::from_secs(10), None)
        .await
        .expect("hosts file");
    assert!(hosts.stdout.contains("host.docker.internal"));

    let caps = sandbox
        .run(
            "grep '^CapEff:' /proc/self/status",
            Duration::from_secs(10),
            None,
        )
        .await
        .expect("capabilities");
    let hex = caps.stdout.split_whitespace().nth(1).unwrap_or("0");
    let value = u64::from_str_radix(hex, 16).unwrap_or(0);
    assert_eq!((value >> 12) & 1, 1, "NET_ADMIN missing: {caps:?}");
    assert_eq!((value >> 13) & 1, 1, "NET_RAW missing: {caps:?}");

    // The container reaches services on the host through the gateway entry.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a host listener");
    let port = listener.local_addr().expect("a port").port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buffer = [0_u8; 1024];
            let _ = stream.read(&mut buffer);
            let body = "phase6-net";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });
    let network = sandbox
        .run(
            &format!("wget -qO- http://host.docker.internal:{port}/"),
            Duration::from_secs(20),
            None,
        )
        .await
        .expect("the network probe runs");
    assert!(
        network.success() && network.stdout.contains("phase6-net"),
        "container could not reach the host: {network:?}"
    );

    // cgroup v2 on Docker Desktop; other layouts simply skip the check.
    if let Ok(memory) = sandbox
        .run(
            "cat /sys/fs/cgroup/memory.max",
            Duration::from_secs(10),
            None,
        )
        .await
    {
        if memory.success() {
            let limit: u64 = memory.stdout.trim().parse().unwrap_or(u64::MAX);
            assert!(limit <= 256 * 1024 * 1024, "memory limit was {limit}");
        }
    }

    sandbox.stop().await.expect("the sandbox stops");
    let _ = std::fs::remove_dir_all(host);
}
