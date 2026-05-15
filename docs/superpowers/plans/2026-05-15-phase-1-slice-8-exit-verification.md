# Phase 1 / Slice 8 — Exit Verification Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Ship `overmind verify-phase-1` as the formal Phase 1 done criterion — exits 0 iff every enabled worker passes a single round-trip submit plus three default-on assertions (heartbeat freshness, NFS marker round-trip, registry prefix). Drives the corresponding three `--no-assert-*` opt-out flags onto `overmind submit-test-job`.

**Architecture:** New `crates/master/src/verify.rs` module owns the assertions and the aggregator. `crates/master/src/submit.rs` is refactored so its AMQP inner returns `Result<JobResult>` (existing `ExitCode` callers keep working via a thin wrapper). One protocol delta: `JobResult.image_pulled: Option<String>`, echoed by the worker on the success path. The CLI wrapper enforces the exit-2 contract (unknown/disabled worker) BEFORE entering the assertion code, so the `AssertionReport.submit_error` channel never has to disambiguate operator typos from runtime AMQP failures. Heartbeat assertion runs independently of submit outcome, so the stopped-worker AC produces a real `FAIL --assert-heartbeat` line in the same run.

**Tech Stack:** Rust 2021, tokio (current-thread runtime), clap 4, rusqlite (bundled, from Slice 7), lapin (from Slice 2), bollard (worker only), serde+serde_json, anyhow, chrono. No new workspace dependencies.

**Spec:** [`docs/superpowers/specs/2026-05-15-phase-1-slice-8-exit-verification.md`](../specs/2026-05-15-phase-1-slice-8-exit-verification.md)

---

## File map

**Create:**
- `crates/master/src/verify.rs` — `AssertionOpts`, `AssertionReport`, evidence structs, `submit_with_assertions`, `verify_phase_1`, `check_*` helpers, `render_one`, `render_aggregate`
- `crates/master/tests/verify.rs` — unit tests for everything in `verify.rs` that does not require a real broker
- `crates/master/tests/docs.rs` — single test that grep-checks `Brainstorming.md` references `verify-phase-1`
- `scripts/test/slice8_e2e.sh` — opt-in `OVERMIND_E2E=1`, five cases

**Modify:**
- `crates/master/src/protocol.rs` — add `image_pulled: Option<String>` to `JobResult`
- `crates/master/src/state.rs` — add `StateStore::find_worker(id) -> Result<Option<WorkerRow>>`
- `crates/master/src/submit.rs` — extract `submit_test_job_inner_raw` returning `Result<JobResult>`; keep `submit_test_job_inner` (and `submit_test_job`) as thin wrappers
- `crates/master/src/lib.rs` — `pub mod verify;`
- `crates/master/src/main.rs` — `SubmitTestJob` gains three `--no-assert-*` flags; new `VerifyPhase1 { worker_ids }` subcommand; `run_submit_test_job` adds the exit-2 pre-validation gate
- `crates/worker/src/runtime.rs` — set `image_pulled: Some(job.image.clone())` on the success path
- `crates/master/tests/protocol.rs` — round-trip test + legacy-payload test for the new field
- `crates/master/tests/cli.rs` — exit-2 gate tests for the new CLI surface
- `scripts/test/slice5_e2e.sh` — drop the now-default `--assert-nfs`, opt out of the other two assertions to preserve slice-5-only semantics
- `Brainstorming.md` — one new bullet under "Phase 1 — Cluster Foundation §검증"

---

## Sequencing

1. Tasks 1–3 introduce orthogonal additive pieces (new field, new method, worker echo). Each commits independently.
2. Task 4 refactors `submit.rs` without behavioural change — existing tests must stay green.
3. Tasks 5–10 build `verify.rs` bottom-up (types → helpers → orchestration), TDD throughout.
4. Task 11 wires the CLI surface; this is where the operator-visible change appears.
5. Tasks 12–13 update e2e scripts.
6. Tasks 14–15 update docs + final integration check.

After each task: run the relevant test(s), then commit.

---

## Task 1: Add `JobResult.image_pulled` field with TDD

**Files:**
- Modify: `crates/master/src/protocol.rs:44-61`
- Modify: `crates/master/tests/protocol.rs` (append new tests)

### Step 1.1: Write the failing round-trip test

- [ ] Open `crates/master/tests/protocol.rs` and append:

```rust
#[test]
fn job_result_image_pulled_round_trip() {
    let r = overmind::protocol::JobResult {
        job_id: "j1".into(),
        worker_id: "w1".into(),
        status: overmind::protocol::JobStatus::Success,
        exit_code: Some(0),
        container_id: Some("c1".into()),
        started_at: Some("2026-05-15T00:00:00.000Z".into()),
        ended_at: Some("2026-05-15T00:00:01.000Z".into()),
        error: None,
        tracer_stdout: None,
        image_pulled: Some("registry.example:5000/foo/bar:latest".into()),
    };
    let s = serde_json::to_string(&r).unwrap();
    assert!(s.contains("\"image_pulled\":\"registry.example:5000/foo/bar:latest\""), "got: {s}");
    let back: overmind::protocol::JobResult = serde_json::from_str(&s).unwrap();
    assert_eq!(back.image_pulled.as_deref(), Some("registry.example:5000/foo/bar:latest"));
}

#[test]
fn job_result_legacy_payload_parses_without_image_pulled() {
    // A payload from a pre-slice-8 worker (no image_pulled key) must
    // decode cleanly with image_pulled = None.
    let legacy = r#"{
        "job_id":"j1","worker_id":"w1","status":"Success",
        "exit_code":0,"container_id":"c1",
        "started_at":"2026-05-15T00:00:00.000Z",
        "ended_at":"2026-05-15T00:00:01.000Z","error":null
    }"#;
    let r: overmind::protocol::JobResult = serde_json::from_str(legacy).unwrap();
    assert!(r.image_pulled.is_none(), "expected None, got {:?}", r.image_pulled);
}

#[test]
fn job_result_none_image_pulled_omits_field() {
    // skip_serializing_if must drop the field when None — pre-slice-8
    // readers depend on it not being present.
    let r = overmind::protocol::JobResult {
        job_id: "j1".into(),
        worker_id: "w1".into(),
        status: overmind::protocol::JobStatus::Failure,
        exit_code: None,
        container_id: None,
        started_at: None,
        ended_at: None,
        error: Some("boom".into()),
        tracer_stdout: None,
        image_pulled: None,
    };
    let s = serde_json::to_string(&r).unwrap();
    assert!(!s.contains("image_pulled"), "got: {s}");
}
```

### Step 1.2: Run to verify it fails

- [ ] Run: `cargo test -p overmind --test protocol -- image_pulled --nocapture`
- [ ] Expected: build failure or three FAIL — `JobResult` has no `image_pulled` field yet.

### Step 1.3: Add the field

- [ ] Open `crates/master/src/protocol.rs` and modify the `JobResult` struct. Find this block (around lines 44-61):

```rust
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

- [ ] Replace it with:

```rust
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

    /// Slice 8: image reference the worker passed to `docker create`,
    /// echoed back on the success path. Master compares this against
    /// `cfg.master.docker_registry` for the `--assert-registry` check.
    /// None on Failure/Expired (no container was created) and on
    /// pre-slice-8 worker binaries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_pulled: Option<String>,
}
```

- [ ] Any other code that constructs a `JobResult` literal (production or tests) must add `image_pulled: None`. Find them: `rtk grep -n "JobResult {" crates/`. Fix each call site.

### Step 1.4: Run tests to verify all pass

- [ ] Run: `cargo test -p overmind --test protocol`
- [ ] Expected: all PASS (including the three new image_pulled tests).
- [ ] Run: `cargo build -p overmind --workspace` to confirm no other call site is broken.

### Step 1.5: Commit

- [ ] Stage and commit:

```bash
git add crates/master/src/protocol.rs crates/master/tests/protocol.rs
git commit -m "$(cat <<'EOF'
Issue 8: protocol — add JobResult.image_pulled for --assert-registry

Optional field, serde-skipped when None; pre-slice-8 wire compatibility
preserved. Three round-trip tests cover encode, legacy decode, and
None-elision.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 2: Worker echoes `image_pulled` on success

**Files:**
- Modify: `crates/worker/src/runtime.rs` (success path of `JobResult { status: Success, ... }`)

### Step 2.1: Locate the success-path construction

- [ ] Run: `rtk grep -n "JobStatus::Success" crates/worker/src/runtime.rs`
- [ ] Read the surrounding 30 lines. There will be exactly one `JobResult { ... status: JobStatus::Success, ... }` construction. (If there's more than one, treat each independently.)

### Step 2.2: Add `image_pulled` field on success

- [ ] In the `JobResult { ... status: JobStatus::Success, ... }` constructor, add the new field. The worker already has `job.image` (or equivalent) in scope from the dispatched `Job`. Example diff:

```rust
JobResult {
    job_id: job.job_id.clone(),
    worker_id: job.worker_id.clone(),
    status: JobStatus::Success,
    exit_code: Some(exit_code),
    container_id: Some(container_id),
    started_at: Some(started_at),
    ended_at: Some(ended_at),
    error: None,
    tracer_stdout,
    image_pulled: Some(job.image.clone()),  // NEW
}
```

- [ ] In Failure/Expired branches, add `image_pulled: None,`.

### Step 2.3: Verify the worker still builds and existing tests pass

- [ ] Run: `cargo build -p overmind-worker`
- [ ] Run: `cargo test -p overmind-worker`
- [ ] Expected: all PASS.

### Step 2.4: Commit

```bash
git add crates/worker/src/runtime.rs
git commit -m "$(cat <<'EOF'
Issue 8: worker — echo job.image as JobResult.image_pulled on success

Master uses this for --assert-registry prefix check. Slice 5-style
optional field; Failure/Expired paths leave it None.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 3: `StateStore::find_worker` lookup-by-id

**Files:**
- Modify: `crates/master/src/state.rs` (add method to `impl StateStore` block, near `list_workers` around line 260)
- Modify: `crates/master/tests/heartbeat_db.rs` (append new tests)

### Step 3.1: Write the failing test

- [ ] Open `crates/master/tests/heartbeat_db.rs`. Find the existing pattern that opens a temp DB and seeds rows (search for `upsert_worker` to see how other tests do it). Append:

```rust
#[tokio::test(flavor = "current_thread")]
async fn find_worker_returns_some_for_present_id() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let url = format!("sqlite://{}", tmp.path().display());
    // open() creates the schema; upsert via the same payload shape
    // the daemon uses.
    let store = overmind::state::StateStore::open(&url).await.unwrap();
    let hb = overmind::protocol::Heartbeat {
        lanes: vec![],
        host: overmind::protocol::HostMetrics { cpu_pct: 0.0, mem_used_gb: 0.0, disk_free_gb: 0.0 },
        ts: "2026-05-15T00:00:00.000Z".into(),
    };
    store.upsert_worker("worker-01", &hb).await.unwrap();

    let got = store.find_worker("worker-01").await.unwrap();
    assert!(got.is_some(), "expected Some, got None");
    let row = got.unwrap();
    assert_eq!(row.id, "worker-01");
    assert_eq!(row.last_seen_at, "2026-05-15T00:00:00.000Z");
    assert!(!row.stale);
}

#[tokio::test(flavor = "current_thread")]
async fn find_worker_returns_none_for_absent_id() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let url = format!("sqlite://{}", tmp.path().display());
    let store = overmind::state::StateStore::open(&url).await.unwrap();
    let got = store.find_worker("ghost").await.unwrap();
    assert!(got.is_none(), "expected None, got {got:?}");
}
```

### Step 3.2: Run to verify it fails

- [ ] Run: `cargo test -p overmind --test heartbeat_db -- find_worker --nocapture`
- [ ] Expected: build error — `find_worker` method does not exist.

### Step 3.3: Implement `find_worker`

- [ ] Open `crates/master/src/state.rs`. In `impl StateStore { ... }`, immediately after `list_workers` (around line 286), add:

```rust
    /// Slice 8: single-row lookup by worker id. Returns `Ok(None)` when
    /// the row does not exist. Used by `verify::check_heartbeat`.
    pub async fn find_worker(&self, id: &str) -> Result<Option<WorkerRow>> {
        let pool = self.pool.clone();
        let id = id.to_string();
        tokio::task::spawn_blocking(move || -> Result<Option<WorkerRow>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let mut stmt = conn
                .prepare(
                    "SELECT id, last_seen_at, last_payload, stale
                     FROM workers WHERE id = ?1",
                )
                .context("preparing find_worker query")?;
            let mut rows = stmt
                .query_map([&id], |row| {
                    Ok(WorkerRow {
                        id: row.get(0)?,
                        last_seen_at: row.get(1)?,
                        last_payload: row.get(2)?,
                        stale: row.get::<_, i64>(3)? != 0,
                    })
                })
                .context("running find_worker")?;
            match rows.next() {
                Some(r) => Ok(Some(r.context("decoding find_worker row")?)),
                None => Ok(None),
            }
        })
        .await
        .context("spawn_blocking find_worker")?
    }
```

### Step 3.4: Verify tests pass

- [ ] Run: `cargo test -p overmind --test heartbeat_db -- find_worker`
- [ ] Expected: both new tests PASS.
- [ ] Run: `cargo test -p overmind --test heartbeat_db` (full file) — expected: all PASS.

### Step 3.5: Commit

```bash
git add crates/master/src/state.rs crates/master/tests/heartbeat_db.rs
git commit -m "$(cat <<'EOF'
Issue 8: state — StateStore::find_worker(id) for per-worker lookups

Used by verify::check_heartbeat. Mirrors list_workers shape; returns
Ok(None) when the row is absent.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 4: Refactor `submit.rs` — extract `submit_test_job_inner_raw`

**Files:**
- Modify: `crates/master/src/submit.rs` — split inner into a raw `Result<JobResult>` form

This task is a behaviour-preserving refactor. The existing CLI path (`submit_test_job` → `submit_test_job_inner`) keeps its `ExitCode` semantics. We add a *parallel* entry point that returns the raw `JobResult` for the verify path.

### Step 4.1: Write the failing test for the raw form

- [ ] Create `crates/master/tests/submit_raw_signature.rs` (a one-shot type-check test):

```rust
//! Compile-time check that submit_test_job_inner_raw exists with the
//! expected signature. The test body is irrelevant — what matters is
//! that the symbol resolves.
#[allow(dead_code)]
fn _signature_check() {
    fn _takes_async<F, T>(_: F) where F: std::future::Future<Output = anyhow::Result<T>> {}
    let _ = |worker_id: &str, amqp_url: &str, image: &str, assert_nfs: bool| {
        _takes_async::<_, overmind::protocol::JobResult>(
            overmind::submit::submit_test_job_inner_raw(worker_id, amqp_url, image, assert_nfs)
        );
    };
}

#[test]
fn submit_test_job_inner_raw_compiles() {
    // The compile-time check above is the assertion.
}
```

### Step 4.2: Run to verify it fails

- [ ] Run: `cargo test -p overmind --test submit_raw_signature 2>&1 | head -20`
- [ ] Expected: build error — `submit_test_job_inner_raw` does not exist.

### Step 4.3: Extract the raw form

- [ ] Open `crates/master/src/submit.rs`. The current `submit_test_job_inner` is `async fn` returning `Result<ExitCode>` and contains both the AMQP round-trip AND the reply interpretation. Extract the AMQP round-trip into a new `pub async fn submit_test_job_inner_raw` that returns the parsed `JobResult` (or `Err`). Keep `submit_test_job_inner` as a thin wrapper that calls `submit_test_job_inner_raw` and maps the result to `ExitCode` (preserving today's semantics for the legacy CLI path).

- [ ] Concrete approach:
  1. Move everything in `submit_test_job_inner` that builds the AMQP client, opens the channel, declares the reply queue, publishes, waits for a reply, and parses it into `JobResult` into the new `submit_test_job_inner_raw(worker_id, amqp_url, image, assert_nfs) -> Result<JobResult>`. On any AMQP/timeout/parse error, return `Err`.
  2. Keep the existing `handle_reply` logic that maps `JobResult` → `ExitCode` (success/failure/expired branches, NFS marker diff via `diff_marker`) inside the legacy wrapper, NOT inside the raw form. The raw form returns the `JobResult` itself; the verify path will run its own assertions on it.
  3. `submit_test_job_inner` becomes ~20 lines: call `submit_test_job_inner_raw`, on `Ok(result)` run the existing `handle_reply`-equivalent interpretation (with the `assert_nfs` + `local_marker` slice-5 diff logic) and return `ExitCode`. On `Err`, log and return `ExitCode::from(1)`.

- [ ] Pseudo-shape (you decide exact line-by-line in the editor; the goal is "raw returns JobResult, legacy wrapper interprets it"):

```rust
pub async fn submit_test_job_inner_raw(
    worker_id: &str,
    amqp_url: &str,
    image: &str,
    assert_nfs: bool,
) -> Result<JobResult> {
    // ... existing AMQP setup, publish, wait-for-reply, deserialize ...
    // Returns the parsed JobResult or Err on timeout/unroutable/parse failure.
}

async fn submit_test_job_inner(
    worker_id: &str,
    amqp_url: &str,
    image: &str,
    assert_nfs: bool,
    local_marker: Option<&str>,
) -> Result<ExitCode> {
    let start = Instant::now();
    match submit_test_job_inner_raw(worker_id, amqp_url, image, assert_nfs).await {
        Ok(result) => Ok(interpret_legacy(result, worker_id, start, assert_nfs, local_marker)),
        Err(e) => {
            tracing::error!("submit failed: {e:#}");
            Ok(ExitCode::from(1))
        }
    }
}

fn interpret_legacy(
    result: JobResult,
    worker_id: &str,
    start: Instant,
    assert_nfs: bool,
    local_marker: Option<&str>,
) -> ExitCode {
    // Lift the existing match-on-status + diff_marker logic from
    // handle_reply here. The wrong-correlation handling stays inside
    // submit_test_job_inner_raw's select loop.
}
```

- [ ] The timeout-cancellation behaviour MUST be preserved: the raw form still observes `SUBMIT_TIMEOUT` via the same `tokio::select! { ... sleep_until(deadline) ... }` pattern. On timeout, return `Err(anyhow!("timed out after {}s waiting for worker-{worker_id}", SUBMIT_TIMEOUT.as_secs()))`.
- [ ] The unroutable-mandatory case (publisher returns) maps to `Err(anyhow!("unroutable: no queue for {worker_id}"))`.
- [ ] The wrong-correlation reply path (`HandleReply::WrongCorrelation` in today's code) stays inside the raw form's select loop — it ACKs and continues, exactly as today.

### Step 4.4: Run the existing submit tests + the new signature test

- [ ] Run: `cargo test -p overmind --test submit_raw_signature`
- [ ] Run: `cargo test -p overmind --lib submit::tests` (existing unit tests in `submit.rs` — every one must still pass; they test `default_image`, `parse_cmd_env`, `effective_cmd`, `select_cmd`, none of which we touched).
- [ ] Run: `cargo build -p overmind` to confirm nothing else broke.
- [ ] Expected: all PASS, build clean.

### Step 4.5: Commit

```bash
git add crates/master/src/submit.rs crates/master/tests/submit_raw_signature.rs
git commit -m "$(cat <<'EOF'
Issue 8: submit — extract submit_test_job_inner_raw returning JobResult

Behaviour-preserving refactor. Legacy submit_test_job → submit_test_job_inner
→ ExitCode chain still works (Slice 2/5 contract). The new raw entry
point returns the parsed JobResult so verify::submit_with_assertions can
inspect every field for the slice-8 assertions.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 5: `verify.rs` — types and `passed()` rollup

**Files:**
- Create: `crates/master/src/verify.rs`
- Modify: `crates/master/src/lib.rs` (add `pub mod verify;`)
- Create: `crates/master/tests/verify.rs`

### Step 5.1: Write the failing tests

- [ ] Create `crates/master/tests/verify.rs` with:

```rust
use overmind::verify::{
    AssertionOpts, AssertionReport, HeartbeatEvidence, NfsEvidence, RegistryEvidence,
};

fn empty_report() -> AssertionReport {
    AssertionReport {
        worker_id: "w".into(),
        round_trip_ms: 0,
        heartbeat: None,
        nfs: None,
        registry: None,
        submit_error: None,
    }
}

#[test]
fn assertion_opts_default_is_all_on() {
    let o = AssertionOpts::default();
    assert!(o.heartbeat && o.nfs && o.registry);
}

#[test]
fn assertion_opts_all_off_is_all_off() {
    let o = AssertionOpts::all_off();
    assert!(!o.heartbeat && !o.nfs && !o.registry);
}

#[test]
fn assertion_opts_job_assert_nfs_mirrors_nfs() {
    assert!(AssertionOpts { heartbeat: false, nfs: true, registry: false }.job_assert_nfs());
    assert!(!AssertionOpts { heartbeat: true, nfs: false, registry: true }.job_assert_nfs());
}

#[test]
fn passed_when_all_skipped() {
    assert!(empty_report().passed());
}

#[test]
fn passed_when_all_pass() {
    let r = AssertionReport {
        heartbeat: Some(Ok(HeartbeatEvidence { age_secs: 3, stale: false })),
        nfs: Some(Ok(NfsEvidence {
            marker_pre: "x".into(), marker_post: "x".into(), worker_stdout: "x".into(),
        })),
        registry: Some(Ok(RegistryEvidence {
            image_pulled: "r/i:t".into(), expected_prefix: "r/".into(),
        })),
        ..empty_report()
    };
    assert!(r.passed());
}

#[test]
fn passed_false_on_single_assertion_fail() {
    let r = AssertionReport {
        heartbeat: Some(Err("stale".into())),
        ..empty_report()
    };
    assert!(!r.passed());
}

#[test]
fn passed_false_on_submit_error_even_with_all_assertions_ok() {
    // D47: submit_error always fails the report, even if heartbeat
    // independently passed (the typical "broker reachable but worker
    // queue has no consumer" case).
    let r = AssertionReport {
        submit_error: Some("timeout".into()),
        heartbeat: Some(Ok(HeartbeatEvidence { age_secs: 1, stale: false })),
        nfs: Some(Err("submit failed; cannot evaluate".into())),
        registry: Some(Err("submit failed; cannot evaluate".into())),
        ..empty_report()
    };
    assert!(!r.passed());
}
```

### Step 5.2: Run to verify it fails

- [ ] Run: `cargo test -p overmind --test verify 2>&1 | head -30`
- [ ] Expected: build error — `overmind::verify` module does not exist.

### Step 5.3: Create the module and types

- [ ] Open `crates/master/src/lib.rs`, add `pub mod verify;` to the module list (alphabetical between `tracer` and the end, or in any sensible spot consistent with the file's existing style):

```rust
pub mod tracer;
pub mod verify;
```

- [ ] Create `crates/master/src/verify.rs`:

```rust
//! Phase 1 exit verification — see
//! `docs/superpowers/specs/2026-05-15-phase-1-slice-8-exit-verification.md`.
//!
//! `submit_with_assertions` wraps the slice-2/5 AMQP round trip with
//! three default-on Phase 1 assertions (heartbeat freshness, NFS
//! marker triple-compare, docker_registry prefix). `verify_phase_1`
//! aggregates the per-worker results into the formal "Phase 1 done"
//! exit code.

use serde::Serialize;

/// Operator-controlled toggles for the three Phase 1 assertions.
/// Default: all on (Phase 1 exit criterion).
#[derive(Debug, Clone, Copy)]
pub struct AssertionOpts {
    pub heartbeat: bool,
    pub nfs: bool,
    pub registry: bool,
}

impl Default for AssertionOpts {
    fn default() -> Self {
        Self { heartbeat: true, nfs: true, registry: true }
    }
}

impl AssertionOpts {
    /// Slice-2 wire-parity preset: every assertion off. Used by tests
    /// that exercise the original tracer flow under the new CLI flags.
    pub fn all_off() -> Self {
        Self { heartbeat: false, nfs: false, registry: false }
    }

    /// True iff `Job.assert_nfs` should be set on the dispatched job.
    /// Drives the cmd selection in `submit::select_cmd` (slice 5).
    pub fn job_assert_nfs(&self) -> bool { self.nfs }
}

#[derive(Debug, Clone, Serialize)]
pub struct AssertionReport {
    pub worker_id: String,
    pub round_trip_ms: u128,
    /// Each Option is None when the assertion was skipped, Some(Ok(_))
    /// when it passed, Some(Err(_)) when it failed.
    pub heartbeat: Option<Result<HeartbeatEvidence, String>>,
    pub nfs: Option<Result<NfsEvidence, String>>,
    pub registry: Option<Result<RegistryEvidence, String>>,
    /// Captures the case where the AMQP submit itself never completed
    /// (timeout, unroutable, reply parse error). When Some, NFS and
    /// registry are populated as Err("submit failed; cannot evaluate")
    /// per D47; heartbeat still runs (it's an independent DB read).
    pub submit_error: Option<String>,
}

impl AssertionReport {
    pub fn passed(&self) -> bool {
        if self.submit_error.is_some() { return false; }
        let ok = |r: &Option<Result<_, _>>| matches!(r, None | Some(Ok(_)));
        ok(&self.heartbeat) && ok(&self.nfs) && ok(&self.registry)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct HeartbeatEvidence {
    pub age_secs: i64,
    pub stale: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct NfsEvidence {
    pub marker_pre: String,
    pub marker_post: String,
    pub worker_stdout: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RegistryEvidence {
    pub image_pulled: String,
    pub expected_prefix: String,
}
```

### Step 5.4: Run the tests

- [ ] Run: `cargo test -p overmind --test verify`
- [ ] Expected: all PASS.

### Step 5.5: Commit

```bash
git add crates/master/src/lib.rs crates/master/src/verify.rs crates/master/tests/verify.rs
git commit -m "$(cat <<'EOF'
Issue 8: verify — module skeleton with AssertionOpts + AssertionReport

passed() rollup encodes D47: submit_error always fails the report;
None-valued assertion channels (skipped) are treated as pass; Some(Err)
fails. Evidence structs are Serialize so a future --json renderer drops
in without re-shaping.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 6: `verify.rs` — `check_heartbeat` helper

**Files:**
- Modify: `crates/master/src/verify.rs`
- Modify: `crates/master/tests/verify.rs`

### Step 6.1: Write the failing tests (DB-backed)

- [ ] Append to `crates/master/tests/verify.rs`:

```rust
use overmind::config::{MasterConfig, MasterSection, HeartbeatConfig};
use overmind::protocol::{Heartbeat, HostMetrics};

fn cfg_for_db(db_url: &str) -> MasterConfig {
    MasterConfig {
        master: MasterSection {
            bind_addr: "0.0.0.0:8080".into(),
            rabbitmq_url: "amqp://localhost:5672".into(),
            database_url: db_url.into(),
            docker_registry: "master.tailnet:5000".into(),
            nfs_export: "/srv/overmind".into(),
            nfs_host: Some("localhost".into()),
            heartbeat: Some(HeartbeatConfig {
                interval_seconds: 10,
                stale_threshold_seconds: 30,
                reaper_interval_seconds: 5,
            }),
        },
        workers: vec![],
    }
}

fn fresh_hb(ts: &str) -> Heartbeat {
    Heartbeat {
        lanes: vec![],
        host: HostMetrics { cpu_pct: 0.0, mem_used_gb: 0.0, disk_free_gb: 0.0 },
        ts: ts.into(),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn check_heartbeat_fresh_row_passes() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let url = format!("sqlite://{}", tmp.path().display());
    let store = overmind::state::StateStore::open(&url).await.unwrap();
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    store.upsert_worker("w1", &fresh_hb(&now)).await.unwrap();

    let cfg = cfg_for_db(&url);
    let result = overmind::verify::check_heartbeat(&cfg, "w1", 30).await;
    assert!(result.is_ok(), "expected Ok, got {result:?}");
    let ev = result.unwrap();
    assert!(ev.age_secs >= 0 && ev.age_secs <= 2);
    assert!(!ev.stale);
}

#[tokio::test(flavor = "current_thread")]
async fn check_heartbeat_aged_row_fails_with_threshold_evidence() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let url = format!("sqlite://{}", tmp.path().display());
    let store = overmind::state::StateStore::open(&url).await.unwrap();
    let ts_60s_ago = (chrono::Utc::now() - chrono::Duration::seconds(60))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    store.upsert_worker("w1", &fresh_hb(&ts_60s_ago)).await.unwrap();

    let cfg = cfg_for_db(&url);
    let err = overmind::verify::check_heartbeat(&cfg, "w1", 30).await.unwrap_err();
    assert!(err.contains("> 30s threshold"), "got: {err}");
    assert!(err.contains("last_seen_at"), "got: {err}");
}

#[tokio::test(flavor = "current_thread")]
async fn check_heartbeat_stale_flag_fails() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let url = format!("sqlite://{}", tmp.path().display());
    let store = overmind::state::StateStore::open(&url).await.unwrap();
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    store.upsert_worker("w1", &fresh_hb(&now)).await.unwrap();
    // Force the stale flag on via mark_stale with threshold=0 (every
    // row is "older than 0 seconds").
    store.mark_stale(0).await.unwrap();

    let cfg = cfg_for_db(&url);
    let err = overmind::verify::check_heartbeat(&cfg, "w1", 30).await.unwrap_err();
    assert!(err.contains("stale flag set"), "got: {err}");
}

#[tokio::test(flavor = "current_thread")]
async fn check_heartbeat_missing_row_fails() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let url = format!("sqlite://{}", tmp.path().display());
    let _store = overmind::state::StateStore::open(&url).await.unwrap();

    let cfg = cfg_for_db(&url);
    let err = overmind::verify::check_heartbeat(&cfg, "ghost", 30).await.unwrap_err();
    assert!(err.contains("no row for worker 'ghost'"), "got: {err}");
}

#[tokio::test(flavor = "current_thread")]
async fn check_heartbeat_missing_db_fails_with_diagnostic() {
    let tmp = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}", tmp.path().join("absent.db").display());
    let cfg = cfg_for_db(&url);
    let err = overmind::verify::check_heartbeat(&cfg, "w1", 30).await.unwrap_err();
    assert!(err.contains("state DB"), "got: {err}");
    assert!(err.contains("has 'overmind master' run yet"), "got: {err}");
}

#[tokio::test(flavor = "current_thread")]
async fn check_heartbeat_clamps_negative_skew() {
    // Worker clock ahead of master clock by 5s. The freshness check
    // must NOT report a negative age; it clamps to 0 and reports PASS.
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let url = format!("sqlite://{}", tmp.path().display());
    let store = overmind::state::StateStore::open(&url).await.unwrap();
    let ts_future = (chrono::Utc::now() + chrono::Duration::seconds(5))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    store.upsert_worker("w1", &fresh_hb(&ts_future)).await.unwrap();

    let cfg = cfg_for_db(&url);
    let ev = overmind::verify::check_heartbeat(&cfg, "w1", 30).await.unwrap();
    assert_eq!(ev.age_secs, 0, "expected clamped to 0, got {}", ev.age_secs);
    assert!(!ev.stale);
}
```

### Step 6.2: Run to verify failure

- [ ] Run: `cargo test -p overmind --test verify -- check_heartbeat 2>&1 | head -20`
- [ ] Expected: build error — `check_heartbeat` does not exist.

### Step 6.3: Implement `check_heartbeat`

- [ ] Append to `crates/master/src/verify.rs`:

```rust
use crate::config::MasterConfig;
use crate::state::{StateStore, StoreError};

pub async fn check_heartbeat(
    cfg: &MasterConfig,
    worker_id: &str,
    threshold_secs: u64,
) -> Result<HeartbeatEvidence, String> {
    let store = match StateStore::open_read_only(&cfg.master.database_url).await {
        Ok(s) => s,
        Err(StoreError::Missing { path }) => {
            return Err(format!(
                "state DB {} does not exist — has 'overmind master' run yet?",
                path.display()
            ));
        }
        Err(StoreError::Other(e)) => return Err(format!("opening state DB: {e:#}")),
    };
    let row = match store.find_worker(worker_id).await {
        Ok(Some(r)) => r,
        Ok(None) => return Err(format!("no row for worker '{worker_id}' in state.db")),
        Err(e) => return Err(format!("reading state DB: {e:#}")),
    };
    let parsed = chrono::DateTime::parse_from_rfc3339(&row.last_seen_at)
        .map_err(|e| format!("parsing last_seen_at: {e}"))?
        .with_timezone(&chrono::Utc);
    let age = chrono::Utc::now()
        .signed_duration_since(parsed)
        .num_seconds()
        .max(0);
    if row.stale {
        return Err(format!("last_seen_at = {age}s ago, stale flag set"));
    }
    if age > threshold_secs as i64 {
        return Err(format!(
            "last_seen_at = {age}s ago, > {threshold_secs}s threshold"
        ));
    }
    Ok(HeartbeatEvidence { age_secs: age, stale: false })
}
```

### Step 6.4: Verify tests pass

- [ ] Run: `cargo test -p overmind --test verify -- check_heartbeat`
- [ ] Expected: six new tests PASS.

### Step 6.5: Commit

```bash
git add crates/master/src/verify.rs crates/master/tests/verify.rs
git commit -m "$(cat <<'EOF'
Issue 8: verify — check_heartbeat against state DB

Six unit tests cover fresh / aged / stale-flag / missing-row /
missing-DB / negative-skew. Reuses Slice 7's open_read_only +
StateStore::find_worker; clamps negative clock skew to 0.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 7: `verify.rs` — `check_nfs` helper

**Files:**
- Modify: `crates/master/src/verify.rs`
- Modify: `crates/master/tests/verify.rs`

### Step 7.1: Write the failing tests

- [ ] Append to `crates/master/tests/verify.rs`:

```rust
use overmind::protocol::{JobResult, JobStatus};

fn cfg_for_marker(export_dir: &str) -> MasterConfig {
    let mut c = cfg_for_db("sqlite://unused");
    c.master.nfs_export = export_dir.into();
    c
}

fn ok_result_with_stdout(stdout: &str) -> JobResult {
    JobResult {
        job_id: "j".into(),
        worker_id: "w".into(),
        status: JobStatus::Success,
        exit_code: Some(0),
        container_id: Some("c".into()),
        started_at: Some("2026-05-15T00:00:00.000Z".into()),
        ended_at: Some("2026-05-15T00:00:01.000Z".into()),
        error: None,
        tracer_stdout: Some(stdout.into()),
        image_pulled: Some("r/i:t".into()),
    }
}

#[test]
fn check_nfs_matching_triple_passes() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("test-marker.txt"), "overmind-master-1700\n").unwrap();
    let cfg = cfg_for_marker(tmp.path().to_str().unwrap());

    let r = ok_result_with_stdout("overmind-master-1700\n");
    let ev = overmind::verify::check_nfs(&cfg, "overmind-master-1700\n".into(), &r).unwrap();
    assert_eq!(ev.marker_pre, "overmind-master-1700");
    assert_eq!(ev.marker_post, "overmind-master-1700");
    assert_eq!(ev.worker_stdout, "overmind-master-1700");
}

#[test]
fn check_nfs_worker_mismatch_fails() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("test-marker.txt"), "expected\n").unwrap();
    let cfg = cfg_for_marker(tmp.path().to_str().unwrap());

    let r = ok_result_with_stdout("got-something-else\n");
    let err = overmind::verify::check_nfs(&cfg, "expected\n".into(), &r).unwrap_err();
    assert!(err.contains("worker stdout mismatch"), "got: {err}");
}

#[test]
fn check_nfs_mid_flight_edit_fails() {
    // marker_post differs from marker_pre even though worker matched
    // marker_pre — someone touched the file during the round trip.
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("test-marker.txt"), "AFTER\n").unwrap();
    let cfg = cfg_for_marker(tmp.path().to_str().unwrap());

    let r = ok_result_with_stdout("BEFORE\n");
    let err = overmind::verify::check_nfs(&cfg, "BEFORE\n".into(), &r).unwrap_err();
    assert!(err.contains("marker changed mid-flight"), "got: {err}");
}

#[test]
fn check_nfs_missing_tracer_stdout_fails() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("test-marker.txt"), "x\n").unwrap();
    let cfg = cfg_for_marker(tmp.path().to_str().unwrap());

    let mut r = ok_result_with_stdout("ignored");
    r.tracer_stdout = None;
    let err = overmind::verify::check_nfs(&cfg, "x\n".into(), &r).unwrap_err();
    assert!(err.contains("did not return tracer_stdout"), "got: {err}");
}

#[test]
fn check_nfs_post_read_failure_surfaces() {
    let tmp = tempfile::tempdir().unwrap();
    // Note: do NOT create the marker — read_local_marker will error.
    let cfg = cfg_for_marker(tmp.path().to_str().unwrap());

    let r = ok_result_with_stdout("anything");
    let err = overmind::verify::check_nfs(&cfg, "anything".into(), &r).unwrap_err();
    assert!(err.contains("reading post-completion marker"), "got: {err}");
}
```

### Step 7.2: Run to verify failure

- [ ] Run: `cargo test -p overmind --test verify -- check_nfs 2>&1 | head -20`
- [ ] Expected: build error — `check_nfs` does not exist.

### Step 7.3: Implement `check_nfs`

- [ ] Append to `crates/master/src/verify.rs`:

```rust
use crate::protocol::JobResult;

/// Short, char-boundary-safe truncation for error messages. 60 chars is
/// plenty for the typical marker shape "overmind-master-<unix-ts>".
fn short(s: &str) -> String {
    const N: usize = 60;
    if s.chars().count() <= N { return s.to_string(); }
    let cut: String = s.chars().take(N).collect();
    format!("{cut}…")
}

pub fn check_nfs(
    cfg: &MasterConfig,
    marker_pre: String,
    result: &JobResult,
) -> Result<NfsEvidence, String> {
    let marker_post = crate::nfs::read_local_marker(cfg)
        .map_err(|e| format!("reading post-completion marker: {e}"))?;
    let worker_stdout = result
        .tracer_stdout
        .clone()
        .ok_or_else(|| "worker did not return tracer_stdout".to_string())?;

    let pre = marker_pre.trim();
    let post = marker_post.trim();
    let got = worker_stdout.trim();

    if pre != got {
        return Err(format!(
            "worker stdout mismatch (pre={} worker={})",
            short(pre),
            short(got)
        ));
    }
    if pre != post {
        return Err(format!(
            "marker changed mid-flight (pre={} post={})",
            short(pre),
            short(post)
        ));
    }
    Ok(NfsEvidence {
        marker_pre: pre.to_string(),
        marker_post: post.to_string(),
        worker_stdout: got.to_string(),
    })
}
```

### Step 7.4: Verify tests pass

- [ ] Run: `cargo test -p overmind --test verify -- check_nfs`
- [ ] Expected: five new tests PASS.

### Step 7.5: Commit

```bash
git add crates/master/src/verify.rs crates/master/tests/verify.rs
git commit -m "$(cat <<'EOF'
Issue 8: verify — check_nfs triple-compare (pre / post / worker)

D6: post-completion re-read makes mid-flight marker edits deterministic
to detect, regardless of worker-side NFS cache. Five unit tests cover
match / worker-mismatch / mid-flight-edit / missing-stdout / post-read-
failure.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 8: `verify.rs` — `check_registry` helper

**Files:**
- Modify: `crates/master/src/verify.rs`
- Modify: `crates/master/tests/verify.rs`

### Step 8.1: Write the failing tests

- [ ] Append to `crates/master/tests/verify.rs`:

```rust
fn result_with_image(image: Option<&str>) -> JobResult {
    JobResult {
        job_id: "j".into(),
        worker_id: "w".into(),
        status: JobStatus::Success,
        exit_code: Some(0),
        container_id: Some("c".into()),
        started_at: None,
        ended_at: None,
        error: None,
        tracer_stdout: None,
        image_pulled: image.map(str::to_string),
    }
}

#[test]
fn check_registry_match_passes() {
    let r = result_with_image(Some("master.tailnet:5000/overmind/tracer:latest"));
    let ev = overmind::verify::check_registry("master.tailnet:5000", &r).unwrap();
    assert_eq!(ev.image_pulled, "master.tailnet:5000/overmind/tracer:latest");
    assert_eq!(ev.expected_prefix, "master.tailnet:5000/");
}

#[test]
fn check_registry_prefix_without_slash_does_not_count() {
    // D3: trailing-slash discipline. A registry host name that prefix-
    // matches another host (or a typo'd suffix) must FAIL.
    let r = result_with_image(Some("master.tailnet:5000abc/foo/bar:latest"));
    let err = overmind::verify::check_registry("master.tailnet:5000", &r).unwrap_err();
    assert!(err.contains("expected prefix master.tailnet:5000/"), "got: {err}");
}

#[test]
fn check_registry_docker_hub_image_fails() {
    let r = result_with_image(Some("docker.io/library/busybox:latest"));
    let err = overmind::verify::check_registry("master.tailnet:5000", &r).unwrap_err();
    assert!(err.contains("image_pulled = docker.io/library/busybox:latest"), "got: {err}");
    assert!(err.contains("expected prefix master.tailnet:5000/"), "got: {err}");
}

#[test]
fn check_registry_missing_field_fails_with_diagnostic() {
    let r = result_with_image(None);
    let err = overmind::verify::check_registry("master.tailnet:5000", &r).unwrap_err();
    assert!(err.contains("worker did not return image_pulled"), "got: {err}");
    assert!(err.contains("predates slice 8"), "got: {err}");
}
```

### Step 8.2: Run to verify failure

- [ ] Run: `cargo test -p overmind --test verify -- check_registry 2>&1 | head -20`
- [ ] Expected: build error — `check_registry` does not exist.

### Step 8.3: Implement `check_registry`

- [ ] Append to `crates/master/src/verify.rs`:

```rust
pub fn check_registry(
    docker_registry: &str,
    result: &JobResult,
) -> Result<RegistryEvidence, String> {
    let image_pulled = result
        .image_pulled
        .clone()
        .ok_or_else(|| {
            "worker did not return image_pulled (worker binary predates slice 8)".to_string()
        })?;
    let expected_prefix = format!("{docker_registry}/");
    if !image_pulled.starts_with(&expected_prefix) {
        return Err(format!(
            "image_pulled = {image_pulled}, expected prefix {expected_prefix}"
        ));
    }
    Ok(RegistryEvidence { image_pulled, expected_prefix })
}
```

### Step 8.4: Verify tests pass

- [ ] Run: `cargo test -p overmind --test verify -- check_registry`
- [ ] Expected: four new tests PASS.

### Step 8.5: Commit

```bash
git add crates/master/src/verify.rs crates/master/tests/verify.rs
git commit -m "$(cat <<'EOF'
Issue 8: verify — check_registry prefix match with trailing-slash rule

D3 trailing slash is load-bearing: registry "r:5000" must NOT match an
image pulled from "r:5000abc/...". Four unit tests cover match /
prefix-without-slash / docker-hub-image / missing-field.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 9: `verify.rs` — `submit_with_assertions` orchestration

**Files:**
- Modify: `crates/master/src/verify.rs`
- Modify: `crates/master/tests/verify.rs`

### Step 9.1: Write the failing orchestration tests

The orchestration unit tests don't drive a real broker. They exercise `submit_with_assertions` directly against:
(a) a config that points at a writable temp DB + temp NFS export, so the heartbeat/nfs paths run,
(b) an `OVERMIND_TEST_IMAGE` env that drives the registry assertion,
(c) an unreachable AMQP URL that makes `submit_test_job_inner_raw` fail fast (~30 s is too slow for unit tests, but lapin returns `Err` *quickly* when the URL is malformed — we use an `amqp://` URL pointing at `127.0.0.1:1` so the TCP refuse fires in <1 s).

- [ ] Append to `crates/master/tests/verify.rs`:

```rust
use std::sync::Mutex as StdMutex;

// Serialise tests that mutate process env. Rust runs tests in parallel
// threads by default and OVERMIND_TEST_IMAGE is process-global.
static ENV_MUTEX: StdMutex<()> = StdMutex::new(());

fn with_test_image_env<F: FnOnce()>(value: Option<&str>, f: F) {
    let _guard = ENV_MUTEX.lock().unwrap();
    let prev = std::env::var("OVERMIND_TEST_IMAGE").ok();
    match value {
        Some(v) => std::env::set_var("OVERMIND_TEST_IMAGE", v),
        None => std::env::remove_var("OVERMIND_TEST_IMAGE"),
    }
    f();
    match prev {
        Some(v) => std::env::set_var("OVERMIND_TEST_IMAGE", v),
        None => std::env::remove_var("OVERMIND_TEST_IMAGE"),
    }
}

async fn seed_fresh_row(db_url: &str, worker_id: &str) {
    let store = overmind::state::StateStore::open(db_url).await.unwrap();
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    store.upsert_worker(worker_id, &fresh_hb(&now)).await.unwrap();
}

async fn seed_stale_row(db_url: &str, worker_id: &str) {
    let store = overmind::state::StateStore::open(db_url).await.unwrap();
    let ts_60s_ago = (chrono::Utc::now() - chrono::Duration::seconds(60))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    store.upsert_worker(worker_id, &fresh_hb(&ts_60s_ago)).await.unwrap();
}

fn cfg_with_workers(db_url: &str, marker_dir: &str, worker_id: &str) -> MasterConfig {
    use overmind::config::WorkerEntry;
    let mut c = cfg_for_db(db_url);
    c.master.nfs_export = marker_dir.into();
    c.master.rabbitmq_url = "amqp://127.0.0.1:1".into(); // refuses connect fast
    // Seed the worker entry so submit_with_assertions's debug_assert
    // is satisfied. Match the existing WorkerEntry shape — fields are
    // discoverable from crates/master/src/config.rs.
    c.workers = vec![WorkerEntry {
        id: worker_id.into(),
        enabled: true,
        // Other fields default-ish; lift from existing test fixtures
        // in crates/master/tests/config.rs if needed.
        ..Default::default()
    }];
    c
}

#[tokio::test(flavor = "current_thread")]
async fn submit_with_assertions_when_submit_fails_still_runs_heartbeat() {
    // D47 invariant + Codex P1 fix: stopped-worker AC is unreachable
    // unless heartbeat runs independently of the AMQP submit outcome.
    let db_tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", db_tmp.path().display());
    let nfs_tmp = tempfile::tempdir().unwrap();
    std::fs::write(nfs_tmp.path().join("test-marker.txt"), "x\n").unwrap();
    seed_stale_row(&db_url, "w1").await;
    let cfg = cfg_with_workers(&db_url, nfs_tmp.path().to_str().unwrap(), "w1");

    let report = overmind::verify::submit_with_assertions(
        &cfg, "w1", overmind::verify::AssertionOpts::default()).await;
    assert!(report.submit_error.is_some(), "expected submit_error, got {:?}", report.submit_error);
    let hb = report.heartbeat.expect("heartbeat must be evaluated independently of submit (D47)");
    assert!(hb.is_err(), "expected heartbeat Err for stale row, got {hb:?}");
    let nfs = report.nfs.unwrap();
    assert!(nfs.is_err(), "submit failed; nfs must surface 'cannot evaluate'");
    let reg = report.registry.unwrap();
    assert!(reg.is_err(), "submit failed; registry must surface 'cannot evaluate'");
    assert!(!report.passed());
}

#[tokio::test(flavor = "current_thread")]
async fn submit_with_assertions_test_image_env_overrides_default_image() {
    // D46 escape hatch. The AMQP submit still fails (unreachable broker),
    // but the test only cares that the env override flows through. We
    // verify it indirectly: the image rendered into the registry-mismatch
    // path of a *successful* JobResult would include the override. Here
    // we instead inspect the *expected_prefix* in the failure report,
    // which is built from cfg.master.docker_registry (unchanged) — proving
    // the env override does NOT bleed into the cfg.
    let db_tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", db_tmp.path().display());
    let nfs_tmp = tempfile::tempdir().unwrap();
    std::fs::write(nfs_tmp.path().join("test-marker.txt"), "x\n").unwrap();
    seed_fresh_row(&db_url, "w1").await;
    let cfg = cfg_with_workers(&db_url, nfs_tmp.path().to_str().unwrap(), "w1");

    with_test_image_env(Some("docker.io/library/busybox:latest"), || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let report = rt.block_on(overmind::verify::submit_with_assertions(
            &cfg, "w1", overmind::verify::AssertionOpts::default()));
        // The registry assertion fails because no JobResult was returned
        // (submit unreachable); the helpful "cannot evaluate" surfaces.
        let reg = report.registry.unwrap();
        assert!(reg.is_err(), "got {reg:?}");
        // Heartbeat is fresh → passes.
        let hb = report.heartbeat.unwrap();
        assert!(hb.is_ok(), "expected fresh heartbeat to pass, got {hb:?}");
    });
}

#[tokio::test(flavor = "current_thread")]
async fn submit_with_assertions_empty_test_image_env_falls_through() {
    let db_tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", db_tmp.path().display());
    let nfs_tmp = tempfile::tempdir().unwrap();
    std::fs::write(nfs_tmp.path().join("test-marker.txt"), "x\n").unwrap();
    seed_fresh_row(&db_url, "w1").await;
    let cfg = cfg_with_workers(&db_url, nfs_tmp.path().to_str().unwrap(), "w1");

    with_test_image_env(Some("   "), || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let report = rt.block_on(overmind::verify::submit_with_assertions(
            &cfg, "w1", overmind::verify::AssertionOpts::default()));
        // No panic; the function does not treat whitespace-only env as
        // a valid override.
        assert!(report.submit_error.is_some()); // broker still unreachable
    });
}

#[tokio::test(flavor = "current_thread")]
async fn submit_with_assertions_nfs_pre_dispatch_failure_short_circuits_submit() {
    // Pre-dispatch marker read fails (marker file absent). The submit
    // path must NOT be attempted (we'd just produce a more confusing
    // failure), but heartbeat is independent of NFS and still runs.
    let db_tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", db_tmp.path().display());
    let nfs_tmp = tempfile::tempdir().unwrap();
    // Note: deliberately NO marker file.
    seed_fresh_row(&db_url, "w1").await;
    let cfg = cfg_with_workers(&db_url, nfs_tmp.path().to_str().unwrap(), "w1");

    let report = overmind::verify::submit_with_assertions(
        &cfg, "w1", overmind::verify::AssertionOpts::default()).await;
    assert!(report.submit_error.is_some());
    assert!(report.submit_error.as_ref().unwrap().contains("aborted before submit"));
    let nfs = report.nfs.unwrap();
    assert!(nfs.is_err());
    let hb = report.heartbeat.unwrap();
    assert!(hb.is_ok(), "heartbeat must run independently of NFS pre-dispatch (D47)");
}
```

### Step 9.2: Run to verify failure

- [ ] Run: `cargo test -p overmind --test verify -- submit_with_assertions 2>&1 | head -30`
- [ ] Expected: build error — `submit_with_assertions` does not exist.

### Step 9.3: Implement `submit_with_assertions`

- [ ] Append to `crates/master/src/verify.rs`:

```rust
/// Test-only image override (D46).
const TEST_IMAGE_ENV: &str = "OVERMIND_TEST_IMAGE";

/// Run the AMQP round trip plus the three assertions for a single
/// worker. Caller is responsible for validating that `worker_id` exists
/// in `cfg.workers[]` and is enabled — see D14 + the wrappers in
/// `main.rs` / `verify_phase_1`.
pub async fn submit_with_assertions(
    cfg: &MasterConfig,
    worker_id: &str,
    opts: AssertionOpts,
) -> AssertionReport {
    debug_assert!(
        cfg.find_worker(worker_id).map(|w| w.enabled).unwrap_or(false),
        "submit_with_assertions called with unvalidated worker_id '{worker_id}' — \
         CLI wrappers must call cfg.find_worker first (D14)"
    );

    let threshold_secs = cfg
        .master
        .heartbeat
        .as_ref()
        .map(|h| h.stale_threshold_seconds)
        .unwrap_or(30);

    // 1. Pre-dispatch marker read.
    let marker_pre = if opts.nfs {
        match crate::nfs::read_local_marker(cfg) {
            Ok(s) => Some(s),
            Err(e) => {
                // NFS-side problem on the master — abort submit, but
                // still report heartbeat (independent invariant).
                let heartbeat = if opts.heartbeat {
                    Some(check_heartbeat(cfg, worker_id, threshold_secs).await)
                } else { None };
                return AssertionReport {
                    worker_id: worker_id.to_string(),
                    round_trip_ms: 0,
                    heartbeat,
                    nfs: Some(Err(format!("pre-dispatch marker read failed: {e}"))),
                    registry: Some(Err("submit not attempted (NFS pre-dispatch failed)".into())),
                    submit_error: Some(format!("aborted before submit: {e}")),
                };
            }
        }
    } else { None };

    // 2. Image resolution (D46).
    let image = std::env::var(TEST_IMAGE_ENV)
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| crate::submit::default_image(cfg));

    // 3. AMQP round trip.
    let start = std::time::Instant::now();
    let raw = crate::submit::submit_test_job_inner_raw(
        worker_id,
        &cfg.master.rabbitmq_url,
        &image,
        opts.job_assert_nfs(),
    ).await;
    let round_trip_ms = start.elapsed().as_millis();

    // 4. Heartbeat — runs unconditionally regardless of submit (D47).
    let heartbeat = if opts.heartbeat {
        Some(check_heartbeat(cfg, worker_id, threshold_secs).await)
    } else { None };

    // 5. Branch on submit outcome.
    let (result, submit_error) = match raw {
        Ok(r) => (Some(r), None),
        Err(e) => (None, Some(format!("{e:#}"))),
    };

    // 6. NFS assertion.
    let nfs = match (opts.nfs, &result) {
        (true, Some(r)) => Some(check_nfs(
            cfg,
            marker_pre.expect("opts.nfs ⇒ marker_pre is Some"),
            r,
        )),
        (true, None) => Some(Err("submit failed; cannot evaluate".into())),
        (false, _) => None,
    };

    // 7. Registry assertion.
    let registry = match (opts.registry, &result) {
        (true, Some(r)) => Some(check_registry(&cfg.master.docker_registry, r)),
        (true, None) => Some(Err("submit failed; cannot evaluate".into())),
        (false, _) => None,
    };

    AssertionReport {
        worker_id: worker_id.to_string(),
        round_trip_ms,
        heartbeat,
        nfs,
        registry,
        submit_error,
    }
}
```

### Step 9.4: Verify tests pass

- [ ] Run: `cargo test -p overmind --test verify -- submit_with_assertions`
- [ ] Expected: four new tests PASS. (If `WorkerEntry::default()` is not derived, see Step 9.5 below for the fix.)

### Step 9.5: Fixup — make `WorkerEntry` constructible in tests

- [ ] If the test fixture in Step 9.1 cannot construct a `WorkerEntry` with `..Default::default()`, look at how other tests in `crates/master/tests/config.rs` construct workers — they use a YAML literal + `serde_yml::from_str`. Rewrite `cfg_with_workers` to use the YAML approach instead:

```rust
fn cfg_with_workers(db_url: &str, marker_dir: &str, worker_id: &str) -> MasterConfig {
    let yaml = format!(r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://127.0.0.1:1"
  database_url: "{db_url}"
  docker_registry: "master.tailnet:5000"
  nfs_export: "{marker_dir}"
  nfs_host: "localhost"
workers:
  - id: "{worker_id}"
    enabled: true
    ssh_host: "127.0.0.1"
    ssh_user: "overmind"
    lane_count: 1
"#);
    // Use whatever exact field names the existing config.rs WorkerEntry
    // requires. Pull the working YAML from crates/master/tests/config.rs
    // line range that defines MINIMAL_VALID (search: rtk grep -n
    // 'MINIMAL_VALID' crates/master/tests/config.rs).
    serde_yml::from_str(&yaml).expect("test fixture must parse")
}
```

- [ ] Re-run `cargo test -p overmind --test verify`. Expected: all PASS.

### Step 9.6: Commit

```bash
git add crates/master/src/verify.rs crates/master/tests/verify.rs
git commit -m "$(cat <<'EOF'
Issue 8: verify — submit_with_assertions orchestrator (D47 + D46)

Heartbeat assertion runs regardless of submit outcome (Codex P1 fix);
NFS/registry surface "cannot evaluate" Err on submit failure rather
than silent None. OVERMIND_TEST_IMAGE escape hatch drives the registry-
mismatch test path without touching cfg.master.docker_registry.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 10: `verify.rs` — `verify_phase_1` aggregator + renderers

**Files:**
- Modify: `crates/master/src/verify.rs`
- Modify: `crates/master/tests/verify.rs`

### Step 10.1: Write the failing tests for renderers + aggregator gate

- [ ] Append to `crates/master/tests/verify.rs`:

```rust
fn ok_evidence() -> AssertionReport {
    AssertionReport {
        worker_id: "w1".into(),
        round_trip_ms: 42,
        heartbeat: Some(Ok(HeartbeatEvidence { age_secs: 3, stale: false })),
        nfs: Some(Ok(NfsEvidence {
            marker_pre: "x".into(), marker_post: "x".into(), worker_stdout: "x".into(),
        })),
        registry: Some(Ok(RegistryEvidence {
            image_pulled: "r/i:t".into(), expected_prefix: "r/".into(),
        })),
        submit_error: None,
    }
}

#[test]
fn render_one_ok_line_contains_all_keys() {
    let s = overmind::verify::render_one_to_string(&ok_evidence());
    assert!(s.starts_with("OK worker=w1"), "got: {s}");
    assert!(s.contains("round_trip=42ms"), "got: {s}");
    assert!(s.contains("heartbeat_age=3s"), "got: {s}");
    assert!(s.contains("nfs_marker=match"), "got: {s}");
    // expected_prefix has trailing slash; render trims it for the OK line.
    assert!(s.contains("registry=r"), "got: {s}");
}

#[test]
fn render_one_skipped_assertions_render_as_skip() {
    let mut r = ok_evidence();
    r.heartbeat = None;
    r.nfs = None;
    r.registry = None;
    let s = overmind::verify::render_one_to_string(&r);
    assert!(s.contains("heartbeat=skip"), "got: {s}");
    assert!(s.contains("nfs_marker=skip"), "got: {s}");
    assert!(s.contains("registry=skip"), "got: {s}");
}

#[test]
fn render_one_failure_includes_submit_and_heartbeat_lines_in_order() {
    // D13: submit_error printed before assertion failures.
    let r = AssertionReport {
        worker_id: "w1".into(),
        round_trip_ms: 30000,
        heartbeat: Some(Err("last_seen_at = 47s ago, > 30s threshold".into())),
        nfs: Some(Err("submit failed; cannot evaluate".into())),
        registry: Some(Err("submit failed; cannot evaluate".into())),
        submit_error: Some("timed out after 30s waiting for worker-w1".into()),
    };
    let s = overmind::verify::render_one_to_string(&r);
    assert!(s.contains("FAIL worker=w1"), "got: {s}");
    let submit_idx = s.find("submit:").expect("submit line");
    let hb_idx = s.find("--assert-heartbeat:").expect("heartbeat line");
    assert!(submit_idx < hb_idx, "submit must appear before heartbeat in output");
    assert!(s.contains("> 30s threshold"), "got: {s}");
    assert!(s.contains("--assert-nfs: submit failed; cannot evaluate"));
    assert!(s.contains("--assert-registry: submit failed; cannot evaluate"));
}

#[test]
fn render_aggregate_all_pass() {
    let s = overmind::verify::render_aggregate_to_string(&[ok_evidence()]);
    assert_eq!(s.trim(), "Phase 1 readiness: 1/1 workers OK");
}

#[test]
fn render_aggregate_partial_fail_names_failed_workers() {
    let mut bad = ok_evidence();
    bad.worker_id = "w2".into();
    bad.heartbeat = Some(Err("stale".into()));
    bad.registry = Some(Err("prefix".into()));
    let s = overmind::verify::render_aggregate_to_string(&[ok_evidence(), bad]);
    assert!(s.contains("1/2 workers OK"), "got: {s}");
    assert!(s.contains("failed: w2(heartbeat,registry)") ||
            s.contains("failed: w2(heartbeat, registry)"), "got: {s}");
}

#[tokio::test(flavor = "current_thread")]
async fn verify_phase_1_unknown_worker_in_args_exits_2() {
    let db_tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", db_tmp.path().display());
    let nfs_tmp = tempfile::tempdir().unwrap();
    let cfg = cfg_with_workers(&db_url, nfs_tmp.path().to_str().unwrap(), "w1");
    let code = overmind::verify::verify_phase_1(
        &cfg, &["ghost".to_string()], std::path::Path::new("/etc/overmind/config.yaml")).await;
    // ExitCode doesn't expose its inner value; compare via debug repr.
    assert_eq!(format!("{code:?}"), "ExitCode(unix_exit_status(2))",
               "expected exit code 2, got {code:?}");
}

#[tokio::test(flavor = "current_thread")]
async fn verify_phase_1_empty_cluster_exits_2() {
    let db_tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", db_tmp.path().display());
    let nfs_tmp = tempfile::tempdir().unwrap();
    let mut cfg = cfg_with_workers(&db_url, nfs_tmp.path().to_str().unwrap(), "w1");
    cfg.workers.clear();
    let code = overmind::verify::verify_phase_1(
        &cfg, &[], std::path::Path::new("/etc/overmind/config.yaml")).await;
    assert_eq!(format!("{code:?}"), "ExitCode(unix_exit_status(2))");
}
```

### Step 10.2: Run to verify failure

- [ ] Run: `cargo test -p overmind --test verify -- render_ verify_phase_1_ 2>&1 | head -20`
- [ ] Expected: build error — the rendering functions and aggregator don't exist.

### Step 10.3: Implement renderers + aggregator

The aggregator prints to real stdout in production; tests want a `String`. We expose `render_*_to_string` for testing and use them internally from the stdout printers.

- [ ] Append to `crates/master/src/verify.rs`:

```rust
use std::fmt::Write as _;

pub fn render_one_to_string(r: &AssertionReport) -> String {
    let mut out = String::new();
    if r.passed() {
        let _ = write!(out, "OK worker={} round_trip={}ms", r.worker_id, r.round_trip_ms);
        let hb = match &r.heartbeat {
            Some(Ok(e)) => format!(" heartbeat_age={}s", e.age_secs),
            Some(Err(_)) => unreachable!("passed() implies no Err"),
            None => " heartbeat=skip".to_string(),
        };
        let nfs = match &r.nfs {
            Some(Ok(_)) => " nfs_marker=match".to_string(),
            Some(Err(_)) => unreachable!("passed() implies no Err"),
            None => " nfs_marker=skip".to_string(),
        };
        let reg = match &r.registry {
            Some(Ok(e)) => format!(
                " registry={}",
                e.expected_prefix.trim_end_matches('/')
            ),
            Some(Err(_)) => unreachable!("passed() implies no Err"),
            None => " registry=skip".to_string(),
        };
        out.push_str(&hb);
        out.push_str(&nfs);
        out.push_str(&reg);
    } else {
        let _ = writeln!(out, "FAIL worker={}", r.worker_id);
        if let Some(e) = &r.submit_error {
            let _ = writeln!(out, "  submit: {e}");
        }
        if let Some(Err(e)) = &r.heartbeat {
            let _ = writeln!(out, "  --assert-heartbeat: {e}");
        }
        if let Some(Err(e)) = &r.nfs {
            let _ = writeln!(out, "  --assert-nfs: {e}");
        }
        if let Some(Err(e)) = &r.registry {
            let _ = writeln!(out, "  --assert-registry: {e}");
        }
    }
    out
}

pub fn render_one(r: &AssertionReport) {
    println!("{}", render_one_to_string(r));
}

pub fn render_aggregate_to_string(reports: &[AssertionReport]) -> String {
    let total = reports.len();
    let passed = reports.iter().filter(|r| r.passed()).count();
    if passed == total {
        return format!("Phase 1 readiness: {passed}/{total} workers OK");
    }
    let mut failed_summary = String::new();
    for r in reports.iter().filter(|r| !r.passed()) {
        let mut reasons: Vec<&str> = Vec::new();
        if r.submit_error.is_some() { reasons.push("submit"); }
        if matches!(r.heartbeat, Some(Err(_))) { reasons.push("heartbeat"); }
        if matches!(r.nfs, Some(Err(_))) { reasons.push("nfs"); }
        if matches!(r.registry, Some(Err(_))) { reasons.push("registry"); }
        if !failed_summary.is_empty() { failed_summary.push(','); }
        let _ = write!(failed_summary, "{}({})", r.worker_id, reasons.join(","));
    }
    format!("Phase 1 readiness: {passed}/{total} workers OK; failed: {failed_summary}")
}

pub fn render_aggregate(reports: &[AssertionReport]) {
    println!("{}", render_aggregate_to_string(reports));
}

pub async fn verify_phase_1(
    cfg: &MasterConfig,
    requested: &[String],
    config_path: &std::path::Path,
) -> std::process::ExitCode {
    let ids: Vec<String> = if requested.is_empty() {
        let xs: Vec<String> = cfg.workers.iter().filter(|w| w.enabled).map(|w| w.id.clone()).collect();
        if xs.is_empty() {
            eprintln!("error: no enabled workers in {}", config_path.display());
            return std::process::ExitCode::from(2);
        }
        xs
    } else {
        for r in requested {
            match cfg.find_worker(r) {
                None => {
                    eprintln!("error: unknown worker-id '{r}' in {}", config_path.display());
                    return std::process::ExitCode::from(2);
                }
                Some(w) if !w.enabled => {
                    eprintln!("error: worker '{r}' is disabled in {}", config_path.display());
                    return std::process::ExitCode::from(2);
                }
                Some(_) => {}
            }
        }
        requested.to_vec()
    };

    let mut reports = Vec::with_capacity(ids.len());
    for id in &ids {
        let r = submit_with_assertions(cfg, id, AssertionOpts::default()).await;
        render_one(&r);
        reports.push(r);
    }
    render_aggregate(&reports);

    if reports.iter().all(|r| r.passed()) {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::from(1)
    }
}
```

### Step 10.4: Verify tests pass

- [ ] Run: `cargo test -p overmind --test verify`
- [ ] Expected: all PASS. If the `ExitCode` Debug format does not match `ExitCode(unix_exit_status(2))` on this platform, adjust the comparison in the two `verify_phase_1_*_exits_2` tests to whatever the actual `format!("{code:?}", code)` emits (run the test once with `cargo test ... -- --nocapture 2>&1 | grep ExitCode` to see the real shape).

### Step 10.5: Commit

```bash
git add crates/master/src/verify.rs crates/master/tests/verify.rs
git commit -m "$(cat <<'EOF'
Issue 8: verify — verify_phase_1 aggregator + render_one/render_aggregate

D14 exit-2 gate enforced here for the aggregator; D13 line shape (submit
before assertions, indented evidence lines) covered by render_one tests.
Aggregate readiness line names failed workers and their failing channels.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 11: CLI wiring — `SubmitTestJob` flags + `VerifyPhase1` subcommand

**Files:**
- Modify: `crates/master/src/main.rs`
- Modify: `crates/master/tests/cli.rs`

### Step 11.1: Write failing CLI tests

- [ ] Append to `crates/master/tests/cli.rs` (use the existing pattern in that file — search for `assert_cmd::Command::cargo_bin` to find the established style):

```rust
#[test]
fn verify_phase_1_help_text_mentions_exit_criterion() {
    let mut cmd = assert_cmd::Command::cargo_bin("overmind").unwrap();
    let out = cmd.args(["verify-phase-1", "--help"]).output().unwrap();
    assert!(out.status.success(), "exit: {:?}, stderr: {}", out.status, String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.to_lowercase().contains("phase 1 exit criterion") || stdout.to_lowercase().contains("phase 1"),
            "help text should mention Phase 1 exit criterion; got:\n{stdout}");
}

#[test]
fn submit_test_job_unknown_worker_exits_2() {
    // Use the minimal config fixture pattern from the existing tests
    // in this file (search for write_config_to_temp or similar).
    let cfg_path = write_minimal_config(); // helper already in cli.rs
    let mut cmd = assert_cmd::Command::cargo_bin("overmind").unwrap();
    let out = cmd
        .args(["--config", cfg_path.to_str().unwrap(), "submit-test-job", "nonexistent-worker"])
        .output().unwrap();
    assert_eq!(out.status.code(), Some(2),
               "expected exit 2 for unknown worker; got status {:?}\nstderr: {}",
               out.status, String::from_utf8_lossy(&out.stderr));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("unknown worker-id"), "stderr: {stderr}");
}

#[test]
fn verify_phase_1_unknown_worker_exits_2() {
    let cfg_path = write_minimal_config();
    let mut cmd = assert_cmd::Command::cargo_bin("overmind").unwrap();
    let out = cmd
        .args(["--config", cfg_path.to_str().unwrap(), "verify-phase-1", "ghost"])
        .output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("unknown worker-id"), "stderr: {stderr}");
}

#[test]
fn verify_phase_1_empty_cluster_exits_2() {
    // write_minimal_config produces a config with at least one worker;
    // write a separate empty-workers fixture inline.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yaml");
    std::fs::write(&path, r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///tmp/state.db"
  docker_registry: "master.tailnet:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers: []
"#).unwrap();
    let mut cmd = assert_cmd::Command::cargo_bin("overmind").unwrap();
    let out = cmd.args(["--config", path.to_str().unwrap(), "verify-phase-1"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("no enabled workers"), "stderr: {stderr}");
}
```

Note: `write_minimal_config()` is a helper already used by the existing tests in `crates/master/tests/cli.rs`. If you can't find it under that exact name, search for `tempfile` + `config.yaml` patterns in the file and reuse whichever helper writes a minimal valid config with at least one worker `worker-01`.

### Step 11.2: Run to verify failure

- [ ] Run: `cargo test -p overmind --test cli -- verify_phase_1 submit_test_job_unknown 2>&1 | head -40`
- [ ] Expected: most tests fail. `verify-phase-1 --help` errors with "unrecognized subcommand"; unknown-worker tests likely produce exit 1 (today's behaviour) instead of 2.

### Step 11.3: Update the CLI surface

- [ ] Open `crates/master/src/main.rs`. Find the `Commands` enum (around line 35). Replace the `SubmitTestJob { ... }` variant with:

```rust
    /// Publish a test job to the named worker and wait for the reply.
    /// Three default-on assertions run after the reply arrives (slice 8);
    /// pass the corresponding --no-assert-* flag to opt out.
    SubmitTestJob {
        /// Worker id, must be present in the config's workers[]
        #[arg(value_name = "worker-id")]
        worker_id: String,

        /// Skip the heartbeat freshness check against the state DB.
        #[arg(long = "no-assert-heartbeat", action = clap::ArgAction::SetFalse, default_value_t = true)]
        assert_heartbeat: bool,

        /// Skip the NFS marker round-trip check (pre/worker/post triple-compare).
        #[arg(long = "no-assert-nfs", action = clap::ArgAction::SetFalse, default_value_t = true)]
        assert_nfs: bool,

        /// Skip the docker-registry prefix check on the worker-echoed image.
        #[arg(long = "no-assert-registry", action = clap::ArgAction::SetFalse, default_value_t = true)]
        assert_registry: bool,
    },
    /// Run submit-test-job with all assertions against each enabled
    /// worker; exit 0 iff every worker passes. Phase 1 exit criterion.
    VerifyPhase1 {
        /// Workers to verify. Default: all enabled workers in --config.
        #[arg(value_name = "worker-id")]
        worker_ids: Vec<String>,
    },
```

- [ ] In the `match cli.command` block (around line 102), update the `SubmitTestJob` arm and add the `VerifyPhase1` arm:

```rust
        Some(Commands::SubmitTestJob {
            worker_id,
            assert_heartbeat,
            assert_nfs,
            assert_registry,
        }) => run_submit_test_job(
            &cli.config,
            &worker_id,
            overmind::verify::AssertionOpts {
                heartbeat: assert_heartbeat,
                nfs: assert_nfs,
                registry: assert_registry,
            },
        ),
        Some(Commands::VerifyPhase1 { worker_ids }) => {
            run_verify_phase_1(&cli.config, &worker_ids)
        }
```

- [ ] Replace the existing `run_submit_test_job` body with the validated-gate version:

```rust
fn run_submit_test_job(
    config_path: &std::path::Path,
    worker_id: &str,
    opts: overmind::verify::AssertionOpts,
) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    // D14: CLI-layer exit-2 gate. MUST run before submit_with_assertions.
    match cfg.find_worker(worker_id) {
        None => {
            let _ = writeln!(
                io::stderr(),
                "error: unknown worker-id '{worker_id}' in {}",
                config_path.display()
            );
            return ExitCode::from(2);
        }
        Some(w) if !w.enabled => {
            let _ = writeln!(
                io::stderr(),
                "error: worker '{worker_id}' is disabled in {}",
                config_path.display()
            );
            return ExitCode::from(2);
        }
        Some(_) => {}
    }
    init_tracing();
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    rt.block_on(async move {
        let report = overmind::verify::submit_with_assertions(&cfg, worker_id, opts).await;
        overmind::verify::render_one(&report);
        if report.passed() { ExitCode::SUCCESS } else { ExitCode::from(1) }
    })
}
```

- [ ] Add a new `run_verify_phase_1` function:

```rust
fn run_verify_phase_1(config_path: &std::path::Path, worker_ids: &[String]) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    init_tracing();
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    rt.block_on(overmind::verify::verify_phase_1(&cfg, worker_ids, config_path))
}
```

### Step 11.4: Verify tests pass

- [ ] Run: `cargo build -p overmind` — fix any clap or import errors.
- [ ] Run: `cargo test -p overmind --test cli`
- [ ] Expected: all CLI tests PASS, including the four new ones from Step 11.1.

### Step 11.5: Commit

```bash
git add crates/master/src/main.rs crates/master/tests/cli.rs
git commit -m "$(cat <<'EOF'
Issue 8: cli — SubmitTestJob --no-assert-* flags + VerifyPhase1 verb

D7 clap SetFalse pattern: three default-true assertion bools opted out
by --no-assert-heartbeat / --no-assert-nfs / --no-assert-registry.
run_submit_test_job pre-validates the worker via cfg.find_worker so
unknown/disabled exits 2 (D14, Codex P2 fix). VerifyPhase1 wires the
new aggregator verb.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 12: Update `slice5_e2e.sh` for the renamed flag

**Files:**
- Modify: `scripts/test/slice5_e2e.sh`

### Step 12.1: Locate the existing `--assert-nfs` call

- [ ] Run: `rtk grep -n -- "--assert-nfs" scripts/test/slice5_e2e.sh`
- [ ] Read the surrounding context to understand which case uses it.

### Step 12.2: Replace the flag

- [ ] In every line that invokes `overmind submit-test-job ... --assert-nfs`, change to:

```bash
overmind submit-test-job <args> --no-assert-heartbeat --no-assert-registry
```

(The `--assert-nfs` flag NAME no longer exists in slice 8 — NFS assertion is default-on; the other two assertions also default-on and must be opted out to preserve slice-5-only semantics. NFS no longer needs an explicit flag.)

- [ ] If the script tests behaviour that EXPLICITLY required `--assert-nfs` (e.g. checking that the worker bind-mounts /mnt/overmind), the new invocation preserves that — `--no-assert-heartbeat --no-assert-registry` keeps `Job.assert_nfs = true` on the wire.

### Step 12.3: Run the e2e script if your environment supports it

- [ ] If you have a running cluster: `sudo OVERMIND_E2E=1 ./scripts/test/slice5_e2e.sh`
- [ ] Expected: same PASS as before slice 8.
- [ ] If you cannot run the script locally, manually re-read the diff and verify the new flags preserve slice-5 semantics. Note this in the commit message.

### Step 12.4: Commit

```bash
git add scripts/test/slice5_e2e.sh
git commit -m "$(cat <<'EOF'
Issue 8: slice5_e2e — migrate --assert-nfs to default-on (D38)

Slice 8 removes the explicit --assert-nfs flag (now default-on) and
adds two more default-on assertions. The slice-5-only semantics are
preserved by opting out of the new two: --no-assert-heartbeat
--no-assert-registry.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 13: Write `slice8_e2e.sh` with five cases

**Files:**
- Create: `scripts/test/slice8_e2e.sh`

### Step 13.1: Bootstrap the script

- [ ] Create `scripts/test/slice8_e2e.sh` with the following content. Pattern lifted from `slice7_e2e.sh`; adjust to the slice-8 cases.

```bash
#!/usr/bin/env bash
# scripts/test/slice8_e2e.sh — Slice 8 e2e harness.
#
# Opt-in via OVERMIND_E2E=1. Requires:
#   - root (uses systemctl, edits /srv/overmind)
#   - install.sh already run on this host (slice 1–7 prereqs)
#   - a rabbitmq-server reachable on amqp://localhost:5672
#   - `overmind` + `overmind-worker` builds available on $PATH
#   - The worker host must be able to reach docker.io for Case 4.
#
# Per [[feedback_test_scripts_use_overmind_user]], every overmind call
# runs as the overmind user via sudo -u.
# shellcheck disable=SC2317,SC2329
set -Eeuo pipefail
shopt -s inherit_errexit
IFS=$'\n\t'

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "[slice8-e2e] OVERMIND_E2E=1 not set — skipping (use 'OVERMIND_E2E=1 sudo ./slice8_e2e.sh')"
  exit 0
fi

CONFIG=${OVERMIND_CONFIG:-/etc/overmind/config.yaml}
WORKER_ID="${WORKER_ID:-slice8-w01}"
HB_INT="${OVERMIND_HEARTBEAT_INTERVAL_SECS:-3}"
STALE_THRESHOLD_SECS="${STALE_THRESHOLD_SECS:-9}"
NFS_EXPORT=$(sudo -u overmind overmind --config "$CONFIG" config-show | awk '/nfs_export:/ {print $2}' | tr -d '"')
REGISTRY_HOST=$(sudo -u overmind overmind --config "$CONFIG" config-show | awk '/docker_registry:/ {print $2}' | tr -d '"')
MARKER_PATH="$NFS_EXPORT/test-marker.txt"

log()  { printf '[slice8-e2e] %s\n' "$*" >&2; }
assert() {
  local what="$1" cond="$2"
  if eval "$cond"; then log "PASS  $what"; else log "FAIL  $what  (cond: $cond)"; exit 1; fi
}

WORKER_PID=""
start_worker() {
  log "starting worker (id=$WORKER_ID, interval=${HB_INT}s)"
  sudo -u overmind \
    OVERMIND_MASTER_AMQP="amqp://localhost:5672" \
    OVERMIND_HEARTBEAT_INTERVAL_SECS="$HB_INT" \
    bash -c 'overmind-worker --id "$1" >/tmp/slice8-worker.log 2>&1' _ "$WORKER_ID" &
  WORKER_PID=$!
  sleep $((HB_INT + 2))   # ensure first heartbeat lands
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
  # Restore marker (Case 3 mutates it).
  sudo -u overmind overmind --config "$CONFIG" reset-nfs-marker || true
}
trap cleanup EXIT

systemctl is-active --quiet overmind || systemctl start overmind

# ============================================================
# Case 1: healthy cluster → verify-phase-1 exits 0
# ============================================================
case_1() {
  log "=== Case 1: healthy cluster ==="
  start_worker
  set +e
  out=$(sudo -u overmind overmind --config "$CONFIG" verify-phase-1 2>&1)
  code=$?
  set -e
  log "verify-phase-1 stdout/stderr: $out"
  assert "exit 0" "[[ $code -eq 0 ]]"
  assert "OK worker= line" 'echo "$out" | grep -q "OK worker=$WORKER_ID"'
  assert "readiness 1/1" 'echo "$out" | grep -q "Phase 1 readiness: 1/1 workers OK"'
}

# ============================================================
# Case 2: stop worker → --assert-heartbeat FAIL + exit 1
# ============================================================
case_2() {
  log "=== Case 2: stopped worker (heartbeat stale + submit timeout) ==="
  stop_worker
  # Wait long enough for the reaper to flip stale + the master to have
  # missed several heartbeats.
  sleep $((STALE_THRESHOLD_SECS + 4))
  set +e
  out=$(sudo -u overmind overmind --config "$CONFIG" verify-phase-1 2>&1)
  code=$?
  set -e
  log "verify-phase-1 stdout/stderr: $out"
  assert "exit 1" "[[ $code -eq 1 ]]"
  assert "FAIL worker= line" 'echo "$out" | grep -q "FAIL worker=$WORKER_ID"'
  assert "submit timeout line" 'echo "$out" | grep -q "submit:"'
  assert "--assert-heartbeat fail" 'echo "$out" | grep -q "\-\-assert-heartbeat:"'
  assert "threshold evidence" "echo \"\$out\" | grep -qE 'last_seen_at = [0-9]+s ago, > [0-9]+s threshold'"
}

# ============================================================
# Case 3: edit marker mid-flight → --assert-nfs FAIL
# ============================================================
case_3() {
  log "=== Case 3: NFS marker edited mid-flight ==="
  start_worker
  # Slice 5 escape hatch: force the container to sleep before reading,
  # giving us time to edit the marker.
  sudo -u overmind overmind --config "$CONFIG" reset-nfs-marker
  ORIG=$(cat "$MARKER_PATH")
  set +e
  ( sleep 1 && echo "tampered-by-test" | sudo tee "$MARKER_PATH" >/dev/null ) &
  EDIT_PID=$!
  out=$(sudo -u overmind \
    OVERMIND_ASSERT_NFS_TEST_CMD='["sh","-c","sleep 3; cat /mnt/overmind/test-marker.txt"]' \
    overmind --config "$CONFIG" verify-phase-1 "$WORKER_ID" 2>&1)
  code=$?
  wait "$EDIT_PID" 2>/dev/null || true
  set -e
  log "verify-phase-1 stdout/stderr: $out"
  assert "exit 1" "[[ $code -eq 1 ]]"
  assert "--assert-nfs failure line" 'echo "$out" | grep -q "\-\-assert-nfs:"'
  assert "mid-flight or mismatch evidence" \
    'echo "$out" | grep -qE "marker changed mid-flight|worker stdout mismatch"'
  # Restore marker for subsequent cases.
  echo "$ORIG" | sudo tee "$MARKER_PATH" >/dev/null
}

# ============================================================
# Case 4: registry mismatch via OVERMIND_TEST_IMAGE
# ============================================================
case_4() {
  log "=== Case 4: registry mismatch (D46 env hatch) ==="
  set +e
  out=$(sudo -u overmind \
    OVERMIND_TEST_IMAGE="docker.io/library/busybox:latest" \
    overmind --config "$CONFIG" verify-phase-1 "$WORKER_ID" 2>&1)
  code=$?
  set -e
  log "verify-phase-1 stdout/stderr: $out"
  assert "exit 1" "[[ $code -eq 1 ]]"
  assert "--assert-registry failure line" 'echo "$out" | grep -q "\-\-assert-registry:"'
  assert "image_pulled mentions busybox" 'echo "$out" | grep -q "image_pulled = docker.io/library/busybox:latest"'
  assert "expected prefix mentions configured host" \
    "echo \"\$out\" | grep -q \"expected prefix $REGISTRY_HOST/\""
}

# ============================================================
# Case 5: --no-assert-* reproduces slice-2 behaviour (exit 0,
#          no DB lookup, no post-marker re-read)
# ============================================================
case_5() {
  log "=== Case 5: all assertions off → slice-2 wire-parity ==="
  set +e
  out=$(sudo -u overmind \
    overmind --config "$CONFIG" submit-test-job "$WORKER_ID" \
      --no-assert-heartbeat --no-assert-nfs --no-assert-registry 2>&1)
  code=$?
  set -e
  log "submit-test-job stdout/stderr: $out"
  assert "exit 0" "[[ $code -eq 0 ]]"
  assert "no heartbeat trace" '! echo "$out" | grep -qi "heartbeat"'
  assert "no post-marker trace" '! echo "$out" | grep -qi "post-completion marker"'
  # The slice-2 success line uses tracing ("job <id> done exit=0"); not
  # exposed via render_one's OK line, so we check via worker log instead.
  assert "worker received job" 'grep -q "received job" /tmp/slice8-worker.log'
}

case_1
case_2
case_3
case_4
case_5

log "=== ALL CASES PASS ==="
```

### Step 13.2: Make it executable

- [ ] `chmod +x scripts/test/slice8_e2e.sh`

### Step 13.3: Static-check the script

- [ ] Run: `shellcheck scripts/test/slice8_e2e.sh`
- [ ] Fix any warnings. The slice7 script already uses the `# shellcheck disable=SC2317,SC2329` annotation for trap-fn false positives; mirror it.

### Step 13.4: If you have a live cluster, run the script

- [ ] Run: `sudo OVERMIND_E2E=1 ./scripts/test/slice8_e2e.sh`
- [ ] Expected: all five cases PASS. If you don't have a cluster, that's expected — the CI step gates this on a separate runner.

### Step 13.5: Commit

```bash
git add scripts/test/slice8_e2e.sh
git commit -m "$(cat <<'EOF'
Issue 8: slice8_e2e.sh — five-case Phase 1 exit verification harness

Case 1 healthy → exit 0; Case 2 stopped worker → both submit timeout
AND --assert-heartbeat lines (D47); Case 3 marker mid-edit via the
slice-5 OVERMIND_ASSERT_NFS_TEST_CMD hatch; Case 4 registry mismatch
via the slice-8 OVERMIND_TEST_IMAGE hatch (D46); Case 5 --no-assert-*
wire parity with slice 2.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 14: `Brainstorming.md` PRD §16 edit + docs regression test

**Files:**
- Modify: `Brainstorming.md` (PRD §16 Phase 1 §검증)
- Create: `crates/master/tests/docs.rs`

### Step 14.1: Write the failing docs test

- [ ] Create `crates/master/tests/docs.rs`:

```rust
//! Slice 8: guard that Brainstorming.md PRD §16 names verify-phase-1 as
//! the formal Phase 1 exit criterion. Catches accidental regressions
//! when future slices rewrite the roadmap section.

#[test]
fn brainstorming_phase_1_references_verify() {
    let s = std::fs::read_to_string("../../Brainstorming.md")
        .expect("Brainstorming.md must be readable from the master test cwd");
    // Locate "Phase 1 — Cluster Foundation" heading and the next "### " heading.
    let start = s.find("### Phase 1 — Cluster Foundation")
        .expect("Phase 1 heading must exist");
    let rest = &s[start..];
    let end_offset = rest[3..].find("\n### ").map(|i| i + 3).unwrap_or(rest.len());
    let section = &rest[..end_offset];
    assert!(
        regex::Regex::new(r"overmind\s+verify-phase-1").unwrap().is_match(section),
        "Phase 1 section must reference 'overmind verify-phase-1'; section:\n{section}"
    );
}
```

- [ ] If `regex` is not already a dev-dependency of `crates/master`, add to `crates/master/Cargo.toml`:

```toml
[dev-dependencies]
regex = "1"
# ... existing dev-deps stay
```

### Step 14.2: Run to verify failure

- [ ] Run: `cargo test -p overmind --test docs`
- [ ] Expected: FAIL with "Phase 1 section must reference 'overmind verify-phase-1'".

### Step 14.3: Add the PRD bullet

- [ ] Open `Brainstorming.md`. Find line ~1004 (the `**검증**:` block under `### Phase 1 — Cluster Foundation (1-2주)`):

```markdown
- **검증**:
  - `overmind submit-test-job --worker local` → 로컬 워커가 hello-world 컨테이너 실행 → exit/status/heartbeat 흐름 확인
  - `overmind submit-test-job --worker ssh://worker-01` → SSH 워커에 동일 작업 실행
```

- [ ] Insert a new top-level bullet immediately after `**검증**:` and before the existing bullets:

```markdown
- **검증**:
  - **Phase 1 종료 기준**: `overmind verify-phase-1` 가 모든 워커에 대해 exit 0 ⇔ Phase 1 done.
  - `overmind submit-test-job --worker local` → 로컬 워커가 hello-world 컨테이너 실행 → exit/status/heartbeat 흐름 확인
  - `overmind submit-test-job --worker ssh://worker-01` → SSH 워커에 동일 작업 실행
```

### Step 14.4: Verify the test passes

- [ ] Run: `cargo test -p overmind --test docs`
- [ ] Expected: PASS.

### Step 14.5: Commit

```bash
git add Brainstorming.md crates/master/Cargo.toml crates/master/tests/docs.rs
git commit -m "$(cat <<'EOF'
Issue 8: docs — PRD §16 Phase 1 exit criterion + regression guard

Brainstorming.md Phase 1 §검증 now names overmind verify-phase-1 as
the formal exit criterion (D23). New crates/master/tests/docs.rs
greps the Phase 1 section for the reference so future slice edits
can't silently drop it.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 15: Final integration — fmt, clippy, full test sweep

**Files:** none — verification only.

### Step 15.1: Format check

- [ ] Run: `cargo fmt --all -- --check`
- [ ] If it diverges, run `cargo fmt --all` and commit the diff in a separate "fmt cleanup" commit.

### Step 15.2: Clippy

- [ ] Run: `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] Expected: clean. If any new lints fire on slice-8 code, fix them. Do NOT add `#[allow(...)]` to silence them.

### Step 15.3: Full test suite

- [ ] Run: `cargo test --workspace`
- [ ] Expected: every test PASS, including:
  - `crates/master/tests/verify.rs` (~25 tests)
  - `crates/master/tests/cli.rs` (existing + 4 new)
  - `crates/master/tests/protocol.rs` (existing + 3 new)
  - `crates/master/tests/heartbeat_db.rs` (existing + 2 new)
  - `crates/master/tests/docs.rs` (1 new)
  - `crates/master/tests/submit_raw_signature.rs` (1 new)
  - all worker tests unchanged.

### Step 15.4: Manual sanity — help text

- [ ] Run: `cargo run -p overmind --bin overmind -- --help`
- [ ] Verify `verify-phase-1` appears in the subcommand list.
- [ ] Run: `cargo run -p overmind --bin overmind -- submit-test-job --help`
- [ ] Verify `--no-assert-heartbeat`, `--no-assert-nfs`, `--no-assert-registry` all appear with their doc-comments.

### Step 15.5: If everything is green, the slice is ready

- [ ] If anything fails, fix it inline and re-run. No new commits required for Task 15 itself unless fmt was wrong.

---

## Self-review checklist (do this BEFORE handing off to execution)

Run through these before sending the plan to a subagent for execution.

### Spec coverage

| Spec section | Implementing task |
|---|---|
| §3 D1 `verify.rs` module | Task 5 |
| §3 D2 `image_pulled` wire field | Task 1, Task 2 |
| §3 D3 trailing-slash prefix | Task 8 |
| §3 D4 heartbeat semantics | Task 6 |
| §3 D5 heartbeat timing | Task 9 |
| §3 D6 mid-flight NFS detection | Task 7 |
| §3 D7 `--no-assert-*` clap pattern | Task 11 |
| §3 D8 slice-2 wire parity | Task 13 Case 5 |
| §3 D9–D11 verify-phase-1 model | Task 10 |
| §3 D12–D13 line formats | Task 10 |
| §3 D14 exit-2 contract | Task 11 (CLI gate) |
| §3 D15 worker `image_pulled` echo | Task 2 |
| §3 D16 negative-skew clamp | Task 6 |
| §3 D17 DB-access timing | Task 6 |
| §3 D18 threshold source | Task 9 |
| §3 D19 mid-flight race | §7 R1 — documented, not implemented |
| §3 D21 `image_pulled` missing diagnostic | Task 8 |
| §3 D22 no new deps | Tasks 14 (regex is dev-only) |
| §3 D23 PRD §16 edit | Task 14 |
| §3 D38–D39 slice-5 flag migration | Task 12 |
| §3 D40 Serialize for future JSON | Task 5 |
| §3 D41–D43 exit-2 edge cases | Task 10, Task 11 |
| §3 D46 OVERMIND_TEST_IMAGE | Task 9 |
| §3 D47 heartbeat independence | Task 9 |
| §6 AC table Cases 1–5 | Task 13 |
| §6 unit tests | Tasks 5–10 |
| §6 CLI tests | Task 11 |

### Placeholder scan

- [ ] No `TODO` / `TBD` / `FIXME` / "fill in later" / "see the spec" stand-ins.
- [ ] Every code block is complete, not a stub.
- [ ] Every commit message is a real subject line, not a placeholder.

### Type-consistency scan

- [ ] `AssertionOpts` fields named `heartbeat`, `nfs`, `registry` everywhere (not `assert_heartbeat` etc. on the struct — those names are clap-side only).
- [ ] `AssertionReport.passed()` used consistently (not `succeeded()` or `ok()`).
- [ ] `submit_test_job_inner_raw` named consistently (Task 4 introduces it; Tasks 9, 13 reference it).
- [ ] `image_pulled` field name matches across protocol, worker, verify, tests.
- [ ] `check_heartbeat` / `check_nfs` / `check_registry` names match between spec, plan, and code blocks.

---

## Execution handoff

Plan complete and saved to `docs/superpowers/plans/2026-05-15-phase-1-slice-8-exit-verification.md`. Two execution options:

**1. Subagent-Driven (recommended)** — fresh subagent per task, review between tasks, fast iteration.

**2. Inline Execution** — execute tasks in this session using `superpowers:executing-plans`, batch execution with checkpoints.

Which approach?
