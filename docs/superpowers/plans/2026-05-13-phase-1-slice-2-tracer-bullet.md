# Phase 1 / Slice 2: Tracer Bullet — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Wire the thinnest end-to-end path through the master ↔ worker control plane — master CLI publishes a Job on RabbitMQ, worker daemon spawns a busybox container and replies with the exit code, master prints the round-trip and exits 0.

**Architecture:** Cargo workspace gains a second member crate `crates/worker` (bin `overmind-worker`). The existing `crates/master` becomes a mixed bin + lib crate: the `[[bin]]` keeps producing `overmind`, while a new `src/lib.rs` exposes two modules (`protocol`, `amqp`) that the worker crate imports via `path = "../master"`. Async stack throughout — tokio 1 + lapin 2 (AMQP) + bollard 0.17 (Docker SDK). Worker-id routing uses per-worker durable queues via the AMQP default exchange; mandatory publish makes unroutable jobs fail fast (~2 s). Per-submit reply queues `test.results.<job-id>` (exclusive, auto-delete) carry the JobResult back via AMQP `reply-to` + `correlation-id`. Jobs carry a `deadline_at` field re-checked by the worker so clock skew can't slip a stale message past AMQP per-message expiration.

**Tech Stack:** Rust 1.74+ stable, tokio 1, lapin 2 (with `tokio-executor-trait` + `tokio-reactor-trait` adapters), bollard 0.17 (Docker SDK), serde 1 + serde_json 1, uuid 1 (v4), chrono 0.4 (RFC3339 timestamps), anyhow 1 (error context), tracing 0.1 + tracing-subscriber 0.3 (logs), clap 4 (worker CLI), libc 0.2 (signal in master sync path), bash 5 (installer + e2e), GitHub Actions (`ubuntu-22.04`).

**Spec:** `docs/superpowers/specs/2026-05-13-phase-1-slice-2-tracer-bullet.md`. **Issue:** [#2](https://github.com/Ciscodefran/overmind/issues/2). **Blocked by:** #1 (closed).

---

## File Structure

After this plan completes, the repo will have:

```
overmind/
├── Cargo.toml                                      # MODIFIED: add crates/worker member, [workspace.dependencies]
├── Cargo.lock                                      # MODIFIED: regenerated on build
├── crates/
│   ├── master/
│   │   ├── Cargo.toml                              # MODIFIED: add [lib], async deps
│   │   ├── src/
│   │   │   ├── main.rs                             # MODIFIED: dispatch new "submit-test-job" subcommand
│   │   │   ├── lib.rs                              # NEW: re-exports protocol + amqp
│   │   │   ├── protocol.rs                         # NEW: Job, JobResult, JobStatus
│   │   │   ├── amqp.rs                             # NEW: AmqpClient (lapin thin wrapper)
│   │   │   └── submit.rs                           # NEW: submit_test_job + cmd-env parser
│   │   └── tests/
│   │       ├── cli.rs                              # MODIFIED: add submit-test-job parsing cases
│   │       └── protocol.rs                         # NEW: serde round-trip
│   └── worker/                                     # NEW crate
│       ├── Cargo.toml                              # NEW: bin "overmind-worker"
│       ├── src/
│       │   ├── main.rs                             # NEW: clap CLI + tokio main + signals
│       │   ├── runtime.rs                          # NEW: WorkerRuntime consume loop
│       │   └── docker.rs                           # NEW: DockerSpawner (bollard wrapper)
│       └── tests/
│           └── cli.rs                              # NEW: clap parsing assertions
├── scripts/
│   ├── install.sh                                  # MODIFIED: insert step 06.5 (docker group)
│   └── test/
│       ├── smoke.sh                                # MODIFIED: add docker group assertion
│       └── e2e_tracer.sh                           # NEW: opt-in E2E with preflight
└── .github/workflows/
    └── ci.yml                                      # MODIFIED: --workspace for build + test
```

**File responsibilities:**

| File | Responsibility |
|---|---|
| `Cargo.toml` (workspace) | Add `crates/worker` to `members`. Add `[workspace.dependencies]` so master and worker pin shared versions. |
| `crates/master/Cargo.toml` | Add `[lib] name = "overmind"`. Async deps via `<dep>.workspace = true` references. |
| `crates/master/src/lib.rs` | `pub mod protocol;` and `pub mod amqp;` — the surface the worker imports. Nothing else. |
| `crates/master/src/protocol.rs` | `Job`, `JobResult`, `JobStatus` enum (`Success`/`Failure`/`Expired`) + serde derives. Single source of truth for the wire format. |
| `crates/master/src/amqp.rs` | `AmqpClient` — thin lapin wrapper exposing `connect`, `declare_reply_queue`, `publish_job_mandatory`, etc. Goal: lapin types do not leak past this module. |
| `crates/master/src/submit.rs` | `pub async fn submit_test_job(worker_id: &str) -> ExitCode`. Reads optional `OVERMIND_TEST_CMD` env (JSON array) for the cmd override used by the kill-test E2E case. |
| `crates/master/src/main.rs` | Existing dispatch + new `submit-test-job` arm that spins a current-thread tokio runtime around `submit_test_job`. `master` arm stays sync. |
| `crates/master/tests/cli.rs` | Existing tests + new cases for the subcommand. No broker required (CLI exits before connecting). |
| `crates/master/tests/protocol.rs` | Serde round-trips for `Job` and `JobResult`; enum tag assertions. |
| `crates/worker/Cargo.toml` | bin `overmind-worker`. `overmind = { path = "../master" }`. Async stack via workspace deps. |
| `crates/worker/src/main.rs` | clap derive CLI (`--id` required, `--rabbitmq-url` optional), tokio main, tracing init, SIGTERM/SIGINT handler, calls `WorkerRuntime::run`. |
| `crates/worker/src/runtime.rs` | `WorkerRuntime::run(worker_id, amqp_url, shutdown_rx)` — declare queue, prefetch=1 consume loop, deadline re-check, DockerSpawner call, JobResult publish, ack. |
| `crates/worker/src/docker.rs` | `DockerSpawner::run(image, cmd)` — `Docker::connect_with_unix_defaults`, explicit `create_image` if needed, `create_container` with `auto_remove=true`, `start_container`, `wait_container`, returns `(container_id, exit_code)`. |
| `crates/worker/tests/cli.rs` | clap parsing: missing `--id` exits non-zero, `--help` mentions both flags. |
| `scripts/install.sh` (modified) | New `step_06_5_docker_group` with `is_done_06_5` guard; wired into `main()` between step 06 and step 07. |
| `scripts/test/smoke.sh` (modified) | Add `id -nG overmind \| tr ' ' '\n' \| grep -qx docker` assertion. |
| `scripts/test/e2e_tracer.sh` | Opt-in (`OVERMIND_E2E=1`) bash script. Preflight enumerates prerequisites and fails loudly if any are missing. Three sequential cases. |
| `.github/workflows/ci.yml` (modified) | Change `cargo build --release --locked` and `cargo test --locked` to `--workspace`. |

---

## Tasks

### Task 1: Scaffold the `crates/worker` crate

Make the workspace buildable with the new member before touching any logic. Worker is just a "hello, overmind-worker" stub at this point.

**Files:**
- Modify: `Cargo.toml` (workspace root)
- Create: `crates/worker/Cargo.toml`
- Create: `crates/worker/src/main.rs`

- [ ] **Step 1: Add the worker crate to the workspace**

Open `Cargo.toml` (workspace root) and replace its contents with:

```toml
[workspace]
members = ["crates/master", "crates/worker"]
resolver = "2"
```

- [ ] **Step 2: Create the worker crate manifest**

Write `crates/worker/Cargo.toml`:

```toml
[package]
name = "overmind-worker"
version = "0.1.0"
edition = "2021"
publish = false

[[bin]]
name = "overmind-worker"
path = "src/main.rs"
```

- [ ] **Step 3: Create the stub `main.rs`**

Write `crates/worker/src/main.rs`:

```rust
fn main() {
    println!("overmind-worker stub — full impl arrives in plan Task 13");
}
```

- [ ] **Step 4: Verify the workspace builds**

Run: `cargo build --workspace`
Expected: completes with no errors. Both binaries `target/debug/overmind` and `target/debug/overmind-worker` exist.

- [ ] **Step 5: Verify the workspace tests still pass**

Run: `cargo test --workspace`
Expected: existing master tests pass. Worker has no tests yet.

- [ ] **Step 6: Commit**

```bash
git add Cargo.toml crates/worker
git commit -m "Slice 2: scaffold crates/worker as workspace member"
```

---

### Task 2: Convert master into a mixed bin + lib crate

The worker crate will import `overmind::protocol::Job` etc. To make that work, the master crate needs a library target alongside its existing binary. Cargo auto-detects `src/lib.rs`, so this is just a one-file addition.

**Files:**
- Create: `crates/master/src/lib.rs`

- [ ] **Step 1: Create `lib.rs` as an empty surface**

Write `crates/master/src/lib.rs`:

```rust
//! Overmind master library — modules added by later tasks.
```

- [ ] **Step 2: Verify the workspace builds**

Run: `cargo build --workspace`
Expected: build completes. Cargo now produces both the `overmind` binary and the `overmind` library.

- [ ] **Step 3: Verify the workspace tests still pass**

Run: `cargo test --workspace`
Expected: all existing tests pass.

- [ ] **Step 4: Commit**

```bash
git add crates/master/src/lib.rs
git commit -m "Slice 2: master crate exposes lib.rs alongside the bin"
```

---

### Task 3: Add workspace-shared async dependencies

Pin shared dep versions in the workspace root so master and worker stay in lockstep. Every shared crate is declared at the workspace level and referenced via `<dep>.workspace = true` in each crate's Cargo.toml.

**Files:**
- Modify: `Cargo.toml` (workspace root)
- Modify: `crates/master/Cargo.toml`

- [ ] **Step 1: Add `[workspace.dependencies]` to the workspace root**

Replace `Cargo.toml` contents with:

```toml
[workspace]
members = ["crates/master", "crates/worker"]
resolver = "2"

[workspace.dependencies]
anyhow = "1"
bollard = "0.17"
chrono = { version = "0.4", default-features = false, features = ["clock", "serde"] }
clap = { version = "4", features = ["derive"] }
futures-util = "0.3"
lapin = "2"
libc = "0.2"
serde = { version = "1", features = ["derive"] }
serde_json = "1"
tokio = { version = "1", features = ["full"] }
tokio-executor-trait = "2"
tokio-reactor-trait = "1"
tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter", "fmt"] }
uuid = { version = "1", features = ["v4", "serde"] }
```

- [ ] **Step 2: Wire the master crate to use those deps**

Replace `crates/master/Cargo.toml` contents with:

```toml
[package]
name = "overmind"
version = "0.1.0"
edition = "2021"
publish = false

[lib]
name = "overmind"
path = "src/lib.rs"

[[bin]]
name = "overmind"
path = "src/main.rs"

[dependencies]
anyhow.workspace = true
chrono.workspace = true
futures-util.workspace = true
lapin.workspace = true
libc.workspace = true
serde.workspace = true
serde_json.workspace = true
tokio.workspace = true
tokio-executor-trait.workspace = true
tokio-reactor-trait.workspace = true
tracing.workspace = true
tracing-subscriber.workspace = true
uuid.workspace = true
```

- [ ] **Step 3: Verify the workspace builds**

Run: `cargo build --workspace`
Expected: cargo fetches new deps and the build completes. First run takes a minute or two.

- [ ] **Step 4: Verify existing tests still pass**

Run: `cargo test --workspace`
Expected: all Slice 1 tests still pass.

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml Cargo.lock crates/master/Cargo.toml
git commit -m "Slice 2: pin async stack deps via workspace.dependencies"
```

---

### Task 4: Protocol module — `Job`, `JobResult`, `JobStatus` (TDD)

This is a pure serde module — perfect for TDD because the round-trip is fully deterministic. Write the failing tests, then add the types.

**Files:**
- Create: `crates/master/tests/protocol.rs`
- Modify: `crates/master/src/lib.rs`
- Create: `crates/master/src/protocol.rs`

- [ ] **Step 1: Write the failing serde round-trip test**

Write `crates/master/tests/protocol.rs`:

```rust
use overmind::protocol::{Job, JobResult, JobStatus};

#[test]
fn job_round_trips_through_json() {
    let job = Job {
        job_id: "550e8400-e29b-41d4-a716-446655440000".to_string(),
        worker_id: "worker-01".to_string(),
        image: "busybox:latest".to_string(),
        cmd: vec!["echo".to_string(), "hello".to_string()],
        submitted_at: "2026-05-13T10:00:00Z".to_string(),
        deadline_at: "2026-05-13T10:00:30Z".to_string(),
        timeout_ms: 30000,
    };
    let json = serde_json::to_string(&job).expect("serialize");
    let parsed: Job = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(parsed.job_id, job.job_id);
    assert_eq!(parsed.cmd, vec!["echo", "hello"]);
    assert_eq!(parsed.timeout_ms, 30000);
}

#[test]
fn job_result_success_round_trips_with_exit_code() {
    let result = JobResult {
        job_id: "550e8400-e29b-41d4-a716-446655440000".to_string(),
        worker_id: "worker-01".to_string(),
        status: JobStatus::Success,
        exit_code: Some(0),
        container_id: Some("abc123".to_string()),
        started_at: Some("2026-05-13T10:00:00.123Z".to_string()),
        ended_at: Some("2026-05-13T10:00:00.456Z".to_string()),
        error: None,
    };
    let json = serde_json::to_string(&result).expect("serialize");
    assert!(json.contains(r#""status":"Success""#), "status must be a bare string tag, got: {json}");
    let parsed: JobResult = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(parsed.exit_code, Some(0));
    assert_eq!(parsed.status, JobStatus::Success);
    assert!(parsed.error.is_none());
}

#[test]
fn job_result_expired_carries_null_exit_code_and_container() {
    let result = JobResult {
        job_id: "id".to_string(),
        worker_id: "w".to_string(),
        status: JobStatus::Expired,
        exit_code: None,
        container_id: None,
        started_at: None,
        ended_at: Some("2026-05-13T10:00:00Z".to_string()),
        error: Some("deadline exceeded before execution".to_string()),
    };
    let json = serde_json::to_string(&result).expect("serialize");
    assert!(json.contains(r#""status":"Expired""#));
    assert!(json.contains(r#""exit_code":null"#));
    assert!(json.contains(r#""container_id":null"#));
    let parsed: JobResult = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(parsed.status, JobStatus::Expired);
    assert!(parsed.exit_code.is_none());
}

#[test]
fn job_result_failure_round_trips_with_error_string() {
    let result = JobResult {
        job_id: "id".to_string(),
        worker_id: "w".to_string(),
        status: JobStatus::Failure,
        exit_code: None,
        container_id: None,
        started_at: Some("2026-05-13T10:00:00Z".to_string()),
        ended_at: Some("2026-05-13T10:00:00.999Z".to_string()),
        error: Some("image pull failed: pull access denied".to_string()),
    };
    let json = serde_json::to_string(&result).expect("serialize");
    assert!(json.contains(r#""status":"Failure""#));
    let parsed: JobResult = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(parsed.status, JobStatus::Failure);
    assert!(parsed.error.unwrap().starts_with("image pull failed"));
}
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test --package overmind --test protocol`
Expected: FAIL with `unresolved import 'overmind::protocol'` or similar — the module doesn't exist yet.

- [ ] **Step 3: Add the module export to `lib.rs`**

Edit `crates/master/src/lib.rs` to:

```rust
//! Overmind master library — types and helpers shared with the worker.

pub mod protocol;
```

- [ ] **Step 4: Implement `protocol.rs`**

Write `crates/master/src/protocol.rs`:

```rust
//! Wire format for the master ↔ worker tracer-bullet messages.
//!
//! These types are serialized as JSON and carried as the body of AMQP
//! messages. The struct field order matches the spec in
//! `docs/superpowers/specs/2026-05-13-phase-1-slice-2-tracer-bullet.md`.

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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobStatus {
    Success,
    Failure,
    Expired,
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
}
```

- [ ] **Step 5: Run the test to verify it passes**

Run: `cargo test --package overmind --test protocol`
Expected: all four tests pass.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/lib.rs crates/master/src/protocol.rs crates/master/tests/protocol.rs
git commit -m "Slice 2: protocol module with Job, JobResult, JobStatus"
```

---

### Task 5: `OVERMIND_TEST_CMD` env parser (TDD)

The E2E kill-test case (`scripts/test/e2e_tracer.sh` case 3) needs the worker to run a long-lived command so the kill window is open long enough to be deterministic. The submit CLI reads `OVERMIND_TEST_CMD` (JSON array of strings) and uses it as the Job's `cmd` when set, otherwise defaults to `["echo", "hello"]`. Pure parsing logic — perfect TDD target.

**Files:**
- Create: `crates/master/src/submit.rs`
- Modify: `crates/master/src/lib.rs`

- [ ] **Step 1: Add `submit` to `lib.rs`**

Edit `crates/master/src/lib.rs`:

```rust
//! Overmind master library — types and helpers shared with the worker.

pub mod protocol;
pub mod submit;
```

- [ ] **Step 2: Write the failing parser tests**

Write `crates/master/src/submit.rs`:

```rust
//! Master-side `submit-test-job` flow. Full implementation lives in
//! Task 8; this task only adds the cmd-env parser so it can be TDD'd
//! against in isolation.

/// Default command run inside the busybox container when the operator
/// does not override `OVERMIND_TEST_CMD`.
pub const DEFAULT_CMD: &[&str] = &["echo", "hello"];

/// Parse `OVERMIND_TEST_CMD` (a JSON array of strings) into an owned
/// `Vec<String>`. Returns `Ok(None)` when the env is unset or empty,
/// `Ok(Some(_))` when it parses cleanly, and `Err(_)` on malformed
/// input. Test-only surface — see spec §6 step 7 and §12.
pub fn parse_cmd_env(raw: Option<&str>) -> Result<Option<Vec<String>>, String> {
    match raw {
        None => Ok(None),
        Some(s) if s.trim().is_empty() => Ok(None),
        Some(s) => {
            let v: Vec<String> = serde_json::from_str(s)
                .map_err(|e| format!("OVERMIND_TEST_CMD is not a JSON array of strings: {e}"))?;
            if v.is_empty() {
                return Err("OVERMIND_TEST_CMD must contain at least one argument".to_string());
            }
            Ok(Some(v))
        }
    }
}

/// Resolve the effective cmd: env override if present, otherwise the
/// hard-coded default. Used by `submit_test_job` (Task 8).
pub fn effective_cmd(env_value: Option<&str>) -> Result<Vec<String>, String> {
    match parse_cmd_env(env_value)? {
        Some(v) => Ok(v),
        None => Ok(DEFAULT_CMD.iter().map(|s| (*s).to_string()).collect()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unset_env_returns_none() {
        assert_eq!(parse_cmd_env(None).unwrap(), None);
    }

    #[test]
    fn whitespace_only_env_returns_none() {
        assert_eq!(parse_cmd_env(Some("   ")).unwrap(), None);
    }

    #[test]
    fn valid_json_array_parses() {
        let got = parse_cmd_env(Some(r#"["sleep","10"]"#)).unwrap();
        assert_eq!(got, Some(vec!["sleep".to_string(), "10".to_string()]));
    }

    #[test]
    fn empty_array_is_rejected() {
        let err = parse_cmd_env(Some("[]")).unwrap_err();
        assert!(err.contains("at least one"), "got: {err}");
    }

    #[test]
    fn non_array_is_rejected() {
        let err = parse_cmd_env(Some("\"echo hello\"")).unwrap_err();
        assert!(err.contains("OVERMIND_TEST_CMD"), "got: {err}");
    }

    #[test]
    fn effective_cmd_defaults_when_unset() {
        assert_eq!(effective_cmd(None).unwrap(), vec!["echo", "hello"]);
    }

    #[test]
    fn effective_cmd_uses_override_when_set() {
        let got = effective_cmd(Some(r#"["sleep","5"]"#)).unwrap();
        assert_eq!(got, vec!["sleep", "5"]);
    }
}
```

- [ ] **Step 3: Run the parser tests to verify they pass**

Run: `cargo test --package overmind --lib submit::`
Expected: seven tests pass.

- [ ] **Step 4: Run the full workspace test suite to verify nothing regressed**

Run: `cargo test --workspace`
Expected: all tests pass.

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/lib.rs crates/master/src/submit.rs
git commit -m "Slice 2: OVERMIND_TEST_CMD env parser (test-only override)"
```

---

### Task 6: `AmqpClient` thin wrapper

`AmqpClient` keeps lapin's types out of the rest of the codebase. It does not have unit tests — every method needs a real broker — but the e2e script in Task 16 exercises every code path.

**Files:**
- Create: `crates/master/src/amqp.rs`
- Modify: `crates/master/src/lib.rs`

- [ ] **Step 1: Add `amqp` to `lib.rs`**

Edit `crates/master/src/lib.rs`:

```rust
//! Overmind master library — types and helpers shared with the worker.

pub mod amqp;
pub mod protocol;
pub mod submit;
```

- [ ] **Step 2: Implement `amqp.rs`**

Write `crates/master/src/amqp.rs`:

```rust
//! Thin lapin wrapper. The goal is to keep `lapin::*` types out of the
//! submit and worker-runtime modules — if we swap AMQP libraries in a
//! future slice, the change lives here only.

use anyhow::{Context, Result};
use lapin::{
    options::{
        BasicConsumeOptions, BasicPublishOptions, BasicQosOptions, ConfirmSelectOptions,
        QueueDeclareOptions,
    },
    types::FieldTable,
    BasicProperties, Channel, Connection, ConnectionProperties, Consumer, ExchangeKind,
};

/// Default broker URL used by every Slice 2 binary unless overridden.
pub const DEFAULT_AMQP_URL: &str = "amqp://localhost:5672";
/// Environment variable that overrides `DEFAULT_AMQP_URL`.
pub const AMQP_URL_ENV: &str = "OVERMIND_RABBITMQ_URL";

/// Resolve the broker URL: env override if set and non-empty, otherwise
/// the hard-coded default.
pub fn resolve_amqp_url(env_value: Option<&str>) -> String {
    match env_value {
        Some(s) if !s.trim().is_empty() => s.to_string(),
        _ => DEFAULT_AMQP_URL.to_string(),
    }
}

/// Per-worker job queue name. The default exchange routes by queue
/// name, so this string is both the queue name and the routing key.
pub fn worker_queue_name(worker_id: &str) -> String {
    format!("test.jobs.{worker_id}")
}

/// Per-submit reply queue name. Master declares this exclusive +
/// auto-delete before publishing; worker reads it from `reply-to`.
pub fn reply_queue_name(job_id: &str) -> String {
    format!("test.results.{job_id}")
}

/// Wrap a `lapin::Connection` so callers can open channels without
/// importing lapin.
pub struct AmqpClient {
    conn: Connection,
}

impl AmqpClient {
    pub async fn connect(url: &str) -> Result<Self> {
        let props = ConnectionProperties::default()
            .with_executor(tokio_executor_trait::Tokio::current())
            .with_reactor(tokio_reactor_trait::Tokio);
        let conn = Connection::connect(url, props)
            .await
            .with_context(|| format!("connecting to AMQP broker at {url}"))?;
        Ok(Self { conn })
    }

    /// Open a channel with publisher confirms enabled. Confirms are
    /// required for the `mandatory=true` unroutable-detection flow used
    /// by `submit-test-job` (spec §3 D3). Worker callers also benefit
    /// from confirms on their reply publishes — it's safe everywhere.
    pub async fn open_channel(&self) -> Result<Channel> {
        let channel = self
            .conn
            .create_channel()
            .await
            .context("opening AMQP channel")?;
        channel
            .confirm_select(ConfirmSelectOptions::default())
            .await
            .context("enabling publisher confirms")?;
        Ok(channel)
    }
}

/// Declare a per-worker job queue (durable, non-exclusive, non-auto-delete).
/// Idempotent — declaring an existing queue with matching properties is a no-op.
pub async fn declare_worker_queue(channel: &Channel, worker_id: &str) -> Result<()> {
    let name = worker_queue_name(worker_id);
    channel
        .queue_declare(
            &name,
            QueueDeclareOptions {
                durable: true,
                exclusive: false,
                auto_delete: false,
                ..Default::default()
            },
            FieldTable::default(),
        )
        .await
        .with_context(|| format!("declaring worker queue {name}"))?;
    Ok(())
}

/// Declare a per-submit reply queue (exclusive, auto-delete, non-durable).
/// Master calls this just before publishing a job.
pub async fn declare_reply_queue(channel: &Channel, job_id: &str) -> Result<String> {
    let name = reply_queue_name(job_id);
    channel
        .queue_declare(
            &name,
            QueueDeclareOptions {
                durable: false,
                exclusive: true,
                auto_delete: true,
                ..Default::default()
            },
            FieldTable::default(),
        )
        .await
        .with_context(|| format!("declaring reply queue {name}"))?;
    Ok(name)
}

/// Start consuming from a queue with `prefetch=1`. Caller drives the
/// returned `Consumer` stream.
pub async fn consume(channel: &Channel, queue: &str, tag: &str) -> Result<Consumer> {
    channel
        .basic_qos(1, BasicQosOptions::default())
        .await
        .context("setting prefetch=1")?;
    channel
        .basic_consume(
            queue,
            tag,
            BasicConsumeOptions::default(),
            FieldTable::default(),
        )
        .await
        .with_context(|| format!("starting consumer on {queue}"))
}

/// Publish a job payload with `mandatory=true` and the per-message
/// AMQP properties from spec §5.1. The default exchange routes by
/// routing-key == queue-name.
#[allow(clippy::too_many_arguments)]
pub async fn publish_job_mandatory(
    channel: &Channel,
    worker_id: &str,
    payload: &[u8],
    correlation_id: &str,
    reply_to: &str,
    expiration_ms: u64,
    timestamp_secs: u64,
) -> Result<()> {
    let routing_key = worker_queue_name(worker_id);
    let props = BasicProperties::default()
        .with_content_type("application/json".into())
        .with_content_encoding("utf-8".into())
        .with_correlation_id(correlation_id.into())
        .with_reply_to(reply_to.into())
        .with_expiration(expiration_ms.to_string().into())
        .with_delivery_mode(2) // persistent
        .with_timestamp(timestamp_secs);
    channel
        .basic_publish(
            "", // default exchange
            &routing_key,
            BasicPublishOptions {
                mandatory: true,
                immediate: false,
            },
            payload,
            props,
        )
        .await
        .with_context(|| format!("publishing job to {routing_key}"))?
        .await
        .with_context(|| format!("confirming publish of job to {routing_key}"))?;
    Ok(())
}

/// Drain the channel's pending publisher confirms. Returns `true` iff
/// at least one prior `mandatory=true` publish on this channel was
/// returned by the broker as unroutable.
///
/// `wait_for_confirms` returns once every in-flight confirm has been
/// received. The exact element type of the returned `Vec` is a lapin
/// internal (`BasicReturnMessage`); we only need the emptiness check
/// for Slice 2 control flow, so we collapse it here.
pub async fn channel_has_unroutable_returns(channel: &Channel) -> Result<bool> {
    let returned = channel
        .wait_for_confirms()
        .await
        .context("waiting for publisher confirms")?;
    Ok(!returned.is_empty())
}

/// Publish a reply payload (worker → master) on the default exchange
/// with `routing_key = reply_to`. Transient delivery.
pub async fn publish_reply(
    channel: &Channel,
    reply_to: &str,
    payload: &[u8],
    correlation_id: &str,
) -> Result<()> {
    let props = BasicProperties::default()
        .with_content_type("application/json".into())
        .with_correlation_id(correlation_id.into())
        .with_delivery_mode(1); // transient
    channel
        .basic_publish(
            "",
            reply_to,
            BasicPublishOptions::default(),
            payload,
            props,
        )
        .await
        .with_context(|| format!("publishing reply to {reply_to}"))?
        .await
        .with_context(|| format!("confirming reply publish to {reply_to}"))?;
    Ok(())
}

// `ExchangeKind` is re-exported only because future slices may declare
// exchanges. Slice 2 uses the default exchange exclusively.
#[allow(dead_code)]
pub use ExchangeKind as ReExportedExchangeKind;
```

- [ ] **Step 3: Verify the workspace builds**

Run: `cargo build --workspace`
Expected: compiles. lapin and the tokio adapters pull in their tree.

- [ ] **Step 4: Verify existing tests still pass**

Run: `cargo test --workspace`
Expected: all tests pass.

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/lib.rs crates/master/src/amqp.rs
git commit -m "Slice 2: AmqpClient thin wrapper around lapin"
```

---

### Task 7: Master CLI tests for `submit-test-job` parsing (TDD)

Write the new failing tests for the not-yet-existing subcommand. These tests do not touch the broker — they only verify the CLI dispatch.

**Files:**
- Modify: `crates/master/tests/cli.rs`

- [ ] **Step 1: Append the new test cases**

Add the following at the end of `crates/master/tests/cli.rs` (after the existing tests, before any closing comment):

```rust
#[test]
fn submit_test_job_without_worker_id_exits_two() {
    let out = Command::new(bin()).arg("submit-test-job").output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "expected exit 2 when worker-id missing, got {:?}",
        out.status
    );
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("worker-id") || stderr.contains("usage"),
        "stderr should mention worker-id or usage, got: {stderr:?}"
    );
}

#[test]
fn submit_test_job_with_extra_arg_exits_two() {
    let out = Command::new(bin())
        .args(["submit-test-job", "worker-01", "extra"])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "expected exit 2 when extra positional arg, got {:?}",
        out.status
    );
}

#[test]
fn help_mentions_submit_test_job() {
    let out = Command::new(bin()).arg("--help").output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.contains("submit-test-job"),
        "--help should list submit-test-job, got: {stdout:?}"
    );
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --package overmind --test cli submit_test_job_`
Expected: both `submit_test_job_*` tests FAIL — `submit-test-job` is currently treated as an unknown subcommand (existing dispatch exits 2 with `unknown subcommand` to stderr; the new arg-validation tests may pass accidentally because of that, so verify the precise failure mode).

Run: `cargo test --package overmind --test cli help_mentions_submit_test_job`
Expected: FAIL — help output does not mention `submit-test-job`.

- [ ] **Step 3: Commit the failing tests**

```bash
git add crates/master/tests/cli.rs
git commit -m "Slice 2: failing CLI tests for submit-test-job (TDD red)"
```

The next task makes them green.

---

### Task 8: Wire `submit-test-job` end-to-end

Replace `submit.rs`'s placeholder with the full master-side flow from spec §6, then dispatch it from `main.rs`. After this task, the Task 7 tests turn green and the happy path is wireable end-to-end (verified via the e2e script in Task 16).

**Files:**
- Modify: `crates/master/src/submit.rs`
- Modify: `crates/master/src/main.rs`

- [ ] **Step 1: Replace `submit.rs` with the full implementation**

Replace `crates/master/src/submit.rs` entirely with:

```rust
//! Master-side `submit-test-job` flow — spec §6.

use crate::amqp::{
    channel_has_unroutable_returns, declare_reply_queue, publish_job_mandatory, resolve_amqp_url,
    AmqpClient, AMQP_URL_ENV,
};
use crate::protocol::{Job, JobResult, JobStatus};
use anyhow::{Context, Result};
use chrono::{SecondsFormat, Utc};
use futures_util::StreamExt;
use lapin::message::Delivery;
use lapin::options::{BasicAckOptions, BasicConsumeOptions};
use lapin::types::FieldTable;
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

/// Default command run inside the busybox container when the operator
/// does not override `OVERMIND_TEST_CMD`.
pub const DEFAULT_CMD: &[&str] = &["echo", "hello"];
/// Hard-coded image for Slice 2. Configurable in Slice 3.
pub const DEFAULT_IMAGE: &str = "busybox:latest";
/// Wall-clock budget for the submit operation, matched to the AMQP
/// per-message expiration in `publish_job_mandatory`.
pub const SUBMIT_TIMEOUT: Duration = Duration::from_secs(30);
/// Test-only env that overrides the default cmd. Documented in spec §6
/// step 7 and §12. Not advertised in `--help`.
pub const TEST_CMD_ENV: &str = "OVERMIND_TEST_CMD";

/// Parse `OVERMIND_TEST_CMD` (a JSON array of strings) into an owned
/// `Vec<String>`. Returns `Ok(None)` when the env is unset or empty,
/// `Ok(Some(_))` when it parses cleanly, and `Err(_)` on malformed
/// input.
pub fn parse_cmd_env(raw: Option<&str>) -> Result<Option<Vec<String>>, String> {
    match raw {
        None => Ok(None),
        Some(s) if s.trim().is_empty() => Ok(None),
        Some(s) => {
            let v: Vec<String> = serde_json::from_str(s)
                .map_err(|e| format!("OVERMIND_TEST_CMD is not a JSON array of strings: {e}"))?;
            if v.is_empty() {
                return Err("OVERMIND_TEST_CMD must contain at least one argument".to_string());
            }
            Ok(Some(v))
        }
    }
}

/// Resolve the effective cmd: env override if present, otherwise the
/// hard-coded default.
pub fn effective_cmd(env_value: Option<&str>) -> Result<Vec<String>, String> {
    match parse_cmd_env(env_value)? {
        Some(v) => Ok(v),
        None => Ok(DEFAULT_CMD.iter().map(|s| (*s).to_string()).collect()),
    }
}

fn now_rfc3339() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Master-side flow. Returns the ExitCode that `main()` should
/// propagate.
pub async fn submit_test_job(worker_id: &str) -> ExitCode {
    match submit_test_job_inner(worker_id).await {
        Ok(code) => code,
        Err(e) => {
            tracing::error!("submit failed: {e:#}");
            ExitCode::from(1)
        }
    }
}

async fn submit_test_job_inner(worker_id: &str) -> Result<ExitCode> {
    let start = Instant::now();
    let job_id = Uuid::new_v4().to_string();
    let amqp_url = resolve_amqp_url(std::env::var(AMQP_URL_ENV).ok().as_deref());

    let cmd = effective_cmd(std::env::var(TEST_CMD_ENV).ok().as_deref())
        .map_err(|e| anyhow::anyhow!(e))?;

    let client = AmqpClient::connect(&amqp_url).await?;
    // `open_channel` enables publisher confirms — required for the
    // mandatory-returns detection we do after publishing.
    let channel = client.open_channel().await?;

    let reply_queue = declare_reply_queue(&channel, &job_id).await?;

    // Start consuming the reply queue *before* publishing so we cannot
    // miss a fast reply.
    let mut reply_consumer = channel
        .basic_consume(
            &reply_queue,
            &format!("submit-{job_id}"),
            BasicConsumeOptions::default(),
            FieldTable::default(),
        )
        .await
        .with_context(|| format!("consuming reply queue {reply_queue}"))?;

    let submitted_at = now_rfc3339();
    let deadline_at = Utc::now()
        .checked_add_signed(chrono::Duration::from_std(SUBMIT_TIMEOUT)?)
        .ok_or_else(|| anyhow::anyhow!("deadline overflow"))?
        .to_rfc3339_opts(SecondsFormat::Millis, true);

    let job = Job {
        job_id: job_id.clone(),
        worker_id: worker_id.to_string(),
        image: DEFAULT_IMAGE.to_string(),
        cmd,
        submitted_at,
        deadline_at,
        timeout_ms: SUBMIT_TIMEOUT.as_millis() as u64,
    };
    let payload = serde_json::to_vec(&job).context("serializing job payload")?;

    publish_job_mandatory(
        &channel,
        worker_id,
        &payload,
        &job_id,
        &reply_queue,
        SUBMIT_TIMEOUT.as_millis() as u64,
        now_unix_secs(),
    )
    .await?;
    tracing::info!("job {job_id} dispatched to {worker_id}");

    // Drain publisher confirms once. Because confirms were enabled on
    // the channel and this is the only publish in flight, a non-empty
    // returns list means the broker bounced the message as unroutable.
    if channel_has_unroutable_returns(&channel).await? {
        tracing::error!("job {job_id} unroutable: no queue for worker-{worker_id}");
        return Ok(ExitCode::from(1));
    }

    let deadline = Instant::now() + SUBMIT_TIMEOUT;
    let exit = loop {
        tokio::select! {
            biased;
            maybe_delivery = reply_consumer.next() => {
                let delivery = match maybe_delivery {
                    Some(Ok(d)) => d,
                    Some(Err(e)) => {
                        tracing::error!("reply consumer error: {e}");
                        break ExitCode::from(1);
                    }
                    None => {
                        tracing::error!("reply consumer stream ended unexpectedly");
                        break ExitCode::from(1);
                    }
                };
                match handle_reply(&delivery, &job_id, worker_id, start).await {
                    HandleReply::Done(code) => break code,
                    HandleReply::WrongCorrelation => {
                        // Ack and keep waiting until the deadline.
                        let _ = delivery
                            .ack(BasicAckOptions::default())
                            .await;
                        continue;
                    }
                }
            }
            _ = tokio::time::sleep_until(deadline.into()) => {
                tracing::error!(
                    "job {job_id} timed out after {}s waiting for worker-{worker_id}",
                    SUBMIT_TIMEOUT.as_secs()
                );
                break ExitCode::from(1);
            }
        }
    };

    drop(reply_consumer);
    drop(channel);
    drop(client);
    Ok(exit)
}

enum HandleReply {
    Done(ExitCode),
    WrongCorrelation,
}

async fn handle_reply(
    delivery: &Delivery,
    job_id: &str,
    worker_id: &str,
    start: Instant,
) -> HandleReply {
    let correlation_ok = delivery
        .properties
        .correlation_id()
        .as_ref()
        .map(|s| s.as_str() == job_id)
        .unwrap_or(false);
    if !correlation_ok {
        tracing::warn!(
            "ignoring reply with mismatched correlation-id (expected {job_id}, got {:?})",
            delivery.properties.correlation_id()
        );
        return HandleReply::WrongCorrelation;
    }
    let _ = delivery.ack(BasicAckOptions::default()).await;
    let elapsed_ms = start.elapsed().as_millis();
    let result: JobResult = match serde_json::from_slice(&delivery.data) {
        Ok(r) => r,
        Err(e) => {
            tracing::error!("job {job_id} got unparseable reply: {e}");
            return HandleReply::Done(ExitCode::from(1));
        }
    };
    match result.status {
        JobStatus::Success => match result.exit_code {
            Some(0) => {
                tracing::info!("job {job_id} done exit=0 in {elapsed_ms}ms");
                HandleReply::Done(ExitCode::from(0))
            }
            Some(n) => {
                tracing::info!("job {job_id} done exit={n} in {elapsed_ms}ms");
                HandleReply::Done(ExitCode::from(1))
            }
            None => {
                tracing::error!(
                    "job {job_id} success reply missing exit_code (worker {worker_id})"
                );
                HandleReply::Done(ExitCode::from(1))
            }
        },
        JobStatus::Failure => {
            tracing::error!(
                "job {job_id} failed: {} in {elapsed_ms}ms",
                result.error.unwrap_or_else(|| "<no error>".to_string())
            );
            HandleReply::Done(ExitCode::from(1))
        }
        JobStatus::Expired => {
            tracing::error!("job {job_id} expired before execution in {elapsed_ms}ms");
            HandleReply::Done(ExitCode::from(1))
        }
    }
}

```

- [ ] **Step 2: Wire `submit-test-job` into `main.rs`**

Open `crates/master/src/main.rs` and replace its contents with:

```rust
use std::env;
use std::io::{self, Write};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const VERSION: &str = env!("CARGO_PKG_VERSION");

static STOP: AtomicBool = AtomicBool::new(false);

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version") | Some("-V") => {
            println!("overmind {VERSION}");
            ExitCode::SUCCESS
        }
        Some("--help") | Some("-h") | None => {
            print_help();
            ExitCode::SUCCESS
        }
        Some("master") => run_master(),
        Some("submit-test-job") => run_submit_test_job(&args[1..]),
        Some(other) => {
            let _ = writeln!(io::stderr(), "overmind: unknown subcommand '{other}'");
            print_help();
            ExitCode::from(2)
        }
    }
}

fn print_help() {
    println!(
        "overmind {VERSION}\n\
         USAGE:\n\
         \x20   overmind master                          Run the master daemon (Slice 1 stub: idle until SIGTERM)\n\
         \x20   overmind submit-test-job <worker-id>     Publish a test job to the named worker and wait for the reply (Slice 2)\n\
         \x20   overmind --version                       Print version and exit\n\
         \x20   overmind --help                          Print this help"
    );
}

fn run_submit_test_job(args: &[String]) -> ExitCode {
    let worker_id = match args {
        [w] if !w.is_empty() && !w.starts_with('-') => w.clone(),
        _ => {
            let _ = writeln!(
                io::stderr(),
                "overmind submit-test-job: missing or extra worker-id\nusage: overmind submit-test-job <worker-id>"
            );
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
    rt.block_on(overmind::submit::submit_test_job(&worker_id))
}

fn init_tracing() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(io::stderr)
        .try_init();
}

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

extern "C" fn handle_signal(_sig: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

fn install_signal_handlers() {
    unsafe {
        libc::signal(libc::SIGTERM, handle_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGINT, handle_signal as *const () as libc::sighandler_t);
    }
}
```

- [ ] **Step 3: Run the Task 7 CLI tests**

Run: `cargo test --package overmind --test cli submit_test_job_`
Expected: both tests pass — exit code 2 and stderr mentions `worker-id`/`usage`.

Run: `cargo test --package overmind --test cli help_mentions_submit_test_job`
Expected: passes — help output now contains `submit-test-job`.

- [ ] **Step 4: Run the full workspace test suite**

Run: `cargo test --workspace`
Expected: all tests pass.

- [ ] **Step 5: Build the release binary to confirm the async stack links**

Run: `cargo build --release --workspace`
Expected: completes. `target/release/overmind` and `target/release/overmind-worker` exist.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/main.rs crates/master/src/submit.rs
git commit -m "Slice 2: submit-test-job end-to-end on the master side"
```

---

### Task 9: Worker crate dependencies

Wire the worker crate to the workspace's shared deps and add `bollard` (only used by the worker).

**Files:**
- Modify: `crates/worker/Cargo.toml`

- [ ] **Step 1: Replace the worker manifest**

Replace `crates/worker/Cargo.toml` contents with:

```toml
[package]
name = "overmind-worker"
version = "0.1.0"
edition = "2021"
publish = false

[[bin]]
name = "overmind-worker"
path = "src/main.rs"

[dependencies]
overmind = { path = "../master" }
anyhow.workspace = true
bollard.workspace = true
chrono.workspace = true
clap.workspace = true
futures-util.workspace = true
lapin.workspace = true
serde_json.workspace = true
tokio.workspace = true
tokio-executor-trait.workspace = true
tokio-reactor-trait.workspace = true
tracing.workspace = true
tracing-subscriber.workspace = true
```

- [ ] **Step 2: Verify the workspace still builds**

Run: `cargo build --workspace`
Expected: build completes — only the stub `main.rs` is compiled for the worker.

- [ ] **Step 3: Commit**

```bash
git add crates/worker/Cargo.toml Cargo.lock
git commit -m "Slice 2: worker crate deps (overmind path dep + async stack)"
```

---

### Task 10: Worker CLI parsing (TDD)

The worker accepts `--id <worker-id>` (required) and `--rabbitmq-url <url>` (optional, defaults to env then `amqp://localhost:5672`). Use clap derive. CLI parsing is testable without a broker.

**Files:**
- Create: `crates/worker/tests/cli.rs`
- Modify: `crates/worker/src/main.rs`

- [ ] **Step 1: Write the failing CLI tests**

Write `crates/worker/tests/cli.rs`:

```rust
use std::process::Command;

fn bin() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_BIN_EXE_overmind-worker"))
}

#[test]
fn no_args_exits_nonzero_and_mentions_id() {
    let out = Command::new(bin()).output().unwrap();
    assert!(
        !out.status.success(),
        "expected non-zero exit when --id missing, got {:?}",
        out.status
    );
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        combined.contains("--id"),
        "expected output to mention --id, got: {combined}"
    );
}

#[test]
fn help_flag_lists_id_and_rabbitmq_url() {
    let out = Command::new(bin()).arg("--help").output().unwrap();
    assert!(out.status.success(), "--help should exit 0");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("--id"), "--help should mention --id, got: {stdout}");
    assert!(
        stdout.contains("--rabbitmq-url"),
        "--help should mention --rabbitmq-url, got: {stdout}"
    );
}

#[test]
fn id_flag_without_value_exits_nonzero() {
    let out = Command::new(bin()).arg("--id").output().unwrap();
    assert!(
        !out.status.success(),
        "expected non-zero exit when --id has no value"
    );
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --package overmind-worker --test cli`
Expected: FAIL — the stub `main.rs` ignores flags and always exits 0 with a single println.

- [ ] **Step 3: Replace the stub `main.rs` with the clap-parsed CLI**

Replace `crates/worker/src/main.rs` with:

```rust
//! Overmind worker daemon — Slice 2 tracer bullet.
//!
//! Subsequent tasks add `runtime.rs` and `docker.rs`; this file holds
//! the CLI, tokio entry point, and signal-driven shutdown.

use clap::Parser;
use std::process::ExitCode;

mod docker;
mod runtime;

#[derive(Debug, Parser)]
#[command(
    name = "overmind-worker",
    version,
    about = "Overmind worker daemon (Slice 2)",
    disable_help_subcommand = true
)]
struct Cli {
    /// Stable worker id, e.g. `worker-01`. Determines the AMQP queue
    /// name the worker consumes from.
    #[arg(long, value_name = "ID")]
    id: String,

    /// Override the AMQP URL. Falls back to the `OVERMIND_RABBITMQ_URL`
    /// env var, then to `amqp://localhost:5672`.
    #[arg(long, value_name = "URL")]
    rabbitmq_url: Option<String>,
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(e) => {
            // clap writes its own usage/help to the right stream and
            // chooses the right exit code (0 for --help/--version, 2
            // for parse errors).
            e.print().ok();
            return ExitCode::from(match e.exit_code() {
                0 => 0,
                _ => 2,
            });
        }
    };

    init_tracing();

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            tracing::error!("tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };

    rt.block_on(async_main(cli))
}

async fn async_main(cli: Cli) -> ExitCode {
    let amqp_url = overmind::amqp::resolve_amqp_url(
        cli.rabbitmq_url
            .as_deref()
            .or_else(|| std::env::var(overmind::amqp::AMQP_URL_ENV).ok().as_deref().map(|_| ""))
            .or(None),
    );
    // The `or_else(...).map(...)` dance above is awkward because env
    // ownership outlives the call only when we keep the String around.
    // Resolve the env explicitly to keep things readable:
    let amqp_url = {
        if let Some(u) = cli.rabbitmq_url {
            u
        } else if let Ok(env_u) = std::env::var(overmind::amqp::AMQP_URL_ENV) {
            overmind::amqp::resolve_amqp_url(Some(&env_u))
        } else {
            overmind::amqp::DEFAULT_AMQP_URL.to_string()
        }
    };
    // Silence the unused-binding warning from the failed first attempt
    // (we keep the explicit block for readability and clarity).
    let _ = amqp_url.is_empty();

    match runtime::WorkerRuntime::run(&cli.id, &amqp_url).await {
        Ok(()) => ExitCode::from(0),
        Err(e) => {
            tracing::error!("worker exited with error: {e:#}");
            ExitCode::from(1)
        }
    }
}

fn init_tracing() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}
```

> Note: this file references `docker` and `runtime` modules that don't exist yet, so it won't compile until Tasks 11 and 12 add them. Task 13 wires everything together and verifies the CLI tests pass. To keep TDD honest, leave `main.rs` as-is here — the tests will fail to **build** rather than run, which is acceptable red-state.

- [ ] **Step 4: Verify the tests still don't pass (build red is fine for TDD red)**

Run: `cargo test --package overmind-worker --test cli`
Expected: build error referencing the missing `runtime` and `docker` modules.

- [ ] **Step 5: Commit**

```bash
git add crates/worker/src/main.rs crates/worker/tests/cli.rs
git commit -m "Slice 2: worker CLI scaffolding + failing tests (TDD red)"
```

---

### Task 11: `DockerSpawner` (bollard wrapper)

Create the Docker side of the worker. Caller passes an image and cmd; we pull if missing, create with `auto_remove=true`, start, wait, and return `(container_id, exit_code)`. No unit tests — every code path touches the Docker daemon.

**Files:**
- Create: `crates/worker/src/docker.rs`

- [ ] **Step 1: Write `docker.rs`**

Create `crates/worker/src/docker.rs`:

```rust
//! Thin bollard wrapper. Single responsibility: run a command in a
//! transient container and return the container id + exit code.

use anyhow::{Context, Result};
use bollard::container::{
    Config, CreateContainerOptions, StartContainerOptions, WaitContainerOptions,
};
use bollard::image::CreateImageOptions;
use bollard::models::HostConfig;
use bollard::Docker;
use futures_util::StreamExt;

pub struct DockerSpawner {
    client: Docker,
}

pub struct ContainerOutcome {
    pub container_id: String,
    pub exit_code: i64,
}

impl DockerSpawner {
    pub fn connect() -> Result<Self> {
        let client =
            Docker::connect_with_unix_defaults().context("connecting to /var/run/docker.sock")?;
        Ok(Self { client })
    }

    /// Ensure the image is present locally — pull only if missing.
    async fn ensure_image(&self, image: &str) -> Result<()> {
        if self.client.inspect_image(image).await.is_ok() {
            return Ok(());
        }
        tracing::info!("pulling image {image}");
        let opts = CreateImageOptions {
            from_image: image.to_string(),
            ..Default::default()
        };
        let mut stream = self.client.create_image(Some(opts), None, None);
        while let Some(chunk) = stream.next().await {
            let info = chunk.with_context(|| format!("pulling image {image}"))?;
            if let Some(status) = info.status {
                tracing::debug!("docker pull {image}: {status}");
            }
        }
        Ok(())
    }

    /// Run `cmd` in a fresh container created from `image`. Returns
    /// when the container has exited.
    pub async fn run(&self, image: &str, cmd: &[String]) -> Result<ContainerOutcome> {
        self.ensure_image(image).await?;

        let cmd_vec: Vec<String> = cmd.to_vec();
        let config = Config::<String> {
            image: Some(image.to_string()),
            cmd: Some(cmd_vec),
            host_config: Some(HostConfig {
                auto_remove: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        };

        let created = self
            .client
            .create_container::<String, String>(None::<CreateContainerOptions<String>>, config)
            .await
            .context("creating container")?;
        let container_id = created.id;

        // Start `wait_container` BEFORE `start_container` so we can't
        // miss a fast exit. bollard documents this pattern.
        let mut wait_stream = self.client.wait_container::<String>(
            &container_id,
            None::<WaitContainerOptions<String>>,
        );

        self.client
            .start_container::<String>(&container_id, None::<StartContainerOptions<String>>)
            .await
            .context("starting container")?;

        let wait_msg = wait_stream
            .next()
            .await
            .context("wait_container stream closed before producing a result")?
            .context("waiting for container exit")?;

        Ok(ContainerOutcome {
            container_id,
            exit_code: wait_msg.status_code,
        })
    }
}
```

- [ ] **Step 2: Verify the workspace builds (no tests yet)**

Run: `cargo build --workspace`
Expected: build still fails — `runtime` module is still missing. The error must reference `runtime`, not `docker`.

- [ ] **Step 3: Commit**

```bash
git add crates/worker/src/docker.rs
git commit -m "Slice 2: DockerSpawner — bollard wrapper for transient containers"
```

---

### Task 12: `WorkerRuntime` consume loop

The runtime owns the worker's main loop: declare the per-worker queue, consume with prefetch=1, parse each delivery, check the deadline, spawn the container, publish the reply, ack.

**Files:**
- Create: `crates/worker/src/runtime.rs`

- [ ] **Step 1: Write `runtime.rs`**

Create `crates/worker/src/runtime.rs`:

```rust
//! Worker main loop — spec §7.

use crate::docker::{ContainerOutcome, DockerSpawner};
use anyhow::{Context, Result};
use chrono::{DateTime, SecondsFormat, Utc};
use futures_util::StreamExt;
use lapin::message::Delivery;
use lapin::options::BasicAckOptions;
use overmind::amqp::{declare_worker_queue, publish_reply, AmqpClient};
use overmind::protocol::{Job, JobResult, JobStatus};
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::watch;

pub struct WorkerRuntime;

impl WorkerRuntime {
    pub async fn run(worker_id: &str, amqp_url: &str) -> Result<()> {
        tracing::info!("overmind-worker starting (id={worker_id}, amqp={amqp_url})");

        let client = AmqpClient::connect(amqp_url).await?;
        let channel = client.open_channel().await?;
        declare_worker_queue(&channel, worker_id).await?;

        // Set prefetch=1 and start consuming.
        channel
            .basic_qos(1, lapin::options::BasicQosOptions::default())
            .await
            .context("setting prefetch=1")?;

        let queue = overmind::amqp::worker_queue_name(worker_id);
        let mut consumer = channel
            .basic_consume(
                &queue,
                &format!("overmind-worker-{worker_id}"),
                lapin::options::BasicConsumeOptions::default(),
                lapin::types::FieldTable::default(),
            )
            .await
            .with_context(|| format!("consuming {queue}"))?;

        let spawner = DockerSpawner::connect()?;

        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        spawn_signal_listener(shutdown_tx)?;

        loop {
            tokio::select! {
                biased;
                changed = shutdown_rx.changed() => {
                    if changed.is_ok() && *shutdown_rx.borrow() {
                        tracing::info!("shutdown signal received, closing consumer");
                        break;
                    }
                }
                maybe_delivery = consumer.next() => {
                    match maybe_delivery {
                        Some(Ok(delivery)) => {
                            handle_delivery(&channel, &spawner, worker_id, delivery).await;
                        }
                        Some(Err(e)) => {
                            tracing::error!("consumer error: {e}");
                            break;
                        }
                        None => {
                            tracing::warn!("consumer stream ended");
                            break;
                        }
                    }
                }
            }
        }

        // Best-effort orderly teardown.
        drop(consumer);
        drop(channel);
        drop(client);
        Ok(())
    }
}

fn spawn_signal_listener(shutdown_tx: watch::Sender<bool>) -> Result<()> {
    let mut term = signal(SignalKind::terminate()).context("install SIGTERM handler")?;
    let mut int = signal(SignalKind::interrupt()).context("install SIGINT handler")?;
    tokio::spawn(async move {
        tokio::select! {
            _ = term.recv() => tracing::info!("received SIGTERM"),
            _ = int.recv() => tracing::info!("received SIGINT"),
        }
        let _ = shutdown_tx.send(true);
    });
    Ok(())
}

fn now_rfc3339() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

async fn handle_delivery(
    channel: &lapin::Channel,
    spawner: &DockerSpawner,
    worker_id: &str,
    delivery: Delivery,
) {
    let job: Job = match serde_json::from_slice(&delivery.data) {
        Ok(j) => j,
        Err(e) => {
            tracing::warn!("poison message dropped: {e}");
            let _ = delivery.ack(BasicAckOptions::default()).await;
            return;
        }
    };

    let reply_to = match delivery.properties.reply_to().as_ref() {
        Some(r) => r.as_str().to_string(),
        None => {
            tracing::warn!(
                "job {} has no reply_to; acking without publishing a result",
                job.job_id
            );
            let _ = delivery.ack(BasicAckOptions::default()).await;
            return;
        }
    };
    let correlation_id = delivery
        .properties
        .correlation_id()
        .as_ref()
        .map(|s| s.as_str().to_string())
        .unwrap_or_else(|| job.job_id.clone());

    if past_deadline(&job.deadline_at) {
        let result = JobResult {
            job_id: job.job_id.clone(),
            worker_id: worker_id.to_string(),
            status: JobStatus::Expired,
            exit_code: None,
            container_id: None,
            started_at: None,
            ended_at: Some(now_rfc3339()),
            error: Some("deadline exceeded before execution".to_string()),
        };
        publish_and_ack(channel, &reply_to, &correlation_id, &result, delivery).await;
        return;
    }

    let started_at = Some(now_rfc3339());
    let outcome: Result<ContainerOutcome> = spawner.run(&job.image, &job.cmd).await;
    let ended_at = Some(now_rfc3339());

    let result = match outcome {
        Ok(out) => {
            tracing::info!("spawned container {} for job {}", out.container_id, job.job_id);
            tracing::info!("container exited code={}", out.exit_code);
            JobResult {
                job_id: job.job_id.clone(),
                worker_id: worker_id.to_string(),
                status: JobStatus::Success,
                exit_code: Some(out.exit_code),
                container_id: Some(out.container_id),
                started_at,
                ended_at,
                error: None,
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
            }
        }
    };

    publish_and_ack(channel, &reply_to, &correlation_id, &result, delivery).await;
}

async fn publish_and_ack(
    channel: &lapin::Channel,
    reply_to: &str,
    correlation_id: &str,
    result: &JobResult,
    delivery: Delivery,
) {
    let payload = match serde_json::to_vec(result) {
        Ok(p) => p,
        Err(e) => {
            tracing::error!("serializing JobResult failed: {e}");
            let _ = delivery.ack(BasicAckOptions::default()).await;
            return;
        }
    };
    if let Err(e) = publish_reply(channel, reply_to, &payload, correlation_id).await {
        // Spec D8: log and ack; do not requeue.
        tracing::warn!(
            "publishing reply for job {} to {reply_to} failed: {e:#} — acking anyway",
            result.job_id
        );
    }
    let _ = delivery.ack(BasicAckOptions::default()).await;
}

fn past_deadline(deadline_at: &str) -> bool {
    match DateTime::parse_from_rfc3339(deadline_at) {
        Ok(dt) => Utc::now() > dt.with_timezone(&Utc),
        Err(e) => {
            tracing::warn!("unparseable deadline_at {deadline_at:?}: {e}; treating as not expired");
            false
        }
    }
}
```

- [ ] **Step 2: Verify the workspace builds**

Run: `cargo build --workspace`
Expected: build completes.

- [ ] **Step 3: Run the full test suite**

Run: `cargo test --workspace`
Expected: master tests (including the previously-failing worker CLI tests) all pass.

- [ ] **Step 4: Verify the worker CLI tests turn green**

Run: `cargo test --package overmind-worker --test cli`
Expected: all three tests pass.

- [ ] **Step 5: Commit**

```bash
git add crates/worker/src/runtime.rs
git commit -m "Slice 2: WorkerRuntime — consume loop with deadline check and reply publish"
```

---

### Task 13: Cleanup the worker `main.rs`

Task 10's `main.rs` had a leftover dead-code block from a first attempt at env resolution. Tidy it up now that the supporting modules exist.

**Files:**
- Modify: `crates/worker/src/main.rs`

- [ ] **Step 1: Replace `async_main` and the surrounding code**

Replace `crates/worker/src/main.rs` entirely with the cleaner version:

```rust
//! Overmind worker daemon — Slice 2 tracer bullet.

use clap::Parser;
use std::process::ExitCode;

mod docker;
mod runtime;

#[derive(Debug, Parser)]
#[command(
    name = "overmind-worker",
    version,
    about = "Overmind worker daemon (Slice 2)",
    disable_help_subcommand = true
)]
struct Cli {
    /// Stable worker id, e.g. `worker-01`. Determines the AMQP queue
    /// name the worker consumes from.
    #[arg(long, value_name = "ID")]
    id: String,

    /// Override the AMQP URL. Falls back to the `OVERMIND_RABBITMQ_URL`
    /// env var, then to `amqp://localhost:5672`.
    #[arg(long, value_name = "URL")]
    rabbitmq_url: Option<String>,
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(e) => {
            e.print().ok();
            return ExitCode::from(if e.use_stderr() { 2 } else { 0 });
        }
    };

    init_tracing();

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            tracing::error!("tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };

    rt.block_on(async_main(cli))
}

async fn async_main(cli: Cli) -> ExitCode {
    let amqp_url = if let Some(u) = cli.rabbitmq_url {
        u
    } else if let Ok(env_u) = std::env::var(overmind::amqp::AMQP_URL_ENV) {
        overmind::amqp::resolve_amqp_url(Some(&env_u))
    } else {
        overmind::amqp::DEFAULT_AMQP_URL.to_string()
    };

    match runtime::WorkerRuntime::run(&cli.id, &amqp_url).await {
        Ok(()) => ExitCode::from(0),
        Err(e) => {
            tracing::error!("worker exited with error: {e:#}");
            ExitCode::from(1)
        }
    }
}

fn init_tracing() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}
```

- [ ] **Step 2: Run the workspace tests**

Run: `cargo test --workspace`
Expected: all tests pass.

- [ ] **Step 3: Build release binaries**

Run: `cargo build --release --workspace`
Expected: builds. Binaries in `target/release/`.

- [ ] **Step 4: Commit**

```bash
git add crates/worker/src/main.rs
git commit -m "Slice 2: tidy worker main.rs after runtime + docker landed"
```

---

### Task 14: `install.sh` step 06.5 — docker group

Add an idempotent step that puts the `overmind` system user into the `docker` group so the worker daemon can talk to `/var/run/docker.sock` without sudo.

**Files:**
- Modify: `scripts/install.sh`

- [ ] **Step 1: Add the guard and step function**

Open `scripts/install.sh` and find the `step_06_systemd_deps` block. Immediately after `step_06_systemd_deps` finishes (just before `is_done_07`), insert:

```bash
# ----- step 06.5: docker group (Slice 2 prerequisite) -----
is_done_06_5() {
  id -nG overmind 2>/dev/null | tr ' ' '\n' | grep -qx docker
}
step_06_5_docker_group() {
  log_info "step 06.5: adding overmind to docker group"
  usermod -aG docker overmind
}
```

Use the exact same indentation and helper conventions as the other step blocks.

- [ ] **Step 2: Wire the new step into `main()`**

Find the line `step 06 "systemd-deps" step_06_systemd_deps is_done_06` in `main()`. Immediately after it, insert:

```bash
  step 06.5 "docker-group" step_06_5_docker_group is_done_06_5
```

- [ ] **Step 3: Run shellcheck to catch any syntax issues**

Run: `shellcheck scripts/install.sh scripts/lib/*.sh scripts/test/*.sh tests/test_cidr.sh`
Expected: clean. If shellcheck flags the new functions, fix the issues following Slice 1's style.

- [ ] **Step 4: Commit**

```bash
git add scripts/install.sh
git commit -m "Slice 2: install.sh step 06.5 — overmind in docker group"
```

---

### Task 15: `smoke.sh` assertion for docker group membership

`scripts/test/smoke.sh` codifies Slice 1's AC checklist. Add the Slice 2 prerequisite so the operator-driven smoke test catches a regression on a real install.

**Files:**
- Modify: `scripts/test/smoke.sh`

- [ ] **Step 1: Add the assertion**

Open `scripts/test/smoke.sh` and find the `# --- overmind user ...` block. Add this check right after the `/home/overmind owned` check:

```bash
check "overmind in docker group"      'id -nG overmind | tr " " "\n" | grep -qx docker'
```

- [ ] **Step 2: Run shellcheck**

Run: `shellcheck scripts/test/smoke.sh`
Expected: clean.

- [ ] **Step 3: Commit**

```bash
git add scripts/test/smoke.sh
git commit -m "Slice 2: smoke.sh asserts overmind in docker group"
```

---

### Task 16: `e2e_tracer.sh` — opt-in end-to-end gate

A bash script that exercises the full Slice 2 happy path plus the two failure cases on a real installed host. Skipped unless the operator sets `OVERMIND_E2E=1`; once opted in, missing prerequisites are loud preflight failures, never silent skips.

**Files:**
- Create: `scripts/test/e2e_tracer.sh`

- [ ] **Step 1: Write the script**

Create `scripts/test/e2e_tracer.sh`:

```bash
#!/usr/bin/env bash
# scripts/test/e2e_tracer.sh — opt-in Slice 2 end-to-end smoke.
#
# Skipped silently unless OVERMIND_E2E=1. Once opted in, missing
# prerequisites are loud preflight failures, never silent skips.
#
# See docs/superpowers/specs/2026-05-13-phase-1-slice-2-tracer-bullet.md §10.2.
set -Eeuo pipefail
shopt -s inherit_errexit
IFS=$'\n\t'

# ===== Globals =====
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
SUITE_RAND="$(date +%s)-$$"
WORK_DIR="$(mktemp -d -t overmind-e2e.XXXXXX)"
WORKER_PIDS=()
WORKER_QUEUES=()
trap cleanup EXIT

log() { printf '[e2e] %s\n' "$*" >&2; }
fail() { printf '[e2e] FAIL %s\n' "$*" >&2; exit 1; }
ok()   { printf '[e2e] OK   %s\n' "$*" >&2; }

cleanup() {
  local pid
  for pid in "${WORKER_PIDS[@]:-}"; do
    if [[ -n "${pid:-}" ]] && kill -0 "$pid" 2>/dev/null; then
      kill -KILL "$pid" 2>/dev/null || true
    fi
  done
  local q
  for q in "${WORKER_QUEUES[@]:-}"; do
    if command -v rabbitmqctl >/dev/null 2>&1; then
      rabbitmqctl delete_queue "$q" >/dev/null 2>&1 || true
    fi
  done
  rm -rf "$WORK_DIR"
}

# ===== Opt-in gate =====
if [[ "${OVERMIND_E2E:-}" != "1" ]]; then
  log "skipped — set OVERMIND_E2E=1 to run"
  exit 0
fi

# ===== Preflight =====
log "preflight: checking prerequisites"
overmind_bin="$(command -v overmind || true)"
worker_bin="$(command -v overmind-worker || true)"
[[ -x "$overmind_bin" ]] || fail "preflight: 'overmind' binary not on PATH"
[[ -x "$worker_bin"   ]] || fail "preflight: 'overmind-worker' binary not on PATH"
systemctl is-active --quiet rabbitmq-server || fail "preflight: rabbitmq-server is not active"
systemctl is-active --quiet docker          || fail "preflight: docker is not active"
docker info >/dev/null 2>&1                 || fail "preflight: 'docker info' failed (group/socket?)"
rabbitmqctl status >/dev/null 2>&1          || fail "preflight: rabbitmqctl status failed"
ok "preflight passed"

# ===== Helpers =====
start_worker() {
  local id=$1 log_file=$2
  shift 2
  "$worker_bin" --id "$id" "$@" >"$log_file" 2>&1 &
  local pid=$!
  WORKER_PIDS+=("$pid")
  WORKER_QUEUES+=("test.jobs.${id}")
  printf '%s' "$pid"
}

wait_for_log_line() {
  local log_file=$1 pattern=$2 deadline_s=$3
  local end=$((SECONDS + deadline_s))
  while (( SECONDS < end )); do
    if grep -Eq "$pattern" "$log_file" 2>/dev/null; then
      return 0
    fi
    sleep 0.2
  done
  return 1
}

run_submit() {
  local worker_id=$1 stdout_file=$2 stderr_file=$3
  shift 3
  "$overmind_bin" submit-test-job "$worker_id" "$@" >"$stdout_file" 2>"$stderr_file"
}

# ===== Case 1: happy path =====
log "case 1: happy path"
case1_id="worker-e2e-happy-$SUITE_RAND"
case1_worker_log="$WORK_DIR/case1-worker.log"
case1_master_stderr="$WORK_DIR/case1-master.stderr"
case1_master_stdout="$WORK_DIR/case1-master.stdout"
case1_pid=$(start_worker "$case1_id" "$case1_worker_log")

# Wait until the worker has declared its queue (consumer is registered).
end=$((SECONDS + 10))
while (( SECONDS < end )); do
  if rabbitmqctl list_consumers 2>/dev/null | awk '{print $1}' | grep -qx "test.jobs.${case1_id}"; then
    break
  fi
  sleep 0.2
done
rabbitmqctl list_consumers 2>/dev/null | awk '{print $1}' | grep -qx "test.jobs.${case1_id}" \
  || fail "case 1: worker did not register as consumer within 10 s"

set +e
run_submit "$case1_id" "$case1_master_stdout" "$case1_master_stderr"
case1_exit=$?
set -e

[[ "$case1_exit" -eq 0 ]] || fail "case 1: submit exit=${case1_exit} (expected 0). stderr:
$(cat "$case1_master_stderr")"

grep -Eq "job [0-9a-f-]+ dispatched to ${case1_id}" "$case1_master_stderr" \
  || fail "case 1: master log missing dispatch line. stderr:
$(cat "$case1_master_stderr")"
grep -Eq "job [0-9a-f-]+ done exit=0 in [0-9]+ms" "$case1_master_stderr" \
  || fail "case 1: master log missing done line. stderr:
$(cat "$case1_master_stderr")"
grep -Eq "spawned container [0-9a-f]+ for job [0-9a-f-]+" "$case1_worker_log" \
  || fail "case 1: worker log missing spawn line."
grep -Eq "container exited code=0" "$case1_worker_log" \
  || fail "case 1: worker log missing exit line."

kill "$case1_pid" 2>/dev/null || true
wait "$case1_pid" 2>/dev/null || true
ok "case 1 passed"

# ===== Case 2: unroutable (no worker for ghost id) =====
log "case 2: unroutable"
case2_id="worker-e2e-ghost-$SUITE_RAND"
case2_stderr="$WORK_DIR/case2-master.stderr"
case2_stdout="$WORK_DIR/case2-master.stdout"
case2_start=$SECONDS
set +e
run_submit "$case2_id" "$case2_stdout" "$case2_stderr"
case2_exit=$?
set -e
case2_dur=$((SECONDS - case2_start))

[[ "$case2_exit" -ne 0 ]] || fail "case 2: expected non-zero exit, got 0"
(( case2_dur <= 5 )) || fail "case 2: took ${case2_dur}s (expected ≤ 5 s — mandatory return is immediate)"
grep -Eq "unroutable" "$case2_stderr" || fail "case 2: master stderr missing 'unroutable'. got:
$(cat "$case2_stderr")"
ok "case 2 passed (${case2_dur}s, exit=${case2_exit})"

# ===== Case 3: worker killed mid-job (deterministic via OVERMIND_TEST_CMD) =====
log "case 3: worker killed mid-job"
case3_id="worker-e2e-kill-$SUITE_RAND"
case3_worker_log="$WORK_DIR/case3-worker.log"
case3_master_stderr="$WORK_DIR/case3-master.stderr"
case3_master_stdout="$WORK_DIR/case3-master.stdout"
case3_pid=$(start_worker "$case3_id" "$case3_worker_log")

end=$((SECONDS + 10))
while (( SECONDS < end )); do
  if rabbitmqctl list_consumers 2>/dev/null | awk '{print $1}' | grep -qx "test.jobs.${case3_id}"; then
    break
  fi
  sleep 0.2
done
rabbitmqctl list_consumers 2>/dev/null | awk '{print $1}' | grep -qx "test.jobs.${case3_id}" \
  || fail "case 3: worker did not register as consumer within 10 s"

case3_start=$SECONDS
set +e
OVERMIND_TEST_CMD='["sleep","10"]' run_submit "$case3_id" "$case3_master_stdout" "$case3_master_stderr" &
case3_master_pid=$!
set -e

# Poll the worker log for the spawn line, then kill the worker.
if wait_for_log_line "$case3_worker_log" 'spawned container [0-9a-f]+ for job ' 8; then
  kill -KILL "$case3_pid" 2>/dev/null || true
  ok "case 3: killed worker $case3_pid after spawn log appeared"
else
  fail "case 3: worker never logged a spawn line — check $case3_worker_log"
fi

set +e
wait "$case3_master_pid"
case3_exit=$?
set -e
case3_dur=$((SECONDS - case3_start))

[[ "$case3_exit" -ne 0 ]] || fail "case 3: expected non-zero exit, got 0"
(( case3_dur >= 25 && case3_dur <= 40 )) \
  || fail "case 3: total duration ${case3_dur}s out of range [25, 40] s"
grep -Eq "timed out" "$case3_master_stderr" || fail "case 3: master stderr missing 'timed out'. got:
$(cat "$case3_master_stderr")"
ok "case 3 passed (${case3_dur}s, exit=${case3_exit})"

log "all cases passed"
exit 0
```

- [ ] **Step 2: Make the script executable**

Run: `chmod +x scripts/test/e2e_tracer.sh`

- [ ] **Step 3: Run shellcheck**

Run: `shellcheck scripts/test/e2e_tracer.sh`
Expected: clean (or only style warnings that don't block CI).

- [ ] **Step 4: Smoke-run the opt-out path**

Run: `bash scripts/test/e2e_tracer.sh`
Expected: exits 0 with `[e2e] skipped — set OVERMIND_E2E=1 to run`.

- [ ] **Step 5: Commit**

```bash
git add scripts/test/e2e_tracer.sh
git commit -m "Slice 2: scripts/test/e2e_tracer.sh — opt-in E2E with preflight"
```

---

### Task 17: CI — run `cargo build` and `cargo test` against the workspace

The existing CI passes `cargo build --release --locked` and `cargo test --locked` without `--workspace`. With the worker crate added, both need to cover both members. Also add shellcheck for the new e2e script.

**Files:**
- Modify: `.github/workflows/ci.yml`

- [ ] **Step 1: Update the workflow**

Open `.github/workflows/ci.yml` and replace the workflow with:

```yaml
name: ci
on:
  push:
    branches: [main]
  pull_request:

jobs:
  lint-and-test:
    name: lint + cargo + cidr
    runs-on: ubuntu-22.04
    steps:
      - uses: actions/checkout@v4

      - name: shellcheck
        run: shellcheck scripts/install.sh scripts/lib/*.sh scripts/test/*.sh tests/test_cidr.sh

      - name: rust toolchain (stable)
        uses: dtolnay/rust-toolchain@stable

      - name: cargo build --workspace
        run: cargo build --release --locked --workspace

      - name: cargo test --workspace
        run: cargo test --locked --workspace

      - name: cidr table tests
        run: bash tests/test_cidr.sh
```

- [ ] **Step 2: Verify the shellcheck step picks up the new e2e script**

Run: `shellcheck scripts/install.sh scripts/lib/*.sh scripts/test/*.sh tests/test_cidr.sh`
Expected: clean (the e2e script is matched by `scripts/test/*.sh`).

- [ ] **Step 3: Verify the build/test locally end-to-end**

Run: `cargo build --release --locked --workspace && cargo test --locked --workspace`
Expected: both succeed.

- [ ] **Step 4: Commit**

```bash
git add .github/workflows/ci.yml
git commit -m "Slice 2: CI runs cargo --workspace"
```

---

## Acceptance criteria checklist

These mirror the AC in issue #2 (after the 2026-05-13 amendment for AC #5). Verifying each is the responsibility of the operator running the e2e gate on a real host; CI covers AC #1 directly.

- [ ] **AC #1** — `cargo build --workspace` and `cargo test --workspace` succeed (CI: Task 17).
- [ ] **AC #2** — happy-path round trip exits 0 within 30 s (e2e Task 16, case 1).
- [ ] **AC #3** — master logs include `job <id> dispatched to ...` and `job <id> done exit=0 in <ms>ms` (e2e Task 16, case 1).
- [ ] **AC #4** — worker logs include `spawned container <id> for job <id>` and `container exited code=0` (e2e Task 16, case 1).
- [ ] **AC #5** (amended) — submitting to a non-existent worker fails fast (≤2 s) with exit 1, no crash (e2e Task 16, case 2).
- [ ] **AC #6** — worker killed mid-job → master times out cleanly with a clear error (e2e Task 16, case 3).

Final operator command after all tasks land, on an installed master host:

```bash
sudo ./scripts/install.sh
sudo -u overmind sg docker -c '/usr/local/bin/overmind-worker --id worker-01' &
OVERMIND_E2E=1 ./scripts/test/e2e_tracer.sh
```
