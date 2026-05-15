//! Slice 6: master daemon's `registry:2` sidecar lifecycle.
//!
//! `ensure_running` brings the `overmind-registry` container up on
//! daemon startup; `stop_and_remove` tears it down on SIGTERM.
//! Data is bind-mounted from `/var/lib/overmind/registry` so the
//! image survives daemon restarts.

/// Fixed Docker container name. The daemon expects exactly one
/// container with this name; bollard's inspect/create/start/stop calls
/// key off it.
pub const CONTAINER_NAME: &str = "overmind-registry";

/// Source image for the sidecar. Pinned to the Docker Hub `registry`
/// repository's `:2` tag. Slice 6 does not pin by digest.
pub const REGISTRY_IMAGE: &str = "registry:2";

/// Host path bind-mounted into the registry container as its data
/// root. Created by install.sh step 03 with `overmind:overmind 0750`.
pub const REGISTRY_DATA_HOST_PATH: &str = "/var/lib/overmind/registry";

/// Container path the registry process writes blobs to. Matches
/// the upstream `registry:2` image's default storage backend root.
pub const REGISTRY_DATA_CONTAINER_PATH: &str = "/var/lib/registry";

/// Host port published by the sidecar. Reachable by workers via
/// `<docker_registry>` in the master config; bound to 0.0.0.0 so
/// the private-network ACL can filter inbound traffic.
pub const REGISTRY_HOST_PORT: u16 = 5000;

/// Docker port spec for the bollard `Config.exposed_ports` map and
/// `HostConfig.port_bindings` key. Format is `"<port>/<proto>"`.
pub const REGISTRY_CONTAINER_PORT: &str = "5000/tcp";

/// Seconds to wait for `docker stop` to gracefully terminate the
/// registry before forcing. Picked at 10s to leave 20s of slack under
/// the systemd unit's `TimeoutStopSec=30s`.
pub const STOP_TIMEOUT_SECS: i64 = 10;

use anyhow::{Context, Result};
use bollard::container::{
    Config, CreateContainerOptions, RemoveContainerOptions, StartContainerOptions,
    StopContainerOptions,
};
use bollard::image::CreateImageOptions;
use bollard::models::{HostConfig, Mount, MountTypeEnum, PortBinding};
use bollard::Docker;
use futures_util::StreamExt;
use std::collections::HashMap;

/// Idempotent. After this returns `Ok`, the `overmind-registry` container
/// is running on `0.0.0.0:REGISTRY_HOST_PORT` with the data bind mount
/// in place. Three states are handled:
///   - missing → pull (if needed) → create → start
///   - present + stopped → start
///   - present + running → no-op
pub async fn ensure_running(docker: &Docker) -> Result<()> {
    match docker.inspect_container(CONTAINER_NAME, None).await {
        Ok(info) => {
            let running = info.state.and_then(|s| s.running).unwrap_or(false);
            if running {
                tracing::info!("overmind-registry already running");
                return Ok(());
            }
            tracing::info!("overmind-registry exists but stopped; starting");
            docker
                .start_container::<String>(CONTAINER_NAME, None::<StartContainerOptions<String>>)
                .await
                .context("starting existing overmind-registry")?;
            Ok(())
        }
        Err(bollard::errors::Error::DockerResponseServerError {
            status_code: 404, ..
        }) => create_and_start(docker).await,
        Err(e) => Err(e).context("inspecting overmind-registry"),
    }
}

async fn create_and_start(docker: &Docker) -> Result<()> {
    pull_if_missing(docker, REGISTRY_IMAGE).await?;

    let host_config = HostConfig {
        port_bindings: Some(
            [(
                REGISTRY_CONTAINER_PORT.to_string(),
                Some(vec![PortBinding {
                    host_ip: Some("0.0.0.0".to_string()),
                    host_port: Some(REGISTRY_HOST_PORT.to_string()),
                }]),
            )]
            .into_iter()
            .collect(),
        ),
        mounts: Some(vec![Mount {
            target: Some(REGISTRY_DATA_CONTAINER_PATH.to_string()),
            source: Some(REGISTRY_DATA_HOST_PATH.to_string()),
            typ: Some(MountTypeEnum::BIND),
            read_only: Some(false),
            ..Default::default()
        }]),
        ..Default::default()
    };

    // D25: declare ExposedPorts in addition to PortBindings. The Docker
    // API ties bindings to declared exposed ports; relying on the
    // image's baked EXPOSE is fragile (codex P2 review finding).
    let exposed_ports: HashMap<String, HashMap<(), ()>> =
        [(REGISTRY_CONTAINER_PORT.to_string(), HashMap::new())]
            .into_iter()
            .collect();

    let config = Config::<String> {
        image: Some(REGISTRY_IMAGE.to_string()),
        exposed_ports: Some(exposed_ports),
        host_config: Some(host_config),
        ..Default::default()
    };

    docker
        .create_container::<String, String>(
            Some(CreateContainerOptions {
                name: CONTAINER_NAME.to_string(),
                platform: None,
            }),
            config,
        )
        .await
        .context("creating overmind-registry")?;
    docker
        .start_container::<String>(CONTAINER_NAME, None::<StartContainerOptions<String>>)
        .await
        .context("starting overmind-registry")?;
    tracing::info!("overmind-registry created and started");
    Ok(())
}

async fn pull_if_missing(docker: &Docker, image: &str) -> Result<()> {
    if docker.inspect_image(image).await.is_ok() {
        return Ok(());
    }
    tracing::info!("pulling {image}");
    let opts = CreateImageOptions {
        from_image: image.to_string(),
        ..Default::default()
    };
    let mut stream = docker.create_image(Some(opts), None, None);
    while let Some(chunk) = stream.next().await {
        chunk.with_context(|| format!("pulling {image}"))?;
    }
    Ok(())
}

/// Best-effort cleanup. Errors are logged and swallowed so the daemon's
/// SIGTERM path is never blocked by docker engine misbehaviour. Handles
/// `304 Not Modified` (already stopped) and `404 Not Found` (already
/// gone) as benign — both can happen on a normal shutdown.
pub async fn stop_and_remove(docker: &Docker) {
    if let Err(e) = docker
        .stop_container(
            CONTAINER_NAME,
            Some(StopContainerOptions {
                t: STOP_TIMEOUT_SECS,
            }),
        )
        .await
    {
        let benign = matches!(
            &e,
            bollard::errors::Error::DockerResponseServerError {
                status_code: 304 | 404,
                ..
            }
        );
        if !benign {
            tracing::warn!("stopping overmind-registry: {e:#}");
        }
    }
    if let Err(e) = docker
        .remove_container(
            CONTAINER_NAME,
            Some(RemoveContainerOptions {
                force: false,
                ..Default::default()
            }),
        )
        .await
    {
        let benign = matches!(
            &e,
            bollard::errors::Error::DockerResponseServerError {
                status_code: 404,
                ..
            }
        );
        if !benign {
            tracing::warn!("removing overmind-registry: {e:#}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_are_stable() {
        assert_eq!(CONTAINER_NAME, "overmind-registry");
        assert_eq!(REGISTRY_IMAGE, "registry:2");
        assert_eq!(REGISTRY_DATA_HOST_PATH, "/var/lib/overmind/registry");
        assert_eq!(REGISTRY_DATA_CONTAINER_PATH, "/var/lib/registry");
        assert_eq!(REGISTRY_HOST_PORT, 5000_u16);
        assert_eq!(REGISTRY_CONTAINER_PORT, "5000/tcp");
        assert_eq!(STOP_TIMEOUT_SECS, 10_i64);
    }
}
