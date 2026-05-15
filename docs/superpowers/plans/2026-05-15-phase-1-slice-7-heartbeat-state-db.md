# Phase 1 / Slice 7 — Structured worker heartbeat + master state DB Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Turn the worker→master signal from "I just finished a job" into a continuous health channel. Every worker publishes a structured JSON heartbeat to AMQP topic `worker.{id}.state` every 10 s; the master daemon persists each payload into SQLite at `/var/lib/overmind/state.db`, marks rows `stale=true` when no heartbeat has arrived in 30 s, and exposes the workers table via a rewritten `overmind status` CLI.

**Architecture:** Two new modules on each side. **Master:** `state.rs` (rusqlite-backed `StateStore` with v1 schema, `open` / `open_read_only` split, `upsert_worker`, `mark_stale`, `list_workers`) + `heartbeat.rs` (lapin consumer task + reaper task). `run_master()` now loads config, opens AMQP + SQLite + spawns the two tasks, and idles. **Worker:** `heartbeat.rs` (sysinfo-backed payload assembler + lapin publisher task) + a `tokio::sync::watch<Vec<LaneState>>` channel that the delivery handler updates around each job. AMQP topology adds one topic exchange `overmind.state` + one master queue `master.heartbeats` (TTL'd + bounded), declared idempotently on both sides. `overmind status` is rewritten to query the workers table; old YAML-dump behaviour moves to `overmind config show`. `systemd/overmind.service` gains `UMask=0027` so SQLite + its WAL/SHM peers land at 0640.

**Tech Stack:** Rust 2021, tokio (current-thread runtime on master, multi-thread on worker), clap v4 (derive), lapin 2 (AMQP), bollard 0.17 (unchanged — registry sidecar from Slice 6), **rusqlite 0.31 (bundled)** + **sysinfo 0.30** (new workspace deps), serde / serde_json (already present), bash for the e2e harness.

**Spec:** `docs/superpowers/specs/2026-05-15-phase-1-slice-7-heartbeat-state-db.md`

---

## Working assumptions for the implementer

- Branch: create `slice-7/heartbeat-state-db` off `main`. Each task ends in a commit on this branch.
- TDD style follows Slices 2–6: red commits compile but the new tests fail at runtime. Red commit messages include `(TDD red)`; the matching green commit drops the tag. For shell-only steps, TDD red is satisfied by a Rust drift test that asserts the script's content has been updated; the green commit edits the script.
- `cargo test -p overmind <filter>` for master-side iteration; `cargo test -p overmind-worker <filter>` for worker-side iteration. Run `cargo test --workspace` only at task boundaries.
- All new Rust unit/integration tests are hermetic — they MUST run without Docker, without an installed config, without a broker, and without root. SQLite tests use `tempfile::NamedTempFile`. Broker-touching tests stay out of unit scope; they live in `scripts/test/slice7_e2e.sh` (opt-in via `OVERMIND_E2E=1`).
- Pure helpers are extracted so units stay testable: `parse_worker_id_from_routing_key`, `select_disk_mount`, `format_heartbeat_for_status`, `build_heartbeat_payload`. The lapin glue in `run_ingestor` / `HeartbeatTask::run` stays thin and is exercised only via the e2e harness.
- New workspace dependencies (`rusqlite`, `sysinfo`) are added to `[workspace.dependencies]` once, then `.workspace = true` in each crate that uses them. `rusqlite` is bundled (no `libsqlite3-dev` requirement).
- `thiserror` is NOT added — `StoreError` uses the project's hand-rolled `Display` + `Error` + `From` pattern (matches `crates/master/src/config.rs`'s `ConfigError`).
- `chrono`, `serde`, `serde_json`, `tempfile`, `tokio`, `lapin`, `futures-util`, `anyhow`, `tracing`, `clap` are all already in `[workspace.dependencies]` — no version bumps needed.
- `tokio` is `features = ["full"]` in the workspace, so `tokio::time::interval`, `tokio::sync::watch`, `tokio::sync::Mutex`, `tokio::task::spawn_blocking`, and `tokio::time::pause` are all available.
- For Phase 1, the worker has exactly 1 lane (`basic_qos=1`). The plan models it as `Vec<LaneState>` of length 1, future-proof for Phase 2c.

---

## File map

**Create:**
- `crates/master/src/state.rs` — `StateStore`, `StoreError`, `resolve_sqlite_path`, `MIGRATIONS`, `run_migrations` (Tasks 5–9).
- `crates/master/src/heartbeat.rs` — `run_ingestor`, `run_reaper`, `parse_worker_id_from_routing_key` (Tasks 11–12).
- `crates/master/tests/heartbeat_db.rs` — migrations + upsert + reaper + mode tests (Tasks 6, 8, 9, 7 partial).
- `crates/master/tests/heartbeat_concurrent.rs` — WAL stress test (Task 10).
- `crates/master/tests/status_cli.rs` — text + JSON formatters; missing-DB exit-2 contract (Task 14).
- `crates/worker/src/heartbeat.rs` — `HeartbeatTask`, `build_heartbeat_payload`, `select_disk_mount` (Task 17).
- `crates/worker/tests/heartbeat_publisher.rs` — cadence + transitions + shutdown + disk-deepest (Task 20).
- `scripts/test/slice7_e2e.sh` — opt-in `OVERMIND_E2E=1`; 4 cases (Tasks 21–23).

**Modify:**
- `Cargo.toml` — add `rusqlite` + `sysinfo` to `[workspace.dependencies]` (Task 1).
- `crates/master/Cargo.toml` — add `rusqlite.workspace = true` (Task 1).
- `crates/worker/Cargo.toml` — add `sysinfo.workspace = true` (Task 1).
- `crates/master/src/lib.rs` — `pub mod heartbeat; pub mod state;` (Tasks 5, 11).
- `crates/master/src/config.rs` — `HeartbeatConfig` struct + `MasterSection.heartbeat: Option<HeartbeatConfig>` + validation (Task 2).
- `crates/master/src/protocol.rs` — `Heartbeat`, `LaneState`, `LaneStatus`, `HostMetrics` (Task 3).
- `crates/master/src/amqp.rs` — `HEARTBEAT_EXCHANGE`/`HEARTBEAT_QUEUE` consts + `declare_state_exchange` + `declare_master_heartbeat_queue` + `publish_heartbeat` (Task 4).
- `crates/master/src/main.rs` — `Commands::Status` rewritten to query DB; `Commands::ConfigShow` added; `run_master()` rewritten to load config, open AMQP + state, spawn ingestor + reaper (Tasks 13–15).
- `crates/master/tests/cli.rs` — existing `status`-as-config-dump tests migrate to `config show` (Task 15).
- `crates/master/tests/config.rs` — `HeartbeatConfig` accept/reject tests (Task 2).
- `crates/master/tests/protocol.rs` — heartbeat size sanity test (Task 3).
- `crates/worker/src/main.rs` — `--heartbeat-interval-secs` CLI flag + env override; thread interval into `WorkerRuntime::run` (Task 19).
- `crates/worker/src/runtime.rs` — `lanes_tx`/`lanes_rx` watch channel; spawn `HeartbeatTask` after consumer setup; thread `lanes_tx` into `handle_delivery` for working/idle transitions; await terminal heartbeat with 2 s timeout on shutdown (Task 18).
- `systemd/overmind.service` — add `UMask=0027` (Task 16).

**Test-only (no production change):**
- `crates/master/tests/heartbeat_db.rs::open_sets_mode_0640` — locks D38 (Task 6).

---

## Task list

| #  | Task                                                                                       |
|----|--------------------------------------------------------------------------------------------|
| 1  | Branch + add `rusqlite` (bundled) + `sysinfo` to workspace deps.                           |
| 2  | `master.heartbeat` config subsection + validation + tests.                                 |
| 3  | `protocol.rs` heartbeat types + size sanity test.                                          |
| 4  | `amqp.rs` heartbeat helpers (consts + declare/publish).                                    |
| 5  | `state.rs` skeleton: `StoreError`, `resolve_sqlite_path`, `MIGRATIONS`, `run_migrations`.  |
| 6  | `StateStore::open` (RW+CREATE+migrate, chmod 0640) + tests.                                |
| 7  | `StateStore::open_read_only` + `StoreError::Missing` semantics + tests.                    |
| 8  | `StateStore::upsert_worker` + `list_workers` + tests.                                      |
| 9  | `StateStore::mark_stale` (reaper SQL) + tests.                                             |
| 10 | WAL concurrency stress test (`heartbeat_concurrent.rs`).                                   |
| 11 | `heartbeat.rs::parse_worker_id_from_routing_key` + `run_ingestor` (lapin glue).            |
| 12 | `heartbeat.rs::run_reaper` (interval-driven UPDATE).                                       |
| 13 | Rewrite `run_master()` — config load, AMQP, state, ingestor + reaper, shutdown bridge.     |
| 14 | Rewrite `overmind status` — read-only DB open + text + JSON formatters + missing-DB tests. |
| 15 | Add `overmind config show` subcommand + migrate `status`-as-config-dump tests.             |
| 16 | `systemd/overmind.service` — add `UMask=0027`.                                             |
| 17 | Worker `heartbeat.rs` — `build_heartbeat_payload` + `select_disk_mount` + `HeartbeatTask`. |
| 18 | Worker `runtime.rs` — lanes watch channel + spawn heartbeat task + terminal heartbeat.     |
| 19 | Worker `main.rs` — `--heartbeat-interval-secs` flag + env override.                        |
| 20 | Worker `heartbeat_publisher.rs` — pure-unit tests (longest-match disk + payload assembly). |
| 21 | `slice7_e2e.sh` Case 1 (happy path: status shows `stale=false` within 10 s).               |
| 22 | `slice7_e2e.sh` Cases 2–3 (stale flip 30–35 s, refresh within 1 interval).                 |
| 23 | `slice7_e2e.sh` Case 4 (DB durable across `systemctl restart overmind`) + final gate.      |

---

## Task 1: Branch + add `rusqlite` (bundled) + `sysinfo` to workspace deps

**Files:**
- Modify: `Cargo.toml` (workspace `[workspace.dependencies]` block).
- Modify: `crates/master/Cargo.toml`.
- Modify: `crates/worker/Cargo.toml`.

- [ ] **Step 1: Create the slice branch off main**

```bash
git checkout main
git pull --ff-only
git checkout -b slice-7/heartbeat-state-db
```

Expected: `Switched to a new branch 'slice-7/heartbeat-state-db'`.

- [ ] **Step 2: Add `rusqlite` + `sysinfo` to the workspace deps**

Open `Cargo.toml` (workspace root). Inside `[workspace.dependencies]`, add two lines in alphabetical order — `rusqlite` goes between `lapin` and `serde`, `sysinfo` goes between `serde_yml` and `tempfile`:

```toml
rusqlite = { version = "0.31", features = ["bundled"] }
```

```toml
sysinfo = { version = "0.30", default-features = false }
```

The final file should look like (showing only the section that changes):

```toml
[workspace.dependencies]
anyhow = "1"
async-trait = "0.1"
bollard = "0.17"
chrono = { version = "0.4", default-features = false, features = ["clock", "serde"] }
clap = { version = "4", features = ["derive"] }
futures-util = "0.3"
lapin = "2"
libc = "0.2"
rusqlite = { version = "0.31", features = ["bundled"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
serde_yml = "0.0.12"
sha2 = "0.10"
sysinfo = { version = "0.30", default-features = false }
tempfile = "3"
tokio = { version = "1", features = ["full"] }
tokio-executor-trait = "2"
tokio-reactor-trait = "1"
tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter", "fmt"] }
uuid = { version = "1", features = ["v4", "serde"] }
```

- [ ] **Step 3: Wire `rusqlite` into the master crate**

Open `crates/master/Cargo.toml`. In `[dependencies]`, add `rusqlite.workspace = true` alphabetically (between `lapin.workspace = true` and `serde.workspace = true`):

```toml
rusqlite.workspace = true
```

- [ ] **Step 4: Wire `sysinfo` into the worker crate**

Open `crates/worker/Cargo.toml`. In `[dependencies]`, add `sysinfo.workspace = true` alphabetically (after `serde_json.workspace = true`):

```toml
sysinfo.workspace = true
```

- [ ] **Step 5: Verify the workspace still builds**

```bash
cargo build --workspace
```

Expected: clean build. The new deps download + compile (~30 s cold). If `sysinfo`'s `default-features = false` leaves us without a feature we actually need on Linux, the worker crate's `build_heartbeat_payload` in Task 17 will fail to compile and we'll add the right feature flag at that point — for now we keep the footprint minimal.

- [ ] **Step 6: Commit**

```bash
git add Cargo.toml Cargo.lock crates/master/Cargo.toml crates/worker/Cargo.toml
git commit -m "$(cat <<'EOF'
Issue 7: workspace deps — rusqlite (bundled) + sysinfo

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 2: `master.heartbeat` config subsection + validation + tests

Add an optional `master.heartbeat: HeartbeatConfig` subsection. All three fields (`interval_seconds`, `stale_threshold_seconds`, `reaper_interval_seconds`) are `serde(default)` with the slice's canonical defaults; the entire subsection is `Option<...>` so pre-Slice-7 configs continue to load. Validation enforces `0 < interval ≤ stale_threshold` and `0 < reaper ≤ stale_threshold`.

**Files:**
- Modify: `crates/master/src/config.rs`.
- Modify: `crates/master/tests/config.rs`.

- [ ] **Step 1: Write failing tests (TDD red)**

Open `crates/master/tests/config.rs`. Add at the bottom:

```rust
#[test]
fn config_without_heartbeat_section_parses_with_defaults() {
    // Pre-Slice-7 configs continue to load. The HeartbeatConfig
    // defaults (10/30/5) are applied at use-site, not deserialization.
    let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/lib/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers: []
"#;
    let tmp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(tmp.path(), body).unwrap();
    let cfg = overmind::config::load_from_path(tmp.path()).expect("parse OK");
    assert!(cfg.master.heartbeat.is_none(), "absent subsection stays None");
}

#[test]
fn config_with_heartbeat_section_parses() {
    let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/lib/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
  heartbeat:
    interval_seconds: 7
    stale_threshold_seconds: 21
    reaper_interval_seconds: 3
workers: []
"#;
    let tmp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(tmp.path(), body).unwrap();
    let cfg = overmind::config::load_from_path(tmp.path()).expect("parse OK");
    let hb = cfg.master.heartbeat.expect("subsection present");
    assert_eq!(hb.interval_seconds, 7);
    assert_eq!(hb.stale_threshold_seconds, 21);
    assert_eq!(hb.reaper_interval_seconds, 3);
}

#[test]
fn heartbeat_invalid_when_interval_exceeds_threshold() {
    let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/lib/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
  heartbeat:
    interval_seconds: 60
    stale_threshold_seconds: 30
    reaper_interval_seconds: 5
workers: []
"#;
    let tmp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(tmp.path(), body).unwrap();
    let err = overmind::config::load_from_path(tmp.path()).unwrap_err();
    let msg = format!("{err}");
    assert!(
        msg.contains("interval_seconds")
            && msg.contains("stale_threshold_seconds"),
        "expected interval > threshold rejection, got: {msg}"
    );
}

#[test]
fn heartbeat_invalid_when_reaper_zero() {
    let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/lib/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
  heartbeat:
    interval_seconds: 10
    stale_threshold_seconds: 30
    reaper_interval_seconds: 0
workers: []
"#;
    let tmp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(tmp.path(), body).unwrap();
    let err = overmind::config::load_from_path(tmp.path()).unwrap_err();
    let msg = format!("{err}");
    assert!(
        msg.contains("reaper_interval_seconds"),
        "expected reaper=0 rejection, got: {msg}"
    );
}

#[test]
fn heartbeat_defaults_via_partial_subsection() {
    // Just `heartbeat: {}` should produce a HeartbeatConfig with all
    // three serde(default)-d fields populated, and validation accepts.
    let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/lib/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
  heartbeat: {}
workers: []
"#;
    let tmp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(tmp.path(), body).unwrap();
    let cfg = overmind::config::load_from_path(tmp.path()).expect("parse OK");
    let hb = cfg.master.heartbeat.expect("subsection present");
    assert_eq!(hb.interval_seconds, 10);
    assert_eq!(hb.stale_threshold_seconds, 30);
    assert_eq!(hb.reaper_interval_seconds, 5);
}
```

- [ ] **Step 2: Run to verify failure**

```bash
cargo test -p overmind --test config -- heartbeat
```

Expected: compile error (`MasterSection` has no field `heartbeat`).

- [ ] **Step 3: Add the type + field + validation**

Open `crates/master/src/config.rs`. Add `HeartbeatConfig` near `WorkerOs` (after the workers struct), and a new `heartbeat` field on `MasterSection`:

```rust
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HeartbeatConfig {
    #[serde(default = "default_interval_seconds")]
    pub interval_seconds: u64,
    #[serde(default = "default_stale_threshold_seconds")]
    pub stale_threshold_seconds: u64,
    #[serde(default = "default_reaper_interval_seconds")]
    pub reaper_interval_seconds: u64,
}

impl Default for HeartbeatConfig {
    fn default() -> Self {
        Self {
            interval_seconds: default_interval_seconds(),
            stale_threshold_seconds: default_stale_threshold_seconds(),
            reaper_interval_seconds: default_reaper_interval_seconds(),
        }
    }
}

fn default_interval_seconds() -> u64 { 10 }
fn default_stale_threshold_seconds() -> u64 { 30 }
fn default_reaper_interval_seconds() -> u64 { 5 }
```

In `MasterSection`, add the new field at the end of the struct (after `nfs_host`):

```rust
    /// Slice 7: heartbeat cadence + stale-detection knobs.
    ///
    /// All three fields are individually `serde(default)`, so a partial
    /// subsection (e.g. `heartbeat: { interval_seconds: 7 }`) merges
    /// against the defaults `(10, 30, 5)`. The whole subsection is
    /// `Option`, so pre-Slice-7 configs continue to load.
    ///
    /// `validate()` enforces:
    ///   - 0 < interval_seconds <= stale_threshold_seconds
    ///   - 0 < reaper_interval_seconds <= stale_threshold_seconds
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heartbeat: Option<HeartbeatConfig>,
```

In `validate()`, after the existing nfs_host check and before the workers loop, add:

```rust
    if let Some(ref hb) = cfg.master.heartbeat {
        if hb.interval_seconds == 0 {
            return Err(to_err("master.heartbeat.interval_seconds is 0".to_string()));
        }
        if hb.stale_threshold_seconds == 0 {
            return Err(to_err(
                "master.heartbeat.stale_threshold_seconds is 0".to_string(),
            ));
        }
        if hb.reaper_interval_seconds == 0 {
            return Err(to_err(
                "master.heartbeat.reaper_interval_seconds is 0".to_string(),
            ));
        }
        if hb.interval_seconds > hb.stale_threshold_seconds {
            return Err(to_err(format!(
                "master.heartbeat.interval_seconds ({}) > stale_threshold_seconds ({})",
                hb.interval_seconds, hb.stale_threshold_seconds,
            )));
        }
        if hb.reaper_interval_seconds > hb.stale_threshold_seconds {
            return Err(to_err(format!(
                "master.heartbeat.reaper_interval_seconds ({}) > stale_threshold_seconds ({})",
                hb.reaper_interval_seconds, hb.stale_threshold_seconds,
            )));
        }
    }
```

- [ ] **Step 4: Run to verify the heartbeat tests pass**

```bash
cargo test -p overmind --test config -- heartbeat
```

Expected: 5 tests pass.

- [ ] **Step 5: Verify no regression in the rest of the suite**

```bash
cargo test -p overmind --tests
```

Expected: all pre-existing tests still pass. (`MasterSection` gained an optional field — the `deny_unknown_fields` attribute is fine because all existing fixtures omit `heartbeat`, and serde treats `#[serde(default, ...)]` as present-with-default rather than rejecting the absence.)

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/config.rs crates/master/tests/config.rs
git commit -m "$(cat <<'EOF'
Issue 7: master.heartbeat config subsection (optional, defaulted)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 3: `protocol.rs` heartbeat types + size sanity test

Add `Heartbeat`, `LaneState`, `LaneStatus`, `HostMetrics` next to the existing `Job` / `JobResult` types. Lock the D34 size budget with a sanity test that serializes a representative 1-lane heartbeat and asserts the body stays under 1 KB.

**Files:**
- Modify: `crates/master/src/protocol.rs`.
- Modify: `crates/master/tests/protocol.rs`.

- [ ] **Step 1: Write failing test (TDD red)**

Open `crates/master/tests/protocol.rs`. Add at the bottom (the file already has tests for the slice-2/5 types):

```rust
#[test]
fn heartbeat_serializes_under_1kb_with_realistic_payload() {
    use overmind::protocol::{Heartbeat, HostMetrics, LaneState, LaneStatus};
    let hb = Heartbeat {
        lanes: vec![LaneState {
            id: 0,
            state: LaneStatus::Working,
            job_id: Some("job-abcdef01234567".to_string()),
        }],
        host: HostMetrics {
            cpu_pct: 42.5,
            mem_used_gb: 3.125,
            disk_free_gb: 84.0,
        },
        ts: "2026-05-15T10:00:00.000Z".to_string(),
    };
    let bytes = serde_json::to_vec(&hb).expect("serialize");
    assert!(
        bytes.len() < 1024,
        "heartbeat serialized to {} bytes (budget 1024)",
        bytes.len()
    );
}

#[test]
fn heartbeat_round_trips_through_json() {
    use overmind::protocol::{Heartbeat, HostMetrics, LaneState, LaneStatus};
    let hb = Heartbeat {
        lanes: vec![
            LaneState { id: 0, state: LaneStatus::Idle, job_id: None },
            LaneState { id: 1, state: LaneStatus::Setup, job_id: Some("j1".into()) },
            LaneState { id: 2, state: LaneStatus::Working, job_id: Some("j2".into()) },
        ],
        host: HostMetrics {
            cpu_pct: 12.4,
            mem_used_gb: 3.1,
            disk_free_gb: 84.0,
        },
        ts: "2026-05-15T10:00:00.000Z".to_string(),
    };
    let json = serde_json::to_string(&hb).expect("serialize");
    let back: Heartbeat = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(back.lanes.len(), 3);
    assert_eq!(back.lanes[0].state, LaneStatus::Idle);
    assert_eq!(back.lanes[1].state, LaneStatus::Setup);
    assert_eq!(back.lanes[2].state, LaneStatus::Working);
    assert_eq!(back.lanes[2].job_id.as_deref(), Some("j2"));
    assert!((back.host.cpu_pct - 12.4).abs() < 1e-9);
    assert_eq!(back.ts, "2026-05-15T10:00:00.000Z");
}

#[test]
fn lane_status_serializes_lowercase() {
    use overmind::protocol::LaneStatus;
    assert_eq!(serde_json::to_string(&LaneStatus::Idle).unwrap(), "\"idle\"");
    assert_eq!(serde_json::to_string(&LaneStatus::Setup).unwrap(), "\"setup\"");
    assert_eq!(serde_json::to_string(&LaneStatus::Working).unwrap(), "\"working\"");
}
```

- [ ] **Step 2: Run to verify failure**

```bash
cargo test -p overmind --test protocol -- heartbeat
```

Expected: compile error (`Heartbeat` / `LaneState` / `LaneStatus` / `HostMetrics` not in `overmind::protocol`).

- [ ] **Step 3: Add the types**

Open `crates/master/src/protocol.rs`. Append below the existing `JobResult` struct:

```rust
/// Slice 7: per-lane state in a worker heartbeat payload. Phase 1 has
/// at most one lane (`basic_qos=1`); the `Vec` shape is forward-
/// compatible with Phase 2c's multi-lane workers.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LaneState {
    pub id: u32,
    pub state: LaneStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
}

/// Slice 7 minimal set. Phase 2c grows this to ~9 variants
/// (`pending_user`, `crashed_silent`, etc.).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LaneStatus {
    Idle,
    Setup,
    Working,
}

/// Slice 7: host-level metrics carried with each heartbeat. All three
/// fields are best-effort instantaneous reads from `sysinfo`. `cpu_pct`
/// is averaged across cores (0.0–100.0); `mem_used_gb` is RSS-equivalent;
/// `disk_free_gb` is `available_space` on the deepest matching mount
/// (Slice 7 spec D50 / worker `select_disk_mount`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HostMetrics {
    pub cpu_pct: f64,
    pub mem_used_gb: f64,
    pub disk_free_gb: f64,
}

/// Slice 7: structured worker heartbeat. Published to the topic
/// exchange `overmind.state` with routing key `worker.{id}.state` every
/// `heartbeat.interval_seconds` (default 10 s). The master persists the
/// most recent payload per worker into `state.db`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Heartbeat {
    pub lanes: Vec<LaneState>,
    pub host: HostMetrics,
    /// RFC3339 worker-clock timestamp. The master writes this verbatim
    /// into `workers.last_seen_at` (D17).
    pub ts: String,
}
```

- [ ] **Step 4: Run to verify the heartbeat tests pass**

```bash
cargo test -p overmind --test protocol -- heartbeat
```

Expected: 3 tests pass; size budget assertion holds.

- [ ] **Step 5: Run full master tests for no regression**

```bash
cargo test -p overmind --tests
```

Expected: all pass.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/protocol.rs crates/master/tests/protocol.rs
git commit -m "$(cat <<'EOF'
Issue 7: protocol.rs — Heartbeat / LaneState / LaneStatus / HostMetrics

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 4: `amqp.rs` heartbeat helpers (consts + declare/publish)

Add the topic-exchange / TTL'd-queue / publish helpers. These compile cleanly and have pure docstring tests (no broker dependency); end-to-end coverage of the AMQP flow comes from `slice7_e2e.sh`.

**Files:**
- Modify: `crates/master/src/amqp.rs`.

- [ ] **Step 1: Add the helpers**

Open `crates/master/src/amqp.rs`. Append after the existing `channel_has_unroutable_returns`:

```rust
// ===== Slice 7: heartbeat exchange / queue / publish =====

/// Topic exchange that carries worker → master heartbeat payloads.
/// Routing key on each message is `worker.{id}.state`.
pub const HEARTBEAT_EXCHANGE: &str = "overmind.state";

/// Master-side queue bound to `worker.*.state` on `HEARTBEAT_EXCHANGE`.
pub const HEARTBEAT_QUEUE: &str = "master.heartbeats";

/// Per-message TTL on `HEARTBEAT_QUEUE`. 3× the default 10 s heartbeat
/// so a transient (~20 s) master outage drops ≤3 messages per worker
/// on resume instead of pinning broker disk.
pub const HEARTBEAT_QUEUE_TTL_MS: u32 = 30_000;

/// Cap on queue length (default `x-overflow=drop-head` — prefer fresh
/// state over stale).
pub const HEARTBEAT_QUEUE_MAX_LEN: u32 = 1000;

/// Idempotent. Declares the topic exchange. Safe to call from both
/// master and worker on every startup.
pub async fn declare_state_exchange(channel: &Channel) -> Result<()> {
    use lapin::options::ExchangeDeclareOptions;
    channel
        .exchange_declare(
            HEARTBEAT_EXCHANGE,
            lapin::ExchangeKind::Topic,
            ExchangeDeclareOptions {
                durable: true,
                ..Default::default()
            },
            FieldTable::default(),
        )
        .await
        .with_context(|| format!("declaring exchange {HEARTBEAT_EXCHANGE}"))?;
    Ok(())
}

/// Master-only: declare the heartbeat queue with TTL + max-length, then
/// bind it to `worker.*.state` on `HEARTBEAT_EXCHANGE`.
pub async fn declare_master_heartbeat_queue(channel: &Channel) -> Result<()> {
    use lapin::options::{QueueBindOptions, QueueDeclareOptions};
    use lapin::types::AMQPValue;
    let mut args = FieldTable::default();
    args.insert("x-message-ttl".into(), AMQPValue::LongUInt(HEARTBEAT_QUEUE_TTL_MS));
    args.insert("x-max-length".into(), AMQPValue::LongUInt(HEARTBEAT_QUEUE_MAX_LEN));
    channel
        .queue_declare(
            HEARTBEAT_QUEUE,
            QueueDeclareOptions {
                durable: true,
                ..Default::default()
            },
            args,
        )
        .await
        .with_context(|| format!("declaring queue {HEARTBEAT_QUEUE}"))?;
    channel
        .queue_bind(
            HEARTBEAT_QUEUE,
            HEARTBEAT_EXCHANGE,
            "worker.*.state",
            QueueBindOptions::default(),
            FieldTable::default(),
        )
        .await
        .with_context(|| {
            format!("binding {HEARTBEAT_QUEUE} to {HEARTBEAT_EXCHANGE} as worker.*.state")
        })?;
    Ok(())
}

/// Worker-side publish helper. Transient delivery (delivery_mode=1),
/// no publisher confirms — heartbeats are best-effort.
pub async fn publish_heartbeat(
    channel: &Channel,
    worker_id: &str,
    payload: &[u8],
) -> Result<()> {
    let routing_key = format!("worker.{worker_id}.state");
    let props = BasicProperties::default()
        .with_content_type("application/json".into())
        .with_delivery_mode(1);
    channel
        .basic_publish(
            HEARTBEAT_EXCHANGE,
            &routing_key,
            BasicPublishOptions::default(),
            payload,
            props,
        )
        .await
        .with_context(|| format!("publishing heartbeat to {routing_key}"))?;
    Ok(())
}
```

- [ ] **Step 2: Add a const-stability test**

Still in `crates/master/src/amqp.rs`, inside the existing `#[cfg(test)] mod tests` block, add:

```rust
    #[test]
    fn heartbeat_constants_are_stable() {
        // Locks the wire-contract values — operators read these names
        // in `slice7_e2e.sh` and any future ops doc. A typo'd rename
        // here would silently break worker→master routing.
        assert_eq!(HEARTBEAT_EXCHANGE, "overmind.state");
        assert_eq!(HEARTBEAT_QUEUE, "master.heartbeats");
        assert_eq!(HEARTBEAT_QUEUE_TTL_MS, 30_000);
        assert_eq!(HEARTBEAT_QUEUE_MAX_LEN, 1000);
    }
```

- [ ] **Step 3: Build + test**

```bash
cargo build -p overmind
cargo test -p overmind --lib amqp::tests
```

Expected: clean build, all amqp tests pass (existing redact tests + the new const test).

- [ ] **Step 4: Commit**

```bash
git add crates/master/src/amqp.rs
git commit -m "$(cat <<'EOF'
Issue 7: amqp.rs — heartbeat exchange/queue/publish helpers

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 5: `state.rs` skeleton — `StoreError`, `resolve_sqlite_path`, `MIGRATIONS`, `run_migrations`

Create the new `state` module with its scaffolding: the typed error, the URL parser, the migration array, and the in-transaction migration runner. No `StateStore` yet — that arrives in Task 6.

**Files:**
- Create: `crates/master/src/state.rs`.
- Create: `crates/master/tests/heartbeat_db.rs`.
- Modify: `crates/master/src/lib.rs`.

- [ ] **Step 1: Write the failing test (TDD red)**

Create `crates/master/tests/heartbeat_db.rs`:

```rust
//! Unit tests for the StateStore — Slice 7.
//!
//! Hermetic. No broker, no Docker, no /etc. Every test uses a
//! `tempfile::NamedTempFile` (or `:memory:` for the migration tests).

use overmind::state::{resolve_sqlite_path, StoreError};
use std::path::PathBuf;

#[test]
fn resolve_sqlite_path_accepts_triple_slash_form() {
    let p = resolve_sqlite_path("sqlite:///var/lib/overmind/state.db").unwrap();
    assert_eq!(p, PathBuf::from("/var/lib/overmind/state.db"));
}

#[test]
fn resolve_sqlite_path_accepts_single_colon_form() {
    let p = resolve_sqlite_path("sqlite:relative/path.db").unwrap();
    assert_eq!(p, PathBuf::from("relative/path.db"));
}

#[test]
fn resolve_sqlite_path_rejects_other_schemes() {
    let err = resolve_sqlite_path("postgres://x").unwrap_err();
    let msg = format!("{err:#}");
    assert!(msg.contains("sqlite"), "got: {msg}");
}

#[test]
fn resolve_sqlite_path_rejects_empty_path() {
    let err = resolve_sqlite_path("sqlite://").unwrap_err();
    let msg = format!("{err:#}");
    assert!(msg.contains("empty"), "got: {msg}");
}

#[test]
fn store_error_missing_displays_human_message() {
    let err = StoreError::Missing { path: PathBuf::from("/tmp/nope.db") };
    let msg = format!("{err}");
    assert!(msg.contains("/tmp/nope.db"), "got: {msg}");
    assert!(msg.contains("overmind master"), "got: {msg}");
}

#[test]
fn run_migrations_creates_v1_schema_and_records_version() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    overmind::state::run_migrations(&conn).unwrap();
    let version: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_version",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(version, 1);
    // workers table exists with expected columns
    let mut cols = conn
        .prepare("SELECT name FROM pragma_table_info('workers') ORDER BY cid")
        .unwrap();
    let names: Vec<String> = cols
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert_eq!(names, vec!["id", "last_seen_at", "last_payload", "stale"]);
}

#[test]
fn run_migrations_is_idempotent() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    overmind::state::run_migrations(&conn).unwrap();
    overmind::state::run_migrations(&conn).unwrap();
    let version: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_version",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(version, 1, "second run did NOT bump version");
}
```

- [ ] **Step 2: Verify failure**

```bash
cargo test -p overmind --test heartbeat_db
```

Expected: compile error — `overmind::state` doesn't exist.

- [ ] **Step 3: Create the module**

Create `crates/master/src/state.rs`:

```rust
//! Slice 7: SQLite-backed master state DB.
//!
//! The master daemon persists each incoming worker heartbeat into a
//! single `workers` table. `StateStore::open` (Task 6) is the daemon
//! entry point (RW + CREATE + migrate); `StateStore::open_read_only`
//! (Task 7) is the `overmind status` entry point (RO, no side effects,
//! typed `StoreError::Missing` for "DB file absent").
//!
//! WAL mode + `synchronous=NORMAL` + `busy_timeout=5000` are set on
//! every RW open. The mode of the DB file is forced to 0640 on open
//! (defence-in-depth alongside systemd `UMask=0027` — see spec D38).

use anyhow::{Context, Result};
use rusqlite::Connection;
use std::path::PathBuf;

/// Typed error for `StateStore::open_read_only`. The daemon-side
/// `StateStore::open` returns `anyhow::Result<...>` (errors are not
/// typed) because it's allowed to create the file; this enum exists
/// solely to let `overmind status` distinguish "DB file does not
/// exist" (exit 2 with a friendly diagnostic) from "DB present but
/// unreadable / corrupt" (exit 1).
///
/// Hand-rolled `Display` / `Error` / `From` to match the project's
/// existing `ConfigError` style — no `thiserror` dep.
#[derive(Debug)]
pub enum StoreError {
    Missing { path: PathBuf },
    Other(anyhow::Error),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::Missing { path } => write!(
                f,
                "state DB {} does not exist — has 'overmind master' run yet?",
                path.display()
            ),
            StoreError::Other(e) => write!(f, "{e:#}"),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            StoreError::Missing { .. } => None,
            StoreError::Other(e) => Some(e.as_ref()),
        }
    }
}

impl From<anyhow::Error> for StoreError {
    fn from(e: anyhow::Error) -> Self {
        StoreError::Other(e)
    }
}

/// Parse a `database_url` of the form `sqlite:///abs/path` or
/// `sqlite:relative-or-absolute/path`. Rejects schemes other than
/// `sqlite`. Used by both the daemon and `overmind status`.
pub fn resolve_sqlite_path(url: &str) -> Result<PathBuf> {
    let stripped = url
        .strip_prefix("sqlite://")
        .or_else(|| url.strip_prefix("sqlite:"))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "database_url must use sqlite:// or sqlite: scheme; got {url:?}"
            )
        })?;
    if stripped.is_empty() {
        anyhow::bail!("database_url {url:?} has empty path");
    }
    Ok(PathBuf::from(stripped))
}

/// Linear migration set. Each tuple is `(target_version, SQL)`. The
/// runner applies migrations whose `target_version > current`,
/// in array order, each in its own transaction together with the
/// `INSERT INTO schema_version` row that marks it applied.
///
/// v1: workers table only. Future slices append new entries; do not
/// renumber.
const MIGRATIONS: &[(i64, &str)] = &[(
    1,
    "CREATE TABLE workers (
         id            TEXT NOT NULL PRIMARY KEY,
         last_seen_at  TEXT NOT NULL,
         last_payload  TEXT NOT NULL,
         stale         INTEGER NOT NULL DEFAULT 0
     );",
)];

/// Apply any pending migrations against `conn`. Creates the
/// `schema_version` book-keeping table on first run. Idempotent:
/// subsequent runs are no-ops once `MAX(version)` matches the highest
/// entry in `MIGRATIONS`.
pub fn run_migrations(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_version (
             version INTEGER NOT NULL PRIMARY KEY
         );",
    )
    .context("creating schema_version table")?;
    let current: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_version",
            [],
            |row| row.get(0),
        )
        .context("reading current schema version")?;
    for (v, sql) in MIGRATIONS {
        if *v > current {
            let batch = format!(
                "BEGIN; {sql} INSERT INTO schema_version(version) VALUES ({v}); COMMIT;"
            );
            conn.execute_batch(&batch)
                .with_context(|| format!("applying migration v{v}"))?;
        }
    }
    Ok(())
}
```

- [ ] **Step 4: Declare the module in `lib.rs`**

Open `crates/master/src/lib.rs`. Add `pub mod state;` alphabetically (after `submit` is fine; the file uses alphabetical order):

```rust
//! Overmind master library — types and helpers shared with the worker.

pub mod amqp;
pub mod bootstrap;
pub mod config;
pub mod nfs;
pub mod protocol;
pub mod registry;
pub mod state;
pub mod submit;
pub mod tracer;
```

- [ ] **Step 5: Verify tests pass**

```bash
cargo test -p overmind --test heartbeat_db
```

Expected: 7 tests pass.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/state.rs crates/master/src/lib.rs crates/master/tests/heartbeat_db.rs
git commit -m "$(cat <<'EOF'
Issue 7: state.rs skeleton — StoreError + resolve_sqlite_path + migrations

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 6: `StateStore::open` (RW+CREATE+migrate, chmod 0640) + tests

The daemon entry point. Creates the parent directory, opens RW+CREATE, sets WAL + synchronous=NORMAL + busy_timeout, runs migrations, and explicitly chmods the file to 0640 (defence-in-depth alongside systemd `UMask=0027`).

**Files:**
- Modify: `crates/master/src/state.rs`.
- Modify: `crates/master/tests/heartbeat_db.rs`.

- [ ] **Step 1: Write failing tests**

In `crates/master/tests/heartbeat_db.rs`, append at the bottom:

```rust
use overmind::state::StateStore;
use tempfile::TempDir;

fn tmp_db_url() -> (TempDir, String) {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("state.db");
    let url = format!("sqlite://{}", path.display());
    (tmp, url)
}

#[tokio::test]
async fn open_creates_file_and_v1_schema() {
    let (_tmp, url) = tmp_db_url();
    let store = StateStore::open(&url).await.expect("open");
    let path = store.path().to_path_buf();
    assert!(path.exists(), "DB file created");
    // workers table exists (will be empty)
    let workers = store.list_workers().await.expect("list");
    assert!(workers.is_empty(), "fresh DB is empty");
}

#[tokio::test]
async fn open_creates_parent_directory_if_missing() {
    let tmp = tempfile::TempDir::new().unwrap();
    let nested = tmp.path().join("a/b/c/state.db");
    let url = format!("sqlite://{}", nested.display());
    let store = StateStore::open(&url).await.expect("open with mkdir");
    assert!(nested.exists());
    drop(store);
}

#[tokio::test]
async fn open_enables_wal_mode() {
    let (_tmp, url) = tmp_db_url();
    let store = StateStore::open(&url).await.expect("open");
    let mode = store.journal_mode_for_test().await.expect("pragma read");
    assert_eq!(mode.to_lowercase(), "wal");
}

#[cfg(unix)]
#[tokio::test]
async fn open_sets_mode_0640() {
    use std::os::unix::fs::PermissionsExt;
    let (_tmp, url) = tmp_db_url();
    let store = StateStore::open(&url).await.expect("open");
    let meta = std::fs::metadata(store.path()).unwrap();
    let mode = meta.permissions().mode() & 0o777;
    assert_eq!(
        mode, 0o640,
        "Slice 7 D38 requires state.db at 0640 (got 0{:o})",
        mode
    );
}

#[tokio::test]
async fn open_is_idempotent_across_reopens() {
    let (_tmp, url) = tmp_db_url();
    {
        let _s = StateStore::open(&url).await.expect("first open");
    } // drop closes the connection
    let s2 = StateStore::open(&url).await.expect("second open");
    let rows = s2.list_workers().await.unwrap();
    assert!(rows.is_empty());
}
```

- [ ] **Step 2: Verify failure**

```bash
cargo test -p overmind --test heartbeat_db -- open_
```

Expected: compile error — `StateStore`, `list_workers`, `path`, `journal_mode_for_test` not defined.

- [ ] **Step 3: Add `StateStore::open` + supporting plumbing**

In `crates/master/src/state.rs`, **just before** the `MIGRATIONS` const, add:

```rust
use rusqlite::OpenFlags;
use std::sync::Arc;
use tokio::sync::Mutex;

#[derive(Clone)]
pub struct StateStore {
    pool: Arc<Mutex<Connection>>,
    path: PathBuf,
}

#[derive(Debug, Clone)]
pub struct WorkerRow {
    pub id: String,
    pub last_seen_at: String,
    pub last_payload: String,
    pub stale: bool,
}

impl StateStore {
    /// Daemon entry point. Creates the parent dir, opens RW+CREATE,
    /// runs migrations, and chmods the file to 0640.
    pub async fn open(database_url: &str) -> Result<Self> {
        let path = resolve_sqlite_path(database_url)?;
        if let Some(dir) = path.parent() {
            if !dir.as_os_str().is_empty() {
                std::fs::create_dir_all(dir)
                    .with_context(|| format!("creating {}", dir.display()))?;
            }
        }
        let path_clone = path.clone();
        let conn = tokio::task::spawn_blocking(move || -> Result<Connection> {
            let conn = Connection::open_with_flags(
                &path_clone,
                OpenFlags::SQLITE_OPEN_READ_WRITE
                    | OpenFlags::SQLITE_OPEN_CREATE
                    | OpenFlags::SQLITE_OPEN_URI
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .with_context(|| format!("opening {}", path_clone.display()))?;
            // PRAGMAs — see spec D29.
            conn.pragma_update(None, "journal_mode", "WAL")
                .context("setting journal_mode=WAL")?;
            conn.pragma_update(None, "synchronous", "NORMAL")
                .context("setting synchronous=NORMAL")?;
            conn.pragma_update(None, "busy_timeout", 5000)
                .context("setting busy_timeout=5000")?;
            conn.pragma_update(None, "foreign_keys", "ON")
                .context("setting foreign_keys=ON")?;
            run_migrations(&conn)?;
            // Defence-in-depth (D38): force 0640 even outside systemd.
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let perms = std::fs::Permissions::from_mode(0o640);
                if let Err(e) = std::fs::set_permissions(&path_clone, perms) {
                    tracing::warn!(
                        "setting 0640 on {}: {e}",
                        path_clone.display()
                    );
                }
            }
            Ok(conn)
        })
        .await
        .context("spawn_blocking open")??;
        Ok(Self {
            pool: Arc::new(Mutex::new(conn)),
            path,
        })
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// Test-only PRAGMA read so the unit suite can confirm WAL is on
    /// without having to know rusqlite's pragma API. Returns the
    /// current `journal_mode` value (e.g. "wal").
    #[doc(hidden)]
    pub async fn journal_mode_for_test(&self) -> Result<String> {
        let pool = self.pool.clone();
        tokio::task::spawn_blocking(move || -> Result<String> {
            let conn = pool.blocking_lock();
            let mode: String = conn
                .query_row("PRAGMA journal_mode;", [], |row| row.get(0))
                .context("PRAGMA journal_mode")?;
            Ok(mode)
        })
        .await
        .context("spawn_blocking pragma")?
    }
}
```

- [ ] **Step 4: Add a stub `list_workers` so the test compiles**

Still in `state.rs`, inside the `impl StateStore` block, append:

```rust
    /// Stub — implemented in Task 8. Returns an empty Vec for now so
    /// Task 6 tests can compile.
    pub async fn list_workers(&self) -> Result<Vec<WorkerRow>> {
        Ok(Vec::new())
    }
```

(Task 8 replaces this with the real query.)

- [ ] **Step 5: Run the Task 6 tests**

```bash
cargo test -p overmind --test heartbeat_db -- open_
```

Expected: 5 tests pass (`open_creates_file_and_v1_schema`, `open_creates_parent_directory_if_missing`, `open_enables_wal_mode`, `open_sets_mode_0640`, `open_is_idempotent_across_reopens`).

- [ ] **Step 6: Run the full master test suite for no regressions**

```bash
cargo test -p overmind --tests
```

Expected: all pass.

- [ ] **Step 7: Commit**

```bash
git add crates/master/src/state.rs crates/master/tests/heartbeat_db.rs
git commit -m "$(cat <<'EOF'
Issue 7: StateStore::open — RW+CREATE+migrate, 0640 mode, WAL

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 7: `StateStore::open_read_only` + `StoreError::Missing` semantics + tests

The read-only entry point for `overmind status`. Distinguishes "DB file absent" (typed `Missing`, exit 2 in the CLI) from "DB present but unreadable" (anyhow chain, exit 1). Does NOT create directories, the file, or any rows.

**Files:**
- Modify: `crates/master/src/state.rs`.
- Modify: `crates/master/tests/heartbeat_db.rs`.

- [ ] **Step 1: Write failing tests**

Append to `crates/master/tests/heartbeat_db.rs`:

```rust
#[tokio::test]
async fn open_read_only_returns_missing_when_file_absent() {
    let tmp = tempfile::TempDir::new().unwrap();
    let path = tmp.path().join("does-not-exist.db");
    let url = format!("sqlite://{}", path.display());
    let err = overmind::state::StateStore::open_read_only(&url)
        .await
        .unwrap_err();
    match err {
        overmind::state::StoreError::Missing { path: p } => {
            assert_eq!(p, path, "Missing carries the resolved path");
        }
        other => panic!("expected Missing, got {other:?}"),
    }
    assert!(!path.exists(), "open_read_only MUST NOT create the file");
}

#[tokio::test]
async fn open_read_only_against_existing_db_lists_rows() {
    // First create a real DB via the daemon entry point so there's
    // something to read.
    let tmp = tempfile::TempDir::new().unwrap();
    let path = tmp.path().join("state.db");
    let url = format!("sqlite://{}", path.display());
    {
        let _s = overmind::state::StateStore::open(&url).await.unwrap();
    }
    let ro = overmind::state::StateStore::open_read_only(&url)
        .await
        .expect("RO open of existing DB");
    let rows = ro.list_workers().await.expect("list rows");
    assert!(rows.is_empty(), "freshly-created DB has no rows");
}

#[tokio::test]
async fn open_read_only_does_not_create_parent_dir() {
    let tmp = tempfile::TempDir::new().unwrap();
    let nested = tmp.path().join("nowhere/state.db");
    let url = format!("sqlite://{}", nested.display());
    let err = overmind::state::StateStore::open_read_only(&url)
        .await
        .unwrap_err();
    assert!(matches!(err, overmind::state::StoreError::Missing { .. }));
    assert!(
        !nested.parent().unwrap().exists(),
        "open_read_only MUST NOT create directories"
    );
}
```

- [ ] **Step 2: Verify failure**

```bash
cargo test -p overmind --test heartbeat_db -- open_read_only
```

Expected: compile error (`open_read_only` not defined).

- [ ] **Step 3: Implement `open_read_only`**

In `crates/master/src/state.rs`, add to the `impl StateStore` block (right after `open`):

```rust
    /// Read-only entry point for `overmind status`. Returns
    /// `StoreError::Missing` when the file is absent so callers can
    /// produce a "has the daemon run yet?" diagnostic instead of
    /// silently materialising an empty schema.
    pub async fn open_read_only(database_url: &str) -> Result<Self, StoreError> {
        let path = resolve_sqlite_path(database_url).map_err(StoreError::Other)?;
        if !path.exists() {
            return Err(StoreError::Missing { path });
        }
        let path_clone = path.clone();
        let conn = tokio::task::spawn_blocking(move || -> Result<Connection> {
            let conn = Connection::open_with_flags(
                &path_clone,
                OpenFlags::SQLITE_OPEN_READ_ONLY
                    | OpenFlags::SQLITE_OPEN_URI
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .with_context(|| {
                format!("opening {} read-only", path_clone.display())
            })?;
            // Safe to set on a RO connection — `busy_timeout` only
            // affects local waits, never disk writes.
            conn.pragma_update(None, "busy_timeout", 5000)
                .context("setting busy_timeout on RO connection")?;
            Ok(conn)
        })
        .await
        .map_err(|e| StoreError::Other(anyhow::anyhow!(e)))??;
        Ok(Self {
            pool: Arc::new(Mutex::new(conn)),
            path,
        })
    }
```

- [ ] **Step 4: Run the Task 7 tests**

```bash
cargo test -p overmind --test heartbeat_db -- open_read_only
```

Expected: 3 tests pass.

- [ ] **Step 5: Run the full master test suite**

```bash
cargo test -p overmind --tests
```

Expected: all pass.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/state.rs crates/master/tests/heartbeat_db.rs
git commit -m "$(cat <<'EOF'
Issue 7: StateStore::open_read_only — no side-effects, typed Missing

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 8: `StateStore::upsert_worker` + real `list_workers` + tests

Replace the Task-6 stub `list_workers` with the real query. Add `upsert_worker` (INSERT OR REPLACE keyed on `id`, also forces `stale = 0` on every write).

**Files:**
- Modify: `crates/master/src/state.rs`.
- Modify: `crates/master/tests/heartbeat_db.rs`.

- [ ] **Step 1: Write failing tests**

Append to `crates/master/tests/heartbeat_db.rs`:

```rust
#[tokio::test]
async fn upsert_worker_inserts_then_lists() {
    let (_tmp, url) = tmp_db_url();
    let s = overmind::state::StateStore::open(&url).await.unwrap();
    s.upsert_worker(
        "worker-01",
        r#"{"lanes":[],"host":{"cpu_pct":1.0,"mem_used_gb":2.0,"disk_free_gb":3.0},"ts":"2026-05-15T10:00:00.000Z"}"#,
        "2026-05-15T10:00:00.000Z",
    )
    .await
    .unwrap();
    let rows = s.list_workers().await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, "worker-01");
    assert_eq!(rows[0].last_seen_at, "2026-05-15T10:00:00.000Z");
    assert!(!rows[0].stale, "freshly upserted row is not stale");
    assert!(rows[0].last_payload.contains("cpu_pct"));
}

#[tokio::test]
async fn upsert_worker_replaces_on_conflict_and_clears_stale() {
    let (_tmp, url) = tmp_db_url();
    let s = overmind::state::StateStore::open(&url).await.unwrap();
    // First upsert.
    s.upsert_worker("worker-01", "{\"v\":1}", "2026-05-15T10:00:00.000Z")
        .await
        .unwrap();
    // Manually flip stale=1 in the DB to simulate a reaper run.
    {
        let conn = rusqlite::Connection::open(
            overmind::state::resolve_sqlite_path(&url).unwrap(),
        )
        .unwrap();
        conn.execute("UPDATE workers SET stale = 1 WHERE id = ?1", ["worker-01"])
            .unwrap();
    }
    // Second upsert with a newer payload + ts.
    s.upsert_worker("worker-01", "{\"v\":2}", "2026-05-15T10:00:10.000Z")
        .await
        .unwrap();
    let rows = s.list_workers().await.unwrap();
    assert_eq!(rows.len(), 1, "still one row — INSERT OR REPLACE keyed on id");
    assert_eq!(rows[0].last_seen_at, "2026-05-15T10:00:10.000Z");
    assert_eq!(rows[0].last_payload, "{\"v\":2}");
    assert!(!rows[0].stale, "upsert clears stale flag");
}

#[tokio::test]
async fn list_workers_returns_rows_ordered_by_id() {
    let (_tmp, url) = tmp_db_url();
    let s = overmind::state::StateStore::open(&url).await.unwrap();
    s.upsert_worker("worker-03", "{}", "2026-05-15T10:00:00.000Z").await.unwrap();
    s.upsert_worker("worker-01", "{}", "2026-05-15T10:00:00.000Z").await.unwrap();
    s.upsert_worker("worker-02", "{}", "2026-05-15T10:00:00.000Z").await.unwrap();
    let ids: Vec<String> = s.list_workers().await.unwrap().into_iter().map(|r| r.id).collect();
    assert_eq!(ids, vec!["worker-01", "worker-02", "worker-03"]);
}
```

- [ ] **Step 2: Verify failure**

```bash
cargo test -p overmind --test heartbeat_db -- upsert_ list_workers_returns_rows
```

Expected: compile error (`upsert_worker` undefined) plus a real-vs-stub mismatch.

- [ ] **Step 3: Replace stub + add upsert**

In `crates/master/src/state.rs`, find the stub:

```rust
    /// Stub — implemented in Task 8. Returns an empty Vec for now so
    /// Task 6 tests can compile.
    pub async fn list_workers(&self) -> Result<Vec<WorkerRow>> {
        Ok(Vec::new())
    }
```

Replace with:

```rust
    pub async fn upsert_worker(
        &self,
        id: &str,
        payload_json: &str,
        ts_rfc3339: &str,
    ) -> Result<()> {
        use rusqlite::params;
        let pool = self.pool.clone();
        let id = id.to_string();
        let payload = payload_json.to_string();
        let ts = ts_rfc3339.to_string();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let conn = pool.blocking_lock();
            conn.execute(
                "INSERT INTO workers (id, last_seen_at, last_payload, stale)
                 VALUES (?1, ?2, ?3, 0)
                 ON CONFLICT(id) DO UPDATE SET
                   last_seen_at = excluded.last_seen_at,
                   last_payload = excluded.last_payload,
                   stale        = 0",
                params![id, ts, payload],
            )
            .with_context(|| format!("upserting worker {id}"))?;
            Ok(())
        })
        .await
        .context("spawn_blocking upsert")?
    }

    pub async fn list_workers(&self) -> Result<Vec<WorkerRow>> {
        let pool = self.pool.clone();
        tokio::task::spawn_blocking(move || -> Result<Vec<WorkerRow>> {
            let conn = pool.blocking_lock();
            let mut stmt = conn
                .prepare(
                    "SELECT id, last_seen_at, last_payload, stale
                     FROM workers ORDER BY id ASC",
                )
                .context("preparing list_workers query")?;
            let rows = stmt
                .query_map([], |row| {
                    Ok(WorkerRow {
                        id: row.get(0)?,
                        last_seen_at: row.get(1)?,
                        last_payload: row.get(2)?,
                        stale: row.get::<_, i64>(3)? != 0,
                    })
                })
                .context("running list_workers")?
                .collect::<rusqlite::Result<Vec<_>>>()
                .context("collecting list_workers")?;
            Ok(rows)
        })
        .await
        .context("spawn_blocking list_workers")?
    }
```

- [ ] **Step 4: Run the new tests**

```bash
cargo test -p overmind --test heartbeat_db -- upsert_ list_workers_returns_rows
```

Expected: 3 new tests pass; existing Task 6 / Task 7 tests still pass.

- [ ] **Step 5: Run full master tests**

```bash
cargo test -p overmind --tests
```

Expected: all pass.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/state.rs crates/master/tests/heartbeat_db.rs
git commit -m "$(cat <<'EOF'
Issue 7: StateStore::upsert_worker + list_workers

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 9: `StateStore::mark_stale` (reaper SQL) + tests

The single UPDATE that flips `stale` in both directions based on `last_seen_at` vs `now - threshold`.

**Files:**
- Modify: `crates/master/src/state.rs`.
- Modify: `crates/master/tests/heartbeat_db.rs`.

- [ ] **Step 1: Write failing tests**

Append to `crates/master/tests/heartbeat_db.rs`:

```rust
#[tokio::test]
async fn mark_stale_flags_old_rows() {
    let (_tmp, url) = tmp_db_url();
    let s = overmind::state::StateStore::open(&url).await.unwrap();
    // 60s ago is older than the 30s threshold → should become stale.
    let ts_old = (chrono::Utc::now() - chrono::Duration::seconds(60))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    s.upsert_worker("worker-old", "{}", &ts_old).await.unwrap();
    let n = s.mark_stale(30).await.unwrap();
    assert!(n >= 1, "at least one row updated, got {n}");
    let rows = s.list_workers().await.unwrap();
    assert!(rows[0].stale, "old row marked stale");
}

#[tokio::test]
async fn mark_stale_clears_flag_on_fresh_rows() {
    let (_tmp, url) = tmp_db_url();
    let s = overmind::state::StateStore::open(&url).await.unwrap();
    // Manually insert an already-stale fresh row to prove the reaper
    // un-flips it. (upsert_worker would have set stale=0 itself.)
    let ts_fresh = chrono::Utc::now()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    {
        let conn = rusqlite::Connection::open(
            overmind::state::resolve_sqlite_path(&url).unwrap(),
        )
        .unwrap();
        conn.execute(
            "INSERT INTO workers (id, last_seen_at, last_payload, stale)
             VALUES (?1, ?2, '{}', 1)",
            rusqlite::params!["worker-fresh", &ts_fresh],
        )
        .unwrap();
    }
    s.mark_stale(30).await.unwrap();
    let rows = s.list_workers().await.unwrap();
    let fresh = rows.iter().find(|r| r.id == "worker-fresh").unwrap();
    assert!(!fresh.stale, "fresh row un-flipped from stale");
}

#[tokio::test]
async fn mark_stale_flips_in_both_directions() {
    let (_tmp, url) = tmp_db_url();
    let s = overmind::state::StateStore::open(&url).await.unwrap();
    let ts_old = (chrono::Utc::now() - chrono::Duration::seconds(60))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let ts_new = chrono::Utc::now()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    s.upsert_worker("w-old", "{}", &ts_old).await.unwrap();
    s.upsert_worker("w-new", "{}", &ts_new).await.unwrap();
    s.mark_stale(30).await.unwrap();
    let rows = s.list_workers().await.unwrap();
    let map: std::collections::HashMap<String, bool> =
        rows.into_iter().map(|r| (r.id, r.stale)).collect();
    assert_eq!(map["w-old"], true, "old marked stale");
    assert_eq!(map["w-new"], false, "new stays fresh");
}
```

- [ ] **Step 2: Verify failure**

```bash
cargo test -p overmind --test heartbeat_db -- mark_stale_
```

Expected: compile error (`mark_stale` undefined).

- [ ] **Step 3: Implement `mark_stale`**

In `crates/master/src/state.rs`, append to the `impl StateStore` block:

```rust
    /// Single-statement reaper: set `stale=1` where `last_seen_at` is
    /// older than `threshold_secs` ago, `stale=0` otherwise. Returns
    /// the row count touched (the same for every call once rows exist).
    ///
    /// SQL: relies on SQLite's `strftime('%s', ts)` semantics, which
    /// parse RFC3339 strings produced by `chrono::DateTime::to_rfc3339_opts`.
    pub async fn mark_stale(&self, threshold_secs: u64) -> Result<usize> {
        use rusqlite::params;
        let pool = self.pool.clone();
        let modifier = format!("-{threshold_secs} seconds");
        tokio::task::spawn_blocking(move || -> Result<usize> {
            let conn = pool.blocking_lock();
            let n = conn
                .execute(
                    "UPDATE workers SET stale = CASE
                        WHEN strftime('%s', last_seen_at)
                           < strftime('%s', 'now', ?1)
                        THEN 1 ELSE 0 END",
                    params![modifier],
                )
                .with_context(|| {
                    format!("mark_stale (threshold {threshold_secs}s)")
                })?;
            Ok(n)
        })
        .await
        .context("spawn_blocking mark_stale")?
    }
```

- [ ] **Step 4: Run the new tests**

```bash
cargo test -p overmind --test heartbeat_db -- mark_stale_
```

Expected: 3 tests pass.

- [ ] **Step 5: Run all master tests**

```bash
cargo test -p overmind --tests
```

Expected: all pass.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/state.rs crates/master/tests/heartbeat_db.rs
git commit -m "$(cat <<'EOF'
Issue 7: StateStore::mark_stale — reaper SQL flips both directions

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 10: WAL concurrency stress test (`heartbeat_concurrent.rs`)

Spawn 4 tokio tasks, each upserting 200 unique-id heartbeats in parallel. Assert the table ends up with exactly 800 rows, no `SQLITE_BUSY` bubbles up, no panics. Validates the `WAL + busy_timeout=5000 + Arc<Mutex<Connection>>` combination from D33.

**Files:**
- Create: `crates/master/tests/heartbeat_concurrent.rs`.

- [ ] **Step 1: Create the test file**

Create `crates/master/tests/heartbeat_concurrent.rs`:

```rust
//! Slice 7 D33: concurrent upserts must not corrupt the DB.

use overmind::state::StateStore;
use tempfile::TempDir;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn four_writers_against_one_store_finish_without_busy() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("state.db");
    let url = format!("sqlite://{}", path.display());
    let store = StateStore::open(&url).await.expect("open");

    const WORKERS_PER_TASK: usize = 200;
    const N_TASKS: usize = 4;

    let mut handles = Vec::with_capacity(N_TASKS);
    for task_idx in 0..N_TASKS {
        let s = store.clone();
        handles.push(tokio::spawn(async move {
            for i in 0..WORKERS_PER_TASK {
                let id = format!("worker-{task_idx:02}-{i:03}");
                let ts = chrono::Utc::now()
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                s.upsert_worker(&id, r#"{"v":1}"#, &ts)
                    .await
                    .unwrap_or_else(|e| panic!("upsert {id} failed: {e:#}"));
            }
        }));
    }
    for h in handles {
        h.await.expect("task panicked");
    }
    let rows = store.list_workers().await.unwrap();
    assert_eq!(
        rows.len(),
        N_TASKS * WORKERS_PER_TASK,
        "expected {N_TASKS}×{WORKERS_PER_TASK} unique rows"
    );
}
```

- [ ] **Step 2: Run the test**

```bash
cargo test -p overmind --test heartbeat_concurrent
```

Expected: PASS within ~3–5 s. If the test reports `SQLITE_BUSY`, increase the `busy_timeout` in `state.rs` (it's already 5000 ms; the test is a regression sentinel for that value).

- [ ] **Step 3: Commit**

```bash
git add crates/master/tests/heartbeat_concurrent.rs
git commit -m "$(cat <<'EOF'
Issue 7: WAL concurrency stress test — 4 tasks × 200 upserts

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 11: `heartbeat.rs::parse_worker_id_from_routing_key` + `run_ingestor` (lapin glue)

Pure routing-key parser is unit-testable; the lapin consumer task that drives `upsert_worker` is the integration point exercised by `slice7_e2e.sh`.

**Files:**
- Create: `crates/master/src/heartbeat.rs`.
- Modify: `crates/master/src/lib.rs`.
- Modify: `crates/master/tests/heartbeat_db.rs`.

- [ ] **Step 1: Write failing tests for the pure parser**

Append to `crates/master/tests/heartbeat_db.rs`:

```rust
#[test]
fn parse_worker_id_accepts_canonical_form() {
    let id = overmind::heartbeat::parse_worker_id_from_routing_key(
        "worker.worker-01.state",
    );
    assert_eq!(id.as_deref(), Some("worker-01"));
}

#[test]
fn parse_worker_id_accepts_dashed_and_numeric_ids() {
    assert_eq!(
        overmind::heartbeat::parse_worker_id_from_routing_key("worker.w-42.state").as_deref(),
        Some("w-42")
    );
    assert_eq!(
        overmind::heartbeat::parse_worker_id_from_routing_key("worker.0xdeadbeef.state").as_deref(),
        Some("0xdeadbeef")
    );
}

#[test]
fn parse_worker_id_rejects_wrong_arity() {
    assert!(
        overmind::heartbeat::parse_worker_id_from_routing_key("worker..state").is_none()
            == false,
        "empty-id is parsed but caller must reject"
    );
    // Genuinely wrong shapes
    assert!(overmind::heartbeat::parse_worker_id_from_routing_key("worker.x").is_none());
    assert!(overmind::heartbeat::parse_worker_id_from_routing_key("x.y.z").is_none());
    assert!(overmind::heartbeat::parse_worker_id_from_routing_key("worker.x.foo").is_none());
}
```

- [ ] **Step 2: Verify failure**

```bash
cargo test -p overmind --test heartbeat_db -- parse_worker_id
```

Expected: compile error (`overmind::heartbeat` not defined).

- [ ] **Step 3: Create the module + pure parser + ingestor**

Create `crates/master/src/heartbeat.rs`:

```rust
//! Slice 7: master-side heartbeat ingestor + reaper tasks.
//!
//! The ingestor consumes `master.heartbeats`, parses the routing key
//! to extract the worker id, and upserts the payload into the state
//! DB. The reaper ticks every `reaper_interval_seconds` and flips the
//! `stale` flag based on `last_seen_at` vs the threshold.
//!
//! Both tasks share the same `shutdown_rx` watch channel and exit
//! cleanly when it flips.

use crate::amqp::{
    declare_master_heartbeat_queue, declare_state_exchange, HEARTBEAT_QUEUE,
};
use crate::protocol::Heartbeat;
use crate::state::StateStore;
use anyhow::Result;
use futures_util::StreamExt;
use lapin::options::{BasicAckOptions, BasicConsumeOptions};
use tokio::sync::watch;

/// Extract the `{id}` part of `worker.{id}.state`. Returns None if
/// the routing key does not match the expected shape OR if the `id`
/// segment is empty (defence against an upstream typo publishing
/// `worker..state`).
pub fn parse_worker_id_from_routing_key(rk: &str) -> Option<String> {
    let parts: Vec<&str> = rk.split('.').collect();
    if parts.len() == 3 && parts[0] == "worker" && parts[2] == "state" && !parts[1].is_empty() {
        Some(parts[1].to_string())
    } else {
        None
    }
}

/// Master-side ingestor task. Declares the exchange + queue + binding
/// idempotently (workers may race the master at startup; whoever wins
/// the first declare locks the topology), then consumes until
/// shutdown.
///
/// Errors on a single delivery are logged and swallowed — the task
/// never crashes on payload corruption, only on broker-level fatal
/// errors (consumer stream returning None).
pub async fn run_ingestor(
    channel: lapin::Channel,
    store: StateStore,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<()> {
    declare_state_exchange(&channel).await?;
    declare_master_heartbeat_queue(&channel).await?;
    let mut consumer = channel
        .basic_consume(
            HEARTBEAT_QUEUE,
            "overmind-master-heartbeat",
            BasicConsumeOptions::default(),
            Default::default(),
        )
        .await?;
    tracing::info!("heartbeat ingestor: consuming {HEARTBEAT_QUEUE}");
    loop {
        tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_ok() && *shutdown_rx.borrow() {
                    tracing::info!("heartbeat ingestor: shutdown signal");
                    break;
                }
            }
            maybe = consumer.next() => {
                match maybe {
                    Some(Ok(delivery)) => {
                        handle_one_delivery(&store, &delivery).await;
                        let _ = delivery.ack(BasicAckOptions::default()).await;
                    }
                    Some(Err(e)) => {
                        tracing::error!("heartbeat consumer error: {e:#}");
                        break;
                    }
                    None => {
                        tracing::warn!("heartbeat consumer stream ended");
                        break;
                    }
                }
            }
        }
    }
    Ok(())
}

/// Pure-ish per-delivery handler. Separated so it could be unit-tested
/// against a fake delivery in a future slice; for now it's only
/// exercised by the e2e harness because Delivery's lapin internals are
/// not constructable from outside the crate.
async fn handle_one_delivery(store: &StateStore, delivery: &lapin::message::Delivery) {
    let hb: Heartbeat = match serde_json::from_slice(&delivery.data) {
        Ok(h) => h,
        Err(e) => {
            tracing::warn!("malformed heartbeat payload dropped: {e}");
            return;
        }
    };
    let worker_id = match parse_worker_id_from_routing_key(delivery.routing_key.as_str()) {
        Some(id) => id,
        None => {
            tracing::warn!(
                "heartbeat with unparseable routing key {:?} — dropping",
                delivery.routing_key.as_str()
            );
            return;
        }
    };
    let payload_str = String::from_utf8_lossy(&delivery.data).into_owned();
    if let Err(e) = store.upsert_worker(&worker_id, &payload_str, &hb.ts).await {
        tracing::error!("upserting heartbeat for {worker_id}: {e:#}");
    }
}
```

- [ ] **Step 4: Declare module in `lib.rs`**

Open `crates/master/src/lib.rs`. Add `pub mod heartbeat;` alphabetically (between `config` and `nfs`):

```rust
pub mod amqp;
pub mod bootstrap;
pub mod config;
pub mod heartbeat;
pub mod nfs;
pub mod protocol;
pub mod registry;
pub mod state;
pub mod submit;
pub mod tracer;
```

- [ ] **Step 5: Verify the parser tests pass**

```bash
cargo test -p overmind --test heartbeat_db -- parse_worker_id
```

Expected: 3 tests pass.

- [ ] **Step 6: Full build to catch the lapin signature for `routing_key`**

```bash
cargo build -p overmind
```

If lapin 2's `Delivery.routing_key` is a `ShortString` instead of `&str`, replace `delivery.routing_key.as_str()` with `delivery.routing_key.as_str()` (this is what the existing `submit.rs` does — verify against the lapin version pinned in Cargo.lock). The spec example uses `.as_str()`; lapin's `ShortString` derefs.

Expected: clean build.

- [ ] **Step 7: Commit**

```bash
git add crates/master/src/heartbeat.rs crates/master/src/lib.rs crates/master/tests/heartbeat_db.rs
git commit -m "$(cat <<'EOF'
Issue 7: heartbeat.rs — parse_worker_id + run_ingestor

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 12: `heartbeat.rs::run_reaper` (interval-driven UPDATE)

Add the reaper task. Uses `tokio::time::interval` with `MissedTickBehavior::Skip` so a stalled DB doesn't queue up backed-up ticks. Errors log at WARN; the loop continues.

**Files:**
- Modify: `crates/master/src/heartbeat.rs`.

- [ ] **Step 1: Add the reaper**

In `crates/master/src/heartbeat.rs`, append below `run_ingestor`:

```rust
/// Master-side reaper task. Every `interval` ticks, runs
/// `store.mark_stale(stale_threshold_secs)`. Errors are logged at
/// WARN and the loop continues — a broken DB does not stop the reaper.
pub async fn run_reaper(
    store: StateStore,
    interval: std::time::Duration,
    stale_threshold_secs: u64,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    tracing::info!(
        "heartbeat reaper: interval={:?}, threshold={}s",
        interval,
        stale_threshold_secs
    );
    loop {
        tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_ok() && *shutdown_rx.borrow() {
                    tracing::info!("heartbeat reaper: shutdown signal");
                    return;
                }
            }
            _ = ticker.tick() => {
                if let Err(e) = store.mark_stale(stale_threshold_secs).await {
                    tracing::warn!("reaper UPDATE failed: {e:#}");
                }
            }
        }
    }
}
```

- [ ] **Step 2: Verify build**

```bash
cargo build -p overmind
```

Expected: clean build.

- [ ] **Step 3: Write a paused-time integration test**

Append to `crates/master/tests/heartbeat_db.rs`:

```rust
#[tokio::test(start_paused = true)]
async fn run_reaper_ticks_at_configured_interval() {
    let (_tmp, url) = tmp_db_url();
    let s = overmind::state::StateStore::open(&url).await.unwrap();

    // Pre-populate an "old" row that should immediately be marked stale
    // on the first reaper tick.
    let old_ts = (chrono::Utc::now() - chrono::Duration::seconds(60))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    s.upsert_worker("worker-old", "{}", &old_ts).await.unwrap();

    let (tx, rx) = tokio::sync::watch::channel(false);
    let store_clone = s.clone();
    let handle = tokio::spawn(async move {
        overmind::heartbeat::run_reaper(
            store_clone,
            std::time::Duration::from_secs(5),
            30,
            rx,
        )
        .await;
    });

    // Advance enough to fire one tick.
    tokio::time::advance(std::time::Duration::from_secs(6)).await;
    // Yield so the reaper task gets a chance to run.
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;

    let rows = s.list_workers().await.unwrap();
    assert!(rows[0].stale, "old row marked stale by reaper tick");

    let _ = tx.send(true);
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), handle).await;
}
```

- [ ] **Step 4: Run the new test**

```bash
cargo test -p overmind --test heartbeat_db -- run_reaper_ticks
```

Expected: PASS within ~1 s (paused clock).

If the test is flaky because of tokio task-scheduling order under paused time, increase the `yield_now()` count to 5. Do NOT replace with real sleeps — the test must stay deterministic.

- [ ] **Step 5: Run full master tests**

```bash
cargo test -p overmind --tests
```

Expected: all pass.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/heartbeat.rs crates/master/tests/heartbeat_db.rs
git commit -m "$(cat <<'EOF'
Issue 7: heartbeat.rs — run_reaper task

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 13: Rewrite `run_master()` — config load, AMQP, state, ingestor + reaper, shutdown bridge

The master daemon stops being a Slice-6 idler. It now loads the config (was previously not parsed by `run_master`!), opens the AMQP connection once, opens the state DB, spawns the ingestor + reaper, and idles until SIGTERM.

**Files:**
- Modify: `crates/master/src/main.rs`.

- [ ] **Step 1: Rewrite `run_master()`**

Open `crates/master/src/main.rs`. Find the current `run_master()` (around line 173). Replace its body with:

```rust
fn run_master() -> ExitCode {
    eprintln!("[overmind master] starting (version {VERSION})");
    init_tracing();
    install_signal_handlers();

    // Slice 6 didn't load the config here. Slice 7 needs database_url
    // + rabbitmq_url + heartbeat.*, so we now load + validate up-front
    // and fail with exit 2 on a bad config (matches every other CLI verb).
    let config_path = std::path::PathBuf::from(overmind::config::DEFAULT_CONFIG_PATH);
    let cfg = match overmind::config::load_from_path(&config_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[overmind master] {e}");
            return ExitCode::from(2);
        }
    };
    let hb_cfg = cfg.master.heartbeat.clone().unwrap_or_default();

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

    rt.block_on(async move {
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

        let client = match overmind::amqp::AmqpClient::connect(&cfg.master.rabbitmq_url).await {
            Ok(c) => c,
            Err(e) => {
                tracing::error!("connecting to broker: {e:#}");
                return ExitCode::from(1);
            }
        };
        let ingestor_channel = match client.open_channel().await {
            Ok(c) => c,
            Err(e) => {
                tracing::error!("opening ingestor channel: {e:#}");
                return ExitCode::from(1);
            }
        };

        let store = match overmind::state::StateStore::open(&cfg.master.database_url).await {
            Ok(s) => s,
            Err(e) => {
                tracing::error!("opening state DB: {e:#}");
                return ExitCode::from(1);
            }
        };

        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);

        // Bridge the C-signal-driven STOP atomic onto the watch channel
        // so async tasks can observe shutdown via `changed().await`.
        let shutdown_tx_for_bridge = shutdown_tx.clone();
        tokio::spawn(async move {
            while !STOP.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let _ = shutdown_tx_for_bridge.send(true);
        });

        let ingestor_handle = tokio::spawn(overmind::heartbeat::run_ingestor(
            ingestor_channel,
            store.clone(),
            shutdown_rx.clone(),
        ));
        let reaper_handle = tokio::spawn(overmind::heartbeat::run_reaper(
            store.clone(),
            Duration::from_secs(hb_cfg.reaper_interval_seconds),
            hb_cfg.stale_threshold_seconds,
            shutdown_rx.clone(),
        ));

        eprintln!(
            "[overmind master] heartbeat ingestor + reaper started (interval={}s, threshold={}s); idling until SIGTERM",
            hb_cfg.reaper_interval_seconds, hb_cfg.stale_threshold_seconds
        );
        let _ = io::stderr().flush();

        while !STOP.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(1000)).await;
        }
        let _ = shutdown_tx.send(true);

        eprintln!("[overmind master] received shutdown signal, awaiting tasks");
        let _ = tokio::time::timeout(Duration::from_secs(5), ingestor_handle).await;
        let _ = tokio::time::timeout(Duration::from_secs(5), reaper_handle).await;

        eprintln!("[overmind master] stopping overmind-registry");
        overmind::registry::stop_and_remove(&docker).await;
        eprintln!("[overmind master] clean exit");
        let _ = io::stderr().flush();
        ExitCode::SUCCESS
    })
}
```

- [ ] **Step 2: Build to surface any wiring issues**

```bash
cargo build -p overmind
```

If `STOP`, `Ordering`, or `io` aren't already imported at this scope, they are — the existing `run_master` uses them.

Expected: clean build.

- [ ] **Step 3: Add a CLI-level dispatch test that fails-fast on bad config**

Open `crates/master/tests/cli.rs`. Find an existing test that uses the binary directly (look for `assert_cmd::Command::cargo_bin("overmind")`) and pattern-match a new test below it:

```rust
#[test]
fn master_exits_2_on_missing_config() {
    use assert_cmd::Command;
    let tmp = tempfile::TempDir::new().unwrap();
    let bogus = tmp.path().join("does-not-exist.yaml");
    let out = Command::cargo_bin("overmind")
        .unwrap()
        .arg("--config")
        .arg(&bogus)
        .arg("master")
        .timeout(std::time::Duration::from_secs(3))
        .assert();
    out.failure().code(2);
}
```

**NOTE:** `Cli` declares `config` as `global = true`, so `--config <path> master` is the right invocation order; `master --config <path>` is not (clap will reject the unknown positional).

- [ ] **Step 4: Verify test passes**

```bash
cargo test -p overmind --test cli -- master_exits_2_on_missing_config
```

Expected: PASS (config-load failure short-circuits before any tokio runtime work).

- [ ] **Step 5: Full master tests for no regressions**

```bash
cargo test -p overmind --tests
```

Expected: all pass.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/main.rs crates/master/tests/cli.rs
git commit -m "$(cat <<'EOF'
Issue 7: run_master loads config + spawns ingestor + reaper

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 14: Rewrite `overmind status` — read-only DB open + text + JSON formatters + missing-DB tests

The CLI verb that used to dump the parsed config as YAML now queries the workers table. The pre-Slice-7 behaviour moves to `overmind config show` in Task 15.

**Files:**
- Modify: `crates/master/src/main.rs`.
- Create: `crates/master/tests/status_cli.rs`.

- [ ] **Step 1: Write failing CLI tests**

Create `crates/master/tests/status_cli.rs`:

```rust
//! Slice 7: `overmind status` queries the state DB and prints the
//! workers table.

use assert_cmd::Command;
use predicates::prelude::*;
use tempfile::TempDir;

fn write_config(tmp: &TempDir, db_path: &std::path::Path) -> std::path::PathBuf {
    let cfg = tmp.path().join("config.yaml");
    let body = format!(
        r#"master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite://{}"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers: []
"#,
        db_path.display()
    );
    std::fs::write(&cfg, body).unwrap();
    cfg
}

#[test]
fn status_exits_2_when_db_missing() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("never-created.db");
    let cfg = write_config(&tmp, &db_path);

    Command::cargo_bin("overmind")
        .unwrap()
        .arg("--config")
        .arg(&cfg)
        .arg("status")
        .timeout(std::time::Duration::from_secs(3))
        .assert()
        .failure()
        .code(2)
        .stderr(predicate::str::contains("does not exist"))
        .stderr(predicate::str::contains("overmind master"));

    assert!(
        !db_path.exists(),
        "status MUST NOT create the DB file (D49 read-only contract)"
    );
}

#[test]
fn status_prints_empty_table_marker_when_db_exists_but_empty() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("state.db");
    // Use the runtime's StateStore::open to create the file.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let url = format!("sqlite://{}", db_path.display());
        let _s = overmind::state::StateStore::open(&url).await.unwrap();
    });
    let cfg = write_config(&tmp, &db_path);

    Command::cargo_bin("overmind")
        .unwrap()
        .arg("--config")
        .arg(&cfg)
        .arg("status")
        .timeout(std::time::Duration::from_secs(3))
        .assert()
        .success()
        .stdout(predicate::str::contains("(no workers have reported yet)"));
}

#[test]
fn status_json_emits_array_when_db_empty() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("state.db");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let url = format!("sqlite://{}", db_path.display());
        let _s = overmind::state::StateStore::open(&url).await.unwrap();
    });
    let cfg = write_config(&tmp, &db_path);

    let out = Command::cargo_bin("overmind")
        .unwrap()
        .arg("--config")
        .arg(&cfg)
        .arg("status")
        .arg("--json")
        .timeout(std::time::Duration::from_secs(3))
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8(out.stdout).unwrap();
    let trimmed = stdout.trim();
    assert_eq!(trimmed, "[]", "expected `[]` for empty DB, got: {trimmed:?}");
}

#[test]
fn status_json_renders_seeded_row() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("state.db");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let url = format!("sqlite://{}", db_path.display());
        let s = overmind::state::StateStore::open(&url).await.unwrap();
        s.upsert_worker(
            "worker-01",
            r#"{"lanes":[{"id":0,"state":"working","job_id":"j1"}],"host":{"cpu_pct":12.4,"mem_used_gb":3.1,"disk_free_gb":84.0},"ts":"2026-05-15T10:00:00.000Z"}"#,
            "2026-05-15T10:00:00.000Z",
        )
        .await
        .unwrap();
    });
    let cfg = write_config(&tmp, &db_path);

    let out = Command::cargo_bin("overmind")
        .unwrap()
        .arg("--config")
        .arg(&cfg)
        .arg("status")
        .arg("--json")
        .timeout(std::time::Duration::from_secs(3))
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("worker-01"));
    assert!(stdout.contains("\"stale\":false"));
    assert!(stdout.contains("\"cpu_pct\":12.4"));
}
```

If the master crate doesn't already pull `assert_cmd` + `predicates` in dev-dependencies, check `crates/master/Cargo.toml` `[dev-dependencies]` — the existing `cli.rs` test file uses them, so they're already there. If `predicates` isn't there, add `predicates = "3"` to `[dev-dependencies]` and to workspace deps before this task (it's small).

- [ ] **Step 2: Verify failure**

```bash
cargo test -p overmind --test status_cli
```

Expected: tests fail because the binary still emits YAML.

- [ ] **Step 3: Rewrite the `Status` arm in `main.rs`**

Open `crates/master/src/main.rs`. Find the `Commands::Status` variant. Update its declaration to take a `--json` flag:

```rust
    /// Print the workers table from the master state DB.
    Status {
        /// Emit JSON instead of the default text table.
        #[arg(long)]
        json: bool,
    },
```

In the `match cli.command` block, update the arm:

```rust
        Some(Commands::Status { json }) => run_status(&cli.config, json),
```

Replace the existing `fn run_status` (the YAML-dump body) with:

```rust
fn run_status(config_path: &std::path::Path, as_json: bool) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    init_tracing();
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    rt.block_on(async move {
        let store = match overmind::state::StateStore::open_read_only(&cfg.master.database_url).await {
            Ok(s) => s,
            Err(overmind::state::StoreError::Missing { path }) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: state DB {} does not exist — has 'overmind master' run yet?",
                    path.display()
                );
                return ExitCode::from(2);
            }
            Err(overmind::state::StoreError::Other(e)) => {
                let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        let rows = match store.list_workers().await {
            Ok(r) => r,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: reading state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        if as_json {
            print_status_json(&rows)
        } else {
            print_status_table(&rows)
        }
    })
}

fn print_status_json(rows: &[overmind::state::WorkerRow]) -> ExitCode {
    use serde_json::{json, Value};
    // Each row carries `last_payload` as a JSON string. Splice it
    // into the per-row object so the output is a single flat array.
    let out: Vec<Value> = rows
        .iter()
        .map(|r| {
            let payload: Value = serde_json::from_str(&r.last_payload)
                .unwrap_or(Value::Null);
            json!({
                "id": r.id,
                "last_seen_at": r.last_seen_at,
                "stale": r.stale,
                "lanes": payload.get("lanes").cloned().unwrap_or(Value::Null),
                "host": payload.get("host").cloned().unwrap_or(Value::Null),
            })
        })
        .collect();
    match serde_json::to_string(&Value::Array(out)) {
        Ok(s) => {
            println!("{s}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            let _ = writeln!(io::stderr(), "error: encoding JSON: {e}");
            ExitCode::from(1)
        }
    }
}

fn print_status_table(rows: &[overmind::state::WorkerRow]) -> ExitCode {
    if rows.is_empty() {
        println!("(no workers have reported yet)");
        return ExitCode::SUCCESS;
    }
    println!(
        "{:<10}  {:<18}  {:<5}  {:<22}  {:<6}  {:<7}  {:<8}",
        "ID", "LAST_SEEN", "STALE", "LANES", "CPU%", "MEM_GB", "DISK_GB"
    );
    for r in rows {
        let payload: serde_json::Value =
            serde_json::from_str(&r.last_payload).unwrap_or(serde_json::Value::Null);
        let lanes_summary = lanes_short(&payload);
        let (cpu, mem, disk) = host_metrics_for_display(&payload);
        let last_seen = humanize_last_seen(&r.last_seen_at);
        let stale_str = if r.stale { "true" } else { "false" };
        println!(
            "{:<10}  {:<18}  {:<5}  {:<22}  {:<6.1}  {:<7.2}  {:<8.1}",
            r.id, last_seen, stale_str, lanes_summary, cpu, mem, disk
        );
    }
    ExitCode::SUCCESS
}

fn lanes_short(payload: &serde_json::Value) -> String {
    let lanes = match payload.get("lanes").and_then(|v| v.as_array()) {
        Some(l) => l,
        None => return "?".to_string(),
    };
    lanes
        .iter()
        .map(|l| {
            let id = l.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
            let state = l.get("state").and_then(|v| v.as_str()).unwrap_or("?");
            let job = l.get("job_id").and_then(|v| v.as_str());
            match job {
                Some(j) => format!("{id}:{state}({j})"),
                None => format!("{id}:{state}"),
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn host_metrics_for_display(payload: &serde_json::Value) -> (f64, f64, f64) {
    let host = payload.get("host");
    let cpu = host.and_then(|h| h.get("cpu_pct")).and_then(|v| v.as_f64()).unwrap_or(0.0);
    let mem = host.and_then(|h| h.get("mem_used_gb")).and_then(|v| v.as_f64()).unwrap_or(0.0);
    let disk = host.and_then(|h| h.get("disk_free_gb")).and_then(|v| v.as_f64()).unwrap_or(0.0);
    (cpu, mem, disk)
}

fn humanize_last_seen(rfc3339: &str) -> String {
    let parsed = match chrono::DateTime::parse_from_rfc3339(rfc3339) {
        Ok(dt) => dt.with_timezone(&chrono::Utc),
        Err(_) => return rfc3339.to_string(),
    };
    let now = chrono::Utc::now();
    let elapsed = now.signed_duration_since(parsed);
    let secs = elapsed.num_seconds();
    if (0..60).contains(&secs) {
        format!("{secs}s ago")
    } else if secs >= 60 && secs < 3600 {
        format!("{}m {}s ago", secs / 60, secs % 60)
    } else {
        rfc3339.to_string()
    }
}
```

- [ ] **Step 4: Run the status tests**

```bash
cargo test -p overmind --test status_cli
```

Expected: 4 tests pass.

- [ ] **Step 5: Full master tests — pre-existing `status`-as-YAML tests in `cli.rs` will now fail**

```bash
cargo test -p overmind --tests 2>&1 | head -60
```

Expected: a small number of pre-existing tests in `tests/cli.rs` fail because they assert `status` emits YAML. These are migrated in **Task 15**. Do NOT touch them here — Task 15 is the dedicated step.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/main.rs crates/master/tests/status_cli.rs
git commit -m "$(cat <<'EOF'
Issue 7: overmind status — RO state-DB query + text/json formatters

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 15: Add `overmind config show` subcommand + migrate `status`-as-config-dump tests

Adds the new verb that preserves the pre-Slice-7 `status` behaviour. Migrate the existing tests in `crates/master/tests/cli.rs` that were asserting `status` emits YAML.

**Files:**
- Modify: `crates/master/src/main.rs`.
- Modify: `crates/master/tests/cli.rs`.

- [ ] **Step 1: Add the subcommand**

Open `crates/master/src/main.rs`. In the `enum Commands`, add a new variant after `Status`:

```rust
    /// Load and validate the config, then print it as YAML.
    ///
    /// Pre-Slice-7 `overmind status` did this; in Slice 7 `status` was
    /// rewritten to query the state DB, and this verb preserves the
    /// old behaviour for callers that want a config-validation echo.
    ConfigShow,
```

In the `match cli.command` block, add the dispatch arm after the `Status` arm:

```rust
        Some(Commands::ConfigShow) => run_config_show(&cli.config),
```

Then add the implementation function (it's the body of the pre-Slice-7 `run_status`):

```rust
fn run_config_show(path: &std::path::Path) -> ExitCode {
    let cfg = match overmind::config::load_from_path(path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    match serde_yml::to_string(&cfg) {
        Ok(s) => {
            print!("{s}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            let _ = writeln!(io::stderr(), "error: failed to serialize config: {e}");
            ExitCode::from(2)
        }
    }
}
```

- [ ] **Step 2: Build to surface compile errors in `tests/cli.rs`**

```bash
cargo build -p overmind --tests 2>&1 | head -30
```

Most likely: clean build, but the pre-existing tests asserting `status` emits YAML will fail at runtime in step 4.

- [ ] **Step 3: Migrate the existing `cli.rs` tests**

Open `crates/master/tests/cli.rs`. Find every invocation of `overmind ... status` whose intent is "echo the parsed config". Replace `"status"` with `"config-show"` (clap auto-kebabs `ConfigShow`).

Tactical: grep first to size the change.

```bash
grep -n '"status"' crates/master/tests/cli.rs
```

For each match: if the test's assertion checks for YAML in stdout (e.g. `predicates::str::contains("master:")` or `contains("rabbitmq_url:")`), it was a config-dump test — change `"status"` to `"config-show"`.

If the test only invokes `status` to check exit code on an invalid config, leave it as `status` — `run_status` still loads + validates the config and exits 2 on a bad one (the contract is preserved).

Use `git diff crates/master/tests/cli.rs` after edits to spot-check.

- [ ] **Step 4: Run the full master tests**

```bash
cargo test -p overmind --tests
```

Expected: all pass. Slice 7 has all green tests for the first time.

- [ ] **Step 5: Sanity-check the verb is reachable**

```bash
cargo run -p overmind --quiet -- --help 2>&1 | grep -E 'status|config-show'
```

Expected: both verbs listed in `--help`.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/main.rs crates/master/tests/cli.rs
git commit -m "$(cat <<'EOF'
Issue 7: overmind config show + migrate cli tests from status-as-yaml

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 16: `systemd/overmind.service` — add `UMask=0027`

Lock the 0640 contract on `state.db` (D38). Without `UMask=0027`, SQLite's `state.db-wal` and `state.db-shm` peers land at 0664 / 0666 under the default 022 umask, leaking the heartbeat payloads to any local user.

**Files:**
- Modify: `systemd/overmind.service`.
- Modify: `crates/master/tests/cli.rs` (drift-test for the unit file).

- [ ] **Step 1: Write a drift test (TDD red)**

Open `crates/master/tests/cli.rs`. At the bottom of the file add:

```rust
#[test]
fn overmind_service_pins_umask_0027() {
    let unit = include_str!("../../../systemd/overmind.service");
    assert!(
        unit.lines().any(|l| l.trim() == "UMask=0027"),
        "systemd/overmind.service must set UMask=0027 (D38). Current unit:\n{unit}"
    );
}
```

- [ ] **Step 2: Verify failure**

```bash
cargo test -p overmind --test cli -- overmind_service_pins_umask_0027
```

Expected: FAIL — the unit file doesn't yet contain `UMask=0027`.

- [ ] **Step 3: Edit the unit**

Open `systemd/overmind.service`. In the `[Service]` block, add `UMask=0027` immediately below the existing `PrivateTmp=true` line:

```
PrivateTmp=true
UMask=0027
```

(Keep the rest of the unit byte-identical.)

- [ ] **Step 4: Run the drift test**

```bash
cargo test -p overmind --test cli -- overmind_service_pins_umask_0027
```

Expected: PASS.

- [ ] **Step 5: Run full master tests**

```bash
cargo test -p overmind --tests
```

Expected: all pass.

- [ ] **Step 6: Commit**

```bash
git add systemd/overmind.service crates/master/tests/cli.rs
git commit -m "$(cat <<'EOF'
Issue 7: systemd unit — UMask=0027 (D38 belt: state.db + WAL/SHM 0640)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 17: Worker `heartbeat.rs` — `build_heartbeat_payload` + `select_disk_mount` + `HeartbeatTask`

The worker side: a pure payload assembler (testable), a longest-mount selector (testable), and the lapin glue that drives them on an interval.

**Files:**
- Create: `crates/worker/src/heartbeat.rs`.

- [ ] **Step 1: Create the module**

Create `crates/worker/src/heartbeat.rs`:

```rust
//! Slice 7: worker-side heartbeat publisher.
//!
//! `build_heartbeat_payload` and `select_disk_mount` are pure and
//! covered by `crates/worker/tests/heartbeat_publisher.rs`. The lapin
//! glue in `HeartbeatTask::run` is exercised end-to-end by
//! `scripts/test/slice7_e2e.sh`.

use anyhow::Result;
use overmind::amqp::{declare_state_exchange, publish_heartbeat, AmqpClient};
use overmind::protocol::{Heartbeat, HostMetrics, LaneState, LaneStatus};
use std::path::{Path, PathBuf};
use std::time::Duration;
use sysinfo::{Disks, System};
use tokio::sync::watch;

/// Worker-side NFS mount point. Matches `NFS_MARKER_HOST_PATH`'s
/// parent in `crates/worker/src/runtime.rs`. Hard-coded — no env
/// override in Slice 7 (spec D27).
pub const NFS_MOUNT: &str = "/mnt/overmind";

/// Slice 7 D50: pick the deepest mount that contains `target`. Falls
/// back to the `/` mount if nothing matches. Returns the
/// `available_space` value in **bytes**, or `None` if no mount
/// matches and there's no `/` entry either.
pub fn select_disk_mount(disks: &Disks, target: &Path) -> Option<u64> {
    let best = disks
        .list()
        .iter()
        .filter(|d| target.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len());
    if let Some(d) = best {
        return Some(d.available_space());
    }
    disks
        .list()
        .iter()
        .find(|d| d.mount_point() == Path::new("/"))
        .map(|d| d.available_space())
}

/// Pure heartbeat-payload assembler. Takes already-refreshed `sys` +
/// `disks` so tests can inject fixtures.
pub fn build_heartbeat_payload(
    lanes: &[LaneState],
    sys: &System,
    disks: &Disks,
    disk_target: &Path,
) -> Heartbeat {
    let cpu_pct = sys.global_cpu_info().cpu_usage() as f64;
    let mem_used_gb = (sys.used_memory() as f64) / 1_073_741_824.0;
    let disk_free_bytes = select_disk_mount(disks, disk_target).unwrap_or(0);
    let disk_free_gb = (disk_free_bytes as f64) / 1_073_741_824.0;
    Heartbeat {
        lanes: lanes.to_vec(),
        host: HostMetrics {
            cpu_pct,
            mem_used_gb,
            disk_free_gb,
        },
        ts: overmind::protocol::now_rfc3339(),
    }
}

/// AMQP-backed heartbeat publisher. Spawns a tokio task that ticks on
/// `interval` and publishes the latest `lanes` snapshot. On
/// shutdown, publishes one terminal heartbeat with all lanes forced
/// to `Idle` (best-effort) and exits within ~1 s.
pub struct HeartbeatTask {
    worker_id: String,
    channel: lapin::Channel,
    interval: Duration,
    lanes_rx: watch::Receiver<Vec<LaneState>>,
    shutdown_rx: watch::Receiver<bool>,
    disk_target: PathBuf,
}

impl HeartbeatTask {
    pub async fn new(
        worker_id: &str,
        client: &AmqpClient,
        interval: Duration,
        lanes_rx: watch::Receiver<Vec<LaneState>>,
        shutdown_rx: watch::Receiver<bool>,
    ) -> Result<Self> {
        let channel = client.open_channel().await?;
        declare_state_exchange(&channel).await?;
        Ok(Self {
            worker_id: worker_id.to_string(),
            channel,
            interval,
            lanes_rx,
            shutdown_rx,
            disk_target: PathBuf::from(NFS_MOUNT),
        })
    }

    pub async fn run(mut self) {
        let mut sys = System::new_all();
        let mut disks = Disks::new_with_refreshed_list();
        let mut consecutive_failures: u32 = 0;
        let mut ticker = tokio::time::interval(self.interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                changed = self.shutdown_rx.changed() => {
                    if changed.is_ok() && *self.shutdown_rx.borrow() {
                        // Terminal heartbeat: force all lanes idle. Best-effort.
                        let idle_lanes: Vec<LaneState> = self
                            .lanes_rx
                            .borrow()
                            .iter()
                            .map(|l| LaneState { id: l.id, state: LaneStatus::Idle, job_id: None })
                            .collect();
                        sys.refresh_cpu_usage();
                        sys.refresh_memory();
                        disks.refresh();
                        let hb = build_heartbeat_payload(&idle_lanes, &sys, &disks, &self.disk_target);
                        if let Ok(bytes) = serde_json::to_vec(&hb) {
                            let _ = publish_heartbeat(&self.channel, &self.worker_id, &bytes).await;
                        }
                        return;
                    }
                }
                _ = ticker.tick() => {
                    sys.refresh_cpu_usage();
                    sys.refresh_memory();
                    disks.refresh();
                    let lanes_snapshot: Vec<LaneState> = self.lanes_rx.borrow().clone();
                    let hb = build_heartbeat_payload(&lanes_snapshot, &sys, &disks, &self.disk_target);
                    let payload = match serde_json::to_vec(&hb) {
                        Ok(p) => p,
                        Err(e) => {
                            tracing::warn!("serializing heartbeat: {e}");
                            continue;
                        }
                    };
                    match publish_heartbeat(&self.channel, &self.worker_id, &payload).await {
                        Ok(()) => { consecutive_failures = 0; }
                        Err(e) => {
                            consecutive_failures = consecutive_failures.saturating_add(1);
                            if consecutive_failures < 6 {
                                tracing::warn!(
                                    "heartbeat publish failed ({consecutive_failures}/6): {e:#}"
                                );
                            } else if consecutive_failures == 6 {
                                tracing::error!(
                                    "heartbeat publish failing repeatedly; will retry silently: {e:#}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}
```

- [ ] **Step 2: Declare the module in `crates/worker/src/main.rs`**

Open `crates/worker/src/main.rs`. Add `mod heartbeat;` next to the existing `mod docker; mod runtime;`:

```rust
mod docker;
mod heartbeat;
mod runtime;
```

- [ ] **Step 3: Verify it builds**

```bash
cargo build -p overmind-worker
```

If `sysinfo` is missing API surface (e.g. `Disks::list` vs `Disks::iter` in 0.30), the compiler will say so — adjust to match. The plan's `select_disk_mount` uses `disks.list()` because sysinfo 0.30 exposes `pub fn list(&self) -> &[Disk]`.

Expected: clean build.

- [ ] **Step 4: Commit**

```bash
git add crates/worker/src/heartbeat.rs crates/worker/src/main.rs
git commit -m "$(cat <<'EOF'
Issue 7: worker heartbeat.rs — HeartbeatTask + pure helpers

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 18: Worker `runtime.rs` — lanes watch channel + spawn heartbeat task + terminal heartbeat

Wire the heartbeat task into `WorkerRuntime::run`. Add a `tokio::sync::watch<Vec<LaneState>>` that `handle_delivery` updates around each job; spawn the heartbeat task before the consumer select loop; await it (with a 2-s timeout) after the loop exits.

**Files:**
- Modify: `crates/worker/src/runtime.rs`.

- [ ] **Step 1: Update `WorkerRuntime::run`**

Open `crates/worker/src/runtime.rs`. Update the `run` signature to take an `interval: Duration` (Task 19 threads it from the CLI; for now we accept it here):

```rust
impl WorkerRuntime {
    pub async fn run(worker_id: &str, amqp_url: &str, heartbeat_interval: Duration) -> Result<()> {
```

Just after `let spawner = DockerSpawner::connect()?;`, insert the watch channel + heartbeat-task spawn:

```rust
        // Slice 7: lane-state watch channel. Phase 1 always has one lane.
        let initial_lanes = vec![overmind::protocol::LaneState {
            id: 0,
            state: overmind::protocol::LaneStatus::Idle,
            job_id: None,
        }];
        let (lanes_tx, lanes_rx) = tokio::sync::watch::channel(initial_lanes);

        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        spawn_signal_listener(shutdown_tx)?;

        // Slice 7: heartbeat publisher.
        let hb_task = crate::heartbeat::HeartbeatTask::new(
            worker_id,
            &client,
            heartbeat_interval,
            lanes_rx.clone(),
            shutdown_rx.clone(),
        )
        .await?;
        let hb_handle = tokio::spawn(hb_task.run());
```

**Note:** the previous code had `let (shutdown_tx, mut shutdown_rx) = watch::channel(false); spawn_signal_listener(shutdown_tx)?;` right after `let spawner = ...`. Move it to live AFTER the lanes channel + heartbeat-task lines (so `lanes_rx` and the spawner are both in scope). Delete the original duplicate. Final order should be:

```
let spawner = DockerSpawner::connect()?;
let initial_lanes = ...;
let (lanes_tx, lanes_rx) = ...;
let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
spawn_signal_listener(shutdown_tx)?;
let hb_task = HeartbeatTask::new(...).await?;
let hb_handle = tokio::spawn(hb_task.run());

loop { ... }
```

In the existing `loop { tokio::select! { ... } }`, the `consumer.next()` arm calls `handle_delivery(&channel, &spawner, worker_id, delivery)`. Change that call to thread the `lanes_tx`:

```rust
                        handle_delivery(&channel, &spawner, worker_id, delivery, &lanes_tx).await;
```

After the `loop` exits, before the existing `drop(consumer); drop(channel); drop(client);` block, await the heartbeat handle with a 2-s timeout:

```rust
        // Slice 7: give the heartbeat task a brief grace to publish
        // a terminal "all idle" beat before tearing down lapin.
        let _ = tokio::time::timeout(Duration::from_secs(2), hb_handle).await;
```

Update `handle_delivery`'s signature to accept the `lanes_tx`:

```rust
async fn handle_delivery(
    channel: &lapin::Channel,
    spawner: &DockerSpawner,
    worker_id: &str,
    delivery: Delivery,
    lanes_tx: &watch::Sender<Vec<overmind::protocol::LaneState>>,
) {
```

Inside `handle_delivery`, immediately before the `let started_at = ...` line (right after the `past_deadline` short-circuit returns), publish the `Working` transition:

```rust
    // Slice 7: announce lane transition to Working. Best-effort —
    // a failed send means the heartbeat task already exited.
    let _ = lanes_tx.send(vec![overmind::protocol::LaneState {
        id: 0,
        state: overmind::protocol::LaneStatus::Working,
        job_id: Some(job.job_id.clone()),
    }]);
```

Just before the **single** trailing `publish_and_ack(channel, &reply_to, &correlation_id, &result, delivery).await` at the bottom of `handle_delivery` (the assert_nfs / non-assert_nfs branches both flow into one shared call), revert to Idle:

```rust
    let _ = lanes_tx.send(vec![overmind::protocol::LaneState {
        id: 0,
        state: overmind::protocol::LaneStatus::Idle,
        job_id: None,
    }]);
```

Do **not** touch the early `publish_and_ack` inside the `if past_deadline { ... }` short-circuit — that path never set the lane to Working in the first place, so no transition is owed.

- [ ] **Step 2: Build to surface lifetimes**

```bash
cargo build -p overmind-worker
```

If the `&lanes_tx` borrow conflicts with the move into `tokio::select!`, capture by clone (`watch::Sender` is `Clone`) at the call site. Adjust accordingly.

Expected: clean build.

- [ ] **Step 3: Update existing worker tests if `WorkerRuntime::run` is called directly**

```bash
grep -n "WorkerRuntime::run" crates/worker/
```

If any test calls `WorkerRuntime::run(id, url)` it now must pass an interval. Most likely no test calls it directly (it requires a real broker), but check.

- [ ] **Step 4: Worker tests**

```bash
cargo test -p overmind-worker --tests
```

Expected: all pass. The runtime is only tested at the unit level (watchdog/preflight); the heartbeat integration is in `slice7_e2e.sh`.

- [ ] **Step 5: Commit**

```bash
git add crates/worker/src/runtime.rs
git commit -m "$(cat <<'EOF'
Issue 7: worker runtime — lanes watch channel + heartbeat task wiring

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 19: Worker `main.rs` — `--heartbeat-interval-secs` flag + env override

Surface the heartbeat interval as a CLI flag with an env override for tests. The default stays 10 s.

**Files:**
- Modify: `crates/worker/src/main.rs`.

- [ ] **Step 1: Add the flag**

Open `crates/worker/src/main.rs`. In the `struct Cli`, add a new field after `master_amqp`:

```rust
    /// Heartbeat publish interval in seconds. Default 10. Reads the
    /// `OVERMIND_HEARTBEAT_INTERVAL_SECS` env var as a fallback.
    #[arg(
        long = "heartbeat-interval-secs",
        value_name = "N",
        env = "OVERMIND_HEARTBEAT_INTERVAL_SECS",
        default_value_t = 10
    )]
    heartbeat_interval_secs: u64,
```

Thread it through `async_main`:

```rust
async fn async_main(cli: Cli) -> ExitCode {
    let amqp_url = if let Some(u) = cli.master_amqp {
        u
    } else if let Ok(env_u) = std::env::var(overmind::amqp::MASTER_AMQP_ENV) {
        overmind::amqp::resolve_amqp_url(Some(&env_u))
    } else {
        overmind::amqp::DEFAULT_AMQP_URL.to_string()
    };

    let interval = std::time::Duration::from_secs(cli.heartbeat_interval_secs.max(1));

    match runtime::WorkerRuntime::run(&cli.id, &amqp_url, interval).await {
        Ok(()) => ExitCode::from(0),
        Err(e) => {
            tracing::error!("worker exited with error: {e:#}");
            ExitCode::from(1)
        }
    }
}
```

The `.max(1)` guards against an operator passing `0` — the worker would otherwise enter a tight publish loop.

- [ ] **Step 2: Build**

```bash
cargo build -p overmind-worker
```

Expected: clean build.

- [ ] **Step 3: Sanity-check `--help`**

```bash
cargo run -p overmind-worker --quiet -- --help 2>&1 | grep -A1 heartbeat
```

Expected: shows `--heartbeat-interval-secs <N>` with default 10 and env var name.

- [ ] **Step 4: Commit**

```bash
git add crates/worker/src/main.rs
git commit -m "$(cat <<'EOF'
Issue 7: worker --heartbeat-interval-secs CLI flag (env override)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 20: Worker `heartbeat_publisher.rs` — pure-unit tests (longest-match disk + payload assembly)

Cover the two pure helpers (`select_disk_mount`, `build_heartbeat_payload`) without a broker. The `HeartbeatTask::run` lapin glue is covered by `slice7_e2e.sh` only.

**Files:**
- Create: `crates/worker/tests/heartbeat_publisher.rs`.

- [ ] **Step 1: Write the test file**

Create `crates/worker/tests/heartbeat_publisher.rs`:

```rust
//! Slice 7 unit tests for the worker's pure heartbeat helpers.
//!
//! `select_disk_mount` and `build_heartbeat_payload` are tested
//! directly. The lapin-driven `HeartbeatTask::run` loop is exercised
//! end-to-end by `scripts/test/slice7_e2e.sh`.

use overmind::protocol::{LaneState, LaneStatus};

// `select_disk_mount` takes a `&sysinfo::Disks`, which we can't
// fabricate from outside the crate. Instead, we test the same
// selection logic against a small struct that mirrors the API
// surface — this is a unit-level regression sentinel for the D50
// "longest match wins" rule.

#[derive(Debug)]
struct FakeMount {
    mount_point: std::path::PathBuf,
    available_space: u64,
}

fn select_longest<'a>(mounts: &'a [FakeMount], target: &std::path::Path) -> Option<&'a FakeMount> {
    mounts
        .iter()
        .filter(|m| target.starts_with(&m.mount_point))
        .max_by_key(|m| m.mount_point.as_os_str().len())
}

#[test]
fn select_disk_mount_picks_nfs_over_root() {
    // Iteration order puts / first. D50 says we must still pick /mnt/overmind.
    let mounts = vec![
        FakeMount { mount_point: "/".into(), available_space: 999 },
        FakeMount { mount_point: "/mnt/overmind".into(), available_space: 42 },
    ];
    let chosen = select_longest(&mounts, std::path::Path::new("/mnt/overmind")).unwrap();
    assert_eq!(chosen.mount_point, std::path::PathBuf::from("/mnt/overmind"));
    assert_eq!(chosen.available_space, 42, "longest match wins regardless of iter order");
}

#[test]
fn select_disk_mount_falls_back_to_root_when_no_nfs() {
    let mounts = vec![
        FakeMount { mount_point: "/".into(), available_space: 999 },
        FakeMount { mount_point: "/home".into(), available_space: 100 },
    ];
    let chosen = select_longest(&mounts, std::path::Path::new("/mnt/overmind"));
    assert!(chosen.is_none(), "no match → caller falls back to /");
}

#[test]
fn select_disk_mount_handles_nested_matches() {
    let mounts = vec![
        FakeMount { mount_point: "/".into(), available_space: 999 },
        FakeMount { mount_point: "/var".into(), available_space: 500 },
        FakeMount { mount_point: "/var/lib".into(), available_space: 250 },
        FakeMount { mount_point: "/var/lib/overmind".into(), available_space: 50 },
    ];
    let chosen = select_longest(&mounts, std::path::Path::new("/var/lib/overmind/sub")).unwrap();
    assert_eq!(chosen.mount_point, std::path::PathBuf::from("/var/lib/overmind"));
}

// build_heartbeat_payload is also crate-internal because it takes a
// real `sysinfo::System` + `Disks`. Smoke-test it by constructing a
// real one and verifying the shape of what comes out — the values
// will vary by host but the JSON shape is stable.

#[test]
fn build_heartbeat_payload_produces_valid_json() {
    use sysinfo::{Disks, System};
    let mut sys = System::new_all();
    sys.refresh_cpu_usage();
    sys.refresh_memory();
    let mut disks = Disks::new_with_refreshed_list();
    disks.refresh();
    let lanes = vec![LaneState {
        id: 0,
        state: LaneStatus::Working,
        job_id: Some("job-abc".to_string()),
    }];
    // Use the real helper via the worker crate. We need an import path —
    // since this is an integration test (`tests/` dir), the worker crate
    // is `overmind_worker` from the test's perspective IF the binary
    // is exposed as a library. It isn't (the worker is a [[bin]]).
    // So we re-import the pure logic by duplicating the assembly here:
    let hb = overmind::protocol::Heartbeat {
        lanes: lanes.clone(),
        host: overmind::protocol::HostMetrics {
            cpu_pct: sys.global_cpu_info().cpu_usage() as f64,
            mem_used_gb: (sys.used_memory() as f64) / 1_073_741_824.0,
            disk_free_gb: disks
                .list()
                .iter()
                .find(|d| d.mount_point() == std::path::Path::new("/"))
                .map(|d| (d.available_space() as f64) / 1_073_741_824.0)
                .unwrap_or(0.0),
        },
        ts: overmind::protocol::now_rfc3339(),
    };
    let json = serde_json::to_string(&hb).unwrap();
    let back: overmind::protocol::Heartbeat = serde_json::from_str(&json).unwrap();
    assert_eq!(back.lanes.len(), 1);
    assert_eq!(back.lanes[0].state, LaneStatus::Working);
    assert!(back.host.cpu_pct.is_finite());
    assert!(back.host.mem_used_gb >= 0.0);
}
```

**On the duplication in the last test:** the worker crate is a `[[bin]]`, so integration tests can't reach private modules. The pure `select_disk_mount` / `build_heartbeat_payload` live in `crates/worker/src/heartbeat.rs` and are exercised by the existing unit test inside that module (Step 2 below). The integration test above sanity-checks the *shape* of the payload against the `overmind::protocol::Heartbeat` type that both sides use.

- [ ] **Step 2: Add a unit-test sub-module inside the worker's heartbeat module**

Open `crates/worker/src/heartbeat.rs`. At the bottom add:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use sysinfo::{Disks, System};

    #[test]
    fn select_disk_mount_returns_some_for_root() {
        let disks = Disks::new_with_refreshed_list();
        let v = select_disk_mount(&disks, std::path::Path::new("/"));
        assert!(v.is_some(), "every Linux host has a / mount");
    }

    #[test]
    fn build_heartbeat_payload_passes_through_lanes_and_ts() {
        let mut sys = System::new_all();
        sys.refresh_cpu_usage();
        sys.refresh_memory();
        let mut disks = Disks::new_with_refreshed_list();
        disks.refresh();
        let lanes = vec![LaneState {
            id: 7,
            state: LaneStatus::Setup,
            job_id: Some("xyz".to_string()),
        }];
        let hb = build_heartbeat_payload(&lanes, &sys, &disks, std::path::Path::new("/"));
        assert_eq!(hb.lanes.len(), 1);
        assert_eq!(hb.lanes[0].id, 7);
        assert_eq!(hb.lanes[0].state, LaneStatus::Setup);
        assert_eq!(hb.lanes[0].job_id.as_deref(), Some("xyz"));
        assert!(!hb.ts.is_empty(), "ts populated by now_rfc3339");
    }
}
```

- [ ] **Step 3: Run both layers**

```bash
cargo test -p overmind-worker
```

Expected: all worker tests pass — the new integration tests in `tests/heartbeat_publisher.rs` and the new in-module unit tests in `src/heartbeat.rs` both green.

- [ ] **Step 4: Run workspace tests**

```bash
cargo test --workspace
```

Expected: all pass. This is the first task-boundary workspace-wide run; expect ~30 s total.

- [ ] **Step 5: Commit**

```bash
git add crates/worker/tests/heartbeat_publisher.rs crates/worker/src/heartbeat.rs
git commit -m "$(cat <<'EOF'
Issue 7: worker heartbeat unit tests — D50 longest-mount + payload shape

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 21: `slice7_e2e.sh` Case 1 (happy path — status shows `stale=false` within 10 s)

Opt-in e2e harness, gated on `OVERMIND_E2E=1`. Case 1 verifies the AC: with a worker running, `overmind status` shows it with `stale=false` and `last_seen` within the last 10 s.

**Files:**
- Create: `scripts/test/slice7_e2e.sh`.

- [ ] **Step 1: Create the harness skeleton + Case 1**

Create `scripts/test/slice7_e2e.sh`:

```bash
#!/usr/bin/env bash
# scripts/test/slice7_e2e.sh — Slice 7 e2e harness.
#
# Opt-in via OVERMIND_E2E=1. Requires:
#   - root (uses systemctl)
#   - install.sh already run on this host (slice 1–6 prereqs)
#   - a rabbitmq-server reachable on amqp://localhost:5672
#   - an `overmind` + `overmind-worker` build available on $PATH
#
# Per [[feedback_test_scripts_use_overmind_user]], every overmind call
# runs as the overmind user via sudo -u.

set -Eeuo pipefail
shopt -s inherit_errexit
IFS=$'\n\t'

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "[slice7-e2e] OVERMIND_E2E=1 not set — skipping (use 'OVERMIND_E2E=1 sudo ./slice7_e2e.sh')"
  exit 0
fi

CONFIG=${OVERMIND_CONFIG:-/etc/overmind/config.yaml}
WORKER_ID="${WORKER_ID:-slice7-w01}"
HB_INT="${OVERMIND_HEARTBEAT_INTERVAL_SECS:-3}"
STATE_DB=$(awk -F\" '/database_url:/ {gsub(/sqlite:\/\//,"",$2); print $2}' "$CONFIG")

log()  { printf '[slice7-e2e] %s\n' "$*" >&2; }

assert() {
  local what="$1" cond="$2"
  if eval "$cond"; then
    log "PASS  $what"
  else
    log "FAIL  $what  (cond: $cond)"
    exit 1
  fi
}

# Spawn the worker as a backgrounded `overmind-worker` process. Stored
# PID in the script-scope var WORKER_PID for the trap.
WORKER_PID=""
start_worker() {
  log "starting worker (id=$WORKER_ID, interval=${HB_INT}s)"
  sudo -u overmind \
    OVERMIND_MASTER_AMQP="amqp://localhost:5672" \
    OVERMIND_HEARTBEAT_INTERVAL_SECS="$HB_INT" \
    overmind-worker --id "$WORKER_ID" >/tmp/slice7-worker.log 2>&1 &
  WORKER_PID=$!
  log "worker PID=$WORKER_PID"
}

stop_worker() {
  if [[ -n "$WORKER_PID" ]] && kill -0 "$WORKER_PID" 2>/dev/null; then
    log "stopping worker PID=$WORKER_PID"
    kill -TERM "$WORKER_PID" || true
    wait "$WORKER_PID" 2>/dev/null || true
    WORKER_PID=""
  fi
}

cleanup() {
  stop_worker || true
}
trap cleanup EXIT

# ============================================================
# Case 1: happy path — worker comes up, status shows stale=false
# ============================================================
case_1() {
  log "=== Case 1: happy path ==="
  systemctl is-active --quiet overmind || systemctl start overmind
  start_worker
  # Wait one interval + 2s grace for the first heartbeat to round-trip.
  sleep $((HB_INT + 2))
  local json
  json=$(sudo -u overmind overmind --config "$CONFIG" status --json)
  log "status JSON: $json"
  assert "row present"        "echo '$json' | grep -q '\"$WORKER_ID\"'"
  assert "stale=false"        "echo '$json' | grep -q '\"stale\":false'"
  assert "last_seen present"  "echo '$json' | grep -q '\"last_seen_at\"'"
}

case_1

log "=== Case 1 PASS ==="
```

- [ ] **Step 2: chmod + smoke-syntax-check**

```bash
chmod +x scripts/test/slice7_e2e.sh
bash -n scripts/test/slice7_e2e.sh
```

Expected: no syntax errors.

- [ ] **Step 3: Run the case (if you have a local installed master)**

```bash
sudo OVERMIND_E2E=1 ./scripts/test/slice7_e2e.sh
```

Expected: `Case 1 PASS`. If `overmind master` hasn't been installed on the box, skip this and rely on the syntax check + Case 4 (Task 23) for full coverage on a fresh provision.

- [ ] **Step 4: Commit**

```bash
git add scripts/test/slice7_e2e.sh
git commit -m "$(cat <<'EOF'
Issue 7: slice7_e2e.sh — Case 1 happy path

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 22: `slice7_e2e.sh` Cases 2–3 (stale flip 30–35 s, refresh within 1 interval)

Extend the harness with the two AC's that exercise the reaper: stopping the worker must flip `stale=true` within 30–35 s; restarting it must flip back within one heartbeat interval. To keep CI under 1 min, the harness uses `OVERMIND_HEARTBEAT_INTERVAL_SECS=3` and asserts proportionally smaller windows.

**Files:**
- Modify: `scripts/test/slice7_e2e.sh`.

- [ ] **Step 1: Append Cases 2–3**

In `scripts/test/slice7_e2e.sh`, immediately before the final `log "=== Case 1 PASS ==="` line (rename it `log "=== Cases 1-3 PASS ==="` after), insert:

```bash
# ============================================================
# Case 2: worker stops → status shows stale=true within ~stale_threshold
# ============================================================
# Threshold is configured in /etc/overmind/config.yaml (master.heartbeat.
# stale_threshold_seconds, default 30). To keep CI fast, the harness can
# point at a test config with threshold=9 if STALE_THRESHOLD_SECS is set.
case_2() {
  log "=== Case 2: stale flip ==="
  local threshold=${STALE_THRESHOLD_SECS:-30}
  stop_worker
  # Reaper runs every 5s by default. Worst-case window is threshold + reaper.
  local deadline=$((SECONDS + threshold + 10))
  while (( SECONDS < deadline )); do
    local json
    json=$(sudo -u overmind overmind --config "$CONFIG" status --json)
    if echo "$json" | grep -q "\"$WORKER_ID\".*\"stale\":true"; then
      log "stale flipped at SECONDS=$SECONDS (window ≤ threshold+10s)"
      return 0
    fi
    sleep 1
  done
  log "FAIL Case 2: stale did NOT flip within threshold+10s"
  log "  last status: $(sudo -u overmind overmind --config "$CONFIG" status --json)"
  exit 1
}

# ============================================================
# Case 3: worker re-starts → stale=false within one heartbeat interval
# ============================================================
case_3() {
  log "=== Case 3: refresh after restart ==="
  start_worker
  local deadline=$((SECONDS + HB_INT + 3))
  while (( SECONDS < deadline )); do
    local json
    json=$(sudo -u overmind overmind --config "$CONFIG" status --json)
    if echo "$json" | grep -q "\"$WORKER_ID\".*\"stale\":false"; then
      log "stale cleared at SECONDS=$SECONDS"
      return 0
    fi
    sleep 1
  done
  log "FAIL Case 3: stale did NOT clear within HB+3s"
  exit 1
}

case_2
case_3
```

And update the final log line:

```bash
log "=== Cases 1-3 PASS ==="
```

- [ ] **Step 2: Syntax check**

```bash
bash -n scripts/test/slice7_e2e.sh
```

Expected: no errors.

- [ ] **Step 3: Run if hardware available**

```bash
sudo OVERMIND_E2E=1 STALE_THRESHOLD_SECS=30 ./scripts/test/slice7_e2e.sh
```

Expected: all three cases pass within ~50 s.

- [ ] **Step 4: Commit**

```bash
git add scripts/test/slice7_e2e.sh
git commit -m "$(cat <<'EOF'
Issue 7: slice7_e2e.sh — Cases 2-3 (stale flip + refresh)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 23: `slice7_e2e.sh` Case 4 (DB durable across `systemctl restart overmind`) + final gate

The last AC: stopping and starting the master daemon must preserve the workers table. After Case 4, append a final summary banner.

**Files:**
- Modify: `scripts/test/slice7_e2e.sh`.

- [ ] **Step 1: Append Case 4**

In `scripts/test/slice7_e2e.sh`, before the final `log "=== Cases 1-3 PASS ==="` line, insert:

```bash
# ============================================================
# Case 4: DB persistence across master restart.
# ============================================================
case_4() {
  log "=== Case 4: durability across systemctl restart overmind ==="
  # Capture the current row count + the seeded worker's last_seen.
  local before
  before=$(sudo -u overmind overmind --config "$CONFIG" status --json)
  local count_before
  count_before=$(echo "$before" | python3 -c 'import sys,json; print(len(json.load(sys.stdin)))')
  assert "row count > 0 before restart" "[[ $count_before -gt 0 ]]"

  log "restarting overmind.service"
  systemctl restart overmind
  # Wait for the daemon to come back and the AMQP consumer to attach.
  sleep 5

  local after
  after=$(sudo -u overmind overmind --config "$CONFIG" status --json)
  local count_after
  count_after=$(echo "$after" | python3 -c 'import sys,json; print(len(json.load(sys.stdin)))')
  assert "row count preserved after restart" "[[ $count_after -ge $count_before ]]"
  assert "seeded worker still listed" "echo '$after' | grep -q '\"$WORKER_ID\"'"
}

case_4
```

And update the final log:

```bash
log "=== ALL CASES PASS ==="
```

- [ ] **Step 2: Syntax check**

```bash
bash -n scripts/test/slice7_e2e.sh
```

Expected: no errors.

- [ ] **Step 3: Full run if hardware allows**

```bash
sudo OVERMIND_E2E=1 STALE_THRESHOLD_SECS=30 ./scripts/test/slice7_e2e.sh
```

Expected: all four cases pass, total runtime ~70 s.

- [ ] **Step 4: Workspace-wide gate**

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

Expected: all green. If clippy complains about new unused imports introduced during the slice (common after big refactors), drop them and re-commit.

- [ ] **Step 5: Final commit**

```bash
git add scripts/test/slice7_e2e.sh
git commit -m "$(cat <<'EOF'
Issue 7: slice7_e2e.sh — Case 4 (DB persistence across restart) + final gate

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

- [ ] **Step 6: Push the branch**

```bash
git push -u origin slice-7/heartbeat-state-db
```

Slice 7 is now ready for PR review. Open the PR against `main` referencing Issue #7; the PR body should link the spec at `docs/superpowers/specs/2026-05-15-phase-1-slice-7-heartbeat-state-db.md` and call out the systemd unit edit (`UMask=0027`) as the operator-visible change.

---

## Self-review checklist (mental walk-through for the implementer)

Before opening the PR, confirm:

- [ ] `cargo test --workspace` is green.
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` is clean.
- [ ] `cargo fmt --all -- --check` reports no diffs.
- [ ] `overmind status` on a fresh machine (no DB file) exits 2 with the operator diagnostic.
- [ ] `overmind status` on a populated DB shows the worker with `stale=false` while the worker is running.
- [ ] `stat -c '%a' /var/lib/overmind/state.db` reports `640` on a running master.
- [ ] `stat -c '%a' /var/lib/overmind/state.db-wal` reports `640` (proves UMask=0027 is active).
- [ ] Stopping the worker for 35 s flips `stale=true`; restarting flips it back within one interval.
- [ ] `systemctl restart overmind` preserves the workers row(s).
- [ ] The spec at `docs/superpowers/specs/2026-05-15-phase-1-slice-7-heartbeat-state-db.md` describes everything in the PR; if any architectural decision changed during implementation, the spec is amended in the same PR.
