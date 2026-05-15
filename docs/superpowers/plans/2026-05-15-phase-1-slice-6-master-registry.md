# Phase 1 / Slice 6 — Master Docker registry + worker pulls tracer image from master Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Cut the cluster's runtime dependency on Docker Hub. By the end, the master daemon runs `registry:2` on `0.0.0.0:5000` (data persisted to `/var/lib/overmind/registry`), `install.sh` auto-builds-and-pushes `<docker_registry>/overmind/tracer:latest` as the last installer step, and bootstrapped workers pull that image (via a merged `/etc/docker/daemon.json` insecure-registries entry) instead of `busybox:latest`.

**Architecture:** A new `crates/master/src/registry.rs` module owns the bollard sidecar lifecycle (`ensure_running`, `stop_and_remove`); `run_master()` calls them on startup and SIGTERM. A new `crates/master/src/tracer.rs` module exposes `image_tag(cfg)` and `build_and_push(cfg, context)` which shells out to `docker build/push`. The CLI gains `overmind build-tracer [--context <path>]`. `cfg.master.docker_registry` keeps its slot but is now semantically the workers' view of the master's host:port; `default_image(cfg)` in `submit.rs` replaces the `DEFAULT_IMAGE: &str = "busybox:latest"` const. `scripts/worker-bootstrap.sh` takes a 7th positional `DOCKER_REGISTRY` and gains `step_03_7_docker_daemon_json` that merges `{"insecure-registries": [<registry>]}` into `/etc/docker/daemon.json` via `jq` (SHA-idempotent — only restarts docker on real diff). `scripts/install.sh` extends `SERVICE_DIRS` with `/var/lib/overmind/registry`, gains `step_10_5_default_config` (render-once `/etc/overmind/config.yaml`), gains `step_11_5_build_tracer` (poll registry readiness → `overmind build-tracer`), and updates the finalize banner. `systemd/overmind.service` gets one edit: `docker.service` moves from `After=` only to `Requires=` (so systemd actively pulls docker up before overmind). A new `docker/tracer/Dockerfile` + `print-marker.sh` produces an `alpine:3`-based image whose default CMD reads the slice-5 marker.

**Tech Stack:** Rust 2021, tokio (current-thread runtime), clap v4 (derive), bollard 0.17 (added to the master crate; already a workspace dep), bash + `jq` + `sha256sum` for shell-side merges, `docker build/push` shell-outs for image work, `docker compose` for the opt-in e2e harness.

**Spec:** `docs/superpowers/specs/2026-05-15-phase-1-slice-6-master-registry.md`

---

## Working assumptions for the implementer

- Branch: create `slice-6/master-registry` off `main`. Each task ends in a commit on this branch.
- TDD style follows Slices 2/3/4/5: red commits compile but the new tests fail at runtime. Red commit messages include `(TDD red)`; the matching green commit drops the tag. For shell-only steps, TDD red is satisfied by a Rust drift test that asserts the script's content has been updated; the green commit edits the script.
- Wherever a step says `cargo test -p overmind <filter>`, restrict the test selection so the rest of the workspace's tests aren't re-run on each iteration. Run `cargo test --workspace` only at task boundaries.
- All new Rust unit/integration tests are hermetic — they MUST run without Docker, without an installed config, and without root. Docker-touching tests are gated behind the existing `OVERMIND_DOCKER_TESTS` env pattern (mirrors `crates/worker/src/docker.rs::docker_or_skip`).
- The real `docker run registry:2` + real `docker build/push` paths land in `scripts/test/slice6_e2e.sh`, opt-in via `OVERMIND_E2E=1`. Tasks 19–21 build it incrementally.
- No new workspace dependencies. `bollard` is added to `crates/master/Cargo.toml` only (the workspace `[workspace.dependencies]` block already declares it for the worker).
- `tokio` is `features = ["full"]` in the workspace, so `tokio::runtime::Builder::new_current_thread()` and `tokio::time::sleep` are available in the master without feature additions.

---

## File map

**Create:**
- `crates/master/src/registry.rs` — module: `CONTAINER_NAME`, `REGISTRY_IMAGE`, `ensure_running`, `stop_and_remove` (Tasks 3–5).
- `crates/master/src/tracer.rs` — module: `image_tag(cfg)`, `build_and_push(cfg, context)` (Tasks 7–8).
- `crates/master/tests/registry.rs` — Docker-gated integration tests for the daemon sidecar (Tasks 4–5).
- `crates/master/tests/tracer.rs` — pure unit tests for the tracer module (Task 7).
- `docker/tracer/Dockerfile` — `FROM alpine:3` + bash + coreutils + COPY print-marker.sh + CMD (Task 10).
- `docker/tracer/print-marker.sh` — defaults to `cat ${OVERMIND_MARKER_PATH:-/mnt/overmind/test-marker.txt}` (Task 10).
- `scripts/test/slice6_e2e.sh` — opt-in `OVERMIND_E2E=1`; 4 cases (Tasks 19–21).

**Modify:**
- `crates/master/Cargo.toml` — add `bollard.workspace = true` (Task 3).
- `crates/master/src/lib.rs` — declare `pub mod registry;` and `pub mod tracer;` (Tasks 3, 7).
- `crates/master/src/config.rs` — refresh the `docker_registry` field docstring (Task 1). Validation already exists and does not need to change.
- `crates/master/src/submit.rs` — replace `pub const DEFAULT_IMAGE: &str = "busybox:latest"` with `pub fn default_image(cfg: &MasterConfig) -> String`; update the one call site (Task 2).
- `crates/master/src/main.rs` — wire registry lifecycle into `run_master()` (Task 6); add `BuildTracer` subcommand (Task 9).
- `crates/master/src/bootstrap.rs` — pass `cfg.master.docker_registry` as the 7th positional arg in `render_remote_cmd` (Task 13).
- `crates/master/tests/cli.rs` — add tests for `build-tracer --help` and parse (Task 9).
- `crates/master/tests/bootstrap.rs` — add drift tests for the new 7-arg signature and step 03.7 marker (Tasks 11, 12).
- `scripts/worker-bootstrap.sh` — 6→7 positional args; add `step_03_7_docker_daemon_json` (Tasks 11, 12).
- `scripts/install.sh` — extend `SERVICE_DIRS`, add `step_10_5_default_config`, add `step_11_5_build_tracer`, update finalize banner (Tasks 14–16, 18).
- `systemd/overmind.service` — move `docker.service` from `After=` only to `Requires=` (Task 17).

**Test (no production change, just lock-in):**
- `crates/master/tests/config.rs` — assert `docker_registry` validation rejects empty/whitespace (already exercised in slice 5; we add a slice-6-flavoured assertion).
- `crates/master/tests/protocol.rs` — tests still use `"busybox:latest"` literal fixtures; no change.

---

## Task list

| #  | Task                                                                         |
|----|------------------------------------------------------------------------------|
| 1  | Refresh `master.docker_registry` docstring + lock current validation in.     |
| 2  | Replace `DEFAULT_IMAGE` const with `default_image(cfg)` function.            |
| 3  | Create `registry.rs` module + add bollard to master Cargo.toml.              |
| 4  | `registry::ensure_running` (gated docker test).                              |
| 5  | `registry::stop_and_remove` (gated docker test).                             |
| 6  | Wire registry lifecycle into `run_master()`.                                 |
| 7  | Create `tracer.rs` with `image_tag(cfg)`.                                    |
| 8  | `tracer::build_and_push` — shell out, missing-Dockerfile error.              |
| 9  | `BuildTracer` CLI subcommand + dispatch + tests.                             |
| 10 | `docker/tracer/Dockerfile` + `print-marker.sh`.                              |
| 11 | Worker bootstrap 6→7 positional args + drift test.                           |
| 12 | Worker bootstrap `step_03_7_docker_daemon_json` (jq merge + SHA idempotency).|
| 13 | Master `bootstrap.rs` passes `docker_registry` as positional #7.             |
| 14 | install.sh extends `SERVICE_DIRS` with `/var/lib/overmind/registry`.         |
| 15 | install.sh `step_10_5_default_config` (render-once template).                |
| 16 | install.sh `step_11_5_build_tracer` (readiness poll + build).                |
| 17 | `overmind.service` `docker.service` moves to `Requires=`.                    |
| 18 | install.sh finalize banner — registry section.                               |
| 19 | `slice6_e2e.sh` Case 1 (happy path).                                         |
| 20 | `slice6_e2e.sh` Cases 2–3 (daemon.json idempotency + persistence).           |
| 21 | `slice6_e2e.sh` Case 4 (clean stop) + workspace gate run.                    |

---

## Task 1: Refresh `master.docker_registry` docstring + lock validation in

The validation already exists (`crates/master/src/config.rs:117` includes `docker_registry` in the empty-check loop). Slice 6's only schema change is **semantic**: the field is now the workers' view of the master's host:port. Update the docstring + add a focused test that locks in the rejection behaviour so a future refactor can't drop it silently.

**Files:**
- Modify: `crates/master/src/config.rs` (field docstring near line 27).
- Modify: `crates/master/tests/config.rs` (add focused tests).

- [ ] **Step 1: Write a focused failing test for the slice-6 semantics**

Open `crates/master/tests/config.rs`. Add the new test at the bottom of the file:

```rust
#[test]
fn empty_docker_registry_rejected_with_slice6_message() {
    // Slice 6 repurposes docker_registry semantically (host:port reachable
    // from workers). The validation must still reject empty/whitespace
    // bodies because step_11_5_build_tracer would otherwise produce an
    // invalid image tag like "/overmind/tracer:latest".
    let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "   "
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers: []
"#;
    let tmp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(tmp.path(), body).unwrap();
    let err = overmind::config::load_from_path(tmp.path()).unwrap_err();
    let msg = format!("{err}");
    assert!(
        msg.contains("master.docker_registry is empty"),
        "expected docker_registry empty error, got: {msg}"
    );
}
```

- [ ] **Step 2: Run to verify it passes already**

```bash
cargo test -p overmind --test config -- empty_docker_registry_rejected_with_slice6_message
```

Expected: PASS. The slice-5 validation loop catches this; the test is a lock-in.

- [ ] **Step 3: Update the field docstring in `config.rs`**

Find the `pub docker_registry: String` line (around line 27). Replace the section just above it with:

```rust
/// host:port of the Docker registry workers should pull from. Slice 6
/// repurposed this field: it is now the master's private-network
/// reachable host:port (e.g. `master.tailnet:5000`). The single-host
/// default `localhost:5000` keeps the install.sh smoke flow working
/// on a freshly installed master. Empty/whitespace rejected by
/// `validate()`.
pub docker_registry: String,
```

- [ ] **Step 4: Run full master test suite to confirm no regression**

```bash
cargo test -p overmind --tests
```

Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git checkout -b slice-6/master-registry
git add crates/master/src/config.rs crates/master/tests/config.rs
git commit -m "$(cat <<'EOF'
Issue 6: docker_registry docstring + slice-6 validation lock-in

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 2: Replace `DEFAULT_IMAGE` const with `default_image(cfg)`

The submit flow currently uses `pub const DEFAULT_IMAGE: &str = "busybox:latest"`. Slice 6 needs the image to be derived from config so the worker pulls from the master's own registry.

**Files:**
- Modify: `crates/master/src/submit.rs` (lines 21–22 + the call site near line 221).
- Test: inline `#[cfg(test)] mod tests` in `crates/master/src/submit.rs`.

- [ ] **Step 1: Write the failing inline unit test**

Add at the bottom of `crates/master/src/submit.rs`, inside (or creating) a `#[cfg(test)] mod tests { ... }` block. If a tests module already exists, append to it; otherwise add:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{MasterConfig, MasterSection};

    fn cfg(registry: &str) -> MasterConfig {
        MasterConfig {
            master: MasterSection {
                bind_addr: "0.0.0.0:8080".to_string(),
                rabbitmq_url: "amqp://localhost:5672".to_string(),
                database_url: "sqlite:///var/overmind/state.db".to_string(),
                docker_registry: registry.to_string(),
                nfs_export: "/srv/overmind".to_string(),
                nfs_host: Some("localhost".to_string()),
            },
            workers: vec![],
        }
    }

    #[test]
    fn default_image_uses_configured_registry() {
        let c = cfg("master.tailnet:5000");
        assert_eq!(
            default_image(&c),
            "master.tailnet:5000/overmind/tracer:latest"
        );
    }

    #[test]
    fn default_image_localhost_smoke() {
        let c = cfg("localhost:5000");
        assert_eq!(default_image(&c), "localhost:5000/overmind/tracer:latest");
    }
}
```

- [ ] **Step 2: Run to confirm red**

```bash
cargo test -p overmind --lib submit::tests::default_image
```

Expected: FAIL — `default_image` does not exist.

- [ ] **Step 3: Replace the const with the function**

In `crates/master/src/submit.rs`, find:

```rust
/// Hard-coded image for Slice 2. Configurable in Slice 3.
pub const DEFAULT_IMAGE: &str = "busybox:latest";
```

Replace with:

```rust
/// Default image for the tracer flow. Resolves from the master's
/// configured registry. Slice 6: replaces the hard-coded
/// `busybox:latest` const so workers pull from `<docker_registry>`
/// instead of Docker Hub. Tests in `crates/master/tests/protocol.rs`
/// keep `"busybox:latest"` as a test fixture (they only exercise
/// wire encoding/decoding); the slice-6 production path is exercised
/// by `default_image_uses_configured_registry` below.
pub fn default_image(cfg: &MasterConfig) -> String {
    format!("{}/overmind/tracer:latest", cfg.master.docker_registry)
}
```

- [ ] **Step 4: Update the one call site**

Find the existing line (around line 221):

```rust
image: DEFAULT_IMAGE.to_string(),
```

Replace with:

```rust
image: default_image(cfg),
```

`cfg: &MasterConfig` is already in scope on `submit_test_job`.

- [ ] **Step 5: Run the targeted tests to confirm green**

```bash
cargo test -p overmind --lib submit::tests::default_image
```

Expected: PASS (both tests).

- [ ] **Step 6: Run the full master test suite**

```bash
cargo test -p overmind --tests
```

Expected: all pass. `protocol.rs` tests still use `"busybox:latest"` literals; they're fixtures, not consumers of `default_image`.

- [ ] **Step 7: Commit**

```bash
git add crates/master/src/submit.rs
git commit -m "$(cat <<'EOF'
Issue 6: default_image(cfg) — DEFAULT_IMAGE const → function

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 3: Create `registry.rs` module + add bollard to master Cargo.toml

Spec §5.1. We start with constants + the module skeleton + the (failing) Cargo dep wiring so subsequent tasks can grow the module incrementally.

**Files:**
- Create: `crates/master/src/registry.rs`.
- Modify: `crates/master/src/lib.rs` (add `pub mod registry;`).
- Modify: `crates/master/Cargo.toml` (add `bollard.workspace = true`).

- [ ] **Step 1: Write the failing test (importing the module)**

Create `crates/master/src/registry.rs` with the failing test inline; the constants follow in step 4. The full file at this point is:

```rust
//! Slice 6: master daemon's `registry:2` sidecar lifecycle.
//!
//! `ensure_running` brings the `overmind-registry` container up on
//! daemon startup; `stop_and_remove` tears it down on SIGTERM.
//! Data is bind-mounted from `/var/lib/overmind/registry` so the
//! image survives daemon restarts.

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
```

- [ ] **Step 2: Register the module in `lib.rs`**

Open `crates/master/src/lib.rs` and add `pub mod registry;` in alphabetical position:

```rust
//! Overmind master library — types and helpers shared with the worker.

pub mod amqp;
pub mod bootstrap;
pub mod config;
pub mod nfs;
pub mod protocol;
pub mod registry;
pub mod submit;
```

- [ ] **Step 3: Run to confirm red (compile fails on undeclared constants)**

```bash
cargo test -p overmind --lib registry::tests
```

Expected: FAIL — `cannot find value 'CONTAINER_NAME' in this scope` (and similar for the other 6 names).

- [ ] **Step 4: Add bollard to the master Cargo.toml**

Open `crates/master/Cargo.toml`. The existing `[dependencies]` block has `anyhow.workspace = true`, etc. Add `bollard.workspace = true` in alphabetical position:

```toml
[dependencies]
anyhow.workspace = true
bollard.workspace = true
chrono.workspace = true
clap.workspace = true
# ...existing entries unchanged...
```

- [ ] **Step 5: Add the constants**

Replace the body of `crates/master/src/registry.rs` (keeping the doc comment header) with:

```rust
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
```

- [ ] **Step 6: Run to confirm green**

```bash
cargo test -p overmind --lib registry::tests
```

Expected: PASS.

- [ ] **Step 7: Confirm Cargo.lock updates (bollard pulled in for master crate)**

```bash
cargo check -p overmind
```

Expected: clean (no warnings related to unused imports — bollard isn't used yet, but Cargo doesn't warn on unused crate-level deps).

- [ ] **Step 8: Commit**

```bash
git add crates/master/src/registry.rs crates/master/src/lib.rs crates/master/Cargo.toml Cargo.lock
git commit -m "$(cat <<'EOF'
Issue 6: registry module skeleton + bollard dep

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 4: `registry::ensure_running` (gated docker test)

Spec §5.1 `ensure_running`. Idempotent: missing → pull + create + start; stopped → start; running → no-op.

**Files:**
- Modify: `crates/master/src/registry.rs` (add `ensure_running` and helpers).
- Create: `crates/master/tests/registry.rs` — gated integration test.

- [ ] **Step 1: Write the gated integration test**

Create `crates/master/tests/registry.rs`:

```rust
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
    let Some(docker) = docker_or_skip() else { return };
    cleanup(&docker).await;

    registry::ensure_running(&docker).await.expect("ensure_running");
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
    let Some(docker) = docker_or_skip() else { return };
    cleanup(&docker).await;

    registry::ensure_running(&docker).await.expect("first ensure");
    registry::ensure_running(&docker).await.expect("second ensure");
    let info = docker
        .inspect_container(registry::CONTAINER_NAME, None)
        .await
        .expect("inspect after second ensure");
    assert!(info.state.and_then(|s| s.running).unwrap_or(false));

    registry::stop_and_remove(&docker).await;
}
```

- [ ] **Step 2: Run to confirm red**

```bash
OVERMIND_DOCKER_TESTS=1 cargo test -p overmind --test registry
```

Expected: FAIL — `ensure_running` does not exist. On a workstation without Docker, the tests `return` early and "pass" without doing anything; that's still acceptable because we run with `OVERMIND_DOCKER_TESTS=1` to exercise the failure path.

If your local box doesn't have Docker, you can still verify red by running without the env:

```bash
cargo test -p overmind --test registry
```

Expected: PASS (tests skip), but `cargo check` will still flag `ensure_running` as missing.

- [ ] **Step 3: Implement `ensure_running` + helpers in `registry.rs`**

Append to `crates/master/src/registry.rs` (above `#[cfg(test)] mod tests`):

```rust
use anyhow::{Context, Result};
use bollard::container::{
    Config, CreateContainerOptions, StartContainerOptions, StopContainerOptions,
    RemoveContainerOptions,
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
        Err(bollard::errors::Error::DockerResponseServerError { status_code: 404, .. }) => {
            create_and_start(docker).await
        }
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
    let exposed_ports: HashMap<String, HashMap<(), ()>> = [(
        REGISTRY_CONTAINER_PORT.to_string(),
        HashMap::new(),
    )]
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
            Some(StopContainerOptions { t: STOP_TIMEOUT_SECS }),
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
```

- [ ] **Step 4: Verify the new functions compile**

```bash
cargo check -p overmind --tests
```

Expected: clean.

- [ ] **Step 5: Run the integration tests, with Docker**

```bash
OVERMIND_DOCKER_TESTS=1 cargo test -p overmind --test registry
```

Expected: both tests PASS.

If you don't have Docker locally, skip this step — `OVERMIND_E2E=1 scripts/test/slice6_e2e.sh` (Task 19) is the authoritative real-docker verification.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/registry.rs crates/master/tests/registry.rs
git commit -m "$(cat <<'EOF'
Issue 6: registry::ensure_running (idempotent sidecar)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 5: `registry::stop_and_remove` (lock the benign-error handling)

Task 4 already implemented `stop_and_remove`. This task adds a focused unit-level test for the benign-error path so a future refactor can't drop the 304/404 swallowing.

The 304/404 paths are exercised naturally by `stop_and_remove` being called on a missing container, which Task 4's `cleanup()` helper already does. But we lock in the *swallowing* behaviour with a dedicated test.

**Files:**
- Modify: `crates/master/tests/registry.rs` (add a third test).

- [ ] **Step 1: Add the test**

Append to `crates/master/tests/registry.rs`:

```rust
#[tokio::test(flavor = "current_thread")]
async fn stop_and_remove_on_missing_container_does_not_panic() {
    let Some(docker) = docker_or_skip() else { return };
    // Force the missing state by removing first.
    cleanup(&docker).await;
    // Second call against the now-missing container must be silent.
    registry::stop_and_remove(&docker).await;
}
```

- [ ] **Step 2: Run with Docker**

```bash
OVERMIND_DOCKER_TESTS=1 cargo test -p overmind --test registry -- stop_and_remove_on_missing_container_does_not_panic
```

Expected: PASS.

- [ ] **Step 3: Commit**

```bash
git add crates/master/tests/registry.rs
git commit -m "$(cat <<'EOF'
Issue 6: registry::stop_and_remove — benign 304/404 swallowed

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 6: Wire registry lifecycle into `run_master()`

Spec §5.1 `run_master`. The slice-1 stub becomes a thin async block that ensures the registry on startup, idles until SIGTERM, then stops and removes the container.

**Files:**
- Modify: `crates/master/src/main.rs` (`run_master` function, around line 163).

- [ ] **Step 1: Replace `run_master` body**

Find the existing `run_master` function in `crates/master/src/main.rs` (starts around line 163):

```rust
fn run_master() -> ExitCode {
    eprintln!("[overmind master] starting (Slice 1 stub, version {VERSION})");
    install_signal_handlers();
    while !STOP.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(1000));
    }
    eprintln!("[overmind master] received shutdown signal, exiting cleanly");
    let _ = io::stderr().flush();
    ExitCode::SUCCESS
}
```

Replace with:

```rust
fn run_master() -> ExitCode {
    eprintln!("[overmind master] starting (version {VERSION})");
    init_tracing();
    install_signal_handlers();

    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("[overmind master] tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };

    rt.block_on(async {
        let docker = match bollard::Docker::connect_with_unix_defaults() {
            Ok(d) => d,
            Err(e) => {
                tracing::error!("docker engine unreachable on startup: {e:#}");
                return ExitCode::from(1);
            }
        };
        if let Err(e) = overmind::registry::ensure_running(&docker).await {
            tracing::error!("ensuring overmind-registry: {e:#}");
            return ExitCode::from(1);
        }
        eprintln!("[overmind master] overmind-registry ensured; idling until SIGTERM");
        let _ = io::stderr().flush();

        while !STOP.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(1000)).await;
        }

        eprintln!("[overmind master] received shutdown signal, stopping overmind-registry");
        overmind::registry::stop_and_remove(&docker).await;
        eprintln!("[overmind master] clean exit");
        let _ = io::stderr().flush();
        ExitCode::SUCCESS
    })
}
```

- [ ] **Step 2: Run the workspace tests to confirm no compile regression**

```bash
cargo test -p overmind --tests
```

Expected: all pass. (`run_master` has no unit test of its own — the lifecycle is covered by Task 4/5 integration tests + the e2e harness in Task 19.)

- [ ] **Step 3: Sanity-check the binary still builds**

```bash
cargo build --release -p overmind
```

Expected: clean.

- [ ] **Step 4: Commit**

```bash
git add crates/master/src/main.rs
git commit -m "$(cat <<'EOF'
Issue 6: run_master() owns registry sidecar lifecycle

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 7: Create `tracer.rs` with `image_tag(cfg)`

Spec §5.3. Pure function — no I/O, no docker.

**Files:**
- Create: `crates/master/src/tracer.rs`.
- Modify: `crates/master/src/lib.rs` (add `pub mod tracer;`).

- [ ] **Step 1: Write the failing test alongside the module**

Create `crates/master/src/tracer.rs`:

```rust
//! Slice 6: master-side tracer image build + push.
//!
//! `image_tag` resolves the slice-6 tracer image URL from config.
//! `build_and_push` shells out to `docker build` + `docker push`
//! (added in the next task).

use crate::config::MasterConfig;

pub fn image_tag(cfg: &MasterConfig) -> String {
    format!("{}/overmind/tracer:latest", cfg.master.docker_registry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{MasterConfig, MasterSection};

    fn cfg(registry: &str) -> MasterConfig {
        MasterConfig {
            master: MasterSection {
                bind_addr: "0.0.0.0:8080".to_string(),
                rabbitmq_url: "amqp://localhost:5672".to_string(),
                database_url: "sqlite:///var/overmind/state.db".to_string(),
                docker_registry: registry.to_string(),
                nfs_export: "/srv/overmind".to_string(),
                nfs_host: Some("localhost".to_string()),
            },
            workers: vec![],
        }
    }

    #[test]
    fn image_tag_format_is_registry_slash_overmind_slash_tracer_latest() {
        let c = cfg("master.tailnet:5000");
        assert_eq!(image_tag(&c), "master.tailnet:5000/overmind/tracer:latest");
    }

    #[test]
    fn image_tag_localhost() {
        let c = cfg("localhost:5000");
        assert_eq!(image_tag(&c), "localhost:5000/overmind/tracer:latest");
    }
}
```

- [ ] **Step 2: Register the module in `lib.rs`**

Open `crates/master/src/lib.rs`:

```rust
pub mod amqp;
pub mod bootstrap;
pub mod config;
pub mod nfs;
pub mod protocol;
pub mod registry;
pub mod submit;
pub mod tracer;
```

- [ ] **Step 3: Run to confirm green**

```bash
cargo test -p overmind --lib tracer::tests
```

Expected: PASS (both tests).

- [ ] **Step 4: Commit**

```bash
git add crates/master/src/tracer.rs crates/master/src/lib.rs
git commit -m "$(cat <<'EOF'
Issue 6: tracer::image_tag — derive image URL from config

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 8: `tracer::build_and_push` — shell out, missing-Dockerfile error

Spec §5.3. Shells out to `docker build` then `docker push`. The error path for "Dockerfile not at the context path" is exercised by a hermetic unit test using a temp dir; the success path is exercised end-to-end by Task 16's install.sh integration + Task 19 e2e.

**Files:**
- Modify: `crates/master/src/tracer.rs` (add `build_and_push`).
- Create: `crates/master/tests/tracer.rs` — focused error-path test.

- [ ] **Step 1: Write the failing error-path test**

Create `crates/master/tests/tracer.rs`:

```rust
//! Slice 6: focused integration tests for the tracer module's
//! error-path behaviour. The happy path (real `docker build`/`push`)
//! is exercised by scripts/test/slice6_e2e.sh.

use overmind::config::{MasterConfig, MasterSection};
use overmind::tracer;

fn cfg(registry: &str) -> MasterConfig {
    MasterConfig {
        master: MasterSection {
            bind_addr: "0.0.0.0:8080".to_string(),
            rabbitmq_url: "amqp://localhost:5672".to_string(),
            database_url: "sqlite:///var/overmind/state.db".to_string(),
            docker_registry: registry.to_string(),
            nfs_export: "/srv/overmind".to_string(),
            nfs_host: Some("localhost".to_string()),
        },
        workers: vec![],
    }
}

#[test]
fn build_and_push_errors_when_dockerfile_missing() {
    let c = cfg("localhost:5000");
    let dir = tempfile::tempdir().expect("tempdir");
    // tempdir has no Dockerfile in it.
    let err = tracer::build_and_push(&c, dir.path()).expect_err("must fail without Dockerfile");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("Dockerfile not found"),
        "expected 'Dockerfile not found' in error message, got: {msg}"
    );
}
```

- [ ] **Step 2: Run to confirm red**

```bash
cargo test -p overmind --test tracer
```

Expected: FAIL — `build_and_push` does not exist.

- [ ] **Step 3: Implement `build_and_push` in `tracer.rs`**

Append to `crates/master/src/tracer.rs` (above the `#[cfg(test)] mod tests` block, after `image_tag`):

```rust
use anyhow::{bail, Context, Result};
use std::path::Path;
use std::process::Command;

/// Build `<context>/Dockerfile` and push the result to the registry
/// derived from `cfg.master.docker_registry`. Shells out to `docker`
/// twice; stdout/stderr inherit the calling process's streams so the
/// operator sees the build log in real time.
///
/// Errors:
///   - `Dockerfile not found at <path>` — context doesn't contain a Dockerfile.
///   - `docker build exited with status …` — non-zero from the build.
///   - `docker push exited with status …` — non-zero from the push (registry
///     unreachable, auth failure, etc.).
pub fn build_and_push(cfg: &MasterConfig, context: &Path) -> Result<()> {
    let dockerfile = context.join("Dockerfile");
    if !dockerfile.is_file() {
        bail!("Dockerfile not found at {}", dockerfile.display());
    }
    let tag = image_tag(cfg);

    let status = Command::new("docker")
        .args(["build", "-t", &tag])
        .arg(context)
        .status()
        .context("invoking `docker build`")?;
    if !status.success() {
        bail!("`docker build` exited with status {status}");
    }

    let status = Command::new("docker")
        .args(["push", &tag])
        .status()
        .context("invoking `docker push`")?;
    if !status.success() {
        bail!("`docker push` exited with status {status}");
    }

    tracing::info!("pushed {tag}");
    Ok(())
}
```

- [ ] **Step 4: Run to confirm green**

```bash
cargo test -p overmind --test tracer
```

Expected: PASS.

- [ ] **Step 5: Run the full master test suite**

```bash
cargo test -p overmind --tests
```

Expected: all pass.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/tracer.rs crates/master/tests/tracer.rs
git commit -m "$(cat <<'EOF'
Issue 6: tracer::build_and_push — docker build + push shell-out

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 9: `BuildTracer` CLI subcommand + dispatch + tests

Spec §5.3. Adds `overmind build-tracer [--context <path>]` to the CLI surface. Dispatches to `run_build_tracer`, which loads config and calls `tracer::build_and_push`.

**Files:**
- Modify: `crates/master/src/main.rs` (extend `Commands` enum, add match arm, add `run_build_tracer`).
- Modify: `crates/master/tests/cli.rs` (add parse + help tests).

- [ ] **Step 1: Write the failing CLI parse test**

Open `crates/master/tests/cli.rs`. Add at the bottom (after the existing tests):

```rust
#[test]
fn build_tracer_help_documents_context_flag() {
    let out = Command::cargo_bin("overmind")
        .expect("cargo_bin")
        .args(["build-tracer", "--help"])
        .output()
        .expect("invoke");
    assert!(
        out.status.success(),
        "exit: {:?}\nstderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    let body = String::from_utf8(out.stdout).expect("utf8");
    assert!(
        body.contains("--context"),
        "expected --context in help, got: {body}"
    );
}

#[test]
fn build_tracer_without_config_returns_exit_2() {
    // The CLI's --config default is /etc/overmind/config.yaml. On a CI
    // box that path doesn't exist, so loading it must fail with the
    // usage-error exit code (2). We point at a deliberately missing
    // file so behaviour is identical wherever the test runs.
    let dir = tempfile::tempdir().expect("tempdir");
    let cfg = dir.path().join("does-not-exist.yaml");
    let out = Command::cargo_bin("overmind")
        .expect("cargo_bin")
        .args([
            "--config",
            cfg.to_str().expect("utf8 path"),
            "build-tracer",
        ])
        .output()
        .expect("invoke");
    assert_eq!(out.status.code(), Some(2), "stderr: {}", String::from_utf8_lossy(&out.stderr));
}
```

- [ ] **Step 2: Run to confirm red**

```bash
cargo test -p overmind --test cli -- build_tracer
```

Expected: FAIL — `error: unrecognized subcommand 'build-tracer'`.

- [ ] **Step 3: Extend `Commands` and add the dispatcher**

Open `crates/master/src/main.rs`. Find the `Commands` enum (around line 35). Add a new variant:

```rust
#[derive(Debug, Subcommand)]
enum Commands {
    /// Run the master daemon (Slice 1 stub: idle until SIGTERM)
    Master,
    /// Load and validate the config, then print it as YAML
    Status,
    /// Publish a test job to the named worker and wait for the reply
    SubmitTestJob {
        // …existing…
    },
    /// Bootstrap an Ubuntu worker over SSH (idempotent). Resolves the
    /// worker from --config, scps the worker binary and rendered systemd
    /// unit, and runs scripts/worker-bootstrap.sh remotely.
    BootstrapWorker {
        // …existing…
    },
    /// Overwrite <nfs_export>/test-marker.txt with a fresh
    /// "overmind-master-<unix-ts>\n" body and chown 1000:1000 + chmod 0644.
    /// Use this to recover after `rm`ing the marker for an --assert-nfs
    /// test, or any time you want a fresh ts.
    ResetNfsMarker,
    /// Build docker/tracer/Dockerfile and push to
    /// <docker_registry>/overmind/tracer:latest. Run once after install
    /// (install.sh step 11.5 does this automatically) or any time you
    /// want to refresh the tracer image.
    BuildTracer {
        /// Path to the build context (must contain Dockerfile).
        #[arg(long, value_name = "PATH", default_value = "./docker/tracer")]
        context: std::path::PathBuf,
    },
}
```

Find the `match cli.command { … }` block (around line 83). Add the new arm at the bottom (after `ResetNfsMarker`):

```rust
Some(Commands::ResetNfsMarker) => run_reset_nfs_marker(&cli.config),
Some(Commands::BuildTracer { context }) => run_build_tracer(&cli.config, &context),
```

Add the dispatcher fn at the bottom of `main.rs`:

```rust
fn run_build_tracer(config_path: &std::path::Path, context: &std::path::Path) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    init_tracing();
    match overmind::tracer::build_and_push(&cfg, context) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let _ = writeln!(io::stderr(), "error: build-tracer failed: {e:#}");
            ExitCode::from(1)
        }
    }
}
```

- [ ] **Step 4: Run to confirm green**

```bash
cargo test -p overmind --test cli -- build_tracer
```

Expected: PASS (both tests).

- [ ] **Step 5: Run the full master test suite**

```bash
cargo test -p overmind --tests
```

Expected: all pass.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/main.rs crates/master/tests/cli.rs
git commit -m "$(cat <<'EOF'
Issue 6: overmind build-tracer CLI subcommand

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 10: `docker/tracer/Dockerfile` + `print-marker.sh`

Spec §5.4. The image is alpine:3 + bash/coreutils + a default CMD script.

**Files:**
- Create: `docker/tracer/Dockerfile`.
- Create: `docker/tracer/print-marker.sh`.
- Modify: `crates/master/tests/tracer.rs` — drift test that checks the build context exists in-tree.

- [ ] **Step 1: Write the drift test**

Append to `crates/master/tests/tracer.rs`:

```rust
#[test]
fn tracer_build_context_exists_in_repo() {
    // Lock in the slice-6 file layout so a future move/rename gets
    // caught here rather than at install-time.
    let dockerfile = std::path::Path::new("../../docker/tracer/Dockerfile");
    assert!(dockerfile.is_file(), "missing: {}", dockerfile.display());

    let body = std::fs::read_to_string(dockerfile).expect("read Dockerfile");
    assert!(body.contains("FROM alpine:3"), "Dockerfile must FROM alpine:3");
    assert!(body.contains("COPY print-marker.sh /usr/local/bin/tracer"),
        "Dockerfile must COPY the script to /usr/local/bin/tracer");
    assert!(body.contains("CMD [\"tracer\"]"), "Dockerfile must CMD [\"tracer\"]");

    let script = std::path::Path::new("../../docker/tracer/print-marker.sh");
    assert!(script.is_file(), "missing: {}", script.display());
    let script_body = std::fs::read_to_string(script).expect("read print-marker.sh");
    assert!(script_body.contains("set -eu"), "script must `set -eu`");
    assert!(script_body.contains("OVERMIND_MARKER_PATH"),
        "script must honour OVERMIND_MARKER_PATH");
    assert!(script_body.contains("/mnt/overmind/test-marker.txt"),
        "script must default to /mnt/overmind/test-marker.txt");
}
```

The test runs from `crates/master/`, so the relative path is `../../docker/tracer/Dockerfile`.

- [ ] **Step 2: Run to confirm red**

```bash
cargo test -p overmind --test tracer -- tracer_build_context_exists_in_repo
```

Expected: FAIL — `missing: ../../docker/tracer/Dockerfile`.

- [ ] **Step 3: Create the Dockerfile**

Create `docker/tracer/Dockerfile`:

```dockerfile
# Slice 6: overmind/tracer image. Replaces busybox:latest in the
# tracer flow. CMD runs print-marker.sh by default, but Job.cmd from
# the master still wins (slice 5's --assert-nfs path overrides cmd;
# OVERMIND_TEST_CMD overrides still work too).
FROM alpine:3
RUN apk add --no-cache bash coreutils
COPY print-marker.sh /usr/local/bin/tracer
RUN chmod +x /usr/local/bin/tracer
CMD ["tracer"]
```

- [ ] **Step 4: Create the script**

Create `docker/tracer/print-marker.sh`:

```bash
#!/usr/bin/env bash
# docker/tracer/print-marker.sh — default tracer entry. Reads the
# slice-5 marker. Override the path via $OVERMIND_MARKER_PATH if
# needed.
set -eu
cat "${OVERMIND_MARKER_PATH:-/mnt/overmind/test-marker.txt}"
```

Make it executable in-repo so cloners see the right mode:

```bash
chmod +x docker/tracer/print-marker.sh
```

- [ ] **Step 5: Run to confirm green**

```bash
cargo test -p overmind --test tracer -- tracer_build_context_exists_in_repo
```

Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add docker/tracer/Dockerfile docker/tracer/print-marker.sh crates/master/tests/tracer.rs
git commit -m "$(cat <<'EOF'
Issue 6: docker/tracer/{Dockerfile,print-marker.sh}

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 11: Worker bootstrap 6→7 positional args + drift test

Spec §5.5. The bootstrap script's preflight currently rejects anything other than exactly 6 args; slice 6 adds `DOCKER_REGISTRY` as positional #7.

**Files:**
- Modify: `scripts/worker-bootstrap.sh` (header, positional-args assignments, preflight non-empty loop).
- Modify: `crates/master/tests/bootstrap.rs` (add drift test).

- [ ] **Step 1: Add the drift test**

Open `crates/master/tests/bootstrap.rs`. Find the existing `script_does_not_embed_systemd_unit` test (or similar drift tests). Add a new test at the bottom:

```rust
#[test]
fn worker_bootstrap_script_advertises_seven_positional_args() {
    // Slice 6: positional count goes 6 → 7 with DOCKER_REGISTRY at slot 7.
    // Locks the script's preflight + positional assignments against silent drift.
    let body = std::fs::read_to_string("../../scripts/worker-bootstrap.sh")
        .expect("read worker-bootstrap.sh");
    assert!(
        body.contains("if [[ $# -ne 7 ]]; then"),
        "script must require exactly 7 positional args"
    );
    assert!(
        body.contains("DOCKER_REGISTRY=\"$7\""),
        "script must assign DOCKER_REGISTRY=\"$7\""
    );
    assert!(
        body.contains("DOCKER_REGISTRY")
            && body.contains("for arg_name in WORKER_ID EXPECTED_BIN_SHA EXPECTED_UNIT_SHA EXPECTED_ENV_SHA REMOTE_TMPDIR NFS_HOST DOCKER_REGISTRY;"),
        "DOCKER_REGISTRY must be in the non-empty preflight loop"
    );
}
```

- [ ] **Step 2: Run to confirm red**

```bash
cargo test -p overmind --test bootstrap -- worker_bootstrap_script_advertises_seven_positional_args
```

Expected: FAIL — assertions on the missing `$7` and the preflight loop.

- [ ] **Step 3: Update the script header + positional assignments**

Open `scripts/worker-bootstrap.sh`. Find the header (around line 14):

```bash
if [[ $# -ne 6 ]]; then
  printf '[ERR] usage: worker-bootstrap.sh <worker-id> <bin-sha> <unit-sha> <env-sha> <remote-tmpdir> <nfs-host> (got %d args)\n' "$#" >&2
  exit 2
fi
WORKER_ID="$1"
EXPECTED_BIN_SHA="$2"
EXPECTED_UNIT_SHA="$3"
EXPECTED_ENV_SHA="$4"
REMOTE_TMPDIR="$5"
NFS_HOST="$6"
```

Replace with:

```bash
if [[ $# -ne 7 ]]; then
  printf '[ERR] usage: worker-bootstrap.sh <worker-id> <bin-sha> <unit-sha> <env-sha> <remote-tmpdir> <nfs-host> <docker-registry> (got %d args)\n' "$#" >&2
  exit 2
fi
WORKER_ID="$1"
EXPECTED_BIN_SHA="$2"
EXPECTED_UNIT_SHA="$3"
EXPECTED_ENV_SHA="$4"
REMOTE_TMPDIR="$5"
NFS_HOST="$6"
DOCKER_REGISTRY="$7"
```

- [ ] **Step 4: Extend the preflight non-empty loop**

Find (around line 96):

```bash
for arg_name in WORKER_ID EXPECTED_BIN_SHA EXPECTED_UNIT_SHA EXPECTED_ENV_SHA REMOTE_TMPDIR NFS_HOST; do
  local v="${!arg_name}"
  if [[ -z "$v" ]]; then
    log_err 0 preflight "positional arg $arg_name is empty"
    exit 1
  fi
done
```

Replace with:

```bash
for arg_name in WORKER_ID EXPECTED_BIN_SHA EXPECTED_UNIT_SHA EXPECTED_ENV_SHA REMOTE_TMPDIR NFS_HOST DOCKER_REGISTRY; do
  local v="${!arg_name}"
  if [[ -z "$v" ]]; then
    log_err 0 preflight "positional arg $arg_name is empty"
    exit 1
  fi
done
```

- [ ] **Step 5: Run to confirm green**

```bash
cargo test -p overmind --test bootstrap -- worker_bootstrap_script_advertises_seven_positional_args
```

Expected: PASS.

- [ ] **Step 6: Run shellcheck on the script (it's still parseable)**

```bash
shellcheck scripts/worker-bootstrap.sh
```

Expected: no new findings introduced by this task. Pre-existing SC2317 disables stay.

- [ ] **Step 7: Commit**

```bash
git add scripts/worker-bootstrap.sh crates/master/tests/bootstrap.rs
git commit -m "$(cat <<'EOF'
Issue 6: worker-bootstrap.sh — 7th positional DOCKER_REGISTRY

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 12: Worker bootstrap `step_03_7_docker_daemon_json`

Spec §5.5. Merges `{"insecure-registries": [<registry>]}` into the existing daemon.json via `jq`; SHA-idempotent (zero rewrites and zero `systemctl restart` when content already correct).

**Files:**
- Modify: `scripts/worker-bootstrap.sh` (add `step_03_7_docker_daemon_json` function + wire into `main`).
- Modify: `crates/master/tests/bootstrap.rs` (add drift tests for the step's structure).

- [ ] **Step 1: Write the drift tests**

Append to `crates/master/tests/bootstrap.rs`:

```rust
#[test]
fn worker_bootstrap_has_daemon_json_step() {
    let body = std::fs::read_to_string("../../scripts/worker-bootstrap.sh")
        .expect("read worker-bootstrap.sh");
    assert!(
        body.contains("step_03_7_docker_daemon_json()"),
        "missing step_03_7_docker_daemon_json"
    );
    assert!(
        body.contains("DOCKER_DAEMON_JSON=/etc/docker/daemon.json"),
        "missing DOCKER_DAEMON_JSON constant"
    );
    // jq must be the merge mechanism — preserves operator config.
    assert!(
        body.contains("jq --arg r \"$DOCKER_REGISTRY\""),
        "step must invoke jq with DOCKER_REGISTRY"
    );
    // SHA comparison must drive the restart decision.
    assert!(
        body.contains("sha256sum"),
        "step must use sha256sum for idempotency"
    );
    // Restart only on diff.
    assert!(
        body.contains("systemctl restart docker.service"),
        "step must restart docker.service on change"
    );
    // Wired into main.
    assert!(
        body.contains("step_03_7_docker_daemon_json"),
        "step must be called from main"
    );
}

#[test]
fn worker_bootstrap_runs_daemon_json_step_in_main() {
    let body = std::fs::read_to_string("../../scripts/worker-bootstrap.sh")
        .expect("read worker-bootstrap.sh");
    // The main() body has each step on its own line in invocation order.
    // step_03_7 must appear after step_03_docker_group and before
    // step_03_5_fstab_mount so the new docker.service restart precedes
    // any NFS mount work.
    let main_pos = body.find("\nmain() {").expect("main() exists");
    let main_body = &body[main_pos..];
    let group = main_body
        .find("step_03_docker_group")
        .expect("step_03_docker_group called in main");
    let daemon = main_body
        .find("step_03_7_docker_daemon_json")
        .expect("step_03_7_docker_daemon_json called in main");
    let fstab = main_body
        .find("step_03_5_fstab_mount")
        .expect("step_03_5_fstab_mount called in main");
    assert!(
        group < daemon && daemon < fstab,
        "ordering must be: docker_group < daemon_json < fstab_mount (group={group}, daemon={daemon}, fstab={fstab})"
    );
}
```

- [ ] **Step 2: Run to confirm red**

```bash
cargo test -p overmind --test bootstrap -- worker_bootstrap_has_daemon_json_step worker_bootstrap_runs_daemon_json_step_in_main
```

Expected: FAIL.

- [ ] **Step 3: Add the step function to the script**

Open `scripts/worker-bootstrap.sh`. Find `step_03_docker_group` (around line 153). Add the new step **immediately after** `step_03_docker_group()`'s closing brace (before `step_03_5_fstab_mount`):

```bash
# ===== Step 03.7: /etc/docker/daemon.json insecure-registries (Slice 6) =====
DOCKER_DAEMON_JSON=/etc/docker/daemon.json

step_03_7_docker_daemon_json() {
  CURRENT_STEP="03.7 docker-daemon-json"
  log_step 3 docker-daemon-json

  # jq is in APT_PACKAGES (already present from slice 4 step 02).
  if ! command -v jq >/dev/null 2>&1; then
    log_err 3 docker-daemon-json "jq not on PATH (apt-install step should have provided it)"
    exit 1
  fi

  local current desired current_sha desired_sha
  if [[ -s "$DOCKER_DAEMON_JSON" ]]; then
    current=$(cat "$DOCKER_DAEMON_JSON")
  else
    current='{}'
  fi
  # Merge: preserve any other operator dockerd keys (storage-driver, etc.).
  desired=$(printf '%s' "$current" | jq --arg r "$DOCKER_REGISTRY" '."insecure-registries" = [$r]')
  current_sha=$(printf '%s' "$current" | sha256sum | awk '{print $1}')
  desired_sha=$(printf '%s' "$desired" | sha256sum | awk '{print $1}')

  if [[ "$current_sha" == "$desired_sha" ]]; then
    log_skip 3 docker-daemon-json "daemon.json already correct"
    return 0
  fi

  $SUDO install -d -m 0755 -o root -g root /etc/docker
  local tmp
  tmp=$(mktemp)
  printf '%s\n' "$desired" > "$tmp"
  $SUDO install -m 0644 -o root -g root "$tmp" "$DOCKER_DAEMON_JSON"
  rm -f "$tmp"
  $SUDO systemctl restart docker.service
  log_info 3 docker-daemon-json "daemon.json updated; docker restarted"
}
```

- [ ] **Step 4: Wire the step into `main()`**

Find the `main()` function (around line 374). Insert the new call **between** `step_03_docker_group` and `step_03_5_fstab_mount`:

```bash
main() {
  step_00_preflight
  step_01_uid_check
  step_02_apt_install
  step_03_docker_group
  step_03_7_docker_daemon_json
  step_03_5_fstab_mount
  step_04_var_overmind_layout
  step_05_install_worker_binary
  step_06_etc_overmind_layout
  step_07_install_systemd_unit
  step_08_install_env_file
  step_09_daemon_reload
  step_10_enable
  step_11_start_or_restart
  step_12_verify_active
  step_13_summary
}
```

- [ ] **Step 5: Run to confirm green**

```bash
cargo test -p overmind --test bootstrap -- worker_bootstrap_has_daemon_json_step worker_bootstrap_runs_daemon_json_step_in_main
```

Expected: PASS.

- [ ] **Step 6: Shellcheck**

```bash
shellcheck scripts/worker-bootstrap.sh
```

Expected: no new findings.

- [ ] **Step 7: Commit**

```bash
git add scripts/worker-bootstrap.sh crates/master/tests/bootstrap.rs
git commit -m "$(cat <<'EOF'
Issue 6: worker-bootstrap.sh step_03_7 — daemon.json merge + SHA idempotency

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 13: Master `bootstrap.rs` passes `docker_registry` as positional #7

Spec §5.5. The master's `run_bootstrap` (in `crates/master/src/bootstrap.rs`, around lines 471–493) feeds positional args into `run_remote_script` as a `&[&str]` slice. Slice 5 added `&nfs_host` at slot 6; slice 6 appends `&docker_registry` at slot 7.

**Files:**
- Modify: `crates/master/src/bootstrap.rs` (the args-slice passed to `run_remote_script`, around line 484-491).
- Modify: `crates/master/tests/bootstrap.rs` (source-level drift test).

- [ ] **Step 1: Locate the slice**

Read `crates/master/src/bootstrap.rs` around line 470–500. The relevant block looks like:

```rust
// 7. ssh + pipe the bash script. Six positional args now (added
// nfs_host at position 6 for Slice 5).
let script_text = include_str!("../../../scripts/worker-bootstrap.sh");
let exit = run_remote_script(
    &identity,
    &worker.ssh_user,
    &worker.host,
    script_text,
    &[
        worker_id,
        &bin_sha,
        &unit_sha,
        &env_sha,
        &remote_tmpdir,
        &nfs_host,
    ],
)
.await?;
```

- [ ] **Step 2: Write the failing drift test**

The cleanest test reads `bootstrap.rs` as source text and asserts the slice includes `&docker_registry` after `&nfs_host`. This mirrors the existing slice 5 `script_does_not_embed_nfs_host` style (which also reads source text rather than calling the renderer directly).

Append to `crates/master/tests/bootstrap.rs`:

```rust
/// Slice 6: the call to `run_remote_script` must pass
/// `cfg.master.docker_registry` as the 7th positional, immediately after
/// `nfs_host`. Drift here would silently leave workers without an
/// insecure-registries entry in `/etc/docker/daemon.json` and break the
/// happy-path e2e.
#[test]
fn run_bootstrap_passes_docker_registry_after_nfs_host() {
    let src = include_str!("../src/bootstrap.rs");
    // Locate the `run_remote_script` invocation by its known prefix.
    let call_idx = src
        .find("run_remote_script(")
        .expect("run_remote_script call present");
    // Slice off enough following text to capture the positional array.
    let tail = &src[call_idx..call_idx + 2000];
    // The new positional must appear inside this region and after
    // `&nfs_host,`.
    let nfs_pos = tail
        .find("&nfs_host,")
        .expect("&nfs_host, present in positional slice");
    let reg_pos = tail
        .find("&docker_registry")
        .expect("&docker_registry present in positional slice");
    assert!(
        nfs_pos < reg_pos,
        "&docker_registry must appear AFTER &nfs_host in the positional slice (nfs={nfs_pos}, reg={reg_pos})"
    );
}
```

- [ ] **Step 3: Run to confirm red**

```bash
cargo test -p overmind --test bootstrap -- run_bootstrap_passes_docker_registry_after_nfs_host
```

Expected: FAIL — `&docker_registry present in positional slice` panics.

- [ ] **Step 4: Extend `run_bootstrap`**

Open `crates/master/src/bootstrap.rs`. Find the `let nfs_host = ...` resolution (around line 424). **Immediately after it**, add the docker_registry resolution:

```rust
let docker_registry = cfg.master.docker_registry.as_str();
```

(`cfg.master.docker_registry` is already a `String` — slice 1 schema. `validate()` already rejected empty/whitespace at config-load time, so by this point we trust the value is non-empty.)

Then update the comment + slice that calls `run_remote_script` (around line 476–491):

```rust
// 7. ssh + pipe the bash script. Seven positional args now (added
// docker_registry at position 7 for Slice 6, on top of slice 5's
// nfs_host at position 6).
let script_text = include_str!("../../../scripts/worker-bootstrap.sh");
let exit = run_remote_script(
    &identity,
    &worker.ssh_user,
    &worker.host,
    script_text,
    &[
        worker_id,
        &bin_sha,
        &unit_sha,
        &env_sha,
        &remote_tmpdir,
        &nfs_host,
        docker_registry,
    ],
)
.await?;
```

- [ ] **Step 5: Run to confirm green**

```bash
cargo test -p overmind --test bootstrap -- run_bootstrap_passes_docker_registry_after_nfs_host
```

Expected: PASS.

- [ ] **Step 6: Run the full bootstrap test suite**

```bash
cargo test -p overmind --test bootstrap
```

Expected: all pass.

- [ ] **Step 7: Commit**

```bash
git add crates/master/src/bootstrap.rs crates/master/tests/bootstrap.rs
git commit -m "$(cat <<'EOF'
Issue 6: bootstrap.rs passes docker_registry as 7th positional

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 14: install.sh extends `SERVICE_DIRS` with `/var/lib/overmind/registry`

Spec §5.2. One-line change; locks in the new dir's owner/mode via the existing step 03 loop.

**Files:**
- Modify: `scripts/install.sh` (the `SERVICE_DIRS` array).
- Modify: `crates/master/tests/cli.rs` or a new `crates/master/tests/install.rs` for the drift test. We use `cli.rs` (already exists, already tests installer-adjacent content).

- [ ] **Step 1: Write the drift test**

Append to `crates/master/tests/cli.rs`:

```rust
#[test]
fn install_sh_service_dirs_includes_registry_path() {
    let body = std::fs::read_to_string("../../scripts/install.sh").expect("read install.sh");
    assert!(
        body.contains("/var/lib/overmind/registry"),
        "install.sh must create /var/lib/overmind/registry"
    );
    // Lock that it's inside the SERVICE_DIRS array (not just a comment).
    let svc_idx = body.find("SERVICE_DIRS=(").expect("SERVICE_DIRS array");
    let close_idx = body[svc_idx..].find(')').expect("closing paren");
    let block = &body[svc_idx..svc_idx + close_idx];
    assert!(
        block.contains("/var/lib/overmind/registry"),
        "/var/lib/overmind/registry must be inside SERVICE_DIRS"
    );
}
```

- [ ] **Step 2: Run to confirm red**

```bash
cargo test -p overmind --test cli -- install_sh_service_dirs_includes_registry_path
```

Expected: FAIL.

- [ ] **Step 3: Update `SERVICE_DIRS`**

Open `scripts/install.sh`. Find `SERVICE_DIRS=(` (around line 175). Add the new entry at the bottom of the array:

```bash
SERVICE_DIRS=(
  /srv/overmind
  /srv/overmind/auth
  /srv/overmind/projects
  /srv/overmind/worktrees-meta
  /var/lib/overmind
  /var/lib/overmind/source
  /var/lib/overmind/build
  /var/lib/overmind/registry
)
```

- [ ] **Step 4: Run to confirm green**

```bash
cargo test -p overmind --test cli -- install_sh_service_dirs_includes_registry_path
```

Expected: PASS.

- [ ] **Step 5: Shellcheck**

```bash
shellcheck scripts/install.sh
```

Expected: no new findings.

- [ ] **Step 6: Commit**

```bash
git add scripts/install.sh crates/master/tests/cli.rs
git commit -m "$(cat <<'EOF'
Issue 6: install.sh SERVICE_DIRS adds /var/lib/overmind/registry

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 15: install.sh `step_10_5_default_config`

Spec §5.5bis (Codex P1 fix). Renders a localhost-defaulted `/etc/overmind/config.yaml` on first run; render-once semantics preserve operator edits across re-installs.

**Files:**
- Modify: `scripts/install.sh` (add the new step + wire into `main`).
- Modify: `crates/master/tests/cli.rs` (drift tests).

- [ ] **Step 1: Write the drift tests**

Append to `crates/master/tests/cli.rs`:

```rust
#[test]
fn install_sh_step_10_5_default_config_exists() {
    let body = std::fs::read_to_string("../../scripts/install.sh").expect("read install.sh");
    assert!(
        body.contains("step_10_5_default_config()"),
        "missing step_10_5_default_config"
    );
    assert!(
        body.contains("DEFAULT_CONFIG_DST=/etc/overmind/config.yaml"),
        "missing DEFAULT_CONFIG_DST constant"
    );
    // is-done = file exists, so operator edits aren't clobbered.
    assert!(
        body.contains(r#"is_done_10_5() { [[ -f "$DEFAULT_CONFIG_DST" ]]; }"#),
        "is_done_10_5 must short-circuit when config exists"
    );
    // root:overmind 0640 — daemon-readable, world-not-readable (rabbitmq url
    // may carry credentials).
    assert!(
        body.contains(r#"install -m 0640 -o root -g overmind"#),
        "default config must be installed with mode 0640 root:overmind"
    );
    // Required fields the master daemon will read at runtime:
    for needle in [
        r#"bind_addr: "0.0.0.0:8080""#,
        r#"nfs_export: "/srv/overmind""#,
        r#"rabbitmq_url: "amqp://localhost:5672""#,
        r#"database_url: "sqlite:///var/lib/overmind/state.db""#,
        r#"docker_registry: "localhost:5000""#,
        r#"nfs_host: "localhost""#,
        "workers: []",
    ] {
        assert!(
            body.contains(needle),
            "default config heredoc must contain `{needle}`"
        );
    }
}

#[test]
fn install_sh_step_10_5_runs_between_install_unit_and_start_service() {
    let body = std::fs::read_to_string("../../scripts/install.sh").expect("read install.sh");
    let main_pos = body.find("\nmain() {").expect("main() exists");
    let main_body = &body[main_pos..];
    let unit = main_body.find("install-unit").expect("step 10 in main");
    let cfg = main_body.find("default-config").expect("step 10.5 in main");
    let start = main_body.find("start-service").expect("step 11 in main");
    assert!(
        unit < cfg && cfg < start,
        "ordering must be: install-unit < default-config < start-service (unit={unit}, cfg={cfg}, start={start})"
    );
}
```

- [ ] **Step 2: Run to confirm red**

```bash
cargo test -p overmind --test cli -- install_sh_step_10_5
```

Expected: FAIL.

- [ ] **Step 3: Add the step function to install.sh**

Open `scripts/install.sh`. Find `step_10_install_unit()` (around line 392). **After** its closing brace (and before `# ===== Step 11`), insert:

```bash
# ===== Step 10.5: render default /etc/overmind/config.yaml (Slice 6) =====
DEFAULT_CONFIG_DST=/etc/overmind/config.yaml

is_done_10_5() { [[ -f "$DEFAULT_CONFIG_DST" ]]; }

step_10_5_default_config() {
  install -d -m 0755 -o root -g root /etc/overmind
  local tmp
  tmp="$(mktemp)"
  cat > "$tmp" <<'YAML'
# /etc/overmind/config.yaml — written by install.sh on first run.
# Edit to add workers and switch master-facing host:port
# (docker_registry, nfs_host). Re-running install.sh will NOT
# overwrite this file once it exists; delete the file and re-run to
# regenerate defaults.
master:
  bind_addr: "0.0.0.0:8080"
  nfs_export: "/srv/overmind"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/lib/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_host: "localhost"

workers: []
YAML
  install -m 0640 -o root -g overmind "$tmp" "$DEFAULT_CONFIG_DST"
  rm -f "$tmp"
  log_info "wrote default config to $DEFAULT_CONFIG_DST"
}
```

- [ ] **Step 4: Wire the step into `main()`**

Find the `main()` function (around line 451). Insert the new `step` call between `step 10 "install-unit"` and `step 11 "start-service"`:

```bash
  step 10   "install-unit"    step_10_install_unit      is_done_10
  step 10.5 "default-config"  step_10_5_default_config  is_done_10_5
  step 11   "start-service"   step_11_start             is_done_11
```

- [ ] **Step 5: Run to confirm green**

```bash
cargo test -p overmind --test cli -- install_sh_step_10_5
```

Expected: PASS (both tests).

- [ ] **Step 6: Shellcheck**

```bash
shellcheck scripts/install.sh
```

Expected: no new findings.

- [ ] **Step 7: Commit**

```bash
git add scripts/install.sh crates/master/tests/cli.rs
git commit -m "$(cat <<'EOF'
Issue 6: install.sh step_10_5_default_config — render-once /etc/overmind/config.yaml

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 16: install.sh `step_11_5_build_tracer`

Spec §5.6. Polls the registry's `/v2/_catalog` endpoint for readiness, then runs `overmind build-tracer` as the `overmind` user.

**Files:**
- Modify: `scripts/install.sh` (add the step + wire into `main`).
- Modify: `crates/master/tests/cli.rs` (drift tests).

- [ ] **Step 1: Write the drift tests**

Append to `crates/master/tests/cli.rs`:

```rust
#[test]
fn install_sh_step_11_5_build_tracer_exists() {
    let body = std::fs::read_to_string("../../scripts/install.sh").expect("read install.sh");
    assert!(
        body.contains("step_11_5_build_tracer()"),
        "missing step_11_5_build_tracer"
    );
    // Always-run semantics (docker build is cheap when cached).
    assert!(
        body.contains("is_done_11_5() { return 1; }"),
        "is_done_11_5 must always return 1 (always-run)"
    );
    // Readiness poll.
    assert!(
        body.contains("http://localhost:5000/v2/_catalog"),
        "step must poll /v2/_catalog"
    );
    // Build invoked as overmind user.
    assert!(
        body.contains("sudo -u overmind env") && body.contains("build-tracer"),
        "step must run `overmind build-tracer` as the overmind user"
    );
    // Catalog sanity check.
    assert!(
        body.contains(r#""overmind/tracer""#),
        "step must verify the catalog lists overmind/tracer"
    );
}

#[test]
fn install_sh_step_11_5_runs_between_start_service_and_finalize() {
    let body = std::fs::read_to_string("../../scripts/install.sh").expect("read install.sh");
    let main_pos = body.find("\nmain() {").expect("main() exists");
    let main_body = &body[main_pos..];
    let start = main_body.find("start-service").expect("step 11 in main");
    let build = main_body.find("build-tracer").expect("step 11.5 in main");
    let finalize = main_body.find("finalize").expect("step 12 in main");
    assert!(
        start < build && build < finalize,
        "ordering must be: start-service < build-tracer < finalize"
    );
}
```

- [ ] **Step 2: Run to confirm red**

```bash
cargo test -p overmind --test cli -- install_sh_step_11_5
```

Expected: FAIL.

- [ ] **Step 3: Add the step function**

Open `scripts/install.sh`. Find `step_11_start()` (around line 407). **After** its closing brace (and before `# ===== Step 12`), insert:

```bash
# ===== Step 11.5: build + push tracer image to local registry (Slice 6) =====
is_done_11_5() { return 1; }  # always re-run; build is cheap if image cache is warm

step_11_5_build_tracer() {
  # Wait for the master daemon's registry sidecar to be ready.
  local deadline=$((SECONDS + 30))
  until curl -fsS -o /dev/null http://localhost:5000/v2/_catalog 2>/dev/null; do
    if (( SECONDS >= deadline )); then
      log_err "registry did not become ready within 30s (overmind master daemon may have failed to start)"
      log_err "  recent journal:"
      journalctl -u overmind --no-pager -n 30 >&2 || true
      exit 1
    fi
    sleep 1
  done
  log_info "registry ready; building + pushing tracer image"

  # --config uses overmind::config::DEFAULT_CONFIG_PATH (/etc/overmind/config.yaml).
  # Step 10.5 guaranteed the file exists.
  sudo -u overmind env \
    HOME="$OVERMIND_HOME" \
    /usr/local/bin/overmind \
      build-tracer --context "${MIRROR_DIR}/docker/tracer"

  # Sanity check: the catalog now lists overmind/tracer.
  local catalog
  catalog=$(curl -fsS http://localhost:5000/v2/_catalog)
  if [[ "$catalog" != *'"overmind/tracer"'* ]]; then
    log_err "tracer push reported success but registry catalog does not list it: $catalog"
    exit 1
  fi
  log_info "tracer image is live in registry"
}
```

- [ ] **Step 4: Wire the step into `main()`**

In `main()`, insert the step between `step 11 "start-service"` and `step 12 "finalize"`:

```bash
  step 11   "start-service"   step_11_start              is_done_11
  step 11.5 "build-tracer"    step_11_5_build_tracer     is_done_11_5
  step 12   "finalize"        step_12_finalize           is_done_12
```

- [ ] **Step 5: Run to confirm green**

```bash
cargo test -p overmind --test cli -- install_sh_step_11_5
```

Expected: PASS.

- [ ] **Step 6: Shellcheck**

```bash
shellcheck scripts/install.sh
```

Expected: no new findings.

- [ ] **Step 7: Commit**

```bash
git add scripts/install.sh crates/master/tests/cli.rs
git commit -m "$(cat <<'EOF'
Issue 6: install.sh step_11_5_build_tracer — readiness poll + build

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 17: `overmind.service` `docker.service` moves to `Requires=`

Spec §5.1bis (Codex P1 fix). One-line edit; install.sh's SHA-compare picks up the change automatically.

**Files:**
- Modify: `systemd/overmind.service`.
- Modify: `crates/master/tests/cli.rs` (drift test).

- [ ] **Step 1: Write the drift test**

Append to `crates/master/tests/cli.rs`:

```rust
#[test]
fn overmind_service_requires_docker_service() {
    let body = std::fs::read_to_string("../../systemd/overmind.service")
        .expect("read overmind.service");
    let requires_line = body
        .lines()
        .find(|l| l.starts_with("Requires="))
        .expect("Requires= directive present");
    assert!(
        requires_line.contains("docker.service"),
        "Requires= must list docker.service; got: {requires_line}"
    );
    // After= keeps docker.service for ordering — slice 5 already had this.
    let after_line = body
        .lines()
        .find(|l| l.starts_with("After="))
        .expect("After= directive present");
    assert!(
        after_line.contains("docker.service"),
        "After= must keep docker.service for ordering; got: {after_line}"
    );
}
```

- [ ] **Step 2: Run to confirm red**

```bash
cargo test -p overmind --test cli -- overmind_service_requires_docker_service
```

Expected: FAIL (pre-slice-6 `Requires=` doesn't list docker.service).

- [ ] **Step 3: Edit the unit**

Open `systemd/overmind.service`. Find the `Requires=` line:

```
Requires=rabbitmq-server.service nfs-kernel-server.service
```

Replace with:

```
Requires=rabbitmq-server.service nfs-kernel-server.service docker.service
```

Leave `After=` unchanged — it already lists `docker.service`.

- [ ] **Step 4: Run to confirm green**

```bash
cargo test -p overmind --test cli -- overmind_service_requires_docker_service
```

Expected: PASS.

- [ ] **Step 5: Run the full master test suite**

```bash
cargo test -p overmind --tests
```

Expected: all pass.

- [ ] **Step 6: Commit**

```bash
git add systemd/overmind.service crates/master/tests/cli.rs
git commit -m "$(cat <<'EOF'
Issue 6: overmind.service Requires=docker.service

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 18: install.sh finalize banner — registry section

Spec §8. Adds a section to step 12's banner documenting the new private registry and the operator's external-network ACL responsibility.

**Files:**
- Modify: `scripts/install.sh` (`step_12_finalize` function).
- Modify: `crates/master/tests/cli.rs` (drift test).

- [ ] **Step 1: Write the drift test**

Append to `crates/master/tests/cli.rs`:

```rust
#[test]
fn install_sh_finalize_banner_documents_registry() {
    let body = std::fs::read_to_string("../../scripts/install.sh").expect("read install.sh");
    assert!(
        body.contains("Private registry:"),
        "finalize banner must include 'Private registry:' section"
    );
    assert!(
        body.contains("/v2/_catalog"),
        "finalize banner must point operators at the verification curl"
    );
    assert!(
        body.contains("private overlay network's ACL"),
        "finalize banner must mention operator network ACL responsibility"
    );
}
```

- [ ] **Step 2: Run to confirm red**

```bash
cargo test -p overmind --test cli -- install_sh_finalize_banner_documents_registry
```

Expected: FAIL.

- [ ] **Step 3: Extend `step_12_finalize`**

Open `scripts/install.sh`. Find `step_12_finalize()` (around line 417). The heredoc currently ends with `================================================================================`. Insert a new section **before** that closing line:

```bash
step_12_finalize() {
  local pubkey
  pubkey="$(cat "${OVERMIND_HOME}/.ssh/id_ed25519.pub")"
  cat <<EOF

================================================================================
  Overmind master is installed and running.
================================================================================

Public key (add to each worker's ~overmind/.ssh/authorized_keys):

${pubkey}

Worker setup (run on each worker host):

  sudo useradd --system --create-home --shell /bin/bash overmind
  sudo install -d -m 0700 -o overmind -g overmind /home/overmind/.ssh
  printf '%s\n' '${pubkey}' | sudo tee -a /home/overmind/.ssh/authorized_keys
  sudo chown overmind:overmind /home/overmind/.ssh/authorized_keys
  sudo chmod 0600 /home/overmind/.ssh/authorized_keys

NFS mount (run on each worker host):

  sudo apt-get install -y nfs-common
  sudo install -d -m 0755 -o root -g root /mnt/overmind
  echo '<master-host>:/srv/overmind /mnt/overmind nfs4 defaults,_netdev 0 0' \\
    | sudo tee -a /etc/fstab
  sudo mount /mnt/overmind

Private registry:
  - The master is now running a Docker registry on http://\$(hostname):5000
  - Workers bootstrapped with \`overmind bootstrap-worker <id>\` will pull the
    tracer image from this registry over your private network.
  - This registry is unauthenticated and serves plain HTTP. Restrict access
    via your private overlay network's ACL (Tailscale ACL, WireGuard peer
    list, firewall — whichever you use). To verify externally, from a host
    OUTSIDE the private network run:
        curl --connect-timeout 3 http://\$(hostname):5000/v2/_catalog
    This MUST fail with a connection timeout or refused.

================================================================================
EOF
}
```

Note the `\$(hostname)` escapes — inside the `<<EOF` (no quoted delimiter) the bash expansion would happen at heredoc-write time; we want the operator to substitute their own host. The leading `\$` keeps the literal `$(hostname)` in the output banner.

- [ ] **Step 4: Run to confirm green**

```bash
cargo test -p overmind --test cli -- install_sh_finalize_banner_documents_registry
```

Expected: PASS.

- [ ] **Step 5: Shellcheck**

```bash
shellcheck scripts/install.sh
```

Expected: no new findings.

- [ ] **Step 6: Commit**

```bash
git add scripts/install.sh crates/master/tests/cli.rs
git commit -m "$(cat <<'EOF'
Issue 6: install.sh finalize banner — registry section

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 19: `slice6_e2e.sh` Case 1 — happy path

Spec §6.2 Case 1. Follows the slice-5 pattern: **the master runs on the host** (the `overmind` user invokes the binary directly), the worker is in compose, the nfs-server is in compose. The new piece is spawning `overmind master` as a background process so the registry sidecar comes up; the test then exercises build-tracer + worker pull + --assert-nfs round-trip.

**Files:**
- Create: `scripts/test/slice6_e2e.sh`.

- [ ] **Step 1: Scaffold the script**

Create `scripts/test/slice6_e2e.sh`:

```bash
#!/usr/bin/env bash
# scripts/test/slice6_e2e.sh — opt-in Slice 6 end-to-end smoke.
#
# Skipped silently unless OVERMIND_E2E=1. Follows the slice 5 pattern:
# the master runs on the host as the `overmind` user; only the worker
# and nfs-server live in compose. The new piece is `overmind master`
# running as a background process, which brings up the registry sidecar
# and is the system-under-test for cases 2-4.
# shellcheck disable=SC2317,SC2329
set -Eeuo pipefail
shopt -s inherit_errexit
IFS=$'\n\t'

COMPOSE_FILE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/bootstrap_e2e.compose.yaml"
WORK_DIR="$(mktemp -d -t overmind-slice6-e2e.XXXXXX)"
SRV_OVERMIND="$WORK_DIR/srv-overmind"
MASTER_PID=""

log()  { printf '[slice6-e2e] %s\n' "$*" >&2; }
fail() { printf '[slice6-e2e] FAIL %s\n' "$*" >&2; exit 1; }
ok()   { printf '[slice6-e2e] OK   %s\n' "$*" >&2; }

cleanup() {
  if [[ -n "$MASTER_PID" ]] && kill -0 "$MASTER_PID" 2>/dev/null; then
    log "stopping master daemon (pid=$MASTER_PID)"
    kill -TERM "$MASTER_PID" 2>/dev/null || true
    wait "$MASTER_PID" 2>/dev/null || true
  fi
  # Best-effort: remove the registry container if the daemon's cleanup didn't run.
  sudo -u overmind docker rm -f overmind-registry >/dev/null 2>&1 || true
  sudo -u overmind docker compose -f "$COMPOSE_FILE" down -v >/dev/null 2>&1 || true
  sudo rm -rf "$WORK_DIR" 2>/dev/null || rm -rf "$WORK_DIR"
}
trap cleanup EXIT

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  log "skipped (OVERMIND_E2E != 1)"
  exit 0
fi

require() { command -v "$1" >/dev/null 2>&1 || fail "missing command: $1"; }
require docker; require ssh; require sudo; require jq; require curl

mkdir -p "$SRV_OVERMIND"
sudo -u overmind install -d -o overmind -g overmind "$WORK_DIR/registry-data"
export OVERMIND_E2E_SRV_OVERMIND="$SRV_OVERMIND"

log "building master binary"
cargo build -p overmind
OVERMIND_BIN="./target/debug/overmind"

# Use a host-port-routable address for docker_registry so the worker
# (in compose) can resolve it. host.docker.internal works on
# Linux compose if `host-gateway` is set up; we keep things simple by
# binding the registry to 0.0.0.0:5000 on the host and reaching it
# from inside the worker container via the docker0 bridge gateway.
# On Linux compose, `host.docker.internal` resolves when `extra_hosts:
# - "host.docker.internal:host-gateway"` is set on the service. For
# this harness, we rely on the worker's default route through the
# compose bridge; the registry IP for the worker is the gateway IP.
# The compose worker entrypoint will need to learn this IP via
# `ip route show default | awk '/default/ {print $3}'` then we put that
# in the config we hand to bootstrap-worker.

CFG="$WORK_DIR/overmind.yaml"
# Initial pass: docker_registry will be filled in after we know the
# gateway IP (see step 2 below).
cat > "$CFG" <<EOF
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "$SRV_OVERMIND"
  nfs_host: "nfs-server"
workers:
  - id: worker-01
    host: 127.0.0.1
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
EOF

# Override the daemon's bind-mount source via env so the temp registry
# data lives under $WORK_DIR (cleanup-friendly). Slice 6's registry
# module uses the constant /var/lib/overmind/registry by default;
# the harness needs root + this path to exist with overmind ownership.
sudo install -d -m 0750 -o overmind -g overmind /var/lib/overmind/registry

log "spawning master daemon"
sudo -u overmind "$OVERMIND_BIN" --config "$CFG" master &
MASTER_PID=$!
log "master pid=$MASTER_PID"

# Wait for the registry sidecar to be ready.
for _ in $(seq 1 30); do
  if curl -fsS -o /dev/null http://localhost:5000/v2/_catalog 2>/dev/null; then
    break
  fi
  sleep 1
done
curl -fsS -o /dev/null http://localhost:5000/v2/_catalog 2>/dev/null \
  || fail "registry never became ready on localhost:5000"
ok "registry up"

log "build-tracer pushes to localhost:5000/overmind/tracer:latest"
sudo -u overmind "$OVERMIND_BIN" --config "$CFG" build-tracer --context ./docker/tracer \
  || fail "build-tracer failed"
curl -fsS http://localhost:5000/v2/_catalog | jq -r '.repositories[]' | grep -qx 'overmind/tracer' \
  || fail "catalog does not list overmind/tracer"
ok "build-tracer pushed"

log "bringing up worker + nfs-server"
sudo -u overmind --preserve-env=OVERMIND_E2E_SRV_OVERMIND \
  docker compose -f "$COMPOSE_FILE" up -d worker nfs-server

# Wait for worker sshd + nfs marker (mirrors slice 5 e2e).
for _ in $(seq 1 30); do nc -z 127.0.0.1 2222 2>/dev/null && break; sleep 1; done
nc -z 127.0.0.1 2222 || fail "sshd never came up on 127.0.0.1:2222"
for _ in $(seq 1 60); do [[ -f "$SRV_OVERMIND/test-marker.txt" ]] && break; sleep 1; done
[[ -f "$SRV_OVERMIND/test-marker.txt" ]] || fail "nfs-server never wrote test-marker.txt"

# Find the gateway IP visible to the worker (this is the host's IP on the
# compose bridge). The default route's `via` is what we want.
GATEWAY=$(sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker \
  sh -c "ip route show default | awk '/default/ {print \$3}'")
[[ -n "$GATEWAY" ]] || fail "could not resolve compose gateway IP from worker"
log "compose gateway IP: $GATEWAY"

# Rewrite the config's docker_registry to use the gateway IP.
sed -i "s|docker_registry: \"localhost:5000\"|docker_registry: \"$GATEWAY:5000\"|" "$CFG"

log "Case 1: bootstrap worker-01 with docker_registry=$GATEWAY:5000"
sudo -u overmind "$OVERMIND_BIN" --config "$CFG" bootstrap-worker worker-01 \
  || fail "Case 1: bootstrap-worker failed"

# Verify daemon.json was written on the worker.
daemon_json=$(sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker \
  sudo cat /etc/docker/daemon.json)
echo "$daemon_json" | jq -e --arg r "$GATEWAY:5000" '."insecure-registries" | index($r)' >/dev/null \
  || fail "Case 1: worker /etc/docker/daemon.json missing $GATEWAY:5000 in insecure-registries; got: $daemon_json"

# Verify the worker can pull from the registry.
sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker \
  sudo -u overmind docker pull "$GATEWAY:5000/overmind/tracer:latest" \
  || fail "Case 1: worker docker pull failed"

# Submit a --assert-nfs job; the worker spawns the tracer container from
# the master's registry image and reads the marker.
sudo -u overmind "$OVERMIND_BIN" --config "$CFG" submit-test-job --assert-nfs worker-01 \
  || fail "Case 1: submit-test-job --assert-nfs returned non-zero"
ok "Case 1 (happy path)"
```

Mark executable:

```bash
chmod +x scripts/test/slice6_e2e.sh
```

- [ ] **Step 2: Smoke-run it (only on a host with docker + the `overmind` user + slice 4's SSH alias)**

```bash
OVERMIND_E2E=1 ./scripts/test/slice6_e2e.sh
```

Expected: `Case 1 (happy path)` printed. If the host doesn't have docker + the `overmind` user, leave verification to CI / a dev VM. Slice 4's `bootstrap_e2e.sh` runs `ensure_ssh_port_alias` to map `Host 127.0.0.1` → `Port 2222`; that needs to have run at least once before slice6_e2e.sh works (the slice 4 harness leaves the alias in `~overmind/.ssh/config` and the cleanup trap removes it only at slice 4 harness exit).

- [ ] **Step 3: Commit**

```bash
git add scripts/test/slice6_e2e.sh
git commit -m "$(cat <<'EOF'
Issue 6: slice6_e2e.sh — Case 1 happy path

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 20: `slice6_e2e.sh` Cases 2–3 (daemon.json idempotency + persistence)

Spec §6.2 Cases 2 and 3. Same harness as Case 1 — master on host, worker in compose, daemon spawned in background.

**Files:**
- Modify: `scripts/test/slice6_e2e.sh`.

- [ ] **Step 1: Append Case 2 (daemon.json idempotency)**

Open `scripts/test/slice6_e2e.sh`. Add the following **after** `ok "Case 1 (happy path)"`:

```bash
log "Case 2: daemon.json idempotency — re-bootstrap does not restart docker"

# Capture the pre-state on the worker.
pre_sha=$(sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker \
  sudo sha256sum /etc/docker/daemon.json | awk '{print $1}')
pre_start=$(sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker \
  sudo systemctl show docker --property=ActiveEnterTimestamp --value)

# Re-run bootstrap (no actual config drift — same config that produced
# the daemon.json we captured above).
sudo -u overmind "$OVERMIND_BIN" --config "$CFG" bootstrap-worker worker-01 \
  || fail "Case 2: re-bootstrap returned non-zero"

post_sha=$(sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker \
  sudo sha256sum /etc/docker/daemon.json | awk '{print $1}')
post_start=$(sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker \
  sudo systemctl show docker --property=ActiveEnterTimestamp --value)

[[ "$pre_sha" == "$post_sha" ]] \
  || fail "Case 2: daemon.json SHA changed across no-op bootstrap (pre=$pre_sha post=$post_sha)"
[[ "$pre_start" == "$post_start" ]] \
  || fail "Case 2: docker.service was restarted across no-op bootstrap (pre=$pre_start post=$post_start)"
ok "Case 2 (daemon.json idempotency)"
```

- [ ] **Step 2: Append Case 3 (registry persistence)**

```bash
log "Case 3: registry persists across master daemon restart"

# Stop the running daemon cleanly.
kill -TERM "$MASTER_PID"
wait "$MASTER_PID" 2>/dev/null || true
# Container should be gone (Task 6 stops + removes on SIGTERM).
sudo -u overmind docker ps -a --filter name=overmind-registry --format '{{.Status}}' \
  | grep -q . \
  && fail "Case 3 (pre-restart): overmind-registry container should be gone after SIGTERM"

# Respawn the daemon. Per spec D3, the data dir persists, so the
# overmind/tracer image must still be in the registry catalog
# without a re-push.
sudo -u overmind "$OVERMIND_BIN" --config "$CFG" master &
MASTER_PID=$!
for _ in $(seq 1 30); do
  curl -fsS -o /dev/null http://localhost:5000/v2/_catalog 2>/dev/null && break
  sleep 1
done
curl -fsS -o /dev/null http://localhost:5000/v2/_catalog 2>/dev/null \
  || fail "Case 3: registry never came back after daemon respawn"

# The image must still be there — without us pushing again.
curl -fsS http://localhost:5000/v2/_catalog | jq -r '.repositories[]' | grep -qx 'overmind/tracer' \
  || fail "Case 3: tracer image lost across daemon restart (catalog: $(curl -fsS http://localhost:5000/v2/_catalog))"

# And the worker can pull it (proves the image bytes really survived).
sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker \
  sudo -u overmind docker pull "$GATEWAY:5000/overmind/tracer:latest" \
  || fail "Case 3: worker pull failed after daemon restart"
ok "Case 3 (persistence)"
```

- [ ] **Step 3: Smoke-run if possible**

```bash
OVERMIND_E2E=1 ./scripts/test/slice6_e2e.sh
```

Expected: cases 1, 2, 3 all print "OK".

- [ ] **Step 4: Commit**

```bash
git add scripts/test/slice6_e2e.sh
git commit -m "$(cat <<'EOF'
Issue 6: slice6_e2e.sh — Cases 2 + 3 (idempotency + persistence)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 21: `slice6_e2e.sh` Case 4 (clean stop) + workspace gate run

Spec §6.2 Case 4. Final integration: sending SIGTERM to the master daemon removes the `overmind-registry` container with no orphans.

**Files:**
- Modify: `scripts/test/slice6_e2e.sh`.

- [ ] **Step 1: Append Case 4**

Open `scripts/test/slice6_e2e.sh`. Append (after `ok "Case 3 (persistence)"`):

```bash
log "Case 4: clean stop — daemon SIGTERM removes overmind-registry container"

kill -TERM "$MASTER_PID"
wait "$MASTER_PID" 2>/dev/null || true
MASTER_PID=""

# Container must be gone — D16 (spec §3): the daemon stops + removes
# overmind-registry on SIGTERM before exiting.
container=$(sudo -u overmind docker ps -a --filter name=overmind-registry --format '{{.Status}}')
[[ -z "$container" ]] \
  || fail "Case 4: overmind-registry container still present after SIGTERM: $container"
ok "Case 4 (clean stop)"

log "all slice6 e2e cases passed"
```

- [ ] **Step 2: Smoke-run if possible**

```bash
OVERMIND_E2E=1 ./scripts/test/slice6_e2e.sh
```

Expected: all four cases print "OK", final line "all slice6 e2e cases passed".

- [ ] **Step 3: Run the full workspace test suite as the final gate**

```bash
cargo test --workspace
```

Expected: all pass.

- [ ] **Step 4: Run shellcheck on the full bash surface**

```bash
shellcheck scripts/install.sh scripts/worker-bootstrap.sh scripts/test/slice6_e2e.sh docker/tracer/print-marker.sh
```

Expected: no new findings.

- [ ] **Step 5: Commit**

```bash
git add scripts/test/slice6_e2e.sh
git commit -m "$(cat <<'EOF'
Issue 6: slice6_e2e.sh — Case 4 (clean stop) + final gate

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

- [ ] **Step 6: Push the branch and open a PR**

```bash
git push -u origin slice-6/master-registry
gh pr create --base main --title "Issue 6: Phase 1 / Slice 6 — Master Docker registry + worker tracer pull" --body "$(cat <<'EOF'
## Summary

Implements [#6](https://github.com/Ciscodefran/overmind/issues/6). Spec: `docs/superpowers/specs/2026-05-15-phase-1-slice-6-master-registry.md`. Plan: `docs/superpowers/plans/2026-05-15-phase-1-slice-6-master-registry.md`.

- Master daemon (`overmind master`) gains its first real responsibility: runs `registry:2` on `0.0.0.0:5000` with `/var/lib/overmind/registry` bind-mounted; clean stop on SIGTERM.
- `overmind build-tracer` CLI: shells out to `docker build/push` for the new `docker/tracer/` image.
- `scripts/install.sh` step 10.5 renders a localhost-defaulted `/etc/overmind/config.yaml`; step 11.5 polls registry readiness and auto-pushes the tracer image.
- `scripts/worker-bootstrap.sh` takes a 7th positional `DOCKER_REGISTRY`; new step 03.7 merges `{"insecure-registries":[<registry>]}` into `/etc/docker/daemon.json` with SHA-idempotent docker restarts.
- `systemd/overmind.service` upgrades `docker.service` from `After=` to `Requires=`.

## Test plan

- [ ] `cargo test --workspace`
- [ ] `shellcheck scripts/install.sh scripts/worker-bootstrap.sh scripts/test/slice6_e2e.sh docker/tracer/print-marker.sh`
- [ ] `OVERMIND_DOCKER_TESTS=1 cargo test -p overmind --test registry`
- [ ] `OVERMIND_E2E=1 ./scripts/test/slice6_e2e.sh` (all 4 cases pass)

🤖 Generated with [Claude Code](https://claude.com/claude-code)
EOF
)"
```

---

## Self-review checklist (run before declaring complete)

**1. Spec coverage:** every spec section maps to a task.

| Spec section | Task(s) |
|--------------|---------|
| §1 Goal | All |
| §2 Non-goals | scope-only; no tasks |
| §3 D1 (master daemon owns lifecycle) | T3, T4, T5, T6 |
| §3 D2 (bollard binding) | T3 |
| §3 D3 (bind-mount persistence) | T4, T14 |
| §3 D4 (`docker_registry` repurposed) | T1 |
| §3 D5 (tracer image content) | T10 |
| §3 D6 (`latest` tag) | T7, T10 |
| §3 D7 (`build-tracer` shells out) | T8, T9 |
| §3 D8 (worker bootstrap 7th positional) | T11, T13 |
| §3 D9 (daemon.json merge via jq) | T12 |
| §3 D10 (SHA idempotency) | T12, T20 |
| §3 D11 (install.sh step 11.5) | T16 |
| §3 D12 (`DEFAULT_IMAGE` const → fn) | T2 |
| §3 D13 (`/var/lib/overmind/registry` dir) | T14 |
| §3 D14 (container name; no restart policy) | T3, T4 |
| §3 D15 (Requires=docker.service) | T17 |
| §3 D16 (SIGTERM cleanup ordering) | T5, T6 |
| §3 D17 (test gating) | T4, T5 |
| §3 D18 (provider-neutral language) | T15, T18 |
| §3 D19 (test-script privilege boundary) | T19, T20, T21 |
| §3 D20 (UID policy) | T14, T15 |
| §3 D21 (build-tracer exit codes) | T8, T9 |
| §3 D22 (daemon exit codes) | T6 |
| §3 D23 (default config bootstrap) | T15 |
| §3 D24 (default config contents) | T15 |
| §3 D25 (exposed_ports) | T4 |
| §4 Repository layout | All file-creating tasks |
| §5.1 registry.rs | T3, T4, T5 |
| §5.1bis systemd unit | T17 |
| §5.2 SERVICE_DIRS | T14 |
| §5.3 build-tracer CLI + tracer.rs | T7, T8, T9 |
| §5.4 tracer image | T10 |
| §5.5 worker bootstrap | T11, T12, T13 |
| §5.5bis default-config step | T15 |
| §5.6 build-tracer step | T16 |
| §5.7 default_image | T2 |
| §5.8 Cargo.toml | T3 |
| §6 Testing strategy (unit/integration/e2e) | T1–T21 throughout |
| §7 Wire compatibility | no task needed |
| §8 Operational notes / banner | T18 |
| §9 Risks | informational |

No gaps.

**2. Placeholder scan:** no "TBD", "TODO", "fill in", or unfinished code blocks. Every step has either a complete code block or a complete command.

**3. Type consistency:** function signatures match across tasks. `ensure_running(docker: &Docker) -> Result<()>`, `stop_and_remove(docker: &Docker)`, `image_tag(cfg: &MasterConfig) -> String`, `build_and_push(cfg: &MasterConfig, context: &Path) -> Result<()>`, `default_image(cfg: &MasterConfig) -> String` are stable from their first task forward.

**4. Branch + commit hygiene:** every task ends in a commit; Task 1 also creates the branch; Task 21 pushes and opens the PR.
