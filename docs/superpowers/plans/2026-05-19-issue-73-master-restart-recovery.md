# Issue #73 — Phase 2c / Slice 3: Master restart recovery

**Status**: Ready for implementation
**Created**: 2026-05-19
**Issue**: #73 (Phase 2c / Slice 3 — Master restart recovery)
**Branch / worktree**: `issue-73-master-restart-recovery` (off `origin/main` `c5dd160`, which already contains merged #71 + #72)
**Plan-time test baseline**: `668 passed, 1 ignored, 0 failed` (verified at HEAD via `cargo test --workspace`; the `rtk` proxy summarises this as `668 passed, 1 ignored (26 suites)`).
**Known flake** (NOT a regression): `crates/master/tests/heartbeat_db.rs::run_reaper_ticks_at_configured_interval` is timing-sensitive — if it alone fails, re-run that single test (`cargo test -p overmind --test heartbeat_db run_reaper_ticks_at_configured_interval`); a second green run means no regression.

---

## Problem / Goal

#72 delivered the DISPATCH-TIME reconciliation gate (`reconcile_guard.rs`): for each ready candidate it reads durable evidence DB-first, runs the pure `classify_reconcile`, records a sanitized #71 decision on conflict, and GATES dispatch. **#72 only DECIDES + GATES at dispatch.**

#73 is the **APPLY** delta: at master startup, BEFORE normal dispatch, run a reconciliation pass over every non-terminal job, reuse #72's `reconcile_before_dispatch` verbatim for the decision, then **apply** the safe durable next `jobs.state` transition — validated through #71's `JobClaimState::try_transition` (reject impossible/terminal/duplicate transitions, fail-closed) and `assert_forward_stage` (never move stage backward; preserve fixed Plan→Execute→Verify). It NEVER creates a PR, NEVER acquires a lease, NEVER starts a worker — it only writes durable job state; re-dispatch stays with the existing #72-guarded normal path. Idempotent: re-running the pass on an already-recovered job is a safe no-op.

This plan implements the LOCKED design decisions D1–D8 exactly. No redesign.

---

## Required investigation — REAL code cited (done before writing)

All file:line references below are verified against the worktree at HEAD.

### `crates/master/src/lib.rs` (31 lines) — module registration ordering
Verbatim lines 20–24:
```
20	pub mod reconcile_guard;
21	pub mod reconciliation;
22	pub mod registry;
23	pub mod stage;
24	pub mod state;
```
ASCII ordering for the new `restart_recovery`: compare against the existing neighbours.
- `reconciliation` (`r e c o …`) vs `restart_recovery` (`r e s t …`): index 2 `c`(0x63) < `s`(0x73) → `reconciliation` < `restart_recovery`.
- `registry` (`r e g i …`) vs `restart_recovery` (`r e s t …`): index 2 `g`(0x67) < `s`(0x73) → `registry` < `restart_recovery`.
- `stage` (`s …`) vs `restart_recovery` (`r …`): index 0 `r`(0x72) < `s`(0x73) → `restart_recovery` < `stage`.

**EXACT INSERTION: a new line `pub mod restart_recovery;` BETWEEN line 22 (`pub mod registry;`) and line 23 (`pub mod stage;`).** After insertion `restart_recovery` is line 23 and `stage` shifts to line 24.

### `crates/master/src/reconcile_guard.rs` (#72 — FROZEN, only `use`/call public API)
- `pub async fn reconcile_before_dispatch(issue_number: u64, state: &crate::state::StateStore, workpad: &dyn crate::workpad::WorkpadStore, gh: &dyn BoundedPrLookup, now: &str) -> anyhow::Result<ReconcileOutcome>` — reconcile_guard.rs:379-385.
- `pub struct ReconcileOutcome { pub decision: ReconciliationDecision, pub recovery: RecoveryAction, pub claim_state: JobClaimState, pub lane_state: LaneState, pub rationale: String }` — reconcile_guard.rs:63-70 (derives `Debug, Clone, PartialEq, Eq`).
- `pub trait BoundedPrLookup: Send + Sync { async fn open_pr_for_branch(&self, branch: &str) -> anyhow::Result<Option<String>> }` — reconcile_guard.rs:287-293.
- `pub struct GhBoundedPrLookup { pub repo: String }` — reconcile_guard.rs:302-304.
- `#[cfg(test)] pub struct FakeBoundedPrLookup { pub number: Option<String> }` — reconcile_guard.rs:360-362 (crate-internal `#[cfg(test)]`, NOT visible to the external integration-test crate — integration tests define a test-local impl, see below).
- The orchestrator already records (on non-Proceed/non-Resume) via `record_reconciliation_decision` + `upsert_reconciliation_state` and rejects an impossible prior→new transition with `try_transition` — reconcile_guard.rs:497-575. **#73 does NOT duplicate evidence-reading, classification, or decision-recording — it calls this fn and then applies the durable transition.**

### `crates/master/src/reconciliation.rs` (#71 — FROZEN, only `use` types/call fns)
- `pub enum ReconciliationDecision { Proceed, Resume, Requeue, PendingAttach, Blocked, Failed, Done }` — reconciliation.rs:143-151 (`Copy`; `.as_str()` snake_case at :155-165).
- `pub enum RecoveryAction { None, WaitRetry, ResumeSameWorker, Requeue, AttachManually, Cancel, MarkFailed }` — reconciliation.rs:189-197 (`Copy`; `.as_str()` at :201-211).
- `pub enum JobClaimState { Active, Pending, Blocked, PrOpened, Done, Failed, Stale, Ambiguous, RecoveryNeeded }` — reconciliation.rs:24-34 (`.as_str()` :38-50; `from_str` :53-69).
- `pub enum LaneState { … }` — reconciliation.rs:94-103.
- `pub fn classify_job(jobs_state: &str, has_pr: bool) -> JobClaimState` — reconciliation.rs:76-87 (total; unknown → `Ambiguous`).
- `pub fn try_transition(self, next: JobClaimState) -> Result<JobClaimState, InvalidTransition>` — reconciliation.rs:279-289. `Done`/`Failed` are terminal: `can_transition_to` returns `false` for ALL targets incl. self (reconciliation.rs:271-272). `InvalidTransition { from: String, to: String, kind: &'static str }` — reconciliation.rs:233-238; `kind == "job_claim_state_transition"`.
- `pub fn assert_forward_stage(from: &str, to: &str) -> Result<(), InvalidTransition>` — reconciliation.rs:347-359. Same stage OK; forward OK; backward → `kind="stage_backward"`; unknown token → `kind="unknown_stage"`.
- `pub fn stage_rank(stage: &str) -> Option<u8>` — reconciliation.rs:328-339 (`plan`=0,`execute`=1,`verify`=2; case-insensitive; else `None`).

### `crates/master/src/state.rs` (4498 lines — ADDITIVE-ONLY: exactly the one D2 read method)
- `pub struct JobRow { job_id, attempt_id, issue_number: i64, state, workflow_ref, workflow_hash, account, lane, stage, workpad_comment_id, created_at, updated_at, worktree_path: Option<String>, container_id: Option<String>, stage_output_path: Option<String>, branch_name: Option<String>, pr_number: Option<String>, pr_url: Option<String>, last_heartbeat_at: Option<String> }` — state.rs:104-125 (derives `Debug, Clone, PartialEq, Eq`). 19 fields.
- `pub async fn find_job_by_issue(&self, issue_number: i64) -> Result<Option<JobRow>>` — state.rs:613-660. The EXACT 19-column SELECT list + row→`JobRow` closure (state.rs:619-650) is reused VERBATIM by the new method (no second mapping).
- `pub async fn set_job_state(&self, job_id: &str, state: &str, stage: &str, updated_at: &str) -> Result<()>` — state.rs:663-691 (`UPDATE jobs SET state=?2, stage=?3, updated_at=?4 WHERE job_id=?1`; `ensure!(n==1, …)`).
- `pub async fn claim_job(&self, row: &JobRow) -> Result<()>` — state.rs:566-608 (test fixture seeding; UNCHANGED).
- `pub async fn job_has_active_lease(&self, job_id: &str) -> Result<bool>` — state.rs:1555-1572.
- `pub async fn active_cooldown_for(&self, account_id: &str, now: &str) -> Result<Option<crate::token_classifier::ActiveCooldown>>` — state.rs:1801-1844 (used for D5; `JobRow.account` is the account id).
- `pub async fn list_active_cooldowns(&self, now: &str) -> Result<Vec<…>>` — state.rs:1857-1900 (alternative; D5 uses `active_cooldown_for` since the pass already has the per-job `JobRow.account`).
- The async `StateStore` tests live in `#[cfg(test)] mod recon_tests` (state.rs:4187) and the migration tests in `#[cfg(test)] mod v3_tests` (state.rs:3197). The tmp-store idiom (used everywhere): `let dir = tempfile::tempdir().unwrap(); let url = format!("sqlite://{}", dir.path().join("state.db").display()); let store = StateStore::open(&url).await.unwrap();` (state.rs:4220-4222). The v8 migration test is `state::v3_tests::migration_v8_creates_reconciliation_schema_additively` (state.rs:3587) and the v7→v8 compat test is `state::v3_tests::v7_db_with_phase2_rows_upgrades_to_v8_preserving_all_rows`.
- **Insertion point for the new D2 method: immediately AFTER `find_job_by_issue` ends (state.rs line 660, the `}` closing the fn) and BEFORE the `set_job_state` doc-comment (state.rs line 662).** Both are pure-read/`jobs`-table methods on the same `impl StateStore` block — the new method is a sibling read placed right after the existing read it reuses.
- `git diff origin/main -- crates/master/src/state.rs` is currently EMPTY (state.rs is byte-identical to origin/main — #71/#72 only READ it). D2 makes it ADDITIVE-only.

### `crates/master/src/main.rs` (2057 lines)
- `enum Commands` (main.rs:30-286). `DispatchOnce { #[arg(long, value_name="PATH", default_value=".")] repo_path: PathBuf }` — main.rs:237-241. `ReconcileDispatch { #[arg(long)] issue: u64, #[arg(long, value_name="PATH", default_value=".")] repo_path: PathBuf }` — main.rs:253-261 (the new verb mirrors this shape).
- `match cli.command` dispatch arms — main.rs:301-369. `Some(Commands::DispatchOnce { repo_path }) => run_dispatch_once(&cli.config, &repo_path)` is main.rs:364; `Some(Commands::ReconcileDispatch { issue, repo_path }) => run_reconcile_dispatch(&cli.config, issue, &repo_path)` is main.rs:365-367.
- `fn run_dispatch_once(config_path, repo_path) -> ExitCode` — main.rs:1148-1206 (config-load→exit 2; tokio build→exit 1; state open→exit 1; slug resolve→exit 1; then `dispatch_once_reconciled`). **The D6 "before normal dispatch" wiring goes at the top of the `rt.block_on` body, AFTER `state`/`repo`/`workpad`/`gh` are constructed and BEFORE `dispatch_once_reconciled` is invoked.**
- `fn run_reconcile_dispatch(config_path, issue, repo_path) -> ExitCode` — main.rs:1208-1289 (the EXACT template for the new `run_recover_restart`: same config-load/runtime/state/slug scaffolding; exit 0 on Proceed|Resume, exit 2 on gating, exit 1 on infra).

### `crates/master/src/dispatch.rs` (1695 lines)
- `pub async fn dispatch_once_reconciled(cfg, state, source: &dyn ReadyCandidateSource, workpad: &dyn WorkpadStore, gh: &dyn BoundedPrLookup, now: &str) -> anyhow::Result<(DispatchPlan, DispatchSummary)>` — dispatch.rs:848-855. **Kept byte-unchanged; D6 wires the pass in `run_dispatch_once` BEFORE this call.**

### `crates/master/src/daemon.rs` (205 lines)
- `pub fn run(cfg: MasterConfig) -> DaemonOutcome` — daemon.rs:63-190. The daemon idles until SIGTERM and has **NO dispatch loop** (dispatch is driven by the `dispatch-once`/`reconcile-dispatch` CLI verbs). **Therefore D6's call site is the top of `run_dispatch_once` (the actual "before normal dispatch" boundary), NOT daemon.rs.** daemon.rs stays byte-unchanged.

### `scripts/test/slice72_e2e.sh` (126 lines) — the smoke idiom + non-regression block
Header (lines 1-30): `#!/usr/bin/env bash`, AC comment block, `set -Eeuo pipefail`, `OVERMIND_E2E` self-skip, `log/fail/ok` helpers, `ROOT="$(git rev-parse --show-toplevel)"`, `START_EPOCH="$(date +%s)"`. Footer (lines 122-125): `ELAPSED`, `(( ELAPSED < 720 ))` guard, `echo "[slice72_e2e] ALL OK"`. The "does NOT transitively chain" block is lines 78-120 (run `cargo test -p overmind reconciliation` + the named v8/compat lib tests + `dispatch_lifecycle`/`handoff_lifecycle`/`all_cooldown_lifecycle` DIRECTLY, then chain ONLY `OVERMIND_E2E=1 bash scripts/test/slice51_e2e.sh`). The freeze block is lines 65-76. slice71_e2e.sh:72-76 is the `state.rs` ADDITIVE-only assertion idiom (`git diff origin/main -- crates/master/src/state.rs | grep -qE 'DROP TABLE|DROP COLUMN|DELETE FROM|ALTER TABLE jobs'`).

### `crates/master/tests/dispatch_lifecycle.rs` + `crates/master/tests/cli.rs` — fixture idiom
- `tmp_url()` (dispatch_lifecycle.rs:33-38), `mk_cfg(max_lanes)` (dispatch_lifecycle.rs:42-66), `acct(id)` (dispatch_lifecycle.rs:68-79), `job_row(issue,job,state,stage,pr)` (dispatch_lifecycle.rs:81-103), `const NOW = "2026-05-18T00:00:00.000Z"` (dispatch_lifecycle.rs:105), `count(db,sql)` raw rusqlite (dispatch_lifecycle.rs:109-112). The external-crate-local `FakeWp` (dispatch_lifecycle.rs:508-546) and `FakeBoundedPrLookup` (dispatch_lifecycle.rs:548-556) — because the crate's `#[cfg(test)]` fakes are not visible to integration test crates.
- `cli.rs`: `fn bin() -> PathBuf { PathBuf::from(env!("CARGO_BIN_EXE_overmind")) }` (cli.rs:31-33); `fn install_fake_gh(dir)` (cli.rs:1728-1755) returns `(bin_dir, repo_dir)` and shims `gh repo view`→slug, `gh pr list`→`[]`; the reconcile-dispatch CLI exit-code tests are cli.rs:1757-1901 (the EXACT template for the recover-restart CLI tests).

### `CONTEXT.md` — glossary anchor
The `**Reconciliation-First Dispatch Guard**:` term is CONTEXT.md:179-181 (term line 179, body line 180, `_Avoid_:` line 181). The next term `**Workpad Liveness Exposure**:` starts at line 183 (line 182 is blank). **D8: the new `**Master Restart Recovery**:` term + body + `_Avoid_:` + a trailing blank line are inserted immediately AFTER line 181 (`_Avoid_: duplicate-dispatch guard, …`) and BEFORE the existing blank line 182, so it sits between the #72 term and `**Workpad Liveness Exposure**`.**

---

## File Structure

```
crates/master/src/lib.rs                  (EDIT — 1 line: register pub mod restart_recovery; between lines 22 and 23)
crates/master/src/restart_recovery.rs     (NEW — pure recovery-mapping core + #[cfg(test)] unit tests
                                             + the async recover_on_restart orchestrator + #[cfg(test)] orchestrator tests)
crates/master/src/state.rs                (EDIT — ADDITIVE: exactly one new pub async fn list_non_terminal_jobs
                                             after find_job_by_issue (line 660) + its #[cfg(test)] test in recon_tests)
crates/master/src/main.rs                 (EDIT — additive: a RecoverRestart clap variant + match arm
                                             + fn run_recover_restart + a D6 call site at the top of run_dispatch_once)
crates/master/tests/restart_recovery_lifecycle.rs   (NEW — the 3 AC7 shutdown-scenario integration tests)
crates/master/tests/cli.rs                (EDIT — additive: recover-restart exit-code tests)
CONTEXT.md                                (EDIT — additive: one glossary term after line 181)
scripts/test/slice73_e2e.sh              (NEW — AC7 smoke, mirrors slice72_e2e.sh)
```

FROZEN byte-unchanged (open to confirm, never edit): `crates/master/src/dispatch_guard.rs`, `crates/master/src/plan_gate.rs`, `crates/master/src/workpad.rs`, `crates/master/src/reconciliation.rs`, `crates/master/src/reconcile_guard.rs`, `crates/master/src/dispatch.rs`, `crates/master/src/daemon.rs`.

---

## Type contract (pinned once; every task references this)

```rust
// In crates/master/src/restart_recovery.rs

use crate::reconciliation::{JobClaimState, ReconciliationDecision, RecoveryAction};

/// The durable next `jobs.state` string a recovered job is moved to (D4).
/// Closed set; values are the EXACT existing `jobs.state` strings the
/// codebase already uses (`classify_job`/`reconcile_guard` map them).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryAction73 {
    /// Nothing to recover — leave the durable row exactly as-is (Proceed,
    /// or a Resume/Requeue blocked by an active lease/cooldown — D5).
    LeaveAsIs,
    /// Move the job to `pending` so the existing #72-guarded normal
    /// dispatch can pick it up (resumable). The pass acquires NO lease.
    ToPending,
    /// Move the job to `pr_opened` (open-PR evidence; NEVER create a PR).
    ToPrOpened,
    /// Move the job to `failed`. NB: UNREACHABLE via `recover_on_restart`
    /// — failed jobs are excluded by `list_non_terminal_jobs`
    /// (`WHERE state NOT IN ('done','failed')`); this variant exists only
    /// for `map_recovery` unit completeness (the #72 `Failed` decision
    /// input is never produced by the orchestrator's job set).
    ToFailed,
}

impl RecoveryAction73 {
    /// The target `jobs.state` string, or `None` for `LeaveAsIs`.
    pub fn target_state(self) -> Option<&'static str> {
        match self {
            RecoveryAction73::LeaveAsIs => None,
            RecoveryAction73::ToPending => Some("pending"),
            RecoveryAction73::ToPrOpened => Some("pr_opened"),
            RecoveryAction73::ToFailed => Some("failed"),
        }
    }
}

/// One per-job line in the restart-recovery report (D6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveredJob {
    pub issue_number: i64,
    pub job_id: String,
    pub decision: ReconciliationDecision,
    pub recovery: RecoveryAction73,
    pub from_state: String,
    pub to_state: String,
    pub rationale: String,
}

/// The typed restart-recovery report (D6) with aggregate counts.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RestartRecoveryReport {
    pub jobs: Vec<RecoveredJob>,
    pub total: usize,
    pub left_as_is: usize,
    pub moved_to_pending: usize,
    pub moved_to_pr_opened: usize,
    pub moved_to_failed: usize,
    /// Jobs whose recovery transition was a benign #71 no-op (already in
    /// a terminal claim state). A SUBSET of `left_as_is` (an
    /// already-recovered job is also bumped into `left_as_is` — they do
    /// not sum disjointly with the other counters).
    pub already_recovered: usize,
    /// Jobs that need operator attention — the CLI exit-2 trigger (D6):
    /// (a) a #72 decision of `pending_attach`/`failed`/`blocked` (those
    /// map to `LeaveAsIs`; the durable `jobs.state` is left UNCHANGED and
    /// #72 has already recorded the conflict's `reconciliation_state` +
    /// `reconciliation_decisions` row), OR (b) a job whose recovery
    /// transition was #71-impossible from a non-terminal source (degraded
    /// PER-JOB — `jobs.state` left unchanged, the pass continues, the
    /// rationale carries the operator guidance — so one crash-shaped job
    /// never starves recovery of the rest). This counter PLUS the per-job
    /// report rationale is the AC4 #73 durable operator signal — #73
    /// NEVER applies an #71-illegal transition.
    pub needs_attention: usize,
}
```

`issue_number: i64` (matches `JobRow.issue_number`); `job_id: String`; `from_state`/`to_state`/`rationale: String`. `RecoveryAction73` is named with the `73` suffix to avoid colliding with #71's `crate::reconciliation::RecoveryAction` (a distinct vocabulary — the report carries the #71 `decision` AND the applied #73 `recovery`). Every task's code uses exactly these signatures.

---

## TDD tasks

Each task: write the failing test → run it (see it fail with the expected message) → minimal implementation → run it (see it pass) → fmt/clippy → commit. Commit messages are prefixed `Issue 73:`.

---

### T1 — Module skeleton + lib.rs registration + report/mapping types + freeze confirmation

**Goal**: create `restart_recovery.rs` with the D6 type contract above + `RecoveryAction73`, register it in `lib.rs` at the exact alphabetical line, and confirm the frozen files are byte-unchanged. No logic yet.

**Step 1.1 — Confirm freeze baseline (no edit).**
```bash
cd /home/cisco/overmind/.claude/worktrees/issue-73-master-restart-recovery
git diff --stat origin/main -- \
  crates/master/src/dispatch_guard.rs \
  crates/master/src/plan_gate.rs \
  crates/master/src/workpad.rs \
  crates/master/src/reconciliation.rs \
  crates/master/src/reconcile_guard.rs \
  crates/master/src/dispatch.rs \
  crates/master/src/daemon.rs \
  crates/master/src/state.rs
```
Expected output: empty (no lines). If non-empty, STOP — the worktree base is wrong.

**Step 1.2 — Write the failing test FIRST.** Create `crates/master/src/restart_recovery.rs` with ONLY the test module referencing not-yet-existing types:

```rust
//! Issue #73 (Phase 2c / Slice 3): **Master Restart Recovery**.
//!
//! The APPLY delta over #72. #72 (`reconcile_guard.rs`) only DECIDES +
//! GATES at dispatch. #73 runs a reconciliation pass over every
//! non-terminal job at master startup BEFORE normal dispatch, reuses
//! #72's `reconcile_before_dispatch` VERBATIM for the decision (no
//! duplicate evidence-read / classify / decision-record), then APPLIES
//! the safe durable next `jobs.state` — validated through #71's
//! `JobClaimState::try_transition` (reject impossible/terminal/duplicate
//! transitions, fail-closed) and `assert_forward_stage` (never move the
//! stage backward; preserve fixed Plan -> Execute -> Verify). It NEVER
//! creates a PR, NEVER acquires a lease, NEVER starts a worker. The pass
//! is idempotent: a benign #71 transition rejection on an already-
//! recovered job is swallowed as "already recovered"; a real impossible
//! transition surfaces loudly.
//!
//! Split (mirrors #72's `reconcile_guard.rs`): a PURE total deterministic
//! decision/aggregation core (`map_recovery` / `apply_one`, unit-tested
//! with no I/O) + a thin async orchestrator (`recover_on_restart`).

use crate::reconciliation::{JobClaimState, ReconciliationDecision, RecoveryAction};

#[cfg(test)]
mod restart_recovery_tests {
    use super::*;

    #[test]
    fn types_derive_and_target_state_maps_closed_set() {
        let r = RecoveredJob {
            issue_number: 73,
            job_id: "job-73".into(),
            decision: ReconciliationDecision::Resume,
            recovery: RecoveryAction73::ToPending,
            from_state: "claimed".into(),
            to_state: "pending".into(),
            rationale: "resume".into(),
        };
        assert_eq!(r.clone(), r);
        assert!(format!("{r:?}").contains("RecoveredJob"));

        assert_eq!(RecoveryAction73::LeaveAsIs.target_state(), None);
        assert_eq!(RecoveryAction73::ToPending.target_state(), Some("pending"));
        assert_eq!(
            RecoveryAction73::ToPrOpened.target_state(),
            Some("pr_opened")
        );
        assert_eq!(RecoveryAction73::ToFailed.target_state(), Some("failed"));
        // NB: no ToBlocked variant — PendingAttach/Blocked map to
        // LeaveAsIs (jobs.state UNCHANGED; #71-illegal *->Blocked never
        // written; AC4 carried by #72's recorded row + needs_attention).

        let rep = RestartRecoveryReport::default();
        assert_eq!(rep.total, 0);
        assert_eq!(rep.jobs.len(), 0);
        assert_eq!(rep.needs_attention, 0);
        assert_eq!(rep.clone(), rep);
    }
}
```

**Step 1.3 — Register in `lib.rs`.** Edit `crates/master/src/lib.rs`: insert a new line `pub mod restart_recovery;` BETWEEN line 22 (`pub mod registry;`) and line 23 (`pub mod stage;`). Resulting lines 20-25:
```
pub mod reconcile_guard;
pub mod reconciliation;
pub mod registry;
pub mod restart_recovery;
pub mod stage;
pub mod state;
```

**Step 1.4 — Run the failing test (compile error expected).**
```bash
cargo test -p overmind --lib restart_recovery 2>&1 | tail -20
```
Expected: a `rustc` compile error like `cannot find type \`RecoveredJob\` in this scope` / `cannot find type \`RecoveryAction73\``. This is the RED state.

**Step 1.5 — Minimal implementation.** Add the type contract block (exactly as pinned in "Type contract" above: `use` line, `RecoveryAction73` + `impl`, `RecoveredJob`, `RestartRecoveryReport`) ABOVE the `#[cfg(test)]` module. Remove the unused `JobClaimState, ReconciliationDecision, RecoveryAction` from the top-level `use` if they are not yet referenced by non-test code (they will be in T2; for T1 use `#[allow(unused_imports)]` is NOT allowed — instead, in T1 only import what the types need: `use crate::reconciliation::ReconciliationDecision;` is the only one referenced by `RecoveredJob`). So the T1 top-of-file `use` is exactly:
```rust
use crate::reconciliation::ReconciliationDecision;
```
(T2 widens it to add `JobClaimState` and `RecoveryAction`.)

**Step 1.6 — Run green + lint.**
```bash
cargo test -p overmind --lib restart_recovery 2>&1 | tail -5
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -3
```
Expected: `test result: ok. 1 passed; 0 failed` for the restart_recovery filter; `cargo fmt --check` prints nothing (exit 0); clippy ends with `Finished` and no warnings.

**Step 1.7 — Full lib non-regression spot check.**
```bash
cargo test -p overmind --lib 2>&1 | tail -3
```
Expected: lib unit tests still pass; net new = +1 lib test (`types_derive_and_target_state_maps_closed_set`).

**Commit**: `Issue 73: restart_recovery module skeleton + lib.rs reg + report/mapping types`

Expected suite delta after T1: **+1** (669 passed, 1 ignored, 0 failed).

---

### T2 — Pure recovery-mapping core (decision → target state) + #71 transition/stage guards + exhaustive unit tests

**Goal**: the PURE total deterministic core. `map_recovery` maps a #72 `ReconcileOutcome`-derived `(decision, recovery, has_durable_pr, lease_or_cooldown_blocks)` to a `RecoveryAction73` (D4 + D5). `apply_one` validates the target through #71 `try_transition` + `assert_forward_stage` and classifies the result as Applied / AlreadyRecovered / ImpossibleTransition. No I/O.

D4 mapping (decision → RecoveryAction73), with D5 overlaid:
- `Proceed` → `LeaveAsIs` (clean, nothing to recover).
- `Resume` → `ToPending` (resumable; the existing #72-guarded dispatch picks it up) — UNLESS D5 says wait (active lease OR active cooldown on `JobRow.account`) → `LeaveAsIs` (do NOT flip to an immediately-redispatchable state that would double-run).
- `Requeue` → `ToPending` — same D5 wait override → `LeaveAsIs`.
- `Done` → `ToPrOpened` (open-PR evidence; the pass calls NO PR-creation path).
- `PendingAttach` → `LeaveAsIs` — #73 must NOT mutate `jobs.state` here. `Pending→Blocked`/`Ambiguous→Blocked` are #71-ILLEGAL non-terminal transitions (`crates/master/src/reconciliation.rs`); writing `blocked` would make `apply_one` return `ImpossibleTransition` — which `recover_on_restart` degrades PER-JOB (operator-attention item, `jobs.state` UNCHANGED, `needs_attention++`, the pass CONTINUES; it never starves recovery of the other jobs). Mapping to `LeaveAsIs` here keeps that clean: the AC4 operator-attention signal is ALREADY durably persisted by #72's `reconcile_before_dispatch` (it records `reconciliation_state` + `reconciliation_decisions` on every non-`Proceed`/`Resume` outcome) PLUS the #73 report's `needs_attention` counter + per-job operator-guidance rationale. The durable `jobs.state` is left exactly as #72 found it.
- `Blocked` → `LeaveAsIs` — same rationale; #72 already recorded the conflict; `needs_attention++`; `jobs.state` UNCHANGED.
- `Failed` → `ToFailed` (UNREACHABLE via the orchestrator — failed jobs are excluded by `list_non_terminal_jobs WHERE state NOT IN ('done','failed')`; kept only for `map_recovery` unit completeness).

`apply_one(from_state, from_stage, target: RecoveryAction73) -> ApplyDecision`:
- `LeaveAsIs` → `ApplyDecision::LeaveAsIs`.
- else compute `from_claim = classify_job(from_state, from_has_pr)` (`classify_job` already maps `from_state == "pr_opened"` → `PrOpened` regardless of `has_pr`, so `from_has_pr` alone is exact — no redundant `|| from_state == "pr_opened"` disjunct). `has_durable_pr` is folded into `map_recovery` already; `apply_one` re-derives `from_claim` from `from_state` plus a `from_has_pr: bool` arg passed through. To keep `apply_one` total and pure, its signature is `apply_one(from_state: &str, from_has_pr: bool, from_stage: &str, target: RecoveryAction73) -> ApplyDecision`.
  - `to_claim` = #71 claim-state for the target string: `classify_job(target_state, target == ToPrOpened)`.
  - Validate claim transition: `from_claim.try_transition(to_claim)`. On `Err(InvalidTransition)` whose `from == to` OR whose source is terminal (`Done`/`Failed`) OR a self/no-op → `ApplyDecision::AlreadyRecovered` (benign — idempotent re-run). On any OTHER `Err` → `ApplyDecision::ImpossibleTransition { from, to, kind }` (loud). NB: #71 terminal states reject EVERYTHING incl. self, so we cannot distinguish "terminal no-op" from "terminal→other" via the Err alone — so the rule is: if `from_claim` is terminal (`Done`/`Failed`) treat ANY rejection as `AlreadyRecovered` (the job already reached a terminal claim state — re-running recovery is a safe no-op); if `from_claim` is NON-terminal and the transition is rejected, it is a real `ImpossibleTransition` (loud, fail-closed).
  - Then validate stage: `assert_forward_stage(from_stage, from_stage)` — the pass NEVER moves the stage (it only changes `state`, preserving `stage`), so this is always same-stage; but if `from_stage` is an unknown token (`stage_rank` → None) that is a real `ImpossibleTransition { kind: "unknown_stage" }` (fail-closed: never write a durable transition for a job whose stage we cannot place on Plan→Execute→Verify).
  - else → `ApplyDecision::Applied`.

```rust
/// The result of validating one durable recovery transition (PURE).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyDecision {
    /// Nothing to write (Proceed / D5-wait).
    LeaveAsIs,
    /// A valid forward/same transition — write `set_job_state`.
    Applied,
    /// A benign #71 rejection on an already-terminal/no-op job — the
    /// pass swallows it as "already recovered" (idempotent re-run).
    AlreadyRecovered,
    /// A real impossible #71 transition — surface loudly, write NOTHING.
    ImpossibleTransition {
        from: String,
        to: String,
        kind: &'static str,
    },
}
```

**Step 2.1 — Failing tests (append to `restart_recovery_tests`):**

```rust
#[test]
fn map_recovery_d4_decision_to_target() {
    // No lease/cooldown wait.
    assert_eq!(
        map_recovery(ReconciliationDecision::Proceed, false),
        RecoveryAction73::LeaveAsIs
    );
    assert_eq!(
        map_recovery(ReconciliationDecision::Resume, false),
        RecoveryAction73::ToPending
    );
    assert_eq!(
        map_recovery(ReconciliationDecision::Requeue, false),
        RecoveryAction73::ToPending
    );
    assert_eq!(
        map_recovery(ReconciliationDecision::Done, false),
        RecoveryAction73::ToPrOpened
    );
    // PendingAttach/Blocked ⇒ LeaveAsIs: #73 must NOT write jobs.state
    // (#71's Pending->Blocked / Ambiguous->Blocked are ILLEGAL
    // non-terminal transitions). AC4 is carried by #72's already-recorded
    // reconciliation row + the report needs_attention + rationale.
    assert_eq!(
        map_recovery(ReconciliationDecision::PendingAttach, false),
        RecoveryAction73::LeaveAsIs
    );
    assert_eq!(
        map_recovery(ReconciliationDecision::Blocked, false),
        RecoveryAction73::LeaveAsIs
    );
    // Failed ⇒ ToFailed pinned for unit completeness only — UNREACHABLE
    // via recover_on_restart (failed jobs excluded by
    // list_non_terminal_jobs).
    assert_eq!(
        map_recovery(ReconciliationDecision::Failed, false),
        RecoveryAction73::ToFailed
    );
}

#[test]
fn map_recovery_d5_lease_or_cooldown_wait_keeps_resume_requeue_as_is() {
    // D5: an active lease OR active cooldown on the job's account ⇒ a
    // Resume/Requeue must NOT flip to an immediately-redispatchable
    // state (would double-run) ⇒ LeaveAsIs.
    assert_eq!(
        map_recovery(ReconciliationDecision::Resume, true),
        RecoveryAction73::LeaveAsIs
    );
    assert_eq!(
        map_recovery(ReconciliationDecision::Requeue, true),
        RecoveryAction73::LeaveAsIs
    );
    // D5 wait must NOT soften a conflict outcome — the decision→target
    // mapping is independent of the lease/cooldown hint for non
    // Resume/Requeue decisions. Failed still ⇒ ToFailed; Done still ⇒
    // ToPrOpened; PendingAttach/Blocked still ⇒ LeaveAsIs (jobs.state
    // UNCHANGED — #73 never writes the #71-illegal *->blocked).
    assert_eq!(
        map_recovery(ReconciliationDecision::Failed, true),
        RecoveryAction73::ToFailed
    );
    assert_eq!(
        map_recovery(ReconciliationDecision::Blocked, true),
        RecoveryAction73::LeaveAsIs
    );
    assert_eq!(
        map_recovery(ReconciliationDecision::PendingAttach, true),
        RecoveryAction73::LeaveAsIs
    );
    assert_eq!(
        map_recovery(ReconciliationDecision::Done, true),
        RecoveryAction73::ToPrOpened
    );
    assert_eq!(
        map_recovery(ReconciliationDecision::Proceed, true),
        RecoveryAction73::LeaveAsIs
    );
}

#[test]
fn apply_one_leave_as_is_writes_nothing() {
    assert_eq!(
        apply_one("claimed", false, "plan", RecoveryAction73::LeaveAsIs),
        ApplyDecision::LeaveAsIs
    );
}

#[test]
fn apply_one_valid_forward_transitions_are_applied() {
    // active (claimed) ⇒ pending: JobClaimState Active->Pending is allowed.
    assert_eq!(
        apply_one("claimed", false, "plan", RecoveryAction73::ToPending),
        ApplyDecision::Applied
    );
    // active ⇒ pr_opened: Active->PrOpened allowed.
    assert_eq!(
        apply_one("executing", false, "execute", RecoveryAction73::ToPrOpened),
        ApplyDecision::Applied
    );
    // active ⇒ failed: Active->Failed allowed. (ToFailed is unreachable
    // via the orchestrator — failed jobs are excluded by
    // list_non_terminal_jobs — but apply_one is a pure total fn and this
    // pins its #71-correct behaviour for unit completeness.)
    assert_eq!(
        apply_one("verifying", false, "verify", RecoveryAction73::ToFailed),
        ApplyDecision::Applied
    );
    // NB: there is NO ToBlocked variant — `PendingAttach`/`Blocked`
    // decisions map to `LeaveAsIs` (jobs.state UNCHANGED), so a
    // `*->blocked` transition is NEVER attempted by #73 (it would be
    // #71-illegal for the Pending/Ambiguous sources the pass sees).
}

#[test]
fn apply_one_terminal_source_is_already_recovered_idempotent() {
    // A job whose durable state is already terminal-class for #71
    // (failed) — re-running recovery (e.g. ToFailed again) is a benign
    // no-op: JobClaimState::Failed is terminal and rejects everything,
    // and a terminal source ⇒ AlreadyRecovered (idempotent re-run).
    assert_eq!(
        apply_one("failed", false, "verify", RecoveryAction73::ToFailed),
        ApplyDecision::AlreadyRecovered
    );
    // pr_opened source re-applying ToPrOpened: classify_job("pr_opened")
    // ⇒ PrOpened; PrOpened->PrOpened IS allowed ⇒ Applied (a harmless
    // idempotent re-write of the same state, not a rejection). Pinned
    // so the precedence is explicit.
    assert_eq!(
        apply_one("pr_opened", false, "verify", RecoveryAction73::ToPrOpened),
        ApplyDecision::Applied
    );
}

#[test]
fn apply_one_real_impossible_non_terminal_transition_is_loud() {
    // The canonical impossible-transition case: pr_opened (NON-terminal
    // claim PrOpened) ⇒ ToPending. #71 PrOpened->Pending is NOT allowed
    // and PrOpened is NOT terminal ⇒ a real impossible transition,
    // surfaced loudly (fail-closed: never silently re-dispatch a
    // PR-opened job). (There is no `pending ⇒ ToBlocked` case: #73 never
    // produces a `*->blocked` transition — `PendingAttach`/`Blocked`
    // decisions map to `LeaveAsIs`, leaving jobs.state UNCHANGED, so the
    // #71-illegal Pending->Blocked transition is never attempted.)
    match apply_one("pr_opened", false, "verify", RecoveryAction73::ToPending) {
        ApplyDecision::ImpossibleTransition { from, to, kind } => {
            assert_eq!(from, "pr_opened");
            assert_eq!(to, "pending");
            assert_eq!(kind, "job_claim_state_transition");
        }
        other => panic!("expected ImpossibleTransition, got {other:?}"),
    }
}

#[test]
fn apply_one_unknown_stage_is_loud_fail_closed() {
    // An unknown stage token cannot be placed on Plan->Execute->Verify
    // ⇒ never write a durable transition for it (fail-closed).
    match apply_one("claimed", false, "review", RecoveryAction73::ToPending) {
        ApplyDecision::ImpossibleTransition { kind, .. } => {
            assert_eq!(kind, "unknown_stage");
        }
        other => panic!("expected unknown_stage ImpossibleTransition, got {other:?}"),
    }
}

#[test]
fn apply_one_total_never_panics_over_arbitrary_states() {
    for st in ["", "weird", "PLANNING", "claimed\n", "42", "pr_opened", "done"] {
        for stg in ["plan", "execute", "verify", "bogus", ""] {
            for t in [
                RecoveryAction73::LeaveAsIs,
                RecoveryAction73::ToPending,
                RecoveryAction73::ToPrOpened,
                RecoveryAction73::ToFailed,
            ] {
                let _ = apply_one(st, false, stg, t); // must not panic
            }
        }
    }
}
```

**Step 2.2 — Run failing.**
```bash
cargo test -p overmind --lib restart_recovery 2>&1 | tail -20
```
Expected: compile error `cannot find function \`map_recovery\`` / `cannot find function \`apply_one\`` / `cannot find type \`ApplyDecision\``. RED.

**Step 2.3 — Minimal implementation.** Widen the top-of-file `use` to:
```rust
use crate::reconciliation::{classify_job, JobClaimState, ReconciliationDecision};
```
Add (above the test module, below the report types):

```rust
/// PURE D4+D5 map: a #72 `ReconciliationDecision` (+ a D5 "an active
/// lease or active cooldown on the job's account means do-not-flip-to-
/// redispatchable" hint) to the durable [`RecoveryAction73`].
///
/// NB: `ToFailed` is UNREACHABLE via `recover_on_restart` — the
/// orchestrator only ever feeds decisions for jobs returned by
/// `list_non_terminal_jobs` (`WHERE state NOT IN ('done','failed')`), so
/// the #72 `Failed` decision input is never produced in practice; the
/// `Failed => ToFailed` arm exists ONLY for this pure fn's unit
/// completeness. `PendingAttach`/`Blocked` map to `LeaveAsIs` (NOT a
/// `jobs.state` write): #71's `Pending->Blocked`/`Ambiguous->Blocked`
/// are ILLEGAL non-terminal transitions; the AC4 signal is #72's
/// already-recorded reconciliation row + the report `needs_attention` +
/// per-job rationale.
pub fn map_recovery(
    decision: ReconciliationDecision,
    lease_or_cooldown_blocks: bool,
) -> RecoveryAction73 {
    use ReconciliationDecision::*;
    match decision {
        Proceed => RecoveryAction73::LeaveAsIs,
        // D5: a Resume/Requeue that would re-enter dispatch must NOT
        // flip while a lease/cooldown is active (double-run guard).
        Resume | Requeue => {
            if lease_or_cooldown_blocks {
                RecoveryAction73::LeaveAsIs
            } else {
                RecoveryAction73::ToPending
            }
        }
        Done => RecoveryAction73::ToPrOpened,
        // AC4: #73 does NOT mutate jobs.state here — #71's
        // Pending->Blocked / Ambiguous->Blocked are ILLEGAL non-terminal
        // transitions, so writing `blocked` would make apply_one return
        // ImpossibleTransition (degraded PER-JOB by recover_on_restart:
        // operator-attention item, jobs.state UNCHANGED, the pass
        // CONTINUES — never a whole-pass abort). #72's
        // reconcile_before_dispatch has ALREADY recorded the conflict's
        // reconciliation_state + reconciliation_decisions row; #73's
        // report needs_attention counter + per-job operator-guidance
        // rationale carry the rest. Leave the durable row as-is.
        PendingAttach | Blocked => RecoveryAction73::LeaveAsIs,
        // Unreachable via recover_on_restart (failed jobs excluded by
        // list_non_terminal_jobs); kept only for unit completeness.
        Failed => RecoveryAction73::ToFailed,
    }
}

/// PURE: validate one durable recovery transition through #71's
/// `try_transition` + `assert_forward_stage`. Total; never panics.
/// Fail-closed: a NON-terminal impossible claim transition or an
/// unplaceable stage is a LOUD [`ApplyDecision::ImpossibleTransition`];
/// a terminal-source rejection is the benign idempotent
/// [`ApplyDecision::AlreadyRecovered`].
pub fn apply_one(
    from_state: &str,
    from_has_pr: bool,
    from_stage: &str,
    target: RecoveryAction73,
) -> ApplyDecision {
    let target_state = match target.target_state() {
        None => return ApplyDecision::LeaveAsIs,
        Some(s) => s,
    };
    // `classify_job` already maps `from_state == "pr_opened"` to `PrOpened`
    // regardless of `has_pr`, so passing `from_has_pr` alone is exact (no
    // redundant `|| from_state == "pr_opened"` disjunct at the call site).
    let from_claim = classify_job(from_state, from_has_pr);
    let to_claim = classify_job(target_state, target == RecoveryAction73::ToPrOpened);
    let from_is_terminal =
        matches!(from_claim, JobClaimState::Done | JobClaimState::Failed);
    // The pass NEVER moves the stage (only `state` changes; `stage` is
    // preserved). Validate it is still a placeable Plan->Execute->Verify
    // stage (a same-stage assert) — an unknown token is fail-closed.
    if let Err(e) = crate::reconciliation::assert_forward_stage(from_stage, from_stage) {
        // A terminal source whose stage is unknown is still an
        // idempotent no-op (nothing more to recover); a non-terminal
        // source with an unplaceable stage is loud.
        if from_is_terminal {
            return ApplyDecision::AlreadyRecovered;
        }
        return ApplyDecision::ImpossibleTransition {
            from: e.from,
            to: e.to,
            kind: e.kind,
        };
    }
    match from_claim.try_transition(to_claim) {
        Ok(_) => ApplyDecision::Applied,
        Err(e) => {
            if from_is_terminal {
                // Terminal source rejects everything (incl. self) — the
                // job already reached a terminal claim state; re-running
                // recovery is a safe no-op (idempotent).
                ApplyDecision::AlreadyRecovered
            } else {
                ApplyDecision::ImpossibleTransition {
                    from: e.from,
                    to: e.to,
                    kind: e.kind,
                }
            }
        }
    }
}
```

Add `ApplyDecision` (the enum block from the task description above) below `RestartRecoveryReport`.

**Step 2.4 — Run green + lint.**
```bash
cargo test -p overmind --lib restart_recovery 2>&1 | tail -5
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -3
```
Expected: `test result: ok. 9 passed; 0 failed` for the restart_recovery filter (T1's 1 + T2's 8 new); fmt clean; clippy clean.

**Commit**: `Issue 73: pure recovery-mapping core (map_recovery + apply_one) + #71 transition/stage guards`

Expected suite delta after T2: **+8** (677 passed, 1 ignored, 0 failed).

---

### T3 — Additive `state.rs` read: `list_non_terminal_jobs` + unit test

**Goal**: D2 — exactly ONE new public async read method on `StateStore`, reusing `find_job_by_issue`'s exact 19-column SELECT list + row→`JobRow` closure. NO schema/migration/`JobRow`/`claim_job` change, NO destructive SQL.

**Step 3.1 — Failing test FIRST.** Append to `crates/master/src/state.rs`'s `#[cfg(test)] mod recon_tests` (state.rs:4187; add at the end of the module, before its closing `}`):

```rust
    fn nonterm_job(issue: i64, job: &str, state: &str, stage: &str) -> JobRow {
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

    #[tokio::test]
    async fn list_non_terminal_jobs_excludes_done_and_failed_orders_by_issue() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        // Mixed durable states; only done+failed are terminal.
        store
            .claim_job(&nonterm_job(30, "job-30", "claimed", "plan"))
            .await
            .unwrap();
        store
            .claim_job(&nonterm_job(10, "job-10", "pending", "plan"))
            .await
            .unwrap();
        store
            .claim_job(&nonterm_job(20, "job-20", "pr_opened", "verify"))
            .await
            .unwrap();
        store
            .claim_job(&nonterm_job(40, "job-40", "done", "verify"))
            .await
            .unwrap();
        store
            .claim_job(&nonterm_job(50, "job-50", "failed", "execute"))
            .await
            .unwrap();
        store
            .claim_job(&nonterm_job(15, "job-15", "blocked", "plan"))
            .await
            .unwrap();

        let rows = store.list_non_terminal_jobs().await.unwrap();
        let issues: Vec<i64> = rows.iter().map(|r| r.issue_number).collect();
        // done(40) + failed(50) excluded; the rest ordered by issue ASC.
        assert_eq!(issues, vec![10, 15, 20, 30]);
        // Full JobRow fidelity (the reused find_job_by_issue mapping).
        let j20 = rows.iter().find(|r| r.issue_number == 20).unwrap();
        assert_eq!(j20.job_id, "job-20");
        assert_eq!(j20.state, "pr_opened");
        assert_eq!(j20.stage, "verify");
        assert_eq!(j20.branch_name.as_deref(), Some("overmind/issue-20"));
    }

    #[tokio::test]
    async fn list_non_terminal_jobs_empty_when_all_terminal_or_none() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        assert!(store.list_non_terminal_jobs().await.unwrap().is_empty());
        store
            .claim_job(&nonterm_job(1, "job-1", "done", "verify"))
            .await
            .unwrap();
        store
            .claim_job(&nonterm_job(2, "job-2", "failed", "execute"))
            .await
            .unwrap();
        assert!(
            store.list_non_terminal_jobs().await.unwrap().is_empty(),
            "all-terminal ⇒ empty"
        );
    }
```

**Step 3.2 — Run failing.**
```bash
cargo test -p overmind --lib state::recon_tests::list_non_terminal_jobs 2>&1 | tail -15
```
Expected: compile error `no method named \`list_non_terminal_jobs\` found for struct \`StateStore\``. RED.

**Step 3.3 — Minimal implementation.** Insert the new method into `state.rs` at line 660/662 — immediately AFTER `find_job_by_issue`'s closing `}` (the `}` at the end of its `.context("spawn_blocking find_job_by_issue")?` line, state.rs:660) and BEFORE the `/// Advance a claimed job's...` doc-comment of `set_job_state` (state.rs:662). The SELECT list + row closure is the EXACT same 19-column block from `find_job_by_issue` (state.rs:619-650) — no second mapping:

```rust
    /// All non-terminal jobs (Phase 2c / Slice 3, #73). Terminal =
    /// `done`/`failed`; everything else (incl. `pending`/`claimed`/
    /// `planning`/`executing`/`verifying`/`reviewable`/`pr_opened`/
    /// `blocked`) is non-terminal and recovery-relevant. A PURE read —
    /// no write, no schema/migration change. Reuses the EXACT 19-column
    /// `find_job_by_issue` SELECT list + row->JobRow mapping (one
    /// mapping idiom in state.rs). Ordered by `issue_number ASC` for a
    /// deterministic restart-recovery pass.
    pub async fn list_non_terminal_jobs(&self) -> Result<Vec<JobRow>> {
        let pool = self.pool.clone();
        tokio::task::spawn_blocking(move || -> Result<Vec<JobRow>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let mut stmt = conn
                .prepare(
                    "SELECT job_id, attempt_id, issue_number, state, workflow_ref,
                            workflow_hash, account, lane, stage, workpad_comment_id,
                            created_at, updated_at,
                            worktree_path, container_id, stage_output_path,
                            branch_name, pr_number, pr_url, last_heartbeat_at
                     FROM jobs
                     WHERE state NOT IN ('done','failed')
                     ORDER BY issue_number ASC",
                )
                .context("preparing list_non_terminal_jobs")?;
            let rows = stmt
                .query_map([], |row| {
                    Ok(JobRow {
                        job_id: row.get(0)?,
                        attempt_id: row.get(1)?,
                        issue_number: row.get(2)?,
                        state: row.get(3)?,
                        workflow_ref: row.get(4)?,
                        workflow_hash: row.get(5)?,
                        account: row.get(6)?,
                        lane: row.get(7)?,
                        stage: row.get(8)?,
                        workpad_comment_id: row.get(9)?,
                        created_at: row.get(10)?,
                        updated_at: row.get(11)?,
                        worktree_path: row.get::<_, Option<String>>(12)?,
                        container_id: row.get::<_, Option<String>>(13)?,
                        stage_output_path: row.get::<_, Option<String>>(14)?,
                        branch_name: row.get::<_, Option<String>>(15)?,
                        pr_number: row.get::<_, Option<String>>(16)?,
                        pr_url: row.get::<_, Option<String>>(17)?,
                        last_heartbeat_at: row.get::<_, Option<String>>(18)?,
                    })
                })
                .context("running list_non_terminal_jobs")?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r.context("decoding non-terminal job row")?);
            }
            Ok(out)
        })
        .await
        .context("spawn_blocking list_non_terminal_jobs")?
    }
```

**Step 3.4 — Run green + lint + ADDITIVE-only self-check.**
```bash
cargo test -p overmind --lib state::recon_tests::list_non_terminal_jobs 2>&1 | tail -5
git diff origin/main -- crates/master/src/state.rs | grep -nE 'DROP TABLE|DROP COLUMN|DELETE FROM|ALTER TABLE jobs|pub struct JobRow' || echo "ADDITIVE-OK"
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -3
```
Expected: `test result: ok. 2 passed`; the `grep` prints `ADDITIVE-OK` (no destructive SQL, no `JobRow` struct line in the diff — the diff only adds a method + two test fns); fmt clean; clippy clean.

**Commit**: `Issue 73: state — additive list_non_terminal_jobs read (reuses find_job_by_issue mapping)`

Expected suite delta after T3: **+2** (679 passed, 1 ignored, 0 failed).

---

### T4 — `recover_on_restart` async orchestrator + orchestrator tests with fakes

**Goal**: D6 entry point. Enumerate non-terminal jobs (D2) → for each, reuse #72 `reconcile_before_dispatch` VERBATIM → consult D5 (lease/cooldown) → `map_recovery` → `apply_one` → on `Applied` call `state.set_job_state(job_id, target, stage, now)` (stage UNCHANGED) → build `RestartRecoveryReport`. Swallow `AlreadyRecovered` as a benign no-op; an #71-classified `ImpossibleTransition` is degraded PER-JOB (operator-attention item — `needs_attention++`, the per-job rationale carries the operator guidance, the durable `jobs.state` is LEFT UNCHANGED, and the pass CONTINUES; one crash-shaped job never starves recovery of the rest). Only a genuine INFRA error (`?` on the DB enumerate / reconcile / set_job_state call) aborts the whole pass loudly. This is the AC4 path for the `pending`(DB, no PR) + Workpad-already-`PrOpened` crash shape (#72 → `Done` → `ToPrOpened` → the #71-illegal non-terminal `Pending→PrOpened`): a precise per-job operator-guidance outcome, NOT a whole-pass abort.

```rust
pub async fn recover_on_restart(
    state: &crate::state::StateStore,
    workpad: &dyn crate::workpad::WorkpadStore,
    gh: &dyn crate::reconcile_guard::BoundedPrLookup,
    now: &str,
) -> anyhow::Result<RestartRecoveryReport>
```

D5 wiring inside the orchestrator: for the per-job `lease_or_cooldown_blocks`, compute
`state.job_has_active_lease(&job.job_id).await? || state.active_cooldown_for(&job.account, now).await?.is_some()`.

**Step 4.1 — Failing tests (append to `restart_recovery_tests`).** The crate-internal tests CAN use the `#[cfg(test)]` `crate::workpad::FakeWorkpadStore` and `crate::reconcile_guard::FakeBoundedPrLookup`. Use a small local `JobRow` builder mirroring reconcile_guard.rs:952-980's `recon_job_row`.

```rust
    use crate::reconcile_guard::FakeBoundedPrLookup;
    use crate::state::{JobRow, StateStore};
    use crate::workpad::FakeWorkpadStore;

    const NOW73: &str = "2026-05-19T00:00:00.000Z";

    fn rr_job(issue: i64, job: &str, state: &str, stage: &str, pr: Option<&str>) -> JobRow {
        JobRow {
            job_id: job.into(),
            attempt_id: format!("{job}-1"),
            issue_number: issue,
            state: state.into(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeef".into(),
            account: "acct-seed".into(),
            lane: "lane-0".into(),
            stage: stage.into(),
            workpad_comment_id: format!("100{issue}"),
            created_at: "2026-05-19T00:00:00.000Z".into(),
            updated_at: "2026-05-19T00:00:00.000Z".into(),
            worktree_path: None,
            container_id: None,
            stage_output_path: None,
            branch_name: Some(format!("overmind/issue-{issue}")),
            pr_number: pr.map(|s| s.to_string()),
            pr_url: pr.map(|_| "https://example/pr".to_string()),
            last_heartbeat_at: None,
        }
    }

    async fn open_store() -> (tempfile::TempDir, StateStore) {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        (dir, store)
    }

    fn rr_claim(
        issue: u64,
        job: &str,
        state: crate::workpad::WorkpadState,
        stage: &str,
    ) -> crate::workpad::WorkpadClaim {
        crate::workpad::WorkpadClaim {
            job_id: job.into(),
            attempt_id: format!("{job}-1"),
            issue_number: issue,
            state,
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeef".into(),
            account: "acct-seed".into(),
            lane: "lane-0".into(),
            stage: stage.into(),
            updated_at: NOW73.into(),
            last_heartbeat_at: None,
            blocked: None,
        }
    }

    #[tokio::test]
    async fn recover_on_restart_empty_db_is_clean_zero_report() {
        let (_d, store) = open_store().await;
        let wp = FakeWorkpadStore::new();
        let gh = FakeBoundedPrLookup { number: None };
        let rep = recover_on_restart(&store, &wp, &gh, NOW73).await.unwrap();
        assert_eq!(rep.total, 0);
        assert_eq!(rep.jobs.len(), 0);
        assert_eq!(rep.needs_attention, 0);
    }

    #[tokio::test]
    async fn recover_between_stages_marks_resumable_pending_preserving_stage() {
        // An `executing` job interrupted between stages, no lease/PR/
        // cooldown/Workpad ⇒ #72 classifies Blocked (active_state, the
        // duplicate-run guard) → D4 LeaveAsIs (jobs.state UNCHANGED;
        // #73 never writes the #71-illegal *->blocked). AC6: a
        // `claimed`/`planning` job with NO active lease and NO
        // conflicting evidence other than the active jobs.state is the
        // duplicate-run case (#72 D5.3) ⇒ Blocked. To exercise the
        // RESUMABLE path we seed the #72 clean-resume shape: jobs.state
        // `pending` + a consistent Workpad=Pending + no lease
        // (#72 D5.5 Resume).
        let (dir, store) = open_store().await;
        store
            .claim_job(&rr_job(60, "job-60", "pending", "plan", None))
            .await
            .unwrap();
        let wp = FakeWorkpadStore::new();
        wp.create(
            60,
            &crate::workpad::render_workpad_body(&crate::workpad::WorkpadClaim {
                job_id: "job-60".into(),
                attempt_id: "job-60-1".into(),
                issue_number: 60,
                state: crate::workpad::WorkpadState::Pending,
                workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
                workflow_hash: "deadbeef".into(),
                account: "acct-seed".into(),
                lane: "lane-0".into(),
                stage: "plan".into(),
                updated_at: NOW73.into(),
                last_heartbeat_at: None,
                blocked: None,
            }),
        )
        .await
        .unwrap();
        let gh = FakeBoundedPrLookup { number: None };
        let rep = recover_on_restart(&store, &wp, &gh, NOW73).await.unwrap();
        assert_eq!(rep.total, 1);
        let j = &rep.jobs[0];
        assert_eq!(j.issue_number, 60);
        assert_eq!(j.decision, ReconciliationDecision::Resume);
        assert_eq!(j.recovery, RecoveryAction73::ToPending);
        assert_eq!(j.from_state, "pending");
        assert_eq!(j.to_state, "pending");
        assert_eq!(rep.moved_to_pending, 1);
        // Stage preserved (Plan->Execute->Verify untouched).
        let row = store.find_job_by_issue(60).await.unwrap().unwrap();
        assert_eq!(row.state, "pending");
        assert_eq!(row.stage, "plan", "stage NEVER moved by recovery");
    }

    #[tokio::test]
    async fn recover_after_pr_creation_marks_pr_opened_no_duplicate_pr() {
        // A job with a durable pr_number ⇒ #72 Done ⇒ D4 ToPrOpened.
        // The pass calls NO PR-creation path; the gh fake (which would
        // be the ONLY way a PR is "created" here) returns None and is
        // never consulted on a DB-conclusive PR.
        let (_d, store) = open_store().await;
        store
            .claim_job(&rr_job(61, "job-61", "verifying", "verify", Some("777")))
            .await
            .unwrap();
        let wp = FakeWorkpadStore::new();
        let gh = FakeBoundedPrLookup { number: None };
        let rep = recover_on_restart(&store, &wp, &gh, NOW73).await.unwrap();
        let j = &rep.jobs[0];
        assert_eq!(j.decision, ReconciliationDecision::Done);
        assert_eq!(j.recovery, RecoveryAction73::ToPrOpened);
        assert_eq!(j.to_state, "pr_opened");
        assert_eq!(rep.moved_to_pr_opened, 1);
        let row = store.find_job_by_issue(61).await.unwrap().unwrap();
        assert_eq!(row.state, "pr_opened");
        // Durable pr_number untouched (no new/duplicate PR).
        assert_eq!(row.pr_number.as_deref(), Some("777"));
    }

    #[tokio::test]
    async fn recover_ambiguous_evidence_is_left_for_attach_with_operator_guidance() {
        // jobs.state pending but Workpad=Failed ⇒ #72 PendingAttach ⇒
        // D4 LeaveAsIs. #73 must NOT write jobs.state (#71's
        // Pending->Blocked is ILLEGAL non-terminal). The durable row
        // stays "pending"; AC4 is carried by the report rationale +
        // needs_attention (and #72 has already recorded the conflict's
        // reconciliation_state + reconciliation_decisions row).
        let (_d, store) = open_store().await;
        store
            .claim_job(&rr_job(62, "job-62", "pending", "plan", None))
            .await
            .unwrap();
        let wp = FakeWorkpadStore::new();
        wp.create(
            62,
            &crate::workpad::render_workpad_body(&crate::workpad::WorkpadClaim {
                job_id: "job-62".into(),
                attempt_id: "job-62-1".into(),
                issue_number: 62,
                state: crate::workpad::WorkpadState::Failed,
                workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
                workflow_hash: "deadbeef".into(),
                account: "acct-seed".into(),
                lane: "lane-0".into(),
                stage: "plan".into(),
                updated_at: NOW73.into(),
                last_heartbeat_at: None,
                blocked: None,
            }),
        )
        .await
        .unwrap();
        let gh = FakeBoundedPrLookup { number: None };
        let rep = recover_on_restart(&store, &wp, &gh, NOW73).await.unwrap();
        let j = &rep.jobs[0];
        assert_eq!(j.decision, ReconciliationDecision::PendingAttach);
        assert_eq!(j.recovery, RecoveryAction73::LeaveAsIs);
        // Durable row UNCHANGED — #73 never writes the #71-illegal
        // *->blocked transition; the to_state mirrors from_state.
        assert_eq!(j.to_state, j.from_state);
        assert_eq!(j.from_state, "pending");
        assert!(
            j.rationale.contains("pending_attach")
                && j.rationale.to_lowercase().contains("operator"),
            "AC4 operator guidance in rationale: {}",
            j.rationale
        );
        assert_eq!(rep.needs_attention, 1);
        // The durable jobs.state is NOT mutated (still "pending").
        assert_eq!(
            store.find_job_by_issue(62).await.unwrap().unwrap().state,
            "pending"
        );
    }

    #[tokio::test]
    async fn recover_impossible_transition_is_per_job_attention_not_whole_pass_abort() {
        // A crash-shaped job: a `pending` DB row with NO pr_number whose
        // Workpad already flipped to `PrOpened` (crash AFTER the Workpad
        // PR flip, BEFORE the DB pr_number/state write — exactly what
        // restart recovery exists to repair). #72 -> Done; the
        // orchestrator maps Done -> ToPrOpened; `apply_one("pending",
        // has_pr=false, ToPrOpened)` is the #71-ILLEGAL non-terminal
        // Pending->PrOpened. It MUST be degraded PER-JOB (operator
        // attention, jobs.state UNCHANGED) and MUST NOT abort the whole
        // pass: a second clean resumable job (higher issue number,
        // processed later by the issue-ASC order) is still recovered.
        let (_dir, store) = open_store().await;
        store
            .claim_job(&rr_job(70, "job-70", "pending", "plan", None))
            .await
            .unwrap();
        store
            .claim_job(&rr_job(71, "job-71", "pending", "plan", None))
            .await
            .unwrap();
        let wp = FakeWorkpadStore::new();
        wp.create(
            70,
            &crate::workpad::render_workpad_body(&rr_claim(
                70,
                "job-70",
                crate::workpad::WorkpadState::PrOpened,
                "plan",
            )),
        )
        .await
        .unwrap();
        wp.create(
            71,
            &crate::workpad::render_workpad_body(&rr_claim(
                71,
                "job-71",
                crate::workpad::WorkpadState::Pending,
                "plan",
            )),
        )
        .await
        .unwrap();
        let gh = FakeBoundedPrLookup { number: None };

        let rep = recover_on_restart(&store, &wp, &gh, NOW73).await.unwrap();

        // The pass was NOT starved by the bad job: BOTH jobs reported.
        assert_eq!(rep.total, 2, "one bad job must not abort the pass");

        let bad = rep
            .jobs
            .iter()
            .find(|j| j.issue_number == 70)
            .expect("job-70 reported");
        assert_eq!(bad.decision, ReconciliationDecision::Done);
        assert_eq!(bad.recovery, RecoveryAction73::LeaveAsIs);
        assert_eq!(bad.from_state, "pending");
        assert_eq!(bad.to_state, "pending");
        assert!(
            bad.rationale.to_lowercase().contains("impossible")
                && bad.rationale.to_lowercase().contains("operator"),
            "bad job carries impossible-transition operator guidance: {}",
            bad.rationale
        );
        assert_eq!(
            store.find_job_by_issue(70).await.unwrap().unwrap().state,
            "pending",
            "fail-closed: no bad write — jobs.state left unchanged"
        );

        let good = rep
            .jobs
            .iter()
            .find(|j| j.issue_number == 71)
            .expect("job-71 reported (pass continued past the bad job)");
        assert_eq!(good.decision, ReconciliationDecision::Resume);
        assert_eq!(good.recovery, RecoveryAction73::ToPending);
        assert_eq!(good.to_state, "pending");
        assert_eq!(rep.moved_to_pending, 1, "clean job still recovered");
        assert_eq!(
            rep.needs_attention, 1,
            "only the impossible-transition job needs attention"
        );
    }

    #[tokio::test]
    async fn recover_is_idempotent_second_pass_is_safe_noop() {
        // pr_opened durable PR ⇒ first pass ToPrOpened; a second pass
        // finds jobs.state already `pr_opened` (still non-terminal, so
        // re-enumerated) ⇒ #72 Done ⇒ ToPrOpened ⇒ apply_one sees
        // PrOpened->PrOpened (allowed, Applied — harmless re-write) ⇒ no
        // error, idempotent.
        let (_d, store) = open_store().await;
        store
            .claim_job(&rr_job(63, "job-63", "verifying", "verify", Some("888")))
            .await
            .unwrap();
        let wp = FakeWorkpadStore::new();
        let gh = FakeBoundedPrLookup { number: None };
        let r1 = recover_on_restart(&store, &wp, &gh, NOW73).await.unwrap();
        assert_eq!(r1.moved_to_pr_opened, 1);
        let r2 = recover_on_restart(&store, &wp, &gh, NOW73).await.unwrap();
        // Second pass: still classifies Done→ToPrOpened, applied as a
        // harmless same-state re-write — NO error, report still sane.
        assert!(r2.jobs.iter().all(|j| j.to_state == "pr_opened"));
        let row = store.find_job_by_issue(63).await.unwrap().unwrap();
        assert_eq!(row.state, "pr_opened");
    }

    #[tokio::test]
    async fn recover_d5_active_lease_keeps_resume_as_is_no_double_run() {
        // pending job with an ACTIVE lease ⇒ #72 returns `Blocked`
        // (D5.3 active_lease ⇒ duplicate-run prevention). D4 maps
        // `Blocked` ⇒ `LeaveAsIs` (#73 must NOT write the #71-illegal
        // *->blocked transition). The durable row stays `pending` (NOT
        // flipped to an immediately-redispatchable state — AC5), and
        // needs_attention is incremented.
        let (_d, store) = open_store().await;
        // (a) Seed the account FIRST (mirror dispatch_lifecycle.rs:256-259
        // + its acct() helper at dispatch_lifecycle.rs:68-79) — a lease
        // acquire requires the account to exist.
        store
            .sync_accounts(
                &[crate::accounts::AccountSnapshotInput {
                    account_id: "acct-seed".into(),
                    alias: "acct-seed-alias".into(),
                    group: "team-alpha".into(),
                    provider: "claude".into(),
                    credential_ref: "env:CLAUDE_TOKEN".into(),
                    enabled: true,
                    weight: 1,
                    max_concurrent_leases: 4,
                }],
                crate::accounts::AuditActorKind::Master,
                NOW73,
            )
            .await
            .unwrap();
        store
            .claim_job(&rr_job(64, "job-64", "pending", "plan", None))
            .await
            .unwrap();
        // (b) Seed an active (unreleased) lease for job-64 via the REAL
        // 5-field LeaseRequest (accounts.rs:401-407) + the 3-arg
        // acquire_stage_attempt_lease(&req, now, expires_at)
        // (state.rs:984-989); assert it Acquired (mirror
        // dispatch_lifecycle.rs:272-284). job_has_active_lease(job-64)
        // is then true.
        let acq = store
            .acquire_stage_attempt_lease(
                &crate::accounts::LeaseRequest {
                    job_id: "job-64".into(),
                    attempt_id: "job-64-1".into(),
                    issue_number: 64,
                    stage: "plan".into(),
                    account_id: "acct-seed".into(),
                },
                NOW73,
                "2026-05-19T01:00:00.000Z",
            )
            .await
            .unwrap();
        assert!(
            matches!(acq, crate::accounts::LeaseAcquireOutcome::Acquired(_)),
            "seed lease for job-64 must acquire: {acq:?}"
        );
        let wp = FakeWorkpadStore::new();
        wp.create(
            64,
            &crate::workpad::render_workpad_body(&crate::workpad::WorkpadClaim {
                job_id: "job-64".into(),
                attempt_id: "job-64-1".into(),
                issue_number: 64,
                state: crate::workpad::WorkpadState::Pending,
                workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
                workflow_hash: "deadbeef".into(),
                account: "acct-seed".into(),
                lane: "lane-0".into(),
                stage: "plan".into(),
                updated_at: NOW73.into(),
                last_heartbeat_at: None,
                blocked: None,
            }),
        )
        .await
        .unwrap();
        let gh = FakeBoundedPrLookup { number: None };
        let rep = recover_on_restart(&store, &wp, &gh, NOW73).await.unwrap();
        let j = &rep.jobs[0];
        // (c) #72 returns Blocked for the active-lease pending job ⇒ D4
        // LeaveAsIs ⇒ durable row UNCHANGED (NOT redispatchable);
        // needs_attention incremented.
        assert_eq!(j.decision, ReconciliationDecision::Blocked);
        assert_eq!(j.recovery, RecoveryAction73::LeaveAsIs);
        assert_eq!(j.to_state, j.from_state);
        assert_eq!(j.from_state, "pending");
        assert_eq!(rep.needs_attention, 1);
        let row = store.find_job_by_issue(64).await.unwrap().unwrap();
        assert_eq!(
            row.state, "pending",
            "AC5: an active lease must NOT yield a redispatchable flip; \
             jobs.state is left exactly as #72 found it"
        );
    }
```

NOTE on `acquire_stage_attempt_lease` / `LeaseRequest` / `sync_accounts` (I1):
the exact signatures above are copied VERBATIM from live code and the
implementer MUST re-confirm them — do NOT guess field names:
- The account prerequisite: `store.sync_accounts(&[<acct fixture>], AuditActorKind::Master, NOW).await.unwrap()` BEFORE the lease acquire (mirror `crates/master/tests/dispatch_lifecycle.rs:256-259` + its `acct(id)` helper at dispatch_lifecycle.rs:68-79; `AccountSnapshotInput` is the 8-field struct `crates/master/src/accounts.rs:341-350`).
- The EXACT 5-field `LeaseRequest { job_id, attempt_id, issue_number, stage, account_id }` — `crates/master/src/accounts.rs:401-407` (NOT an 8-field builder; there is no `stage_attempt_id`/`account_alias`/`account_group`/`lease_ttl_seconds` field).
- The 3-arg `acquire_stage_attempt_lease(&req, now, expires_at) -> Result<LeaseAcquireOutcome>` — `crates/master/src/state.rs:984-989` — and assert the outcome is `LeaseAcquireOutcome::Acquired(_)` (mirror `dispatch_lifecycle.rs:272-284`).
The implementer must copy these signatures verbatim from the live code (re-open `accounts.rs` / `state.rs` / `dispatch_lifecycle.rs` at the cited lines), NOT guess. This is the one spot the plan defers exact field confirmation to live code; it is a test-only fixture and does not affect the production path.

**Step 4.2 — Run failing.**
```bash
cargo test -p overmind --lib restart_recovery 2>&1 | tail -20
```
Expected: compile error `cannot find function \`recover_on_restart\``. RED.

**Step 4.3 — Minimal implementation.** Append the orchestrator below `apply_one`:

```rust
/// D6 entry point (AC1). Enumerate every non-terminal job (D2), reuse
/// #72's `reconcile_before_dispatch` VERBATIM for the decision (#73 does
/// NOT duplicate evidence-read/classify/decision-record), consult D5
/// (active lease OR active account cooldown), map D4, validate via #71
/// `try_transition` + `assert_forward_stage`, and APPLY the safe durable
/// next `jobs.state` (stage UNCHANGED). NEVER creates a PR, acquires a
/// lease, or starts a worker. Idempotent: a benign #71 rejection on an
/// already-recovered job is swallowed; an #71-classified impossible
/// transition is degraded PER-JOB (operator-attention item — `jobs.state`
/// LEFT UNCHANGED, `needs_attention++`, the pass CONTINUES so one
/// crash-shaped job never starves recovery of the rest). Only a genuine
/// INFRA error (`?` on DB enumerate / reconcile / set_job_state) aborts
/// the whole pass loudly.
pub async fn recover_on_restart(
    state: &crate::state::StateStore,
    workpad: &dyn crate::workpad::WorkpadStore,
    gh: &dyn crate::reconcile_guard::BoundedPrLookup,
    now: &str,
) -> anyhow::Result<RestartRecoveryReport> {
    use anyhow::Context as _;

    let jobs = state
        .list_non_terminal_jobs()
        .await
        .context("restart recovery: enumerating non-terminal jobs")?;

    let mut report = RestartRecoveryReport::default();
    for job in jobs {
        // Reuse #72 VERBATIM (DB-first read + pure classify + sanitized
        // #71 decision-record on conflict — #73 adds NOTHING here).
        let outcome = crate::reconcile_guard::reconcile_before_dispatch(
            job.issue_number as u64,
            state,
            workpad,
            gh,
            now,
        )
        .await
        .with_context(|| {
            format!(
                "restart recovery: reconcile for issue {}",
                job.issue_number
            )
        })?;

        // D5: an active lease OR an active cooldown on the job's account
        // means do-not-flip-to-redispatchable (double-run guard). The
        // pass itself acquires NO lease and clears NO cooldown.
        let active_lease = state
            .job_has_active_lease(&job.job_id)
            .await
            .with_context(|| {
                format!("restart recovery: job_has_active_lease {}", job.job_id)
            })?;
        let active_cooldown = state
            .active_cooldown_for(&job.account, now)
            .await
            .with_context(|| {
                format!(
                    "restart recovery: active_cooldown_for account of job {}",
                    job.job_id
                )
            })?
            .is_some();
        let blocks = active_lease || active_cooldown;

        let target = map_recovery(outcome.decision, blocks);
        let has_pr = job.pr_number.is_some();
        let decision = apply_one(&job.state, has_pr, &job.stage, target);

        let from_state = job.state.clone();
        let to_state: String = match decision {
            ApplyDecision::LeaveAsIs => {
                report.left_as_is += 1;
                from_state.clone()
            }
            ApplyDecision::Applied => {
                let target_state = target
                    .target_state()
                    .expect("Applied implies a concrete target state");
                state
                    .set_job_state(&job.job_id, target_state, &job.stage, now)
                    .await
                    .with_context(|| {
                        format!(
                            "restart recovery: set_job_state {} -> {}",
                            job.job_id, target_state
                        )
                    })?;
                match target {
                    RecoveryAction73::ToPending => report.moved_to_pending += 1,
                    RecoveryAction73::ToPrOpened => report.moved_to_pr_opened += 1,
                    RecoveryAction73::ToFailed => report.moved_to_failed += 1,
                    RecoveryAction73::LeaveAsIs => unreachable!(),
                }
                target_state.to_string()
            }
            ApplyDecision::AlreadyRecovered => {
                report.already_recovered += 1;
                report.left_as_is += 1;
                from_state.clone()
            }
            ApplyDecision::ImpossibleTransition { from, to, kind } => {
                // Fail-closed but DO NOT starve recovery of the rest of
                // the job set. One crash-shaped job (e.g. a `pending` DB
                // row whose Workpad already flipped to `PrOpened` — #72
                // returns `Done` and `Pending->PrOpened` is an #71-illegal
                // non-terminal transition) is surfaced as a PER-JOB
                // operator-attention item with its durable `jobs.state`
                // LEFT UNCHANGED (no bad write); the pass CONTINUES. This
                // satisfies AC4 (conflicting Workpad/DB evidence -> a
                // precise operator-guidance outcome, NOT a whole-pass
                // abort). #72's `reconcile_before_dispatch` has already
                // durably recorded the conflict's reconciliation_state +
                // reconciliation_decisions row. A genuine INFRA failure
                // (DB / enumerate / reconcile) still aborts loudly via
                // `?`; only an #71-classification `ImpossibleTransition`
                // is degraded per-job here.
                report.left_as_is += 1;
                report.needs_attention += 1;
                report.jobs.push(RecoveredJob {
                    issue_number: job.issue_number,
                    job_id: job.job_id.clone(),
                    decision: outcome.decision,
                    recovery: RecoveryAction73::LeaveAsIs,
                    from_state: job.state.clone(),
                    to_state: job.state.clone(),
                    rationale: format!(
                        "operator attention required (manual reconcile): \
                         impossible recovery transition {from}->{to} \
                         ({kind}); jobs.state left unchanged at '{}'; \
                         reconcile decision was {:?}",
                        job.state, outcome.decision
                    ),
                });
                report.total += 1;
                continue;
            }
        };

        if matches!(
            outcome.decision,
            ReconciliationDecision::PendingAttach
                | ReconciliationDecision::Failed
                | ReconciliationDecision::Blocked
        ) {
            report.needs_attention += 1;
        }

        // AC4: carry operator guidance for a pending-attach in the
        // report rationale (the #72 rationale is operator-safe already;
        // prefix an explicit operator hint for the pending-attach case).
        let rationale = if outcome.decision == ReconciliationDecision::PendingAttach {
            format!(
                "operator attention required (attach manually): {}",
                outcome.rationale
            )
        } else {
            outcome.rationale.clone()
        };

        report.jobs.push(RecoveredJob {
            issue_number: job.issue_number,
            job_id: job.job_id.clone(),
            decision: outcome.decision,
            recovery: target,
            from_state,
            to_state,
            rationale,
        });
        report.total += 1;
    }
    Ok(report)
}
```

**Step 4.4 — Run green + lint.**
```bash
cargo test -p overmind --lib restart_recovery 2>&1 | tail -5
cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -3
cargo fmt --check
```
Expected: `test result: ok.` with all restart_recovery tests passing (T1+T2+T4 = 1+8+7 = 16); clippy clean; fmt clean.

**Commit**: `Issue 73: recover_on_restart orchestrator (reuse #72 + D4/D5 apply + report)`

Expected suite delta after T4: **+7** (686 passed, 1 ignored, 0 failed).

---

### T5 — Integration tests: the 3 AC7 master-shutdown scenarios

**Goal**: AC7 — a new external integration test crate file `crates/master/tests/restart_recovery_lifecycle.rs` exercising `overmind::restart_recovery::recover_on_restart` over a real temp `StateStore` + the external-crate-local `FakeWp`/`FakeBoundedPrLookup` (the crate's `#[cfg(test)]` fakes are not visible here — mirror dispatch_lifecycle.rs:508-556 exactly). Three scenarios: (i) interrupted between stages → resumable, stage preserved; (ii) after PR creation → pr_opened, NO duplicate PR; (iii) ambiguous GitHub update → durable row LEFT UNCHANGED for operator attach (jobs.state stays "pending"; #71's `Pending->Blocked` is illegal — the AC4 signal is the report `needs_attention` + rationale + #72's already-recorded reconciliation row).

**Step 5.1 — Write the file (all tests; this is the RED step — `recover_on_restart` exists from T4 so these compile, the file is new).** Create `crates/master/tests/restart_recovery_lifecycle.rs`:

```rust
//! Issue #73 (Phase 2c / Slice 3) — Master Restart Recovery integration
//! over a real temp StateStore. Simulates master shutdown (a) between
//! stages, (b) after PR creation, (c) during an ambiguous GitHub
//! update. Mirrors the dispatch_lifecycle.rs fixture idiom EXACTLY
//! (the crate's #[cfg(test)] fakes are not visible to an external
//! integration-test crate, so FakeWp/FakeBoundedPrLookup are re-declared
//! here as in dispatch_lifecycle.rs:508-556).

use overmind::reconcile_guard::BoundedPrLookup;
use overmind::reconciliation::ReconciliationDecision;
use overmind::restart_recovery::{recover_on_restart, RecoveryAction73};
use overmind::state::{JobRow, StateStore};
use overmind::workpad::{
    render_workpad_body, WorkpadClaim, WorkpadComment, WorkpadState, WorkpadStore,
};

const NOW: &str = "2026-05-19T00:00:00.000Z";

fn tmp_url() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("state.db");
    let url = format!("sqlite://{}", path.display());
    (dir, url)
}

fn job_row(issue: i64, job: &str, state: &str, stage: &str, pr: Option<&str>) -> JobRow {
    JobRow {
        job_id: job.to_string(),
        attempt_id: format!("{job}-att-1"),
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
        pr_number: pr.map(|p| p.to_string()),
        pr_url: pr.map(|_| "https://example/pr".to_string()),
        last_heartbeat_at: None,
    }
}

fn wp_claim(issue: u64, job: &str, state: WorkpadState) -> WorkpadClaim {
    WorkpadClaim {
        job_id: job.to_string(),
        attempt_id: format!("{job}-att-1"),
        issue_number: issue,
        state,
        workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".to_string(),
        workflow_hash: "deadbeef".to_string(),
        account: "acct-seed".to_string(),
        lane: "lane-0".to_string(),
        stage: "plan".to_string(),
        updated_at: NOW.to_string(),
        last_heartbeat_at: None,
        blocked: None,
    }
}

// External-crate-local fakes (mirror dispatch_lifecycle.rs:508-556).
struct FakeWp(
    std::sync::Mutex<std::collections::HashMap<u64, WorkpadComment>>,
    std::sync::atomic::AtomicU64,
);
impl FakeWp {
    fn new() -> Self {
        FakeWp(
            std::sync::Mutex::new(std::collections::HashMap::new()),
            std::sync::atomic::AtomicU64::new(1),
        )
    }
}
#[async_trait::async_trait]
impl WorkpadStore for FakeWp {
    async fn find(&self, issue: u64) -> anyhow::Result<Option<WorkpadComment>> {
        Ok(self.0.lock().unwrap().get(&issue).cloned())
    }
    async fn create(&self, issue: u64, body: &str) -> anyhow::Result<WorkpadComment> {
        let id = self
            .1
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            .to_string();
        let c = WorkpadComment {
            id,
            body: body.to_string(),
        };
        self.0.lock().unwrap().insert(issue, c.clone());
        Ok(c)
    }
    async fn update(&self, issue: u64, comment_id: &str, body: &str) -> anyhow::Result<()> {
        let mut g = self.0.lock().unwrap();
        let c = g
            .get_mut(&issue)
            .filter(|c| c.id == comment_id)
            .ok_or_else(|| anyhow::anyhow!("fake: update of unknown Workpad"))?;
        c.body = body.to_string();
        Ok(())
    }
}

/// A counting bounded-PR fake: asserts the recovery pass NEVER consults
/// gh on a DB-conclusive PR (no duplicate-PR path).
struct CountingPrLookup {
    calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    number: Option<String>,
}
#[async_trait::async_trait]
impl BoundedPrLookup for CountingPrLookup {
    async fn open_pr_for_branch(&self, _branch: &str) -> anyhow::Result<Option<String>> {
        self.calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(self.number.clone())
    }
}

fn count(db: &std::path::Path, sql: &str) -> i64 {
    let conn = rusqlite::Connection::open(db).expect("open db");
    conn.query_row(sql, [], |r| r.get(0)).expect("count query")
}

/// AC7 (i): master shut down BETWEEN stages — a `pending` job with a
/// consistent Workpad=Pending and no lease/PR ⇒ #72 Resume ⇒ recovered
/// to a resumable `pending`; the stage is preserved (Plan->Execute->
/// Verify never reordered) and the pass acquires NO lease.
#[tokio::test]
async fn shutdown_between_stages_marks_resumable_stage_preserved() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .claim_job(&job_row(710, "job-710", "pending", "execute", None))
        .await
        .unwrap();
    let wp = FakeWp::new();
    wp.create(
        710,
        &render_workpad_body(&wp_claim(710, "job-710", WorkpadState::Pending)),
    )
    .await
    .unwrap();
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let gh = CountingPrLookup {
        calls: calls.clone(),
        number: None,
    };
    let rep = recover_on_restart(&store, &wp, &gh, NOW).await.unwrap();
    assert_eq!(rep.total, 1);
    let j = &rep.jobs[0];
    assert_eq!(j.decision, ReconciliationDecision::Resume);
    assert_eq!(j.recovery, RecoveryAction73::ToPending);
    let row = store.find_job_by_issue(710).await.unwrap().unwrap();
    assert_eq!(row.state, "pending", "resumable");
    assert_eq!(row.stage, "execute", "stage NEVER moved backward/forward");
    let db = dir.path().join("state.db");
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM account_leases WHERE released_at IS NULL"
        ),
        0,
        "the restart pass acquires NO lease"
    );
}

/// AC7 (ii): master shut down AFTER PR creation — a durable pr_number
/// ⇒ #72 Done ⇒ recovered to `pr_opened`; the pass invokes NO
/// PR-creation path, makes NO duplicate PR, and (DB-conclusive) does
/// NOT even consult the bounded gh lookup.
#[tokio::test]
async fn shutdown_after_pr_creation_marks_pr_opened_no_duplicate_pr() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .claim_job(&job_row(720, "job-720", "verifying", "verify", Some("4242")))
        .await
        .unwrap();
    let wp = FakeWp::new();
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let gh = CountingPrLookup {
        calls: calls.clone(),
        number: None,
    };
    let rep = recover_on_restart(&store, &wp, &gh, NOW).await.unwrap();
    let j = &rep.jobs[0];
    assert_eq!(j.decision, ReconciliationDecision::Done);
    assert_eq!(j.recovery, RecoveryAction73::ToPrOpened);
    assert_eq!(rep.moved_to_pr_opened, 1);
    let row = store.find_job_by_issue(720).await.unwrap().unwrap();
    assert_eq!(row.state, "pr_opened");
    assert_eq!(
        row.pr_number.as_deref(),
        Some("4242"),
        "durable PR untouched — NO duplicate PR"
    );
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "DB-conclusive PR ⇒ NO bounded gh call (no PR-creation/lookup path)"
    );
    let db = dir.path().join("state.db");
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM account_leases"),
        0,
        "no lease acquired"
    );
}

/// AC7 (iii): master shut down DURING an ambiguous GitHub update —
/// conflicting Workpad(Failed)/DB(pending) evidence ⇒ #72 PendingAttach
/// ⇒ #73 LEAVES the durable row UNCHANGED (#71's Pending->Blocked is an
/// ILLEGAL non-terminal transition — #73 must NOT write it). The AC4
/// operator-attention signal is the report rationale + `needs_attention`
/// (the CLI exit-2 trigger) PLUS #72's already-recorded
/// reconciliation_state + reconciliation_decisions row. The durable
/// `jobs.state` stays exactly as #72 found it ("pending").
#[tokio::test]
async fn shutdown_during_ambiguous_github_update_is_left_for_attach_with_guidance() {
    let (_dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .claim_job(&job_row(730, "job-730", "pending", "plan", None))
        .await
        .unwrap();
    let wp = FakeWp::new();
    wp.create(
        730,
        &render_workpad_body(&wp_claim(730, "job-730", WorkpadState::Failed)),
    )
    .await
    .unwrap();
    let gh = CountingPrLookup {
        calls: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        number: None,
    };
    let rep = recover_on_restart(&store, &wp, &gh, NOW).await.unwrap();
    let j = &rep.jobs[0];
    assert_eq!(j.decision, ReconciliationDecision::PendingAttach);
    assert_eq!(j.recovery, RecoveryAction73::LeaveAsIs);
    // Durable row UNCHANGED — #73 never writes the #71-illegal
    // *->blocked transition; to_state mirrors from_state ("pending").
    assert_eq!(j.to_state, j.from_state);
    assert_eq!(j.from_state, "pending");
    assert!(
        j.rationale.to_lowercase().contains("operator")
            && j.rationale.contains("pending_attach"),
        "AC4 precise pending-attach + operator guidance: {}",
        j.rationale
    );
    assert!(
        !j.rationale.contains("acct-seed"),
        "rationale stays operator-safe (no raw account id): {}",
        j.rationale
    );
    assert_eq!(rep.needs_attention, 1);
    let row = store.find_job_by_issue(730).await.unwrap().unwrap();
    assert_eq!(
        row.state, "pending",
        "durable jobs.state NOT mutated (left for operator attach)"
    );
    assert_eq!(row.stage, "plan", "stage preserved");
}

/// AC6: a recovered job still continues Plan->Execute->Verify — the
/// pass NEVER moves the stage, so a recovered job re-enters the fixed
/// DAG at exactly the stage it was interrupted on (no arbitrary DAG).
#[tokio::test]
async fn recovered_jobs_keep_fixed_plan_execute_verify_stage() {
    let (_dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    for (iss, job, stg) in [
        (740, "job-740", "plan"),
        (741, "job-741", "execute"),
        (742, "job-742", "verify"),
    ] {
        store
            .claim_job(&job_row(iss, job, "pending", stg, None))
            .await
            .unwrap();
    }
    let wp = FakeWp::new();
    for (iss, job) in [(740u64, "job-740"), (741, "job-741"), (742, "job-742")] {
        wp.create(
            iss,
            &render_workpad_body(&wp_claim(iss, job, WorkpadState::Pending)),
        )
        .await
        .unwrap();
    }
    let gh = CountingPrLookup {
        calls: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        number: None,
    };
    recover_on_restart(&store, &wp, &gh, NOW).await.unwrap();
    assert_eq!(
        store.find_job_by_issue(740).await.unwrap().unwrap().stage,
        "plan"
    );
    assert_eq!(
        store.find_job_by_issue(741).await.unwrap().unwrap().stage,
        "execute"
    );
    assert_eq!(
        store.find_job_by_issue(742).await.unwrap().unwrap().stage,
        "verify"
    );
}
```

NOTE: `WorkpadClaim`/`WorkpadState`/`render_workpad_body`/`WorkpadComment`/`WorkpadStore` are `pub` in `crate::workpad` (workpad.rs:18-224) and re-exported via `overmind::workpad`. If `WorkpadClaim` requires a field this plan omitted, the subagent opens workpad.rs:60-83 and matches the struct exactly (the fields above are the verified complete set: `job_id, attempt_id, issue_number, state, workflow_ref, workflow_hash, account, lane, stage, updated_at, last_heartbeat_at, blocked`).

**Step 5.2 — Run failing then green.** Because `recover_on_restart` exists from T4, the RED here is "the new test file does not yet exist / its assertions"; create the file and run:
```bash
cargo test -p overmind --test restart_recovery_lifecycle 2>&1 | tail -8
```
Expected on first compile, if any assertion is mis-specified, a clear assertion failure; once correct: `test result: ok. 4 passed; 0 failed`.

**Step 5.3 — Lint.**
```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -3
```
Expected: both clean.

**Commit**: `Issue 73: AC7 integration — shutdown between-stages / after-PR / ambiguous-GH scenarios`

Expected suite delta after T5: **+4** (690 passed, 1 ignored, 0 failed).

---

### T6 — CLI verb `recover-restart` + `run_dispatch_once` "before normal dispatch" wiring + cli.rs exit-code tests

**Goal**: D6 — a new additive clap variant `RecoverRestart` mirroring `ReconcileDispatch` EXACTLY, a `run_recover_restart` fn mirroring `run_reconcile_dispatch` EXACTLY (exit 0 clean / 2 needs-attention / 1 infra; config-load→exit 2), and ONE additive call site at the top of `run_dispatch_once`'s `rt.block_on` body (BEFORE `dispatch_once_reconciled`). dispatch.rs/daemon.rs stay byte-unchanged.

**Step 6.1 — Failing CLI tests FIRST.** Append to `crates/master/tests/cli.rs` (after the existing reconcile-dispatch block ending at cli.rs:1901). Mirror cli.rs:1757-1901 exactly (the same `install_fake_gh` helper, config YAML, and DB-seed idiom — `install_fake_gh` is already defined in cli.rs:1728, reuse it):

```rust
// ===== Issue 73 Task 6: recover-restart CLI exit-code tests =====

#[test]
fn recover_restart_infra_error_on_missing_db_exits_1() {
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
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "recover-restart",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "DB open error ⇒ infra exit 1");
}

#[test]
fn recover_restart_clean_pass_exits_0() {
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
    // Empty migrated DB (no non-terminal jobs) ⇒ clean pass ⇒ exit 0.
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
            "recover-restart",
            "--repo-path",
            repo_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "clean pass ⇒ exit 0");
}

#[test]
fn recover_restart_needs_attention_exits_2() {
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
    // An `executing` prior job ⇒ #72 Blocked ⇒ #73 LeaveAsIs
    // (jobs.state UNCHANGED — #73 never writes the #71-illegal
    // *->blocked) but `needs_attention` is still incremented for the
    // #72 Blocked decision ⇒ CLI exit 2 (#72 has also already recorded
    // the reconciliation row).
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let url = format!("sqlite://{}", db.display());
        let store = overmind::state::StateStore::open(&url).await.unwrap();
        store
            .claim_job(&overmind::state::JobRow {
                job_id: "job-991".into(),
                attempt_id: "job-991-1".into(),
                issue_number: 991,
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
                branch_name: Some("overmind/issue-991".into()),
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
            "recover-restart",
            "--repo-path",
            repo_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "a recovered needs-attention job ⇒ exit 2"
    );
}
```

**Step 6.2 — Run failing.**
```bash
cargo test -p overmind --test cli recover_restart 2>&1 | tail -10
```
Expected: clap rejects the unknown `recover-restart` subcommand → the processes exit with code 2 for ALL three (clap's unknown-subcommand exit), so `recover_restart_infra_error_on_missing_db_exits_1` and `recover_restart_clean_pass_exits_0` FAIL (got 2, want 1/0). RED.

**Step 6.3 — Implementation: clap variant.** In `crates/master/src/main.rs`, add a new variant to `enum Commands` immediately AFTER the `ReconcileDispatch { … }` variant (after main.rs:261, before the `AccountDisable` doc-comment at main.rs:262):

```rust
    /// Phase 2c (#73): master restart recovery — run a reconciliation
    /// pass over every non-terminal job BEFORE normal dispatch and APPLY
    /// the safe durable next state (the APPLY delta over #72's
    /// decide+gate). Reuses #72's `reconcile_before_dispatch`; NEVER
    /// creates a PR, acquires a lease, or starts a worker; validates
    /// every transition via #71 `try_transition` + `assert_forward_stage`
    /// (no arbitrary DAG). Exit 0 on a clean pass, 2 on a pass that
    /// recovered any pending_attach/failed/blocked job needing operator
    /// attention (OR a bad config — the codebase config-class exit-2
    /// convention), 1 on a runtime/DB/slug infra error.
    RecoverRestart {
        /// Prepared local repo (used to resolve the GitHub repo slug for
        /// the bounded duplicate-PR lookup on ambiguous evidence).
        #[arg(long, value_name = "PATH", default_value = ".")]
        repo_path: std::path::PathBuf,
    },
```

Add the dispatch arm immediately AFTER the `ReconcileDispatch` arm (after main.rs:367, before the `AccountDisable` arm at main.rs:368):

```rust
        Some(Commands::RecoverRestart { repo_path }) => {
            run_recover_restart(&cli.config, &repo_path)
        }
```

**Step 6.4 — Implementation: `run_recover_restart` fn.** Add it immediately AFTER `run_reconcile_dispatch` ends (after main.rs:1289, before `fn run_claim_issue` at main.rs:1291), mirroring `run_reconcile_dispatch`'s scaffolding EXACTLY:

```rust
fn run_recover_restart(
    config_path: &std::path::Path,
    repo_path: &std::path::Path,
) -> ExitCode {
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
        let repo = match overmind::workpad::GhWorkpadStore::from_repo_path(repo_path) {
            Ok(w) => w.slug().to_string(),
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "recover-restart: resolving repo slug failed: {e:#}"
                );
                return ExitCode::from(1);
            }
        };
        let workpad = overmind::workpad::GhWorkpadStore::for_repo(repo.clone());
        let gh = overmind::reconcile_guard::GhBoundedPrLookup { repo };
        let now = overmind::protocol::now_rfc3339();
        match overmind::restart_recovery::recover_on_restart(&state, &workpad, &gh, &now).await {
            Ok(report) => {
                let summary = format!(
                    "recover-restart: {} non-terminal job(s) — left_as_is={} \
                     pending={} pr_opened={} failed={} \
                     already_recovered={} needs_attention={}",
                    report.total,
                    report.left_as_is,
                    report.moved_to_pending,
                    report.moved_to_pr_opened,
                    report.moved_to_failed,
                    report.already_recovered,
                    report.needs_attention,
                );
                for j in &report.jobs {
                    println!(
                        "issue {} job {}: decision={} recovery={:?} {}->{} — {}",
                        j.issue_number,
                        j.job_id,
                        j.decision.as_str(),
                        j.recovery,
                        j.from_state,
                        j.to_state,
                        j.rationale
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
                let _ = writeln!(io::stderr(), "recover-restart failed: {e:#}");
                ExitCode::from(1)
            }
        }
    })
}
```

**Step 6.5 — Implementation: the D6 "before normal dispatch" call site.** In `run_dispatch_once` (main.rs:1148-1206), inside `rt.block_on(async move { … })`, AFTER the `let gh = overmind::reconcile_guard::GhBoundedPrLookup { repo: repo.clone() };` line (main.rs:1185) and BEFORE `let source = overmind::dispatch::GhReadyCandidateSource { repo };` (main.rs:1186), insert the additive pass call:

```rust
        // Phase 2c (#73): master restart recovery runs BEFORE normal
        // dispatch — a reconciliation pass over every non-terminal job
        // that APPLIES the safe durable next state (nudges resumable
        // rows back to `pending` for the existing #72-guarded dispatch
        // path below). It acquires NO lease and starts NO worker. It is
        // fail-closed: an infra error fails this whole round BEFORE any
        // dispatch (no partial dispatch on a half-recovered DB). Reuses
        // the already-built `state`/`workpad`/`gh` bindings (all are
        // borrowed, not moved, at this point — `source` moves `repo`
        // only below).
        //
        // NB: dispatch is CLI/scheduler-invoked (overmind has no
        // persistent daemon dispatch-loop), so there is no single
        // "startup moment" — this recovery pass runs before EVERY
        // `dispatch-once` BY DESIGN (continuous self-heal, not a
        // one-shot restart hook). That is safe and cheap because the
        // pass is IDEMPOTENT: with nothing to recover it is a fast
        // no-op (mostly `LeaveAsIs`/`AlreadyRecovered`, zero writes),
        // and the bounded `gh` lookup inside #72 is ambiguity-gated so
        // a clean non-terminal set stays DB-only.
        let recovery_now = overmind::protocol::now_rfc3339();
        if let Err(e) =
            overmind::restart_recovery::recover_on_restart(&state, &workpad, &gh, &recovery_now)
                .await
        {
            let _ = writeln!(
                io::stderr(),
                "dispatch-once: restart recovery pass failed: {e:#}"
            );
            return ExitCode::from(1);
        }
```

This is the minimal additive wiring: `state`, `workpad`, `gh` are already constructed by `run_dispatch_once` for `dispatch_once_reconciled`; the pass reuses them and runs before `dispatch_once_reconciled` on EVERY `dispatch-once` invocation (the CLI/scheduler model has no persistent startup moment — this is a continuous, idempotent self-heal pass, a fast no-op when there is nothing to recover, NOT a one-shot restart hook; the every-tick framing is by-design and was reviewed as a known characteristic, not a defect — a durable-state throttle was deliberately declined since it could skip recovery exactly when a crash needs it). `dispatch.rs::dispatch_once_reconciled` and `dispatch.rs::dispatch_once` stay byte-unchanged; `daemon.rs` stays byte-unchanged (it has no dispatch loop — dispatch is CLI-driven).

**Step 6.6 — Run green + lint.**
```bash
cargo test -p overmind --test cli recover_restart 2>&1 | tail -5
cargo test -p overmind --test cli reconcile_dispatch 2>&1 | tail -5
cargo test -p overmind --test dispatch_lifecycle 2>&1 | tail -5
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -3
```
Expected: `recover_restart` → `test result: ok. 3 passed`; `reconcile_dispatch` still `ok. 3 passed` (verb unchanged); `dispatch_lifecycle` still green (the additive recovery pass over a clean fresh-issue DB classifies Proceed → LeaveAsIs → zero state writes, so #62/#72 dispatch behaviour is unchanged); fmt + clippy clean.

**Commit**: `Issue 73: recover-restart CLI verb + run_dispatch_once before-dispatch wiring`

Expected suite delta after T6: **+3** (693 passed, 1 ignored, 0 failed).

---

### T7 — CONTEXT.md glossary term "Master Restart Recovery"

**Goal**: D8 — one new glossary term anchored immediately AFTER the "Reconciliation-First Dispatch Guard" term.

**Step 7.1 — Failing guard test.** There is no existing CONTEXT.md term test; add a focused one to `crates/master/tests/docs.rs` (currently 27 lines; append a second test):

```rust
#[test]
fn context_defines_master_restart_recovery_after_dispatch_guard() {
    let s = std::fs::read_to_string("../../CONTEXT.md")
        .expect("CONTEXT.md must be readable from the master test cwd");
    let guard = s
        .find("**Reconciliation-First Dispatch Guard**:")
        .expect("the #72 term must exist");
    let restart = s
        .find("**Master Restart Recovery**:")
        .expect("the #73 term must exist");
    let liveness = s
        .find("**Workpad Liveness Exposure**:")
        .expect("the next term must exist");
    assert!(
        guard < restart && restart < liveness,
        "Master Restart Recovery must sit AFTER the #72 guard term and \
         BEFORE Workpad Liveness Exposure (guard={guard} restart={restart} \
         liveness={liveness})"
    );
    let body = &s[restart..liveness];
    for needle in [
        "#73",
        "reconcile_before_dispatch",
        "list_non_terminal_jobs",
        "try_transition",
        "assert_forward_stage",
        "NEVER creates a PR",
    ] {
        assert!(
            body.contains(needle),
            "the #73 term body must mention {needle:?}; body:\n{body}"
        );
    }
}
```

**Step 7.2 — Run failing.**
```bash
cargo test -p overmind --test docs context_defines_master_restart_recovery 2>&1 | tail -8
```
Expected: panic `the #73 term must exist` (CONTEXT.md has no such term yet). RED.

**Step 7.3 — Edit CONTEXT.md.** Insert, immediately AFTER line 181 (`_Avoid_: duplicate-dispatch guard, claim guard, reconciliation pass, recovery executor, workpad reconciler`) and BEFORE the existing blank line 182, the following block (a leading blank line, the term, body, `_Avoid_:`):

```
**Master Restart Recovery**:
The master-owned STARTUP recovery pass (`restart_recovery` module, Issue #73) — the APPLY delta over the #72 **Reconciliation-First Dispatch Guard** (which only DECIDES + GATES at dispatch). Run BEFORE normal dispatch (an additive call at the top of `run_dispatch_once`, and the additive `recover-restart` CLI verb), it enumerates every non-terminal job via the ADDITIVE `state::list_non_terminal_jobs` read (terminal = `done`/`failed`; everything else incl. `pending`/`claimed`/`planning`/`executing`/`verifying`/`reviewable`/`pr_opened`/`blocked`), reuses #72's `reconcile_before_dispatch` VERBATIM for the decision (no duplicate evidence-read / classify / sanitized decision-record), then APPLIES the safe durable next `jobs.state` via `set_job_state`: `proceed` → leave as-is; `resume`/`requeue` → a resumable `pending` (the existing #72-guarded dispatch picks it up — the pass acquires NO lease, starts NO worker); `done` → `pr_opened` (NEVER creates a PR — the pass calls NO PR-creation path); `pending_attach`/`blocked` → the durable `jobs.state` is LEFT UNCHANGED (#71's `Pending->Blocked`/`Ambiguous->Blocked` are ILLEGAL non-terminal transitions, so #73 must NOT write `blocked`; the AC4 operator-attention signal is the report's `needs_attention` counter + per-job operator-guidance rationale PLUS #72's already-recorded `reconciliation_state` + `reconciliation_decisions` row); `failed` → `failed` (UNREACHABLE in practice — `list_non_terminal_jobs` excludes `failed`; kept for `map_recovery` unit completeness only). Every applied transition is VALIDATED through #71 `JobClaimState::try_transition` (reject impossible/terminal/duplicate transitions — fail-closed, loud) and `assert_forward_stage` (NEVER move the `stage` backward; the recovered job re-enters the FIXED Plan -> Execute -> Verify exactly where it was interrupted — no arbitrary DAG). AC5: before a resume/requeue flip it consults `job_has_active_lease` + `active_cooldown_for` (`JobRow.account`) and, when a lease/cooldown is active, leaves the job as-is rather than flipping it to an immediately-redispatchable state (double-run guard). Idempotent: a benign #71 rejection on an already-recovered job is swallowed as "already recovered"; an #71-impossible transition from a non-terminal source (the crash shape: a `pending` DB row with no PR whose Workpad already flipped to `PrOpened` — #72 `Done` → `ToPrOpened` → the illegal non-terminal `Pending->PrOpened`) is degraded PER-JOB into an operator-attention report item (`needs_attention++`, durable `jobs.state` LEFT UNCHANGED, the pass CONTINUES — one crash-shaped job never starves recovery of the rest); only a genuine INFRA error (DB enumerate / reconcile / set_job_state) aborts the whole pass loudly. It produces a typed `RestartRecoveryReport` (per-job decision/recovery/from->to/rationale + aggregate counts); the CLI exits 2 when any pending_attach/failed/blocked job needs operator attention. It DECIDES + APPLIES durable job state only — it executes NO worker/lane recovery (#74), NO stage-output trust classification (#75), and never writes/corrects the GitHub **Overmind Workpad** (that stays #76 / #42-family). state.rs is ADDITIVE-only here (exactly the one `list_non_terminal_jobs` read); `reconcile_guard.rs`/`reconciliation.rs` are byte-frozen.
_Avoid_: dispatch guard, reconciliation guard, workpad reconciler, worker recovery, stale-job auto-restart
```

(So lines become: 181 `_Avoid_: duplicate-dispatch guard…`, 182 blank, 183 `**Master Restart Recovery**:`, … `_Avoid_: dispatch guard…`, then blank, then `**Workpad Liveness Exposure**:`.)

**Step 7.4 — Run green + non-regression.**
```bash
cargo test -p overmind --test docs 2>&1 | tail -5
```
Expected: `test result: ok. 2 passed; 0 failed` (the existing `brainstorming_phase_1_references_verify` + the new term test).

**Commit**: `Issue 73: CONTEXT.md — Master Restart Recovery glossary term (D8)`

Expected suite delta after T7: **+1** (694 passed, 1 ignored, 0 failed).

---

### T8 — slice73_e2e.sh + plan==code sync + full workspace gate

**Goal**: D7 — `scripts/test/slice73_e2e.sh` mirroring slice72_e2e.sh idiom byte-for-byte where applicable; the direct (NOT transitively-chained) Phase-2a/2b/#71/#72 non-regression; the freeze + state.rs ADDITIVE-only assertions; shellcheck-clean. Then the full workspace gate + a plan==code sanity confirmation.

**Step 8.1 — Write `scripts/test/slice73_e2e.sh`.** Create the file:

```bash
#!/usr/bin/env bash
# Issue 73 (Phase 2c / Slice 3) — Master restart recovery smoke.
# Additive: a new restart_recovery module (pure core + async pass) + an
# ADDITIVE state.rs read (list_non_terminal_jobs) + a recover-restart CLI
# verb + a run_dispatch_once before-dispatch call site + one CONTEXT term.
# dispatch_guard/plan_gate/workpad/reconciliation/reconcile_guard are
# byte-frozen; state.rs is ADDITIVE-only (NOT byte-frozen — #73
# legitimately adds the ONE list read #72 lacked, the same supersession
# precedent as slice64->#72 dispatch.rs).
#
# AC1: master startup runs a reconciliation pass over non-terminal jobs
#   before normal dispatch.
# AC2: active jobs with consistent durable evidence -> resumable/pending/
#   done/failed per typed reconciliation outcomes.
# AC3: open-PR evidence -> pr_opened/done with NO new PR.
# AC4: missing/conflicting Workpad/DB/stage -> #72 pending_attach/blocked
#   decision; #73 LEAVES jobs.state UNCHANGED (#71's *->blocked is an
#   illegal non-terminal transition) and surfaces operator attention via
#   the report needs_attention + per-job rationale + #72's
#   already-recorded reconciliation row; the CLI exits 2.
# AC5: account cooldown + lease state respected on resume/requeue.
# AC6: recovered jobs still continue the FIXED Plan -> Execute -> Verify.
# AC7: tests simulate shutdown between stages, after PR creation, and
#   during an ambiguous GitHub update.
#
# Deterministic offline harness — completes in seconds. Wall-clock guard
# < 12 min. Opt-in: OVERMIND_E2E=1; self-skips.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice73_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice73_e2e] $*"; }
fail() { echo "[slice73_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice73_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
START_EPOCH="$(date +%s)"

# --- AC2-AC6: the restart_recovery module unit tests (map_recovery D4/D5
# precedence, apply_one #71 try_transition/assert_forward_stage guards,
# fail-closed loud impossible transition, idempotence, the
# recover_on_restart orchestrator over a real temp StateStore).
if ! ( cd "$ROOT" && cargo test -p overmind restart_recovery >/dev/null 2>&1 ); then
  fail "restart_recovery unit + orchestrator tests failed (AC2-AC6)"
fi
ok "AC2-AC6 restart_recovery pure core + apply guards + orchestrator green"

# --- D2: the ADDITIVE list_non_terminal_jobs state.rs read unit tests.
if ! ( cd "$ROOT" && cargo test -p overmind --lib state::recon_tests::list_non_terminal_jobs >/dev/null 2>&1 ); then
  fail "state::list_non_terminal_jobs additive read tests failed (D2)"
fi
ok "D2 state.rs additive list_non_terminal_jobs read green"

# --- AC1/AC3/AC4/AC6/AC7: the master-shutdown integration scenarios
# (between stages -> resumable & stage preserved; after PR -> pr_opened &
# NO duplicate PR; ambiguous GH -> jobs.state LEFT UNCHANGED for operator
# attach [#71 *->blocked is illegal], needs_attention + rationale +
# #72's recorded reconciliation row carry AC4; fixed
# Plan->Execute->Verify preserved).
if ! ( cd "$ROOT" && cargo test -p overmind --test restart_recovery_lifecycle >/dev/null 2>&1 ); then
  fail "restart_recovery_lifecycle AC7 shutdown scenarios failed (AC1/AC3/AC4/AC6/AC7)"
fi
ok "AC1/AC3/AC4/AC6/AC7 master-shutdown integration scenarios green"

# --- AC1/D6 (CLI): the recover-restart verb exit codes (0 clean / 2
# needs-attention / 1 infra) — and the #72 reconcile-dispatch verb is
# UNCHANGED (regression guard for the shared main.rs).
if ! ( cd "$ROOT" && cargo test -p overmind --test cli recover_restart >/dev/null 2>&1 ); then
  fail "recover-restart CLI exit-code tests failed (AC1/D6)"
fi
if ! ( cd "$ROOT" && cargo test -p overmind --test cli reconcile_dispatch >/dev/null 2>&1 ); then
  fail "#72 reconcile-dispatch CLI regressed (shared main.rs)"
fi
ok "recover-restart 0/2/1 exit convention green; #72 reconcile-dispatch unchanged"

# --- AC4 (explicit): a #72 pending_attach/blocked decision must LEAVE
# the durable jobs.state UNCHANGED (#71's *->blocked is an illegal
# non-terminal transition — #73 never writes it) AND still surface
# operator attention via the report needs_attention (CLI exit 2). The
# integration test asserts the durable row stays "pending"; the CLI
# test asserts the exit-2 operator-attention code. Pin both by name so
# this AC4 invariant is an explicit smoke gate (NOT a jobs.state=blocked
# write).
if ! ( cd "$ROOT" && cargo test -p overmind --test restart_recovery_lifecycle \
    shutdown_during_ambiguous_github_update_is_left_for_attach_with_guidance >/dev/null 2>&1 ); then
  fail "AC4: ambiguous-evidence job must be LEFT UNCHANGED (jobs.state stays pending, NOT blocked)"
fi
if ! ( cd "$ROOT" && cargo test -p overmind --test cli recover_restart_needs_attention_exits_2 >/dev/null 2>&1 ); then
  fail "AC4: a needs-attention pass must still exit 2 (operator-attention code)"
fi
ok "AC4 durable jobs.state UNCHANGED for pending_attach/blocked + pass still exits 2 (operator attention)"

# --- D8: the CONTEXT.md Master Restart Recovery glossary term guard.
if ! ( cd "$ROOT" && cargo test -p overmind --test docs >/dev/null 2>&1 ); then
  fail "CONTEXT.md Master Restart Recovery term guard failed (D8)"
fi
ok "D8 CONTEXT.md Master Restart Recovery term anchored after #72 term"

# --- Freeze: the FIVE named files MUST be byte-unchanged vs origin/main
# (#51 claim-time guard + plan_gate + workpad + #71 reconciliation + #72
# reconcile_guard). #73 only READs/`use`s them.
CHANGED="$(git -C "$ROOT" diff --stat origin/main -- \
  crates/master/src/dispatch_guard.rs \
  crates/master/src/plan_gate.rs \
  crates/master/src/workpad.rs \
  crates/master/src/reconciliation.rs \
  crates/master/src/reconcile_guard.rs)"
[[ -z "$CHANGED" ]] || fail "freeze breach (dispatch_guard/plan_gate/workpad/reconciliation/reconcile_guard changed): $CHANGED"
ok "freeze dispatch_guard.rs/plan_gate.rs/workpad.rs/reconciliation.rs/reconcile_guard.rs byte-unchanged"

# --- state.rs is ADDITIVE-only (NOT byte-frozen): #73 legitimately adds
# the ONE list_non_terminal_jobs read #72 lacked (slice72_e2e byte-froze
# state.rs only because #72 READ via existing methods; #73's issue
# explicitly requires inspecting durable jobs and there was no list API
# — the same supersession precedent as slice64->#72 dispatch.rs). The
# assertion: NO destructive change, NO jobs ALTER, NO migration-tuple
# renumber, NO JobRow struct change (mirrors slice71_e2e:72-76).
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

# --- Phase-2a/2b/#71/#72 non-regression. NOTE: slice73 does NOT
# transitively chain slice72_e2e, because slice72_e2e's blanket
# `git diff origin/main -- crates/master/src/state.rs` byte-freeze (a
# #72 scope boundary) is SUPERSEDED by #73's legitimate ADDITIVE
# `list_non_terminal_jobs` read (the AC1/AC2 deliverable — the issue
# requires inspecting durable jobs and #72 left no list API). This is
# the exact precedent slice72_e2e itself documented: it does not chain
# slice71_e2e (whose chained slice64_e2e dispatch.rs byte-freeze is
# superseded by #72's additive dispatch_once_reconciled) — it re-runs
# the intervening suites DIRECTLY and chains ONLY the authoritative
# Phase-2a behavioral gate slice51_e2e (no freeze). We apply that
# documented pattern at the #73 layer. #73's OWN scope boundary is
# enforced above (the five files byte-unchanged; state.rs additive-only).
#
# (a) #71 reconciliation substrate + the v8 migration & v7->v8 compat,
# run directly.
if ! ( cd "$ROOT" && cargo test -p overmind reconciliation >/dev/null 2>&1 ); then
  fail "#71 reconciliation substrate regressed (AC7)"
fi
if ! ( cd "$ROOT" && \
    cargo test -p overmind --lib state::v3_tests::migration_v8_creates_reconciliation_schema_additively >/dev/null 2>&1 && \
    cargo test -p overmind --lib state::v3_tests::v7_db_with_phase2_rows_upgrades_to_v8_preserving_all_rows >/dev/null 2>&1 ); then
  fail "#71 v8 migration / v7->v8 compat regressed (AC7)"
fi
ok "AC7 #71 reconciliation substrate + v8 migration/compat green"

# (b) #72 reconcile_guard substrate, run directly (its own scope — zero
# state.rs conflict: it READs state.rs which #73 only ADDS to).
if ! ( cd "$ROOT" && cargo test -p overmind reconcile_guard >/dev/null 2>&1 ); then
  fail "#72 reconcile_guard substrate regressed (AC7)"
fi
ok "AC7 #72 reconcile_guard classify + bounded-gh + persistence green"

# (c) Phase-2b #62/#63/#64 + #72 dispatch integration, run directly
# (dispatch_lifecycle includes #72's dispatch_once_reconciled gate +
# the additive #73 before-dispatch pass over a clean DB is a no-op).
if ! ( cd "$ROOT" && \
    cargo test -p overmind --test dispatch_lifecycle >/dev/null 2>&1 && \
    cargo test -p overmind --test handoff_lifecycle >/dev/null 2>&1 && \
    cargo test -p overmind --test all_cooldown_lifecycle >/dev/null 2>&1 ); then
  fail "Phase-2b #62/#63/#64 + #72 dispatch integration regressed (AC7)"
fi
ok "AC7 Phase-2b/#72 integration suites green (direct)"

# (d) Phase-2a authoritative gate: slice51_e2e is the canonical
# reviewable-PR + dispatch-guard behavioral smoke (the exact gate
# slice72_e2e chains; pure behavioral, no freeze).
if ! ( cd "$ROOT" && OVERMIND_E2E=1 bash scripts/test/slice51_e2e.sh >/dev/null 2>&1 ); then
  fail "slice51_e2e (Phase-2a reviewable-PR + dispatch-guard) regressed (AC7)"
fi
ok "AC7 Phase-2a slice51_e2e still green (reviewable-PR + dispatch-guard preserved)"

ELAPSED=$(( $(date +%s) - START_EPOCH ))
(( ELAPSED < 720 )) || fail "wall clock ${ELAPSED}s exceeded 12 min sanity guard"
log "elapsed ${ELAPSED}s (< 12 min sanity guard)"
echo "[slice73_e2e] ALL OK"
```

**Step 8.2 — Make executable + shellcheck.**
```bash
chmod +x /home/cisco/overmind/.claude/worktrees/issue-73-master-restart-recovery/scripts/test/slice73_e2e.sh
shellcheck /home/cisco/overmind/.claude/worktrees/issue-73-master-restart-recovery/scripts/test/slice73_e2e.sh && echo SHELLCHECK_CLEAN
```
Expected: `SHELLCHECK_CLEAN` (no output from shellcheck; exit 0). slice72_e2e.sh passes shellcheck with this exact idiom, so this mirror does too.

**Step 8.3 — Run the self-skip + the real smoke.**
```bash
bash /home/cisco/overmind/.claude/worktrees/issue-73-master-restart-recovery/scripts/test/slice73_e2e.sh
OVERMIND_E2E=1 bash /home/cisco/overmind/.claude/worktrees/issue-73-master-restart-recovery/scripts/test/slice73_e2e.sh 2>&1 | tail -25
```
Expected: first run prints `slice73_e2e: skipped (set OVERMIND_E2E=1 to run)` and exits 0. Second run ends with `[slice73_e2e] ALL OK` and exits 0 (every `ok` line printed, `elapsed Ns (< 12 min sanity guard)`).

**Step 8.4 — Full workspace gate.**
```bash
cd /home/cisco/overmind/.claude/worktrees/issue-73-master-restart-recovery
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -3
cargo test --workspace 2>&1 | tail -3
```
Expected: fmt prints nothing; clippy ends `Finished` with no warnings; `cargo test --workspace` reports the new baseline **694 passed, 1 ignored, 0 failed** (668 + 1 T1 + 8 T2 + 2 T3 + 7 T4 + 4 T5 + 3 T6 + 1 T7 = 694; T8 adds no Rust unit tests, only the shell smoke). If ONLY `heartbeat_db.rs::run_reaper_ticks_at_configured_interval` fails, re-run it singly (known flake — `cargo test -p overmind --test heartbeat_db run_reaper_ticks_at_configured_interval`); a second green run is NOT a regression.

**Step 8.5 — plan==code sync confirmation.** Manually diff this plan's code blocks against the committed implementation (the slice72 Task 8 "plan==code sync" convention — there is no automated test for it). Confirm: every `pub fn`/`pub struct`/`enum` signature in the plan matches the committed source byte-for-byte; the `lib.rs` line is exactly between `registry` and `stage`; the CONTEXT.md term is between the #72 term and Workpad Liveness Exposure; `git diff --stat origin/main` shows ONLY: `lib.rs` (1 line), `restart_recovery.rs` (new), `state.rs` (additive), `main.rs` (additive), `tests/restart_recovery_lifecycle.rs` (new), `tests/cli.rs` (additive), `tests/docs.rs` (additive), `CONTEXT.md` (additive), `scripts/test/slice73_e2e.sh` (new), and this plan file — and that `dispatch_guard.rs/plan_gate.rs/workpad.rs/reconciliation.rs/reconcile_guard.rs/dispatch.rs/daemon.rs` are NOT in the diff.

**Commit**: `Issue 73: slice73_e2e smoke + Phase-2a/2b/#71/#72 direct non-regression + plan sync`

Expected suite delta after T8: **+0** (694 passed, 1 ignored, 0 failed — the final state).

---

## Self-Review

### Spec-coverage table — every AC + every D mapped to tasks

| Requirement | Where implemented | Where tested |
|---|---|---|
| **AC1** master startup runs a reconciliation pass over non-terminal jobs before normal dispatch | T4 `recover_on_restart` (enumerate via `list_non_terminal_jobs`); T6 D6 call site at top of `run_dispatch_once` before `dispatch_once_reconciled` + `recover-restart` verb | T4 `recover_on_restart_empty_db_is_clean_zero_report`; T5 `shutdown_*`; T6 `recover_restart_clean_pass_exits_0`; T8 slice73 step (a)/(CLI) |
| **AC2** active jobs with consistent durable evidence → resumable/pending/done/failed per typed outcomes | T2 `map_recovery` (D4 decision→target); T4 applies via `set_job_state` | T2 `map_recovery_d4_decision_to_target`; T4 `recover_between_stages_*`/`recover_after_pr_creation_*`; T5 (i)/(ii) |
| **AC3** open-PR evidence → pr_opened/done with NO new PR | T2 `Done→ToPrOpened`; T4 calls NO PR path; `apply_one` via #71 | T4 `recover_after_pr_creation_marks_pr_opened_no_duplicate_pr`; T5 `shutdown_after_pr_creation_marks_pr_opened_no_duplicate_pr` (asserts gh-call-count==0, pr_number untouched) |
| **AC4** missing/conflicting evidence → a precise operator-guidance outcome (NOT a whole-pass abort); durable `jobs.state` LEFT UNCHANGED (#71's `*->blocked`/non-terminal `Pending->PrOpened` are illegal transitions) — AC4 signal = report `needs_attention` + per-job operator-guidance rationale + #72's already-recorded `reconciliation_state`/`reconciliation_decisions` row | T2 `PendingAttach`/`Blocked` → `LeaveAsIs`; T4 increments `needs_attention` + prefixes operator-guidance rationale, writes NO `jobs.state`; T4 an #71-impossible transition (e.g. the `pending`(DB,no-PR)+Workpad-`PrOpened`→`Done`→`ToPrOpened`→illegal `Pending->PrOpened` crash shape) is degraded PER-JOB (`needs_attention++`, `jobs.state` unchanged, the pass CONTINUES — never a whole-pass abort) | T2 `map_recovery_d4_decision_to_target` (PendingAttach/Blocked ⇒ LeaveAsIs); T4 `recover_ambiguous_evidence_is_left_for_attach_with_operator_guidance` (recovery==LeaveAsIs, to_state==from_state=="pending", needs_attention==1, durable row still "pending"); T4 `recover_impossible_transition_is_per_job_attention_not_whole_pass_abort` (the crash-shaped `pending`+Workpad-`PrOpened` job is a per-job operator-attention item — `rep.total==2`, decision==Done, recovery==LeaveAsIs, durable row still "pending", `needs_attention==1` — and the second clean job is STILL recovered: the pass was NOT aborted); T5 `shutdown_during_ambiguous_github_update_is_left_for_attach_with_guidance`; T8 explicit AC4 smoke (durable row UNCHANGED + exit 2) |
| **AC5** account cooldown + lease respected on resume/requeue (an active lease/cooldown ⇒ leave as-is, NOT flipped to a redispatchable state) | T2 `map_recovery` D5 wait override (Resume/Requeue ⇒ LeaveAsIs when blocked); T4 `job_has_active_lease` + `active_cooldown_for` reads only — never acquires/clears | T2 `map_recovery_d5_lease_or_cooldown_wait_keeps_resume_requeue_as_is`; T4 `recover_d5_active_lease_keeps_resume_as_is_no_double_run` (active lease ⇒ #72 Blocked ⇒ recovery==LeaveAsIs, durable row stays "pending", needs_attention==1) |
| **AC6** recovered jobs still continue fixed Plan→Execute→Verify (no arbitrary DAG) | T2 `apply_one` `assert_forward_stage` same-stage validation; T4 passes `job.stage` unchanged to `set_job_state` | T2 `apply_one_unknown_stage_is_loud_fail_closed`; T4 `recover_between_stages_*` (stage preserved); T5 `recovered_jobs_keep_fixed_plan_execute_verify_stage` |
| **AC7** smoke/unit tests simulate shutdown between stages / after PR / ambiguous GH | T5 integration file; T8 slice73_e2e.sh | T5 three `shutdown_*` tests; T8 slice73 step (AC7 integration) |
| **D1** new `restart_recovery.rs` pure core + thin async orchestrator; `lib.rs` reg alphabetical; frozen files unchanged | T1 module+lib.rs; T2 pure core; T4 orchestrator | T1 freeze baseline check; T8 freeze assertion (5 files byte-unchanged) |
| **D2** additive `list_non_terminal_jobs` reusing `find_job_by_issue` mapping; no schema/migration/JobRow/claim_job change | T3 | T3 `list_non_terminal_jobs_*` (2 tests); T8 state.rs ADDITIVE-only assertion |
| **D3** reuse #72 `reconcile_before_dispatch` verbatim — no duplicate read/classify/record | T4 calls `reconcile_guard::reconcile_before_dispatch` | T4 orchestrator tests (decision matches #72 classification); T8 #72 reconcile_guard direct non-regression |
| **D4** decision → durable next state map, validated via #71 try_transition + assert_forward_stage; idempotent | T2 `map_recovery` + `apply_one`; T4 apply + swallow AlreadyRecovered / degrade an #71-impossible transition PER-JOB (operator-attention item, `jobs.state` unchanged, pass continues) — only a genuine INFRA error aborts | T2 `apply_one_*` (6 tests); T4 `recover_is_idempotent_second_pass_is_safe_noop`; T4 `recover_impossible_transition_is_per_job_attention_not_whole_pass_abort` (per-job degradation, pass not aborted) |
| **D5** consult lease/cooldown before resume/requeue; never acquire lease/clear cooldown/start worker | T2 D5 override; T4 lease+cooldown reads only | T2 D5 test; T4 D5 lease test; T5 (i) asserts 0 leases acquired |
| **D6** entry point `recover_on_restart` → typed `RestartRecoveryReport`; CLI `recover-restart` verb (0/2/1); before-dispatch call site | T1 report types; T4 fn; T6 clap variant + `run_recover_restart` + `run_dispatch_once` wiring | T1 type test; T4 report assertions; T6 3 CLI exit-code tests |
| **D7** `slice73_e2e.sh` mirrors slice72 idiom; direct (not transitive) non-regression; freeze + state additive assertions; shellcheck-clean | T8 | T8 steps 8.2/8.3 (shellcheck + self-skip + real run) |
| **D8** freeze summary + one CONTEXT.md term after #72 term | T7 CONTEXT.md edit | T7 `context_defines_master_restart_recovery_after_dispatch_guard`; T8 slice73 D8 step |

Every AC1–AC7 and D1–D8 is implemented AND tested. No requirement is unmapped. NB on AC4: a #72 `pending_attach`/`blocked` decision maps to `RecoveryAction73::LeaveAsIs` — #73 does NOT mutate `jobs.state` (writing `blocked` would be an #71-illegal `Pending->Blocked`/`Ambiguous->Blocked` non-terminal transition). And if a crash-shaped job DOES reach `apply_one` as an #71-impossible transition (the canonical case: a `pending` DB row with NO pr_number whose Workpad already flipped to `PrOpened` — #72 returns `Done`, the orchestrator maps `ToPrOpened`, and `apply_one("pending", has_pr=false, ToPrOpened)` is the #71-illegal non-terminal `Pending->PrOpened`), `recover_on_restart` degrades it PER-JOB: it emits an operator-attention `RecoveredJob` with the durable `jobs.state` LEFT UNCHANGED (no bad write), increments `needs_attention`, and the pass CONTINUES — one crash-shaped job NEVER starves recovery of the rest, and there is NO whole-pass abort (only a genuine INFRA error on the DB enumerate / reconcile / set_job_state call still aborts loudly via `?`). The AC4 durable operator-attention signal is the `RestartRecoveryReport.needs_attention` counter + the per-job operator-guidance rationale PLUS #72's `reconcile_before_dispatch` already-recorded `reconciliation_state` + `reconciliation_decisions` row — verified by T2 (`PendingAttach`/`Blocked` ⇒ `LeaveAsIs`), the T4/T5 `*_is_left_for_attach_*` tests (`recovery==LeaveAsIs`, `to_state==from_state`, durable row still `"pending"`, `needs_attention==1`), T4 `recover_impossible_transition_is_per_job_attention_not_whole_pass_abort` (the crash-shaped per-job degradation — the pass continues and the second clean job is still recovered), and the explicit T8 AC4 smoke gate (durable row UNCHANGED + CLI still exits 2). The `RecoveryAction73` variant set is exactly `{ LeaveAsIs, ToPending, ToPrOpened, ToFailed }` (NO `ToBlocked`); `ToFailed` is unreachable via `recover_on_restart` (failed jobs excluded by `list_non_terminal_jobs`) and exists only for `map_recovery` unit completeness.

### Placeholder scan
Searched this plan for `TBD`, `similar to`, `add error handling`, `...`, `etc.`, `<your`, `FIXME`, `TODO` in code blocks: NONE present. Every code step is complete real Rust/SQL/bash. The single deferred detail is explicitly flagged (T4 Step 4.1's `acquire_stage_attempt_lease`/`LeaseRequest`/`sync_accounts` signatures — now pinned VERBATIM from the live `accounts.rs:341-407`/`state.rs:740-989`/`dispatch_lifecycle.rs:68-284`, with the implementer instructed to re-confirm them against those exact lines before use; a TEST-ONLY fixture, not a placeholder in the production path). This is the correct discipline, not hidden.

### Type-consistency check
- `RecoveredJob.issue_number: i64` ⟷ `JobRow.issue_number: i64` (state.rs:108) — consistent. `recover_on_restart` passes `job.issue_number as u64` to `reconcile_before_dispatch` (whose param is `issue_number: u64`, reconcile_guard.rs:380) — consistent with the same `as u64` cast #72's own orchestrator uses internally.
- `RecoveredJob.decision: ReconciliationDecision` ⟷ `ReconcileOutcome.decision: ReconciliationDecision` (reconcile_guard.rs:65; #71 enum reconciliation.rs:143) — consistent; `Copy` so move-out is fine.
- `RecoveryAction73` is a NEW `restart_recovery`-local enum (named `73`-suffixed) — does NOT shadow #71 `crate::reconciliation::RecoveryAction` (reconciliation.rs:189). The report carries the #71 `decision` AND the #73 `recovery` separately — no type collision. The variant set is EXACTLY `{ LeaveAsIs, ToPending, ToPrOpened, ToFailed }` — there is NO `ToBlocked` (and `RestartRecoveryReport` has NO `moved_to_blocked` field): #71's `Pending->Blocked`/`Ambiguous->Blocked` are illegal non-terminal transitions, so `PendingAttach`/`Blocked` decisions map to `LeaveAsIs` (jobs.state UNCHANGED; AC4 carried by `needs_attention` + rationale + #72's recorded reconciliation row). Every task (T1 type test, T2 `map_recovery`/`apply_one`, T4 orchestrator, T5 integration, T6 CLI summary, T7 CONTEXT term, T8 slice73) references this SAME four-variant set — cross-checked, no drift.
- `apply_one` uses `crate::reconciliation::classify_job` (reconciliation.rs:76, returns `JobClaimState`), `JobClaimState::try_transition` (reconciliation.rs:279, `Result<JobClaimState, InvalidTransition>`), `assert_forward_stage` (reconciliation.rs:347, `Result<(), InvalidTransition>`). `InvalidTransition { from: String, to: String, kind: &'static str }` (reconciliation.rs:233) — `ApplyDecision::ImpossibleTransition { from: String, to: String, kind: &'static str }` matches the moved-out fields exactly.
- `state.set_job_state(&job.job_id, target_state, &job.stage, now)` ⟷ `pub async fn set_job_state(&self, job_id: &str, state: &str, stage: &str, updated_at: &str) -> Result<()>` (state.rs:663) — 4 `&str` args, consistent; passes `&job.stage` (UNCHANGED — preserves stage).
- `state.list_non_terminal_jobs()` returns `Result<Vec<JobRow>>`; `recover_on_restart` iterates `JobRow` and reads `.job_id`/`.issue_number`/`.state`/`.stage`/`.account`/`.pr_number` — all real `JobRow` fields (state.rs:106-124).
- `state.active_cooldown_for(&job.account, now)` ⟷ `pub async fn active_cooldown_for(&self, account_id: &str, now: &str) -> Result<Option<ActiveCooldown>>` (state.rs:1801) — `&job.account: &String→&str`, `.is_some()` on the `Option` — consistent. `job_has_active_lease(&job.job_id)` → `Result<bool>` (state.rs:1555) — consistent.
- CLI: `run_recover_restart(&cli.config, &repo_path) -> ExitCode` mirrors `run_reconcile_dispatch` (main.rs:1208) signature shape; clap `RecoverRestart { repo_path: PathBuf }` mirrors `ReconcileDispatch`'s `repo_path` arg (main.rs:259-260). `report.decision.as_str()` uses #71 `ReconciliationDecision::as_str` (reconciliation.rs:155); `j.recovery` printed via `{:?}` (`RecoveryAction73` derives `Debug`).
- `lib.rs`: `pub mod restart_recovery;` inserted between line 22 `pub mod registry;` and line 23 `pub mod stage;` — verified ASCII-correct (`registry` < `restart_recovery` < `stage`).

All signatures cross-checked against cited file:line. No type drift.

---

## Commit cadence summary
T1…T8 each end in exactly one `Issue 73:`-prefixed commit (8 commits). Each task: RED (failing test + observed failure message) → GREEN (minimal impl) → fmt/clippy → commit. The final state is **694 passed, 1 ignored, 0 failed**; `+1+8+2+7+4+3+1+0` from the 668 baseline.
