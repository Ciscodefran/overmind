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
