# Phase 1 / Slice 5 — NFS export + worker fstab mount + tracer reads NFS marker Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Wire NFS into the tracer-bullet flow. By the end, the master exports `/srv/overmind/test-marker.txt`, an Ubuntu worker idempotently fstab-mounts the export at `/mnt/overmind`, and `overmind submit-test-job --assert-nfs <worker-id>` spawns a tracer container that reads the marker, echoes its contents back through `test.results.<job_id>`, and the master diffs the returned value against the local copy.

**Architecture:** A new `MasterSection.nfs_host` config field carries the master's private-network-reachable hostname into the worker bootstrap. `Job` gains an `assert_nfs: bool` field (additive, default false); `JobResult` gains `tracer_stdout: Option<String>` (additive, default None). A new `crates/master/src/nfs.rs` module owns marker-path resolution, local marker reads, and `reset_marker()`. The master CLI gains a `reset-nfs-marker` subcommand and a `--assert-nfs` flag on `submit-test-job`. `scripts/install.sh` writes the marker via a new `step 06.7 test-marker`. `scripts/worker-bootstrap.sh` gains a `step_03_5_fstab_mount` that manages a `# >>> overmind nfs <<<` idempotent block in `/etc/fstab` and runs `mount -a` only when the block changes or `/mnt/overmind` is not yet a mountpoint. The worker's `DockerSpawner` gains a `run_with_assertions` variant that bind-mounts `/mnt/overmind:ro` and captures container stdout up to 4 KiB. The worker runtime gains a preflight (with injectable probe closure) and an in-flight watchdog (with the same injectable probe + a `DockerKill` trait double for tests) that fire only when `assert_nfs=true`.

**Tech Stack:** Rust 2021, tokio (current-thread runtime for the master CLI paths), clap v4 (derive), `serde_yml`, bollard, system `ssh`/`scp` (unchanged from Slice 4), bash for `install.sh` and `worker-bootstrap.sh`, `docker compose` for the opt-in e2e harness.

**Spec:** `docs/superpowers/specs/2026-05-15-phase-1-slice-5-nfs-tracer-marker.md`

---

## Working assumptions for the implementer

- Branch: create `slice-5/nfs-tracer-marker` off `main`. Each task ends in a commit on this branch.
- TDD style follows Slices 2/3/4: red commits compile but the new tests fail at runtime. Red commit messages include `(TDD red)`; the matching green commit drops the tag.
- Wherever a step says `cargo test -p overmind <filter>`, restrict the test selection so the rest of the workspace's tests aren't re-run on each iteration. Run `cargo test --workspace` only at task boundaries.
- Wherever a step says `Run:` followed by a command, run it from the repo root unless otherwise specified.
- All new Rust unit/integration tests are hermetic — they MUST run without Docker, without an NFS server, and without root. The Docker-touching tests in `crates/worker` are gated behind the existing pattern: `#[ignore]` or `if std::env::var("OVERMIND_DOCKER_TESTS").is_err() { return; }` so `cargo test` stays green on a workstation without Docker.
- The real NFS + real Docker path lives in `scripts/test/slice5_e2e.sh`, opt-in via `OVERMIND_E2E=1`. Tasks 14–17 build it incrementally.
- No new workspace dependencies. `nix`-style chown happens via `std::os::unix::fs::chown` (stable on Linux/macOS since Rust 1.73) — no `nix` crate is added.

---

## File map

**Create:**
- `crates/master/src/nfs.rs` — module: `marker_path`, `read_local_marker`, `reset_marker`, `set_marker_perms` (Tasks 3–4)
- `crates/master/tests/nfs.rs` — integration tests for `reset_marker` against a tempdir (Tasks 3–4)
- `scripts/test/slice5_e2e.sh` — opt-in `OVERMIND_E2E=1` end-to-end harness (Tasks 15–17)
- `scripts/test/nfs_server.entrypoint.sh` — entrypoint for the compose NFS server container (Task 14)

**Modify:**
- `crates/master/src/lib.rs` — add `pub mod nfs;` (Task 3)
- `crates/master/src/config.rs` — add `MasterSection.nfs_host: String` + validate + tests (Task 1)
- `crates/master/src/protocol.rs` — add `Job.assert_nfs`, `JobResult.tracer_stdout` + tests (Task 2)
- `crates/master/src/main.rs` — add `Commands::ResetNfsMarker` + `--assert-nfs` flag on `SubmitTestJob` (Tasks 5–6)
- `crates/master/src/submit.rs` — `--assert-nfs` flag handling + marker diff (Task 6)
- `crates/master/src/bootstrap.rs` — pass `cfg.master.nfs_host` as the 6th positional arg (Task 8)
- `crates/master/tests/cli.rs` — CLI integration tests for `reset-nfs-marker` and `submit-test-job --assert-nfs` master-side fast-fails (Tasks 5–6)
- `crates/master/tests/bootstrap.rs` — drift-guard test for `script_does_not_embed_nfs_host` + 6th-arg passing (Task 8)
- `crates/master/tests/config.rs` — `nfs_host` validation tests (Task 1)
- `crates/master/tests/protocol.rs` — `Job.assert_nfs` + `JobResult.tracer_stdout` round-trip + back-compat (Task 2)
- `crates/worker/Cargo.toml` — add `tempfile.workspace = true` to `[dev-dependencies]` for the runtime unit tests (Task 11)
- `crates/worker/src/docker.rs` — `ContainerWithStdout`, `MAX_STDOUT_BYTES`, `run_with_assertions` (Task 10)
- `crates/worker/src/runtime.rs` — `preflight_nfs`, `watchdog`, `DockerKill` trait, branch on `assert_nfs` in `handle_delivery` (Tasks 11–13)
- `scripts/install.sh` — new `step 06.7 test-marker` (Task 7)
- `scripts/worker-bootstrap.sh` — accept the 6th positional `NFS_HOST`, add `step_03_5_fstab_mount` (Task 9)
- `scripts/test/bootstrap_e2e.compose.yaml` — add `nfs-server` service (Task 14)
- `scripts/test/bootstrap_e2e.sh` — call the new step's verification, pass `nfs_host` in the rendered config (Task 14)
- `docs/examples/config.minimal.yaml` — add `nfs_host: "localhost"` with explanatory comment (Task 1)

---

## Task 1: Add `master.nfs_host` config field

**Files:**
- Modify: `crates/master/src/config.rs`
- Modify: `crates/master/tests/config.rs` (may need to create if it does not exist)
- Modify: `docs/examples/config.minimal.yaml`

- [ ] **Step 1: Read the current config to confirm where to insert**

Run: `grep -n "nfs_export\|MasterSection\|master_fields" crates/master/src/config.rs`

Expected: the `MasterSection` struct, the `master_fields` array inside `validate()`, and the `MINIMAL_VALID` test constant.

- [ ] **Step 2: Write failing tests for the new field — `nfs_host` missing**

Append to `crates/master/src/config.rs`'s `mod tests` (just before the closing `}` of the tests module):

```rust
    #[test]
    fn nfs_host_missing_field_returns_parse_error() {
        // master section without nfs_host
        let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
workers: []
"#;
        let f = write_tmp_yaml(body);
        let err = load_from_path(f.path()).unwrap_err();
        match err {
            ConfigError::Parse(inner, _) => {
                assert!(
                    inner.to_string().contains("nfs_host"),
                    "expected missing-field error mentioning 'nfs_host', got: {inner}"
                );
            }
            other => panic!("expected Parse, got {other:?}"),
        }
    }

    #[test]
    fn empty_master_nfs_host_rejected() {
        let body = body_with_master_field("nfs_host", "");
        let f = write_tmp_yaml(&body);
        let err = load_from_path(f.path()).unwrap_err();
        match err {
            ConfigError::Validate(msg, _) => assert!(
                msg.contains("master.nfs_host is empty"),
                "got: {msg}"
            ),
            other => panic!("expected Validate, got {other:?}"),
        }
    }

    #[test]
    fn whitespace_only_master_nfs_host_rejected() {
        let body = body_with_master_field("nfs_host", "   ");
        let f = write_tmp_yaml(&body);
        let err = load_from_path(f.path()).unwrap_err();
        match err {
            ConfigError::Validate(msg, _) => assert!(
                msg.contains("master.nfs_host is empty"),
                "got: {msg}"
            ),
            other => panic!("expected Validate, got {other:?}"),
        }
    }
```

These tests reuse the existing `write_tmp_yaml` and `body_with_master_field` helpers. The `body_with_master_field` helper's template needs `nfs_host` to be present (so the `field: "<old>"` replace pattern hits) — that update lands in step 4.

- [ ] **Step 3: Run tests to confirm they fail**

Run: `cargo test -p overmind --lib config::tests::nfs_host -- --nocapture`

Expected: three failures, with messages mentioning either "field 'nfs_host' not found in template" (the `body_with_master_field` helper) or "missing field `nfs_host`" (serde). Either failure form is fine — we'll fix both in the next steps.

- [ ] **Step 4: Update all existing `MINIMAL_VALID` / template constants in `config.rs` tests to include `nfs_host`**

Open `crates/master/src/config.rs`. For every YAML literal in the tests that has a `master:` section, add `  nfs_host: "localhost"` immediately after the `nfs_export: ...` line. Locations (read each one and confirm the master block before editing):

- `MINIMAL_VALID` constant
- `UNKNOWN_TOP_LEVEL` constant
- `UNKNOWN_MASTER_FIELD` constant
- `UNKNOWN_WORKER_FIELD_LANE_RESOURCES` constant
- The `os_ubuntu_and_macos_both_accepted` inline yaml
- The `unknown_os_variant_rejected` inline yaml
- The `body` constants in `load_missing_required_field_returns_parse_error`, `duplicate_worker_id_rejected`, `empty_worker_id_rejected`, `empty_worker_host_rejected`, `empty_worker_ssh_user_rejected`, `max_lanes_zero_rejected`, `enabled_false_worker_passes_validation`
- The `body_with_master_field` helper's template string

Example diff for `MINIMAL_VALID`:

```rust
const MINIMAL_VALID: &str = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"

workers:
  - id: worker-01
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
"#;
```

In `load_missing_required_field_returns_parse_error`, the body deliberately omits `rabbitmq_url`. Add `nfs_host: "localhost"` to that body so the missing-field error continues to be specifically about `rabbitmq_url`.

- [ ] **Step 5: Add the field to `MasterSection`**

Locate `MasterSection` in `crates/master/src/config.rs` and add `nfs_host` after `nfs_export`:

```rust
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MasterSection {
    pub bind_addr: String,
    pub rabbitmq_url: String,
    pub database_url: String,
    pub docker_registry: String,
    pub nfs_export: String,
    pub nfs_host: String,
}
```

- [ ] **Step 6: Add the field to `validate()`'s `master_fields` array**

In `crates/master/src/config.rs`, locate the `master_fields` array in `validate()` and append the new tuple:

```rust
let master_fields = [
    ("bind_addr", &cfg.master.bind_addr),
    ("rabbitmq_url", &cfg.master.rabbitmq_url),
    ("database_url", &cfg.master.database_url),
    ("docker_registry", &cfg.master.docker_registry),
    ("nfs_export", &cfg.master.nfs_export),
    ("nfs_host", &cfg.master.nfs_host),
];
```

- [ ] **Step 7: Run config tests — all green**

Run: `cargo test -p overmind --lib config -- --nocapture`

Expected: PASS for all config tests, including the three new `nfs_host` tests.

- [ ] **Step 8: Update `docs/examples/config.minimal.yaml`**

Open `docs/examples/config.minimal.yaml` and add `nfs_host` after `nfs_export`:

```yaml
# Overmind master config — Phase 1 minimum (PRD §15.1 subset)
#
# Only the `master` and `workers` sections are recognized in Phase 1.
# `accounts`, `projects`, `policies`, `notifications`, and worker
# `lane_resources` arrive in later phases and are rejected if present.

master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  # The master's NFS host as workers should mount it. "localhost" works
  # for a single-box smoke; remote workers MUST set this to the master's
  # private-network-reachable name or address.
  nfs_host: "localhost"

workers:
  - id: worker-01
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
```

- [ ] **Step 9: Run the full workspace tests**

Run: `cargo test --workspace`

Expected: PASS. Some bootstrap/cli/submit tests parse the example config or their own YAML — they should all still parse because we added the field everywhere it appears. If a test fails with "missing field `nfs_host`", locate the YAML and add the field there.

- [ ] **Step 10: Commit**

```bash
git checkout -b slice-5/nfs-tracer-marker
git add crates/master/src/config.rs docs/examples/config.minimal.yaml
git commit -m "$(cat <<'EOF'
Issue 5: master.nfs_host config field + validate

Adds a required `nfs_host` string to the master section, used by Slice 5
to render the worker's /etc/fstab entry. Validate rejects empty and
whitespace-only values; no host-syntax validation (operators may use IP,
DNS name, or any other reachable string).

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

If the commit also picks up other config-test YAML edits (the cascading `nfs_host:` insertions), include those in the same commit. The diff should be cohesive.

---

## Task 2: Add `Job.assert_nfs` and `JobResult.tracer_stdout`

**Files:**
- Modify: `crates/master/src/protocol.rs`
- Modify: `crates/master/tests/protocol.rs` (create if missing — it's a fresh integration test file)

- [ ] **Step 1: Confirm whether `crates/master/tests/protocol.rs` exists**

Run: `ls crates/master/tests/`

Expected output includes `protocol.rs`. If not, the tests below go into the inline `mod tests` at the bottom of `crates/master/src/protocol.rs` (which currently has none — we'll add it).

For the rest of this task we assume tests live alongside `protocol.rs` source — at minimum, the round-trip tests work as either inline `#[cfg(test)] mod tests` or as `crates/master/tests/protocol.rs` integration tests. Use the inline form if the file already imports `chrono` / `serde_json`; otherwise use the integration test file.

- [ ] **Step 2: Write failing tests — round-trip with and without the new fields**

Add to `crates/master/tests/protocol.rs` (creating the file if needed):

```rust
//! Slice 5 protocol additions: Job.assert_nfs, JobResult.tracer_stdout.

use overmind::protocol::{Job, JobResult, JobStatus};

fn sample_job(assert_nfs: bool) -> Job {
    Job {
        job_id: "abc-123".to_string(),
        worker_id: "worker-01".to_string(),
        image: "busybox:latest".to_string(),
        cmd: vec!["echo".to_string(), "hello".to_string()],
        submitted_at: "2026-05-15T00:00:00.000Z".to_string(),
        deadline_at: "2026-05-15T00:00:30.000Z".to_string(),
        timeout_ms: 30_000,
        assert_nfs,
    }
}

#[test]
fn job_round_trip_with_assert_nfs_true() {
    let j = sample_job(true);
    let s = serde_json::to_string(&j).expect("serialize");
    assert!(s.contains("\"assert_nfs\":true"), "got: {s}");
    let back: Job = serde_json::from_str(&s).expect("deserialize");
    assert!(back.assert_nfs);
}

#[test]
fn job_serializes_assert_nfs_false_omits_field() {
    let j = sample_job(false);
    let s = serde_json::to_string(&j).expect("serialize");
    assert!(
        !s.contains("assert_nfs"),
        "expected assert_nfs:false to be elided, got: {s}"
    );
}

#[test]
fn old_payload_without_assert_nfs_parses_to_false() {
    // Mirrors a Slice 2/3/4 payload that has none of the new fields.
    let s = r#"{
        "job_id":"x",
        "worker_id":"w",
        "image":"busybox:latest",
        "cmd":["echo","hi"],
        "submitted_at":"2026-05-15T00:00:00.000Z",
        "deadline_at":"2026-05-15T00:00:30.000Z",
        "timeout_ms":30000
    }"#;
    let j: Job = serde_json::from_str(s).expect("deserialize");
    assert!(!j.assert_nfs);
}

fn sample_result(tracer_stdout: Option<String>) -> JobResult {
    JobResult {
        job_id: "abc-123".to_string(),
        worker_id: "worker-01".to_string(),
        status: JobStatus::Success,
        exit_code: Some(0),
        container_id: Some("c1".to_string()),
        started_at: Some("2026-05-15T00:00:01.000Z".to_string()),
        ended_at: Some("2026-05-15T00:00:02.000Z".to_string()),
        error: None,
        tracer_stdout,
    }
}

#[test]
fn job_result_round_trip_with_tracer_stdout() {
    let r = sample_result(Some("overmind-master-1700000000\n".to_string()));
    let s = serde_json::to_string(&r).expect("serialize");
    assert!(s.contains("\"tracer_stdout\":\"overmind-master-1700000000\\n\""), "got: {s}");
    let back: JobResult = serde_json::from_str(&s).expect("deserialize");
    assert_eq!(back.tracer_stdout.as_deref(), Some("overmind-master-1700000000\n"));
}

#[test]
fn job_result_serializes_none_tracer_stdout_omits_field() {
    let r = sample_result(None);
    let s = serde_json::to_string(&r).expect("serialize");
    assert!(
        !s.contains("tracer_stdout"),
        "expected tracer_stdout:None to be elided, got: {s}"
    );
}

#[test]
fn old_job_result_without_tracer_stdout_parses_to_none() {
    let s = r#"{
        "job_id":"x","worker_id":"w","status":"Success","exit_code":0,
        "container_id":"c","started_at":null,"ended_at":null,"error":null
    }"#;
    let r: JobResult = serde_json::from_str(s).expect("deserialize");
    assert!(r.tracer_stdout.is_none());
}
```

- [ ] **Step 3: Run the failing tests**

Run: `cargo test -p overmind --test protocol 2>&1 | tail -40`

Expected: compile errors `no field 'assert_nfs' on type 'Job'` and `no field 'tracer_stdout' on type 'JobResult'` (or, after Step 4's edits, runtime failures). The point is: the new tests do not pass.

- [ ] **Step 4: Add the new fields to `Job` and `JobResult`**

Edit `crates/master/src/protocol.rs`:

```rust
//! Wire format for the master ↔ worker tracer-bullet messages.
//!
//! These types are serialized as JSON and carried as the body of AMQP
//! messages. The struct field order matches the spec in
//! `docs/superpowers/specs/2026-05-13-phase-1-slice-2-tracer-bullet.md`
//! and (for the Slice 5 additions) the spec in
//! `docs/superpowers/specs/2026-05-15-phase-1-slice-5-nfs-tracer-marker.md`.

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    pub job_id: String,
    pub worker_id: String,
    pub image: String,
    pub cmd: Vec<String>,
    pub submitted_at: String,
    pub deadline_at: String,
    pub timeout_ms: u64,

    /// Slice 5: when true, the worker (a) bind-mounts /mnt/overmind:ro
    /// into the container, (b) captures stdout into
    /// JobResult.tracer_stdout, (c) runs an NFS preflight and an
    /// in-flight watchdog. Default false preserves Slice 2/3/4 tracer
    /// behaviour.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub assert_nfs: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobStatus {
    Success,
    Failure,
    Expired,
}

/// RFC3339 UTC timestamp with millisecond precision — the format used
/// throughout the master/worker wire protocol.
pub fn now_rfc3339() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobResult {
    pub job_id: String,
    pub worker_id: String,
    pub status: JobStatus,
    pub exit_code: Option<i64>,
    pub container_id: Option<String>,
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
    pub error: Option<String>,

    /// Slice 5: first MAX_STDOUT_BYTES (4096) of the container's stdout,
    /// captured only when Job.assert_nfs was true. None when assert_nfs
    /// was false or capture was not requested. Truncated outputs end
    /// with the literal "[truncated]" suffix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracer_stdout: Option<String>,
}
```

- [ ] **Step 5: Fix all existing `Job` and `JobResult` constructors so they include the new fields**

Run: `grep -rn "Job {" crates/ scripts/ | grep -v "// Slice\|Job {} =\|JobResult\|JobStatus" | head -20`

Expected: hits in `crates/master/src/submit.rs`, `crates/worker/src/runtime.rs`, possibly tests. For each `Job { ... }` literal, add `assert_nfs: false,`. For each `JobResult { ... }` literal, add `tracer_stdout: None,`.

Concretely: in `crates/master/src/submit.rs`, the `Job` literal around line 134 needs `assert_nfs: false,`. In `crates/worker/src/runtime.rs`, every `JobResult` literal (there are three: the `Expired` branch, the `Success` branch, the `Failure` branch) needs `tracer_stdout: None,`.

- [ ] **Step 6: Run the protocol tests — green**

Run: `cargo test -p overmind --test protocol -- --nocapture`

Expected: PASS for all six new tests.

- [ ] **Step 7: Run the full workspace tests**

Run: `cargo test --workspace`

Expected: PASS. Any worker-side test that constructs `JobResult` inline will have been updated in Step 5 — if any are missed, the compiler will tell you which file and line.

- [ ] **Step 8: Commit**

```bash
git add crates/master/src/protocol.rs crates/master/tests/protocol.rs crates/master/src/submit.rs crates/worker/src/runtime.rs
git commit -m "$(cat <<'EOF'
Issue 5: Job.assert_nfs + JobResult.tracer_stdout

Additive protocol fields for the Slice 5 NFS assertion mode. Both fields
default-friendly via serde(default + skip_serializing_if) so an
older-shape Job/JobResult parses cleanly into the new types. Existing
constructors updated to include the new defaults.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 3: Create `crates/master/src/nfs.rs` — `marker_path` and `read_local_marker`

**Files:**
- Create: `crates/master/src/nfs.rs`
- Modify: `crates/master/src/lib.rs` (add `pub mod nfs;`)

- [ ] **Step 1: Inline failing test — `marker_path`**

Create `crates/master/src/nfs.rs` with the failing test (we'll add the production code in step 4):

```rust
//! Slice 5: NFS test-marker helpers.
//!
//! Resolves the master's local copy of /srv/overmind/test-marker.txt,
//! reads its contents, and (re)writes it under `overmind reset-nfs-marker`.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::MasterConfig;

pub const MARKER_FILENAME: &str = "test-marker.txt";

pub fn marker_path(cfg: &MasterConfig) -> PathBuf {
    Path::new(&cfg.master.nfs_export).join(MARKER_FILENAME)
}

pub fn read_local_marker(cfg: &MasterConfig) -> io::Result<String> {
    std::fs::read_to_string(marker_path(cfg))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{MasterConfig, MasterSection};

    fn cfg_with_export(export: &str) -> MasterConfig {
        MasterConfig {
            master: MasterSection {
                bind_addr: "0.0.0.0:8080".to_string(),
                rabbitmq_url: "amqp://localhost:5672".to_string(),
                database_url: "sqlite:///var/overmind/state.db".to_string(),
                docker_registry: "localhost:5000".to_string(),
                nfs_export: export.to_string(),
                nfs_host: "localhost".to_string(),
            },
            workers: vec![],
        }
    }

    #[test]
    fn marker_path_joins_nfs_export_with_marker_filename() {
        let cfg = cfg_with_export("/srv/overmind");
        assert_eq!(marker_path(&cfg), Path::new("/srv/overmind/test-marker.txt"));
    }

    #[test]
    fn read_local_marker_missing_returns_io_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg = cfg_with_export(dir.path().to_str().unwrap());
        let err = read_local_marker(&cfg).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn read_local_marker_returns_file_contents() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("test-marker.txt");
        std::fs::write(&path, "overmind-master-1700000000\n").expect("write");
        let cfg = cfg_with_export(dir.path().to_str().unwrap());
        let got = read_local_marker(&cfg).expect("read");
        assert_eq!(got, "overmind-master-1700000000\n");
    }
}
```

- [ ] **Step 2: Register the module in `lib.rs`**

Open `crates/master/src/lib.rs` and add `pub mod nfs;` in alphabetical position:

```rust
pub mod amqp;
pub mod bootstrap;
pub mod config;
pub mod nfs;
pub mod protocol;
pub mod submit;
```

- [ ] **Step 3: Verify build + test outcome**

Run: `cargo test -p overmind --lib nfs::tests`

Expected: PASS (these tests don't need an implementation beyond what's already in the file).

- [ ] **Step 4: Commit**

```bash
git add crates/master/src/nfs.rs crates/master/src/lib.rs
git commit -m "$(cat <<'EOF'
Issue 5: nfs.rs module — marker_path + read_local_marker

Resolves the master's local copy of /srv/overmind/test-marker.txt from
the config's nfs_export path. Local read used by --assert-nfs to know
the expected marker content before publishing the job.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 4: `reset_marker` writes content + 1000:1000 + 0644

**Files:**
- Modify: `crates/master/src/nfs.rs`

- [ ] **Step 1: Add failing tests for `reset_marker`**

Append to `crates/master/src/nfs.rs`'s `mod tests`:

```rust
    #[test]
    fn reset_marker_writes_ts_content() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg = cfg_with_export(dir.path().to_str().unwrap());
        super::reset_marker(&cfg, /* set_perms */ false).expect("reset");
        let path = marker_path(&cfg);
        let content = std::fs::read_to_string(&path).expect("read");
        assert!(
            content.starts_with("overmind-master-"),
            "expected ts content prefix, got: {content:?}"
        );
        assert!(content.ends_with('\n'), "content should end with newline");
        let ts_str = content
            .trim()
            .strip_prefix("overmind-master-")
            .expect("ts present");
        let ts: u64 = ts_str.parse().expect("ts parses as u64");
        // Within the last hour and not in the future — sanity check.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert!(ts <= now, "ts {ts} > now {now}");
        assert!(ts >= now - 3600, "ts {ts} too old for now={now}");
    }

    #[test]
    fn reset_marker_overwrites_existing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg = cfg_with_export(dir.path().to_str().unwrap());
        let path = marker_path(&cfg);
        std::fs::write(&path, "overmind-master-1700000000\n").expect("seed");
        super::reset_marker(&cfg, false).expect("reset");
        let content = std::fs::read_to_string(&path).expect("read");
        assert_ne!(content, "overmind-master-1700000000\n");
        assert!(content.starts_with("overmind-master-"));
    }
```

(The `false` second arg to `reset_marker` is the `set_perms` toggle — tests skip the `chown 1000:1000` step because they run as a non-root user against a tempdir that the test user owns. The CLI passes `true` in production.)

- [ ] **Step 2: Run the failing tests**

Run: `cargo test -p overmind --lib nfs::tests::reset_marker`

Expected: compile error — `reset_marker` is not defined.

- [ ] **Step 3: Implement `reset_marker` + `set_marker_perms`**

Append below the `read_local_marker` function (before `#[cfg(test)] mod tests`):

```rust
/// Write `/srv/overmind/test-marker.txt` (or the cfg-resolved path) with
/// a fresh `overmind-master-<unix-ts>\n` body. When `set_perms` is true,
/// also chowns the file to `1000:1000` and chmods to `0644` — this path
/// requires the calling process to have CAP_CHOWN (typically root). Tests
/// pass `set_perms=false` so they work without root.
pub fn reset_marker(cfg: &MasterConfig, set_perms: bool) -> io::Result<()> {
    let path = marker_path(cfg);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let body = format!("overmind-master-{ts}\n");
    std::fs::write(&path, body)?;
    if set_perms {
        set_marker_perms(&path)?;
    }
    Ok(())
}

/// chown 1000:1000 + chmod 0644. Separate from `reset_marker` so tests
/// can exercise the write path without root.
pub fn set_marker_perms(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::os::unix::fs::chown(path, Some(1000), Some(1000))?;
    let perms = std::fs::Permissions::from_mode(0o644);
    std::fs::set_permissions(path, perms)?;
    Ok(())
}
```

- [ ] **Step 4: Run the tests — green**

Run: `cargo test -p overmind --lib nfs::tests`

Expected: PASS for all five `nfs::tests`.

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/nfs.rs
git commit -m "$(cat <<'EOF'
Issue 5: nfs::reset_marker — write timestamped marker

reset_marker overwrites <nfs_export>/test-marker.txt with a fresh
"overmind-master-<unix-ts>\n" body and (optionally) chowns 1000:1000 +
chmods 0644. The set_perms toggle is hoisted out so tests can run
without root.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 5: Master CLI: `reset-nfs-marker` subcommand

**Files:**
- Modify: `crates/master/src/main.rs`
- Modify: `crates/master/tests/cli.rs`

- [ ] **Step 1: Add a failing CLI integration test**

Append to `crates/master/tests/cli.rs`:

```rust
// ===== Slice 5: reset-nfs-marker =====

#[test]
fn reset_nfs_marker_writes_marker_to_nfs_export() {
    use std::fs;
    let tmp = tempfile::tempdir().expect("tempdir");
    let export_dir = tmp.path().join("srv-overmind");
    fs::create_dir(&export_dir).expect("mkdir");

    let cfg_path = tmp.path().join("overmind.yaml");
    fs::write(
        &cfg_path,
        format!(
            r#"master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "{}"
  nfs_host: "localhost"
workers: []
"#,
            export_dir.display()
        ),
    )
    .expect("write cfg");

    let bin = env!("CARGO_BIN_EXE_overmind");
    let out = std::process::Command::new(bin)
        .arg("--config")
        .arg(&cfg_path)
        .arg("reset-nfs-marker")
        .env("OVERMIND_SKIP_PERMS", "1")
        .output()
        .expect("spawn");

    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let marker_path = export_dir.join("test-marker.txt");
    let body = fs::read_to_string(&marker_path).expect("marker exists");
    assert!(body.starts_with("overmind-master-"), "got: {body:?}");
}

#[test]
fn reset_nfs_marker_unknown_config_exits_2() {
    let bin = env!("CARGO_BIN_EXE_overmind");
    let out = std::process::Command::new(bin)
        .arg("--config")
        .arg("/this/path/does/not/exist.yaml")
        .arg("reset-nfs-marker")
        .output()
        .expect("spawn");
    assert!(!out.status.success());
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("failed to read"), "stderr: {stderr}");
}
```

The first test uses `OVERMIND_SKIP_PERMS=1` to tell the CLI to skip the `chown 1000:1000` step (so the test works as a non-root user). That env knob is added in step 3.

- [ ] **Step 2: Run the failing tests**

Run: `cargo test -p overmind --test cli reset_nfs_marker -- --nocapture`

Expected: compile error or runtime failure — the CLI subcommand doesn't exist yet.

- [ ] **Step 3: Add the subcommand to `main.rs`**

Open `crates/master/src/main.rs`. Add a new variant to `Commands`:

```rust
#[derive(Debug, Subcommand)]
enum Commands {
    /// Run the master daemon (Slice 1 stub: idle until SIGTERM)
    Master,
    /// Load and validate the config, then print it as YAML
    Status,
    /// Publish a test job to the named worker and wait for the reply
    SubmitTestJob {
        /// Worker id, must be present in the config's workers[]
        #[arg(value_name = "worker-id")]
        worker_id: String,
    },
    /// Bootstrap an Ubuntu worker over SSH (idempotent). Resolves the
    /// worker from --config, scps the worker binary and rendered systemd
    /// unit, and runs scripts/worker-bootstrap.sh remotely.
    BootstrapWorker {
        /// Worker id, must be present in the config's workers[]
        #[arg(value_name = "worker-id")]
        worker_id: String,
        /// Override the SSH private key path. Default: the `overmind`
        /// system user's ~/.ssh/id_ed25519 (resolved via `getent passwd`).
        #[arg(long = "ssh-identity", value_name = "PATH")]
        ssh_identity: Option<std::path::PathBuf>,
    },
    /// Overwrite <nfs_export>/test-marker.txt with a fresh
    /// "overmind-master-<unix-ts>\n" body and chown 1000:1000 + chmod 0644.
    /// Use this to recover after `rm`ing the marker for an --assert-nfs
    /// test, or any time you want a fresh ts.
    ResetNfsMarker,
}
```

Extend the dispatch in `main()` to handle the new variant:

```rust
        Some(Commands::ResetNfsMarker) => run_reset_nfs_marker(&cli.config),
```

Add the implementation function below `run_bootstrap_worker`:

```rust
fn run_reset_nfs_marker(config_path: &std::path::Path) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    let set_perms = std::env::var("OVERMIND_SKIP_PERMS").is_err();
    match overmind::nfs::reset_marker(&cfg, set_perms) {
        Ok(()) => {
            eprintln!(
                "[overmind] wrote {}",
                overmind::nfs::marker_path(&cfg).display()
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            let _ = writeln!(
                io::stderr(),
                "error: reset-nfs-marker failed for {}: {e} (need root, or set OVERMIND_SKIP_PERMS=1 to skip chown)",
                overmind::nfs::marker_path(&cfg).display()
            );
            ExitCode::from(1)
        }
    }
}
```

`OVERMIND_SKIP_PERMS=1` is the test-only escape hatch. It's intentionally undocumented in `--help` (mirroring how Slice 2's `OVERMIND_TEST_CMD` env works).

- [ ] **Step 4: Run the tests — green**

Run: `cargo test -p overmind --test cli reset_nfs_marker -- --nocapture`

Expected: PASS.

- [ ] **Step 5: Smoke-run the CLI manually**

Run:
```bash
cargo build -p overmind
TMPDIR=$(mktemp -d)
mkdir -p "$TMPDIR/srv-overmind"
cat > "$TMPDIR/overmind.yaml" <<EOF
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "$TMPDIR/srv-overmind"
  nfs_host: "localhost"
workers: []
EOF
OVERMIND_SKIP_PERMS=1 ./target/debug/overmind --config "$TMPDIR/overmind.yaml" reset-nfs-marker
cat "$TMPDIR/srv-overmind/test-marker.txt"
```

Expected: log line `[overmind] wrote $TMPDIR/srv-overmind/test-marker.txt` on stderr, and the file's contents look like `overmind-master-1700000000`.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/main.rs crates/master/tests/cli.rs
git commit -m "$(cat <<'EOF'
Issue 5: reset-nfs-marker CLI subcommand

New master CLI: `overmind reset-nfs-marker` overwrites
<nfs_export>/test-marker.txt with a fresh ts body and chowns/chmods to
1000:1000 / 0644. Test-only OVERMIND_SKIP_PERMS=1 env skips the chown
so unit/integration tests work as a non-root user.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 6: `submit-test-job --assert-nfs` flag + marker diff

**Files:**
- Modify: `crates/master/src/main.rs`
- Modify: `crates/master/src/submit.rs`
- Modify: `crates/master/tests/cli.rs`

- [ ] **Step 1: Add failing CLI integration tests (master-side fast-fail paths)**

Append to `crates/master/tests/cli.rs`:

```rust
// ===== Slice 5: submit-test-job --assert-nfs =====

#[test]
fn submit_test_job_assert_nfs_unknown_worker_exits_1() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let cfg_path = tmp.path().join("overmind.yaml");
    std::fs::write(
        &cfg_path,
        r#"master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers: []
"#,
    )
    .expect("write cfg");

    let bin = env!("CARGO_BIN_EXE_overmind");
    let out = std::process::Command::new(bin)
        .arg("--config")
        .arg(&cfg_path)
        .arg("submit-test-job")
        .arg("--assert-nfs")
        .arg("ghost-worker")
        .output()
        .expect("spawn");
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("ghost-worker"), "stderr: {stderr}");
}

#[test]
fn submit_test_job_assert_nfs_missing_local_marker_exits_1_before_amqp() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let export_dir = tmp.path().join("srv-overmind-empty");
    std::fs::create_dir(&export_dir).expect("mkdir");
    let cfg_path = tmp.path().join("overmind.yaml");
    std::fs::write(
        &cfg_path,
        format!(
            r#"master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "{}"
  nfs_host: "localhost"
workers:
  - id: worker-01
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
"#,
            export_dir.display()
        ),
    )
    .expect("write cfg");

    let bin = env!("CARGO_BIN_EXE_overmind");
    let out = std::process::Command::new(bin)
        .arg("--config")
        .arg(&cfg_path)
        .arg("submit-test-job")
        .arg("--assert-nfs")
        .arg("worker-01")
        // No RabbitMQ here; if the master attempts AMQP, the test
        // takes the connect-refused path within seconds. We assert the
        // fast-fail path returns BEFORE that.
        .output()
        .expect("spawn");
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("test-marker.txt"),
        "expected master-side preflight error mentioning marker path, stderr: {stderr}"
    );
}
```

The second test runs without a real broker. It depends on the master returning ExitCode 1 before any AMQP traffic when `--assert-nfs` is set and the local marker is missing. Without that fast-fail, the test still likely fails (broker connect error), but the assert on `test-marker.txt` would not hold.

- [ ] **Step 2: Run the failing tests**

Run: `cargo test -p overmind --test cli submit_test_job_assert_nfs -- --nocapture`

Expected: clap parse error — `--assert-nfs` is not a known flag yet.

- [ ] **Step 3: Add the flag to `Commands::SubmitTestJob`**

Edit `crates/master/src/main.rs`:

```rust
    SubmitTestJob {
        /// Worker id, must be present in the config's workers[]
        #[arg(value_name = "worker-id")]
        worker_id: String,
        /// When set, the worker reads /mnt/overmind/test-marker.txt and
        /// the master compares its content against the local
        /// /srv/overmind copy. Slice 5.
        #[arg(long)]
        assert_nfs: bool,
    },
```

Update the dispatch:

```rust
        Some(Commands::SubmitTestJob { worker_id, assert_nfs }) => {
            run_submit_test_job(&cli.config, &worker_id, assert_nfs)
        }
```

Update `run_submit_test_job`:

```rust
fn run_submit_test_job(
    config_path: &std::path::Path,
    worker_id: &str,
    assert_nfs: bool,
) -> ExitCode {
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
    rt.block_on(overmind::submit::submit_test_job(
        &cfg,
        worker_id,
        config_path,
        assert_nfs,
    ))
}
```

- [ ] **Step 4: Update `submit_test_job` to accept and use `assert_nfs`**

Open `crates/master/src/submit.rs`. Update the function signature and inner flow:

```rust
pub async fn submit_test_job(
    cfg: &MasterConfig,
    worker_id: &str,
    config_path: &std::path::Path,
    assert_nfs: bool,
) -> ExitCode {
    // Pre-AMQP fast-fail: unknown / disabled worker
    let worker = match cfg.find_worker(worker_id) {
        None => {
            tracing::error!(
                "unknown worker-id '{worker_id}' in {}",
                config_path.display()
            );
            return ExitCode::from(1);
        }
        Some(w) => w,
    };
    if !worker.enabled {
        tracing::error!(
            "worker '{worker_id}' is disabled in {}",
            config_path.display()
        );
        return ExitCode::from(1);
    }

    // Slice 5 fast-fail: when --assert-nfs is set, the master needs to
    // read its local copy of the marker BEFORE publishing the job.
    // Failure here means there is no point bothering the worker.
    let local_marker = if assert_nfs {
        match crate::nfs::read_local_marker(cfg) {
            Ok(s) => Some(s),
            Err(e) => {
                tracing::error!(
                    "cannot read {}: {e}; install.sh step 06.7 or 'overmind reset-nfs-marker' missing?",
                    crate::nfs::marker_path(cfg).display()
                );
                return ExitCode::from(1);
            }
        }
    } else {
        None
    };

    match submit_test_job_inner(worker_id, &cfg.master.rabbitmq_url, assert_nfs, local_marker.as_deref()).await {
        Ok(code) => code,
        Err(e) => {
            tracing::error!("submit failed: {e:#}");
            ExitCode::from(1)
        }
    }
}
```

Update `submit_test_job_inner`'s signature and the `Job` constructor:

```rust
async fn submit_test_job_inner(
    worker_id: &str,
    amqp_url: &str,
    assert_nfs: bool,
    local_marker: Option<&str>,
) -> Result<ExitCode> {
    // ... existing body up to the Job construction ...

    let cmd = if assert_nfs {
        vec!["cat".to_string(), "/mnt/overmind/test-marker.txt".to_string()]
    } else {
        effective_cmd(std::env::var(TEST_CMD_ENV).ok().as_deref())
            .map_err(|e| anyhow::anyhow!(e))?
    };

    // ... existing client/channel/reply_queue setup ...

    let job = Job {
        job_id: job_id.clone(),
        worker_id: worker_id.to_string(),
        image: DEFAULT_IMAGE.to_string(),
        cmd,
        submitted_at,
        deadline_at,
        timeout_ms: SUBMIT_TIMEOUT.as_millis() as u64,
        assert_nfs,
    };

    // ... rest of the function up to handle_reply ...
}
```

The key change is the `cmd` selection (now branches on `assert_nfs`) and the `Job` literal (now carries `assert_nfs`). `OVERMIND_TEST_CMD` still overrides cmd when `--assert-nfs` is NOT set — both for slice 4/5 back-compat and for the watchdog e2e Case 3 in Task 17. For `assert_nfs=true`, the cmd is fixed to `cat ...` unless `OVERMIND_TEST_CMD` is set, in which case it ALSO overrides; the priority is `OVERMIND_TEST_CMD` > assert_nfs default > `effective_cmd`. Update the cmd selection accordingly:

```rust
    let cmd = match std::env::var(TEST_CMD_ENV).ok().as_deref() {
        Some(raw) if !raw.trim().is_empty() => {
            parse_cmd_env(Some(raw))
                .map_err(|e| anyhow::anyhow!(e))?
                .expect("non-empty TEST_CMD_ENV")
        }
        _ if assert_nfs => vec![
            "cat".to_string(),
            "/mnt/overmind/test-marker.txt".to_string(),
        ],
        _ => DEFAULT_CMD.iter().map(|s| (*s).to_string()).collect(),
    };
```

Pass `local_marker` and `assert_nfs` into `handle_reply` so the diff happens there.

Update `handle_reply` signature:

```rust
async fn handle_reply(
    delivery: &Delivery,
    job_id: &str,
    worker_id: &str,
    start: Instant,
    assert_nfs: bool,
    local_marker: Option<&str>,
) -> HandleReply {
    // ... existing correlation check + ack + parse ...

    let result: JobResult = match serde_json::from_slice(&delivery.data) {
        Ok(r) => r,
        Err(e) => {
            tracing::error!("job {job_id} got unparseable reply: {e}");
            return HandleReply::Done(ExitCode::from(1));
        }
    };

    if assert_nfs {
        // Diff the tracer_stdout against the local marker. Mismatch
        // returns exit 1 regardless of status/exit_code.
        let expected = local_marker.expect("local_marker present when assert_nfs=true");
        return HandleReply::Done(diff_marker(result, job_id, expected, start));
    }

    // Existing non-assert-nfs path:
    match result.status {
        // ... existing Success/Failure/Expired branches ...
    }
}

fn diff_marker(
    result: JobResult,
    job_id: &str,
    expected: &str,
    start: Instant,
) -> ExitCode {
    let elapsed_ms = start.elapsed().as_millis();
    match result.status {
        JobStatus::Success => match (result.exit_code, result.tracer_stdout.as_deref()) {
            (Some(0), Some(got)) => {
                if got.trim() == expected.trim() {
                    tracing::info!(
                        "job {job_id} NFS marker matched ({}) in {elapsed_ms}ms",
                        short(expected.trim())
                    );
                    ExitCode::from(0)
                } else {
                    tracing::error!(
                        "job {job_id} NFS marker mismatch (expected={} got={}) in {elapsed_ms}ms",
                        short(expected.trim()),
                        short(got.trim())
                    );
                    ExitCode::from(1)
                }
            }
            (Some(0), None) => {
                tracing::error!(
                    "job {job_id} NFS assertion failed: worker did not return tracer_stdout (old worker?)"
                );
                ExitCode::from(1)
            }
            (Some(n), _) => {
                tracing::error!(
                    "job {job_id} NFS assertion failed: cat exited code={n} in {elapsed_ms}ms"
                );
                ExitCode::from(1)
            }
            (None, _) => {
                tracing::error!(
                    "job {job_id} NFS assertion failed: success reply missing exit_code"
                );
                ExitCode::from(1)
            }
        },
        JobStatus::Failure => {
            tracing::error!(
                "job {job_id} NFS assertion failed: worker reported {}",
                result.error.unwrap_or_else(|| "<no error>".to_string())
            );
            ExitCode::from(1)
        }
        JobStatus::Expired => {
            tracing::error!("job {job_id} expired before execution in {elapsed_ms}ms");
            ExitCode::from(1)
        }
    }
}

/// Short, char-boundary-safe truncation for log lines. Slice 4 has the
/// same helper in `format_short` — duplicate it here so submit.rs has
/// no dependency on bootstrap.rs internals. 60 chars is plenty for a
/// marker line like "overmind-master-1700000000".
fn short(s: &str) -> String {
    const N: usize = 60;
    if s.chars().count() <= N {
        return s.to_string();
    }
    let cut: String = s.chars().take(N).collect();
    format!("{cut}…")
}
```

The two existing call sites of `handle_reply` (inside the `tokio::select!` loop) pass the new args:

```rust
                match handle_reply(&delivery, &job_id, worker_id, start, assert_nfs, local_marker).await {
                    HandleReply::Done(code) => break code,
                    HandleReply::WrongCorrelation => { /* unchanged */ }
                }
```

The outer `submit_test_job_inner` signature accepts `local_marker: Option<&str>` and forwards it.

- [ ] **Step 5: Update any existing `submit_test_job` callers**

Run: `grep -rn "submit_test_job" crates/ --include='*.rs' | head`

Expected: hits in `crates/master/src/main.rs` (already updated) and possibly in tests. Update any other call site to pass the new `assert_nfs` boolean (`false` for back-compat). The existing slice 2/3/4 tests that call `submit_test_job(...)` get `false`.

- [ ] **Step 6: Run the failing tests — they should pass now**

Run: `cargo test -p overmind --test cli submit_test_job -- --nocapture`

Expected: PASS for the two new tests AND the existing `submit_test_job` tests (unknown / disabled paths) which we did not break.

- [ ] **Step 7: Run the full workspace tests**

Run: `cargo test --workspace`

Expected: PASS.

- [ ] **Step 8: Commit**

```bash
git add crates/master/src/main.rs crates/master/src/submit.rs crates/master/tests/cli.rs
git commit -m "$(cat <<'EOF'
Issue 5: submit-test-job --assert-nfs + marker diff

When --assert-nfs is set, the master (a) reads the local marker at
<nfs_export>/test-marker.txt before any AMQP, (b) overrides the cmd to
`cat /mnt/overmind/test-marker.txt`, (c) sets Job.assert_nfs=true, (d)
diffs the returned tracer_stdout against the local marker. Mismatch
returns exit 1 with both values logged via the char-safe short helper.
OVERMIND_TEST_CMD still wins over the default cat for watchdog
exercises.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 7: `install.sh` step 06.7 test-marker

**Files:**
- Modify: `scripts/install.sh`

- [ ] **Step 1: Read the current `main()` to find the insertion point**

Run: `grep -n "step 06" scripts/install.sh`

Expected: lines mentioning `step 06 systemd-deps`, `step 06.5 docker-group`, `step 07 rust-toolchain`. The new step lands between `06.5` and `07`.

- [ ] **Step 2: Add the step body + idempotency check**

Open `scripts/install.sh`. Find the existing `# ===== Step 06.5: docker group ...` block (around lines 261-273). Immediately AFTER that block (before `# ===== Step 07: rust-toolchain =====`), insert:

```bash
# ===== Step 06.7: NFS test-marker (Slice 5) =====
# Writes /srv/overmind/test-marker.txt with `overmind-master-<unix-ts>\n`
# the first time it runs. Re-runs preserve the timestamp but reassert
# owner 1000:1000 and mode 0644 (so slice 5 e2e and operator clobbers
# of the file's metadata heal without losing the original timestamp).
MARKER_PATH=/srv/overmind/test-marker.txt

is_done_06_7() {
  [[ -f "$MARKER_PATH" ]] || return 1
  local owner mode
  owner="$(stat -c '%u:%g' "$MARKER_PATH" 2>/dev/null || echo '')"
  mode="$(stat -c '%a' "$MARKER_PATH" 2>/dev/null || echo '')"
  [[ "$owner" == "1000:1000" ]] && [[ "$mode" == "644" ]]
}

step_06_7_test_marker() {
  if [[ ! -f "$MARKER_PATH" ]]; then
    printf 'overmind-master-%s\n' "$(date +%s)" > "$MARKER_PATH"
  fi
  chown 1000:1000 "$MARKER_PATH"
  chmod 0644 "$MARKER_PATH"
}
```

- [ ] **Step 3: Wire the step into `main()`**

Find the `main()` function in `scripts/install.sh`. After the `step 06.5 "docker-group" step_06_5_docker_group is_done_06_5` line, add:

```bash
  step 06.7 "test-marker" step_06_7_test_marker is_done_06_7
```

The full block around the new line should look like:

```bash
  step 06 "systemd-deps" step_06_systemd_deps is_done_06
  step 06.5 "docker-group" step_06_5_docker_group is_done_06_5
  step 06.7 "test-marker" step_06_7_test_marker is_done_06_7
  step 07 "rust-toolchain" step_07_rust is_done_07
```

- [ ] **Step 4: Shellcheck the script**

Run: `shellcheck scripts/install.sh`

Expected: clean exit (no new findings). If shellcheck flags `local owner mode` or similar — those are within a function body so `local` is valid.

- [ ] **Step 5: Sanity-test the step manually with a sudo+tempdir simulation (optional but useful)**

Run (only if you have sudo):
```bash
sudo mkdir -p /tmp/overmind-step067-test/srv-overmind
sudo bash -c '
set -e
MARKER_PATH=/tmp/overmind-step067-test/srv-overmind/test-marker.txt
# Simulate first run
[[ ! -f "$MARKER_PATH" ]] && printf "overmind-master-%s\n" "$(date +%s)" > "$MARKER_PATH"
chown 1000:1000 "$MARKER_PATH"
chmod 0644 "$MARKER_PATH"
stat -c "%u:%g %a" "$MARKER_PATH"
cat "$MARKER_PATH"
'
sudo rm -rf /tmp/overmind-step067-test
```

Expected: `1000:1000 644` and a `overmind-master-<ts>` body.

- [ ] **Step 6: Commit**

```bash
git add scripts/install.sh
git commit -m "$(cat <<'EOF'
Issue 5: install.sh step 06.7 test-marker

Writes /srv/overmind/test-marker.txt with overmind-master-<unix-ts>\n
on first run and reasserts 1000:1000 ownership + 0644 mode on every
run. Wired into main() between docker-group (06.5) and rust-toolchain
(07).

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 8: Bootstrap.rs passes `nfs_host` as the 6th positional arg

**Files:**
- Modify: `crates/master/src/bootstrap.rs`
- Modify: `crates/master/tests/bootstrap.rs`

- [ ] **Step 1: Write a failing drift-guard test for `nfs_host`**

Append to `crates/master/tests/bootstrap.rs`:

```rust
/// Slice 5: the bash payload MUST get the nfs_host as a runtime
/// positional, never bake any specific host into the script. This guard
/// keeps the bash side host-agnostic and the operator's config single-
/// source-of-truth.
#[test]
fn script_does_not_embed_nfs_host() {
    let script = include_str!("../../../scripts/worker-bootstrap.sh");
    // Sentinels that would only appear if a specific host got baked in.
    for bad in ["master.tailnet", "100.64.0.1", "overmind-master.private"] {
        assert!(
            !script.contains(bad),
            "scripts/worker-bootstrap.sh must not embed host '{bad}'"
        );
    }
    // The script must reference the positional via the bash variable.
    assert!(
        script.contains("NFS_HOST"),
        "scripts/worker-bootstrap.sh must reference $NFS_HOST"
    );
}
```

- [ ] **Step 2: Run the failing test**

Run: `cargo test -p overmind --test bootstrap script_does_not_embed_nfs_host -- --nocapture`

Expected: FAIL with "must reference $NFS_HOST" — the script doesn't have the var yet.

- [ ] **Step 3: Update `run_bootstrap_inner` to pass `nfs_host`**

In `crates/master/src/bootstrap.rs`, find the `run_remote_script(...)` call inside `run_bootstrap_inner`. Update the positional args slice:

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
            &cfg.master.nfs_host,
        ],
    )
    .await?;
```

- [ ] **Step 4: Add the bash variable at the top of `worker-bootstrap.sh`**

This is a stop-gap edit so the test passes; Task 9 fills in the actual step. In `scripts/worker-bootstrap.sh`, find the existing positional-arg block (around lines 14-29). Update:

```bash
# ===== Positional args =====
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

Also extend `step_00_preflight`'s "positional arg <name> is empty" loop:

```bash
  for arg_name in WORKER_ID EXPECTED_BIN_SHA EXPECTED_UNIT_SHA EXPECTED_ENV_SHA REMOTE_TMPDIR NFS_HOST; do
    local v="${!arg_name}"
    if [[ -z "$v" ]]; then
      log_err 0 preflight "positional arg $arg_name is empty"
      exit 1
    fi
  done
```

- [ ] **Step 5: Run the drift-guard test + the rest of the bootstrap suite**

Run: `cargo test -p overmind --test bootstrap`

Expected: PASS, including the existing `script_does_not_embed_systemd_unit`.

- [ ] **Step 6: Shellcheck**

Run: `shellcheck scripts/worker-bootstrap.sh`

Expected: clean.

- [ ] **Step 7: Commit**

```bash
git add crates/master/src/bootstrap.rs crates/master/tests/bootstrap.rs scripts/worker-bootstrap.sh
git commit -m "$(cat <<'EOF'
Issue 5: bootstrap passes nfs_host as 6th positional

Positional arg count grows from 5 to 6: <worker-id> <bin-sha> <unit-sha>
<env-sha> <remote-tmpdir> <nfs-host>. The bash script's preflight
asserts NFS_HOST is non-empty. A new drift-guard test asserts the
script references $NFS_HOST and never bakes in a specific hostname.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 9: `worker-bootstrap.sh` step_03_5_fstab_mount

**Files:**
- Modify: `scripts/worker-bootstrap.sh`

- [ ] **Step 1: Add the new step body**

Open `scripts/worker-bootstrap.sh`. After the `step_03_docker_group` function (around line 161) and BEFORE `# ===== Step 04: /var/overmind layout =====`, insert:

```bash
# ===== Step 03.5: NFS fstab + mount (Slice 5) =====
NFS_FSTAB_BEGIN="# >>> overmind nfs <<<"
NFS_FSTAB_END="# >>> end overmind nfs <<<"
NFS_MOUNTPOINT="/mnt/overmind"

step_03_5_fstab_mount() {
  CURRENT_STEP="03.5 fstab-mount"
  log_step 3 fstab-mount
  $SUDO install -d -m 0755 -o root -g root "$NFS_MOUNTPOINT"

  # Idempotency: only mutate /etc/fstab when the existing managed block
  # differs from the desired one. The AC's "exactly one entry" check is
  # necessary but not sufficient — we must also not rewrite when the
  # content is already correct, so re-bootstrap of a correct host is a
  # true no-op for /etc/fstab.
  local desired_block current_block
  desired_block=$(printf '%s\n%s:/srv/overmind %s nfs4 _netdev,nfsvers=4.2,hard,intr 0 0\n%s' \
    "$NFS_FSTAB_BEGIN" "$NFS_HOST" "$NFS_MOUNTPOINT" "$NFS_FSTAB_END")
  current_block=$(sed -n "\|$NFS_FSTAB_BEGIN|,\|$NFS_FSTAB_END|p" /etc/fstab)

  local fstab_changed=0
  if [[ "$current_block" != "$desired_block" ]]; then
    $SUDO sed -i "\|$NFS_FSTAB_BEGIN|,\|$NFS_FSTAB_END|d" /etc/fstab
    printf '%s\n' "$desired_block" | $SUDO tee -a /etc/fstab >/dev/null
    fstab_changed=1
    log_info 3 fstab-mount "fstab block updated"
  else
    log_skip 3 fstab-mount "fstab block unchanged"
  fi

  # Mount only when the block changed or /mnt/overmind is not yet a
  # mountpoint. A re-bootstrap of a correctly-mounted worker performs
  # zero mount syscalls; only the cheap verifications below still run.
  if [[ "$fstab_changed" -eq 1 ]] || ! mountpoint -q "$NFS_MOUNTPOINT"; then
    if ! $SUDO mount -a; then
      log_err 3 fstab-mount "'mount -a' failed; check NFS server reachability at $NFS_HOST"
      exit 1
    fi
  fi
  if ! mountpoint -q "$NFS_MOUNTPOINT"; then
    log_err 3 fstab-mount "$NFS_MOUNTPOINT did not mount after 'mount -a'"
    exit 1
  fi

  # AC: marker present + owner UID is 1000.
  local marker="$NFS_MOUNTPOINT/test-marker.txt"
  if [[ ! -e "$marker" ]]; then
    log_err 3 fstab-mount "marker missing at $marker — master needs install.sh step 06.7 or 'overmind reset-nfs-marker'"
    exit 1
  fi
  local owner
  owner=$(stat -c '%u' "$marker")
  if [[ "$owner" != "1000" ]]; then
    log_err 3 fstab-mount "marker owner UID=$owner, expected 1000 (NFS UID contract broken)"
    exit 1
  fi
  log_info 3 fstab-mount "mounted $NFS_MOUNTPOINT, marker UID ok"
}
```

- [ ] **Step 2: Wire the new step into `main()`**

In the `main()` function of `scripts/worker-bootstrap.sh`, after `step_03_docker_group` and before `step_04_var_overmind_layout`, add the new call:

```bash
main() {
  step_00_preflight
  step_01_uid_check
  step_02_apt_install
  step_03_docker_group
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

- [ ] **Step 3: Shellcheck**

Run: `shellcheck scripts/worker-bootstrap.sh`

Expected: clean. If shellcheck flags the use of `\|` as a sed delimiter, that's a known false positive; add a `# shellcheck disable=SC2003` (or similar) only if the run actually flags it. Otherwise leave alone.

- [ ] **Step 4: Re-run the drift-guard tests**

Run: `cargo test -p overmind --test bootstrap`

Expected: PASS, including `script_does_not_embed_nfs_host` (the script still has only the var reference, no baked-in host).

- [ ] **Step 5: Hermetic step-only test using a fixture (optional but high-value)**

Construct a manual test that sources the function and runs it against a fake `/etc/fstab` in a tempdir. The Slice 4 test pattern uses `bash -c` with a fake `$SUDO`; mirror that here. This is a one-off shell check, not committed:

```bash
TMP=$(mktemp -d)
cd "$TMP"
echo "# original" > fstab
SUDO="" bash -c '
  set -e
  NFS_FSTAB_BEGIN="# >>> overmind nfs <<<"
  NFS_FSTAB_END="# >>> end overmind nfs <<<"
  NFS_HOST="example.test"
  NFS_MOUNTPOINT="/mnt/overmind"
  desired_block=$(printf "%s\n%s:/srv/overmind %s nfs4 _netdev,nfsvers=4.2,hard,intr 0 0\n%s" \
    "$NFS_FSTAB_BEGIN" "$NFS_HOST" "$NFS_MOUNTPOINT" "$NFS_FSTAB_END")
  current_block=$(sed -n "\|$NFS_FSTAB_BEGIN|,\|$NFS_FSTAB_END|p" fstab)
  if [[ "$current_block" != "$desired_block" ]]; then
    sed -i "\|$NFS_FSTAB_BEGIN|,\|$NFS_FSTAB_END|d" fstab
    printf "%s\n" "$desired_block" | tee -a fstab >/dev/null
  fi
  cat fstab
'
echo "--- second run (should be a no-op) ---"
SUDO="" bash -c '
  # ... same script body as above ...
  set -e
  NFS_FSTAB_BEGIN="# >>> overmind nfs <<<"
  NFS_FSTAB_END="# >>> end overmind nfs <<<"
  NFS_HOST="example.test"
  NFS_MOUNTPOINT="/mnt/overmind"
  current_block=$(sed -n "\|$NFS_FSTAB_BEGIN|,\|$NFS_FSTAB_END|p" fstab)
  desired_block=$(printf "%s\n%s:/srv/overmind %s nfs4 _netdev,nfsvers=4.2,hard,intr 0 0\n%s" \
    "$NFS_FSTAB_BEGIN" "$NFS_HOST" "$NFS_MOUNTPOINT" "$NFS_FSTAB_END")
  if [[ "$current_block" == "$desired_block" ]]; then
    echo "no-op confirmed"
  else
    echo "WRONG: rewrite happened"
    exit 1
  fi
'
rm -rf "$TMP"
```

Expected: first run prints the fstab with the managed block; second run prints `no-op confirmed`.

- [ ] **Step 6: Commit**

```bash
git add scripts/worker-bootstrap.sh
git commit -m "$(cat <<'EOF'
Issue 5: worker-bootstrap.sh step_03_5_fstab_mount

Idempotent managed block in /etc/fstab between markers
"# >>> overmind nfs <<<" / "# >>> end overmind nfs <<<". On re-run with
a matching block, the step performs zero writes and zero mount syscalls;
only the marker stat verifications still run. Verifies marker exists and
is owned by UID 1000 (NFS UID contract).

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 10: Worker `DockerSpawner::run_with_assertions` + stdout capture

**Files:**
- Modify: `crates/worker/src/docker.rs`

- [ ] **Step 1: Confirm the existing `DockerSpawner` shape**

Run: `grep -n "pub struct DockerSpawner\|pub fn\|ContainerOutcome\|auto_remove" crates/worker/src/docker.rs`

Expected: the file contains `DockerSpawner`, `ContainerOutcome`, and uses `auto_remove: Some(true)`.

- [ ] **Step 2: Write the new types and the failing `run_with_assertions` skeleton**

Open `crates/worker/src/docker.rs`. Add the new types and a stub method:

```rust
//! Thin bollard wrapper. Two entry points:
//!   - `run` (Slice 2/3/4): transient container, no bind mounts, exit
//!     code only. auto_remove=true.
//!   - `run_with_assertions` (Slice 5): bind-mounted /mnt/overmind:ro,
//!     stdout capture up to MAX_STDOUT_BYTES, explicit remove after
//!     wait (auto_remove racing the attach drain is the reason we drop
//!     auto_remove on this path).

use anyhow::{Context, Result};
use bollard::container::{
    AttachContainerOptions, Config, CreateContainerOptions, KillContainerOptions, LogOutput,
    RemoveContainerOptions, StartContainerOptions, WaitContainerOptions,
};
use bollard::image::CreateImageOptions;
use bollard::models::{HostConfig, Mount, MountTypeEnum};
use bollard::Docker;
use futures_util::StreamExt;

pub const MAX_STDOUT_BYTES: usize = 4096;
const TRUNC_SUFFIX: &str = "[truncated]";

pub struct DockerSpawner {
    pub(crate) client: Docker,
}

pub struct ContainerOutcome {
    pub container_id: String,
    pub exit_code: i64,
}

pub struct ContainerWithStdout {
    pub container_id: String,
    pub exit_code: i64,
    pub stdout: String,
    pub stdout_truncated: bool,
}
```

Then, below the existing `run` method, add the new method:

```rust
    /// Slice 5 variant of `run`. Bind-mounts `/mnt/overmind:ro` inside the
    /// container, captures stdout up to `MAX_STDOUT_BYTES` and drops
    /// `auto_remove` so attach can drain without racing the engine's
    /// remove. The container is removed (force=true) after wait returns.
    pub async fn run_with_assertions<F>(
        &self,
        image: &str,
        cmd: &[String],
        on_started: F,
    ) -> Result<ContainerWithStdout>
    where
        F: FnOnce(&str),
    {
        self.ensure_image(image).await?;

        let mounts = vec![Mount {
            target: Some("/mnt/overmind".to_string()),
            source: Some("/mnt/overmind".to_string()),
            typ: Some(MountTypeEnum::BIND),
            read_only: Some(true),
            ..Default::default()
        }];

        let cmd_vec: Vec<String> = cmd.to_vec();
        let config = Config::<String> {
            image: Some(image.to_string()),
            cmd: Some(cmd_vec),
            host_config: Some(HostConfig {
                auto_remove: Some(false),
                mounts: Some(mounts),
                ..Default::default()
            }),
            ..Default::default()
        };

        let created = self
            .client
            .create_container::<String, String>(None::<CreateContainerOptions<String>>, config)
            .await
            .context("creating assertion container")?;
        let container_id = created.id;

        // Subscribe to wait_container BEFORE start — same fast-exit
        // safety as `run`.
        let mut wait_stream = self
            .client
            .wait_container::<String>(&container_id, None::<WaitContainerOptions<String>>);

        // Subscribe to attach BEFORE start so the first byte of stdout
        // can't be missed.
        let attach = self
            .client
            .attach_container::<String>(
                &container_id,
                Some(AttachContainerOptions::<String> {
                    stdout: Some(true),
                    stream: Some(true),
                    logs: Some(true),
                    ..Default::default()
                }),
            )
            .await
            .context("attaching to assertion container")?;

        // Spawn the drain task before start so it's already consuming.
        let drain_handle: tokio::task::JoinHandle<(String, bool)> = tokio::spawn(async move {
            let mut buf: Vec<u8> = Vec::new();
            let mut truncated = false;
            let mut output = attach.output;
            while let Some(chunk) = output.next().await {
                let Ok(out) = chunk else { break; };
                if let LogOutput::StdOut { message } = out {
                    if buf.len() < MAX_STDOUT_BYTES {
                        let room = MAX_STDOUT_BYTES.saturating_sub(buf.len());
                        let take = message.len().min(room);
                        buf.extend_from_slice(&message[..take]);
                        if take < message.len() {
                            truncated = true;
                        }
                    } else {
                        truncated = true;
                        // Keep draining so the engine doesn't backpressure.
                    }
                }
                // StdErr / Console / StdIn discarded by design.
            }
            (String::from_utf8_lossy(&buf).into_owned(), truncated)
        });

        self.client
            .start_container::<String>(&container_id, None::<StartContainerOptions<String>>)
            .await
            .context("starting assertion container")?;

        on_started(&container_id);

        let wait_msg = wait_stream
            .next()
            .await
            .context("wait_container stream closed before producing a result")?
            .context("waiting for assertion container exit")?;

        // Drain finishes when the attach stream closes (after exit). It
        // is bounded by attach's own end-of-stream so we don't need a
        // separate timeout here.
        let (mut stdout, truncated) = drain_handle
            .await
            .unwrap_or_else(|e| {
                tracing::warn!("attach drain task join error: {e}");
                (String::new(), false)
            });
        if truncated && !stdout.ends_with(TRUNC_SUFFIX) {
            stdout.push_str(TRUNC_SUFFIX);
        }

        // Force-remove now that we have the exit code + stdout.
        let _ = self
            .client
            .remove_container(
                &container_id,
                Some(RemoveContainerOptions {
                    force: true,
                    ..Default::default()
                }),
            )
            .await;

        Ok(ContainerWithStdout {
            container_id,
            exit_code: wait_msg.status_code,
            stdout,
            stdout_truncated: truncated,
        })
    }

    /// Slice 5: kill a running container by id. Used by the watchdog
    /// path in `runtime.rs`. Returns Ok even if the container has
    /// already exited (bollard returns 404; we treat that as success).
    pub async fn kill(&self, container_id: &str) -> Result<()> {
        match self
            .client
            .kill_container(
                container_id,
                Some(KillContainerOptions { signal: "SIGKILL" }),
            )
            .await
        {
            Ok(()) => Ok(()),
            Err(bollard::errors::Error::DockerResponseServerError {
                status_code: 404, ..
            }) => Ok(()),
            Err(e) => Err(e).context("kill_container"),
        }
    }
```

- [ ] **Step 3: Build the worker**

Run: `cargo build -p overmind-worker`

Expected: clean build. The unused `LogOutput::StdErr` arm is fine — match guarded by pattern, no warning.

- [ ] **Step 4: Add a Docker-gated integration test for stdout capture**

Append to `crates/worker/src/docker.rs` (inside or below the existing code):

```rust
#[cfg(test)]
mod docker_tests {
    use super::*;

    /// Gate on the env var so workstations without Docker aren't broken.
    /// CI/local with Docker exports OVERMIND_DOCKER_TESTS=1 to opt in.
    fn docker_or_skip() -> Option<DockerSpawner> {
        if std::env::var("OVERMIND_DOCKER_TESTS").is_err() {
            return None;
        }
        DockerSpawner::connect().ok()
    }

    #[tokio::test]
    async fn run_with_assertions_captures_stdout_under_cap() {
        let Some(spawner) = docker_or_skip() else { return };
        // /mnt/overmind doesn't have to exist on the host for this test:
        // the bind mount creates the source dir if missing (Docker's
        // default behavior). We just need stdout capture to work.
        let _ = std::fs::create_dir_all("/mnt/overmind");
        let result = spawner
            .run_with_assertions(
                "busybox:latest",
                &["sh".into(), "-c".into(), "printf 'overmind-master-1700000000\\n'".into()],
                |_| {},
            )
            .await
            .expect("run_with_assertions");
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout.trim(), "overmind-master-1700000000");
        assert!(!result.stdout_truncated);
    }

    #[tokio::test]
    async fn run_with_assertions_truncates_at_max_bytes() {
        let Some(spawner) = docker_or_skip() else { return };
        let _ = std::fs::create_dir_all("/mnt/overmind");
        // Print 8 KiB of 'a' — exceeds MAX_STDOUT_BYTES = 4096.
        let result = spawner
            .run_with_assertions(
                "busybox:latest",
                &[
                    "sh".into(),
                    "-c".into(),
                    "head -c 8192 /dev/zero | tr '\\0' 'a'".into(),
                ],
                |_| {},
            )
            .await
            .expect("run_with_assertions");
        assert_eq!(result.exit_code, 0);
        assert!(result.stdout_truncated);
        assert!(result.stdout.ends_with("[truncated]"));
        // Body without the suffix should be MAX_STDOUT_BYTES.
        let body = result.stdout.strip_suffix("[truncated]").unwrap();
        assert_eq!(body.len(), MAX_STDOUT_BYTES);
    }
}
```

- [ ] **Step 5: Run the worker tests**

Run: `cargo test -p overmind-worker`

Expected: PASS (the new Docker tests no-op when `OVERMIND_DOCKER_TESTS` is unset). If you have Docker locally and want to actually exercise them: `OVERMIND_DOCKER_TESTS=1 cargo test -p overmind-worker run_with_assertions -- --nocapture` — both tests should pass.

- [ ] **Step 6: Commit**

```bash
git add crates/worker/src/docker.rs
git commit -m "$(cat <<'EOF'
Issue 5: DockerSpawner::run_with_assertions + kill

Adds the Slice 5 variant: bind-mounts /mnt/overmind:ro, captures stdout
up to MAX_STDOUT_BYTES (4 KiB) with a [truncated] suffix, removes the
container explicitly after wait. The legacy `run` path is unchanged for
non-assertion jobs. `kill(id)` wraps kill_container with 404-as-success
for the watchdog. Tests gated behind OVERMIND_DOCKER_TESTS=1.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 11: Worker `runtime.rs` — `preflight_nfs` (parameterised probe)

**Files:**
- Modify: `crates/worker/Cargo.toml` (dev-deps)
- Modify: `crates/worker/src/runtime.rs`

- [ ] **Step 1: Add `tempfile` to the worker's dev-deps**

The worker's tests need `tempfile`. Open `crates/worker/Cargo.toml` and append:

```toml

[dev-dependencies]
tempfile.workspace = true
tokio = { workspace = true, features = ["macros", "rt", "rt-multi-thread", "time"] }
```

(If `[dev-dependencies]` already exists, append to it rather than recreating.)

- [ ] **Step 2: Add the failing test scaffolding for `preflight_nfs`**

Append to `crates/worker/src/runtime.rs` (within or alongside the existing `mod tests`; create one if absent):

```rust
#[cfg(test)]
mod preflight_tests {
    use super::*;
    use std::future::pending;
    use std::io;
    use std::time::Duration;

    #[tokio::test]
    async fn preflight_marker_missing_returns_marker_missing() {
        let result = preflight_nfs(
            "/test/marker.txt",
            Duration::from_secs(1),
            || async { Err::<(), _>(io::Error::from(io::ErrorKind::NotFound)) },
        )
        .await;
        let err = result.unwrap_err();
        assert!(err.starts_with("marker missing: /test/marker.txt"), "got: {err}");
    }

    #[tokio::test]
    async fn preflight_permission_denied_returns_nfs_unreachable() {
        let result = preflight_nfs(
            "/test/marker.txt",
            Duration::from_secs(1),
            || async { Err::<(), _>(io::Error::from(io::ErrorKind::PermissionDenied)) },
        )
        .await;
        let err = result.unwrap_err();
        assert!(err.starts_with("NFS unreachable:"), "got: {err}");
        assert!(err.contains("permission denied"), "got: {err}");
    }

    #[tokio::test]
    async fn preflight_timeout_returns_nfs_unreachable_timeout() {
        let result = preflight_nfs(
            "/test/marker.txt",
            Duration::from_millis(50),
            || async { pending::<io::Result<()>>().await },
        )
        .await;
        let err = result.unwrap_err();
        assert!(err.starts_with("NFS unreachable: metadata timeout"), "got: {err}");
    }

    #[tokio::test]
    async fn preflight_ok_returns_ok() {
        let result = preflight_nfs(
            "/test/marker.txt",
            Duration::from_secs(1),
            || async { Ok::<(), io::Error>(()) },
        )
        .await;
        assert!(result.is_ok());
    }
}
```

- [ ] **Step 3: Run the failing tests**

Run: `cargo test -p overmind-worker preflight_tests -- --nocapture`

Expected: compile error — `preflight_nfs` is not defined.

- [ ] **Step 4: Implement `preflight_nfs`**

Add to `crates/worker/src/runtime.rs` (near the top, under the existing `use` block):

```rust
use std::time::Duration;

pub const PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(2);
pub const NFS_MARKER_HOST_PATH: &str = "/mnt/overmind/test-marker.txt";

/// Slice 5: pre-spawn NFS reachability check. Returns Ok if the marker
/// exists and metadata returns within `timeout`. The probe is taken as
/// a closure so tests can inject `pending`, `Err(NotFound)`, etc.,
/// without a real filesystem.
pub async fn preflight_nfs<F, Fut>(
    marker_display: &str,
    timeout: Duration,
    probe: F,
) -> Result<(), String>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = std::io::Result<()>>,
{
    match tokio::time::timeout(timeout, probe()).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => {
            Err(format!("marker missing: {marker_display}"))
        }
        Ok(Err(e)) => Err(format!("NFS unreachable: {}", e.kind())),
        Err(_) => Err(format!(
            "NFS unreachable: metadata timeout after {}s",
            timeout.as_secs()
        )),
    }
}
```

- [ ] **Step 5: Run the tests — green**

Run: `cargo test -p overmind-worker preflight_tests -- --nocapture`

Expected: all four PASS.

- [ ] **Step 6: Commit**

```bash
git add crates/worker/Cargo.toml crates/worker/src/runtime.rs
git commit -m "$(cat <<'EOF'
Issue 5: preflight_nfs with injectable probe

Slice 5 preflight: bounded NFS reachability check via tokio::time::
timeout over a probe closure. Closure injection keeps the test suite
hermetic — tests use std::future::pending, Err(NotFound), Err(Perm),
no FIFO/filesystem shenanigans. Production callsite (Task 13) passes
tokio::fs::metadata.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 12: Worker `runtime.rs` — `watchdog` + `DockerKill` trait

**Files:**
- Modify: `crates/worker/src/runtime.rs`

- [ ] **Step 1: Define the `DockerKill` trait + add the failing watchdog tests**

Add to `crates/worker/src/runtime.rs` (near the constants from Task 11):

```rust
pub const NFS_PROBE_INTERVAL: Duration = Duration::from_secs(5);
pub const NFS_PROBE_FAILS_BEFORE_KILL: u32 = 3;

/// Slice 5: small surface over Docker's kill semantics, so the watchdog
/// is testable without bollard. Implemented for `crate::docker::DockerSpawner`
/// in production (Task 13).
#[async_trait::async_trait]
pub trait DockerKill: Send + Sync {
    async fn kill(&self, container_id: &str) -> anyhow::Result<()>;
}
```

Add `async-trait` to the worker's deps. Open `crates/worker/Cargo.toml` and add to `[dependencies]`:

```toml
async-trait = "0.1"
```

And to `Cargo.toml`'s `[workspace.dependencies]`:

```toml
async-trait = "0.1"
```

Switch the worker's dep to use the workspace one:

```toml
async-trait.workspace = true
```

Append the failing tests to `crates/worker/src/runtime.rs`:

```rust
#[cfg(test)]
mod watchdog_tests {
    use super::*;
    use std::io;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    struct RecordingKill {
        kills: Arc<AtomicU32>,
    }

    #[async_trait::async_trait]
    impl DockerKill for RecordingKill {
        async fn kill(&self, _container_id: &str) -> anyhow::Result<()> {
            self.kills.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn watchdog_kills_after_threshold_consecutive_failures() {
        let kills = Arc::new(AtomicU32::new(0));
        let killer = RecordingKill { kills: kills.clone() };
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let probe_calls = Arc::new(AtomicU32::new(0));
        let probe_calls_for_closure = probe_calls.clone();
        let probe = move || {
            let calls = probe_calls_for_closure.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                Err::<(), io::Error>(io::Error::from(io::ErrorKind::Other))
            }
        };

        let handle = tokio::spawn(watchdog(
            killer,
            "test-id".to_string(),
            cancel_rx,
            probe,
            Duration::from_millis(1),
            Duration::from_millis(10),
            3,
        ));

        // Run to completion. With paused time, advance manually past the
        // three intervals.
        for _ in 0..5 {
            tokio::time::advance(Duration::from_millis(11)).await;
        }
        let outcome = handle.await.expect("watchdog joined");
        assert!(outcome.is_some(), "expected error message on threshold breach");
        let msg = outcome.unwrap();
        assert!(msg.starts_with("NFS unreachable (in-flight)"), "got: {msg}");
        assert!(kills.load(Ordering::SeqCst) >= 1, "expected kill to be called");
        drop(cancel_tx);
    }

    #[tokio::test(start_paused = true)]
    async fn watchdog_recovery_resets_consecutive_counter() {
        let kills = Arc::new(AtomicU32::new(0));
        let killer = RecordingKill { kills: kills.clone() };
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let calls = Arc::new(AtomicU32::new(0));
        let calls_for_closure = calls.clone();
        let probe = move || {
            let calls = calls_for_closure.clone();
            async move {
                let n = calls.fetch_add(1, Ordering::SeqCst);
                // Pattern: fail, fail, OK, fail, fail — never 3 consecutive.
                if n == 2 {
                    Ok::<(), io::Error>(())
                } else if n < 5 {
                    Err::<(), io::Error>(io::Error::from(io::ErrorKind::Other))
                } else {
                    // Stop probing after enough cycles.
                    Err::<(), io::Error>(io::Error::from(io::ErrorKind::Other))
                }
            }
        };

        let handle = tokio::spawn(watchdog(
            killer,
            "test-id".to_string(),
            cancel_rx,
            probe,
            Duration::from_millis(1),
            Duration::from_millis(10),
            3,
        ));

        // Advance through enough cycles to hit n=0..4 without three
        // consecutive failures.
        for _ in 0..6 {
            tokio::time::advance(Duration::from_millis(11)).await;
        }
        // Cancel and join.
        let _ = cancel_tx.send(true);
        // Give the watchdog a tick to observe the cancel.
        tokio::time::advance(Duration::from_millis(20)).await;
        let outcome = handle.await.expect("watchdog joined");
        assert!(outcome.is_none(), "expected None (cancel before threshold)");
        assert_eq!(kills.load(Ordering::SeqCst), 0);
    }
}
```

- [ ] **Step 2: Run the failing tests**

Run: `cargo test -p overmind-worker watchdog_tests -- --nocapture`

Expected: compile error — `watchdog` is not defined.

- [ ] **Step 3: Implement `watchdog`**

Add to `crates/worker/src/runtime.rs`, below `preflight_nfs`:

```rust
/// Slice 5: in-flight NFS reachability watchdog. Probes `probe` every
/// `interval`; when `threshold` consecutive probes fail, calls
/// `killer.kill(container_id)` and returns Some(error_message). Returns
/// None if cancelled before the threshold. `probe_timeout` bounds each
/// individual probe.
pub async fn watchdog<K, F, Fut>(
    killer: K,
    container_id: String,
    mut cancel: tokio::sync::watch::Receiver<bool>,
    mut probe: F,
    probe_timeout: Duration,
    interval: Duration,
    threshold: u32,
) -> Option<String>
where
    K: DockerKill,
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = std::io::Result<()>>,
{
    let mut consecutive_fails: u32 = 0;
    loop {
        if *cancel.borrow() {
            return None;
        }
        tokio::select! {
            biased;
            changed = cancel.changed() => {
                if changed.is_ok() && *cancel.borrow() {
                    return None;
                }
            }
            _ = tokio::time::sleep(interval) => {}
        }
        let probe_result = tokio::time::timeout(probe_timeout, probe()).await;
        let ok = matches!(probe_result, Ok(Ok(())));
        if ok {
            consecutive_fails = 0;
        } else {
            consecutive_fails += 1;
            if consecutive_fails >= threshold {
                if let Err(e) = killer.kill(&container_id).await {
                    tracing::warn!("watchdog kill failed for {container_id}: {e:#}");
                }
                let approx_secs = interval.as_secs() * u64::from(threshold);
                return Some(format!(
                    "NFS unreachable (in-flight): probe failed {threshold}× over ~{approx_secs}s, container killed"
                ));
            }
        }
    }
}
```

- [ ] **Step 4: Run the tests — green**

Run: `cargo test -p overmind-worker watchdog_tests -- --nocapture`

Expected: both tests PASS. The `start_paused` attribute on `#[tokio::test]` plus `tokio::time::advance` controls time deterministically so the test runs in milliseconds of real wall time.

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml crates/worker/Cargo.toml crates/worker/src/runtime.rs
git commit -m "$(cat <<'EOF'
Issue 5: watchdog + DockerKill trait

Slice 5 in-flight watchdog: probes a closure on an interval, kills the
container via the DockerKill trait after N consecutive failures.
Recovery resets the counter so transient failures don't trip the kill.
Tests use tokio::test(start_paused) + tokio::time::advance for
deterministic time control. Adds async-trait to the workspace.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 13: Wire preflight + watchdog into `handle_delivery`

**Files:**
- Modify: `crates/worker/src/runtime.rs`
- Modify: `crates/worker/src/docker.rs` (impl `DockerKill` for `DockerSpawner`)

- [ ] **Step 1: Impl `DockerKill` for `DockerSpawner` (production wiring)**

In `crates/worker/src/docker.rs`, below `impl DockerSpawner`, add:

```rust
#[async_trait::async_trait]
impl crate::runtime::DockerKill for DockerSpawner {
    async fn kill(&self, container_id: &str) -> anyhow::Result<()> {
        DockerSpawner::kill(self, container_id).await
    }
}
```

Wait — this is a self-reference cycle in the trait method name. Rename the trait method to `docker_kill` to avoid colliding with `DockerSpawner::kill`. Or simpler: keep the inherent method `kill` and impl the trait method as a thin delegate. Use a fully-qualified call:

```rust
#[async_trait::async_trait]
impl crate::runtime::DockerKill for DockerSpawner {
    async fn kill(&self, container_id: &str) -> anyhow::Result<()> {
        Self::kill(self, container_id).await
    }
}
```

Confirm via `cargo build -p overmind-worker` that this compiles. If the recursive `Self::kill` is ambiguous, rename the trait method to `kill_container` and update the watchdog/tests accordingly.

- [ ] **Step 2: Add `clone_handle` and the container-id oneshot to `DockerSpawner`**

The watchdog needs the running container's id, but `run_with_assertions` only knows the id after `create_container`. Use a `tokio::sync::oneshot` channel to hand the id from the runner to the watchdog task — explicit, no shared mutable state.

In `crates/worker/src/docker.rs`, inside `impl DockerSpawner`:

```rust
    /// Slice 5: cheap clone of the underlying bollard client so the
    /// watchdog task can independently call `kill`. `bollard::Docker`
    /// implements `Clone`.
    pub fn clone_handle(&self) -> DockerSpawner {
        Self { client: self.client.clone() }
    }
```

Update `run_with_assertions`'s signature so callers can subscribe to the container id BEFORE the container starts:

```rust
    pub async fn run_with_assertions<F>(
        &self,
        image: &str,
        cmd: &[String],
        id_tx: tokio::sync::oneshot::Sender<String>,
        on_started: F,
    ) -> Result<ContainerWithStdout>
    where
        F: FnOnce(&str),
    {
        // ... ensure_image + mount setup unchanged ...

        let created = self
            .client
            .create_container::<String, String>(None::<CreateContainerOptions<String>>, config)
            .await
            .context("creating assertion container")?;
        let container_id = created.id;
        let _ = id_tx.send(container_id.clone());

        // ... rest unchanged: wait_stream subscribe, attach, drain task,
        //     start_container, on_started, wait, drain join, remove ...
    }
```

Update the Task 10 tests to pass a dummy oneshot:

```rust
        let (id_tx, _id_rx) = tokio::sync::oneshot::channel();
        let result = spawner
            .run_with_assertions("busybox:latest", &cmd_vec, id_tx, |_| {})
            .await
            .expect("run_with_assertions");
```

Run: `cargo build -p overmind-worker`

Expected: clean.

- [ ] **Step 3: Update `handle_delivery` to branch on `assert_nfs`**

Open `crates/worker/src/runtime.rs`. Replace the existing block in `handle_delivery` that currently calls `spawner.run(...)` with the branched version:

```rust
    let started_at = Some(overmind::protocol::now_rfc3339());
    let job_id_for_log = job.job_id.clone();

    let result = if job.assert_nfs {
        match preflight_nfs(
            NFS_MARKER_HOST_PATH,
            PREFLIGHT_TIMEOUT,
            || async { tokio::fs::metadata(NFS_MARKER_HOST_PATH).await.map(|_| ()) },
        )
        .await
        {
            Ok(()) => {}
            Err(msg) => {
                let ended_at = Some(overmind::protocol::now_rfc3339());
                let result = JobResult {
                    job_id: job.job_id.clone(),
                    worker_id: worker_id.to_string(),
                    status: JobStatus::Failure,
                    exit_code: None,
                    container_id: None,
                    started_at,
                    ended_at,
                    error: Some(msg),
                    tracer_stdout: None,
                };
                publish_and_ack(channel, &reply_to, &correlation_id, &result, delivery).await;
                return;
            }
        }

        // The watchdog runs as a separate task. It receives the container
        // id over `id_rx` (sent by run_with_assertions immediately after
        // create_container), then polls until cancelled or the failure
        // threshold is hit.
        let (id_tx, id_rx) = tokio::sync::oneshot::channel::<String>();
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let killer = spawner.clone_handle();
        let watchdog_handle = tokio::spawn(async move {
            let container_id = match id_rx.await {
                Ok(id) => id,
                Err(_) => return None, // run_with_assertions failed before create
            };
            watchdog(
                killer,
                container_id,
                cancel_rx,
                || async { tokio::fs::metadata(NFS_MARKER_HOST_PATH).await.map(|_| ()) },
                std::time::Duration::from_secs(2),
                NFS_PROBE_INTERVAL,
                NFS_PROBE_FAILS_BEFORE_KILL,
            )
            .await
        });

        let outcome = spawner
            .run_with_assertions(&job.image, &job.cmd, id_tx, |container_id| {
                tracing::info!("spawned container {container_id} for job {job_id_for_log}");
            })
            .await;

        // Stop the watchdog as soon as the container is done — on the
        // happy path this fires before any probe interval elapses, so
        // the watchdog returns None.
        let _ = cancel_tx.send(true);
        let watchdog_msg = watchdog_handle.await.unwrap_or(None);
        let ended_at = Some(overmind::protocol::now_rfc3339());

        match outcome {
            Ok(out) => {
                let error = watchdog_msg;
                let status = if error.is_some() {
                    JobStatus::Failure
                } else {
                    JobStatus::Success
                };
                JobResult {
                    job_id: job.job_id.clone(),
                    worker_id: worker_id.to_string(),
                    status,
                    exit_code: if error.is_some() { None } else { Some(out.exit_code) },
                    container_id: Some(out.container_id),
                    started_at,
                    ended_at,
                    error,
                    tracer_stdout: if error.is_none() { Some(out.stdout) } else { None },
                }
            }
            Err(e) => {
                tracing::error!("docker run failed for job {}: {e:#}", job.job_id);
                JobResult {
                    job_id: job.job_id.clone(),
                    worker_id: worker_id.to_string(),
                    status: JobStatus::Failure,
                    exit_code: None,
                    container_id: None,
                    started_at,
                    ended_at,
                    error: Some(format!("{e:#}")),
                    tracer_stdout: None,
                }
            }
        }
    } else {
        // Non-assert path — Slice 2/3/4 behaviour, unchanged except for
        // the trailing tracer_stdout: None field.
        let outcome = spawner
            .run(&job.image, &job.cmd, |container_id| {
                tracing::info!("spawned container {container_id} for job {job_id_for_log}");
            })
            .await;
        let ended_at = Some(overmind::protocol::now_rfc3339());
        match outcome {
            Ok(out) => JobResult {
                job_id: job.job_id.clone(),
                worker_id: worker_id.to_string(),
                status: JobStatus::Success,
                exit_code: Some(out.exit_code),
                container_id: Some(out.container_id),
                started_at,
                ended_at,
                error: None,
                tracer_stdout: None,
            },
            Err(e) => {
                tracing::error!("docker run failed for job {}: {e:#}", job.job_id);
                JobResult {
                    job_id: job.job_id.clone(),
                    worker_id: worker_id.to_string(),
                    status: JobStatus::Failure,
                    exit_code: None,
                    container_id: None,
                    started_at,
                    ended_at,
                    error: Some(format!("{e:#}")),
                    tracer_stdout: None,
                }
            }
        }
    };

    publish_and_ack(channel, &reply_to, &correlation_id, &result, delivery).await;
```

- [ ] **Step 4: Build**

Run: `cargo build -p overmind-worker`

Expected: clean. The `cmd_vec.clone()` warning isn't applicable here, but if the compiler flags any unused variables (`watchdog_msg` is consumed; `started_at`/`ended_at` are used) — clear them.

- [ ] **Step 5: Run all worker tests**

Run: `cargo test -p overmind-worker`

Expected: PASS for `preflight_tests`, `watchdog_tests`, and (with Docker available + `OVERMIND_DOCKER_TESTS=1`) `docker_tests`.

- [ ] **Step 6: Commit**

```bash
git add crates/worker/src/runtime.rs crates/worker/src/docker.rs
git commit -m "$(cat <<'EOF'
Issue 5: wire preflight + watchdog into handle_delivery

When Job.assert_nfs=true: (a) run preflight_nfs before container spawn;
(b) launch watchdog alongside run_with_assertions, using a oneshot
channel to hand the container id to the watchdog task; (c) cancel the
watchdog when run_with_assertions returns; (d) attach captured stdout
to JobResult.tracer_stdout on success and the watchdog error message
on threshold breach. Non-assert path uses the legacy DockerSpawner::run
unchanged.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 14: Extend `bootstrap_e2e.compose.yaml` with an NFS server service

**Files:**
- Modify: `scripts/test/bootstrap_e2e.compose.yaml`
- Create: `scripts/test/nfs_server.entrypoint.sh`
- Modify: `scripts/test/bootstrap_e2e.sh` (config rendering: pass nfs_host)

- [ ] **Step 1: Write the NFS server entrypoint**

Create `scripts/test/nfs_server.entrypoint.sh`:

```bash
#!/usr/bin/env bash
# Entrypoint for the slice 5 e2e NFS server container.
# Starts rpcbind + nfs-kernel-server + exports /srv/overmind to the
# compose network's worker, then tails until SIGTERM.
set -Eeuo pipefail

mkdir -p /srv/overmind
chown 1000:1000 /srv/overmind
chmod 0755 /srv/overmind

if [[ ! -f /srv/overmind/test-marker.txt ]]; then
  printf 'overmind-master-%s\n' "$(date +%s)" > /srv/overmind/test-marker.txt
fi
chown 1000:1000 /srv/overmind/test-marker.txt
chmod 0644 /srv/overmind/test-marker.txt

# Export to the compose network (the worker reaches us by name).
# fsid=0 is the NFSv4 root pseudo-fs convention.
echo '/srv/overmind 0.0.0.0/0(rw,sync,no_subtree_check,no_root_squash,fsid=0)' > /etc/exports

# rpcbind for v3 fallback; v4 doesn't strictly need it but starting it
# avoids noisy nfsd logs.
service rpcbind start
exportfs -ra
service nfs-kernel-server start

# Keep PID 1 alive.
exec tail -f /dev/null
```

Make it executable:

```bash
chmod +x scripts/test/nfs_server.entrypoint.sh
```

- [ ] **Step 2: Extend the compose file**

Open `scripts/test/bootstrap_e2e.compose.yaml`. Add the `nfs-server` service and ensure the `worker` service shares the same network:

```yaml
services:
  worker:
    image: ubuntu:22.04
    container_name: overmind-slice4-worker
    privileged: true
    cgroup: host
    stop_signal: SIGRTMIN+3
    networks:
      - overmind-slice4
    ports:
      - "127.0.0.1:2222:22"
    tmpfs:
      - /run
      - /run/lock
    volumes:
      - /sys/fs/cgroup:/sys/fs/cgroup:rw
      - /var/run/docker.sock:/var/run/docker.sock
      - ${OVERMIND_E2E_PUBKEY:-/home/overmind/.ssh/id_ed25519.pub}:/seed/id_ed25519.pub:ro
      - ./bootstrap_e2e.entrypoint.sh:/seed/entrypoint.sh:ro
    command:
      - /bin/bash
      - /seed/entrypoint.sh

  nfs-server:
    image: ubuntu:22.04
    container_name: overmind-slice5-nfs-server
    privileged: true
    networks:
      - overmind-slice4
    volumes:
      - ./nfs_server.entrypoint.sh:/seed/entrypoint.sh:ro
    command:
      - /bin/bash
      - -c
      - |
        set -e
        apt-get update -qq
        DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
          nfs-kernel-server nfs-common rpcbind
        exec /seed/entrypoint.sh

networks:
  overmind-slice4:
    name: overmind-slice4
```

- [ ] **Step 3: Pass `nfs_host` into the rendered config in `bootstrap_e2e.sh`**

Open `scripts/test/bootstrap_e2e.sh`. Find the function that renders the test config YAML (look for `nfs_export:` in the file). Add the new line:

```bash
  cat > "$cfg_path" <<EOF
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "nfs-server"
workers:
  - id: worker-01
    host: 127.0.0.1
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
EOF
```

The literal `nfs-server` resolves to the compose service's IP via Docker's embedded DNS.

- [ ] **Step 4: Update existing `bootstrap_e2e.sh` cases to bring up the nfs-server**

Find the function that runs `docker compose up -d worker` (around the start of each case). Switch it to `docker compose up -d worker nfs-server` so both services come up. Add a wait loop after up that pings the NFS server:

```bash
  for _ in $(seq 1 30); do
    if sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker bash -c \
        "mount.nfs4 -o nfsvers=4.2 nfs-server:/srv/overmind /tmp/nfs-probe 2>/dev/null && umount /tmp/nfs-probe"; then
      break
    fi
    sleep 1
  done
```

(If the existing harness already has a "wait for sshd" loop, model this after it.)

- [ ] **Step 5: Run the existing slice 4 e2e against the new compose**

Run: `OVERMIND_E2E=1 ./scripts/test/bootstrap_e2e.sh` (skip if you don't have Docker locally).

Expected: existing slice 4 cases still pass with the new `nfs-server` service running. The slice 5-specific assertions land in Tasks 15-17.

- [ ] **Step 6: Commit**

```bash
git add scripts/test/bootstrap_e2e.compose.yaml scripts/test/bootstrap_e2e.sh scripts/test/nfs_server.entrypoint.sh
git commit -m "$(cat <<'EOF'
Issue 5: e2e harness — add nfs-server compose service

Adds an Ubuntu container running nfs-kernel-server exporting
/srv/overmind to the compose network. The worker service reaches the
NFS server by the compose hostname "nfs-server". Test config now sets
nfs_host: "nfs-server". Existing slice 4 cases unaffected.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 15: `slice5_e2e.sh` Case 1 — happy path

**Files:**
- Create: `scripts/test/slice5_e2e.sh`

- [ ] **Step 1: Write the harness skeleton + Case 1**

Create `scripts/test/slice5_e2e.sh`:

```bash
#!/usr/bin/env bash
# scripts/test/slice5_e2e.sh — opt-in Slice 5 end-to-end smoke.
#
# Skipped silently unless OVERMIND_E2E=1. Builds on the slice 4 compose
# harness; spins up worker + nfs-server, bootstraps the worker against
# the master's config, then runs the four AC-driven cases.
# shellcheck disable=SC2317,SC2329
set -Eeuo pipefail
shopt -s inherit_errexit
IFS=$'\n\t'

COMPOSE_FILE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/bootstrap_e2e.compose.yaml"
WORK_DIR="$(mktemp -d -t overmind-slice5-e2e.XXXXXX)"
trap cleanup EXIT

log() { printf '[slice5-e2e] %s\n' "$*" >&2; }
fail() { printf '[slice5-e2e] FAIL %s\n' "$*" >&2; exit 1; }
ok()   { printf '[slice5-e2e] OK   %s\n' "$*" >&2; }

cleanup() {
  sudo -u overmind docker compose -f "$COMPOSE_FILE" down -v >/dev/null 2>&1 || true
  rm -rf "$WORK_DIR"
}

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  log "skipped (OVERMIND_E2E != 1)"
  exit 0
fi

require() {
  command -v "$1" >/dev/null 2>&1 || fail "missing command: $1"
}
require docker
require ssh
require sudo

log "bringing up worker + nfs-server"
sudo -u overmind docker compose -f "$COMPOSE_FILE" up -d worker nfs-server

# Wait for worker sshd.
for _ in $(seq 1 30); do
  if nc -z 127.0.0.1 2222 2>/dev/null; then
    break
  fi
  sleep 1
done
nc -z 127.0.0.1 2222 || fail "sshd never came up on 127.0.0.1:2222"

# Wait for nfs-server.
log "waiting for nfs-server"
for _ in $(seq 1 60); do
  if sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T nfs-server \
      test -f /srv/overmind/test-marker.txt; then
    break
  fi
  sleep 1
done
sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T nfs-server \
    test -f /srv/overmind/test-marker.txt \
  || fail "nfs-server never wrote /srv/overmind/test-marker.txt"

CFG="$WORK_DIR/overmind.yaml"
cat > "$CFG" <<EOF
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "nfs-server"
workers:
  - id: worker-01
    host: 127.0.0.1
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
EOF

OVERMIND_BIN="${OVERMIND_BIN:-./target/debug/overmind}"
if [[ ! -x "$OVERMIND_BIN" ]]; then
  log "building $OVERMIND_BIN"
  cargo build -p overmind
fi

log "Case 1: bootstrap + submit-test-job --assert-nfs"
sudo -u overmind "$OVERMIND_BIN" --config "$CFG" bootstrap-worker worker-01 \
  || fail "Case 1: bootstrap-worker failed"

# Verify fstab entry on the worker container.
fstab_count=$(sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker \
  bash -c "grep -c '/mnt/overmind' /etc/fstab")
[[ "$fstab_count" == "1" ]] || fail "Case 1: expected 1 fstab /mnt/overmind line, got $fstab_count"

# Verify the marker is reachable on the worker, owned by UID 1000.
owner=$(sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker \
  bash -c "stat -c '%u' /mnt/overmind/test-marker.txt")
[[ "$owner" == "1000" ]] || fail "Case 1: marker owner UID=$owner, expected 1000"

# Submit the assertion job.
sudo -u overmind "$OVERMIND_BIN" --config "$CFG" submit-test-job --assert-nfs worker-01 \
  || fail "Case 1: submit-test-job --assert-nfs returned non-zero"
ok "Case 1"
```

Make it executable:

```bash
chmod +x scripts/test/slice5_e2e.sh
```

- [ ] **Step 2: Run it locally if Docker is available**

Run: `OVERMIND_E2E=1 ./scripts/test/slice5_e2e.sh`

Expected: `[slice5-e2e] OK Case 1`. (Skip if Docker is not on the box.)

- [ ] **Step 3: Shellcheck**

Run: `shellcheck scripts/test/slice5_e2e.sh scripts/test/nfs_server.entrypoint.sh`

Expected: clean (modulo the `# shellcheck disable=SC2317,SC2329` already at the top of `slice5_e2e.sh`).

- [ ] **Step 4: Commit**

```bash
git add scripts/test/slice5_e2e.sh
git commit -m "$(cat <<'EOF'
Issue 5: slice5_e2e.sh Case 1 — happy path

Opt-in (OVERMIND_E2E=1) end-to-end smoke. Brings up worker + nfs-server,
runs bootstrap-worker, asserts exactly one /mnt/overmind line in fstab,
asserts the marker is reachable and owned by UID 1000, runs
submit-test-job --assert-nfs and expects exit 0.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 16: `slice5_e2e.sh` Cases 2 + 4 — marker missing + re-bootstrap idempotency

**Files:**
- Modify: `scripts/test/slice5_e2e.sh`

- [ ] **Step 1: Add Case 2 — marker missing**

Append to `scripts/test/slice5_e2e.sh` (after Case 1, before the file's end):

```bash
log "Case 2: marker missing"
sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T nfs-server \
  rm /srv/overmind/test-marker.txt
out_path="$WORK_DIR/case2.stderr"
if sudo -u overmind "$OVERMIND_BIN" --config "$CFG" submit-test-job --assert-nfs worker-01 2> "$out_path"; then
  fail "Case 2: expected non-zero exit, got 0; stderr: $(cat "$out_path")"
fi
grep -q 'marker missing' "$out_path" \
  || fail "Case 2: expected 'marker missing' in stderr, got: $(cat "$out_path")"
ok "Case 2"

# Restore the marker for subsequent cases.
sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T nfs-server \
  bash -c 'printf "overmind-master-%s\n" "$(date +%s)" > /srv/overmind/test-marker.txt && chown 1000:1000 /srv/overmind/test-marker.txt && chmod 0644 /srv/overmind/test-marker.txt'
```

- [ ] **Step 2: Add Case 4 — re-bootstrap idempotency**

Append:

```bash
log "Case 4: re-bootstrap idempotency"
# Run bootstrap a second time and check the new step's SKIP line.
out_path="$WORK_DIR/case4.out"
if ! sudo -u overmind "$OVERMIND_BIN" --config "$CFG" bootstrap-worker worker-01 2>&1 | tee "$out_path"; then
  fail "Case 4: re-bootstrap returned non-zero; output: $(cat "$out_path")"
fi
grep -q '\[SKIP\] 03 fstab-mount: fstab block unchanged' "$out_path" \
  || fail "Case 4: expected [SKIP] 03 fstab-mount line, got: $(cat "$out_path")"
fstab_count=$(sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker \
  bash -c "grep -c '/mnt/overmind' /etc/fstab")
[[ "$fstab_count" == "1" ]] || fail "Case 4: expected 1 fstab /mnt/overmind line after re-run, got $fstab_count"
managed_count=$(sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker \
  bash -c "grep -c '>>> overmind nfs <<<' /etc/fstab")
[[ "$managed_count" == "1" ]] || fail "Case 4: expected 1 managed-block start marker, got $managed_count"
ok "Case 4"
```

- [ ] **Step 3: Run the harness**

Run: `OVERMIND_E2E=1 ./scripts/test/slice5_e2e.sh`

Expected: `OK Case 1`, `OK Case 2`, `OK Case 4`.

- [ ] **Step 4: Shellcheck**

Run: `shellcheck scripts/test/slice5_e2e.sh`

Expected: clean.

- [ ] **Step 5: Commit**

```bash
git add scripts/test/slice5_e2e.sh
git commit -m "$(cat <<'EOF'
Issue 5: slice5_e2e.sh Cases 2 + 4

Case 2: rm the marker on nfs-server, run submit-test-job --assert-nfs,
expect non-zero exit + "marker missing" in stderr. Marker restored for
subsequent cases.

Case 4: run bootstrap-worker twice; assert the second run logs
"[SKIP] 03 fstab-mount: fstab block unchanged", that grep counts of
/mnt/overmind and the managed-block start marker are exactly 1.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 17: `slice5_e2e.sh` Case 3 — NFS server stopped mid-job

**Files:**
- Modify: `scripts/test/slice5_e2e.sh`

- [ ] **Step 1: Add Case 3**

Append to `scripts/test/slice5_e2e.sh` (after Case 4):

```bash
log "Case 3: NFS server stopped mid-job"
# The default --assert-nfs cmd is `cat /mnt/overmind/test-marker.txt` —
# too fast to exercise the watchdog. Force a long-runner via the
# existing OVERMIND_TEST_CMD env (defined in crates/master/src/submit.rs)
# and rely on the master timeout + the worker's watchdog to surface the
# in-flight NFS unreachable error. Case 3 does NOT assert the diff —
# the long-runner does not produce a single marker line.
export OVERMIND_TEST_CMD='["sh","-c","while sleep 1; do cat /mnt/overmind/test-marker.txt >/dev/null; done"]'

out_path="$WORK_DIR/case3.stderr"
worker_log_before="$WORK_DIR/case3.journal-before"
sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker \
  bash -c "journalctl -u overmind-worker.service --no-pager -n 0 -o short-iso" > "$worker_log_before" || true

# Start the submit in the background so we can stop the NFS server
# while it's in flight.
( sudo -u overmind "$OVERMIND_BIN" --config "$CFG" submit-test-job --assert-nfs worker-01 2> "$out_path" || true ) &
submit_pid=$!
sleep 3

log "Case 3: stopping nfs-server"
sudo -u overmind docker compose -f "$COMPOSE_FILE" stop nfs-server

# Wait for the master process to exit (max 35 s — master timeout 30s).
for _ in $(seq 1 35); do
  if ! kill -0 "$submit_pid" 2>/dev/null; then
    break
  fi
  sleep 1
done
kill -0 "$submit_pid" 2>/dev/null && fail "Case 3: master did not exit within 35s"

# Capture worker journal since the submit started.
worker_journal=$(sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker \
  bash -c "journalctl -u overmind-worker.service --no-pager --since '1 minute ago'")
if ! grep -q 'NFS unreachable (in-flight)' <<< "$worker_journal"; then
  fail "Case 3: worker journal missing 'NFS unreachable (in-flight)'; journal: $worker_journal"
fi
ok "Case 3"

unset OVERMIND_TEST_CMD

# Bring the NFS server back up so the cleanup trap can take it down
# cleanly via `compose down`.
sudo -u overmind docker compose -f "$COMPOSE_FILE" start nfs-server >/dev/null 2>&1 || true
```

- [ ] **Step 2: Run the full harness**

Run: `OVERMIND_E2E=1 ./scripts/test/slice5_e2e.sh`

Expected: `OK Case 1`, `OK Case 2`, `OK Case 4`, `OK Case 3`. (Order is by file position, not number — Case 3 runs last for resource-cleanup reasons.)

- [ ] **Step 3: Shellcheck**

Run: `shellcheck scripts/test/slice5_e2e.sh`

Expected: clean.

- [ ] **Step 4: Run the full workspace tests one more time**

Run: `cargo test --workspace`

Expected: PASS. All Slice 5 unit and integration tests should be green; the e2e suite is opt-in and not invoked from `cargo test`.

- [ ] **Step 5: Commit**

```bash
git add scripts/test/slice5_e2e.sh
git commit -m "$(cat <<'EOF'
Issue 5: slice5_e2e.sh Case 3 — NFS server stopped mid-job

Forces a long-running cat-in-a-loop cmd via OVERMIND_TEST_CMD so the
watchdog has time to fire. Stops nfs-server mid-job; asserts the master
exits within 35 s and the worker's journal contains "NFS unreachable
(in-flight)". nfs-server is restarted at the end so `compose down`
unwinds the harness cleanly.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Final verification

- [ ] **Step 1: Workspace tests green**

Run: `cargo test --workspace 2>&1 | tail -30`

Expected: all tests PASS. Specifically:
- `crates/master --lib config::tests::*` includes the three `nfs_host` tests
- `crates/master --lib nfs::tests::*` (5 tests)
- `crates/master --test protocol` (6 tests)
- `crates/master --test cli` (existing + `reset_nfs_marker_*` + `submit_test_job_assert_nfs_*`)
- `crates/master --test bootstrap` includes `script_does_not_embed_nfs_host`
- `crates/worker preflight_tests` (4 tests)
- `crates/worker watchdog_tests` (2 tests)

- [ ] **Step 2: Clippy**

Run: `cargo clippy --workspace --all-targets -- -D warnings`

Expected: clean.

- [ ] **Step 3: Shellcheck the full set**

Run: `shellcheck scripts/install.sh scripts/worker-bootstrap.sh scripts/test/slice5_e2e.sh scripts/test/nfs_server.entrypoint.sh`

Expected: clean.

- [ ] **Step 4: Acceptance criteria walkthrough**

Re-read [Issue #5](https://github.com/Ciscodefran/overmind/issues/5)'s acceptance criteria. For each AC:
1. `/etc/exports` exports `/srv/overmind` over NFSv4 — verified by inheriting slice 1's `step_05_nfs`; slice 5 e2e Case 1 implicitly relies on it.
2. Re-bootstrap → exactly one `/mnt/overmind` fstab entry — Case 4.
3. `mount | grep overmind` shows mount; `stat -c '%u' /mnt/overmind/test-marker.txt` == 1000 — Case 1.
4. Tracer result includes marker content; master verifies match — Case 1 (success), Case 2 (marker missing) covers the absence case.
5. Stopping NFS mid-job → clear "NFS unreachable" — Case 3.
6. Removing the marker → "marker missing" — Case 2.

Mark off each one. Any AC without coverage means a missing task — open it as a follow-up issue if discovered post-merge.

- [ ] **Step 5: Push the branch + open a PR**

```bash
git push -u origin slice-5/nfs-tracer-marker
gh pr create --title "Slice 5: NFS export + worker fstab + tracer marker" --body "$(cat <<'EOF'
## Summary

Wires NFS into the Phase 1 tracer flow. Master writes
`/srv/overmind/test-marker.txt`; worker bootstrap installs an
idempotent fstab mount block for `/mnt/overmind`; tracer container
reads the marker via the bind-mounted NFS path; master diffs the
returned content via a new `submit-test-job --assert-nfs` flag.

Spec: `docs/superpowers/specs/2026-05-15-phase-1-slice-5-nfs-tracer-marker.md`
Plan: `docs/superpowers/plans/2026-05-15-phase-1-slice-5-nfs-tracer-marker.md`

Closes #5.

## Test plan

- [ ] `cargo test --workspace` passes
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` clean
- [ ] `shellcheck` clean on touched scripts
- [ ] `OVERMIND_E2E=1 ./scripts/test/slice5_e2e.sh` passes Cases 1, 2, 3, 4
- [ ] Manual fresh-Ubuntu-VM smoke: install.sh writes the marker; remote bootstrap mounts; submit-test-job --assert-nfs returns 0
EOF
)"
```

---

## Self-review notes

- **Spec coverage**: Every section of the spec maps to at least one task. §1 Goal → all tasks. §2 Non-goals → not tasks (negative requirements). §3 D1–D18 → Tasks 1 (D2,D11,D14), 2 (D6,D7), 3-4 (D1,D12,D13), 5-6 (D8,D12,D16,D17), 7 (D1,D13), 8 (D5,D14), 9 (D3,D4,D13,D14), 10-13 (D6-D11,D15), 14-17 (D15,D18). §4 layout: created/modified files all enumerated. §5 protocol: Task 2. §6 config: Task 1. §7 install.sh: Task 7. §8 worker-bootstrap.sh: Tasks 8-9. §9 master bootstrap: Task 8. §10 master submit: Task 6. §11 worker docker: Task 10. §12 worker runtime: Tasks 11-13. §13 reset-nfs-marker: Task 5. §14 error taxonomy (worker): Task 13 wiring. §15 error taxonomy (master): Task 6. §16 AC coverage: Final verification step 4. §17 testing: every test in §17.1-§17.4 has a corresponding task.

- **Placeholder scan**: no TBD / TODO / "implement later" / "add appropriate error handling" patterns. Every step has the actual code or command.

- **Type consistency**: `Job.assert_nfs: bool` (Task 2 and used in Tasks 6/13). `JobResult.tracer_stdout: Option<String>` (Task 2 and used in Tasks 6/10/13). `ContainerWithStdout { container_id, exit_code, stdout, stdout_truncated }` (Task 10, used in Task 13). `DockerKill::kill` (Task 12, impl Task 13). `preflight_nfs(marker_display, timeout, probe)` (Task 11, called in Task 13). `watchdog(killer, container_id, cancel, probe, probe_timeout, interval, threshold)` (Task 12, called in Task 13). `nfs::marker_path/read_local_marker/reset_marker/set_marker_perms` (Tasks 3-4, used in Tasks 5-6).
