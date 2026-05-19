# Issue #74 — Worker Container & Session Interruption Recovery Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a master-owned lane-liveness recovery pass that classifies worker-restart / stale-heartbeat / container-exit / tmux-session-interruption / lost-lane state into typed #71 LaneStates from durable DB evidence, attempts same-worker grace-window recovery only when evidence is consistent and the lease is valid, never silently reuses an expired lease, and records sanitized decisions linked to worktree/checkpoint evidence.

**Architecture:** Mirror #73's proven `restart_recovery.rs` split exactly: a PURE total deterministic fail-closed `classify_lane_recovery` core over a pre-read `LaneEvidence` struct (no I/O, exhaustively unit-tested) plus a thin async `recover_workers` orchestrator that does all I/O (enumerate via #73's `list_non_terminal_jobs` and iterate those enumerated `JobRow`s DIRECTLY — mirroring #73's `recover_on_restart` loop, NO `find_job_by_issue` per-issue re-read so two non-terminal rows sharing an issue are each processed exactly once — plus per-row pre-read the one new additive `active_lease_for_job` read + `get_reconciliation_state` for `session_id`, do the heartbeat-staleness and lease-expiry time math), then RECORDS sanitized decisions via #71's existing persistence with per-job degrade on impossible #71 transitions (durable lane_state held; the narrow AC3 Stuck->Crashed/Requeue case legal-remapped to Retryable+Requeue before the try_transition gate). #74 DECIDES + RECORDS durable lane state + a typed report ONLY — it never starts a worker/container, never reuses an expired lease, never touches filesystem/git/docker, never writes the GitHub Workpad. A new additive `recover-workers` CLI verb plus an additive call in `run_dispatch_once` immediately after #73's `recover_on_restart` and before `dispatch_once_reconciled`.

**Tech Stack:** Rust (workspace crate `overmind`, `crates/master`), `tokio` (current-thread runtime in CLI), `rusqlite` via the existing `StateStore`, `anyhow`, `clap` derive CLI, `cargo test` / `cargo clippy --workspace --all-targets -- -D warnings` / `cargo fmt --check`, `shellcheck` for the e2e harness, bash e2e smoke (`scripts/test/slice74_e2e.sh`).

---

## Investigation Findings (real code, cited file:line — quoted so every step is exact)

These were read against worktree HEAD `af603fe` (off origin/main `f629144`; includes merged #71 reconciliation, #72 reconcile_guard, #73 restart_recovery).

### `crates/master/src/lib.rs` (the whole file, 32 lines) — module ordering for D1

```
3  pub mod account_selector;
...
28 pub mod tracer;
29 pub mod verify;
30 pub mod workflow;
31 pub mod workpad;
```

Modules are strictly alphabetical. `worker_recovery` vs neighbors: `verify` (`v` < `w`) sorts before; `workflow` shares prefix `work`, then `worker_recovery` has `e` (pos 5) vs `workflow` has `f` → `e` < `f` so `worker_recovery` sorts **before** `workflow`; `workpad` is after `workflow`. **EXACT INSERTION: a new line `pub mod worker_recovery;` between the current line 29 (`pub mod verify;`) and line 30 (`pub mod workflow;`).** After insertion the block reads `... pub mod verify; \n pub mod worker_recovery; \n pub mod workflow; \n pub mod workpad;`.

### `crates/master/src/reconciliation.rs` (#71 — FROZEN, use only)

- `LaneState` (lines 92–103): variants `Running, Pending, Crashed, Stuck, Done, Failed, Retryable, AttachNeeded`. `as_str` lines 105–119. `FromStr` lines 121–136.
- `RecoveryAction` (lines 187–197): variants `None, WaitRetry, ResumeSameWorker, Requeue, AttachManually, Cancel, MarkFailed`. `as_str` 199–212.
- `LaneState::can_transition_to` (lines 295–308), closed allowed sets verbatim:
  - `Running => &[Running, Stuck, Crashed, Done, Failed, AttachNeeded]`
  - `Pending => &[Pending, Running, Failed, AttachNeeded]`
  - `Crashed => &[Crashed, Retryable, Failed, AttachNeeded]`
  - `Stuck => &[Stuck, Retryable, Failed, AttachNeeded, Running]`
  - `Retryable => &[Retryable, Running, Pending, Failed, AttachNeeded]`
  - `AttachNeeded => &[AttachNeeded, Running, Failed, Done]`
  - `Done => &[]` , `Failed => &[]` (terminal — reject everything incl. self).
- `LaneState::try_transition` (lines 312–322): `Ok(next)` or `Err(InvalidTransition{from,to,kind})`. `InvalidTransition` is `pub struct { pub from: String, pub to: String, pub kind: &'static str }` (lines 233–238). **For LaneState, `kind == "lane_state_transition"` (confirmed line 319).**

### `crates/master/src/restart_recovery.rs` (#73 — FROZEN, mirror the pattern, do NOT edit)

- `RestartRecoveryReport` (lines 67–92): `pub jobs: Vec<RecoveredJob>`, `total/left_as_is/moved_to_pending/moved_to_pr_opened/moved_to_failed/already_recovered/needs_attention: usize`, derives `Debug, Clone, PartialEq, Eq, Default`.
- `RecoveredJob` (lines 55–64): `issue_number: i64, job_id: String, decision: ReconciliationDecision, recovery: RecoveryAction73, from_state: String, to_state: String, rationale: String`.
- `ApplyDecision` (lines 95–111): the `ImpossibleTransition { from: String, to: String, kind: &'static str }` per-job degrade variant.
- `recover_on_restart` (lines 227–364): `pub async fn recover_on_restart(state: &crate::state::StateStore, workpad: &dyn crate::workpad::WorkpadStore, gh: &dyn crate::reconcile_guard::BoundedPrLookup, now: &str) -> anyhow::Result<RestartRecoveryReport>`. Per-job loop: `state.list_non_terminal_jobs().await.context(...)?` (line 234–237), iterate, `?` on genuine infra error, but `ImpossibleTransition` is degraded PER-JOB (lines 299–334: `report.needs_attention += 1; report.jobs.push(...); report.total += 1; continue;`). The whole-pass `?` aborts ONLY on DB enumerate / reconcile / set_job_state infra errors. **Lesson 8b: NEVER whole-pass-abort on one job's #71-illegal transition.**
- Module doc + the `run_dispatch_once` comment (main.rs lines 1203–1233) frame restart recovery as "runs before EVERY `dispatch-once` BY DESIGN (continuous self-heal … IDEMPOTENT … fast no-op)" — #74 mirrors this framing for the lane pass (commit-6fceeb9 doc convention).
- `#[cfg(test)] mod restart_recovery_tests` (lines 366–897) — co-located unit tests; `open_store()` helper (lines 401–406) uses `tempfile::tempdir()` + `sqlite://` URL + `StateStore::open`; `rr_job(...)` JobRow builder (lines 377–399); `NOW73 = "2026-05-19T00:00:00.000Z"`.

### `crates/master/src/state.rs` (D2 — the ONLY change is ONE additive read)

- `JobRow` (lines 105–125): fields `job_id, attempt_id, issue_number: i64, state, workflow_ref, workflow_hash, account, lane, stage, workpad_comment_id, created_at, updated_at, worktree_path: Option<String>, container_id: Option<String>, stage_output_path: Option<String>, branch_name: Option<String>, pr_number: Option<String>, pr_url: Option<String>, last_heartbeat_at: Option<String>`. **`JobRow` has NO `session_id` field.** Derives `Debug, Clone, PartialEq, Eq`.
- `find_job_by_issue` (lines 613–660): `pub async fn find_job_by_issue(&self, issue_number: i64) -> Result<Option<JobRow>>` — most-recent claim for an issue (`ORDER BY created_at DESC, rowid DESC LIMIT 1`).
- `list_non_terminal_jobs` (lines 670–719): `pub async fn list_non_terminal_jobs(&self) -> Result<Vec<JobRow>>`, `WHERE state NOT IN ('done','failed') ORDER BY issue_number ASC`. **Reuse — do NOT add a new enumerate.**
- `AccountLeaseRow` (lines 240–255). The EXACT existing `account_leases` lease-row SELECT idiom to mirror for D2 (`get_account_lease_for_job_latest`, lines 2282–2323):
  ```sql
  SELECT lease_id, account_id, job_id, attempt_id, stage,
         stage_attempt_id, account_alias, account_group,
         acquired_at, expires_at, heartbeat_at,
         released_at, release_reason
  FROM account_leases WHERE job_id=?1
  ORDER BY acquired_at DESC, rowid DESC LIMIT 1
  ```
  The "single unreleased lease for a job" predicate is `WHERE job_id=?1 AND released_at IS NULL` (verbatim from `job_has_active_lease` line 1621 and the acquire tx lines 1095–1096).
- `get_reconciliation_state` (lines 2687–2800): `pub async fn get_reconciliation_state(&self, job_id: &str) -> Result<Option<ReconciliationStateRow>>`. **`session_id` is on `ReconciliationStateRow` (line 298), NOT on `JobRow`.**
- `ReconciliationStateRow` (lines 280–302): all #71 AC5 ref columns incl. `worktree_path, container_id, session_id, stage_attempt_id, lease_id`. `upsert_reconciliation_state` (lines 2612–2681) `INSERT … ON CONFLICT(job_id) DO UPDATE`. `record_reconciliation_decision` (lines 2806–2854) returns the new `decision_id: String`.
- `ReconciliationDecisionInput` (lines 311–324): `job_id, attempt_id, issue_number: i64, from_claim_state: Option<JobClaimState>, to_claim_state: JobClaimState, from_lane_state: Option<LaneState>, to_lane_state: LaneState, decision: ReconciliationDecision, recovery_action: RecoveryAction, stage: String, stage_attempt_id: Option<String>, rationale: String`.
- `recon_tests` module (line 4247) ends at line 4641 (the closing `}`); D2's unit tests go INSIDE `recon_tests` (just before its line-4641 `}`). `list_non_terminal_jobs` test idiom at lines 4582–4640 (the `nonterm_job` builder lines 4555–4580). Lease-seed test idiom: `sync_accounts` + `acquire_stage_attempt_lease` (`pub async fn acquire_stage_attempt_lease(&self, req: &crate::accounts::LeaseRequest, now: &str, expires_at: &str) -> Result<crate::accounts::LeaseAcquireOutcome>`, line 1043; seen in `restart_recovery_tests::recover_d5_active_lease_keeps_resume_as_is_no_double_run` lines 652–723).
- **`session_id` resolution for D3/D5:** `JobRow` has NO `session_id`. The orchestrator reads `session_id` presence from `get_reconciliation_state(job_id)` (if a prior #71/#72/#73 reconcile row exists and its `session_id` is `Some`, `session_id_present = true`; if there is no reconcile row OR `session_id` is `None`, treat session as **Absent / not present**). D5 unchanged: #74 only READS `session_id` presence as evidence, NEVER writes/populates it.

### `crates/master/src/config.rs` (D8 threshold resolution)

- `MasterSection.heartbeat: Option<HeartbeatConfig>` (line 61).
- `HeartbeatConfig` (lines 171–178): `interval_seconds: u64, stale_threshold_seconds: u64, reaper_interval_seconds: u64`. `impl Default` (lines 180–188) → `(10, 30, 5)`. `default_stale_threshold_seconds()` (lines 193–195) returns `30`.
- **Capability helper `MasterConfig::heartbeat_settings(&self) -> HeartbeatConfig` (lines 493–495): `self.master.heartbeat.clone().unwrap_or_default()`.** Use this to resolve the threshold (it already folds the `None` → `HeartbeatConfig::default` case the brief asks for).

### `crates/master/src/main.rs` (the `recover-workers` template)

- `Commands::RecoverRestart { repo_path: std::path::PathBuf }` clap variant (lines 270–275); dispatch arm (lines 382–384) `=> run_recover_restart(&cli.config, &repo_path)`.
- `run_recover_restart` (lines 1339–1426): cfg load (`load_from_path`, exit 2 on config error), tokio current-thread runtime (exit 1 on build fail), `StateStore::open` (exit 1 infra), repo slug via `GhWorkpadStore::from_repo_path` (exit 1 infra), `restart_recovery::recover_on_restart(...)`, summary print, **exit 2 when `report.needs_attention > 0`, exit 0 clean, exit 1 on `Err`.**
- `run_dispatch_once` (lines 1165–1254): the #73 call site is lines 1224–1233 — `if let Err(e) = overmind::restart_recovery::recover_on_restart(&state, &workpad, &gh, &recovery_now).await { ...; return ExitCode::from(1); }`, immediately followed (line 1234) by `let source = …; let now = …; match overmind::dispatch::dispatch_once_reconciled(...)`. **#74's `recover_workers` call goes immediately AFTER line 1233 and BEFORE line 1234.** `overmind::protocol::now_rfc3339()` (protocol.rs line 40) is the timestamp helper.

### Test fixtures

- `crates/master/tests/restart_recovery_lifecycle.rs` — full integration idiom: `tmp_url()` (tempdir + `sqlite://` URL), `job_row(issue, job, state, stage, pr)` JobRow builder, `count(db, sql)` raw rusqlite count helper, `NOW = "2026-05-19T00:00:00.000Z"`.
- `crates/master/tests/cli.rs` — `bin()` = `env!("CARGO_BIN_EXE_overmind")` (line 31–33); `install_fake_gh(dir)` PATH shim (lines 1728–1755) returns `(bin_dir, repo_dir)`; recover-restart CLI tests (lines 1911–2040) show the cfg-YAML + `StateStore::open` seed + `install_fake_gh` + `Command::new(bin()).env("PATH", …).args([...])` + `assert_eq!(out.status.code(), Some(N))` idiom (exit 1 missing-DB, exit 0 clean, exit 2 needs-attention).
- `crates/master/tests/docs.rs` — `context_defines_master_restart_recovery_after_dispatch_guard` (the term-guard idiom): `read_to_string("../../CONTEXT.md")`, `s.find("**X**:")`, ordering assertion, `body.contains(needle)` loop.
- `CONTEXT.md`: `**Master Restart Recovery**:` term at line 183, `_Avoid_:` end at line 185; `**Workpad Liveness Exposure**:` at line 187. **#74's term goes between line 185 (`_Avoid_: …`) and line 187.**

### Baselines & known facts

- Plan-time baseline: **`cargo test --workspace` = 694 passed, 1 ignored, 0 failed** (`-p overmind` alone is 663; the 31 delta is the other workspace crates' suites). HEAD `af603fe`, origin `f629144`.
- Known flake: `crates/master/tests/heartbeat_db.rs::run_reaper_ticks_at_configured_interval` (line 355) — timing-sensitive; if it fails, RE-RUN that single test; a second-run pass is NOT a regression.
- `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all -- --check` are clean at baseline.

### Genuine ambiguities flagged (NOT invented — surfaced for the executor/reviewer)

1. **`JobRow` has no `session_id`** (confirmed — it lives on `ReconciliationStateRow`). The brief anticipated this ("confirm where session_id is readable and adapt D3/D5"). Resolution applied throughout this plan: the orchestrator derives `session_id_present` from `get_reconciliation_state(job_id)` (`Some(row)` with `row.session_id.is_some()` ⇒ present; otherwise Absent). This is a READ-only evidence derivation (D5 honored). Documented in the D3 code comment, the CONTEXT term, and the AC table.
2. **Brief baseline number.** The brief states "694 passed, 1 ignored" "at HEAD af603fe". Verified: that is the `cargo test --workspace` total; `cargo test -p overmind` alone is 663. The plan uses `--workspace` for the final gate (694 → 694 + new `overmind` tests) and `-p overmind` deltas per task. No contradiction — flagged so the executor expects 663 from a bare `-p overmind` run.

No other genuine ambiguity. The D3 precedence, AC4 boundary (D4), and the #74/#76 Workpad boundary (D7) are fully specified by the locked design and are implemented verbatim below.

---

## File Structure

| File | Action | Responsibility |
|---|---|---|
| `crates/master/src/lib.rs` | Modify (1 line, between current line 29 and 30) | Register `pub mod worker_recovery;` alphabetically (after `verify`, before `workflow`). |
| `crates/master/src/worker_recovery.rs` | Create | New module: pure `classify_lane_recovery` core + `LaneEvidence`/`HeartbeatEvidence`/`LeaseEvidence`/`LaneRecoveryOutcome`/`ContainerOutcome`/`RecoveredLane`/`WorkerRecoveryReport` types + thin async `recover_workers` orchestrator + co-located `#[cfg(test)]` unit tests. |
| `crates/master/src/state.rs` | Modify (additive only) | Add `pub struct ActiveLeaseRow` (near the other lease-row structs) + ONE new `pub async fn active_lease_for_job` read (mirroring the existing lease-row SELECT idiom) + co-located unit tests inside `recon_tests`. No schema/migration/JobRow/claim/ALTER change. |
| `crates/master/src/main.rs` | Modify (additive only) | New `Commands::RecoverWorkers` clap variant + dispatch arm + `run_recover_workers` fn (mirrors `RecoverRestart`/`run_recover_restart`) + additive `recover_workers` call in `run_dispatch_once` after #73's call, before dispatch. |
| `crates/master/tests/worker_recovery_lifecycle.rs` | Create | AC7 integration: stale heartbeat / clean container exit / crashed container / lost session / expired lease / ambiguous dirty worktree over a real temp StateStore. |
| `crates/master/tests/cli.rs` | Modify (append) | `recover-workers` CLI exit-code tests (0 clean / 2 needs-attention / 1 infra) + a regression assertion that `recover-restart` and `reconcile-dispatch` verbs are unchanged. |
| `crates/master/tests/docs.rs` | Modify (append) | `context_defines_worker_session_recovery_after_master_restart_recovery` guard test. |
| `CONTEXT.md` | Modify (insert between line 185 and 187) | New **Worker Session Recovery** glossary term. |
| `scripts/test/slice74_e2e.sh` | Create | Offline e2e smoke + freeze checks + Phase-2a/2b/#71/#72/#73 direct non-regression. |

**FROZEN byte-unchanged (open only to `use`/call public API — verified neighbors above):** `crates/master/src/dispatch_guard.rs`, `plan_gate.rs`, `workpad.rs`, `reconciliation.rs`, `reconcile_guard.rs`, `restart_recovery.rs`, `dispatch.rs`, `daemon.rs`. `state.rs`/`main.rs`/`lib.rs` are ADDITIVE-only.

---

## D4 — AC4 Boundary (stated explicitly per the locked design)

The master has **NO durable container exit-code column** (verified: `JobRow` lines 105–125 has `container_id` but no `exit_code`; exit classification lives in the worker-side #63 `token_classifier`/`execute_handoff`; parsing the stage-output JSON for the reason is #75's scope). Therefore #74 satisfies AC4 **"where evidence permits"** (the issue's own wording): `classify_lane_recovery` distinguishes the COARSE `ContainerOutcome` from the DURABLE evidence shapes it can see (heartbeat / lease / container_id / worktree / stage_output presence + job_state):
- `CleanCompletion` — terminal/advanced job_state + evidence consistent.
- `Failure` — job_state `failed`.
- `RunnerFailure` — lease expired + recoverable worktree+container evidence.
- `ProviderFailure` — RESERVED: produced ONLY if a future durable provider-failure signal exists; for #74 NO such signal exists, so it is NEVER produced (folds to `AmbiguousCrash`). The variant exists for type completeness and forward compatibility.
- `AmbiguousCrash` — fail-closed default.

The fine command-vs-test-vs-token-provider sub-distinction (requires parsing the stage-output artifact) is **EXPLICITLY DEFERRED to #75 (stage output trust)**. This boundary is documented in this design section, the CONTEXT term (D10), and a code comment in `worker_recovery.rs`. **AC4 Self-Review row: "where durable evidence permits; exit-code-reason granularity deferred to #75".**

## D7 — AC6 + #74/#76 Boundary

The `rationale` is operator-safe **at the source**: it contains ONLY `job_id` / `issue_number` / `job_state` / `stage` / lane-state / `RecoveryAction` / `ContainerOutcome` / heartbeat-evidence / lease-evidence tokens + booleans — NEVER a raw `account_id` / provider / credential. #74 does NOT write the GitHub Workpad (same boundary #73 set — Workpad rendering of pending/attach guidance is #76 / #42-family). AC6 is satisfied by #74 recording the SANITIZED guidance durably (report rationale + the `reconciliation_decisions` row). slice74_e2e + the AC6 Self-Review row assert the recorded rationale contains NO raw `account_id`/provider token (the fixtures seed `account: "acct-seed"` so the assertion is `!rationale.contains("acct-seed")`).

---

## Task 1: Module skeleton + lib.rs registration + report/evidence/outcome types + freeze-confirm

**Files:**
- Modify: `crates/master/src/lib.rs` (insert between current line 29 `pub mod verify;` and line 30 `pub mod workflow;`)
- Create: `crates/master/src/worker_recovery.rs`

- [ ] **Step 1: Register the module alphabetically in lib.rs**

Edit `crates/master/src/lib.rs` — insert exactly one new line so the block reads:

```rust
pub mod verify;
pub mod worker_recovery;
pub mod workflow;
pub mod workpad;
```

(`worker_recovery` sorts after `verify` because `v` < `w`, and before `workflow` because the shared prefix `work` is followed by `e` < `f`.)

- [ ] **Step 2: Create worker_recovery.rs with the module doc + all public types (no logic yet)**

Create `crates/master/src/worker_recovery.rs` with EXACTLY this content:

```rust
//! Issue #74 (Phase 2c / Slice 4) — worker container & session
//! interruption recovery: the lane-liveness recovery pass.
//!
//! This is the lane-level analogue of #73's `restart_recovery` (job
//! `jobs.state` recovery). It classifies worker-restart / stale-heartbeat
//! / container-exit / tmux-session-interruption / lost-lane state into
//! typed #71 `LaneState`s from DURABLE DB evidence only, and RECORDS a
//! sanitized decision linked to the #71 `reconciliation_state` AC5 ref
//! columns. It NEVER starts a worker/container, NEVER reuses an expired
//! lease, NEVER touches the filesystem/git/docker, and NEVER writes the
//! GitHub Workpad (Workpad rendering of pending/attach guidance is #76 /
//! the #42-family).
//!
//! Structure mirrors #73 EXACTLY: a PURE total deterministic fail-closed
//! [`classify_lane_recovery`] core over a pre-read [`LaneEvidence`]
//! (no I/O; exhaustively unit-tested) plus a thin async
//! [`recover_workers`] orchestrator that does all I/O + the
//! heartbeat-staleness time math + the lease-expiry comparison, reduces
//! it to [`LaneEvidence`], calls the pure core, then RECORDS via #71's
//! existing persistence (`record_reconciliation_decision` +
//! `upsert_reconciliation_state`), degrading an #71-impossible
//! `LaneState::try_transition` PER-JOB (lesson 8b — never whole-pass
//! abort on one job's #71-illegal transition).
//!
//! D4 — AC4 boundary: the master has NO durable container exit-code
//! column (`JobRow` has `container_id` but no `exit_code`; the fine
//! command-vs-test-vs-token-provider exit reason needs the stage-output
//! artifact, which is #75's scope). #74 satisfies AC4 "where evidence
//! permits": it distinguishes the COARSE [`ContainerOutcome`] from the
//! durable evidence shapes it CAN see; exit-code-reason granularity is
//! DEFERRED to #75 (stage output trust). `ContainerOutcome::ProviderFailure`
//! is reserved — #74 has no durable provider-failure signal so it is
//! NEVER produced (folds to `AmbiguousCrash`).
//!
//! D5 — `session_id` is READ-only evidence. `JobRow` has NO `session_id`
//! field (it lives on `ReconciliationStateRow`); the orchestrator derives
//! `session_id_present` from `get_reconciliation_state` (no reconcile row
//! OR `session_id == None` ⇒ session Absent). #74 NEVER writes/populates
//! `session_id` (that is worker / #76-#77 scope).

use crate::reconciliation::{LaneState, RecoveryAction};

/// Heartbeat liveness, reduced from the durable `JobRow.last_heartbeat_at`
/// + the config `stale_threshold_seconds` by the orchestrator (D3). The
/// PURE core never does time math.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeartbeatEvidence {
    /// `last_heartbeat_at` present AND `(now - it) <= stale_threshold`.
    Fresh,
    /// `last_heartbeat_at` present but older than `stale_threshold`.
    Stale,
    /// `last_heartbeat_at` is `None`.
    Absent,
}

/// Lease validity, reduced from the additive `active_lease_for_job` read
/// + `now` by the orchestrator (D3). The PURE core never compares times.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseEvidence {
    /// An unreleased lease exists AND `expires_at > now`.
    ValidActive,
    /// An unreleased lease exists AND `expires_at <= now`.
    Expired,
    /// No unreleased lease for the job.
    None,
}

/// The pre-read durable evidence for ONE lane (D3). Built entirely by the
/// orchestrator; the PURE [`classify_lane_recovery`] core consumes only
/// this — NO I/O, NO time, NO randomness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaneEvidence {
    /// The free-form durable `jobs.state` string.
    pub job_state: String,
    /// The fixed runtime stage (`plan`/`execute`/`verify`).
    pub stage: String,
    pub heartbeat: HeartbeatEvidence,
    pub lease: LeaseEvidence,
    pub container_id_present: bool,
    pub session_id_present: bool,
    pub worktree_path_present: bool,
    pub stage_output_present: bool,
}

/// AC4 — the COARSE container-exit classification #74 can derive from
/// DURABLE evidence (D4). The fine command/test/token-provider reason is
/// DEFERRED to #75. `ProviderFailure` is reserved (never produced by #74
/// — no durable provider-failure signal exists; folds to AmbiguousCrash).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerOutcome {
    CleanCompletion,
    Failure,
    RunnerFailure,
    ProviderFailure,
    AmbiguousCrash,
}

/// The PURE classification result for one lane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaneRecoveryOutcome {
    pub lane_state: LaneState,
    pub recovery: RecoveryAction,
    pub container_outcome: ContainerOutcome,
    /// Operator-safe (D7): ONLY job_id/issue/state/stage/lane-state/
    /// recovery/container-outcome/heartbeat-evidence/lease-evidence
    /// tokens + booleans — NEVER a raw account_id/provider/credential.
    pub rationale: String,
}

/// One per-lane line in the worker-recovery report (D8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveredLane {
    pub issue_number: i64,
    pub job_id: String,
    pub lane_state: LaneState,
    pub recovery: RecoveryAction,
    pub container_outcome: ContainerOutcome,
    pub from_lane_state: Option<LaneState>,
    pub to_lane_state: LaneState,
    pub rationale: String,
}

/// The typed worker-recovery report (D8) with aggregate counts. Mirrors
/// #73's `RestartRecoveryReport` shape.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorkerRecoveryReport {
    pub lanes: Vec<RecoveredLane>,
    pub total: usize,
    pub resumed_same_worker: usize,
    pub requeued: usize,
    pub wait_retry: usize,
    pub attach_needed: usize,
    pub terminal: usize,
    /// Lanes that need operator attention — the CLI exit-2 trigger:
    /// any `AttachNeeded`/`AttachManually` outcome OR a lane whose
    /// recovery `LaneState::try_transition` from a prior reconcile row's
    /// lane_state was #71-impossible (degraded PER-JOB — durable
    /// lane_state LEFT UNCHANGED, the pass CONTINUES; lesson 8b).
    pub needs_attention: usize,
}
```

- [ ] **Step 3: Confirm it compiles and the freeze is intact**

Run: `cargo build -p overmind 2>&1 | tail -3`
Expected: builds cleanly (warnings about unused `LaneEvidence`/etc. are acceptable at this step — they are public API consumed in Task 2+; if clippy is run it will be deferred to Task 2's gate). No errors.

Run: `git diff --stat origin/main -- crates/master/src/dispatch_guard.rs crates/master/src/plan_gate.rs crates/master/src/workpad.rs crates/master/src/reconciliation.rs crates/master/src/reconcile_guard.rs crates/master/src/restart_recovery.rs crates/master/src/dispatch.rs crates/master/src/daemon.rs`
Expected: EMPTY output (the 8 frozen files are byte-unchanged).

- [ ] **Step 4: fmt + commit**

Run: `cargo fmt -p overmind && cargo fmt --all -- --check`
Expected: no diff, exit 0.

```bash
git add crates/master/src/lib.rs crates/master/src/worker_recovery.rs
git commit -m "Issue 74: worker_recovery module skeleton + lib.rs reg + report/evidence/outcome types

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

Expected test delta after T1: no new tests yet (still 663 `-p overmind` / 694 `--workspace`).

---

## Task 2: PURE `classify_lane_recovery` core (8-branch precedence + ContainerOutcome) + exhaustive unit tests

**Files:**
- Modify: `crates/master/src/worker_recovery.rs` (append the `classify_lane_recovery` fn after the types, and a `#[cfg(test)] mod classify_tests` at the end)

- [ ] **Step 1: Write the failing test (append to `crates/master/src/worker_recovery.rs`)**

Append at the END of `crates/master/src/worker_recovery.rs`:

```rust
#[cfg(test)]
mod classify_tests {
    use super::*;
    use crate::reconciliation::{LaneState, RecoveryAction};

    fn ev(
        job_state: &str,
        stage: &str,
        hb: HeartbeatEvidence,
        lease: LeaseEvidence,
        container: bool,
        session: bool,
        worktree: bool,
        stage_output: bool,
    ) -> LaneEvidence {
        LaneEvidence {
            job_state: job_state.to_string(),
            stage: stage.to_string(),
            heartbeat: hb,
            lease,
            container_id_present: container,
            session_id_present: session,
            worktree_path_present: worktree,
            stage_output_present: stage_output,
        }
    }

    #[test]
    fn b1_terminal_done_is_done_none_clean() {
        let o = classify_lane_recovery(&ev(
            "done",
            "verify",
            HeartbeatEvidence::Absent,
            LeaseEvidence::None,
            false,
            false,
            false,
            false,
        ));
        assert_eq!(o.lane_state, LaneState::Done);
        assert_eq!(o.recovery, RecoveryAction::None);
        assert_eq!(o.container_outcome, ContainerOutcome::CleanCompletion);
    }

    #[test]
    fn b1_terminal_failed_is_failed_none_failure() {
        let o = classify_lane_recovery(&ev(
            "failed",
            "execute",
            HeartbeatEvidence::Absent,
            LeaseEvidence::None,
            true,
            true,
            true,
            true,
        ));
        assert_eq!(o.lane_state, LaneState::Failed);
        assert_eq!(o.recovery, RecoveryAction::None);
        assert_eq!(o.container_outcome, ContainerOutcome::Failure);
    }

    #[test]
    fn b2_same_worker_grace_window_resume_with_session() {
        let o = classify_lane_recovery(&ev(
            "executing",
            "execute",
            HeartbeatEvidence::Fresh,
            LeaseEvidence::ValidActive,
            true,
            true,
            true,
            false,
        ));
        assert_eq!(o.lane_state, LaneState::Running);
        assert_eq!(o.recovery, RecoveryAction::ResumeSameWorker);
        assert_eq!(o.container_outcome, ContainerOutcome::CleanCompletion);
        assert!(!o.rationale.contains("acct"));
    }

    #[test]
    fn b2_same_worker_grace_window_plan_stage_no_session_yet() {
        let o = classify_lane_recovery(&ev(
            "planning",
            "plan",
            HeartbeatEvidence::Fresh,
            LeaseEvidence::ValidActive,
            true,
            false,
            true,
            false,
        ));
        assert_eq!(o.lane_state, LaneState::Running);
        assert_eq!(o.recovery, RecoveryAction::ResumeSameWorker);
        assert_eq!(o.container_outcome, ContainerOutcome::CleanCompletion);
    }

    #[test]
    fn b2_no_resume_when_session_absent_and_not_plan_stage() {
        // execute stage, session absent => NOT the same-worker path =>
        // fail-closed AttachNeeded (residual branch 8).
        let o = classify_lane_recovery(&ev(
            "executing",
            "execute",
            HeartbeatEvidence::Fresh,
            LeaseEvidence::ValidActive,
            true,
            false,
            true,
            false,
        ));
        assert_eq!(o.lane_state, LaneState::AttachNeeded);
        assert_eq!(o.recovery, RecoveryAction::AttachManually);
        assert_eq!(o.container_outcome, ContainerOutcome::AmbiguousCrash);
    }

    #[test]
    fn b3_stale_but_leased_with_worktree_is_stuck_wait_retry() {
        let o = classify_lane_recovery(&ev(
            "executing",
            "execute",
            HeartbeatEvidence::Stale,
            LeaseEvidence::ValidActive,
            true,
            true,
            true,
            false,
        ));
        assert_eq!(o.lane_state, LaneState::Stuck);
        assert_eq!(o.recovery, RecoveryAction::WaitRetry);
        assert_eq!(o.container_outcome, ContainerOutcome::AmbiguousCrash);
    }

    #[test]
    fn b4_expired_lease_recoverable_is_crashed_requeue_runner_failure() {
        let o = classify_lane_recovery(&ev(
            "executing",
            "execute",
            HeartbeatEvidence::Stale,
            LeaseEvidence::Expired,
            true,
            true,
            true,
            false,
        ));
        assert_eq!(o.lane_state, LaneState::Crashed);
        assert_eq!(o.recovery, RecoveryAction::Requeue);
        assert_eq!(o.container_outcome, ContainerOutcome::RunnerFailure);
    }

    #[test]
    fn b4_expired_lease_no_recoverable_evidence_is_attach() {
        let o = classify_lane_recovery(&ev(
            "executing",
            "execute",
            HeartbeatEvidence::Absent,
            LeaseEvidence::Expired,
            false,
            false,
            false,
            false,
        ));
        assert_eq!(o.lane_state, LaneState::AttachNeeded);
        assert_eq!(o.recovery, RecoveryAction::AttachManually);
        assert_eq!(o.container_outcome, ContainerOutcome::AmbiguousCrash);
    }

    #[test]
    fn b5_lost_worker_no_progress_with_worktree_is_crashed_requeue() {
        let o = classify_lane_recovery(&ev(
            "executing",
            "execute",
            HeartbeatEvidence::Absent,
            LeaseEvidence::None,
            false,
            false,
            true,
            false,
        ));
        assert_eq!(o.lane_state, LaneState::Crashed);
        assert_eq!(o.recovery, RecoveryAction::Requeue);
        assert_eq!(o.container_outcome, ContainerOutcome::AmbiguousCrash);
    }

    #[test]
    fn b5_lost_worker_no_progress_no_worktree_is_attach() {
        let o = classify_lane_recovery(&ev(
            "executing",
            "execute",
            HeartbeatEvidence::Absent,
            LeaseEvidence::None,
            false,
            false,
            false,
            false,
        ));
        assert_eq!(o.lane_state, LaneState::AttachNeeded);
        assert_eq!(o.recovery, RecoveryAction::AttachManually);
        assert_eq!(o.container_outcome, ContainerOutcome::AmbiguousCrash);
    }

    #[test]
    fn b6_container_present_absent_hb_not_valid_lease_no_progress_is_attach() {
        // container present, heartbeat Absent, lease None (not ValidActive),
        // no stage_output, worktree present. Branch 5 now EXCLUDES the
        // container-present case (its guard carries `!container_id_present`),
        // so this leftover-container/no-liveness shape FALLS THROUGH B5 and
        // is classified by branch 6 (AttachNeeded — genuinely ambiguous,
        // not a clean lost-lane requeue). This is what makes B6 reachable.
        let o = classify_lane_recovery(&ev(
            "executing",
            "execute",
            HeartbeatEvidence::Absent,
            LeaseEvidence::None,
            true,
            false,
            true,
            false,
        ));
        assert_eq!(o.lane_state, LaneState::AttachNeeded);
        assert_eq!(o.recovery, RecoveryAction::AttachManually);
        assert_eq!(o.container_outcome, ContainerOutcome::AmbiguousCrash);
    }

    #[test]
    fn b7_stage_output_present_hb_not_fresh_is_attach_ambiguous() {
        // stage_output present, heartbeat Stale, job_state NOT advanced
        // past stage => AttachNeeded + AmbiguousCrash (conservative: never
        // auto-resume a possibly-complete stage).
        let o = classify_lane_recovery(&ev(
            "executing",
            "execute",
            HeartbeatEvidence::Stale,
            LeaseEvidence::None,
            false,
            false,
            false,
            true,
        ));
        assert_eq!(o.lane_state, LaneState::AttachNeeded);
        assert_eq!(o.recovery, RecoveryAction::AttachManually);
        assert_eq!(o.container_outcome, ContainerOutcome::AmbiguousCrash);
    }

    #[test]
    fn b7_stage_output_present_job_advanced_is_attach_clean() {
        // stage_output present, heartbeat Stale, job_state == "verifying"
        // while stage == "plan" => job advanced past the stage =>
        // AttachNeeded but ContainerOutcome::CleanCompletion.
        let o = classify_lane_recovery(&ev(
            "verifying",
            "plan",
            HeartbeatEvidence::Stale,
            LeaseEvidence::None,
            false,
            false,
            false,
            true,
        ));
        assert_eq!(o.lane_state, LaneState::AttachNeeded);
        assert_eq!(o.recovery, RecoveryAction::AttachManually);
        assert_eq!(o.container_outcome, ContainerOutcome::CleanCompletion);
    }

    #[test]
    fn b8_residual_unknown_is_fail_closed_attach() {
        let o = classify_lane_recovery(&ev(
            "weird-unknown",
            "bogus-stage",
            HeartbeatEvidence::Absent,
            LeaseEvidence::None,
            false,
            false,
            false,
            false,
        ));
        assert_eq!(o.lane_state, LaneState::AttachNeeded);
        assert_eq!(o.recovery, RecoveryAction::AttachManually);
        assert_eq!(o.container_outcome, ContainerOutcome::AmbiguousCrash);
    }

    #[test]
    fn never_resume_running_on_unknown_session_or_worktree() {
        // The issue invariant: unknown worktree/session => NEVER
        // Running/ResumeSameWorker. Exhaustively: for every hb/lease combo,
        // if worktree is absent the result is NEVER ResumeSameWorker.
        for hb in [
            HeartbeatEvidence::Fresh,
            HeartbeatEvidence::Stale,
            HeartbeatEvidence::Absent,
        ] {
            for lease in [
                LeaseEvidence::ValidActive,
                LeaseEvidence::Expired,
                LeaseEvidence::None,
            ] {
                let o = classify_lane_recovery(&ev(
                    "executing", "execute", hb, lease, true, true, false, false,
                ));
                assert_ne!(
                    o.recovery,
                    RecoveryAction::ResumeSameWorker,
                    "no-worktree must never ResumeSameWorker (hb={hb:?} lease={lease:?})"
                );
                assert_ne!(
                    o.lane_state,
                    LaneState::Running,
                    "no-worktree must never be Running (hb={hb:?} lease={lease:?})"
                );
            }
        }
    }

    #[test]
    fn total_never_panics_over_the_full_matrix_and_rationale_is_operator_safe() {
        for js in ["pending", "claimed", "planning", "executing", "verifying", "reviewable", "pr_opened", "blocked", "done", "failed", "", "garbage"] {
            for stg in ["plan", "execute", "verify", "bogus", ""] {
                for hb in [HeartbeatEvidence::Fresh, HeartbeatEvidence::Stale, HeartbeatEvidence::Absent] {
                    for lease in [LeaseEvidence::ValidActive, LeaseEvidence::Expired, LeaseEvidence::None] {
                        for c in [false, true] {
                            for s in [false, true] {
                                for w in [false, true] {
                                    for so in [false, true] {
                                        let o = classify_lane_recovery(&ev(js, stg, hb, lease, c, s, w, so));
                                        // operator-safe: never a raw account/provider token
                                        assert!(!o.rationale.contains("acct-"), "rationale leaked account: {}", o.rationale);
                                        assert!(!o.rationale.to_lowercase().contains("credential"), "rationale leaked credential: {}", o.rationale);
                                        assert!(!o.rationale.contains("claude"), "rationale leaked provider: {}", o.rationale);
                                        // rationale mentions the lane state + an evidence token
                                        assert!(o.rationale.contains(o.lane_state.as_str()), "rationale must name lane state: {}", o.rationale);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
```

- [ ] **Step 2: Run it to verify it fails**

Run: `cargo test -p overmind --lib worker_recovery::classify_tests 2>&1 | tail -5`
Expected: FAIL — compile error `cannot find function classify_lane_recovery in this scope` (the fn does not exist yet).

- [ ] **Step 3: Write the minimal implementation (append BEFORE the `#[cfg(test)]` block, after `WorkerRecoveryReport`)**

Insert this fn into `crates/master/src/worker_recovery.rs` immediately after the `WorkerRecoveryReport` struct (and before `#[cfg(test)] mod classify_tests`):

```rust
/// Has the job advanced past `stage` (used by branch 7 — a possibly
/// complete stage where liveness is lost)? Uses #71's `stage_rank`
/// ordering (`plan`=0 < `execute`=1 < `verify`=2); the durable
/// `job_state` strings map to a runtime stage rank via the same fixed
/// runtime. Conservative: any unknown token => NOT advanced.
fn job_advanced_past_stage(job_state: &str, stage: &str) -> bool {
    // The fixed runtime: `planning`->plan, `executing`->execute,
    // `verifying`->verify; `reviewable`/`pr_opened` are past `verify`.
    let js_rank = match job_state {
        "claimed" | "pending" | "planning" => 0u8,
        "executing" => 1,
        "verifying" => 2,
        "reviewable" | "pr_opened" => 3,
        _ => return false,
    };
    let stage_rank = match crate::reconciliation::stage_rank(stage) {
        Some(r) => r,
        None => return false,
    };
    js_rank > stage_rank
}

/// The PURE, total, deterministic, fail-closed lane-recovery classifier
/// (D3). NO I/O, NO time, NO randomness — the orchestrator pre-reduces
/// all evidence (incl. the heartbeat-staleness time math and the
/// lease-expiry comparison) into [`LaneEvidence`]. Precedence is exactly
/// the locked D3 8-branch order; an unknown/inconsistent combination is
/// fail-closed `AttachNeeded` (the issue's "no magical recovery from
/// unknown worktree or session state"). Every produced `LaneState`/
/// `RecoveryAction` is a #71 enum value; the `rationale` is operator-safe
/// (D7): only job_state/stage/lane-state/recovery/container-outcome +
/// heartbeat/lease evidence tokens + booleans — NEVER a raw
/// account_id/provider/credential.
///
/// D4 — AC4 boundary: `ContainerOutcome` is COARSE (the durable evidence
/// the master can see). The fine command-vs-test-vs-token-provider exit
/// reason needs the stage-output artifact and is DEFERRED to #75.
/// `ContainerOutcome::ProviderFailure` is reserved and NEVER produced
/// here (no durable provider-failure signal exists at #74).
pub fn classify_lane_recovery(e: &LaneEvidence) -> LaneRecoveryOutcome {
    use ContainerOutcome::*;
    use HeartbeatEvidence as H;
    use LeaseEvidence as L;

    let mk = |lane_state: LaneState,
              recovery: RecoveryAction,
              container_outcome: ContainerOutcome,
              why: &str|
     -> LaneRecoveryOutcome {
        LaneRecoveryOutcome {
            lane_state,
            recovery,
            container_outcome,
            rationale: format!(
                "lane recovery: state={} job_state={:?} stage={:?} \
                 lane_state={} recovery={} container_outcome={:?} \
                 heartbeat={:?} lease={:?} container={} session={} \
                 worktree={} stage_output={} — {}",
                lane_state.as_str(),
                e.job_state,
                e.stage,
                lane_state.as_str(),
                recovery.as_str(),
                container_outcome,
                e.heartbeat,
                e.lease,
                e.container_id_present,
                e.session_id_present,
                e.worktree_path_present,
                e.stage_output_present,
                why,
            ),
        }
    };

    // Branch 1: terminal job_state — nothing to recover.
    if e.job_state == "done" {
        return mk(
            LaneState::Done,
            RecoveryAction::None,
            CleanCompletion,
            "terminal job_state done",
        );
    }
    if e.job_state == "failed" {
        return mk(
            LaneState::Failed,
            RecoveryAction::None,
            Failure,
            "terminal job_state failed",
        );
    }

    let is_plan_stage = crate::reconciliation::stage_rank(&e.stage) == Some(0);

    // Branch 2: AC2 same-worker grace-window — the ONLY same-worker path.
    if e.heartbeat == H::Fresh
        && e.lease == L::ValidActive
        && e.container_id_present
        && e.worktree_path_present
        && (e.session_id_present || is_plan_stage)
    {
        return mk(
            LaneState::Running,
            RecoveryAction::ResumeSameWorker,
            CleanCompletion,
            "AC2 same-worker grace window: consistent live evidence + valid lease",
        );
    }

    // Branch 3: stale within grace, still leased, worktree present — wait.
    if e.heartbeat == H::Stale && e.lease == L::ValidActive && e.worktree_path_present {
        return mk(
            LaneState::Stuck,
            RecoveryAction::WaitRetry,
            AmbiguousCrash,
            "stale heartbeat within grace but lease still valid — wait, do not requeue",
        );
    }

    // Branch 4: AC3 expired lease — never silently reuse.
    if e.lease == L::Expired {
        if e.worktree_path_present && e.container_id_present {
            return mk(
                LaneState::Crashed,
                RecoveryAction::Requeue,
                RunnerFailure,
                "AC3 expired lease with recoverable worktree+container evidence — requeue",
            );
        }
        return mk(
            LaneState::AttachNeeded,
            RecoveryAction::AttachManually,
            AmbiguousCrash,
            "AC3 expired lease without recoverable evidence — attach manually",
        );
    }

    // Branch 5: lost worker/session, no progress evidence — and NO
    // leftover container (a present `container_id` with no heartbeat /
    // lease / progress is NOT a clean lost-lane requeue; it is genuinely
    // ambiguous and falls THROUGH to branch 6, the more AC4-correct
    // classification). The `!e.container_id_present` guard is what makes
    // branch 6 reachable (without it B5's guard subsumes B6's).
    if e.heartbeat == H::Absent
        && e.lease == L::None
        && !e.stage_output_present
        && !e.container_id_present
    {
        if e.worktree_path_present {
            return mk(
                LaneState::Crashed,
                RecoveryAction::Requeue,
                AmbiguousCrash,
                "lost worker/session, no progress, no container, recoverable worktree — requeue",
            );
        }
        return mk(
            LaneState::AttachNeeded,
            RecoveryAction::AttachManually,
            AmbiguousCrash,
            "lost worker/session, no progress, no container, no worktree — attach manually",
        );
    }

    // Branch 6: ambiguous crash — container present (leftover), heartbeat
    // absent, lease not valid, no progress. Reachable because branch 5
    // now excludes the container-present case (`!e.container_id_present`).
    if e.container_id_present
        && e.heartbeat == H::Absent
        && e.lease != L::ValidActive
        && !e.stage_output_present
    {
        return mk(
            LaneState::AttachNeeded,
            RecoveryAction::AttachManually,
            AmbiguousCrash,
            "ambiguous crash: container present, heartbeat absent, lease not valid",
        );
    }

    // Branch 7: a stage may have completed but liveness lost — never
    // auto-resume a possibly-complete stage.
    if e.stage_output_present && e.heartbeat != H::Fresh {
        let co = if job_advanced_past_stage(&e.job_state, &e.stage) {
            CleanCompletion
        } else {
            AmbiguousCrash
        };
        return mk(
            LaneState::AttachNeeded,
            RecoveryAction::AttachManually,
            co,
            "stage output present but liveness lost — conservative attach (no auto-resume)",
        );
    }

    // Branch 8: residual / any unknown / inconsistent — fail-closed.
    mk(
        LaneState::AttachNeeded,
        RecoveryAction::AttachManually,
        AmbiguousCrash,
        "fail-closed: unknown/inconsistent evidence — no magical recovery",
    )
}
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p overmind --lib worker_recovery::classify_tests 2>&1 | tail -5`
Expected: PASS — `test result: ok. 16 passed; 0 failed`.

- [ ] **Step 5: clippy + fmt**

Run: `cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -3`
Expected: exit 0, no warnings.

Run: `cargo fmt --all -- --check`
Expected: no diff, exit 0.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/worker_recovery.rs
git commit -m "Issue 74: pure classify_lane_recovery core (8-branch precedence + ContainerOutcome) + exhaustive unit tests

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

Expected test delta after T2: +16 (`-p overmind` → 679; `--workspace` → 710).

---

## Task 3: Additive `state.rs` `active_lease_for_job` + `ActiveLeaseRow` + unit tests (D2)

**Files:**
- Modify: `crates/master/src/state.rs` — add `pub struct ActiveLeaseRow` after `AccountLeaseRow` (after line 255, before `HandoffEventRow` at line 257); add the `pub async fn active_lease_for_job` read in an `impl StateStore` block (place it immediately after `get_account_lease_for_job_latest`, after line 2323); add tests inside `recon_tests` (before its closing `}` at line 4641).

- [ ] **Step 1: Write the failing test (inside `recon_tests`, before its line-4641 `}`)**

Insert at the END of `mod recon_tests` (just before the module's closing `}` currently at line 4641) in `crates/master/src/state.rs`:

```rust
    fn alr_job(issue: i64, job: &str, state: &str, stage: &str) -> JobRow {
        JobRow {
            job_id: job.to_string(),
            attempt_id: format!("{job}-1"),
            issue_number: issue,
            state: state.to_string(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".to_string(),
            workflow_hash: "deadbeef".to_string(),
            account: "acct-seed".to_string(),
            lane: "lane-0".to_string(),
            stage: stage.to_string(),
            workpad_comment_id: format!("100{issue}"),
            created_at: "2026-05-19T00:00:00.000Z".to_string(),
            updated_at: "2026-05-19T00:00:00.000Z".to_string(),
            worktree_path: None,
            container_id: None,
            stage_output_path: None,
            branch_name: Some(format!("overmind/issue-{issue}")),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: None,
        }
    }

    async fn seed_acct(store: &StateStore, now: &str) {
        use crate::accounts::{AccountSnapshotInput, AuditActorKind};
        store
            .sync_accounts(
                &[AccountSnapshotInput {
                    account_id: "acct-seed".into(),
                    alias: "acct-seed-alias".into(),
                    group: "team-alpha".into(),
                    provider: "claude".into(),
                    credential_ref: "env:CLAUDE_TOKEN".into(),
                    enabled: true,
                    weight: 1,
                    max_concurrent_leases: 4,
                }],
                AuditActorKind::Master,
                now,
            )
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn active_lease_for_job_returns_the_single_unreleased_lease() {
        use crate::accounts::{LeaseAcquireOutcome, LeaseRequest};
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        let now = "2026-05-19T00:00:00.000Z";
        seed_acct(&store, now).await;
        store
            .claim_job(&alr_job(80, "job-80", "executing", "execute"))
            .await
            .unwrap();
        let acq = store
            .acquire_stage_attempt_lease(
                &LeaseRequest {
                    job_id: "job-80".into(),
                    attempt_id: "job-80-1".into(),
                    issue_number: 80,
                    stage: "execute".into(),
                    account_id: "acct-seed".into(),
                },
                now,
                "2026-05-19T01:00:00.000Z",
            )
            .await
            .unwrap();
        assert!(matches!(acq, LeaseAcquireOutcome::Acquired(_)));

        let row = store
            .active_lease_for_job("job-80")
            .await
            .unwrap()
            .expect("an unreleased lease must be found");
        assert_eq!(row.account_id, "acct-seed");
        assert_eq!(row.acquired_at, now);
        assert_eq!(row.expires_at, "2026-05-19T01:00:00.000Z");
        assert!(!row.lease_id.is_empty());
        // heartbeat_at == acquired_at == now right after acquire (the
        // lease INSERT writes heartbeat_at = now, not NULL).
        assert_eq!(row.heartbeat_at.as_deref(), Some(now));
    }

    #[tokio::test]
    async fn active_lease_for_job_none_when_no_lease_or_all_released() {
        use crate::accounts::{LeaseAcquireOutcome, LeaseRequest};
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        let now = "2026-05-19T00:00:00.000Z";
        // No lease at all.
        assert!(store
            .active_lease_for_job("job-nope")
            .await
            .unwrap()
            .is_none());
        // Acquire then release => no unreleased lease remains.
        seed_acct(&store, now).await;
        store
            .claim_job(&alr_job(81, "job-81", "executing", "execute"))
            .await
            .unwrap();
        let acq = store
            .acquire_stage_attempt_lease(
                &LeaseRequest {
                    job_id: "job-81".into(),
                    attempt_id: "job-81-1".into(),
                    issue_number: 81,
                    stage: "execute".into(),
                    account_id: "acct-seed".into(),
                },
                now,
                "2026-05-19T01:00:00.000Z",
            )
            .await
            .unwrap();
        let lease_id = match acq {
            LeaseAcquireOutcome::Acquired(a) => a.lease_id,
            other => panic!("expected Acquired, got {other:?}"),
        };
        store
            .release_lease(
                &lease_id,
                overmind::accounts::ReleaseReason::Completed,
                "2026-05-19T00:30:00.000Z",
                None,
            )
            .await
            .unwrap();
        assert!(
            store
                .active_lease_for_job("job-81")
                .await
                .unwrap()
                .is_none(),
            "a released lease must NOT be returned (released_at IS NULL predicate)"
        );
    }
```

NOTE for the executor: the `release_lease` call above uses the REAL 4-arg signature `release_lease(lease_id: &str, reason: accounts::ReleaseReason, now: &str, detail: Option<&str>)` (reason is the `accounts::ReleaseReason` enum — variant `Completed`; `detail` is `Option<&str>`, here `None`). Re-confirm the exact signature against `state.rs`/`accounts.rs` before running (`grep -nE "pub async fn release_lease" crates/master/src/state.rs` and `grep -nE "pub enum ReleaseReason" crates/master/src/accounts.rs`). If the real signature/variant differs, adapt ONLY the test's release call (the production `active_lease_for_job` code below is independent of it).

- [ ] **Step 2: Run it to verify it fails**

Run: `cargo test -p overmind --lib recon_tests::active_lease_for_job 2>&1 | tail -5`
Expected: FAIL — compile error `no method named active_lease_for_job` / `cannot find struct ActiveLeaseRow`.

- [ ] **Step 3: Write the minimal implementation**

(a) Add the struct after `AccountLeaseRow` (immediately after its closing `}` at line 255, before the `HandoffEventRow` doc comment at line 257) in `crates/master/src/state.rs`:

```rust
/// The single unreleased `account_leases` row for a job (#74 / D2 —
/// AC3 expiry awareness). A PURE additive read view; mirrors the EXACT
/// existing lease-row SELECT/column idiom (`get_account_lease_for_job_latest`).
/// `released_at IS NULL` is the unreleased predicate (verbatim from
/// `job_has_active_lease` / the acquire tx). The orchestrator compares
/// `expires_at` against `now` to derive `LeaseEvidence`; #74 NEVER
/// reuses/mutates the lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveLeaseRow {
    pub lease_id: String,
    pub account_id: String,
    pub acquired_at: String,
    pub expires_at: String,
    pub heartbeat_at: Option<String>,
}
```

(b) Add the read fn immediately after `get_account_lease_for_job_latest`'s closing (after line 2323, before the `link_retry_attempt` doc comment at line 2325) in `crates/master/src/state.rs`:

```rust
    /// #74 (Phase 2c / Slice 4, D2): the single UNRELEASED
    /// (`released_at IS NULL`) `account_leases` row for a job, or `None`.
    /// PURE additive read — NO schema/migration/JobRow/claim/ALTER
    /// change, NO change to lease acquisition. Mirrors the EXACT existing
    /// lease-row SELECT/column idiom (`get_account_lease_for_job_latest`)
    /// but projects only the five AC3-relevant columns and filters to
    /// the one unreleased lease (the same predicate
    /// `job_has_active_lease` / the acquire tx use). #74 reads this for
    /// expiry-aware `LeaseEvidence`; it NEVER reuses/mutates the lease.
    pub async fn active_lease_for_job(&self, job_id: &str) -> Result<Option<ActiveLeaseRow>> {
        let pool = self.pool.clone();
        let job_id = job_id.to_string();
        tokio::task::spawn_blocking(move || -> Result<Option<ActiveLeaseRow>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let row = conn
                .query_row(
                    "SELECT lease_id, account_id, acquired_at, expires_at,
                            heartbeat_at
                     FROM account_leases
                     WHERE job_id=?1 AND released_at IS NULL
                     ORDER BY acquired_at DESC, rowid DESC LIMIT 1",
                    [&job_id],
                    |r| {
                        Ok(ActiveLeaseRow {
                            lease_id: r.get(0)?,
                            account_id: r.get(1)?,
                            acquired_at: r.get(2)?,
                            expires_at: r.get(3)?,
                            heartbeat_at: r.get::<_, Option<String>>(4)?,
                        })
                    },
                )
                .optional()
                .context("active_lease_for_job")?;
            Ok(row)
        })
        .await
        .context("spawn_blocking active_lease_for_job")?
    }
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p overmind --lib recon_tests::active_lease_for_job 2>&1 | tail -5`
Expected: PASS — `test result: ok. 2 passed; 0 failed`.

- [ ] **Step 5: clippy + fmt + additive-only self-check**

Run: `cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -3`
Expected: exit 0.

Run: `cargo fmt --all -- --check`
Expected: no diff.

Run: `git diff origin/main -- crates/master/src/state.rs | grep -E 'DROP TABLE|DROP COLUMN|DELETE FROM|ALTER TABLE jobs|MIGRATIONS: &\[\(i64' ; echo "exit=$?"`
Expected: `exit=1` (grep found NOTHING — no destructive/jobs-ALTER/migration change).

Run: `git diff origin/main -- crates/master/src/state.rs | grep -E '^[-+].*pub struct JobRow' ; echo "exit=$?"`
Expected: `exit=1` (grep found NOTHING — `JobRow` struct unchanged).

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/state.rs
git commit -m "Issue 74: state — additive active_lease_for_job + ActiveLeaseRow (D2 AC3 expiry-aware read)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

Expected test delta after T3: +2 (`-p overmind` → 681; `--workspace` → 712).

---

## Task 4: `recover_workers` async orchestrator (reuse `list_non_terminal_jobs` + D2 + #71 persistence + per-job degrade) + orchestrator tests

**Files:**
- Modify: `crates/master/src/worker_recovery.rs` — append `recover_workers` (and helpers) after `classify_lane_recovery`; append a `#[cfg(test)] mod orchestrator_tests` after `classify_tests`.

- [ ] **Step 1: Write the failing test (append a new test module to `crates/master/src/worker_recovery.rs`)**

Append at the END of `crates/master/src/worker_recovery.rs`:

```rust
#[cfg(test)]
mod orchestrator_tests {
    use super::*;
    use crate::reconciliation::{LaneState, RecoveryAction};
    use crate::state::{JobRow, StateStore};

    const NOW: &str = "2026-05-19T12:00:00.000Z";

    async fn store() -> (tempfile::TempDir, StateStore) {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let s = StateStore::open(&url).await.unwrap();
        (dir, s)
    }

    fn job(issue: i64, id: &str, state: &str, stage: &str) -> JobRow {
        JobRow {
            job_id: id.to_string(),
            attempt_id: format!("{id}-1"),
            issue_number: issue,
            state: state.to_string(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".to_string(),
            workflow_hash: "deadbeef".to_string(),
            account: "acct-seed".to_string(),
            lane: "lane-0".to_string(),
            stage: stage.to_string(),
            workpad_comment_id: format!("100{issue}"),
            created_at: "2026-05-19T00:00:00.000Z".to_string(),
            updated_at: "2026-05-19T00:00:00.000Z".to_string(),
            worktree_path: None,
            container_id: None,
            stage_output_path: None,
            branch_name: Some(format!("overmind/issue-{issue}")),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: None,
        }
    }

    #[tokio::test]
    async fn empty_db_is_clean_zero_report() {
        let (_d, s) = store().await;
        let rep = recover_workers(&s, 30, NOW).await.unwrap();
        assert_eq!(rep.total, 0);
        assert_eq!(rep.lanes.len(), 0);
        assert_eq!(rep.needs_attention, 0);
    }

    #[tokio::test]
    async fn lost_worker_no_evidence_is_attach_needed_and_recorded() {
        let (_d, s) = store().await;
        // executing job, no heartbeat, no lease, no worktree => branch 5
        // no-worktree => AttachNeeded + needs_attention.
        s.claim_job(&job(90, "job-90", "executing", "execute"))
            .await
            .unwrap();
        let rep = recover_workers(&s, 30, NOW).await.unwrap();
        assert_eq!(rep.total, 1);
        let l = &rep.lanes[0];
        assert_eq!(l.issue_number, 90);
        assert_eq!(l.lane_state, LaneState::AttachNeeded);
        assert_eq!(l.recovery, RecoveryAction::AttachManually);
        assert_eq!(rep.needs_attention, 1);
        assert!(
            !l.rationale.contains("acct-seed"),
            "rationale operator-safe: {}",
            l.rationale
        );
        // The decision is durably recorded (#71 persistence).
        let decs = s.list_reconciliation_decisions("job-90").await.unwrap();
        assert_eq!(decs.len(), 1, "one reconciliation_decisions row recorded");
        assert_eq!(decs[0].to_lane_state, LaneState::AttachNeeded);
        let st = s
            .get_reconciliation_state("job-90")
            .await
            .unwrap()
            .expect("reconciliation_state upserted");
        assert_eq!(st.lane_state, LaneState::AttachNeeded);
        // AC5: the row links worktree/container/session ref columns.
        assert_eq!(st.worktree_path, None);
        assert_eq!(st.issue_number, 90);
    }

    #[tokio::test]
    async fn same_worker_grace_window_resumes_when_evidence_consistent() {
        use crate::accounts::{AccountSnapshotInput, AuditActorKind, LeaseRequest};
        let (_d, s) = store().await;
        s.sync_accounts(
            &[AccountSnapshotInput {
                account_id: "acct-seed".into(),
                alias: "acct-seed-alias".into(),
                group: "team-alpha".into(),
                provider: "claude".into(),
                credential_ref: "env:CLAUDE_TOKEN".into(),
                enabled: true,
                weight: 1,
                max_concurrent_leases: 4,
            }],
            AuditActorKind::Master,
            NOW,
        )
        .await
        .unwrap();
        // plan-stage job, fresh heartbeat (= NOW), valid lease (expires
        // in the future), worktree + container present => AC2 same-worker
        // (plan stage needs no session).
        let mut j = job(91, "job-91", "planning", "plan");
        j.worktree_path = Some("/tmp/wt/issue-91".into());
        j.container_id = Some("ctr-91".into());
        j.last_heartbeat_at = Some(NOW.to_string());
        s.claim_job(&j).await.unwrap();
        s.acquire_stage_attempt_lease(
            &LeaseRequest {
                job_id: "job-91".into(),
                attempt_id: "job-91-1".into(),
                issue_number: 91,
                stage: "plan".into(),
                account_id: "acct-seed".into(),
            },
            NOW,
            "2026-05-19T13:00:00.000Z",
        )
        .await
        .unwrap();
        let rep = recover_workers(&s, 30, NOW).await.unwrap();
        let l = &rep.lanes[0];
        assert_eq!(l.lane_state, LaneState::Running);
        assert_eq!(l.recovery, RecoveryAction::ResumeSameWorker);
        assert_eq!(l.container_outcome, ContainerOutcome::CleanCompletion);
        assert_eq!(rep.resumed_same_worker, 1);
        assert_eq!(rep.needs_attention, 0);
    }

    #[tokio::test]
    async fn one_bad_job_does_not_starve_the_pass_lesson_8b() {
        // Seed a prior reconciliation_state row for job-92 whose
        // lane_state is `done` (#71-terminal => any try_transition is
        // illegal). #74 must degrade THAT lane PER-JOB (needs_attention++,
        // durable lane_state held at Done — the row's reconciled_at/
        // decision/recovery_action/rationale ARE still rewritten) and
        // STILL process job-93.
        use crate::reconciliation::{
            JobClaimState, ReconciliationDecision, RecoveryAction as RA,
        };
        use crate::state::ReconciliationStateRow;
        let (_d, s) = store().await;
        s.claim_job(&job(92, "job-92", "executing", "execute"))
            .await
            .unwrap();
        s.claim_job(&job(93, "job-93", "executing", "execute"))
            .await
            .unwrap();
        s.upsert_reconciliation_state(&ReconciliationStateRow {
            job_id: "job-92".into(),
            attempt_id: "job-92-1".into(),
            issue_number: 92,
            claim_state: JobClaimState::Done,
            lane_state: LaneState::Done, // terminal — rejects everything
            decision: ReconciliationDecision::Done,
            recovery_action: RA::None,
            stage: "execute".into(),
            stage_attempt_id: None,
            lease_id: None,
            cooldown_id: None,
            workpad_comment_id: None,
            branch_name: None,
            pr_number: None,
            pr_url: None,
            worktree_path: None,
            container_id: None,
            session_id: None,
            reconciled_at: "2026-05-19T00:00:00.000Z".into(),
            created_at: "2026-05-19T00:00:00.000Z".into(),
            updated_at: "2026-05-19T00:00:00.000Z".into(),
        })
        .await
        .unwrap();
        let rep = recover_workers(&s, 30, NOW).await.unwrap();
        assert_eq!(rep.total, 2, "one bad lane must not abort the pass");
        let bad = rep.lanes.iter().find(|l| l.issue_number == 92).unwrap();
        assert!(
            bad.rationale.to_lowercase().contains("impossible")
                && bad.rationale.to_lowercase().contains("operator"),
            "bad lane carries impossible-transition operator guidance: {}",
            bad.rationale
        );
        // The terminal `done` durable lane_state is LEFT UNCHANGED
        // (only lane_state is held; the rest of the row is rewritten).
        let st92 = s
            .get_reconciliation_state("job-92")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            st92.lane_state,
            LaneState::Done,
            "fail-closed: impossible transition leaves the durable lane_state unchanged"
        );
        assert!(rep.needs_attention >= 1);
        assert!(rep.lanes.iter().any(|l| l.issue_number == 93));
    }

    #[tokio::test]
    async fn idempotent_second_pass_is_safe() {
        let (_d, s) = store().await;
        s.claim_job(&job(94, "job-94", "executing", "execute"))
            .await
            .unwrap();
        let r1 = recover_workers(&s, 30, NOW).await.unwrap();
        let r2 = recover_workers(&s, 30, NOW).await.unwrap();
        assert_eq!(r1.total, r2.total);
        assert_eq!(
            r1.lanes[0].to_lane_state, r2.lanes[0].to_lane_state,
            "second pass over an already-recovered lane is a safe no-op"
        );
    }

    #[tokio::test]
    async fn recover_workers_two_nonterminal_rows_same_issue_are_each_processed() {
        // I3 regression: the orchestrator iterates the enumerated
        // `list_non_terminal_jobs` rows DIRECTLY (no `find_job_by_issue`
        // per-issue re-read). `claim_job` is a plain `INSERT INTO jobs`
        // keyed on `job_id` (NOT `issue_number`), so two claims with the
        // SAME issue_number but distinct job_id/attempt_id create TWO
        // rows; `list_non_terminal_jobs` returns one row per `jobs` row
        // (no dedup). Each row IS a distinct lane and MUST be processed
        // exactly once — no N× inflation, no duplicate
        // reconciliation_decisions.
        let (_d, s) = store().await;
        s.claim_job(&job(95, "job-95a", "executing", "execute"))
            .await
            .unwrap();
        s.claim_job(&job(95, "job-95b", "executing", "execute"))
            .await
            .unwrap();
        let rep = recover_workers(&s, 30, NOW).await.unwrap();
        assert_eq!(
            rep.total, 2,
            "two non-terminal rows on the same issue => exactly 2 lanes \
             (no N× inflation, no per-issue collapse)"
        );
        let ids: std::collections::BTreeSet<_> =
            rep.lanes.iter().map(|l| l.job_id.clone()).collect();
        assert_eq!(
            ids,
            ["job-95a".to_string(), "job-95b".to_string()]
                .into_iter()
                .collect(),
            "exactly one report.lanes entry per distinct job_id"
        );
        // Each job_id has exactly ONE reconciliation_decisions row
        // (processed once — no duplicate decisions from a re-read).
        assert_eq!(
            s.list_reconciliation_decisions("job-95a").await.unwrap().len(),
            1
        );
        assert_eq!(
            s.list_reconciliation_decisions("job-95b").await.unwrap().len(),
            1
        );
    }

    #[tokio::test]
    async fn recover_workers_stuck_then_expired_lease_requeues_via_retryable() {
        // I4 regression (AC3): canonical two-pass path. Pass 1 recorded
        // a prior `Stuck` reconciliation_state (B3: stale heartbeat +
        // ValidActive lease + worktree). The lease later EXPIRES; the
        // classifier now wants `Crashed`+`Requeue` (B4-expired-
        // recoverable). #71's `Stuck` allowed set is
        // `[Stuck, Retryable, Failed, AttachNeeded, Running]` — it
        // EXCLUDES `Crashed`, so `Stuck.try_transition(Crashed)` is Err.
        // Without the narrow legal-nearest-recovery-target remap the
        // generic degrade would pin the lane at `Stuck`+`AttachManually`
        // and the AC3-mandated requeue would be SUPPRESSED. The remap
        // records `Retryable`+`Requeue` (Stuck->Retryable IS #71-legal;
        // the expired lease is still requeued, never silently reused).
        use crate::accounts::{AccountSnapshotInput, AuditActorKind, LeaseRequest};
        use crate::reconciliation::{
            JobClaimState, ReconciliationDecision, RecoveryAction as RA,
        };
        use crate::state::ReconciliationStateRow;
        let (_d, s) = store().await;
        s.sync_accounts(
            &[AccountSnapshotInput {
                account_id: "acct-seed".into(),
                alias: "acct-seed-alias".into(),
                group: "team-alpha".into(),
                provider: "claude".into(),
                credential_ref: "env:CLAUDE_TOKEN".into(),
                enabled: true,
                weight: 1,
                max_concurrent_leases: 4,
            }],
            AuditActorKind::Master,
            NOW,
        )
        .await
        .unwrap();
        let mut j = job(96, "job-96", "executing", "execute");
        j.worktree_path = Some("/tmp/wt/96".into());
        j.container_id = Some("ctr-96".into());
        s.claim_job(&j).await.unwrap();
        // Seed an EXPIRED lease (expires_at strictly before NOW).
        s.acquire_stage_attempt_lease(
            &LeaseRequest {
                job_id: "job-96".into(),
                attempt_id: "job-96-1".into(),
                issue_number: 96,
                stage: "execute".into(),
                account_id: "acct-seed".into(),
            },
            "2026-05-19T10:00:00.000Z",
            "2026-05-19T11:00:00.000Z", // expired by NOW (12:00)
        )
        .await
        .unwrap();
        // Seed the prior pass-1 `Stuck` reconciliation_state row.
        s.upsert_reconciliation_state(&ReconciliationStateRow {
            job_id: "job-96".into(),
            attempt_id: "job-96-1".into(),
            issue_number: 96,
            claim_state: JobClaimState::Active,
            lane_state: LaneState::Stuck,
            decision: ReconciliationDecision::Resume,
            recovery_action: RA::WaitRetry,
            stage: "execute".into(),
            stage_attempt_id: None,
            lease_id: None,
            cooldown_id: None,
            workpad_comment_id: None,
            branch_name: None,
            pr_number: None,
            pr_url: None,
            worktree_path: Some("/tmp/wt/96".into()),
            container_id: Some("ctr-96".into()),
            session_id: None,
            reconciled_at: "2026-05-19T11:30:00.000Z".into(),
            created_at: "2026-05-19T11:30:00.000Z".into(),
            updated_at: "2026-05-19T11:30:00.000Z".into(),
        })
        .await
        .unwrap();
        let rep = recover_workers(&s, 30, NOW).await.unwrap();
        let l = rep.lanes.iter().find(|l| l.issue_number == 96).unwrap();
        assert_eq!(
            l.to_lane_state,
            LaneState::Retryable,
            "Stuck->Crashed is #71-illegal; the AC3 requeue is recorded \
             as the legal-nearest target Retryable, NOT pinned at Stuck"
        );
        assert_eq!(
            l.recovery,
            RecoveryAction::Requeue,
            "AC3: the expired lease is REQUEUED, never silently reused"
        );
        // It is a clean requeue, NOT a Stuck-pinned AttachManually and
        // NOT counted as needs_attention.
        assert_ne!(l.recovery, RecoveryAction::AttachManually);
        assert_eq!(
            rep.needs_attention, 0,
            "the legal remap is a clean requeue, not operator attention"
        );
        // The durable reconciliation_state reflects Retryable+Requeue
        // (the AC3 requeue is persisted, the expired lease NOT reused).
        let st = s
            .get_reconciliation_state("job-96")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(st.lane_state, LaneState::Retryable);
        assert_ne!(st.recovery_action, RecoveryAction::ResumeSameWorker);
    }
}
```

- [ ] **Step 2: Run it to verify it fails**

Run: `cargo test -p overmind --lib worker_recovery::orchestrator_tests 2>&1 | tail -5`
Expected: FAIL — `cannot find function recover_workers in this scope`.

- [ ] **Step 3: Write the minimal implementation (append after `classify_lane_recovery`, before the test modules)**

Insert into `crates/master/src/worker_recovery.rs` immediately after `classify_lane_recovery`'s closing `}` (and before `#[cfg(test)] mod classify_tests`):

```rust
/// RFC3339-string time compare: `a > b` lexically. RFC3339 UTC `Z`
/// timestamps with fixed millisecond precision (the codebase's
/// `protocol::now_rfc3339` shape) sort lexically == chronologically.
/// PURE helper used ONLY by the orchestrator for the staleness/expiry
/// reduction — the classifier core never touches time.
fn rfc3339_gt(a: &str, b: &str) -> bool {
    a > b
}

/// Subtract `stale_threshold_seconds` from a `now` RFC3339 string,
/// yielding the oldest still-Fresh boundary. Fail-closed: an unparseable
/// `now` yields `None` so the caller treats heartbeat as NOT Fresh
/// (Stale/Absent — never a spurious resume).
fn stale_boundary(now: &str, stale_threshold_seconds: u64) -> Option<String> {
    use chrono::{DateTime, Utc};
    let now_dt: DateTime<Utc> = now.parse().ok()?;
    let boundary = now_dt - chrono::Duration::seconds(stale_threshold_seconds as i64);
    Some(
        boundary
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
            .to_string(),
    )
}

/// The thin async worker/lane-recovery orchestrator (D6/D8). It
/// enumerates every non-terminal job via #73's EXISTING
/// `state::list_non_terminal_jobs` (reuse — NO new enumerate) and
/// iterates those enumerated `JobRow`s DIRECTLY (mirrors #73's
/// `recover_on_restart` loop EXACTLY — NO `find_job_by_issue` re-read;
/// a per-issue re-read would N×-inflate processing when two
/// non-terminal rows share an issue, and the enumerated row already
/// carries state/stage/container_id/worktree_path/stage_output_path/
/// last_heartbeat_at/job_id/attempt_id/issue_number/workpad_comment_id/
/// branch_name/pr_number/pr_url). Per row it additionally pre-reads the
/// D2 `active_lease_for_job` and `session_id` presence from
/// `get_reconciliation_state` (`JobRow` has no `session_id`), does the
/// heartbeat-staleness time math + the lease-expiry comparison, builds
/// [`LaneEvidence`], calls the PURE [`classify_lane_recovery`], then
/// RECORDS a sanitized decision via #71's EXISTING persistence
/// (`record_reconciliation_decision` + `upsert_reconciliation_state`,
/// carrying the AC5 ref columns from the enumerated JobRow so the
/// decision is durably LINKED to worktree/checkpoint evidence — AC5).
/// An #71-impossible `LaneState::try_transition` from a prior reconcile
/// row's lane_state is degraded PER-JOB (needs_attention++, durable
/// lane_state LEFT UNCHANGED — `reconciled_at`/`decision`/
/// `recovery_action`/`rationale` ARE still rewritten, only `lane_state`
/// is held — the pass CONTINUES — lesson 8b); ONLY a genuine infra `?`
/// error aborts the whole pass. The narrow AC3 Stuck->Crashed/Requeue
/// case is legal-nearest-remapped to Retryable+Requeue BEFORE the
/// try_transition gate (see the inline comment). #74 DECIDES + RECORDS
/// ONLY — it NEVER starts a worker/container, NEVER reuses an expired
/// lease, NEVER touches FS/git/docker, NEVER writes the GitHub Workpad
/// (Workpad rendering is #76).
pub async fn recover_workers(
    state: &crate::state::StateStore,
    stale_threshold_seconds: u64,
    now: &str,
) -> anyhow::Result<WorkerRecoveryReport> {
    use anyhow::Context as _;
    use crate::reconciliation::ReconciliationDecision;
    use crate::state::{ReconciliationDecisionInput, ReconciliationStateRow};

    let jobs = state
        .list_non_terminal_jobs()
        .await
        .context("worker recovery: enumerating non-terminal jobs")?;
    let boundary = stale_boundary(now, stale_threshold_seconds);
    let mut report = WorkerRecoveryReport::default();

    // Iterate the enumerated `list_non_terminal_jobs` rows DIRECTLY
    // (mirror #73's `recover_on_restart` loop EXACTLY — it uses each
    // enumerated `job.*` field directly, NO `find_job_by_issue` re-read).
    // The enumerated `JobRow` already carries every field this
    // orchestrator needs (state, stage, container_id, worktree_path,
    // stage_output_path, last_heartbeat_at, job_id, attempt_id,
    // issue_number, workpad_comment_id, branch_name, pr_number, pr_url).
    // A per-issue re-read would N×-inflate processing when two
    // non-terminal `jobs` rows share an issue (each row IS a distinct
    // lane and must be processed once — no dedup, no duplicate
    // reconciliation_decisions).
    for job in jobs {
        // Heartbeat evidence — orchestrator time math (D3). Fail-closed:
        // unparseable boundary => never Fresh.
        let heartbeat = match (&job.last_heartbeat_at, &boundary) {
            (Some(hb), Some(b)) => {
                if rfc3339_gt(hb, b) || hb == b {
                    HeartbeatEvidence::Fresh
                } else {
                    HeartbeatEvidence::Stale
                }
            }
            (Some(_), None) => HeartbeatEvidence::Stale,
            (None, _) => HeartbeatEvidence::Absent,
        };

        // Lease evidence — orchestrator expiry compare (D3).
        let active = state
            .active_lease_for_job(&job.job_id)
            .await
            .with_context(|| {
                format!("worker recovery: active_lease_for_job {}", job.job_id)
            })?;
        let lease = match active {
            Some(a) => {
                if rfc3339_gt(&a.expires_at, now) {
                    LeaseEvidence::ValidActive
                } else {
                    LeaseEvidence::Expired
                }
            }
            None => LeaseEvidence::None,
        };

        // session_id is on ReconciliationStateRow, NOT JobRow (D5). No
        // row OR session_id None => session Absent.
        let prior = state
            .get_reconciliation_state(&job.job_id)
            .await
            .with_context(|| {
                format!(
                    "worker recovery: get_reconciliation_state {}",
                    job.job_id
                )
            })?;
        let session_id_present = prior
            .as_ref()
            .and_then(|r| r.session_id.as_ref())
            .is_some();

        let evidence = LaneEvidence {
            job_state: job.state.clone(),
            stage: job.stage.clone(),
            heartbeat,
            lease,
            container_id_present: job.container_id.is_some(),
            session_id_present,
            worktree_path_present: job.worktree_path.is_some(),
            stage_output_present: job.stage_output_path.is_some(),
        };

        let outcome = classify_lane_recovery(&evidence);

        // Validate the durable LaneState transition from the prior
        // reconcile row's lane_state (if any) via #71 try_transition.
        // Per-job degrade on an #71-impossible transition (lesson 8b):
        // do NOT change lane_state, surface needs_attention, CONTINUE
        // the pass.
        let from_lane = prior.as_ref().map(|r| r.lane_state);
        let mut want_lane = outcome.lane_state;
        let mut recovery = outcome.recovery;
        let mut container_outcome = outcome.container_outcome;
        let mut rationale = outcome.rationale.clone();

        // AC3 legal-nearest-recovery-target remap (NARROW, applied
        // BEFORE the try_transition gate, ONLY for the one canonical
        // AC3 case): #71's `Stuck` allowed set is
        // `[Stuck, Retryable, Failed, AttachNeeded, Running]` — it does
        // NOT include `Crashed`. The canonical AC3 path is: pass 1
        // records `Stuck` (B3: stale heartbeat + ValidActive lease +
        // worktree); the lease later expires; pass 2's classifier wants
        // `Crashed`+`Requeue` (B4-expired-recoverable). Without this
        // remap `Stuck.try_transition(Crashed)` is Err, the generic
        // degrade below would pin the lane at `Stuck`+`AttachManually`
        // and the AC3-mandated requeue would be SUPPRESSED. So: when the
        // classifier wants exactly `(Crashed, Requeue)` AND the prior
        // reconcile-row lane_state is `Stuck` (i.e. `Stuck ->Crashed` is
        // #71-illegal), record `Retryable`+`Requeue` instead — `Stuck ->
        // Retryable` IS legal per #71 and `Retryable`+`Requeue` still
        // satisfies AC3 ("expired/ambiguous lease → requeue, never
        // silently reused"). This is NOT a broad silent remap: it fires
        // ONLY for prior==Stuck && want==(Crashed,Requeue).
        if from_lane == Some(LaneState::Stuck)
            && want_lane == LaneState::Crashed
            && recovery == crate::reconciliation::RecoveryAction::Requeue
        {
            want_lane = LaneState::Retryable;
            // recovery stays Requeue (AC3 honored); container_outcome
            // unchanged (still the classifier's RunnerFailure).
            rationale = format!(
                "AC3 legal-nearest-recovery-target remap: prior \
                 lane_state Stuck cannot transition to Crashed (#71 \
                 Stuck allowed set excludes Crashed); recording \
                 Retryable+Requeue instead (Stuck->Retryable is legal; \
                 the expired lease is still requeued, never reused) — {}",
                outcome.rationale,
            );
        }

        let mut to_lane = want_lane;
        let mut impossible = false;
        if let Some(from) = from_lane {
            if let Err(e) = from.try_transition(want_lane) {
                impossible = true;
                to_lane = from; // unchanged
                recovery = crate::reconciliation::RecoveryAction::AttachManually;
                container_outcome = ContainerOutcome::AmbiguousCrash;
                rationale = format!(
                    "operator attention required (manual reconcile): \
                     impossible lane transition {}->{} ({}); durable \
                     lane_state left unchanged at '{}'; recovery wanted \
                     {} — {}",
                    e.from,
                    e.to,
                    e.kind,
                    from.as_str(),
                    want_lane.as_str(),
                    outcome.rationale,
                );
            }
        }

        // Record the sanitized decision (#71 persistence — AC6). The
        // claim_state is the pure #71 classifier over the durable
        // jobs.state (no PR hint needed here — recovery records lane
        // liveness; the claim vocabulary is recorded for the #71 row
        // completeness, consistent with #72/#73).
        let claim_state = crate::reconciliation::classify_job(
            &job.state,
            job.pr_number.is_some(),
        );
        let decision = match recovery {
            crate::reconciliation::RecoveryAction::ResumeSameWorker => {
                ReconciliationDecision::Resume
            }
            crate::reconciliation::RecoveryAction::Requeue => {
                ReconciliationDecision::Requeue
            }
            crate::reconciliation::RecoveryAction::WaitRetry => {
                ReconciliationDecision::Resume
            }
            crate::reconciliation::RecoveryAction::AttachManually => {
                ReconciliationDecision::PendingAttach
            }
            _ => ReconciliationDecision::Proceed,
        };

        state
            .record_reconciliation_decision(
                &ReconciliationDecisionInput {
                    job_id: job.job_id.clone(),
                    attempt_id: job.attempt_id.clone(),
                    issue_number: job.issue_number,
                    from_claim_state: prior.as_ref().map(|r| r.claim_state),
                    to_claim_state: claim_state,
                    from_lane_state: from_lane,
                    to_lane_state: to_lane,
                    decision,
                    recovery_action: recovery,
                    stage: job.stage.clone(),
                    stage_attempt_id: None,
                    rationale: rationale.clone(),
                },
                now,
            )
            .await
            .with_context(|| {
                format!(
                    "worker recovery: record_reconciliation_decision {}",
                    job.job_id
                )
            })?;

        state
            .upsert_reconciliation_state(&ReconciliationStateRow {
                job_id: job.job_id.clone(),
                attempt_id: job.attempt_id.clone(),
                issue_number: job.issue_number,
                claim_state,
                lane_state: to_lane,
                decision,
                recovery_action: recovery,
                stage: job.stage.clone(),
                stage_attempt_id: None,
                lease_id: None,
                cooldown_id: None,
                workpad_comment_id: Some(job.workpad_comment_id.clone()),
                branch_name: job.branch_name.clone(),
                pr_number: job.pr_number.clone(),
                pr_url: job.pr_url.clone(),
                worktree_path: job.worktree_path.clone(),
                container_id: job.container_id.clone(),
                session_id: prior.as_ref().and_then(|r| r.session_id.clone()),
                reconciled_at: now.to_string(),
                created_at: prior
                    .as_ref()
                    .map(|r| r.created_at.clone())
                    .unwrap_or_else(|| now.to_string()),
                updated_at: now.to_string(),
            })
            .await
            .with_context(|| {
                format!(
                    "worker recovery: upsert_reconciliation_state {}",
                    job.job_id
                )
            })?;

        match recovery {
            crate::reconciliation::RecoveryAction::ResumeSameWorker => {
                report.resumed_same_worker += 1
            }
            crate::reconciliation::RecoveryAction::Requeue => report.requeued += 1,
            crate::reconciliation::RecoveryAction::WaitRetry => report.wait_retry += 1,
            crate::reconciliation::RecoveryAction::AttachManually => {
                report.attach_needed += 1;
                report.needs_attention += 1;
            }
            crate::reconciliation::RecoveryAction::None => report.terminal += 1,
            _ => {}
        }
        if impossible {
            report.needs_attention += 1;
        }

        report.lanes.push(RecoveredLane {
            issue_number: job.issue_number,
            job_id: job.job_id.clone(),
            lane_state: to_lane,
            recovery,
            container_outcome,
            from_lane_state: from_lane,
            to_lane_state: to_lane,
            rationale,
        });
        report.total += 1;
    }
    Ok(report)
}
```

NOTE for the executor: the `chrono` crate is already a dependency of `crates/master` (it underpins `protocol::now_rfc3339`). Confirm with `grep -nE '^chrono' crates/master/Cargo.toml`. If `chrono` is NOT a direct dependency, replace `stale_boundary` with the existing time helper used by the heartbeat reaper (`grep -rnE "stale_threshold|Duration::seconds|last_heartbeat_at <" crates/master/src/heartbeat.rs` to find the codebase's exact RFC3339 staleness idiom) and mirror it verbatim — do NOT add a new dependency.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p overmind --lib worker_recovery::orchestrator_tests 2>&1 | tail -5`
Expected: PASS — `test result: ok. 7 passed; 0 failed`.

Run: `cargo test -p overmind --lib worker_recovery 2>&1 | tail -3`
Expected: PASS — all worker_recovery unit tests green (16 classify + 7 orchestrator = 23).

- [ ] **Step 5: clippy + fmt + freeze re-check**

Run: `cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -3`
Expected: exit 0. (`JobClaimState` is used only transitively in `recover_workers` — via `classify_job`'s inferred return type plus the `ReconciliationDecisionInput`/`ReconciliationStateRow` field types — so it is intentionally NOT named in the `use crate::reconciliation::{...}` import and there is NO `let _ = JobClaimState::Active;` suppressant. gemini-code-assist PR-#82 medium cleanup, applied; clippy `-D warnings` is clean with the import scoped to `ReconciliationDecision` only.)

Run: `cargo fmt --all -- --check`
Expected: no diff.

Run: `git diff --stat origin/main -- crates/master/src/restart_recovery.rs crates/master/src/reconcile_guard.rs crates/master/src/reconciliation.rs crates/master/src/dispatch.rs crates/master/src/daemon.rs crates/master/src/dispatch_guard.rs crates/master/src/plan_gate.rs crates/master/src/workpad.rs`
Expected: EMPTY (8 frozen files byte-unchanged).

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/worker_recovery.rs
git commit -m "Issue 74: recover_workers async orchestrator (reuse list_non_terminal_jobs + D2 + #71 persistence; per-job degrade lesson-8b)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

Expected test delta after T4: +7 (`-p overmind` → 688; `--workspace` → 719). (Was +5; patches I3 and I4 each add one orchestrator test: `recover_workers_two_nonterminal_rows_same_issue_are_each_processed` + `recover_workers_stuck_then_expired_lease_requeues_via_retryable`.)

---

## Task 5: AC7 integration suite (`crates/master/tests/worker_recovery_lifecycle.rs`)

**Files:**
- Create: `crates/master/tests/worker_recovery_lifecycle.rs`

- [ ] **Step 1: Write the failing test file**

Create `crates/master/tests/worker_recovery_lifecycle.rs` with EXACTLY:

```rust
//! Issue #74 (Phase 2c / Slice 4) — Worker container & session
//! interruption recovery integration over a real temp StateStore.
//! AC7: stale heartbeat / clean container exit / crashed container /
//! lost session / expired lease / ambiguous dirty worktree. Mirrors the
//! restart_recovery_lifecycle.rs fixture idiom.

use overmind::accounts::{AccountSnapshotInput, AuditActorKind, LeaseRequest};
use overmind::reconciliation::{LaneState, RecoveryAction};
use overmind::state::{JobRow, StateStore};
use overmind::worker_recovery::{recover_workers, ContainerOutcome};

const NOW: &str = "2026-05-19T12:00:00.000Z";
const PAST_HB: &str = "2026-05-19T11:00:00.000Z"; // 1h old => Stale (thr 30s)
const FUTURE_EXP: &str = "2026-05-19T13:00:00.000Z";
const PAST_EXP: &str = "2026-05-19T11:30:00.000Z";

fn tmp_url() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let url = format!("sqlite://{}", dir.path().join("state.db").display());
    (dir, url)
}

fn job(issue: i64, id: &str, state: &str, stage: &str) -> JobRow {
    JobRow {
        job_id: id.to_string(),
        attempt_id: format!("{id}-1"),
        issue_number: issue,
        state: state.to_string(),
        workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".to_string(),
        workflow_hash: "deadbeef".to_string(),
        account: "acct-seed".to_string(),
        lane: "lane-0".to_string(),
        stage: stage.to_string(),
        workpad_comment_id: format!("100{issue}"),
        created_at: "2026-05-19T00:00:00.000Z".to_string(),
        updated_at: "2026-05-19T00:00:00.000Z".to_string(),
        worktree_path: None,
        container_id: None,
        stage_output_path: None,
        branch_name: Some(format!("overmind/issue-{issue}")),
        pr_number: None,
        pr_url: None,
        last_heartbeat_at: None,
    }
}

async fn seed_acct(s: &StateStore) {
    s.sync_accounts(
        &[AccountSnapshotInput {
            account_id: "acct-seed".into(),
            alias: "acct-seed-alias".into(),
            group: "team-alpha".into(),
            provider: "claude".into(),
            credential_ref: "env:CLAUDE_TOKEN".into(),
            enabled: true,
            weight: 1,
            max_concurrent_leases: 4,
        }],
        AuditActorKind::Master,
        NOW,
    )
    .await
    .unwrap();
}

async fn lease(s: &StateStore, job_id: &str, issue: i64, stage: &str, expires: &str) {
    s.acquire_stage_attempt_lease(
        &LeaseRequest {
            job_id: job_id.into(),
            attempt_id: format!("{job_id}-1"),
            issue_number: issue,
            stage: stage.into(),
            account_id: "acct-seed".into(),
        },
        NOW,
        expires,
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn stale_heartbeat_still_leased_is_stuck_wait_retry() {
    let (_d, url) = tmp_url();
    let s = StateStore::open(&url).await.unwrap();
    seed_acct(&s).await;
    let mut j = job(100, "job-100", "executing", "execute");
    j.worktree_path = Some("/tmp/wt/100".into());
    j.container_id = Some("ctr-100".into());
    j.last_heartbeat_at = Some(PAST_HB.into()); // old => Stale
    s.claim_job(&j).await.unwrap();
    lease(&s, "job-100", 100, "execute", FUTURE_EXP).await; // valid
    let rep = recover_workers(&s, 30, NOW).await.unwrap();
    let l = &rep.lanes[0];
    assert_eq!(l.lane_state, LaneState::Stuck);
    assert_eq!(l.recovery, RecoveryAction::WaitRetry);
    assert_eq!(l.container_outcome, ContainerOutcome::AmbiguousCrash);
}

#[tokio::test]
async fn clean_container_exit_terminal_job_is_done_none_clean() {
    // A job that reached `pr_opened` (advanced past verify) with stale
    // heartbeat + stage_output present => the worker container exited
    // cleanly after completing the stage; #74 is conservative
    // (AttachNeeded) but the ContainerOutcome reflects CleanCompletion
    // because the job advanced. (AC4 "where evidence permits".)
    let (_d, url) = tmp_url();
    let s = StateStore::open(&url).await.unwrap();
    let mut j = job(101, "job-101", "pr_opened", "verify");
    j.stage_output_path = Some("/tmp/so/101.json".into());
    j.last_heartbeat_at = Some(PAST_HB.into());
    s.claim_job(&j).await.unwrap();
    let rep = recover_workers(&s, 30, NOW).await.unwrap();
    let l = &rep.lanes[0];
    assert_eq!(l.container_outcome, ContainerOutcome::CleanCompletion);
    assert_eq!(l.lane_state, LaneState::AttachNeeded);
}

#[tokio::test]
async fn crashed_container_no_progress_is_attach_or_crashed() {
    // container_id set + heartbeat absent + no lease + no stage_output +
    // no worktree => fail-closed AttachNeeded (branch 6).
    let (_d, url) = tmp_url();
    let s = StateStore::open(&url).await.unwrap();
    let mut j = job(102, "job-102", "executing", "execute");
    j.container_id = Some("ctr-102".into());
    s.claim_job(&j).await.unwrap();
    let rep = recover_workers(&s, 30, NOW).await.unwrap();
    let l = &rep.lanes[0];
    assert_eq!(l.lane_state, LaneState::AttachNeeded);
    assert_eq!(l.recovery, RecoveryAction::AttachManually);
    assert_eq!(l.container_outcome, ContainerOutcome::AmbiguousCrash);
    assert!(rep.needs_attention >= 1);
}

#[tokio::test]
async fn lost_session_execute_stage_is_not_resumed() {
    // execute-stage job, fresh heartbeat, valid lease, worktree+container
    // present, but session ABSENT (no reconciliation_state row) and NOT
    // plan stage => the AC2 same-worker path is NOT taken => fail-closed.
    let (_d, url) = tmp_url();
    let s = StateStore::open(&url).await.unwrap();
    seed_acct(&s).await;
    let mut j = job(103, "job-103", "executing", "execute");
    j.worktree_path = Some("/tmp/wt/103".into());
    j.container_id = Some("ctr-103".into());
    j.last_heartbeat_at = Some(NOW.into()); // fresh
    s.claim_job(&j).await.unwrap();
    lease(&s, "job-103", 103, "execute", FUTURE_EXP).await;
    let rep = recover_workers(&s, 30, NOW).await.unwrap();
    let l = &rep.lanes[0];
    assert_ne!(
        l.recovery,
        RecoveryAction::ResumeSameWorker,
        "lost session on a non-plan stage must NOT resume same worker"
    );
    assert_eq!(l.lane_state, LaneState::AttachNeeded);
}

#[tokio::test]
async fn expired_lease_recoverable_is_crashed_requeue_runner_failure() {
    let (_d, url) = tmp_url();
    let s = StateStore::open(&url).await.unwrap();
    seed_acct(&s).await;
    let mut j = job(104, "job-104", "executing", "execute");
    j.worktree_path = Some("/tmp/wt/104".into());
    j.container_id = Some("ctr-104".into());
    j.last_heartbeat_at = Some(PAST_HB.into());
    s.claim_job(&j).await.unwrap();
    lease(&s, "job-104", 104, "execute", PAST_EXP).await; // expired
    let rep = recover_workers(&s, 30, NOW).await.unwrap();
    let l = &rep.lanes[0];
    assert_eq!(l.lane_state, LaneState::Crashed);
    assert_eq!(l.recovery, RecoveryAction::Requeue);
    assert_eq!(l.container_outcome, ContainerOutcome::RunnerFailure);
    // AC3: the expired lease is NOT silently reused — the durable
    // reconciliation_state records Crashed/Requeue, not Running/Resume.
    let st = s.get_reconciliation_state("job-104").await.unwrap().unwrap();
    assert_eq!(st.lane_state, LaneState::Crashed);
    assert_ne!(st.recovery_action, RecoveryAction::ResumeSameWorker);
}

#[tokio::test]
async fn ambiguous_dirty_worktree_is_fail_closed_attach() {
    // worktree present but everything else ambiguous (no heartbeat, no
    // lease, no container, no stage_output) => branch 5 with worktree =>
    // Crashed+Requeue (recoverable worktree). This is the "dirty
    // worktree" recoverable shape; the AC6 rationale stays sanitized.
    let (_d, url) = tmp_url();
    let s = StateStore::open(&url).await.unwrap();
    let mut j = job(105, "job-105", "executing", "execute");
    j.worktree_path = Some("/tmp/wt/105-dirty".into());
    s.claim_job(&j).await.unwrap();
    let rep = recover_workers(&s, 30, NOW).await.unwrap();
    let l = &rep.lanes[0];
    assert_eq!(l.lane_state, LaneState::Crashed);
    assert_eq!(l.recovery, RecoveryAction::Requeue);
    assert!(
        !l.rationale.contains("acct-seed") && !l.rationale.contains("claude"),
        "AC6: recorded rationale is operator-safe (no raw account/provider): {}",
        l.rationale
    );
    // AC6: the durably-recorded decision rationale is also sanitized.
    let decs = s.list_reconciliation_decisions("job-105").await.unwrap();
    assert!(!decs[0].rationale.contains("acct-seed"));
}

#[tokio::test]
async fn never_starts_worker_or_acquires_lease() {
    // Sanity invariant: a no-evidence non-terminal job is recovered with
    // ZERO new account_leases rows (the pass acquires NO lease).
    let (dir, url) = tmp_url();
    let s = StateStore::open(&url).await.unwrap();
    s.claim_job(&job(106, "job-106", "executing", "execute"))
        .await
        .unwrap();
    recover_workers(&s, 30, NOW).await.unwrap();
    let db = dir.path().join("state.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    let n: i64 = conn
        .query_row("SELECT COUNT(*) FROM account_leases", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0, "the worker-recovery pass acquires NO lease");
}
```

- [ ] **Step 2: Run it to verify it fails**

Run: `cargo test -p overmind --test worker_recovery_lifecycle 2>&1 | tail -5`
Expected: FAIL — compile error until the public API (`overmind::worker_recovery::recover_workers` / `ContainerOutcome`) is reachable; since T1–T4 are committed it should COMPILE and the tests should PASS. If any assertion fails, the test surfaced a real classifier/orchestrator bug — fix the production code in `worker_recovery.rs` (NOT the test), re-run.

- [ ] **Step 3: Confirm pass (no separate impl step — production code exists from T2/T4)**

Run: `cargo test -p overmind --test worker_recovery_lifecycle 2>&1 | tail -5`
Expected: PASS — `test result: ok. 7 passed; 0 failed`.

- [ ] **Step 4: clippy + fmt**

Run: `cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -3`
Expected: exit 0.

Run: `cargo fmt --all -- --check`
Expected: no diff.

- [ ] **Step 5: Commit**

```bash
git add crates/master/tests/worker_recovery_lifecycle.rs
git commit -m "Issue 74: AC7 worker_recovery_lifecycle integration (stale hb/clean exit/crash/lost session/expired lease/dirty worktree)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

Expected test delta after T5: +7 (`-p overmind` → 695; `--workspace` → 726).

---

## Task 6: CLI verb `recover-workers` + `run_dispatch_once` after-#73 wiring + cli.rs exit-code tests

**Files:**
- Modify: `crates/master/src/main.rs` — add `Commands::RecoverWorkers { repo_path }` clap variant (after the `RecoverRestart` variant, before `AccountDisable`, lines ~275–276); add the dispatch arm (after the `RecoverRestart` arm, line ~384); add `run_recover_workers` fn (after `run_recover_restart`, after line 1426); add the additive `recover_workers` call in `run_dispatch_once` (immediately after line 1233, before line 1234).
- Modify: `crates/master/tests/cli.rs` — append `recover-workers` exit-code tests.

- [ ] **Step 1: Write the failing CLI tests (append to `crates/master/tests/cli.rs`)**

Append at the END of `crates/master/tests/cli.rs`:

```rust
// ---------------------------------------------------------------------------
// Issue 74 Task 6: `recover-workers` CLI verb. Mirrors the recover-restart
// CLI idiom (cfg YAML + StateStore::open seed + install_fake_gh PATH shim +
// bin()). The verb runs a lane-liveness recovery pass over every
// non-terminal job. Exit 0 clean, 2 on needs-attention OR bad config, 1 on
// runtime/DB/slug infra. The #73 recover-restart + #72 reconcile-dispatch
// verbs MUST be unchanged (shared main.rs regression guard).
// ---------------------------------------------------------------------------

#[test]
fn recover_workers_infra_error_on_missing_db_exits_1() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("nope"), b"not-a-dir").unwrap();
    let cfg = tmp.path().join("cfg.yaml");
    std::fs::write(
        &cfg,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{}/nope/state.db\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\n  nfs_host: \"localhost\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\n",
            tmp.path().display()
        ),
    )
    .unwrap();
    let out = std::process::Command::new(bin())
        .args(["--config", cfg.to_str().unwrap(), "recover-workers"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "DB open error => infra exit 1");
}

#[test]
fn recover_workers_clean_pass_exits_0() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("state.db");
    let cfg = tmp.path().join("cfg.yaml");
    std::fs::write(
        &cfg,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{}\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\n  nfs_host: \"localhost\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\n",
            db.display()
        ),
    )
    .unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let url = format!("sqlite://{}", db.display());
        overmind::state::StateStore::open(&url).await.unwrap();
    });
    let (bin_dir, repo_dir) = install_fake_gh(tmp.path());
    let orig_path = std::env::var("PATH").unwrap_or_default();
    let new_path = format!("{}:{}", bin_dir.display(), orig_path);
    let out = std::process::Command::new(bin())
        .env("PATH", &new_path)
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "recover-workers",
            "--repo-path",
            repo_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "clean (no non-terminal jobs) => zero needs-attention => exit 0"
    );
}

#[test]
fn recover_workers_needs_attention_exits_2() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("state.db");
    let cfg = tmp.path().join("cfg.yaml");
    std::fs::write(
        &cfg,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{}\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\n  nfs_host: \"localhost\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\n",
            db.display()
        ),
    )
    .unwrap();
    // An `executing` job with NO heartbeat/lease/worktree => lost worker
    // no-evidence => AttachNeeded => needs_attention => CLI exit 2.
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let url = format!("sqlite://{}", db.display());
        let store = overmind::state::StateStore::open(&url).await.unwrap();
        store
            .claim_job(&overmind::state::JobRow {
                job_id: "job-994".into(),
                attempt_id: "job-994-1".into(),
                issue_number: 994,
                state: "executing".into(),
                workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
                workflow_hash: "deadbeef".into(),
                account: "acct-seed".into(),
                lane: "lane-0".into(),
                stage: "execute".into(),
                workpad_comment_id: "1009".into(),
                created_at: "2026-05-19T00:00:00.000Z".into(),
                updated_at: "2026-05-19T00:00:00.000Z".into(),
                worktree_path: None,
                container_id: None,
                stage_output_path: None,
                branch_name: Some("overmind/issue-994".into()),
                pr_number: None,
                pr_url: None,
                last_heartbeat_at: None,
            })
            .await
            .unwrap();
    });
    let (bin_dir, repo_dir) = install_fake_gh(tmp.path());
    let orig_path = std::env::var("PATH").unwrap_or_default();
    let new_path = format!("{}:{}", bin_dir.display(), orig_path);
    let out = std::process::Command::new(bin())
        .env("PATH", &new_path)
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "recover-workers",
            "--repo-path",
            repo_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "lost-worker no-evidence => AttachNeeded needs-attention => exit 2"
    );
}

#[test]
fn recover_workers_bad_config_exits_2() {
    // A missing config file => config-class error => exit 2 (codebase
    // config-class exit-2 convention, same as recover-restart).
    let out = std::process::Command::new(bin())
        .args(["--config", "/no/such/cfg.yaml", "recover-workers"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "bad config => exit 2");
}
```

- [ ] **Step 2: Run it to verify it fails**

Run: `cargo test -p overmind --test cli recover_workers 2>&1 | tail -5`
Expected: FAIL — clap rejects the unknown `recover-workers` subcommand (the verb is not wired yet), so the exit codes will not match (the missing-DB / clean / needs-attention tests will see clap's usage-error exit 2 instead of 1/0/2 as asserted, and the build is fine).

- [ ] **Step 3: Wire the CLI verb + dispatch arm + run_recover_workers + run_dispatch_once call**

(a) In `crates/master/src/main.rs`, add the clap variant immediately AFTER the `RecoverRestart { ... }` variant (after line 275 `}`, before the `/// Phase 2b (#64): ... AccountDisable` doc at line 276):

```rust
    /// Phase 2c (#74): worker container & session interruption recovery
    /// — run a lane-liveness recovery pass over every non-terminal job
    /// BEFORE normal dispatch. Classifies worker-restart / stale-heartbeat
    /// / container-exit / session-interruption / lost-lane into typed #71
    /// LaneStates from DURABLE evidence; attempts same-worker grace-window
    /// recovery ONLY when evidence is consistent + the lease is valid;
    /// NEVER reuses an expired lease, starts a worker, or writes the
    /// Workpad. Exit 0 clean, 2 on needs-attention OR bad config (codebase
    /// config-class exit-2 convention), 1 on runtime/DB/slug infra error.
    RecoverWorkers {
        /// Prepared local repo (used to resolve the GitHub repo slug,
        /// kept for parity with recover-restart; #74 does NO gh call).
        #[arg(long, value_name = "PATH", default_value = ".")]
        repo_path: std::path::PathBuf,
    },
```

(b) Add the dispatch arm immediately AFTER the `RecoverRestart` arm (after line 384's `}` , before `Some(Commands::AccountDisable ...)` at line 385):

```rust
        Some(Commands::RecoverWorkers { repo_path }) => {
            run_recover_workers(&cli.config, &repo_path)
        }
```

(c) Add `run_recover_workers` immediately AFTER `run_recover_restart`'s closing `}` (after line 1426, before `fn run_claim_issue` at line 1428):

```rust
fn run_recover_workers(config_path: &std::path::Path, repo_path: &std::path::Path) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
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
        let state = match overmind::state::StateStore::open(&cfg.master.database_url).await {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        // Resolve the repo slug only for parity with recover-restart's
        // CLI shape (a slug failure is infra, exit 1). #74 does NO gh
        // call — all evidence is durable DB.
        let _repo = match overmind::workpad::GhWorkpadStore::from_repo_path(repo_path) {
            Ok(w) => w.slug().to_string(),
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "recover-workers: resolving repo slug failed: {e:#}"
                );
                return ExitCode::from(1);
            }
        };
        let stale = cfg.heartbeat_settings().stale_threshold_seconds;
        let now = overmind::protocol::now_rfc3339();
        match overmind::worker_recovery::recover_workers(&state, stale, &now).await {
            Ok(report) => {
                let summary = format!(
                    "recover-workers: total={} resumed_same_worker={} \
                     requeued={} wait_retry={} attach_needed={} \
                     terminal={} needs_attention={}",
                    report.total,
                    report.resumed_same_worker,
                    report.requeued,
                    report.wait_retry,
                    report.attach_needed,
                    report.terminal,
                    report.needs_attention,
                );
                for l in &report.lanes {
                    println!(
                        "issue {} job {}: lane_state={} recovery={} \
                         container_outcome={:?} {:?}->{} — {}",
                        l.issue_number,
                        l.job_id,
                        l.lane_state.as_str(),
                        l.recovery.as_str(),
                        l.container_outcome,
                        l.from_lane_state.map(|s| s.as_str()),
                        l.to_lane_state.as_str(),
                        l.rationale,
                    );
                }
                if report.needs_attention > 0 {
                    let _ = writeln!(io::stderr(), "{summary}");
                    ExitCode::from(2)
                } else {
                    println!("{summary}");
                    ExitCode::SUCCESS
                }
            }
            Err(e) => {
                let _ = writeln!(io::stderr(), "recover-workers failed: {e:#}");
                ExitCode::from(1)
            }
        }
    })
}
```

(d) Add the additive `recover_workers` call in `run_dispatch_once` immediately AFTER the #73 block (after line 1233's closing `}` of the `if let Err(e) = …recover_on_restart…` block, BEFORE line 1234 `let source = …`):

```rust
        // Phase 2c (#74): worker/lane interruption recovery runs
        // immediately AFTER #73's master restart recovery and BEFORE
        // normal dispatch (both recovery passes run before normal
        // dispatch). It classifies worker-restart/stale-heartbeat/
        // container-exit/session-interruption/lost-lane into typed #71
        // LaneStates from DURABLE evidence and RECORDS a sanitized
        // decision; it acquires NO lease, starts NO worker, touches NO
        // FS/git/docker, writes NO Workpad. Like #73 it runs before
        // EVERY `dispatch-once` BY DESIGN (continuous IDEMPOTENT
        // self-heal — overmind has no daemon startup moment; a clean
        // non-terminal set is a fast no-op). Fail-closed: a
        // `recover_workers` INFRA error fails this whole round BEFORE any
        // dispatch (no partial dispatch on a half-recovered DB).
        let worker_recovery_now = overmind::protocol::now_rfc3339();
        let worker_stale = cfg.heartbeat_settings().stale_threshold_seconds;
        if let Err(e) = overmind::worker_recovery::recover_workers(
            &state,
            worker_stale,
            &worker_recovery_now,
        )
        .await
        {
            let _ = writeln!(
                io::stderr(),
                "dispatch-once: worker recovery pass failed: {e:#}"
            );
            return ExitCode::from(1);
        }
```

- [ ] **Step 4: Run the CLI tests to verify they pass**

Run: `cargo test -p overmind --test cli recover_workers 2>&1 | tail -5`
Expected: PASS — `test result: ok. 4 passed; 0 failed`.

Run: `cargo test -p overmind --test cli recover_restart 2>&1 | tail -3` and `cargo test -p overmind --test cli reconcile_dispatch 2>&1 | tail -3`
Expected: BOTH PASS unchanged (shared main.rs regression guard — #73/#72 verbs intact).

Run: `cargo test -p overmind --test cli dispatch_once 2>&1 | tail -3`
Expected: PASS — the additive `recover_workers` call in `run_dispatch_once` did not break the existing dispatch-once CLI tests (idempotent fast no-op on their fixtures).

- [ ] **Step 5: clippy + fmt + freeze re-check**

Run: `cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -3`
Expected: exit 0.

Run: `cargo fmt --all -- --check`
Expected: no diff.

Run: `git diff --stat origin/main -- crates/master/src/dispatch.rs crates/master/src/daemon.rs crates/master/src/restart_recovery.rs crates/master/src/reconcile_guard.rs crates/master/src/reconciliation.rs crates/master/src/dispatch_guard.rs crates/master/src/plan_gate.rs crates/master/src/workpad.rs`
Expected: EMPTY (8 frozen files byte-unchanged).

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/main.rs crates/master/tests/cli.rs
git commit -m "Issue 74: recover-workers CLI verb + run_dispatch_once after-#73 wiring + cli exit-code tests

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

Expected test delta after T6: +4 (`-p overmind` → 699; `--workspace` → 730).

---

## Task 7: CONTEXT.md term + docs.rs guard (D10)

**Files:**
- Modify: `CONTEXT.md` — insert the new term between line 185 (`_Avoid_: dispatch guard, …`) and line 187 (`**Workpad Liveness Exposure**:`).
- Modify: `crates/master/tests/docs.rs` — append the guard test.

- [ ] **Step 1: Write the failing guard test (append to `crates/master/tests/docs.rs`)**

Append at the END of `crates/master/tests/docs.rs`:

```rust
#[test]
fn context_defines_worker_session_recovery_after_master_restart_recovery() {
    let s = std::fs::read_to_string("../../CONTEXT.md")
        .expect("CONTEXT.md must be readable from the master test cwd");
    let restart = s
        .find("**Master Restart Recovery**:")
        .expect("the #73 term must exist");
    let worker = s
        .find("**Worker Session Recovery**:")
        .expect("the #74 term must exist");
    let liveness = s
        .find("**Workpad Liveness Exposure**:")
        .expect("the next term must exist");
    assert!(
        restart < worker && worker < liveness,
        "Worker Session Recovery must sit AFTER the #73 term and BEFORE \
         Workpad Liveness Exposure (restart={restart} worker={worker} \
         liveness={liveness})"
    );
    let body = &s[worker..liveness];
    for needle in [
        "#74",
        "classify_lane_recovery",
        "active_lease_for_job",
        "LaneState",
        "ResumeSameWorker",
        "no magical recovery",
        "fail-closed",
        "#75",
        "#76",
    ] {
        assert!(
            body.contains(needle),
            "the #74 term body must mention {needle:?}; body:\n{body}"
        );
    }
}
```

- [ ] **Step 2: Run it to verify it fails**

Run: `cargo test -p overmind --test docs context_defines_worker_session_recovery 2>&1 | tail -5`
Expected: FAIL — `the #74 term must exist` panic (CONTEXT.md does not yet contain `**Worker Session Recovery**:`).

- [ ] **Step 3: Add the CONTEXT.md term**

In `CONTEXT.md`, insert this block between the current line 185 (the `_Avoid_: dispatch guard, reconciliation guard, workpad reconciler, worker recovery, stale-job auto-restart` line that ends the **Master Restart Recovery** term) and the current line 187 (`**Workpad Liveness Exposure**:`). Insert a blank line, then:

```markdown
**Worker Session Recovery**:
The master-owned LANE-LIVENESS recovery pass (`worker_recovery` module, Issue #74) — the lane-level analogue of the #73 **Master Restart Recovery** (which recovers job `jobs.state`). It runs immediately AFTER #73's `recover_on_restart` and BEFORE normal dispatch (an additive call in `run_dispatch_once` plus the additive `recover-workers` CLI verb); because dispatch is CLI/scheduler-invoked it runs before EVERY `dispatch-once` BY DESIGN — a continuous, IDEMPOTENT self-heal (a fast no-op when there is nothing to recover), NOT a one-shot hook. It enumerates non-terminal jobs via #73's `state::list_non_terminal_jobs` (reuse — no new enumerate) and iterates those enumerated `JobRow`s DIRECTLY (mirrors #73's `recover_on_restart` loop — NO `find_job_by_issue` per-issue re-read, so two non-terminal rows sharing an issue are each processed exactly once with no duplicate `reconciliation_decisions`); per row the orchestrator additionally pre-reads DURABLE evidence (the ADDITIVE expiry-aware `active_lease_for_job` read, and `session_id` presence from `get_reconciliation_state` — `JobRow` has NO `session_id`; no row OR `session_id==None` ⇒ session Absent), does the heartbeat-staleness time math (`last_heartbeat_at` vs the config `stale_threshold_seconds`) and the lease-expiry comparison, reduces it to a pre-read `LaneEvidence`, then calls the PURE total deterministic fail-closed `classify_lane_recovery` core (mirrors #72 `classify_reconcile` / #73 `apply_one`). It classifies worker-restart / stale-heartbeat / container-exit / tmux-session-interruption / lost-lane into typed #71 `LaneState`s: AC2 same-worker grace-window (`Running` + `ResumeSameWorker`) is the ONLY same-worker path and is taken ONLY when heartbeat is Fresh AND the lease is `ValidActive` AND container+worktree are present AND (session present OR plan-stage); AC3 expired/ambiguous leases are NEVER silently reused (`Expired` ⇒ `Crashed`+`Requeue` with recoverable evidence else `AttachNeeded`+`AttachManually`); AC4 a COARSE `ContainerOutcome` (`CleanCompletion`/`Failure`/`RunnerFailure`/`AmbiguousCrash`; `ProviderFailure` reserved, never produced at #74) is derived WHERE DURABLE EVIDENCE PERMITS — the fine command-vs-test-vs-token-provider exit-code-reason granularity is DEFERRED to #75 (stage output trust). It RECORDS a sanitized decision via #71's `record_reconciliation_decision` + `upsert_reconciliation_state` carrying the AC5 worktree/container/session/branch ref columns from the JobRow so the recovery decision is durably LINKED to worktree/checkpoint evidence; an #71-impossible `LaneState::try_transition` from a prior reconcile row's lane_state is degraded PER-JOB (`needs_attention++`, durable lane_state LEFT UNCHANGED — `reconciled_at`/`decision`/`recovery_action`/`rationale` are still rewritten, only `lane_state` is held — the pass CONTINUES — lesson 8b), only a genuine INFRA error aborts the whole pass. The single canonical AC3 case where pass 1 recorded `Stuck` and the lease later expires (classifier wants `Crashed`+`Requeue`, but #71's `Stuck` allowed set excludes `Crashed`) is a NARROW legal-nearest-recovery-target remap to `Retryable`+`Requeue` applied BEFORE the try_transition gate (`Stuck->Retryable` is #71-legal; the expired lease is still requeued, never silently reused — AC3 honored), NOT a broad silent remap. AC6: the rationale is operator-safe AT THE SOURCE (only job/issue/state/stage/lane-state/recovery/container-outcome + heartbeat/lease evidence tokens + booleans — NEVER a raw account_id/provider/credential). It produces a typed `WorkerRecoveryReport`; the CLI exits 2 when any lane needs operator attention. It DECIDES + RECORDS durable lane state ONLY — it NEVER starts a worker/container, NEVER reuses an expired lease, NEVER touches FS/git/docker, and NEVER writes/corrects the GitHub **Overmind Workpad** (pending/attach Workpad rendering stays #76 / the #42-family); unknown worktree/session state is fail-closed `AttachNeeded` (no magical recovery). state.rs is ADDITIVE-only here (exactly the one `active_lease_for_job` read); `reconciliation.rs`/`reconcile_guard.rs`/`restart_recovery.rs` are byte-frozen.
_Avoid_: worker reaper, lane restarter, session resumer, stale-job auto-restart, exit-code classifier
```

- [ ] **Step 4: Run the guard test to verify it passes**

Run: `cargo test -p overmind --test docs 2>&1 | tail -5`
Expected: PASS — both docs tests green (`brainstorming_phase_1_references_verify`, `context_defines_master_restart_recovery_after_dispatch_guard`, `context_defines_worker_session_recovery_after_master_restart_recovery`) = 3 passed.

- [ ] **Step 5: fmt (no Rust logic changed beyond the test) + commit**

Run: `cargo fmt --all -- --check`
Expected: no diff.

```bash
git add CONTEXT.md crates/master/tests/docs.rs
git commit -m "Issue 74: CONTEXT.md Worker Session Recovery term (D10) + docs.rs guard

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

Expected test delta after T7: +1 (`-p overmind` → 700; `--workspace` → 731).

---

## Task 8: slice74_e2e.sh + plan==code + full workspace gate

**Files:**
- Create: `scripts/test/slice74_e2e.sh`

- [ ] **Step 1: Create the e2e smoke script**

Create `scripts/test/slice74_e2e.sh` with EXACTLY:

```bash
#!/usr/bin/env bash
# Issue 74 (Phase 2c / Slice 4) — Worker container & session interruption
# recovery smoke. Additive: a new worker_recovery module (pure core +
# async pass) + an ADDITIVE state.rs read (active_lease_for_job) + a
# recover-workers CLI verb + a run_dispatch_once after-#73 call site +
# one CONTEXT term. dispatch_guard/plan_gate/workpad/reconciliation/
# reconcile_guard/restart_recovery/dispatch/daemon are byte-frozen;
# state.rs is ADDITIVE-only (NOT byte-frozen — #74 legitimately adds the
# ONE expiry-aware read #72/#73 lacked for AC3; the SAME lesson-7
# supersession precedent slice73_e2e itself documented for its own
# additive list_non_terminal_jobs read).
#
# AC1: reconciliation classifies worker restart, stale heartbeat,
#   container exit, tmux/session interruption, and lost lane state into
#   typed lane states.
# AC2: same-worker grace-window recovery only when heartbeat/session/
#   container/worktree evidence is consistent and the lease is valid.
# AC3: expired/ambiguous leases are not silently reused (requeue /
#   pending attach / failed per state integrity).
# AC4: container exits distinguish clean stage completion / failure /
#   runner failure / (reserved) provider failure / ambiguous crash WHERE
#   DURABLE EVIDENCE PERMITS (exit-code-reason granularity deferred #75).
# AC5: worktree + checkpoint evidence preserved + linked to the recovery
#   decision (the #71 reconciliation_state AC5 ref columns).
# AC6: workpad updates show sanitized pending/attach guidance with no raw
#   provider/account details (the recorded rationale is operator-safe;
#   Workpad rendering itself is #76).
# AC7: tests simulate stale heartbeat, clean container exit, crashed
#   container, lost session, expired lease, ambiguous dirty worktree.
#
# Deterministic offline harness — completes in seconds. Wall-clock guard
# < 12 min. Opt-in: OVERMIND_E2E=1; self-skips.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice74_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice74_e2e] $*"; }
fail() { echo "[slice74_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice74_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
START_EPOCH="$(date +%s)"

# --- AC1-AC4: the worker_recovery module unit tests (the pure
# classify_lane_recovery 8-branch precedence + ContainerOutcome +
# fail-closed-AttachNeeded-on-unknown + operator-safe rationale; the
# recover_workers orchestrator over a real temp StateStore incl. the
# per-job lesson-8b degrade).
if ! ( cd "$ROOT" && cargo test -p overmind --lib worker_recovery >/dev/null 2>&1 ); then
  fail "worker_recovery pure core + orchestrator unit tests failed (AC1-AC4)"
fi
ok "AC1-AC4 worker_recovery classify core + orchestrator green"

# --- D2: the ADDITIVE active_lease_for_job state.rs read unit tests.
if ! ( cd "$ROOT" && cargo test -p overmind --lib recon_tests::active_lease_for_job >/dev/null 2>&1 ); then
  fail "state::active_lease_for_job additive read tests failed (D2)"
fi
ok "D2 state.rs additive active_lease_for_job read green"

# --- AC7: the integration scenarios (stale heartbeat / clean container
# exit / crashed container / lost session / expired lease / ambiguous
# dirty worktree; AC5 reconciliation_state link; AC6 sanitized rationale;
# no-lease-acquired invariant).
if ! ( cd "$ROOT" && cargo test -p overmind --test worker_recovery_lifecycle >/dev/null 2>&1 ); then
  fail "worker_recovery_lifecycle AC7 scenarios failed (AC5/AC6/AC7)"
fi
ok "AC5/AC6/AC7 worker-recovery integration scenarios green"

# --- AC1/D8 (CLI): the recover-workers verb exit codes (0 clean / 2
# needs-attention OR bad config / 1 infra) — and the #73 recover-restart
# + #72 reconcile-dispatch verbs are UNCHANGED (shared main.rs guard).
if ! ( cd "$ROOT" && cargo test -p overmind --test cli recover_workers >/dev/null 2>&1 ); then
  fail "recover-workers CLI exit-code tests failed (AC1/D8)"
fi
if ! ( cd "$ROOT" && cargo test -p overmind --test cli recover_restart >/dev/null 2>&1 ); then
  fail "#73 recover-restart CLI regressed (shared main.rs)"
fi
if ! ( cd "$ROOT" && cargo test -p overmind --test cli reconcile_dispatch >/dev/null 2>&1 ); then
  fail "#72 reconcile-dispatch CLI regressed (shared main.rs)"
fi
ok "recover-workers 0/2/1 convention green; #73 recover-restart + #72 reconcile-dispatch unchanged"

# --- #74 reconcile-dispatch + recover-restart non-regression at the
# dispatch path: the additive recover_workers call in run_dispatch_once
# is an idempotent fast no-op on the existing dispatch-once fixtures.
if ! ( cd "$ROOT" && cargo test -p overmind --test cli dispatch_once >/dev/null 2>&1 ); then
  fail "dispatch-once CLI regressed (the additive #74 recover_workers wiring must be a no-op here)"
fi
ok "#74 dispatch-once + recover-restart-before-it unchanged (additive no-op)"

# --- D10: the CONTEXT.md Worker Session Recovery glossary term guard.
if ! ( cd "$ROOT" && cargo test -p overmind --test docs >/dev/null 2>&1 ); then
  fail "CONTEXT.md Worker Session Recovery term guard failed (D10)"
fi
ok "D10 CONTEXT.md Worker Session Recovery term anchored after #73 term"

# --- Freeze: the EIGHT named files MUST be byte-unchanged vs origin/main
# (#51 claim-time guard + plan_gate + workpad + #71 reconciliation + #72
# reconcile_guard + #73 restart_recovery + dispatch + daemon). #74 only
# READs/`use`s them.
CHANGED="$(git -C "$ROOT" diff --stat origin/main -- \
  crates/master/src/dispatch_guard.rs \
  crates/master/src/plan_gate.rs \
  crates/master/src/workpad.rs \
  crates/master/src/reconciliation.rs \
  crates/master/src/reconcile_guard.rs \
  crates/master/src/restart_recovery.rs \
  crates/master/src/dispatch.rs \
  crates/master/src/daemon.rs)"
[[ -z "$CHANGED" ]] || fail "freeze breach (a byte-frozen file changed): $CHANGED"
ok "freeze dispatch_guard/plan_gate/workpad/reconciliation/reconcile_guard/restart_recovery/dispatch/daemon byte-unchanged"

# --- state.rs is ADDITIVE-only (NOT byte-frozen): #74 legitimately adds
# the ONE active_lease_for_job read #72/#73 lacked for AC3. NO
# destructive change, NO jobs ALTER, NO migration-tuple renumber, NO
# JobRow struct change (mirrors slice73_e2e's additive-only idiom). This
# is the SAME supersession slice73_e2e documented for its own additive
# state.rs read — slice74 must NOT inherit a state.rs byte-freeze.
STDIFF="$(git -C "$ROOT" diff origin/main -- crates/master/src/state.rs)"
if echo "$STDIFF" | grep -qE 'DROP TABLE|DROP COLUMN|DELETE FROM|ALTER TABLE jobs'; then
  fail "state.rs has a DESTRUCTIVE or jobs-ALTER change (must be additive only)"
fi
if echo "$STDIFF" | grep -qE '^\-.*pub struct JobRow|^\+.*pub struct JobRow'; then
  fail "state.rs changed the JobRow struct (must be additive only)"
fi
if echo "$STDIFF" | grep -qE '^[-+].*MIGRATIONS: &\[\(i64'; then
  fail "state.rs touched the MIGRATIONS tuple set (no renumber allowed)"
fi
ok "freeze state.rs additive-only (no destructive change, no jobs ALTER, no JobRow/migration change)"

# --- Phase-2a/2b/#71/#72/#73 non-regression. NOTE: slice74 does NOT
# transitively chain slice73_e2e, because slice73_e2e's
# `git diff origin/main -- crates/master/src/state.rs` ADDITIVE-only
# assertion is scoped to #73's ONE list_non_terminal_jobs read; #74
# legitimately adds a SECOND additive read (active_lease_for_job, the
# AC3 deliverable). This is the exact supersession slice73_e2e itself
# documented (it does not chain slice72_e2e — it re-runs the intervening
# suites DIRECTLY and chains ONLY the authoritative Phase-2a behavioral
# gate slice51_e2e). We apply that documented pattern at the #74 layer.
# #74's OWN scope boundary is enforced above (the eight files
# byte-unchanged; state.rs additive-only).
#
# (a) #71 reconciliation substrate + the v8 migration & v7->v8 compat.
if ! ( cd "$ROOT" && cargo test -p overmind reconciliation >/dev/null 2>&1 ); then
  fail "#71 reconciliation substrate regressed (AC7)"
fi
if ! ( cd "$ROOT" && \
    cargo test -p overmind --lib state::v3_tests::migration_v8_creates_reconciliation_schema_additively >/dev/null 2>&1 && \
    cargo test -p overmind --lib state::v3_tests::v7_db_with_phase2_rows_upgrades_to_v8_preserving_all_rows >/dev/null 2>&1 ); then
  fail "#71 v8 migration / v7->v8 compat regressed (AC7)"
fi
ok "AC7 #71 reconciliation substrate + v8 migration/compat green"

# (b) #72 reconcile_guard substrate, run directly.
if ! ( cd "$ROOT" && cargo test -p overmind reconcile_guard >/dev/null 2>&1 ); then
  fail "#72 reconcile_guard substrate regressed (AC7)"
fi
ok "AC7 #72 reconcile_guard classify + bounded-gh + persistence green"

# (c) #73 restart_recovery substrate + integration, run directly.
if ! ( cd "$ROOT" && \
    cargo test -p overmind restart_recovery >/dev/null 2>&1 && \
    cargo test -p overmind --test restart_recovery_lifecycle >/dev/null 2>&1 ); then
  fail "#73 restart_recovery substrate/integration regressed (AC7)"
fi
ok "AC7 #73 restart_recovery core + orchestrator + integration green"

# (d) Phase-2b #62/#63/#64 + #72 dispatch integration, run directly.
if ! ( cd "$ROOT" && \
    cargo test -p overmind --test dispatch_lifecycle >/dev/null 2>&1 && \
    cargo test -p overmind --test handoff_lifecycle >/dev/null 2>&1 && \
    cargo test -p overmind --test all_cooldown_lifecycle >/dev/null 2>&1 ); then
  fail "Phase-2b #62/#63/#64 + #72 dispatch integration regressed (AC7)"
fi
ok "AC7 Phase-2b/#72 integration suites green (direct)"

# (e) Phase-2a authoritative gate: slice51_e2e (pure behavioral, no
# freeze) — the exact gate slice73_e2e chains.
if ! ( cd "$ROOT" && OVERMIND_E2E=1 bash scripts/test/slice51_e2e.sh >/dev/null 2>&1 ); then
  fail "slice51_e2e (Phase-2a reviewable-PR + dispatch-guard) regressed (AC7)"
fi
ok "AC7 Phase-2a slice51_e2e still green (reviewable-PR + dispatch-guard preserved)"

ELAPSED=$(( $(date +%s) - START_EPOCH ))
(( ELAPSED < 720 )) || fail "wall clock ${ELAPSED}s exceeded 12 min sanity guard"
log "elapsed ${ELAPSED}s (< 12 min sanity guard)"
echo "[slice74_e2e] ALL OK"
```

- [ ] **Step 2: Make it executable + shellcheck-clean**

Run: `chmod +x scripts/test/slice74_e2e.sh && shellcheck scripts/test/slice74_e2e.sh && echo SHELLCHECK_CLEAN`
Expected: `SHELLCHECK_CLEAN` (no shellcheck findings).

- [ ] **Step 3: Run the e2e smoke**

Run: `OVERMIND_E2E=1 bash scripts/test/slice74_e2e.sh 2>&1 | tail -20`
Expected: ends with `[slice74_e2e] ALL OK`; every `[slice74_e2e] OK:` line present; elapsed < 720s.

- [ ] **Step 4: Full workspace gate (plan==code consistency + baseline)**

Run: `cargo test --workspace 2>&1 | grep -E "test result:" | awk '{p+=$4; f+=$6; i+=$8} END {print "WORKSPACE passed="p" failed="f" ignored="i}'`
Expected: `WORKSPACE passed=731 failed=0 ignored=1` (baseline 694 + T2 16 + T3 2 + T4 7 + T5 7 + T6 4 + T7 1 = 731).

If the only failure is `crates/master/tests/heartbeat_db.rs::run_reaper_ticks_at_configured_interval`, re-run JUST that test: `cargo test -p overmind --test heartbeat_db run_reaper_ticks_at_configured_interval 2>&1 | tail -3` — a second-run PASS is the documented known flake, NOT a regression.

Run: `cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -3`
Expected: exit 0, no warnings.

Run: `cargo fmt --all -- --check`
Expected: no diff, exit 0.

- [ ] **Step 5: Commit**

```bash
git add scripts/test/slice74_e2e.sh
git commit -m "Issue 74: slice74_e2e smoke + freeze checks + Phase-2a/2b/#71/#72/#73 direct non-regression

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

Final post-T8 explicit baseline: **`cargo test --workspace` = 731 passed, 1 ignored, 0 failed** (`-p overmind` alone = 700). slice74_e2e ALL OK. clippy/fmt clean.

---

## Self-Review

### 1. AC → Task coverage table

| AC | Requirement | Implemented by |
|---|---|---|
| AC1 | Reconciliation classifies worker restart / stale heartbeat / container exit / tmux-session interruption / lost lane state into typed lane states | T2 (`classify_lane_recovery` 8-branch precedence → #71 `LaneState`), T4 (orchestrator builds `LaneEvidence` from durable reads), T5/T6/T8 (scenario + CLI + e2e coverage). Heartbeat=stale-threshold reduction, lease via `active_lease_for_job`, container/session/worktree/stage-output presence + job_state all map to typed `LaneState`. |
| AC2 | Same-worker grace-window recovery only when heartbeat/session/container/worktree evidence consistent AND lease valid | T2 branch 2 (the ONLY `Running`+`ResumeSameWorker` path: `heartbeat==Fresh && lease==ValidActive && container && worktree && (session || plan-stage)`); T2 `never_resume_running_on_unknown_session_or_worktree` exhaustive test; T5 `lost_session_execute_stage_is_not_resumed`. |
| AC3 | Expired/ambiguous leases never silently reused → requeue / pending attach / failed per integrity | D2 additive expiry-aware `active_lease_for_job` (T3); T2 branch 4 (`Expired` ⇒ `Crashed`+`Requeue` recoverable else `AttachNeeded`+`AttachManually`); T5 `expired_lease_recoverable_is_crashed_requeue_runner_failure` asserts `recovery_action != ResumeSameWorker` durably. **Canonical two-pass AC3 path (prior `Stuck` from pass 1, lease later expires): #71's `Stuck` allowed set excludes `Crashed`, so the orchestrator applies a NARROW legal-nearest-recovery-target remap to `Retryable`+`Requeue` BEFORE the try_transition gate (`Stuck->Retryable` is #71-legal; the expired lease is still requeued, never reused) — T4 `recover_workers_stuck_then_expired_lease_requeues_via_retryable` asserts `to_lane_state==Retryable`, `recovery==Requeue`, NOT Stuck-pinned AttachManually, NOT needs_attention.** |
| AC4 | Container exits distinguish clean completion / command-test failure / runner failure / token-provider failure / ambiguous crash where evidence permits | T2 `ContainerOutcome` (`CleanCompletion`/`Failure`/`RunnerFailure`/`AmbiguousCrash`; `ProviderFailure` reserved). **Where durable evidence permits; exit-code-reason granularity deferred to #75** (D4 — documented in design section, the `worker_recovery.rs` module/`classify_lane_recovery` doc comments, and the CONTEXT term). Branch 5 carries `&& !e.container_id_present` so a leftover-container / no-heartbeat / no-lease / no-progress lane is NOT mis-classified as a clean lost-lane requeue but falls through to branch 6's `AttachNeeded`+`AmbiguousCrash` (the genuinely-ambiguous, more AC4-correct classification; this is also what makes branch 6 reachable). T2 `b6_container_present_absent_hb_not_valid_lease_no_progress_is_attach`; T5 `clean_container_exit_*` / `crashed_container_no_progress_is_attach_or_crashed` (container=true,worktree=false → B6) / `expired_lease_*_runner_failure`. |
| AC5 | Worktree + checkpoint evidence preserved + linked to recovery decisions | T4 orchestrator writes `upsert_reconciliation_state` carrying `worktree_path`/`container_id`/`session_id`/`branch_name`/`workpad_comment_id` from the JobRow (#71's AC5 ref columns — no new columns); T4 `lost_worker_no_evidence_is_attach_needed_and_recorded` asserts the row; T5 `expired_lease_*` asserts the durable `reconciliation_state` link. |
| AC6 | Workpad updates show sanitized pending/attach guidance without raw provider/account details | D7: rationale operator-safe at the source (T2 `mk` builder uses only job/issue/state/stage/lane-state/recovery/outcome + evidence tokens + booleans). T2 `total_never_panics_*` asserts no `acct-`/`credential`/`claude` leak across the FULL matrix; T5 `ambiguous_dirty_worktree_*` asserts the durably-recorded `reconciliation_decisions` rationale is sanitized. #74/#76 boundary documented (Workpad rendering is #76). |
| AC7 | Tests simulate stale heartbeat / clean container exit / crashed container / lost session / expired lease / ambiguous dirty worktree | T5 `crates/master/tests/worker_recovery_lifecycle.rs` — one test per scenario (7 tests); T8 slice74_e2e runs them + the unit + CLI + non-regression suites. |

No spec gap: every AC maps to ≥1 task. Every locked design decision D1–D10 is implemented: D1 (module + alphabetical lib.rs insertion T1), D2 (additive `active_lease_for_job`+`ActiveLeaseRow` T3), D3 (pure `classify_lane_recovery` over `LaneEvidence` T2), D4 (AC4 boundary documented design+code+CONTEXT, T2/T5), D5 (`session_id` read-only from `get_reconciliation_state` — adapted because `JobRow` has no `session_id`; T4), D6 (reuse `list_non_terminal_jobs`, iterate the enumerated rows DIRECTLY mirroring #73 — no `find_job_by_issue` re-read so two non-terminal rows on one issue are each processed once: T4 `recover_workers_two_nonterminal_rows_same_issue_are_each_processed` — + #71 persistence + per-job lesson-8b degrade with the narrow AC3 Stuck→Retryable legal-nearest remap: T4 `recover_workers_stuck_then_expired_lease_requeues_via_retryable`; T4), D7 (AC6 sanitized + #74/#76 boundary T2/T5/T7), D8 (`recover_workers` signature + `recover-workers` CLI + `run_dispatch_once` after-#73 wiring T6), D9 (slice74_e2e T8), D10 (CONTEXT term + docs.rs guard T7).

### 2. Placeholder scan

Searched the plan for "TBD", "TODO", "implement later", "similar to", "add error handling", "handle edge cases", "...", "fill in", "etc." in code positions: NONE in any code step — every Rust/SQL/bash block is complete and self-contained. The two "NOTE for the executor" callouts (T3 `release_lease` signature confirm; T4 `chrono` dependency confirm) are explicit verification instructions with the exact grep command and the exact fallback, NOT placeholders — the production code shown is complete and only the test's release call / the orchestrator's time helper may need a one-line adaptation if the codebase idiom differs, which is a legitimate "verify the real signature" instruction, not a deferred design.

### 3. Type consistency

- `LaneEvidence` / `HeartbeatEvidence` / `LeaseEvidence` / `LaneRecoveryOutcome` / `ContainerOutcome` / `RecoveredLane` / `WorkerRecoveryReport` — defined once in T1, used identically in T2/T4/T5/T6. Field names (`job_state`, `stage`, `heartbeat`, `lease`, `container_id_present`, `session_id_present`, `worktree_path_present`, `stage_output_present`; report `lanes/total/resumed_same_worker/requeued/wait_retry/attach_needed/terminal/needs_attention`; lane `issue_number/job_id/lane_state/recovery/container_outcome/from_lane_state/to_lane_state/rationale`) are consistent across all tasks.
- `classify_lane_recovery(&LaneEvidence) -> LaneRecoveryOutcome` (T2) and `recover_workers(&StateStore, u64, &str) -> anyhow::Result<WorkerRecoveryReport>` (T4) — signatures consistent with the T6 CLI call `overmind::worker_recovery::recover_workers(&state, stale, &now)` and the `run_dispatch_once` call `recover_workers(&state, worker_stale, &worker_recovery_now)`.
- `ActiveLeaseRow { lease_id, account_id, acquired_at, expires_at, heartbeat_at }` (T3) — used by T4's `active_lease_for_job` consumption (`a.expires_at` compared to `now`). Field set matches the SELECT projection exactly.
- #71 enum usage: `LaneState::{Running,Stuck,Crashed,AttachNeeded,Done,Failed,...}` and `RecoveryAction::{ResumeSameWorker,WaitRetry,Requeue,AttachManually,None}` are exactly the variants quoted from `reconciliation.rs` lines 92–103 / 187–197. `LaneState::try_transition` / `kind == "lane_state_transition"` matches lines 312–322. `ReconciliationDecisionInput`/`ReconciliationStateRow` field sets match state.rs lines 280–324 verbatim (incl. `from_lane_state: Option<LaneState>`, `to_lane_state: LaneState`, `session_id: Option<String>`).
- CLI: `Commands::RecoverWorkers { repo_path: std::path::PathBuf }` + `run_recover_workers(&cli.config, &repo_path)` mirror the `RecoverRestart`/`run_recover_restart` template exactly; exit-code convention (2 config, 1 infra, 2 needs-attention, 0 clean) matches `run_recover_restart` lines 1339–1426.
- `cfg.heartbeat_settings().stale_threshold_seconds` (T6, two call sites) is the real capability helper (config.rs lines 493–495) — consistent, and resolves the `None` → `HeartbeatConfig::default` (stale=30) case D8 requires.
- docs.rs guard term string `**Worker Session Recovery**:` (T7 test) matches the CONTEXT.md heading inserted in T7 exactly; needles (`#74`, `classify_lane_recovery`, `active_lease_for_job`, `LaneState`, `ResumeSameWorker`, `no magical recovery`, `fail-closed`, `#75`, `#76`) all appear verbatim in the inserted term body.

No naming drift detected.

---

## Execution Handoff

**Plan complete and saved to `docs/superpowers/plans/2026-05-19-issue-74-worker-session-interruption-recovery.md`. Two execution options:**

**1. Subagent-Driven (recommended)** — dispatch a fresh subagent per task, review between tasks, fast iteration. REQUIRED SUB-SKILL: superpowers:subagent-driven-development.

**2. Inline Execution** — execute tasks in this session using superpowers:executing-plans, batch execution with checkpoints.

**Which approach?**
