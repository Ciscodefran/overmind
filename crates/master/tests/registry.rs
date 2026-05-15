//! Slice 6 integration tests for the master's registry sidecar.
//!
//! These tests touch the local Docker engine. They are gated on the
//! `OVERMIND_DOCKER_TESTS=1` env so `cargo test` on a workstation
//! without Docker stays green.

use bollard::Docker;
use overmind::registry;

fn docker_or_skip() -> Option<Docker> {
    if std::env::var("OVERMIND_DOCKER_TESTS").is_err() {
        return None;
    }
    Docker::connect_with_unix_defaults().ok()
}

async fn cleanup(docker: &Docker) {
    // Best-effort: drop any leftover container from a previous run.
    registry::stop_and_remove(docker).await;
    // Also ensure the data dir exists so the bind mount doesn't fail.
    let _ = std::fs::create_dir_all(registry::REGISTRY_DATA_HOST_PATH);
}

#[tokio::test(flavor = "current_thread")]
async fn ensure_running_creates_when_absent() {
    let Some(docker) = docker_or_skip() else {
        return;
    };
    cleanup(&docker).await;

    registry::ensure_running(&docker)
        .await
        .expect("ensure_running");
    let info = docker
        .inspect_container(registry::CONTAINER_NAME, None)
        .await
        .expect("inspect after ensure");
    assert_eq!(
        info.state.and_then(|s| s.running).unwrap_or(false),
        true,
        "container should be running after ensure_running"
    );

    registry::stop_and_remove(&docker).await;
}

#[tokio::test(flavor = "current_thread")]
async fn ensure_running_is_idempotent_when_already_running() {
    let Some(docker) = docker_or_skip() else {
        return;
    };
    cleanup(&docker).await;

    registry::ensure_running(&docker)
        .await
        .expect("first ensure");
    registry::ensure_running(&docker)
        .await
        .expect("second ensure");
    let info = docker
        .inspect_container(registry::CONTAINER_NAME, None)
        .await
        .expect("inspect after second ensure");
    assert!(info.state.and_then(|s| s.running).unwrap_or(false));

    registry::stop_and_remove(&docker).await;
}

#[tokio::test(flavor = "current_thread")]
async fn stop_and_remove_on_missing_container_does_not_panic() {
    let Some(docker) = docker_or_skip() else {
        return;
    };
    // Force the missing state by removing first.
    cleanup(&docker).await;
    // Second call against the now-missing container must be silent.
    registry::stop_and_remove(&docker).await;
}
