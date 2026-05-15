# Phase 1 / Slice 6 — Master Docker registry + worker pulls tracer image from master

**Status:** Brainstorming (awaiting user approval)
**Issue:** [#6 — Phase 1 / Slice 6: Master Docker registry (registry:2) + worker pulls tracer image from master:5000](https://github.com/Ciscodefran/overmind/issues/6)
**Parent:** PRD §16 Phase 1 (Cluster Foundation); cluster topology + bootstrap `Brainstorming.md` §5.2; config schema §15.1; container model §6
**Blocked by:** [#4](https://github.com/Ciscodefran/overmind/issues/4) (closed — Slice 4 SSH worker bootstrap), [#5](https://github.com/Ciscodefran/overmind/issues/5) (closed — Slice 5 NFS tracer marker)
**Authors:** Cisco (jsktec@gmail.com), Claude (Opus 4.7)
**Date:** 2026-05-15

---

## 1. Goal

Cut the cluster's runtime dependency on Docker Hub. After Slice 6 ships, the tracer flow pulls its image from a private `registry:2` that the master daemon runs and the workers trust over the private network. By the time this slice exits:

- `overmind master` no longer idles. On startup it ensures an `overmind-registry` container (image `registry:2`) is running on `0.0.0.0:5000`, with `/var/lib/overmind/registry` bind-mounted as the data root. On SIGTERM/SIGINT it stops and removes that container cleanly. Re-entering the daemon when the container is already running is a no-op.
- `scripts/install.sh` builds and pushes the tracer image to the master's own registry as the last installer step, so `docker pull <docker_registry>/overmind/tracer:latest` works the moment the installer finishes.
- A new `overmind build-tracer` CLI subcommand builds `docker/tracer/Dockerfile` and pushes `<docker_registry>/overmind/tracer:latest`. The installer calls this with an explicit `--context <path>` after waiting for the registry to be ready.
- Re-running `scripts/worker-bootstrap.sh` writes `/etc/docker/daemon.json` with `{"insecure-registries": ["<docker_registry>"]}` (merged into any existing config), and restarts `docker.service` only when the file content changed.
- The tracer container in the worker is created from `<docker_registry>/overmind/tracer:latest` rather than the public `busybox:latest`. The image is a thin `alpine:3` + a tiny shell entrypoint that defaults to reading `/mnt/overmind/test-marker.txt`. `Job.cmd` still wins, so existing `OVERMIND_TEST_CMD` overrides (slice 5 watchdog e2e) work unchanged.
- `cfg.master.docker_registry` keeps its name and slot but is repurposed: it is now the **host:port reachable from workers** (e.g. `master.tailnet:5000`). The example configs still ship `localhost:5000` so single-host smoke flows work.
- `install.sh` materialises a default `/etc/overmind/config.yaml` (root:overmind, `0640`) on first run if it doesn't already exist. Required so step 11.5 build-tracer has a config to read against; re-runs don't clobber operator edits.
- `systemd/overmind.service` is amended to add `docker.service` to `Requires=` (previously only in `After=`), so systemd actively pulls docker up before starting overmind and binds the lifecycles. The daemon needs docker.sock at startup; `After=` alone wasn't enough.

The Slice 1 install path, the Slice 4 bootstrap script, and the Slice 5 NFS/tracer flow stay unchanged at their seams — Slice 6 adds installer steps, one CLI verb, one image, one bollard call, and a single-line systemd unit edit; it does not rewrite any of those slices.

## 2. Non-goals (scope discipline)

- **No TLS or HTTP auth on the registry.** Phase 1's confidentiality model is "the operator's private overlay network blocks ingress from the public internet" (same as the slice 5 NFS export). The `insecure-registries` knob exists precisely so plain HTTP is acceptable inside that envelope.
- **No registry GC, retention policy, or quota.** Phase 1 has one image (`overmind/tracer`) with one tag (`latest`); storage is bounded by the build cadence (rare). Phase 2's agent image work will revisit retention.
- **No automated "outside private network" e2e test.** The AC's "Worker outside the tailnet cannot reach the registry" assertion is an operator-side network test. We document it in the install.sh finalize banner (with a copy-pasteable `curl --connect-timeout 3` from a non-tailnet host); we do not stand up a second network namespace in CI for it.
- **No daemon-side change to the assertion path.** Slice 5's `run_with_assertions` / preflight / watchdog stay byte-identical. Only the image name flowing through changes.
- **No protocol changes.** `Job` and `JobResult` are unchanged. The image string in `Job.image` is a registry-prefixed URL now, but the wire schema is identical.
- **No multi-arch tracer image.** Phase 1 is `linux/amd64` only (matches `Brainstorming.md` §5.2 OS scope). The `Dockerfile` is single-platform; we do not bring in buildx multi-platform support.
- **No real master-daemon work beyond the registry sidecar.** The daemon's responsibilities stay otherwise stub-like (`while !STOP { sleep(1s) }`). This slice ends the "Slice 1 stub" comment for the registry's sake only; AMQP/dispatcher work waits for later slices.
- **No removal or rename of the `docker_registry` config field.** Repurposing its semantics in place is the right move (existing tests/operators continue parsing it); a deprecation cycle for the old "localhost:5000" default is not warranted because no code currently reads the field.
- **No `restart=unless-stopped` policy on the registry container.** The master daemon is the lifecycle owner; if the daemon is down, the registry should also be down (clean shutdown semantics, matches the AC).
- **No macOS worker bootstrap.** Still out of scope until Phase 2d.
- **No retention or pruning of the worker's pulled tracer image.** Workers' Docker GC handles it; we don't add `docker image prune` to bootstrap.

## 3. Architectural decisions

| #   | Question                                                | Decision                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
|-----|---------------------------------------------------------|------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| D1  | Who owns the registry container lifecycle?              | `overmind master` (the master daemon). On startup the daemon ensures `overmind-registry` is running; on SIGTERM/SIGINT it stops and removes it. This makes the slice the first piece of real master-daemon logic and ends the slice-1 stub for the registry's sake. Alternatives considered: a separate `overmind-registry.service` systemd unit (cleaner separation but diverges from issue text and adds a unit to ship), or install.sh-only one-shot start (cheapest but loses "clean stop when daemon stops"). Master-daemon ownership was chosen for fidelity to the issue text and to validate the bollard integration that later slices will lean on. |
| D2  | Docker engine binding from inside the daemon?           | bollard 0.17 (already a workspace dependency, used by the worker). `Docker::connect_with_unix_defaults()` over `/var/run/docker.sock`. The master systemd unit's `User=overmind` plus `overmind` in the `docker` group (install.sh step 06.5) gives the daemon socket access. Shelling out to `docker run` was rejected because it forfeits typed errors and conflates "engine missing" with "command not found".                                                                                                                                                                  |
| D3  | Registry data persistence?                              | Bind-mount `/var/lib/overmind/registry:/var/lib/registry`. The host path is created by `install.sh` step 03 layout extension (owner `overmind:overmind`, mode `0750`). Persistence survives `systemctl restart overmind`, host reboots, and image republishes. Without it, every daemon restart would invalidate workers' pull cache only for the period until the next `build-tracer`; with it, the image survives every restart for free. Alternative (named docker volume) was rejected: bind mount is simpler to inspect/back-up, matches `/srv/overmind` and `/var/lib/overmind` ownership conventions already established by slice 1. |
| D4  | Registry URL config field?                              | Repurpose the existing `cfg.master.docker_registry: String` (slot already in `MasterSection`). New semantics: "host:port reachable from workers, e.g. `master.tailnet:5000`". Default in example configs stays `localhost:5000` so the single-host smoke flow keeps working. `validate()` rejects empty/whitespace-only values. Workers receive this value via the bootstrap positional arg path (D8). Alternatives considered: deriving from `nfs_host` + hard-coded `:5000` (two operator-facing concerns conflated into one field) and adding a new `registry_host` field (two registry-flavoured fields = confusion). |
| D5  | Tracer image source content?                            | `docker/tracer/Dockerfile` based on `FROM alpine:3` with a `print-marker.sh` script copied into `/usr/local/bin/tracer` and `CMD ["tracer"]`. The script does `set -eu; cat "${OVERMIND_MARKER_PATH:-/mnt/overmind/test-marker.txt}"`. The image's default CMD is the slice-5 assertion behaviour, but `Job.cmd` still wins on the wire — the existing OVERMIND_TEST_CMD watchdog test plus the future "echo hello" smoke path both stay functional without protocol changes. |
| D6  | Tracer image tag?                                       | `latest`, exactly per the issue text. Phase 1 has no need for content-addressed tags; `build-tracer` is the only producer and we trust the operator's mental model of "I just rebuilt". Acceptable risk: an in-cluster `docker pull` will hit the registry every run for `latest` (no digest pinning); the registry is private and small, so the bandwidth cost is negligible. |
| D7  | Build-and-push surface?                                 | New master CLI subcommand `overmind build-tracer [--context <path>]`. Shells out to `docker build -t <registry>/overmind/tracer:latest <context>` then `docker push <registry>/overmind/tracer:latest`. Default `--context` is `./docker/tracer` (relative to CWD). install.sh passes `--context "${MIRROR_DIR}/docker/tracer"` so the build is reproducible from the mirrored source. Shelling out (vs bollard image build) was chosen because Dockerfile builds via bollard's `build_image` API require packaging a tar context, which is more code than `Command::new("docker")` for zero clarity gain. |
| D8  | Worker bootstrap: how does the worker learn the URL?    | New positional arg #7 (`DOCKER_REGISTRY`) on `scripts/worker-bootstrap.sh`. Inserted after slice 5's `NFS_HOST`. Master's `bootstrap.rs` passes `cfg.master.docker_registry` verbatim. The script's preflight rejects empty/whitespace just like the other positional args. Alternative (env var via env file) was rejected: the worker bootstrap doesn't need to persist the registry URL inside `/etc/overmind/worker.env`; it only needs it to write `/etc/docker/daemon.json` during bootstrap. |
| D9  | `/etc/docker/daemon.json` write strategy?               | Merge-not-replace via `jq`. The new bootstrap step (a) reads the current file (default `{}` if missing/empty), (b) `jq --arg r "$DOCKER_REGISTRY" '."insecure-registries" = [$r]'` to compute the desired body, (c) compares SHA256 of desired vs current, (d) writes atomically (`install -m 0644 -o root -g root tmp final`) only on diff, (e) `systemctl restart docker.service` only on diff. Preserves operator's other dockerd config (e.g. `storage-driver`). Alternative (full overwrite) was rejected because it would silently clobber operator-tuned daemons. |
| D10 | daemon.json idempotency check?                          | SHA256 of the desired-body bytes vs current-file bytes. If `/etc/docker/daemon.json` is missing or empty, the SHA of an empty buffer vs the desired body always differs → write happens once. On the second invocation the SHAs match → write is skipped → docker is not restarted. AC: re-running bootstrap on a correct worker performs zero `systemctl restart`, zero file rewrites. |
| D11 | Auto-build inside install.sh?                           | Yes — new step `11.5 build-tracer` runs after `11 start-service` and before `12 finalize`. The step (a) polls `curl -fsS http://localhost:5000/v2/_catalog` up to 30 s with a 1 s sleep, (b) runs `sudo -u overmind /usr/local/bin/overmind build-tracer --config /etc/overmind/config.yaml --context "${MIRROR_DIR}/docker/tracer"`, (c) verifies the catalog now lists `overmind/tracer`. Without this, the AC `docker pull <registry>/overmind/tracer:latest` fails on a fresh install until an operator runs build-tracer manually. |
| D12 | `DEFAULT_IMAGE` in submit.rs?                           | The `pub const DEFAULT_IMAGE: &str = "busybox:latest"` becomes a `pub fn default_image(cfg: &MasterConfig) -> String` returning `format!("{}/overmind/tracer:latest", cfg.master.docker_registry)`. All callers (`submit_test_job` and the two tests in `crates/master/tests/protocol.rs`) thread the config through. The tests' hard-coded `"busybox:latest"` becomes the slice-6 image; an ignored-but-kept docstring at the function call site explains the slice-6 transition. |
| D13 | What does install.sh do about `/var/lib/overmind/registry`? | Extend `SERVICE_DIRS` to include `/var/lib/overmind/registry` (mode `0750`, owner `overmind:overmind`). The existing `is_done_03` loop already validates owner+mode; the new dir gets it for free. |
| D14 | Container name + restart policy?                        | Container name `overmind-registry` (fixed string; the daemon expects exactly one). No `RestartPolicy` on the container — the master daemon is the lifecycle owner, so docker should NOT auto-restart it. If `docker.service` restarts while the daemon is running, the daemon's startup-time idempotency loop will be re-entered on the *next* `overmind master` invocation, but during a single daemon lifetime a dropped registry container won't auto-recover. That's acceptable for Phase 1 (the master daemon doesn't auto-restart anything yet; slice 7+ will revisit). |
| D15 | Daemon startup race vs docker.service?                  | **Slice 6 amends `overmind.service`** to move `docker.service` from `After=` to `Requires=`. Pre-slice-6 the unit only had `After=network-online.target rabbitmq-server.service nfs-kernel-server.service docker.service` plus `Requires=rabbitmq-server.service nfs-kernel-server.service` — i.e. docker was *ordered before* overmind but not actively pulled up by systemd. The slice-6 daemon depends on docker.sock at startup, so the dependency is upgraded: docker.service is added to `Requires=` (binding lifecycles in both directions — if docker stops, overmind stops too, which is the correct behaviour since the registry container is unreachable without docker). The bollard connect at startup is still wrapped in an error path that exits non-zero so systemd restarts on a transient engine hiccup. |
| D16 | Daemon SIGTERM cleanup ordering?                        | On signal: (a) set `STOP`, (b) drop out of the idle loop, (c) call `stop_container("overmind-registry", timeout=10s)`, (d) `remove_container("overmind-registry", force=false)`. The 10s stop timeout matches the systemd unit's `TimeoutStopSec=30s` — leaves 20s of slack for any future stop work. `remove_container` after `stop` (vs `force=true`) avoids the in-flight risk of killing an interior process mid-write to the registry's storage backend. |
| D17 | Daemon test gating?                                     | The integration tests for the daemon's registry lifecycle live in `crates/master/tests/registry.rs` and are gated on `OVERMIND_DOCKER_TESTS=1` (matches the worker's `docker_or_skip` convention in `crates/worker/src/docker.rs`). The mockable unit pieces (URL building, image string formatting) stay in `lib.rs` and run without Docker. |
| D18 | Provider-neutral language?                              | Per `[[feedback_provider_neutral_networking]]`: spec, scripts, and example config text refer to "the master's private-network host:port" — no Tailscale/Headscale/WireGuard bake-in. The example value `master.tailnet:5000` is treated as illustrative only. |
| D19 | Test-script privilege boundary?                         | Per `[[feedback_test_scripts_use_overmind_user]]`: every new docker/ssh/scp invocation in `slice6_e2e.sh` goes through `sudo -u overmind`, matching slice 4/5 harnesses. The install.sh auto-build step runs `overmind build-tracer` as the `overmind` user. |
| D20 | UID policy?                                             | Per `[[feedback_uid_separation]]`: the registry data dir `/var/lib/overmind/registry` is owned `overmind:overmind` with the install-time allocator UID (NOT hard-coded 1000). The registry container is started by the daemon which is `User=overmind` in systemd; bollard makes the registry container's PID 1 run as root inside the container (registry:2's default), and the registry process writes to the bind mount as `overmind:overmind` on the host. UID 1000 is only relevant for the NFS marker — the registry path stays in the host-service UID world. |
| D21 | Master CLI exit codes for build-tracer?                 | `0` success; `1` runtime failure (docker build or push exited non-zero, missing Dockerfile at --context, registry unreachable); `2` usage / config error (clap parse, missing config file). Matches slice 3/4/5 policy. |
| D22 | Master daemon exit codes (new registry-lifecycle errors)? | The daemon now has new failure surfaces on startup (bollard connect, image pull for `registry:2`, container create/start). All map to exit code `1` with `tracing::error!` and a re-tryable systemd `Restart=on-failure` (already set in `overmind.service`). The clean-shutdown path on SIGTERM still exits `0`. |
| D23 | install.sh bootstraps a default `/etc/overmind/config.yaml`? | **Yes — new install.sh step `10.5 default-config` between `10 install-unit` and `11 start-service`.** Renders a minimal config to `/etc/overmind/config.yaml` if (and only if) the file is missing. Owner `root:overmind`, mode `0640` (daemon-readable, operator-editable, not world-readable since `rabbitmq_url` may carry credentials). Why this slice: pre-slice-6 install.sh never created a config file, and `bootstrap-worker` / `submit-test-job` were rare-enough operator commands that "operator must hand-place the config" was an acceptable gap. Slice 6's step `11.5 build-tracer` runs `overmind build-tracer` from install.sh itself, so the gap becomes a fresh-install failure — codex P1 review finding. The fix is to materialise a working default during install. |
| D24 | Default config contents?                                | The rendered config matches the example `config.minimal.yaml` already vendored under `crates/master/src/config.rs`'s embedded doctest. Effective body: `master.bind_addr: "0.0.0.0:8080"`, `master.nfs_export: "/srv/overmind"`, `master.rabbitmq_url: "amqp://localhost:5672"`, `master.database_url: "sqlite:///var/lib/overmind/state.db"`, `master.docker_registry: "localhost:5000"`, `master.nfs_host: "localhost"`, `workers: []`. The localhost defaults make all single-host smoke flows (master self-test, build-tracer on the master itself) work out-of-the-box. Operators editing `config.yaml` to add workers and switch the master-facing host:port keep their edits across installs (the step is is-done-if-file-exists). |
| D25 | Registry container `ExposedPorts` field?                | The bollard `Config` struct sets `exposed_ports: Some([(\"5000/tcp\", HashMap::new())].into_iter().collect())` alongside `host_config.port_bindings`. Without `exposed_ports` declared on the Config the Docker API may decline to publish the port binding (the `EXPOSE 5000` baked into `registry:2`'s Dockerfile *would* be inherited from the image, but relying on that inheritance is fragile and the official bollard examples set both). Codex P2 finding — cheap belt-and-braces. |

## 4. Repository layout (post-Slice-6)

```
overmind/
├── crates/
│   ├── master/
│   │   ├── src/
│   │   │   ├── config.rs          # docker_registry docstring updated; validate rejects empty
│   │   │   ├── main.rs            # registry lifecycle wired into run_master(); build-tracer
│   │   │   ├── registry.rs        # NEW: ensure_running, stop_and_remove
│   │   │   ├── tracer.rs          # NEW: build_and_push() — shells out to docker build/push
│   │   │   ├── submit.rs          # const DEFAULT_IMAGE → fn default_image(&cfg)
│   │   │   ├── bootstrap.rs       # passes DOCKER_REGISTRY as positional #7
│   │   │   └── nfs.rs             # unchanged
│   │   ├── tests/
│   │   │   ├── cli.rs             # build-tracer help/parse + dispatch tests
│   │   │   ├── registry.rs        # NEW: gated docker-on tests for the daemon sidecar
│   │   │   ├── tracer.rs          # NEW: build_and_push command-shape tests (no real docker)
│   │   │   ├── bootstrap.rs       # asserts new positional #7 makes it through render_remote_cmd
│   │   │   ├── config.rs          # docker_registry validation; default-still-localhost
│   │   │   └── protocol.rs        # threads cfg through default_image; existing assertions unchanged
│   │   └── Cargo.toml             # adds bollard (was worker-only)
│   └── worker/                    # unchanged
├── docker/
│   └── tracer/
│       ├── Dockerfile             # NEW: FROM alpine:3 + COPY print-marker.sh + CMD
│       └── print-marker.sh        # NEW: cat ${OVERMIND_MARKER_PATH:-/mnt/overmind/test-marker.txt}
├── scripts/
│   ├── install.sh                 # adds step 03 dir, step 11.5 build-tracer
│   ├── worker-bootstrap.sh        # adds step 03.7 daemon.json; positional count 6 → 7
│   ├── install.sh                 # adds step 10.5 default-config + step 11.5 build-tracer
│   ├── test/
│   │   ├── bootstrap_e2e.compose.yaml  # unchanged
│   │   ├── slice5_e2e.sh          # unchanged
│   │   └── slice6_e2e.sh          # NEW: opt-in OVERMIND_E2E=1, 4 cases (happy/idempotency/persistence/restart)
│   └── lib/cidr.sh                # unchanged
├── systemd/
│   ├── overmind.service           # CHANGED: docker.service moves from After= to Requires=
│   └── overmind-worker.service    # unchanged
├── docs/superpowers/specs/
│   └── 2026-05-15-phase-1-slice-6-master-registry.md   # this spec
└── Cargo.toml                     # workspace deps unchanged (bollard already present)
```

## 5. Detailed designs

### 5.1 Master daemon registry sidecar (`crates/master/src/registry.rs`, `main.rs::run_master`)

```rust
// crates/master/src/registry.rs

use anyhow::{Context, Result};
use bollard::container::{Config, CreateContainerOptions, RemoveContainerOptions, StartContainerOptions, StopContainerOptions};
use bollard::image::CreateImageOptions;
use bollard::models::{HostConfig, Mount, MountTypeEnum, PortBinding};
use bollard::Docker;
use futures_util::StreamExt;

pub const CONTAINER_NAME: &str = "overmind-registry";
pub const REGISTRY_IMAGE: &str = "registry:2";
pub const REGISTRY_DATA_HOST_PATH: &str = "/var/lib/overmind/registry";
pub const REGISTRY_DATA_CONTAINER_PATH: &str = "/var/lib/registry";
pub const REGISTRY_HOST_PORT: u16 = 5000;
pub const REGISTRY_CONTAINER_PORT: &str = "5000/tcp";
pub const STOP_TIMEOUT_SECS: i64 = 10;

/// Idempotent. Returns Ok if the registry is running after this call.
///   - inspect by name; if missing, create + start.
///   - if exists+running, no-op.
///   - if exists+stopped, start.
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
            [(REGISTRY_CONTAINER_PORT.to_string(), Some(vec![PortBinding {
                host_ip: Some("0.0.0.0".to_string()),
                host_port: Some(REGISTRY_HOST_PORT.to_string()),
            }]))]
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
    // D25: declare ExposedPorts on the Config in addition to HostConfig.PortBindings.
    // The Docker API ties port bindings to declared exposed ports; relying on the
    // image's baked-in EXPOSE 5000 is fragile.
    let exposed_ports: std::collections::HashMap<String, std::collections::HashMap<(), ()>> =
        [(REGISTRY_CONTAINER_PORT.to_string(), std::collections::HashMap::new())]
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
            Some(CreateContainerOptions { name: CONTAINER_NAME.to_string(), platform: None }),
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
    let opts = CreateImageOptions { from_image: image.to_string(), ..Default::default() };
    let mut stream = docker.create_image(Some(opts), None, None);
    while let Some(chunk) = stream.next().await {
        chunk.with_context(|| format!("pulling {image}"))?;
    }
    Ok(())
}

/// Best-effort: stop with timeout, then remove. Errors are logged, not propagated:
/// the daemon's SIGTERM path must not block on docker engine misbehaviour.
pub async fn stop_and_remove(docker: &Docker) {
    if let Err(e) = docker
        .stop_container(CONTAINER_NAME, Some(StopContainerOptions { t: STOP_TIMEOUT_SECS }))
        .await
    {
        // 304 = already stopped; 404 = already gone — both ok.
        let benign = matches!(
            &e,
            bollard::errors::Error::DockerResponseServerError { status_code: 304 | 404, .. }
        );
        if !benign {
            tracing::warn!("stopping overmind-registry: {e:#}");
        }
    }
    if let Err(e) = docker
        .remove_container(
            CONTAINER_NAME,
            Some(RemoveContainerOptions { force: false, ..Default::default() }),
        )
        .await
    {
        let benign = matches!(
            &e,
            bollard::errors::Error::DockerResponseServerError { status_code: 404, .. }
        );
        if !benign {
            tracing::warn!("removing overmind-registry: {e:#}");
        }
    }
}

```

**No Rust-side readiness helper.** install.sh polls `/v2/_catalog` via `curl` (§5.6); no other in-tree code needs to wait on the registry's HTTP endpoint in this slice, so we don't add a `reqwest`-based helper. If a future slice adds Rust callers that need the wait, that slice will add the helper alongside its caller.

```rust
// crates/master/src/main.rs (relevant excerpts only)

fn run_master() -> ExitCode {
    eprintln!("[overmind master] starting (version {VERSION})");
    install_signal_handlers();

    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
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

        while !STOP.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(1000)).await;
        }

        eprintln!("[overmind master] received shutdown signal, stopping overmind-registry");
        overmind::registry::stop_and_remove(&docker).await;
        eprintln!("[overmind master] clean exit");
        ExitCode::SUCCESS
    })
}
```

**Why `block_on(async{ ... })` instead of `#[tokio::main]`:** the rest of the master CLI surface (`status`, `submit-test-job`, `bootstrap-worker`, `reset-nfs-marker`) is dispatch-from-`main`; each verb builds its own runtime. Keeping `run_master` symmetric avoids a refactor that's irrelevant to this slice.

**Why the daemon stays single-threaded:** the existing `Builder::new_current_thread()` pattern from `submit-test-job`/`bootstrap-worker` is reused for consistency and to avoid surprising thread-count growth on the master. Multi-threading the daemon is a slice-7+ question (heartbeat fan-in).

### 5.1bis `systemd/overmind.service` change (D15)

```
[Unit]
Description=Overmind master daemon
Documentation=https://github.com/Ciscodefran/overmind
After=network-online.target rabbitmq-server.service nfs-kernel-server.service docker.service
Wants=network-online.target
Requires=rabbitmq-server.service nfs-kernel-server.service docker.service  # CHANGED — docker.service added
```

One-line change: `docker.service` moves from being only in `After=` to also being in `Requires=`. Systemd ordering already guarantees overmind starts *after* docker; with the new `Requires=`, systemd actively *pulls docker up* if it isn't running, and binds the lifecycles (docker stop → overmind stop). Both directions are correct: the slice-6 daemon's first action is a bollard connect to `/var/run/docker.sock`; if docker is down, the daemon cannot ensure the registry sidecar.

Install.sh's `step_10_install_unit` already SHA-compares the source unit against the installed one, so the existing diff path picks this up automatically. `step_11_start` already restarts the service on unit change. No additional install.sh wiring needed for this part.

### 5.2 Registry data dir (`scripts/install.sh`)

```bash
# install.sh — extend SERVICE_DIRS
SERVICE_DIRS=(
  /srv/overmind
  /srv/overmind/auth
  /srv/overmind/projects
  /srv/overmind/worktrees-meta
  /var/lib/overmind
  /var/lib/overmind/source
  /var/lib/overmind/build
  /var/lib/overmind/registry   # NEW (slice 6)
)
```

No changes to `is_done_03`/`step_03_dirs` logic — the loop already validates `overmind:overmind 750` for every entry.

### 5.3 `overmind build-tracer` CLI (`crates/master/src/main.rs`, `crates/master/src/tracer.rs`)

```rust
// crates/master/src/main.rs (additions)

#[derive(Debug, Subcommand)]
enum Commands {
    /* …existing… */
    /// Build docker/tracer/Dockerfile and push to <docker_registry>/overmind/tracer:latest.
    /// Run once after install (or any time you want to refresh the tracer image).
    BuildTracer {
        /// Path to the build context (must contain Dockerfile).
        #[arg(long, value_name = "PATH", default_value = "./docker/tracer")]
        context: std::path::PathBuf,
    },
}

// …match arm…
Some(Commands::BuildTracer { context }) => run_build_tracer(&cli.config, &context),

fn run_build_tracer(config_path: &std::path::Path, context: &std::path::Path) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => { let _ = writeln!(io::stderr(), "{e}"); return ExitCode::from(2); }
    };
    match overmind::tracer::build_and_push(&cfg, context) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => { let _ = writeln!(io::stderr(), "error: build-tracer failed: {e:#}"); ExitCode::from(1) }
    }
}
```

```rust
// crates/master/src/tracer.rs

use anyhow::{bail, Context, Result};
use std::path::Path;
use std::process::Command;

use crate::config::MasterConfig;

pub fn image_tag(cfg: &MasterConfig) -> String {
    format!("{}/overmind/tracer:latest", cfg.master.docker_registry)
}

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

**Why shell out:** `docker build` from `Command` is ten lines and inherits stdout/stderr cleanly; bollard's `build_image` would require tar-packing the context. The tradeoff (no typed bollard errors) is fine because `build-tracer` is a one-shot operator verb, not a daemon code path.

### 5.4 Tracer image (`docker/tracer/Dockerfile`, `docker/tracer/print-marker.sh`)

```dockerfile
# docker/tracer/Dockerfile
FROM alpine:3
# `bash` keeps print-marker.sh portable with `set -eu`; `coreutils`
# guarantees `cat` semantics if alpine ever swaps in busybox-only.
RUN apk add --no-cache bash coreutils
COPY print-marker.sh /usr/local/bin/tracer
RUN chmod +x /usr/local/bin/tracer
CMD ["tracer"]
```

```bash
#!/usr/bin/env bash
# docker/tracer/print-marker.sh — default tracer entry. Reads the slice-5 marker.
# Override the path via $OVERMIND_MARKER_PATH if needed.
set -eu
cat "${OVERMIND_MARKER_PATH:-/mnt/overmind/test-marker.txt}"
```

**Image size:** `alpine:3` ≈ 8 MiB compressed; `bash` + `coreutils` adds ~2 MiB. Under 12 MiB total. Comfortably below the network cost of `busybox:latest` from Docker Hub on a cold pull.

**Why CMD, not ENTRYPOINT:** `Job.cmd` is a complete argv. Docker's `CMD` is overridden when an external `cmd` is supplied; `ENTRYPOINT` would prefix it. The master keeps total control — including for the slice-5 `OVERMIND_TEST_CMD` watchdog scenario.

### 5.5 Worker bootstrap (`scripts/worker-bootstrap.sh`, `crates/master/src/bootstrap.rs`)

**Positional args 6 → 7:**

```bash
# scripts/worker-bootstrap.sh — header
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
DOCKER_REGISTRY="$7"   # NEW
```

**Preflight validation:** extend the existing arg-non-empty loop to include `DOCKER_REGISTRY`.

**New step 03.7 daemon.json** (after step 03 `docker-group`, before step 03.5 `fstab-mount`):

```bash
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

**Why before step 03.5 fstab-mount:** the docker restart is the cheapest disruption point of the bootstrap — NFS mount + binary install + service start all come after. Doing daemon.json early means the new docker config is live for any later step that happens to hit the engine.

**Bootstrap orchestrator (`crates/master/src/bootstrap.rs`):**

```rust
// crates/master/src/bootstrap.rs — render_remote_cmd (existing) updated
// to append cfg.master.docker_registry as the 7th positional.

let remote_cmd = format!(
    "bash -s -- {wid} {bin} {unit} {env} {tmp} {nfs} {registry}",
    wid = shell_quote(&worker_id),
    bin = shell_quote(&bin_sha),
    unit = shell_quote(&unit_sha),
    env = shell_quote(&env_sha),
    tmp = shell_quote(&remote_tmpdir),
    nfs = shell_quote(&cfg.master.nfs_host.as_deref().unwrap_or("")), // existing slice-5 path
    registry = shell_quote(&cfg.master.docker_registry),              // NEW
);
```

The `docker_registry` value is required (slice 1 schema enforces it as `String`, not `Option`), so no extra `MissingDockerRegistry` error variant is needed in `BootstrapError` — the field is always present, and `validate()` rejects empty/whitespace bodies (D4).

**Drift guard:** the `script_does_not_embed_systemd_unit` test in `crates/master/tests/bootstrap.rs` is unaffected (the new step does not touch the unit). Add a new drift test: `worker_bootstrap_passes_docker_registry_as_seventh_positional` to lock the order in.

### 5.5bis install.sh step 10.5 (default config, D23/D24)

The pre-slice-6 installer never created `/etc/overmind/config.yaml`; subsequent operator commands (`bootstrap-worker`, `submit-test-job`) failed loudly on a missing config, which was tolerable as a manual prerequisite. Slice 6's `step 11.5 build-tracer` runs `overmind build-tracer` from inside install.sh, so a fresh install needs a config in place by then or the installer aborts. The fix is a new step that renders a minimal, localhost-defaulted config the first time install.sh runs:

```bash
# scripts/install.sh — between step_10_install_unit and step_11_start
DEFAULT_CONFIG_DST=/etc/overmind/config.yaml

is_done_10_5() { [[ -f "$DEFAULT_CONFIG_DST" ]]; }

step_10_5_default_config() {
  install -d -m 0755 -o root -g root /etc/overmind
  local tmp
  tmp="$(mktemp)"
  cat > "$tmp" <<'YAML'
# /etc/overmind/config.yaml — written by install.sh on first run.
# Edit to add workers and switch master-facing host:port (docker_registry,
# nfs_host). Re-running install.sh will NOT overwrite this file once it
# exists; delete the file and re-run to regenerate defaults.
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

main() {
  # …
  step 10   "install-unit"    step_10_install_unit    is_done_10
  step 10.5 "default-config"  step_10_5_default_config is_done_10_5
  step 11   "start-service"   step_11_start           is_done_11
  # …
}
```

**Why is-done = "file exists" (not content-compare):** operators edit the config to add workers. We must NOT clobber their edits on re-install. The semantics are exactly "render-once unless removed". If the operator wants to regenerate defaults, they delete the file and re-run install.sh.

**Why `root:overmind 0640`:** the master daemon (`User=overmind`) needs to read the config; root needs to edit it; everyone else does not need to see `rabbitmq_url` (which can carry credentials per the slice 4 follow-up issue 14 work). Matches the security boundary established by the slice 4 `/etc/overmind/worker.env` mode (0600 root:root) without going to the more restrictive 0600 — the master daemon needs read access.

**Localhost defaults rationale:** `docker_registry: "localhost:5000"` makes step 11.5 build-tracer work end-to-end on a fresh single-host install (the master pushes to its own registry over loopback). Operators add workers and switch the host:port to their private-network FQDN as a post-install edit. The example `config.minimal.yaml` example body in `crates/master/src/config.rs` should be kept in sync with this default, so the test fixtures match the operator's reality.

### 5.6 install.sh step 11.5 (auto-build)

```bash
# scripts/install.sh — between step_11_start and step_12_finalize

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
  # If the operator hasn't placed a config there yet, build-tracer exits 2 with a
  # clear error.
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

main() {
  # …
  step 11   "start-service"  step_11_start          is_done_11
  step 11.5 "build-tracer"   step_11_5_build_tracer is_done_11_5
  step 12   "finalize"       step_12_finalize       is_done_12
  # …
}
```

**Why `is_done_11_5` always returns 1 (forces re-run):** the existing `docker build` is content-aware — when the Dockerfile and script haven't changed it short-circuits via the layer cache (sub-second). `docker push` is similarly cheap when the layers are already in the registry. So "re-run every install" is cheap and provides a useful repair semantic if the registry ever lost the image. Alternative (skip when the catalog already lists `overmind/tracer`) was rejected because it would skip rebuilds after operators edited the Dockerfile/script.

**Why no explicit `--config` flag:** the CLI's `--config` already defaults to `overmind::config::DEFAULT_CONFIG_PATH` (`/etc/overmind/config.yaml`), which step 10.5 (D23) guarantees exists. If the operator deleted the config between step 10.5 and step 11.5 (unlikely; would require interrupting and editing in-between), `build-tracer` exits `2` with a clear "config not found" error and step 11.5 surfaces that exit code.

### 5.7 `submit.rs` and `default_image` (`crates/master/src/submit.rs`)

```rust
// crates/master/src/submit.rs

// REMOVE:
// pub const DEFAULT_IMAGE: &str = "busybox:latest";

// ADD:
/// Default image for the tracer flow. Resolves from the master's
/// configured registry. Slice 6: replaces the hard-coded `busybox:latest`.
pub fn default_image(cfg: &MasterConfig) -> String {
    format!("{}/overmind/tracer:latest", cfg.master.docker_registry)
}
```

Call sites:
- `submit_test_job(...)` (existing): replace `image: DEFAULT_IMAGE.to_string()` with `image: default_image(cfg)`.
- `crates/master/tests/protocol.rs` (existing): tests construct `Job` literals with `image: "busybox:latest"`. The tests do not need to flip to the registry-prefixed string for their assertion semantics (they only assert wire encoding/decoding), so we **keep them on `"busybox:latest"` as test fixtures**. The slice-2 docstring comment changes from "Hard-coded image for Slice 2" to "Test fixture; production resolves via `default_image(cfg)` (slice 6)".

**Why a function, not a const fn:** `format!` is not const. A `LazyLock<String>` would need config-at-init, which the codebase doesn't have. A plain function is the smallest move.

**The OVERMIND_TEST_CMD env path (`submit.rs`) is unchanged.** It overrides the `cmd` field, not the `image`. Slice-5 e2e Case 3 (NFS unreachable mid-job) continues to work because the long-running command lands inside the new alpine-based tracer image, and `sh` exists there too.

### 5.8 Master Cargo.toml (`crates/master/Cargo.toml`)

```toml
[dependencies]
# …existing…
bollard.workspace = true   # NEW for the master (worker already depends on it)
```

`bollard` is already in `workspace.dependencies` (used by the worker). Adding it to the master crate is a one-line addition. No new workspace dep.

## 6. Testing strategy

### 6.1 Layered tests

| Layer | Location | What it asserts | Gate |
|-------|----------|-----------------|------|
| Unit  | `crates/master/src/registry.rs::tests` | URL formatting, container name constant stability, pull-if-missing logic shape | Always runs |
| Unit  | `crates/master/src/tracer.rs::tests` | `image_tag` formatter; `build_and_push` rejects missing Dockerfile | Always runs |
| Unit  | `crates/master/src/submit.rs::tests` | `default_image(cfg)` returns `<registry>/overmind/tracer:latest` | Always runs |
| Unit  | `crates/master/tests/config.rs` | `validate()` rejects empty/whitespace `docker_registry`; example configs still load | Always runs |
| Unit  | `crates/master/tests/bootstrap.rs` | `worker_bootstrap_passes_docker_registry_as_seventh_positional`; `render_remote_cmd_quotes_special_chars_in_docker_registry` | Always runs |
| Unit  | `crates/master/tests/cli.rs` | `build-tracer --help`, `build-tracer` parses `--context`, exits 2 on missing config | Always runs |
| Bash unit | `scripts/test/worker_bootstrap_daemon_json.sh` (NEW) | Mock filesystem: existing daemon.json with `storage-driver` is preserved; idempotency on repeat run; new-file path | `OVERMIND_BASH_TESTS=1` |
| Integration | `crates/master/tests/registry.rs` (NEW) | `ensure_running` is idempotent; `stop_and_remove` is graceful; data dir bind-mount survives container recreate | `OVERMIND_DOCKER_TESTS=1` |
| E2E   | `scripts/test/slice6_e2e.sh` (NEW) | 4 cases below | `OVERMIND_E2E=1` |
| Smoke | `scripts/test/smoke.sh` | Update: `busybox:latest` references → tracer image | Always runs (locally) |

### 6.2 E2E cases (`scripts/test/slice6_e2e.sh`)

**Case 1 (happy path):**
1. `docker compose -f bootstrap_e2e.compose.yaml up -d` (master + worker + nfs-server).
2. From master container, run `install.sh` (steps 00–11.5 — adds the auto-build).
3. From a separate non-tailnet helper container on the compose network, attempt `curl --connect-timeout 3 http://master:5000/v2/_catalog` — should succeed (helper is on the same compose network, so this is "inside private network" by construction; we cannot test "outside" in compose without a separate network namespace, and that's deferred per non-goal §2).
4. From worker, `sudo -u overmind docker pull master:5000/overmind/tracer:latest` — succeeds.
5. From master, `overmind submit-test-job --assert-nfs worker-01` — succeeds with marker round-trip.
6. `docker inspect $(docker ps -lq) | jq '.[0].Config.Image'` on the worker — shows `master:5000/overmind/tracer:latest`.

**Case 2 (daemon.json idempotency):**
1. After Case 1's bootstrap.
2. Capture `sha256sum /etc/docker/daemon.json` on the worker.
3. Capture `systemctl show docker --property=ActiveEnterTimestamp`.
4. Re-run `overmind bootstrap-worker worker-01`.
5. Assert `sha256sum` unchanged AND `ActiveEnterTimestamp` unchanged (no restart).

**Case 3 (registry persistence across daemon restart):**
1. After Case 1.
2. `systemctl restart overmind` on the master.
3. Wait for the master daemon's registry sidecar to be ready (poll `/v2/_catalog`).
4. From worker, repeat `docker pull master:5000/overmind/tracer:latest` — succeeds (image still in registry; not re-pushed in between).

**Case 4 (clean stop):**
1. After Case 1.
2. `systemctl stop overmind` on master.
3. Assert `docker ps -a --filter name=overmind-registry --format '{{.Status}}'` returns nothing (container removed).
4. `systemctl start overmind`.
5. Assert the container is back and the image is still there (persistence).

### 6.3 Smoke updates

`scripts/test/smoke.sh` line 62 references "first run if busybox:latest still needs pulling". Update to mention the master-hosted tracer image, and add a step that explicitly verifies `docker pull <docker_registry>/overmind/tracer:latest` works on the worker.

### 6.4 Drift guards

Add to `crates/master/tests/bootstrap.rs`:

```rust
#[test]
fn worker_bootstrap_script_advertises_seven_positional_args() {
    let body = include_str!("../../../scripts/worker-bootstrap.sh");
    // Locks the script's preflight against silent arity drift.
    assert!(body.contains("if [[ $# -ne 7 ]]; then"));
    assert!(body.contains("DOCKER_REGISTRY=\"$7\""));
}
```

And `crates/master/tests/protocol.rs` keeps its existing `Job` literals with `"busybox:latest"` (test fixtures, not slice-6 semantics). A new unit test in `submit.rs` exercises `default_image(cfg)` to lock the format.

## 7. Wire compatibility

There is no protocol change in this slice. The image string in `Job.image` is opaque to the JSON schema. A pre-slice-6 worker receiving a slice-6 Job with `image = "master.tailnet:5000/overmind/tracer:latest"` and `insecure-registries` already configured (because slice-6 bootstrap ran) would pull and run the image normally. A pre-slice-6 worker WITHOUT `insecure-registries` would fail to pull with a TLS error — that is the intended failure mode for "worker hasn't been re-bootstrapped after slice 6 lands". `bootstrap-worker` is the migration path.

Phase 1 has exactly one in-tree worker, so this wire-compat story is more about future operators than current code paths.

## 8. Operational notes (banner / docs)

`install.sh` step 12 finalize banner gets a new section:

```
Private registry:
  - The master is now running a Docker registry on http://<this-host>:5000
  - Workers bootstrapped with `overmind bootstrap-worker <id>` will pull the
    tracer image from this registry over your private network.
  - This registry is unauthenticated and serves plain HTTP. Restrict access
    via your private overlay network's ACL (Tailscale ACL, WireGuard peer
    list, firewall — whichever you use). To verify externally, from a host
    OUTSIDE the private network run:
        curl --connect-timeout 3 http://<this-host>:5000/v2/_catalog
    This MUST fail with a connection timeout or refused.
```

## 9. Risks and open questions

| #  | Risk / Question                                                              | Mitigation                                                                                                                                                                                                                                                                                                                                                                          |
|----|------------------------------------------------------------------------------|-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| R1 | Master daemon needs docker.sock access; `User=overmind` + docker group only takes effect on login. | Install.sh step 06.5 (docker-group) runs `usermod -aG docker overmind`; the master systemd unit's `Type=simple` + `User=overmind` re-evaluates group membership on each unit start. Verified manually during install. Add an integration test that `overmind master` started under systemd can call `docker version` via bollard. |
| R2 | Registry sidecar leaks bind-mount data if operator manually `docker rm -f overmind-registry`. | The bind mount is the *persistence layer* — operator removing the container doesn't lose data. The daemon will recreate the container on next restart and remount the same bind. Document this in the operational notes. |
| R3 | `docker push` from install.sh requires the operator's master to have a config at `/etc/overmind/config.yaml`. | Addressed by D23 / §5.5bis — install.sh step 10.5 renders a localhost-defaulted config the first time install.sh runs. Operators editing the config keep their changes (the step is is-done-if-file-exists). |
| R4 | Operator with a pre-existing `/etc/docker/daemon.json` containing `insecure-registries` (different list). | The merge in step 03.7 overwrites the `insecure-registries` key entirely (`."insecure-registries" = [$r]`). Operators wanting multiple insecure registries need to add them post-bootstrap. Document this in the finalize banner and the worker-bootstrap.sh comment. |
| R5 | `latest` tag means `docker pull` always re-hits the registry (no caching by digest). | Acceptable for Phase 1 (small image, private network). Phase 2 should pin by digest. Note in the spec; not changed in slice 6. |
| R6 | New 7-arg signature on `worker-bootstrap.sh` breaks any external caller. | The only caller is `overmind bootstrap-worker`, which is in-tree. No external operator surface exists. The script's preflight rejects 6-arg calls with a clear error mentioning the new positional. |
| R7 | bollard image pull for `registry:2` happens at daemon startup if missing — could be slow on a fresh master. | Install.sh step 01 has already installed `docker.io` and step 06 started `docker.service`. The `registry:2` image is small (~25 MiB). On a fresh install with no Docker Hub cache the pull is ~3 s; on subsequent restarts it's instant. The daemon's startup error path (D22) covers pull failures with a clear `tracing::error!`. |
| R8 | If master daemon crashes and systemd restarts it, the registry container may briefly be stopped + recreated between the SIGTERM cleanup and the next `ensure_running`. | Acceptable. The registry is for cluster-internal tracer pulls only; a few-second outage during a master restart is benign. If we ever need higher availability we can drop the SIGTERM-time cleanup (leave the container running) and trust the daemon to inspect-and-attach on restart. |

## 10. References

- Issue 6 body (Phase 1 / Slice 6) — `https://github.com/Ciscodefran/overmind/issues/6`
- `Brainstorming.md` §5.2 cluster topology, §15.1 config schema (`docker_registry: "localhost:5000"` example), §6 container model
- Slice 5 spec (`docs/superpowers/specs/2026-05-15-phase-1-slice-5-nfs-tracer-marker.md`) — the immediately preceding slice; this spec inherits its `nfs_host`, watchdog, marker conventions.
- Slice 4 spec (`docs/superpowers/specs/2026-05-13-phase-1-slice-4-ssh-worker-bootstrap.md`) — the original bootstrap step orchestration that we extend.
- Slice 1 spec (`docs/superpowers/specs/2026-05-09-master-self-install-design.md`) — install.sh step ordering precedent.
- bollard 0.17 docs — `https://docs.rs/bollard/0.17/bollard/`
- Docker registry v2 image — `https://hub.docker.com/_/registry`
- Memory: `[[feedback_provider_neutral_networking]]`, `[[feedback_uid_separation]]`, `[[feedback_test_scripts_use_overmind_user]]`
