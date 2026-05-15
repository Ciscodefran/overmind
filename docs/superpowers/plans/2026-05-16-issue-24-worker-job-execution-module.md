# Issue 24 — Worker Job Execution Module Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Introduce a `crates/worker/src/execution.rs` module that owns the end-to-end **Worker Job Execution** decision tree (deadline handling, plain tracer runs, NFS assertion runs, Docker outcome mapping, lane-state cleanup) behind a small interface, so the **Worker AMQP Consume Loop** delegates execution instead of owning the tree inline — behavior-preserving.

**Architecture:** New `execution` module exposes `JobExecutor::execute(job, &sink) -> ExecutionOutput`, where `ExecutionOutput` carries one `JobResult` plus the recorded **Lane Transitions**. Lane Transitions are *emitted during* execution through a `LaneSink` (so heartbeats stay timely) and simultaneously *recorded* for verification, per `CONTEXT.md`. The existing execution helpers (`preflight_nfs`, `watchdog`, `cleanup_abandoned_container`, `DockerKill`, the NFS constants, `past_deadline`) and their unit tests relocate from `runtime.rs` into `execution.rs` unchanged. `runtime.rs` keeps `WorkerRuntime`, signal handling, AMQP envelope handling (`handle_delivery`), and `publish_and_ack`. This slice does **not** restructure NFS internals (Issue #27) or introduce an AMQP seam (Issue #28) — the decision-tree body moves verbatim.

**Tech Stack:** Rust 2021, tokio (multi-thread runtime on the worker), lapin (AMQP), bollard (Docker, worker only), serde_json, anyhow, chrono, async-trait. No new workspace dependencies.

**Issue:** [#24 — Architecture: Introduce Worker Job Execution module](https://github.com/Ciscodefran/overmind/issues/24)

**Domain language:** [`CONTEXT.md`](../../../CONTEXT.md) — "Worker AMQP Consume Loop", "Worker Job Execution", "Worker Execution Module", "Job Result", "Lane Transition", "Worker Job Execution Output".

---

## File map

**Create:**
- `crates/worker/src/execution.rs` — the **Worker Execution Module**: `LaneSink` trait, `WatchLaneSink`, `EmitLog`, `ExecutionOutput`, `JobExecutor`, `expired_result`, plus the relocated `past_deadline`, NFS constants, `DockerKill`, `cleanup_abandoned_container`, `preflight_nfs`, `watchdog`, and the relocated `watchdog_tests` + `preflight_tests` modules and new seam unit tests.

**Modify:**
- `crates/worker/src/main.rs:8` — add `mod execution;`.
- `crates/worker/src/runtime.rs` — remove the relocated helpers/constants/tests; slim `handle_delivery` to envelope-handling + delegation; prune imports.
- `crates/worker/src/docker.rs:390` — change `impl crate::runtime::DockerKill for DockerSpawner` to `impl crate::execution::DockerKill for DockerSpawner`.

**Behavior-preservation net (must stay green, unchanged):**
- `crates/worker/tests/cli.rs`, `crates/worker/tests/heartbeat_publisher.rs` (black-box).
- `scripts/test/e2e_tracer.sh`, `scripts/test/slice5_e2e.sh`, `scripts/test/slice8_e2e.sh` (opt-in, `OVERMIND_E2E=1`).

---

## Setup

- [ ] **Create the working branch**

```bash
cd /home/cisco/overmind
git checkout main && git pull --ff-only
git checkout -b issue-24/worker-job-execution
```

- [ ] **Confirm a clean baseline**

Run: `cargo test --workspace 2>&1 | tail -20`
Expected: all tests PASS (this is the regression baseline this slice must preserve).

---

## Task 1: Module skeleton, seam types, and pure deadline mapping

Introduce the module and the parts that are unit-testable without Docker: the `LaneSink`/`EmitLog`/`ExecutionOutput` plumbing and the pure `expired_result` mapping. `past_deadline` relocates here because `expired_result` and (later) `execute` both need it; `runtime.rs` reaches it via `crate::execution::past_deadline` until Task 3 removes that call site.

**Files:**
- Create: `crates/worker/src/execution.rs`
- Modify: `crates/worker/src/main.rs:8`
- Modify: `crates/worker/src/runtime.rs` (remove `past_deadline`; repoint its one caller)

- [ ] **Step 1: Declare the module**

In `crates/worker/src/main.rs`, the module list is currently:

```rust
mod docker;
mod heartbeat;
mod runtime;
```

Change it to (keep alphabetical-ish ordering used by the file; `execution` before `heartbeat`):

```rust
mod docker;
mod execution;
mod heartbeat;
mod runtime;
```

- [ ] **Step 2: Create `execution.rs` with the seam types and `expired_result`**

Create `crates/worker/src/execution.rs` with exactly this content:

```rust
//! Worker Job Execution — Issue #24.
//!
//! The **Worker Execution Module** owns the end-to-end behavior of
//! executing one valid **Worker Job** and producing one **Worker Job
//! Execution Output** (`ExecutionOutput`): a single `JobResult` plus the
//! **Lane Transitions** observed while producing it. The **Worker AMQP
//! Consume Loop** (`runtime::handle_delivery`) validates the AMQP
//! envelope and delegates here; it does not own the execution decision
//! tree.
//!
//! Lane Transitions are *emitted during* execution through a `LaneSink`
//! (so heartbeats show the worker as Working while the job is still
//! running) and *recorded* into `ExecutionOutput` for verification. See
//! `CONTEXT.md`.

use crate::docker::DockerSpawner;
use anyhow::Result;
use chrono::{DateTime, Utc};
use overmind::protocol::{Job, JobResult, JobStatus, LaneState, LaneStatus};
use std::time::Duration;

/// Sink for **Lane Transitions** emitted during **Worker Job
/// Execution**. Production backs this with the heartbeat lane
/// `watch::Sender`; tests use a recording sink.
pub trait LaneSink {
    fn emit(&self, lanes: Vec<LaneState>);
}

/// Production `LaneSink`: forwards each transition to the heartbeat lane
/// watch channel. Best-effort — a closed channel means the heartbeat
/// task already exited (matches the prior inline `let _ = lanes_tx.send`
/// behavior).
pub struct WatchLaneSink<'a>(pub &'a tokio::sync::watch::Sender<Vec<LaneState>>);

impl LaneSink for WatchLaneSink<'_> {
    fn emit(&self, lanes: Vec<LaneState>) {
        let _ = self.0.send(lanes);
    }
}

/// One **Job Result** plus every **Lane Transition** emitted while
/// producing it, in emission order. An expired Worker Job yields an
/// empty `lane_transitions` (no Working transition; see `CONTEXT.md`).
pub struct ExecutionOutput {
    pub result: JobResult,
    pub lane_transitions: Vec<Vec<LaneState>>,
}

/// Tees Lane Transitions to the live sink while recording them so the
/// `ExecutionOutput` can carry the sequence for verification. Keeps the
/// emit-and-record contract in one place (DRY).
struct EmitLog<'s, S: LaneSink> {
    sink: &'s S,
    recorded: Vec<Vec<LaneState>>,
}

impl<'s, S: LaneSink> EmitLog<'s, S> {
    fn new(sink: &'s S) -> Self {
        Self {
            sink,
            recorded: Vec::new(),
        }
    }

    /// Emit a transition live (timely heartbeats) and record it.
    fn emit(&mut self, lanes: Vec<LaneState>) {
        self.sink.emit(lanes.clone());
        self.recorded.push(lanes);
    }

    fn into_recorded(self) -> Vec<Vec<LaneState>> {
        self.recorded
    }
}

/// The Idle lane snapshot Phase 1 publishes when no job is running.
fn idle_lane() -> Vec<LaneState> {
    vec![LaneState {
        id: 0,
        state: LaneStatus::Idle,
        job_id: None,
    }]
}

/// The Working lane snapshot Phase 1 publishes for an in-flight job.
fn working_lane(job_id: &str) -> Vec<LaneState> {
    vec![LaneState {
        id: 0,
        state: LaneStatus::Working,
        job_id: Some(job_id.to_string()),
    }]
}

/// True when `deadline_at` (RFC3339) is in the past. An unparseable
/// deadline is treated as not expired (logged), matching prior behavior.
fn past_deadline(deadline_at: &str) -> bool {
    match DateTime::parse_from_rfc3339(deadline_at) {
        Ok(dt) => Utc::now() > dt.with_timezone(&Utc),
        Err(e) => {
            tracing::warn!("unparseable deadline_at {deadline_at:?}: {e}; treating as not expired");
            false
        }
    }
}

/// Pure deadline mapping. Returns the `Expired` **Job Result** when the
/// Worker Job's deadline passed before execution, else `None`. No Docker,
/// no **Lane Transition** — an expired Worker Job produces a Job Result
/// without a Working Lane Transition (`CONTEXT.md`).
pub fn expired_result(job: &Job, worker_id: &str) -> Option<JobResult> {
    if !past_deadline(&job.deadline_at) {
        return None;
    }
    Some(JobResult {
        job_id: job.job_id.clone(),
        worker_id: worker_id.to_string(),
        status: JobStatus::Expired,
        exit_code: None,
        container_id: None,
        started_at: None,
        ended_at: Some(overmind::protocol::now_rfc3339()),
        error: Some("deadline exceeded before execution".to_string()),
        tracer_stdout: None,
        image_pulled: None,
    })
}

/// **Worker Job Execution**: executes one valid **Worker Job** and
/// returns its **Worker Job Execution Output**. Implemented in Task 3.
pub struct JobExecutor<'a> {
    pub spawner: &'a DockerSpawner,
    pub worker_id: &'a str,
}

impl<'a> JobExecutor<'a> {
    pub fn new(spawner: &'a DockerSpawner, worker_id: &'a str) -> Self {
        Self { spawner, worker_id }
    }
}

#[cfg(test)]
mod seam_tests {
    use super::*;
    use std::sync::Mutex;

    /// Recording sink: captures every emitted transition for assertions.
    struct RecordingSink(Mutex<Vec<Vec<LaneState>>>);
    impl RecordingSink {
        fn new() -> Self {
            Self(Mutex::new(Vec::new()))
        }
        fn seen(&self) -> Vec<Vec<LaneState>> {
            self.0.lock().unwrap().clone()
        }
    }
    impl LaneSink for RecordingSink {
        fn emit(&self, lanes: Vec<LaneState>) {
            self.0.lock().unwrap().push(lanes);
        }
    }

    fn job_with_deadline(deadline_at: &str) -> Job {
        Job {
            job_id: "job-1".to_string(),
            worker_id: "w1".to_string(),
            image: "busybox:latest".to_string(),
            cmd: vec!["true".to_string()],
            submitted_at: "2026-05-16T00:00:00.000Z".to_string(),
            deadline_at: deadline_at.to_string(),
            timeout_ms: 30_000,
            assert_nfs: false,
        }
    }

    #[test]
    fn expired_result_maps_past_deadline_job() {
        let job = job_with_deadline("2000-01-01T00:00:00.000Z");
        let r = expired_result(&job, "w1").expect("past-deadline job is Expired");
        assert_eq!(r.status, JobStatus::Expired);
        assert_eq!(r.job_id, "job-1");
        assert_eq!(r.worker_id, "w1");
        assert_eq!(r.exit_code, None);
        assert_eq!(r.container_id, None);
        assert_eq!(r.started_at, None);
        assert!(r.ended_at.is_some(), "Expired still records ended_at");
        assert_eq!(
            r.error.as_deref(),
            Some("deadline exceeded before execution")
        );
        assert_eq!(r.tracer_stdout, None);
        assert_eq!(r.image_pulled, None);
    }

    #[test]
    fn expired_result_none_for_future_deadline() {
        let job = job_with_deadline("2999-01-01T00:00:00.000Z");
        assert!(expired_result(&job, "w1").is_none());
    }

    #[test]
    fn expired_result_none_for_unparseable_deadline() {
        let job = job_with_deadline("not-a-timestamp");
        assert!(
            expired_result(&job, "w1").is_none(),
            "unparseable deadline is treated as not-expired"
        );
    }

    #[test]
    fn watch_lane_sink_forwards_to_channel() {
        let (tx, rx) = tokio::sync::watch::channel::<Vec<LaneState>>(idle_lane());
        let sink = WatchLaneSink(&tx);
        sink.emit(working_lane("job-1"));
        let got = rx.borrow().clone();
        assert_eq!(got, working_lane("job-1"));
    }

    #[test]
    fn watch_lane_sink_emit_after_receiver_dropped_is_noop() {
        let (tx, rx) = tokio::sync::watch::channel::<Vec<LaneState>>(idle_lane());
        drop(rx);
        let sink = WatchLaneSink(&tx);
        // Must not panic — best-effort, mirrors prior `let _ = send`.
        sink.emit(working_lane("job-1"));
    }

    #[test]
    fn emit_log_tees_and_records_in_order() {
        let sink = RecordingSink::new();
        let mut log = EmitLog::new(&sink);
        log.emit(working_lane("job-1"));
        log.emit(idle_lane());
        let recorded = log.into_recorded();
        assert_eq!(recorded, vec![working_lane("job-1"), idle_lane()]);
        assert_eq!(
            sink.seen(),
            vec![working_lane("job-1"), idle_lane()],
            "every recorded transition was also emitted live, in order"
        );
    }
}
```

- [ ] **Step 3: Repoint the one `runtime.rs` caller of `past_deadline`**

`crates/worker/src/runtime.rs` defines a private `past_deadline` (around line 568) and calls it once in `handle_delivery` (around line 289: `if past_deadline(&job.deadline_at) {`).

Delete the `fn past_deadline(...)` definition from `runtime.rs` (the whole function, around lines 568–576) and change its one call site in `handle_delivery` from:

```rust
    if past_deadline(&job.deadline_at) {
```

to:

```rust
    if crate::execution::past_deadline(&job.deadline_at) {
```

Then add `pub(crate)` to the `execution.rs` `past_deadline` so the consume loop can still reach it for this interim step. Change in `execution.rs`:

```rust
fn past_deadline(deadline_at: &str) -> bool {
```

to:

```rust
pub(crate) fn past_deadline(deadline_at: &str) -> bool {
```

(Task 3 removes this call site again; it stays `pub(crate)` afterward because `expired_result` lives in the same module and `pub(crate)` is harmless.)

- [ ] **Step 4: Run the new tests to verify they pass**

Run: `cargo test -p overmind-worker --bin overmind-worker execution::seam_tests 2>&1 | tail -20`
Expected: 6 tests PASS (`expired_result_maps_past_deadline_job`, `expired_result_none_for_future_deadline`, `expired_result_none_for_unparseable_deadline`, `watch_lane_sink_forwards_to_channel`, `watch_lane_sink_emit_after_receiver_dropped_is_noop`, `emit_log_tees_and_records_in_order`).

- [ ] **Step 5: Verify the whole worker still builds and the existing suite is green**

Run: `cargo test --workspace 2>&1 | tail -20`
Expected: all tests PASS (behavior unchanged — `past_deadline` only relocated). If clippy is wired into the suite it must also be clean; otherwise it is checked in Task 4.

- [ ] **Step 6: Commit**

```bash
git add crates/worker/src/execution.rs crates/worker/src/main.rs crates/worker/src/runtime.rs
git commit -m "$(cat <<'EOF'
Issue 24: execution — seam types + pure expired-result mapping

Introduce crates/worker/src/execution.rs (the Worker Execution Module):
LaneSink/WatchLaneSink/EmitLog/ExecutionOutput plumbing, JobExecutor
shell, and the pure `expired_result` mapping. Relocate `past_deadline`
here (expired_result and, later, execute both need it); runtime.rs
reaches it via crate::execution::past_deadline until the decision tree
moves in a later commit. Behavior unchanged — past_deadline only moved.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 2: Relocate the execution helpers and their tests

Move the Docker-/NFS-execution helpers and constants — and their existing unit tests, which are the behavior-preservation net for the NFS path — from `runtime.rs` into `execution.rs`. This is a **pure relocation**: no logic changes. `handle_delivery` still owns the decision tree in this task; it just references the moved items via `crate::execution::`.

**Files:**
- Modify: `crates/worker/src/execution.rs` (receive the moved code + tests)
- Modify: `crates/worker/src/runtime.rs` (remove moved code; repoint references)
- Modify: `crates/worker/src/docker.rs:390` (repoint `DockerKill` impl path)

- [ ] **Step 1: Move the constants and `DockerKill` into `execution.rs`**

Cut these from `runtime.rs` (currently lines ~15–44):

```rust
pub const PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(2);
pub const NFS_MARKER_HOST_PATH: &str = "/mnt/overmind/test-marker.txt";

pub const NFS_PROBE_INTERVAL: Duration = Duration::from_secs(5);
pub const NFS_PROBE_FAILS_BEFORE_KILL: u32 = 3;

/// Slice 5: bound for each best-effort cleanup step (kill, remove) on
/// the timeout-cleanup path. Two of these run sequentially, so the
/// worst-case extra blocking on `handle_delivery` is `2 * CLEANUP_TIMEOUT`
/// even if the engine itself is wedged.
pub const CLEANUP_TIMEOUT: Duration = Duration::from_secs(3);

/// Slice 5: outer deadline on `run_with_assertions` when `assert_nfs=true`.
/// The watchdog fires SIGKILL at ~15 s, but a container blocked on a
/// `hard` NFS mount can stay in kernel D-state and never let
/// `wait_container` return. Without this outer bound, `handle_delivery`
/// would pin the worker against its `basic_qos(1)` slot indefinitely.
/// 25 s sits comfortably past the watchdog (3 × 5 s + 2 s ≈ 17 s) and
/// well below the master's 30 s submit deadline.
pub const ASSERT_NFS_RUN_DEADLINE: Duration = Duration::from_secs(25);

/// Slice 5: small surface over Docker's kill + force-remove semantics,
/// so the watchdog and the timeout-cleanup path are testable without
/// bollard. Implemented for `crate::docker::DockerSpawner` in
/// production.
#[async_trait::async_trait]
pub trait DockerKill: Send + Sync {
    async fn kill(&self, container_id: &str) -> anyhow::Result<()>;
    async fn remove_force(&self, container_id: &str) -> anyhow::Result<()>;
}
```

Paste them into `execution.rs` immediately after the `use` block (before the `LaneSink` trait). They reference `Duration` (already imported in `execution.rs`) and `async_trait` via the attribute (no import needed, same as before).

- [ ] **Step 2: Move `cleanup_abandoned_container`, `preflight_nfs`, `watchdog` into `execution.rs`**

Cut these three functions from `runtime.rs` (currently lines ~46–147, the bodies are unchanged):

```rust
/// Slice 5: best-effort cleanup for a container whose owning
/// `run_with_assertions` future was dropped by the outer timeout. Each
/// step is independently bounded so a wedged engine still lets
/// `handle_delivery` move on within `2 * CLEANUP_TIMEOUT`. Failures are
/// logged but never propagated — by the time we reach this path we have
/// already decided to publish a Failure for the job.
pub async fn cleanup_abandoned_container<C: DockerKill>(cleaner: &C, container_id: &str) {
    match tokio::time::timeout(CLEANUP_TIMEOUT, cleaner.kill(container_id)).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tracing::warn!("timeout-cleanup: kill failed for {container_id}: {e:#}"),
        Err(_) => tracing::warn!(
            "timeout-cleanup: kill timed out for {container_id} after {}s",
            CLEANUP_TIMEOUT.as_secs()
        ),
    }
    match tokio::time::timeout(CLEANUP_TIMEOUT, cleaner.remove_force(container_id)).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tracing::warn!("timeout-cleanup: remove failed for {container_id}: {e:#}"),
        Err(_) => tracing::warn!(
            "timeout-cleanup: remove timed out for {container_id} after {}s",
            CLEANUP_TIMEOUT.as_secs()
        ),
    }
}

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

Paste them into `execution.rs` after the `DockerKill` trait. `preflight_nfs`'s `Result<(), String>` resolves against the existing `use anyhow::Result;` (defaulted second type param), unchanged from the original `runtime.rs` resolution.

- [ ] **Step 3: Move the `watchdog_tests` and `preflight_tests` modules into `execution.rs`**

Cut the entire `#[cfg(test)] mod watchdog_tests { ... }` block (currently `runtime.rs` lines ~578–766) and the entire `#[cfg(test)] mod preflight_tests { ... }` block (currently `runtime.rs` lines ~768–820) from `runtime.rs`. Paste both, unchanged, at the end of `execution.rs` (after the `seam_tests` module). They use `use super::*;` which now resolves against `execution.rs` — every symbol they reference (`watchdog`, `cleanup_abandoned_container`, `preflight_nfs`, `DockerKill`, `CLEANUP_TIMEOUT`) now lives in `execution.rs`, so the relocation is symbol-complete.

- [ ] **Step 4: Repoint the `DockerKill` impl in `docker.rs`**

In `crates/worker/src/docker.rs` line 390, change:

```rust
impl crate::runtime::DockerKill for DockerSpawner {
```

to:

```rust
impl crate::execution::DockerKill for DockerSpawner {
```

- [ ] **Step 5: Repoint `handle_delivery`'s references to the moved items**

`handle_delivery` (still in `runtime.rs`) uses the moved symbols by bare name. The smallest, lowest-risk change is a single module alias at the top of `runtime.rs`'s `use` block — add:

```rust
use crate::execution::{
    cleanup_abandoned_container, preflight_nfs, watchdog, ASSERT_NFS_RUN_DEADLINE,
    NFS_MARKER_HOST_PATH, NFS_PROBE_FAILS_BEFORE_KILL, NFS_PROBE_INTERVAL, PREFLIGHT_TIMEOUT,
};
```

`handle_delivery` calls `preflight_nfs(NFS_MARKER_HOST_PATH, PREFLIGHT_TIMEOUT, ...)`, `watchdog(...)` with `NFS_PROBE_INTERVAL`/`NFS_PROBE_FAILS_BEFORE_KILL`, `tokio::time::timeout(ASSERT_NFS_RUN_DEADLINE, ...)`, and `cleanup_abandoned_container(&spawner.clone_handle(), id)`. With the `use` above, all resolve; `spawner.clone_handle()` returns `DockerSpawner`, which now `impl crate::execution::DockerKill`, satisfying the `C: DockerKill` / `K: DockerKill` bounds. `crate::execution::past_deadline` (from Task 1) is unaffected.

Leave the `crate::execution::past_deadline(...)` call in `handle_delivery` as-is from Task 1.

- [ ] **Step 6: Build and run the relocated regression net**

Run: `cargo test -p overmind-worker --bin overmind-worker 2>&1 | tail -25`
Expected: all worker unit tests PASS, including the relocated `execution::watchdog_tests::*` (5 tests) and `execution::preflight_tests::*` (4 tests) and the Task 1 `execution::seam_tests::*` (6 tests). Test *names* are unchanged — only their module path moved from `runtime::` to `execution::`.

- [ ] **Step 7: Run the full workspace suite**

Run: `cargo test --workspace 2>&1 | tail -20`
Expected: all tests PASS. Behavior is unchanged — this task only relocated definitions and repointed paths.

- [ ] **Step 8: Commit**

```bash
git add crates/worker/src/execution.rs crates/worker/src/runtime.rs crates/worker/src/docker.rs
git commit -m "$(cat <<'EOF'
Issue 24: execution — relocate NFS/Docker helpers + their tests

Move PREFLIGHT_TIMEOUT/NFS_* constants, DockerKill,
cleanup_abandoned_container, preflight_nfs, watchdog, and the
watchdog_tests/preflight_tests modules from runtime.rs into
execution.rs unchanged. Repoint the docker.rs DockerKill impl and
handle_delivery's references via crate::execution. Pure relocation —
the moved tests remain the NFS-path regression net and stay green.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 3: Extract the decision tree into `JobExecutor::execute`; slim `handle_delivery`

Now move the execution decision tree itself out of `handle_delivery` into `JobExecutor::execute`. The body moves **verbatim** except: `lanes_tx.send(...)` becomes `log.emit(...)`; the expired branch uses `expired_result`; each early `return` becomes `return ExecutionOutput { ... }`; the trailing path returns `ExecutionOutput` instead of calling `publish_and_ack`. `handle_delivery` shrinks to: validate AMQP envelope → delegate → publish reply + ack.

**Files:**
- Modify: `crates/worker/src/execution.rs` (implement `execute`)
- Modify: `crates/worker/src/runtime.rs` (slim `handle_delivery`; prune imports)

- [ ] **Step 1: Implement `JobExecutor::execute` in `execution.rs`**

Replace the `impl<'a> JobExecutor<'a>` block from Task 1:

```rust
impl<'a> JobExecutor<'a> {
    pub fn new(spawner: &'a DockerSpawner, worker_id: &'a str) -> Self {
        Self { spawner, worker_id }
    }
}
```

with this expanded `impl` (the `execute` body is the decision tree moved from `handle_delivery`, lines ~289–540 of the original `runtime.rs`, with the transformations noted above):

```rust
impl<'a> JobExecutor<'a> {
    pub fn new(spawner: &'a DockerSpawner, worker_id: &'a str) -> Self {
        Self { spawner, worker_id }
    }

    /// Execute one valid **Worker Job** and return its **Worker Job
    /// Execution Output**. Emits Lane Transitions live through `sink`
    /// while recording them into the returned `ExecutionOutput`.
    pub async fn execute<S: LaneSink>(&self, job: Job, sink: &S) -> ExecutionOutput {
        let worker_id = self.worker_id;
        let spawner = self.spawner;
        let mut log = EmitLog::new(sink);

        // Expired Worker Job: a Job Result with no Working Lane
        // Transition (CONTEXT.md).
        if let Some(result) = expired_result(&job, worker_id) {
            return ExecutionOutput {
                result,
                lane_transitions: log.into_recorded(),
            };
        }

        // Announce the Working Lane Transition. Best-effort — a closed
        // sink means the heartbeat task already exited.
        log.emit(working_lane(&job.job_id));

        let started_at = Some(overmind::protocol::now_rfc3339());
        let job_id_for_log = job.job_id.clone();

        let result = if job.assert_nfs {
            match preflight_nfs(NFS_MARKER_HOST_PATH, PREFLIGHT_TIMEOUT, || async {
                tokio::fs::metadata(NFS_MARKER_HOST_PATH).await.map(|_| ())
            })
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
                        image_pulled: None,
                    };
                    // Revert the lane to Idle before exiting the
                    // preflight-failure path (the trailing emit at the
                    // bottom handles only the success/normal-failure
                    // path).
                    log.emit(idle_lane());
                    return ExecutionOutput {
                        result,
                        lane_transitions: log.into_recorded(),
                    };
                }
            }

            // The watchdog and the outer timeout cleanup both need to
            // read the container id once `run_with_assertions` has
            // created it. A `watch::channel<Option<String>>` lets the
            // runner update the value once, and both consumers
            // `borrow()` it at their own pace without taking ownership.
            let (id_tx, mut id_rx) = tokio::sync::watch::channel::<Option<String>>(None);
            let id_rx_for_wd = id_rx.clone();
            let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
            let killer = spawner.clone_handle();
            let watchdog_handle = tokio::spawn(async move {
                let mut id_rx_for_wd = id_rx_for_wd;
                // Wait for the runner to populate the id (or for it to
                // give up — sender drop signals run failure before
                // create).
                loop {
                    if id_rx_for_wd.borrow().is_some() {
                        break;
                    }
                    if id_rx_for_wd.changed().await.is_err() {
                        return None; // run_with_assertions failed before create
                    }
                }
                let container_id = id_rx_for_wd.borrow().clone().expect("Some after wait");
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

            // Outer deadline: protects against `wait_container` never
            // returning when a `hard` NFS mount holds the container's
            // read syscall in kernel D-state (SIGKILL is queued but the
            // syscall doesn't return until NFS does). The watchdog still
            // fires kill first; this is the safety net that lets the
            // worker move on when kill can't unblock the kernel.
            let outcome = tokio::time::timeout(
                ASSERT_NFS_RUN_DEADLINE,
                spawner.run_with_assertions(&job.image, &job.cmd, id_tx, |container_id| {
                    tracing::info!("spawned container {container_id} for job {job_id_for_log}");
                }),
            )
            .await;
            // Snapshot the id BEFORE matching `outcome`: on the timeout
            // branch the runner's `remove_container` never ran, so this
            // path has to issue the cleanup itself, and it needs the id
            // to do so.
            id_rx.borrow_and_update();
            let abandoned_id = id_rx.borrow().clone();

            // Stop the watchdog as soon as the container is done — on
            // the happy path this fires before any probe interval
            // elapses, so the watchdog returns None.
            let _ = cancel_tx.send(true);
            let watchdog_msg = watchdog_handle.await.unwrap_or(None);
            let ended_at = Some(overmind::protocol::now_rfc3339());

            match outcome {
                Ok(Ok(out)) => {
                    let error = watchdog_msg;
                    let failed = error.is_some();
                    let status = if failed {
                        JobStatus::Failure
                    } else {
                        JobStatus::Success
                    };
                    JobResult {
                        job_id: job.job_id.clone(),
                        worker_id: worker_id.to_string(),
                        status,
                        exit_code: if failed { None } else { Some(out.exit_code) },
                        container_id: Some(out.container_id),
                        started_at,
                        ended_at,
                        error,
                        tracer_stdout: if failed { None } else { Some(out.stdout) },
                        image_pulled: Some(job.image.clone()),
                    }
                }
                Ok(Err(e)) => {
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
                        image_pulled: None,
                    }
                }
                Err(_elapsed) => {
                    // Worker deadline beat both the watchdog kill and
                    // `wait_container`. Almost certainly a wedged
                    // container on a `hard` NFS mount. Prefer the
                    // watchdog's specific diagnostic if it set one,
                    // otherwise synthesize.
                    let error = Some(watchdog_msg.unwrap_or_else(|| {
                        format!(
                            "NFS unreachable (in-flight): container wait timed out after {}s; container abandoned",
                            ASSERT_NFS_RUN_DEADLINE.as_secs()
                        )
                    }));
                    tracing::error!(
                        "job {} container wait timed out after {}s; abandoning",
                        job.job_id,
                        ASSERT_NFS_RUN_DEADLINE.as_secs()
                    );
                    // Best-effort cleanup: the inner `run_with_assertions`
                    // future was dropped at `wait_container.next().await`,
                    // so its trailing `remove_container` never ran.
                    // Without this, every NFS outage would leak a
                    // container plus its bind mount to /mnt/overmind.
                    if let Some(ref id) = abandoned_id {
                        cleanup_abandoned_container(&spawner.clone_handle(), id).await;
                    } else {
                        tracing::warn!(
                            "job {} timed out before container id was published — no cleanup target",
                            job.job_id
                        );
                    }
                    JobResult {
                        job_id: job.job_id.clone(),
                        worker_id: worker_id.to_string(),
                        status: JobStatus::Failure,
                        exit_code: None,
                        container_id: abandoned_id,
                        started_at,
                        ended_at,
                        error,
                        tracer_stdout: None,
                        image_pulled: None,
                    }
                }
            }
        } else {
            // Non-assert path — Slice 2/3/4 behaviour, unchanged.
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
                    image_pulled: Some(job.image.clone()),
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
                        image_pulled: None,
                    }
                }
            }
        };

        log.emit(idle_lane());

        ExecutionOutput {
            result,
            lane_transitions: log.into_recorded(),
        }
    }
}
```

- [ ] **Step 2: Slim `handle_delivery` in `runtime.rs`**

`handle_delivery` currently spans roughly lines 255–541 of `runtime.rs`. Keep its signature unchanged. Replace the function body from the deadline check through the final `publish_and_ack` (everything from `if crate::execution::past_deadline(&job.deadline_at) {` to the closing brace) so the whole function reads exactly:

```rust
async fn handle_delivery(
    channel: &lapin::Channel,
    spawner: &DockerSpawner,
    worker_id: &str,
    delivery: Delivery,
    lanes_tx: &tokio::sync::watch::Sender<Vec<overmind::protocol::LaneState>>,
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

    // Delegate the execution decision tree to the Worker Execution
    // Module. The consume loop owns only the AMQP envelope: validate,
    // delegate, publish the reply, ack.
    let sink = WatchLaneSink(lanes_tx);
    let output = JobExecutor::new(spawner, worker_id)
        .execute(job, &sink)
        .await;

    publish_and_ack(
        channel,
        &reply_to,
        &correlation_id,
        &output.result,
        delivery,
    )
    .await;
}
```

Leave `publish_and_ack` (and `spawn_signal_listener`, `WorkerRuntime`) in `runtime.rs` unchanged.

- [ ] **Step 3: Prune `runtime.rs` imports**

`handle_delivery` no longer constructs `JobResult`/`JobStatus`, no longer parses deadlines (`chrono`), and no longer calls the moved NFS helpers directly. Replace the top-of-file `use` block of `runtime.rs` (originally lines 3–13, plus the alias added in Task 2 Step 5) with exactly:

```rust
use crate::docker::DockerSpawner;
use crate::execution::{JobExecutor, WatchLaneSink};
use anyhow::{Context, Result};
use futures_util::StreamExt;
use lapin::message::Delivery;
use lapin::options::BasicAckOptions;
use overmind::amqp::{declare_worker_queue, publish_reply, AmqpClient};
use overmind::protocol::{Job, JobResult};
use std::time::Duration;
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::watch;
```

Rationale for what stays: `DockerSpawner` (passed into `WorkerRuntime::run`/`handle_delivery`), `Context`/`Result` (`WorkerRuntime::run`, `spawn_signal_listener`), `StreamExt` (`consumer.next()`), `Delivery`/`BasicAckOptions` (envelope + ack), `declare_worker_queue`/`publish_reply`/`AmqpClient` (`WorkerRuntime::run`, `publish_and_ack`), `Job` (parse in `handle_delivery`), `JobResult` (`publish_and_ack` signature), `Duration` (`WorkerRuntime::run` teardown timeout), `signal`/`SignalKind`/`watch` (signal listener, lane channel). Dropped: `chrono::{DateTime, Utc}` and `JobStatus` (now only used in `execution.rs`); the Task 2 `crate::execution::{cleanup_abandoned_container, ...}` alias (those calls now live in `execute`).

- [ ] **Step 4: Build and run the full suite**

Run: `cargo test --workspace 2>&1 | tail -25`
Expected: all tests PASS. The decision tree moved verbatim; `expired_result`/`WatchLaneSink`/`EmitLog`/`watchdog`/`preflight`/`cleanup` unit tests, `tests/cli.rs`, and `tests/heartbeat_publisher.rs` all stay green.

- [ ] **Step 5: Confirm `handle_delivery` no longer owns the decision tree**

Run: `grep -n "preflight_nfs\|run_with_assertions\|watchdog\|JobStatus::\|cleanup_abandoned" crates/worker/src/runtime.rs`
Expected: **no output** — the consume loop no longer references the execution decision tree (it only validates the envelope and delegates). This is the structural assertion for Issue #24 AC line 2.

- [ ] **Step 6: Commit**

```bash
git add crates/worker/src/execution.rs crates/worker/src/runtime.rs
git commit -m "$(cat <<'EOF'
Issue 24: execution — delegate the decision tree to JobExecutor

Move the deadline/plain-tracer/NFS-assertion/Docker-mapping/lane-cleanup
decision tree out of handle_delivery into JobExecutor::execute (body
moved verbatim; lanes_tx.send -> log.emit; returns ExecutionOutput).
handle_delivery now only validates the AMQP envelope, delegates, and
publishes the reply. Prune now-unused runtime.rs imports. Behavior
preserved — same JobResult fields, same Lane Transition points, same
expired handling.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 4: Full verification and pull request

Run the formatting/lint/test gates and the opt-in end-to-end scripts (the operator-visible behavior-preservation net for `submit-test-job` / `verify-phase-1` / Slice 5/8 NFS), then open the PR.

**Files:** none (verification + PR only).

- [ ] **Step 1: Formatting**

Run: `cargo fmt --all && git diff --stat`
Expected: no diff (the moved code was already `rustfmt`-clean). If `cargo fmt` reformats anything, inspect, then `git commit -am "Issue 24: cargo fmt --all sweep"` with the standard `Co-Authored-By` footer.

- [ ] **Step 2: Clippy with warnings denied**

Run: `cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -20`
Expected: no warnings, no errors. The likeliest finding is an unused import in `runtime.rs` or `execution.rs` — fix per the Task 3 Step 3 import rationale (remove the unused line) and re-run until clean.

- [ ] **Step 3: Full workspace test run**

Run: `cargo test --workspace 2>&1 | tail -25`
Expected: all tests PASS, including `execution::seam_tests` (6), `execution::watchdog_tests` (5), `execution::preflight_tests` (4), `crates/worker/tests/cli.rs`, `crates/worker/tests/heartbeat_publisher.rs`, and the full master suite.

- [ ] **Step 4: Opt-in end-to-end (operator behavior preservation)**

These scripts self-skip (`exit 0`) unless `OVERMIND_E2E=1`, and loudly preflight-fail if RabbitMQ/Docker are missing. Run them only on a host that has `rabbitmq-server` + `docker` active and the binaries installed:

Run: `cargo build --workspace --release` then
`OVERMIND_E2E=1 bash scripts/test/e2e_tracer.sh && OVERMIND_E2E=1 bash scripts/test/slice5_e2e.sh && OVERMIND_E2E=1 bash scripts/test/slice8_e2e.sh`
Expected: each script ends with its `OK`/all-pass summary and exits 0 (plain tracer round-trip, NFS marker/outage/in-flight cases, and `verify-phase-1` unchanged).

If this host lacks RabbitMQ/Docker, record in the PR body: "e2e scripts not run here (no broker/Docker on this host); decision tree moved verbatim, covered by `execution::*` unit tests + black-box worker tests." Do **not** mark the e2e step done if it was skipped — leave the checkbox unchecked and note why.

- [ ] **Step 5: Push and open the PR**

```bash
git push -u origin issue-24/worker-job-execution
gh pr create --base main --title "Issue 24: Introduce Worker Job Execution module" --body "$(cat <<'EOF'
Closes #24.

Introduces `crates/worker/src/execution.rs` (the Worker Execution
Module). The Worker AMQP Consume Loop (`handle_delivery`) now validates
the AMQP envelope and delegates to `JobExecutor::execute`, which owns
the deadline / plain-tracer / NFS-assertion / Docker-outcome-mapping /
lane-cleanup decision tree and returns an `ExecutionOutput` (one
`JobResult` + the recorded Lane Transitions). Lane Transitions are
emitted live through a `LaneSink` and recorded for verification, per
CONTEXT.md.

Behavior-preserving:
- Decision-tree body moved verbatim; same `JobResult` fields/exit
  behavior for plain tracer and NFS paths.
- Expired Job handling unchanged (pure `expired_result`, no Working
  Lane Transition).
- NFS helpers + their unit tests relocated unchanged (regression net).
- New focused unit coverage for the module interface
  (`execution::seam_tests`).
- `grep` confirms the consume loop no longer owns the decision tree.

Out of scope (separate issues): NFS internals restructuring (#27),
AMQP control-plane seam (#28).

## Verification
- `cargo fmt --all` — clean
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace` — all pass
- e2e: see notes below

🤖 Generated with [Claude Code](https://claude.com/claude-code)
EOF
)"
```

---

## Self-Review

**1. AC coverage (Issue #24):**
- "Small interface accepting a Job context, returning JobResult + lane transitions" → `JobExecutor::execute(job, &sink) -> ExecutionOutput { result, lane_transitions }` (Task 1 types, Task 3 impl).
- "Consume loop delegates instead of owning the decision tree" → Task 3 Step 2 slims `handle_delivery`; Task 3 Step 5 `grep` asserts it structurally.
- "Plain tracer Job execution returns the same JobResult fields and exit behavior" → non-assert branch moved verbatim (Task 3 Step 1); `tests/cli.rs` + `e2e_tracer.sh` (Task 4).
- "Expired Job handling unchanged from the operator perspective" → `expired_result` is the same `JobResult` literal as the original inline branch; unit-tested (Task 1) and identical wire output.
- "Existing worker/tracer/protocol/verify tests pass + focused regression coverage for the new interface" → Task 4 Step 3 full suite; relocated `watchdog_tests`/`preflight_tests` (Task 2) + new `seam_tests` (Task 1).

**2. Placeholder scan:** No TBD/“handle errors”/“similar to”/“write tests for the above”. Every code step contains complete code; every run step has an exact command and expected output.

**3. Type consistency:** `LaneSink::emit(&self, Vec<LaneState>)`, `WatchLaneSink(&watch::Sender<Vec<LaneState>>)`, `EmitLog::{new, emit, into_recorded}`, `ExecutionOutput { result: JobResult, lane_transitions: Vec<Vec<LaneState>> }`, `JobExecutor::{new, execute}`, `expired_result(&Job, &str) -> Option<JobResult>`, `past_deadline(&str) -> bool` — names and signatures are consistent across Tasks 1–3. `idle_lane()`/`working_lane(&str)` used identically in tests and `execute`. The relocated helpers keep their original names and signatures, so `docker.rs`'s `impl crate::execution::DockerKill` and the moved test modules' `use super::*;` resolve.
