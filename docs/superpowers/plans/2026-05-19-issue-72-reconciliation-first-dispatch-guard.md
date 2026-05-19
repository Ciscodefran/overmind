# Reconciliation-First Dispatch Guard (Phase 2c Slice 2) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a reconciliation-first dispatch guard that reads durable evidence, classifies it into a #71 `ReconciliationDecision`, records a sanitized reconciliation decision on conflict, and gates dispatch (via an additive `dispatch_once_reconciled` wrapper, bare `dispatch_once` byte-frozen) BEFORE account-lease/worker allocation so only `Proceed` or `Resume` (the AC1/AC5 resume path) continues; every conflict (`Blocked`/`PendingAttach`/`Failed`/`Done`/`Requeue`) is gated to a `Skip{AmbiguousReconcile}`.

**Architecture:** A new additive module `crates/master/src/reconcile_guard.rs` mirrors #51's pure-classifier + thin-async-orchestrator split and #71's pure-core discipline. A PURE `classify_reconcile` turns a plain `ReconcileEvidence` struct into a `ReconcileOutcome` bundling #71 types via a deterministic fail-closed precedence; an async `reconcile_before_dispatch` reads evidence DB-first (bounded `gh` ONLY on ambiguity per AC4), records a decision via the #71 `state` persistence on any non-`Proceed`/conflict, and returns the outcome. An ADDITIVE `dispatch_once_reconciled` wrapper (bare `dispatch_once` stays byte-frozen; the wrapper mirrors `plan_gate.rs::dispatch_once_with_pending`'s relationship to the frozen `dispatch_once`) calls it for each ready candidate before lease acquisition: `Proceed` or `Resume` continues (the AC1/AC5 resume path — behavior-equivalent to today), every conflict (`Blocked`/`PendingAttach`/`Failed`/`Done`/`Requeue`) is downgraded to a `Skip{AmbiguousReconcile}` through the existing Skip machinery. A read-only `reconcile-dispatch` CLI verb mirrors the #59/#61 diagnostic pattern.

**Tech Stack:** Rust 2021, `tokio` (current-thread in CLI verbs), `rusqlite` via `StateStore`, `async_trait`, `anyhow`, `clap` derive, `serde`, bash + shellcheck for the OVERMIND_E2E-gated e2e.

---

## Design Decisions

**D1 — New module, #51 frozen.** Create `crates/master/src/reconcile_guard.rs`; register `pub mod reconcile_guard;` in `crates/master/src/lib.rs` placed ALPHABETICALLY. The real `lib.rs` has `pub mod protocol;` (line 19) immediately followed by `pub mod reconciliation;` (line 20); `reconcile_guard` < `reconciliation` (they share `reconcil`, then `e`<`i` — '`reconcile_g`' vs '`reconcilia`': at index 8 `e`(0x65) < `i`(0x69)), and `reconcile_guard` > `protocol`. So `pub mod reconcile_guard;` goes on its OWN line between `pub mod protocol;` and `pub mod reconciliation;`. Do NOT modify `dispatch_guard.rs` (#51 claim-time guard stays byte-frozen, the `claim-issue` CLI path is unchanged), `plan_gate.rs`, `workpad.rs`, `reconciliation.rs` (#71 — only `use` its types), or `state.rs` (it holds the `jobs` table / `JobRow` / `claim_job` / migrations the issue forbids touching — #72 only READS via the existing public `StateStore` methods, writes NONE; `state.rs` is on the freeze list, D10/Task 8). Bare `dispatch.rs::dispatch_once` is ALSO byte-frozen (#62-safe). #72 is additive: new `reconcile_guard.rs` + an additive `dispatch_once_reconciled` wrapper inserted in `dispatch.rs` (bare `dispatch_once` byte-unchanged) + an optional read-only CLI verb (and the operator `dispatch-once` CLI re-pointed at the wrapper) + one CONTEXT.md term + one e2e script.

**D2 — Reuse #71's `ReconciliationDecision` as the verdict (AC5 = exact map).** Do NOT create a parallel verdict enum. The guard's outcome bundles #71 types:
```rust
pub struct ReconcileOutcome {
    pub decision: crate::reconciliation::ReconciliationDecision,
    pub recovery: crate::reconciliation::RecoveryAction,
    pub claim_state: crate::reconciliation::JobClaimState,
    pub lane_state: crate::reconciliation::LaneState,
    pub rationale: String,
}
```
`rationale` is operator-safe sanitized text ONLY.

**D3 — Pure classifier + async orchestrator (mirror #51's split + #71's pure-core).**
- `pub struct ReconcileEvidence { pub existing: Option<ExistingJobSnapshot>, pub workpad_state: Option<crate::workpad::WorkpadState>, pub stage_output_status: Option<String>, pub active_lease: bool, pub active_cooldown: bool, pub gh_open_pr: Option<String>, pub blocking_dependency: bool, pub prior_reconcile: Option<PriorReconcileSnapshot> }` — a plain data struct (no I/O). `ExistingJobSnapshot` is the JobRow-derived subset the readers can supply: `{ job_id: String, attempt_id: String, state: String, stage: String, pr_number: Option<String> }`. `PriorReconcileSnapshot` is the `ReconciliationStateRow`-derived subset: `{ claim_state: crate::reconciliation::JobClaimState, lane_state: crate::reconciliation::LaneState, decision: crate::reconciliation::ReconciliationDecision }` (`lane_state` captured so the #71 decision log records the full from→to lane transition — gemini PR#80 G3).
- `pub fn classify_reconcile(ev: &ReconcileEvidence) -> ReconcileOutcome` — PURE, total, no panic, deterministic, fail-closed precedence (D5). Exhaustively unit-testable.
- `pub async fn reconcile_before_dispatch(issue_number: u64, state: &crate::state::StateStore, workpad: &dyn crate::workpad::WorkpadStore, gh: &dyn BoundedPrLookup, now: &str) -> anyhow::Result<ReconcileOutcome>` — reads evidence (durable DB FIRST; bounded `gh` ONLY when DB/Workpad/stage evidence is ambiguous/conflicting per AC4), calls `classify_reconcile`, and on a CONFLICT/gating outcome (any decision that is NOT `Proceed` AND NOT `Resume` — i.e. `Blocked`/`PendingAttach`/`Failed`/`Done`/`Requeue`) records it via `state.record_reconciliation_decision(&ReconciliationDecisionInput{..}, now)` + `state.upsert_reconciliation_state(&ReconciliationStateRow{..})` (AC6) using #71 `classify_job` for `from_claim_state` and `try_transition` to reject impossible transitions; returns the `ReconcileOutcome`. A clean `Resume` (the AC1/AC5 resume path, Patch-1 semantics) is a NON-conflicting continuation and records NOTHING — behavior-equivalent to `Proceed` (preserves #64's all-cooldown-resume contract: the parked `pending` job resumes into a Start with no gating row).

**D4 — Duplicate-PR prevention, DB-first (AC4).** If durable `existing.pr_number.is_some()` → `decision=Done` (PR already exists; do not dispatch) with NO `gh` call. The production `GhBoundedPrLookup::open_pr_for_branch` shells ONE bounded `gh pr list -R <repo> --head <branch> --state all --json number,url` — mirroring `crates/master/src/dispatch.rs::GhReadyCandidateSource`'s shape EXACTLY: a `-R <repo>` scoped `gh` call inside `tokio::task::spawn_blocking` (do NOT rely on cwd), parsing the first `{number,url}` object the same way `crates/master/src/pr_lifecycle.rs::first_pr_from_list` does (verified real fn name `first_pr_from_list`, `pr_lifecycle.rs:355`; reuse only that parse SHAPE — the bounded `gh pr list --head` query shape itself also appears in `pr_lifecycle.rs`). This bounded lookup runs ONLY when evidence is ambiguous/conflicting (e.g. Workpad=`pr_opened` but `existing.pr_number` is None, or stage-output/Workpad/DB disagree). Never an unbounded scan; never `gh` when DB is conclusive. The bounded-lookup SEAM is exercised in tests PURELY via the `BoundedPrLookup` trait fakes (`#[cfg(test)] FakeBoundedPrLookup` in the unit tests; a test-local `FakeBoundedPrLookup` in `dispatch_lifecycle.rs`) — there is NO `gh` PATH shim and NO `OVERMIND_PR_EXISTS`/`install_pr_shims` mechanism in #72's reconcile_guard tests (that env/log shim is a `pr_lifecycle.rs`-test-only idiom and is NOT used here). `GhBoundedPrLookup` itself is thin shell-out code with NO dedicated unit test — acceptable for a thin `gh` wrapper, consistent with `GhReadyCandidateSource` (also a shell-out source with no unit test); its behavior is covered through the `BoundedPrLookup` trait fakes + the `reconcile-dispatch` CLI verb (Patch-4 fake-`gh` shim) + the `dispatch_once_reconciled` Workpad-aware integration test.

**D5 — Pure precedence (fail-closed; AC2/AC3). First match wins:**
1. `existing == None` AND no Workpad/PR/stage conflict (no `gh_open_pr`, no `workpad_state`, no `stage_output_status`, no `blocking_dependency`, no `active_lease`, no `prior_reconcile`) → `Proceed` (recovery=`None`) — clean new dispatch.
2. duplicate-PR evidence (`existing.pr_number.is_some()` OR `cs == JobClaimState::PrOpened` [i.e. `existing.state == "pr_opened"` via the same #71 `classify_job` map `claim_state_for` uses — closes the fail-closed gap where a `pr_opened` row with NO durable `pr_number` from a crash between the non-atomic `set_job_runtime`/`set_job_state` writes would otherwise fall to the D5.8 residual `Proceed`] OR `workpad_state == Some(PrOpened)` OR `gh_open_pr == Some(_)`) → `Done` (recovery=`None`) — duplicate-PR prevention; never re-dispatch.
3. active job (`existing.state` ∈ {`claimed`,`planning`,`executing`,`verifying`,`reviewable`}) OR `active_lease` → `Blocked` (recovery=`WaitRetry`) — duplicate-run prevention BEFORE lease/worker alloc.
4. unresolved blocking dependency (`blocking_dependency`) OR `existing.state == "blocked"` → `Blocked` (recovery=`AttachManually`).
5. Workpad ∈ {`Pending`} or `existing.state == "pending"` with consistent evidence and NO active lease/PR → `Resume` (recovery=`ResumeSameWorker`) — AC1 "resuming pending jobs". This is a LEGITIMATE NON-CONFLICTING CONTINUATION (the AC1/AC5 resume path), NOT a conflict: like `Proceed`, a `Resume` decision CONTINUES to lease acquisition + worker/lane allocation in the D7 wiring (it preserves #64's documented all-cooldown-resume contract — the parked `pending` job resumes into a Start). The fail-closed invariant gates ONLY conflicts (duplicate-run / duplicate-PR / cross-source); `Resume` is explicitly NOT among them.
6. sources disagree / stale Workpad / ambiguous prior attempt (Workpad-vs-`jobs.state`-vs-stage-output mismatch) → `PendingAttach` (recovery=`AttachManually`) + recorded decision w/ sanitized rationale (AC6).
7. `existing.state == "failed"` (consistent) → `Failed` (recovery=`MarkFailed`) [or `PendingAttach` if ambiguous — handled by branch 6 first].
8. else → `Proceed`.

Invariant (state + test-pin), the fail-closed invariant: NEVER `Proceed`/`Resume` when duplicate-run / duplicate-PR / cross-source conflict evidence is present; conflicts → `Blocked`/`PendingAttach`/`Failed`/`Done` (fail closed). `Resume` is explicitly the AC1 resume path — a legitimate NON-conflicting continuation (it CONTINUES to lease acquisition exactly like `Proceed`), NOT a "conflict" / "non-Proceed gating" outcome; it is reached ONLY by branch 5 (`pending` with consistent evidence and no active lease/PR), which by construction carries no conflict signal. Note D5.3 (an unleased `executing`/active-no-lease prior job → `Blocked`) is the justified #62 reshape — it IS a duplicate-run conflict (active job before lease), distinct from the clean `Resume`. Every branch maps to a #71 `ReconciliationDecision` + `RecoveryAction` + a `JobClaimState` (via `classify_job(existing.state, has_pr)` when `existing` is `Some`, else `JobClaimState::Ambiguous` for a no-row conflict, and `JobClaimState::Pending` for branch-1 clean `Proceed`) + a `LaneState` mapping: `Proceed`→`Pending`, `Resume`→`Running`, `Blocked`(active/lease)→`Running`, `Blocked`(dependency)→`AttachNeeded`, `PendingAttach`→`AttachNeeded`, `Failed`→`Failed`, `Done`→`Done`.

**D6 — Sanitized operator guidance (AC6).** `rationale` is operator-safe ONLY: composed from state names, counts, issue/job/attempt ids, safe Workpad-state tokens, and decision/recovery names — NEVER raw account ids, credential refs, provider errors, emails, billing/quota, or logs (reuse #71's caller-sanitizes `record_reconciliation_decision` contract). Pinned with a unit test asserting a constructed conflict rationale contains the safe tokens and does NOT contain a seeded raw account id / provider-error string.

**D7 — Wire the reconciliation-first gate BEFORE lease acquisition via an ADDITIVE `dispatch_once_reconciled` wrapper (AC1/AC3); bare `dispatch_once` stays BYTE-FROZEN.** Bare `dispatch.rs::dispatch_once` is NOT modified (byte-frozen, #62-safe — its lease-acquisition seam is the `DispatchAction::Start { .. }` arm where `state.acquire_stage_attempt_lease(&req, now, &expires_at)` is called: the `let req = crate::accounts::LeaseRequest { .. }` at lines ~699-705, the `acquire_stage_attempt_lease` call at ~706-709 — for reference only, NOT an edit site). Instead add an ADDITIVE `pub async fn dispatch_once_reconciled(cfg: &crate::config::MasterConfig, state: &crate::state::StateStore, source: &dyn ReadyCandidateSource, workpad: &dyn crate::workpad::WorkpadStore, gh: &dyn crate::reconcile_guard::BoundedPrLookup, now: &str) -> anyhow::Result<(DispatchPlan, DispatchSummary)>` in `dispatch.rs` (D1 explicitly permits "an additive insertion in `dispatch.rs`"; `plan_gate.rs` stays frozen so the wrapper does NOT live there). It mirrors PRECISELY how `plan_gate.rs::dispatch_once_with_pending` (~lines 2367-2412) wraps/relates to a byte-frozen `dispatch_once`: it runs the reconciliation gate with the REAL `workpad` + `gh` (NOT a Noop) for each ready candidate BEFORE delegating, gates-then-delegates so no lease is ever acquired for a gated issue, and returns the same `(DispatchPlan, DispatchSummary)` tuple shape. Concretely: for each ready issue from `source.list_ready()`, call `crate::reconcile_guard::reconcile_before_dispatch(issue, state, workpad, gh, now)`; **`ReconciliationDecision::Proceed` OR `ReconciliationDecision::Resume` continues to lease acquisition + worker/lane allocation (the gate is a no-op pass-through for both — behavior-equivalent to today's dispatch for these two)**. Only `Blocked` / `PendingAttach` / `Failed` / `Done` / `Requeue` downgrade the Start to `Skip{CandidateDisposition::AmbiguousReconcile}` (no lease, no worker/lane), surfaced in `DispatchSummary` with the sanitized rationale via a `tracing::warn!` line (mirrors the existing `tracing::warn!` calls in `dispatch_once`'s loop). The continuing (`Proceed`/`Resume`) candidates are passed through to the byte-frozen `dispatch_once` via a filtered in-process `ReadyCandidateSource` (only the continuing issue numbers), so the existing `acquire_stage_attempt_lease` / `record_selection` / `touch_last_selected` machinery in `dispatch_once` runs UNCHANGED for them and the gated issues never enter `dispatch_once`'s candidate list (zero lease). The `Proceed` AND `Resume` paths stay behavior-equivalent to today (the guard is a no-op pass-through for both). No stage transition is implied by the guard itself (it gates, it does not advance a stage), so #71 `assert_forward_stage` is N/A in the dispatch wiring; `try_transition` is used only inside `reconcile_before_dispatch` when a prior reconcile row exists. (If threading the wrapper proves to require touching frozen #62 surface — it does not, the `dispatch_once_with_pending` precedent shows an additive wrapper that delegates to a byte-frozen `dispatch_once` is feasible — the plan would instead fall back to a clearly-labeled, Self-Review-accurate descope; the additive wrapper is the chosen, preferred path.)

**D8 — Read-only diagnostic CLI verb (mirror #59/#61 pattern).** Add a `reconcile-dispatch --issue <n>` verb in `main.rs` that opens state via `StateStore::open` (it RECORDS a decision so it needs RW, like `select-account` which calls `record_selection`), resolves the repo slug via `GhWorkpadStore::from_repo_path` (like `dispatch-once`), constructs a `GhWorkpadStore` + the production `BoundedPrLookup`, runs `reconcile_before_dispatch` (read + record-decision only; NO lease/worker/dispatch side effects) and prints the sanitized decision/recovery/rationale line; exit 0 on `Proceed`, exit 2 on a non-`Proceed` gating decision, exit 1 on infra error (mirror the `claim-issue` guard's exit convention: `ExitCode::from(2)` for a reject/surface, `ExitCode::from(1)` for infra `Err`). Keep minimal/read-only (no `claim_job`, no lease, no stage).

**D9 — CONTEXT.md term.** Add a `**Reconciliation-First Dispatch Guard**:` glossary term (existing `**Term**:` + body + `_Avoid_:` style) describing the read+classify+record+gate-before-lease behaviour; state it is SEPARATE from and does NOT replace the #51 **Duplicate-Dispatch Guard** (claim-time) — it is the dispatch-time Phase-2c reconciliation gate consuming #71's **Reconciliation State** / **Reconciliation Decision**. Place it immediately AFTER the `**Recovery Action**:` term + its `_Avoid_:` line (currently line 177) and BEFORE `**Workpad Liveness Exposure**:` (currently line 179) — i.e. adjacent to the **Reconciliation State** / **Reconciliation Decision** / **Dispatch Verdict** cluster.

**D10 — e2e + freeze + non-regression.** Create `scripts/test/slice72_e2e.sh` mirroring `slice71_e2e.sh` EXACT idiom (`#!/usr/bin/env bash`, `set -Eeuo pipefail`, `OVERMIND_E2E=1` self-skip with the exact skip echo, `log()`/`fail()`/`ok()` helpers with `[slice72_e2e]` tags, `ROOT="$(git rev-parse --show-toplevel)"`, a `START_EPOCH` + `< 720` wall-clock guard): (a) `cargo test -p overmind reconcile_guard` green; (b) the `dispatch_once_reconciled` integration cases (AC7: clean proceed, duplicate active job gated, duplicate PR [pre-#72-planner non-regression], parked-pending RESUMES through the gate [#64], ambiguous source-of-truth [pre-#72-planner non-regression], Workpad+bounded-gh AC2/AC4) green via `cargo test -p overmind --test dispatch_lifecycle`, plus the #64 all-cooldown-resume non-regression `cargo test -p overmind --test all_cooldown_lifecycle` green (the Patch-1 Proceed-or-Resume-continues linchpin proof — `dispatch_resumes_older_pending_before_newer_ready_after_clear` stays green UNMODIFIED); (c) Phase-2a/2b/#71 non-regression — slice72 does NOT transitively chain `slice71_e2e.sh`, because slice71_e2e chains slice64_e2e whose blanket `git diff origin/main -- crates/master/src/dispatch.rs` byte-freeze (a Phase-2b scope boundary) is SUPERSEDED by #72's legitimate additive `dispatch_once_reconciled` wrapper. This is the exact precedent slice64_e2e itself set (it does not chain slice45_e2e, documenting its case-3 re-claim is "superseded by slice51 AC3"; it chains the authoritative Phase-2a gate slice51_e2e + re-runs the intervening integration suites directly). slice72 applies that documented pattern at the #72 layer: (c-i) #71 reconciliation substrate run directly — `cargo test -p overmind reconciliation` + the `state::v3_tests::migration_v8_creates_reconciliation_schema_additively` & `state::v3_tests::v7_db_with_phase2_rows_upgrades_to_v8_preserving_all_rows` lib tests (slice71's own scope, zero dispatch.rs conflict); (c-ii) Phase-2b #62/#63/#64 integration suites run directly — `cargo test -p overmind --test handoff_lifecycle` (dispatch_lifecycle + all_cooldown_lifecycle already ran in (b)); (c-iii) the authoritative Phase-2a gate `OVERMIND_E2E=1 bash scripts/test/slice51_e2e.sh` (the exact gate slice64_e2e chains — a pure behavioral smoke with no dispatch.rs freeze). #72's own scope boundary is enforced by (d); (d) freeze check `git -C "$ROOT" diff --stat origin/main -- crates/master/src/dispatch_guard.rs crates/master/src/plan_gate.rs crates/master/src/workpad.rs crates/master/src/reconciliation.rs crates/master/src/state.rs` is EMPTY (`state.rs` holds the `jobs`/`JobRow`/`claim_job`/migrations the issue forbids touching — #72 reads them but writes NONE; this proves it byte-unchanged). shellcheck-clean. Validation note: CI = `cargo test --locked --workspace` + shellcheck (the e2e is OVERMIND_E2E-gated, NOT run by CI); the prior #63 handoff time-bomb is FIXED in base (commit `0c7abce`) so the workspace baseline is 0-failed; the ONLY known intermittent is `heartbeat_db.rs::run_reaper_ticks_at_configured_interval` (a timing flake — `gh run rerun --failed` mitigates, NOT a #72 regression). Plan-time baseline (recorded by running `cargo test --locked --workspace` once): **639 passed, 1 ignored, 0 failed** (26 suites; the reaper flake did NOT fire this run).

---

## File Structure

| File | Created/Modified | Responsibility |
|---|---|---|
| `crates/master/src/reconcile_guard.rs` | Create | `ReconcileEvidence`/`ExistingJobSnapshot`/`PriorReconcileSnapshot`/`ReconcileOutcome` types, pure `classify_reconcile` (D5), `BoundedPrLookup` trait + `GhBoundedPrLookup` prod impl + `#[cfg(test)] FakeBoundedPrLookup`, async `reconcile_before_dispatch` (D3/D4/AC6), unit tests. NO Noop seams. |
| `crates/master/src/lib.rs` | Modify (insert 1 line at line 20, alphabetical) | Register `pub mod reconcile_guard;` between `pub mod protocol;` and `pub mod reconciliation;`. |
| `crates/master/src/dispatch.rs` | Modify (ADD `pub async fn dispatch_once_reconciled` after `dispatch_once`; bare `dispatch_once` BYTE-FROZEN) | The ADDITIVE reconciliation-first wrapper: gate each ready candidate with the REAL `workpad`/`gh` before lease; `Proceed`/`Resume` continue (delegated to byte-frozen `dispatch_once`), conflicts → `Skip{AmbiguousReconcile}` + `tracing::warn!` (D7, mirrors `dispatch_once_with_pending`). |
| `crates/master/src/main.rs` | Modify (add `ReconcileDispatch` to `Commands`, a match arm, `run_reconcile_dispatch`; route `run_dispatch_once` through `dispatch_once_reconciled`) | The read-only `reconcile-dispatch --issue <n>` diagnostic verb (D8) + the operator `dispatch-once` CLI now goes through the reconciliation wrapper with real `GhWorkpadStore`+`GhBoundedPrLookup` (Patch 5 — AC2/AC4 at the real path). |
| `crates/master/tests/dispatch_lifecycle.rs` | Modify (append AC7 tests + the Workpad-aware integration test + test-local `FakeWp` WorkpadStore + `FakeBoundedPrLookup`) | Integration coverage through `dispatch_once_reconciled`: clean proceed unchanged-behavior, duplicate active job gated, duplicate PR (pre-#72-planner non-regression), parked-pending RESUMES through the gate (#64 Patch-1/3), ambiguous source-of-truth (pre-#72-planner non-regression), Workpad+bounded-gh AC2/AC4 (AC7). |
| `crates/master/tests/cli.rs` | Modify (append `reconcile-dispatch` exit-code tests + `install_fake_gh` helper) | CLI exit-code coverage for the new verb (0/2/1) with the proven fake-`gh` PATH-shim + the real `bin()` helper. |
| `CONTEXT.md` | Modify (insert 1 term + `_Avoid_:` after line 177) | The `**Reconciliation-First Dispatch Guard**:` glossary term (D9). |
| `scripts/test/slice72_e2e.sh` | Create | OVERMIND_E2E-gated smoke: reconcile_guard tests + dispatch_lifecycle AC7 + freeze + Phase-2a/2b/#71 non-regression run directly (not transitively chained — slice64's dispatch.rs freeze is superseded by #72's additive wrapper; slice51_e2e is the authoritative Phase-2a gate) (D10). |
| `docs/superpowers/plans/2026-05-19-issue-72-reconciliation-first-dispatch-guard.md` | Create (this file) | The plan; committed in Task 8. |

---

## Tasks

### Task 1: `reconcile_guard.rs` skeleton + lib.rs registration + types

**Files:**
- Create: `crates/master/src/reconcile_guard.rs`
- Modify: `crates/master/src/lib.rs:19-20`
- Test: in-module `#[cfg(test)] mod reconcile_guard_tests`

- [ ] **Step 1: Write the failing test**

Create `crates/master/src/reconcile_guard.rs` with ONLY this content (types + a smoke test, no classifier yet):

```rust
//! The master-owned **Reconciliation-First Dispatch Guard** (Issue #72,
//! Phase 2c / Slice 2). This is the DISPATCH-TIME reconciliation gate —
//! SEPARATE from and NOT a replacement for the #51 claim-time
//! **Duplicate-Dispatch Guard** (`dispatch_guard.rs`, byte-frozen here).
//!
//! Split deliberately (mirrors #51's split + #71's pure-core):
//!  * `classify_reconcile` — a PURE, total, deterministic, fail-closed
//!    classifier (NO I/O; input pre-read) so it is exhaustively
//!    unit-tested without sqlite/gh.
//!  * `reconcile_before_dispatch` — a thin async orchestrator: durable
//!    DB reads FIRST, a bounded `gh pr list --head` ONLY on ambiguous/
//!    conflicting evidence (AC4), then `classify_reconcile`, then on a
//!    CONFLICT/gating outcome (any decision that is NOT `Proceed` AND
//!    NOT `Resume`) it records a sanitized reconciliation decision (#71
//!    persistence). `Proceed` AND a clean `Resume` (the AC1/AC5 resume
//!    path) are non-conflicting continuations and record NOTHING.
//!
//! It DECIDES + GATES dispatch only — it executes NO recovery
//! (master-restart #73 / worker #74 / stage-output classifier #75 /
//! pending-attach Workpad #76 / final smoke #77 are OUT) and NEVER
//! writes/corrects the GitHub Workpad (that stays #76/#42-family).

use crate::reconciliation::{JobClaimState, LaneState, ReconciliationDecision, RecoveryAction};

/// The JobRow-derived subset the durable readers can supply (no I/O —
/// pre-read by the orchestrator). Mirrors the #51 binary-on-presence
/// discipline: any `Some(ExistingJobSnapshot)` is a prior claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingJobSnapshot {
    pub job_id: String,
    pub attempt_id: String,
    pub state: String,
    pub stage: String,
    pub pr_number: Option<String>,
}

/// The `ReconciliationStateRow`-derived subset the orchestrator pre-reads
/// (#71 `get_reconciliation_state`). `None` when no prior reconcile row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriorReconcileSnapshot {
    pub claim_state: JobClaimState,
    pub lane_state: LaneState,
    pub decision: ReconciliationDecision,
}

/// All reconciliation evidence, pre-read (PURE input — no I/O).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcileEvidence {
    pub existing: Option<ExistingJobSnapshot>,
    pub workpad_state: Option<crate::workpad::WorkpadState>,
    pub stage_output_status: Option<String>,
    pub active_lease: bool,
    pub active_cooldown: bool,
    pub gh_open_pr: Option<String>,
    pub blocking_dependency: bool,
    pub prior_reconcile: Option<PriorReconcileSnapshot>,
}

/// The guard outcome — bundles the #71 types (D2). `rationale` is
/// operator-safe sanitized text ONLY (D6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcileOutcome {
    pub decision: ReconciliationDecision,
    pub recovery: RecoveryAction,
    pub claim_state: JobClaimState,
    pub lane_state: LaneState,
    pub rationale: String,
}

#[cfg(test)]
mod reconcile_guard_tests {
    use super::*;

    #[test]
    fn types_derive_debug_clone_partialeq_eq_and_compose_71_types() {
        let ev = ReconcileEvidence {
            existing: Some(ExistingJobSnapshot {
                job_id: "job-72".into(),
                attempt_id: "job-72-1".into(),
                state: "claimed".into(),
                stage: "plan".into(),
                pr_number: None,
            }),
            workpad_state: Some(crate::workpad::WorkpadState::Pending),
            stage_output_status: Some("pending".into()),
            active_lease: false,
            active_cooldown: false,
            gh_open_pr: None,
            blocking_dependency: false,
            prior_reconcile: Some(PriorReconcileSnapshot {
                claim_state: JobClaimState::Pending,
                lane_state: LaneState::Pending,
                decision: ReconciliationDecision::Resume,
            }),
        };
        assert_eq!(ev.clone(), ev);
        let out = ReconcileOutcome {
            decision: ReconciliationDecision::Proceed,
            recovery: RecoveryAction::None,
            claim_state: JobClaimState::Pending,
            lane_state: LaneState::Pending,
            rationale: "clean".into(),
        };
        assert_eq!(out.clone(), out);
        assert!(format!("{out:?}").contains("ReconcileOutcome"));
        assert!(format!("{ev:?}").contains("ReconcileEvidence"));
    }
}
```

Add `pub mod reconcile_guard;` to `crates/master/src/lib.rs` between `pub mod protocol;` and `pub mod reconciliation;`:

```rust
pub mod protocol;
pub mod reconcile_guard;
pub mod reconciliation;
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test -p overmind --lib reconcile_guard 2>&1 | tail -5`
Expected: FAIL — until `lib.rs` is edited the module is unknown; if `lib.rs` is edited but the file is missing a derive it fails to compile. Confirm a real compile/run error mentioning `reconcile_guard` before proceeding.

- [ ] **Step 3: Write minimal implementation**

The file content in Step 1 already IS the minimal implementation (types + smoke test) and the `lib.rs` edit IS the registration. No further code in this step.

- [ ] **Step 4: Run test to verify it passes**

Run: `cargo test -p overmind --lib reconcile_guard 2>&1 | tail -5`
Expected: PASS — `test reconcile_guard::reconcile_guard_tests::types_derive_debug_clone_partialeq_eq_and_compose_71_types ... ok` and the suite line ends `... 0 failed`.

- [ ] **Step 5: Verify alphabetical lib.rs placement**

Run: `grep -n 'pub mod prot\|pub mod reconcile_guard\|pub mod reconciliation' crates/master/src/lib.rs`
Expected: three consecutive lines, in this order: `pub mod protocol;`, `pub mod reconcile_guard;`, `pub mod reconciliation;`.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/reconcile_guard.rs crates/master/src/lib.rs
git commit -m "$(cat <<'EOF'
Issue 72: reconcile_guard — module skeleton + lib.rs registration + evidence/outcome types (Task 1)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

### Task 2: `classify_reconcile` pure precedence (D5) + fail-closed + sanitized rationale (D6)

**Files:**
- Modify: `crates/master/src/reconcile_guard.rs`
- Test: in-module `#[cfg(test)] mod reconcile_guard_tests`

- [ ] **Step 1: Write the failing tests**

Append these tests inside `mod reconcile_guard_tests` (after the Task-1 test):

```rust
    fn ev_empty() -> ReconcileEvidence {
        ReconcileEvidence {
            existing: None,
            workpad_state: None,
            stage_output_status: None,
            active_lease: false,
            active_cooldown: false,
            gh_open_pr: None,
            blocking_dependency: false,
            prior_reconcile: None,
        }
    }

    fn job(state: &str, pr: Option<&str>) -> ExistingJobSnapshot {
        ExistingJobSnapshot {
            job_id: "job-72".into(),
            attempt_id: "job-72-1".into(),
            state: state.into(),
            stage: "plan".into(),
            pr_number: pr.map(|s| s.to_string()),
        }
    }

    #[test]
    fn d5_1_clean_new_dispatch_is_proceed() {
        let out = classify_reconcile(&ev_empty());
        assert_eq!(out.decision, ReconciliationDecision::Proceed);
        assert_eq!(out.recovery, RecoveryAction::None);
        assert_eq!(out.claim_state, JobClaimState::Pending);
        assert_eq!(out.lane_state, LaneState::Pending);
    }

    #[test]
    fn d5_2_duplicate_pr_is_done_no_redispatch() {
        // (a) durable pr_number
        let mut ev = ev_empty();
        ev.existing = Some(job("verifying", Some("777")));
        let o = classify_reconcile(&ev);
        assert_eq!(o.decision, ReconciliationDecision::Done);
        assert_eq!(o.recovery, RecoveryAction::None);
        assert_eq!(o.claim_state, JobClaimState::PrOpened);
        assert_eq!(o.lane_state, LaneState::Done);
        // (b) Workpad PrOpened, no durable pr_number
        let mut ev = ev_empty();
        ev.existing = Some(job("verifying", None));
        ev.workpad_state = Some(crate::workpad::WorkpadState::PrOpened);
        assert_eq!(
            classify_reconcile(&ev).decision,
            ReconciliationDecision::Done
        );
        // (c) gh_open_pr present
        let mut ev = ev_empty();
        ev.gh_open_pr = Some("424".into());
        assert_eq!(
            classify_reconcile(&ev).decision,
            ReconciliationDecision::Done
        );
    }

    #[test]
    fn d5_2_pr_opened_state_without_durable_pr_is_done_not_proceed() {
        // FAIL-CLOSED: a `jobs.state=="pr_opened"` row with NO durable
        // pr_number, no Workpad, no gh hit (e.g. a crash between the
        // non-atomic set_job_runtime / set_job_state writes) must be
        // Done (duplicate-PR prevention) — NEVER the D5.8 residual
        // Proceed (which would re-dispatch a duplicate PR). Ties to the
        // same #71 classify_job PrOpened map claim_state_for uses.
        let mut ev = ev_empty();
        ev.existing = Some(job("pr_opened", None));
        let o = classify_reconcile(&ev);
        assert_eq!(o.decision, ReconciliationDecision::Done);
        assert_eq!(o.recovery, RecoveryAction::None);
        assert_eq!(o.claim_state, JobClaimState::PrOpened);
        assert_eq!(o.lane_state, LaneState::Done);
        assert!(o.rationale.contains("job_pr_opened=true"));
    }

    #[test]
    fn d5_3_active_job_or_lease_is_blocked_wait_retry() {
        for st in ["claimed", "planning", "executing", "verifying", "reviewable"] {
            let mut ev = ev_empty();
            ev.existing = Some(job(st, None));
            let o = classify_reconcile(&ev);
            assert_eq!(o.decision, ReconciliationDecision::Blocked, "state {st}");
            assert_eq!(o.recovery, RecoveryAction::WaitRetry, "state {st}");
            assert_eq!(o.lane_state, LaneState::Running, "state {st}");
        }
        // active_lease with NO existing row still Blocked/WaitRetry.
        let mut ev = ev_empty();
        ev.active_lease = true;
        let o = classify_reconcile(&ev);
        assert_eq!(o.decision, ReconciliationDecision::Blocked);
        assert_eq!(o.recovery, RecoveryAction::WaitRetry);
    }

    #[test]
    fn d5_4_blocking_dependency_or_blocked_state_is_blocked_attach() {
        let mut ev = ev_empty();
        ev.blocking_dependency = true;
        let o = classify_reconcile(&ev);
        assert_eq!(o.decision, ReconciliationDecision::Blocked);
        assert_eq!(o.recovery, RecoveryAction::AttachManually);
        assert_eq!(o.lane_state, LaneState::AttachNeeded);
        let mut ev = ev_empty();
        ev.existing = Some(job("blocked", None));
        let o = classify_reconcile(&ev);
        assert_eq!(o.decision, ReconciliationDecision::Blocked);
        assert_eq!(o.recovery, RecoveryAction::AttachManually);
        assert_eq!(o.claim_state, JobClaimState::Blocked);
    }

    #[test]
    fn d5_5_pending_consistent_is_resume_same_worker() {
        // jobs.state pending + Workpad Pending + stage pending, no lease/pr.
        let mut ev = ev_empty();
        ev.existing = Some(job("pending", None));
        ev.workpad_state = Some(crate::workpad::WorkpadState::Pending);
        ev.stage_output_status = Some("pending".into());
        let o = classify_reconcile(&ev);
        assert_eq!(o.decision, ReconciliationDecision::Resume);
        assert_eq!(o.recovery, RecoveryAction::ResumeSameWorker);
        assert_eq!(o.claim_state, JobClaimState::Pending);
        assert_eq!(o.lane_state, LaneState::Running);
    }

    #[test]
    fn d5_6_source_disagreement_is_pending_attach() {
        // jobs.state executing but Workpad Pending — sources disagree.
        let mut ev = ev_empty();
        ev.existing = Some(job("pending", None));
        ev.workpad_state = Some(crate::workpad::WorkpadState::Failed);
        let o = classify_reconcile(&ev);
        assert_eq!(o.decision, ReconciliationDecision::PendingAttach);
        assert_eq!(o.recovery, RecoveryAction::AttachManually);
        assert_eq!(o.lane_state, LaneState::AttachNeeded);
        // stage-output vs jobs.state disagreement (no row, lone stage out).
        let mut ev = ev_empty();
        ev.stage_output_status = Some("failed".into());
        assert_eq!(
            classify_reconcile(&ev).decision,
            ReconciliationDecision::PendingAttach
        );
    }

    #[test]
    fn d5_7_failed_consistent_is_failed_mark_failed() {
        let mut ev = ev_empty();
        ev.existing = Some(job("failed", None));
        let o = classify_reconcile(&ev);
        assert_eq!(o.decision, ReconciliationDecision::Failed);
        assert_eq!(o.recovery, RecoveryAction::MarkFailed);
        assert_eq!(o.claim_state, JobClaimState::Failed);
        assert_eq!(o.lane_state, LaneState::Failed);
    }

    #[test]
    fn d5_total_unknown_state_never_panics() {
        for st in ["", "weird", "PLANNING", "claimed\n", "42"] {
            let mut ev = ev_empty();
            ev.existing = Some(job(st, None));
            let _ = classify_reconcile(&ev); // must not panic
        }
    }

    #[test]
    fn invariant_never_proceed_with_any_conflict_evidence() {
        // Fail-closed: any single conflict signal must NOT yield Proceed.
        let conflicts: Vec<Box<dyn Fn(&mut ReconcileEvidence)>> = vec![
            Box::new(|e| e.existing = Some(job("executing", None))),
            Box::new(|e| e.existing = Some(job("blocked", None))),
            Box::new(|e| e.existing = Some(job("failed", None))),
            Box::new(|e| e.existing = Some(job("pending", None))),
            Box::new(|e| e.existing = Some(job("anything", Some("9")))),
            Box::new(|e| e.workpad_state = Some(crate::workpad::WorkpadState::PrOpened)),
            Box::new(|e| e.workpad_state = Some(crate::workpad::WorkpadState::Blocked)),
            Box::new(|e| e.stage_output_status = Some("failed".into())),
            Box::new(|e| e.active_lease = true),
            Box::new(|e| e.gh_open_pr = Some("1".into())),
            Box::new(|e| e.blocking_dependency = true),
        ];
        for mutate in &conflicts {
            let mut ev = ev_empty();
            mutate(&mut ev);
            assert_ne!(
                classify_reconcile(&ev).decision,
                ReconciliationDecision::Proceed,
                "fail-closed: a conflict must never Proceed: {ev:?}"
            );
        }
    }

    #[test]
    fn d6_rationale_is_operator_safe_only() {
        // A conflict rationale carries safe tokens (decision/recovery/
        // state names, ids) and NEVER a raw account id / provider error.
        let mut ev = ev_empty();
        ev.existing = Some(ExistingJobSnapshot {
            job_id: "job-72".into(),
            attempt_id: "job-72-1".into(),
            state: "pending".into(),
            stage: "plan".into(),
            pr_number: None,
        });
        ev.workpad_state = Some(crate::workpad::WorkpadState::Failed);
        let r = classify_reconcile(&ev).rationale;
        assert!(r.contains("pending_attach"), "safe decision token: {r}");
        assert!(r.contains("job-72"), "safe job id token: {r}");
        assert!(
            !r.contains("acct-") && !r.to_lowercase().contains("token"),
            "no raw account id / credential ref leaks: {r}"
        );
        assert!(
            !r.to_lowercase().contains("rate limit")
                && !r.to_lowercase().contains("quota")
                && !r.contains('@'),
            "no provider-error / billing / email leaks: {r}"
        );
    }
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p overmind --lib reconcile_guard 2>&1 | tail -8`
Expected: FAIL to compile — `cannot find function classify_reconcile in this scope`.

- [ ] **Step 3: Write minimal implementation**

Insert this BEFORE `#[cfg(test)] mod reconcile_guard_tests` in `crates/master/src/reconcile_guard.rs`:

```rust
/// Map a `jobs.state` string + has-PR hint to a #71 `JobClaimState`
/// (reuse the frozen #71 pure map).
fn claim_state_for(existing: &Option<ExistingJobSnapshot>) -> JobClaimState {
    match existing {
        None => JobClaimState::Pending,
        Some(j) => crate::reconciliation::classify_job(&j.state, j.pr_number.is_some()),
    }
}

/// Is this Workpad state an active/occupied state for the consistency
/// check (active family + PrOpened)? Pure; exhaustive over the closed 8.
fn workpad_is_active(w: crate::workpad::WorkpadState) -> bool {
    use crate::workpad::WorkpadState::*;
    match w {
        Claimed | Planning | Executing | Verifying | PrOpened => true,
        Pending | Blocked | Failed => false,
    }
}

/// PURE, TOTAL, DETERMINISTIC, FAIL-CLOSED reconciliation classifier
/// (D5). First match wins; NEVER `Proceed` when any duplicate-run /
/// duplicate-PR / cross-source conflict evidence is present.
pub fn classify_reconcile(ev: &ReconcileEvidence) -> ReconcileOutcome {
    let cs = claim_state_for(&ev.existing);
    let job_state = ev.existing.as_ref().map(|j| j.state.as_str());
    let job_id = ev
        .existing
        .as_ref()
        .map(|j| j.job_id.as_str())
        .unwrap_or("none");
    let active_state = matches!(
        job_state,
        Some("claimed") | Some("planning") | Some("executing") | Some("verifying")
            | Some("reviewable")
    );
    let has_durable_pr = ev
        .existing
        .as_ref()
        .map(|j| j.pr_number.is_some())
        .unwrap_or(false);

    // -- D5.1: clean new dispatch (no row + zero conflict signals).
    if ev.existing.is_none()
        && ev.workpad_state.is_none()
        && ev.stage_output_status.is_none()
        && ev.gh_open_pr.is_none()
        && !ev.active_lease
        && !ev.blocking_dependency
        && ev.prior_reconcile.is_none()
    {
        return ReconcileOutcome {
            decision: ReconciliationDecision::Proceed,
            recovery: RecoveryAction::None,
            claim_state: JobClaimState::Pending,
            lane_state: LaneState::Pending,
            rationale: format!(
                "proceed: issue has no prior claim/Workpad/PR/stage evidence; job={job_id}"
            ),
        };
    }

    // -- D5.2: duplicate-PR prevention (DB-first then Workpad then gh).
    // `cs == PrOpened` ties this fail-closed to the SAME #71 `classify_job`
    // map `claim_state_for` already uses: a `jobs.state=="pr_opened"` row
    // with NO durable `pr_number` (e.g. a crash between the non-atomic
    // `set_job_runtime` and `set_job_state("pr_opened")` writes) must NOT
    // fall through to the D5.8 residual `Proceed` and re-dispatch a PR.
    let job_pr_opened = matches!(cs, JobClaimState::PrOpened);
    if has_durable_pr
        || job_pr_opened
        || ev.workpad_state == Some(crate::workpad::WorkpadState::PrOpened)
        || ev.gh_open_pr.is_some()
    {
        return ReconcileOutcome {
            decision: ReconciliationDecision::Done,
            recovery: RecoveryAction::None,
            claim_state: JobClaimState::PrOpened,
            lane_state: LaneState::Done,
            rationale: format!(
                "done: duplicate-PR prevention (durable_pr={has_durable_pr} \
                 job_pr_opened={job_pr_opened} workpad_pr_opened={} gh_open_pr={}); \
                 job={job_id}; not re-dispatching",
                ev.workpad_state == Some(crate::workpad::WorkpadState::PrOpened),
                ev.gh_open_pr.is_some()
            ),
        };
    }

    // -- D5.3: active job / lease ⇒ duplicate-run prevention.
    if active_state || ev.active_lease {
        return ReconcileOutcome {
            decision: ReconciliationDecision::Blocked,
            recovery: RecoveryAction::WaitRetry,
            claim_state: cs,
            lane_state: LaneState::Running,
            rationale: format!(
                "blocked: duplicate-run prevention (active_state={active_state} \
                 active_lease={}); claim_state={}; job={job_id}",
                ev.active_lease,
                cs.as_str()
            ),
        };
    }

    // -- D5.4: unresolved blocking dependency / blocked state.
    if ev.blocking_dependency || job_state == Some("blocked") {
        return ReconcileOutcome {
            decision: ReconciliationDecision::Blocked,
            recovery: RecoveryAction::AttachManually,
            claim_state: cs,
            lane_state: LaneState::AttachNeeded,
            rationale: format!(
                "blocked: unresolved dependency (blocking_dependency={} \
                 jobs_state={:?}); claim_state={}; job={job_id}",
                ev.blocking_dependency,
                job_state,
                cs.as_str()
            ),
        };
    }

    // Cross-source consistency: when a Workpad and/or stage-output is
    // present alongside a non-terminal jobs.state they must AGREE with a
    // pending shape; any disagreement is ambiguous (D5.6, fail-closed).
    let pending_state = job_state == Some("pending");
    let workpad_pending = matches!(
        ev.workpad_state,
        None | Some(crate::workpad::WorkpadState::Pending)
    );
    let stage_pending = matches!(ev.stage_output_status.as_deref(), None | Some("pending"));
    let workpad_conflicts = ev
        .workpad_state
        .map(|w| workpad_is_active(w) || w == crate::workpad::WorkpadState::Failed
            || w == crate::workpad::WorkpadState::Blocked)
        .unwrap_or(false);

    // -- D5.5: pending + consistent + no lease/pr ⇒ resume.
    if pending_state && workpad_pending && stage_pending {
        return ReconcileOutcome {
            decision: ReconciliationDecision::Resume,
            recovery: RecoveryAction::ResumeSameWorker,
            claim_state: JobClaimState::Pending,
            lane_state: LaneState::Running,
            rationale: format!(
                "resume: pending job with consistent Workpad/stage evidence and \
                 no active lease/PR; job={job_id}"
            ),
        };
    }

    // -- D5.6: sources disagree / stale Workpad / lone stage out / a
    // present-but-non-pending Workpad / unknown jobs.state ⇒ ambiguous.
    let lone_stage_out = ev.existing.is_none() && ev.stage_output_status.is_some();
    let unknown_state = matches!(
        cs,
        JobClaimState::Ambiguous
    ) && ev.existing.is_some();
    if lone_stage_out
        || workpad_conflicts
        || unknown_state
        || (ev.stage_output_status.is_some() && !stage_pending)
        || ev.prior_reconcile.is_some()
    {
        return ReconcileOutcome {
            decision: ReconciliationDecision::PendingAttach,
            recovery: RecoveryAction::AttachManually,
            claim_state: if ev.existing.is_some() { cs } else { JobClaimState::Ambiguous },
            lane_state: LaneState::AttachNeeded,
            rationale: format!(
                "pending_attach: source-of-truth conflict \
                 (jobs_state={:?} workpad={:?} stage_output={:?} \
                 prior_reconcile={}); job={job_id}; needs operator attach",
                job_state,
                ev.workpad_state.map(|w| w.as_str()),
                ev.stage_output_status.as_deref(),
                ev.prior_reconcile.is_some()
            ),
        };
    }

    // -- D5.7: failed + consistent ⇒ failed.
    if job_state == Some("failed") {
        return ReconcileOutcome {
            decision: ReconciliationDecision::Failed,
            recovery: RecoveryAction::MarkFailed,
            claim_state: JobClaimState::Failed,
            lane_state: LaneState::Failed,
            rationale: format!("failed: prior attempt failed consistently; job={job_id}"),
        };
    }

    // -- D5.8: residual ⇒ Proceed (no conflict signal remained).
    ReconcileOutcome {
        decision: ReconciliationDecision::Proceed,
        recovery: RecoveryAction::None,
        claim_state: JobClaimState::Pending,
        lane_state: LaneState::Pending,
        rationale: format!("proceed: no conflicting evidence; job={job_id}"),
    }
}
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p overmind --lib reconcile_guard 2>&1 | tail -6`
Expected: PASS — every `d5_*`, `invariant_never_proceed_with_any_conflict_evidence`, and `d6_rationale_is_operator_safe_only` test `... ok`; suite line ends `... 0 failed`.

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/reconcile_guard.rs
git commit -m "$(cat <<'EOF'
Issue 72: reconcile_guard — classify_reconcile pure precedence + fail-closed + sanitized rationale (Task 2)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

### Task 3: Bounded-gh seam/trait (D4) + fake + DB-first-no-gh + ambiguous-triggers-gh tests

**Files:**
- Modify: `crates/master/src/reconcile_guard.rs`
- Test: in-module `#[cfg(test)] mod reconcile_guard_tests`

- [ ] **Step 1: Write the failing tests**

Append inside `mod reconcile_guard_tests`:

```rust
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    struct CountingPrLookup {
        calls: Arc<AtomicUsize>,
        result: Option<String>,
    }
    #[async_trait::async_trait]
    impl BoundedPrLookup for CountingPrLookup {
        async fn open_pr_for_branch(&self, _branch: &str) -> anyhow::Result<Option<String>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.result.clone())
        }
    }

    #[tokio::test]
    async fn fake_bounded_pr_lookup_returns_seeded() {
        let f = FakeBoundedPrLookup {
            number: Some("424".into()),
        };
        assert_eq!(
            f.open_pr_for_branch("overmind/issue-72").await.unwrap(),
            Some("424".to_string())
        );
        let none = FakeBoundedPrLookup { number: None };
        assert_eq!(
            none.open_pr_for_branch("overmind/issue-72").await.unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn db_first_pr_skips_the_bounded_gh_call() {
        // A durable pr_number is conclusive ⇒ classify Done ⇒ the
        // orchestrator MUST NOT call the bounded gh lookup (AC4).
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = crate::state::StateStore::open(&url).await.unwrap();
        store
            .claim_job(&recon_job_row(72, "job-72", "verifying", "verify", Some("777")))
            .await
            .unwrap();
        let wp = crate::workpad::FakeWorkpadStore::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let gh = CountingPrLookup {
            calls: calls.clone(),
            result: None,
        };
        let out = reconcile_before_dispatch(72, &store, &wp, &gh, NOW_72)
            .await
            .unwrap();
        assert_eq!(out.decision, ReconciliationDecision::Done);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "DB-conclusive ⇒ ZERO bounded gh calls (AC4)"
        );
    }

    #[tokio::test]
    async fn ambiguous_workpad_pr_opened_triggers_bounded_gh() {
        // Workpad=pr_opened but NO durable pr_number ⇒ ambiguous ⇒ ONE
        // bounded gh call; a found PR ⇒ Done.
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = crate::state::StateStore::open(&url).await.unwrap();
        store
            .claim_job(&recon_job_row(73, "job-73", "verifying", "verify", None))
            .await
            .unwrap();
        let wp = crate::workpad::FakeWorkpadStore::new();
        wp.create(
            73,
            &crate::workpad::render_workpad_body(&pr_opened_claim(73)),
        )
        .await
        .unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let gh = CountingPrLookup {
            calls: calls.clone(),
            result: Some("424".into()),
        };
        let out = reconcile_before_dispatch(73, &store, &wp, &gh, NOW_72)
            .await
            .unwrap();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "ambiguous Workpad=pr_opened ⇒ exactly ONE bounded gh call (AC4)"
        );
        assert_eq!(out.decision, ReconciliationDecision::Done);
    }
```

Also append these shared test fixtures inside `mod reconcile_guard_tests` (used here and in Task 4):

```rust
    const NOW_72: &str = "2026-05-19T00:00:00.000Z";

    fn recon_job_row(
        issue: i64,
        job: &str,
        state: &str,
        stage: &str,
        pr: Option<&str>,
    ) -> crate::state::JobRow {
        crate::state::JobRow {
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

    fn pr_opened_claim(issue: u64) -> crate::workpad::WorkpadClaim {
        crate::workpad::WorkpadClaim {
            job_id: format!("job-{issue}"),
            attempt_id: format!("job-{issue}-1"),
            issue_number: issue,
            state: crate::workpad::WorkpadState::PrOpened,
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeef".into(),
            account: "acct-seed".into(),
            lane: "lane-0".into(),
            stage: "verify".into(),
            updated_at: "2026-05-19T00:00:00.000Z".into(),
            last_heartbeat_at: None,
            blocked: None,
        }
    }
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p overmind --lib reconcile_guard 2>&1 | tail -8`
Expected: FAIL to compile — `cannot find trait BoundedPrLookup`, `cannot find struct FakeBoundedPrLookup`, `cannot find function reconcile_before_dispatch`.

- [ ] **Step 3: Write minimal implementation (the trait + prod impl + fake; orchestrator stubbed-then-real in Task 4)**

Insert this into `crates/master/src/reconcile_guard.rs` BEFORE `#[cfg(test)] mod reconcile_guard_tests` (after `classify_reconcile`):

```rust
/// The bounded duplicate-PR lookup seam (AC4). Production shells ONE
/// bounded `gh pr list -R <repo> --head <branch> --state all --json
/// number,url` (NEVER an unbounded scan), shaped EXACTLY like
/// `crates/master/src/dispatch.rs::GhReadyCandidateSource` (a `-R
/// <repo>` scoped `gh` call inside `spawn_blocking`). The SEAM is tested
/// PURELY via the `BoundedPrLookup` trait fakes (no `gh` PATH shim, no
/// `OVERMIND_PR_EXISTS`). Tests use `FakeBoundedPrLookup`.
#[async_trait::async_trait]
pub trait BoundedPrLookup: Send + Sync {
    /// `Ok(Some(number))` when GitHub has any (open OR closed) PR for
    /// `branch`; `Ok(None)` when none. The ONLY allowed network call,
    /// and ONLY on ambiguous/conflicting evidence (AC4).
    async fn open_pr_for_branch(&self, branch: &str) -> anyhow::Result<Option<String>>;
}

/// Production lookup: shells `gh` mirroring
/// `dispatch.rs::GhReadyCandidateSource`'s shape — one bounded call,
/// scoped with `-R <repo>` (does not rely on cwd) inside
/// `spawn_blocking`, parsing the first `{number,url}` object the same
/// way `pr_lifecycle.rs::first_pr_from_list` does. Thin shell-out with
/// NO dedicated unit test (acceptable for a thin `gh` wrapper,
/// consistent with `GhReadyCandidateSource`).
pub struct GhBoundedPrLookup {
    pub repo: String,
}

#[async_trait::async_trait]
impl BoundedPrLookup for GhBoundedPrLookup {
    async fn open_pr_for_branch(&self, branch: &str) -> anyhow::Result<Option<String>> {
        use anyhow::Context as _;
        let repo = self.repo.clone();
        let branch = branch.to_string();
        tokio::task::spawn_blocking(move || -> anyhow::Result<Option<String>> {
            let out = std::process::Command::new("gh")
                .args([
                    "pr",
                    "list",
                    "-R",
                    &repo,
                    "--head",
                    &branch,
                    "--state",
                    "all",
                    "--json",
                    "number,url",
                ])
                .output()
                .with_context(|| format!("running `gh pr list --head {branch}`"))?;
            if !out.status.success() {
                anyhow::bail!(
                    "`gh pr list --head {branch}` failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            let text = String::from_utf8_lossy(&out.stdout);
            // FAIL-CLOSED: a `gh`-success but unparseable/empty body is an
            // INFRA error, NOT a conclusive "no PR" — swallowing it to
            // `Ok(None)` could let an ambiguous candidate proceed and open
            // a DUPLICATE PR. Propagate; `reconcile_before_dispatch`
            // surfaces it as an Err (caller gates, never Proceeds).
            let v: serde_json::Value = serde_json::from_str(text.trim()).with_context(|| {
                format!("parsing `gh pr list --head {branch}` JSON output: {text:?}")
            })?;
            let n = v
                .as_array()
                .and_then(|a| a.first())
                .and_then(|f| f.get("number"))
                .and_then(|n| {
                    n.as_u64()
                        .map(|n| n.to_string())
                        .or_else(|| n.as_str().map(|s| s.to_string()))
                });
            Ok(n)
        })
        .await
        .context("spawn_blocking gh pr list --head")?
    }
}

#[cfg(test)]
pub struct FakeBoundedPrLookup {
    pub number: Option<String>,
}

#[cfg(test)]
#[async_trait::async_trait]
impl BoundedPrLookup for FakeBoundedPrLookup {
    async fn open_pr_for_branch(&self, _branch: &str) -> anyhow::Result<Option<String>> {
        Ok(self.number.clone())
    }
}
```

The `reconcile_before_dispatch` orchestrator is implemented in Task 4. To make THIS task's two `reconcile_before_dispatch` tests compile-and-pass now, also add the orchestrator's FINAL implementation here (Task 4 then only adds the persistence + `try_transition` and its own tests). Insert AFTER the fake impl, before `#[cfg(test)] mod reconcile_guard_tests`:

```rust
/// Async orchestrator (D3/D4/AC6). Durable DB reads FIRST; the bounded
/// `gh` lookup runs ONLY when DB/Workpad/stage evidence is ambiguous or
/// conflicting (AC4). On a CONFLICT/gating outcome (any decision that is
/// NOT `Proceed` AND NOT `Resume`) it records a sanitized #71
/// reconciliation decision (AC6). `Proceed` AND a clean `Resume` (the
/// AC1/AC5 resume path, Patch-1 semantics) are non-conflicting
/// continuations and record NOTHING (preserves #64 all-cooldown-resume).
pub async fn reconcile_before_dispatch(
    issue_number: u64,
    state: &crate::state::StateStore,
    workpad: &dyn crate::workpad::WorkpadStore,
    gh: &dyn BoundedPrLookup,
    now: &str,
) -> anyhow::Result<ReconcileOutcome> {
    use anyhow::Context as _;

    // ---- 1. durable DB FIRST.
    let existing = state
        .find_job_by_issue(issue_number as i64)
        .await
        .context("reconcile guard: reading the prior Lane Claim")?;
    let snapshot = existing.as_ref().map(|j| ExistingJobSnapshot {
        job_id: j.job_id.clone(),
        attempt_id: j.attempt_id.clone(),
        state: j.state.clone(),
        stage: j.stage.clone(),
        pr_number: j.pr_number.clone(),
    });
    let active_lease = match &existing {
        Some(j) => state
            .job_has_active_lease(&j.job_id)
            .await
            .context("reconcile guard: job_has_active_lease")?,
        None => false,
    };
    let active_cooldown = match &existing {
        Some(j) => state
            .active_cooldown_for(&j.account, now)
            .await
            .context("reconcile guard: active_cooldown_for")?
            .is_some(),
        None => false,
    };
    let prior_reconcile = match &existing {
        Some(j) => state
            .get_reconciliation_state(&j.job_id)
            .await
            .context("reconcile guard: get_reconciliation_state")?
            .map(|r| PriorReconcileSnapshot {
                claim_state: r.claim_state,
                lane_state: r.lane_state,
                decision: r.decision,
            }),
        None => None,
    };

    // ---- 2. Workpad state (durable issue-side source of truth).
    let workpad_state = match workpad
        .find(issue_number)
        .await
        .context("reconcile guard: finding the Workpad")?
    {
        Some(c) => crate::workpad::extract_json_block(&c.body)
            .and_then(|j| serde_json::from_str::<crate::workpad::WorkpadClaim>(&j).ok())
            .map(|claim| claim.state),
        None => None,
    };

    // ---- 3. stage-output status from the durable JobRow (no FS read in
    // the guard — #75 is the stage-output trust classifier; here we only
    // surface a coarse coherence hint from the persisted job state).
    let stage_output_status: Option<String> = None;

    // ---- 4. AC4: bounded gh ONLY when DB/Workpad/stage are ambiguous/
    // conflicting and the DB is NOT already PR-conclusive.
    let has_durable_pr = snapshot
        .as_ref()
        .map(|s| s.pr_number.is_some())
        .unwrap_or(false);
    // AC4 fail-closed trigger — bounded gh fires when the DB is NOT
    // PR-conclusive AND evidence hints at a possibly-open PR:
    //   * a Workpad in PrOpened (explicit PR hint), OR
    //   * a Workpad present with a present non-`pending` DB row (the
    //     active-job duplicate-PR defense: gh can upgrade a Blocked to a
    //     conclusive Done; active jobs are not normally ready-dispatch
    //     candidates so this is not a per-round hot path — retained
    //     deliberately, gemini PR#80 G2 efficiency point declined), OR
    //   * a Workpad present with NO DB row at all (`unwrap_or(true)`) — a
    //     lost/at-risk Lane Claim row: check GitHub BEFORE any new
    //     dispatch (gemini PR#80 G2 correctness point — applied; strictly
    //     more fail-closed). A `pending` DB row with a Workpad is the
    //     clean Resume path (D5.5) and stays gh-free.
    let ambiguous_pr = !has_durable_pr
        && (workpad_state == Some(crate::workpad::WorkpadState::PrOpened)
            || (workpad_state.is_some()
                && snapshot
                    .as_ref()
                    .map(|s| s.state != "pending")
                    .unwrap_or(true)));
    let gh_open_pr = if ambiguous_pr {
        let branch = existing
            .as_ref()
            .and_then(|j| j.branch_name.clone())
            .unwrap_or_else(|| format!("overmind/issue-{issue_number}"));
        gh.open_pr_for_branch(&branch)
            .await
            .context("reconcile guard: bounded gh pr list --head")?
    } else {
        None
    };

    // ---- 5. PURE classify.
    let ev = ReconcileEvidence {
        existing: snapshot.clone(),
        workpad_state,
        stage_output_status,
        active_lease,
        active_cooldown,
        gh_open_pr,
        blocking_dependency: false,
        prior_reconcile,
    };
    let outcome = classify_reconcile(&ev);

    // ---- 6. AC6: record a sanitized decision ONLY on a CONFLICT/gating
    // outcome. `Proceed` AND a clean `Resume` (the AC1/AC5 resume path,
    // Patch-1 semantics) are non-conflicting continuations that record
    // NOTHING — preserving #64's all-cooldown-resume contract (the
    // parked `pending` job resumes into a Start with NO gating row).
    if outcome.decision != ReconciliationDecision::Proceed
        && outcome.decision != ReconciliationDecision::Resume
    {
        let (job_id, attempt_id, stage) = snapshot
            .as_ref()
            .map(|s| (s.job_id.clone(), s.attempt_id.clone(), s.stage.clone()))
            .unwrap_or_else(|| {
                (
                    format!("issue-{issue_number}"),
                    format!("issue-{issue_number}-recon"),
                    "plan".to_string(),
                )
            });
        let from_claim_state = snapshot
            .as_ref()
            .map(|s| crate::reconciliation::classify_job(&s.state, s.pr_number.is_some()));
        // Reject an impossible #71 transition (loud) when a prior
        // reconcile row exists; a fresh decision has no `from` to gate.
        if let Some(pr) = &ev.prior_reconcile {
            pr.claim_state
                .try_transition(outcome.claim_state)
                .map_err(|e| {
                    anyhow::anyhow!(
                        "reconcile guard: impossible claim-state transition {}→{} ({})",
                        e.from,
                        e.to,
                        e.kind
                    )
                })?;
        }
        let decision_input = crate::state::ReconciliationDecisionInput {
            job_id: job_id.clone(),
            attempt_id: attempt_id.clone(),
            issue_number: issue_number as i64,
            from_claim_state,
            to_claim_state: outcome.claim_state,
            // The prior reconcile row's lane state (when a prior row
            // exists) — recorded so the #71 decision log captures the
            // full from→to lane transition for operator auditability
            // (gemini PR#80 G3).
            from_lane_state: ev.prior_reconcile.as_ref().map(|p| p.lane_state),
            to_lane_state: outcome.lane_state,
            decision: outcome.decision,
            recovery_action: outcome.recovery,
            stage: stage.clone(),
            stage_attempt_id: None,
            rationale: outcome.rationale.clone(),
        };
        state
            .record_reconciliation_decision(&decision_input, now)
            .await
            .context("reconcile guard: recording the reconciliation decision")?;
        let row = crate::state::ReconciliationStateRow {
            job_id,
            attempt_id,
            issue_number: issue_number as i64,
            claim_state: outcome.claim_state,
            lane_state: outcome.lane_state,
            decision: outcome.decision,
            recovery_action: outcome.recovery,
            stage,
            stage_attempt_id: None,
            lease_id: None,
            cooldown_id: None,
            workpad_comment_id: None,
            branch_name: existing.as_ref().and_then(|j| j.branch_name.clone()),
            pr_number: existing.as_ref().and_then(|j| j.pr_number.clone()),
            pr_url: existing.as_ref().and_then(|j| j.pr_url.clone()),
            worktree_path: existing.as_ref().and_then(|j| j.worktree_path.clone()),
            container_id: existing.as_ref().and_then(|j| j.container_id.clone()),
            session_id: None,
            reconciled_at: now.to_string(),
            created_at: now.to_string(),
            updated_at: now.to_string(),
        };
        state
            .upsert_reconciliation_state(&row)
            .await
            .context("reconcile guard: upserting the reconciliation state")?;
    }

    Ok(outcome)
}
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p overmind --lib reconcile_guard 2>&1 | tail -6`
Expected: PASS — `fake_bounded_pr_lookup_returns_seeded`, `db_first_pr_skips_the_bounded_gh_call`, `ambiguous_workpad_pr_opened_triggers_bounded_gh` all `... ok`; suite ends `... 0 failed`.

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/reconcile_guard.rs
git commit -m "$(cat <<'EOF'
Issue 72: reconcile_guard — BoundedPrLookup seam + DB-first/no-gh + ambiguous-triggers-gh + orchestrator (Task 3)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

### Task 4: `reconcile_before_dispatch` persistence + `try_transition` rejection coverage

**Files:**
- Modify: `crates/master/src/reconcile_guard.rs` (tests only — the orchestrator was finalized in Task 3)
- Test: in-module `#[cfg(test)] mod reconcile_guard_tests`

- [ ] **Step 1: Write the failing tests**

Append inside `mod reconcile_guard_tests`:

```rust
    #[tokio::test]
    async fn non_proceed_records_decision_and_state_rows_ac6() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = crate::state::StateStore::open(&url).await.unwrap();
        // executing job, no PR ⇒ Blocked/WaitRetry (non-Proceed).
        store
            .claim_job(&recon_job_row(80, "job-80", "executing", "execute", None))
            .await
            .unwrap();
        let wp = crate::workpad::FakeWorkpadStore::new();
        let gh = FakeBoundedPrLookup { number: None };
        let out = reconcile_before_dispatch(80, &store, &wp, &gh, NOW_72)
            .await
            .unwrap();
        assert_eq!(out.decision, ReconciliationDecision::Blocked);

        // AC6: a decision-log row AND a reconciliation_state row exist,
        // both carrying the sanitized rationale (operator-safe only).
        let db = dir.path().join("state.db");
        let conn = rusqlite::Connection::open(&db).unwrap();
        let dcount: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM reconciliation_decisions WHERE job_id='job-80'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(dcount, 1, "one decision-log row recorded");
        let scount: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM reconciliation_state WHERE job_id='job-80'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(scount, 1, "one reconciliation_state row upserted");
        let rationale: String = conn
            .query_row(
                "SELECT rationale FROM reconciliation_decisions WHERE job_id='job-80'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(rationale.contains("blocked"), "decision token: {rationale}");
        assert!(
            !rationale.contains("acct-seed"),
            "no raw account id leaks into the durable rationale: {rationale}"
        );
    }

    #[tokio::test]
    async fn proceed_records_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = crate::state::StateStore::open(&url).await.unwrap();
        // Never-claimed issue, no Workpad ⇒ Proceed ⇒ NO recorded rows.
        let wp = crate::workpad::FakeWorkpadStore::new();
        let gh = FakeBoundedPrLookup { number: None };
        let out = reconcile_before_dispatch(81, &store, &wp, &gh, NOW_72)
            .await
            .unwrap();
        assert_eq!(out.decision, ReconciliationDecision::Proceed);

        let db = dir.path().join("state.db");
        let conn = rusqlite::Connection::open(&db).unwrap();
        let dcount: i64 = conn
            .query_row("SELECT COUNT(*) FROM reconciliation_decisions", [], |r| {
                r.get(0)
            })
            .unwrap();
        let scount: i64 = conn
            .query_row("SELECT COUNT(*) FROM reconciliation_state", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(dcount, 0, "Proceed records NO decision-log row");
        assert_eq!(scount, 0, "Proceed upserts NO reconciliation_state row");
    }

    #[tokio::test]
    async fn impossible_prior_transition_is_a_loud_err() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = crate::state::StateStore::open(&url).await.unwrap();
        // job WITH a durable PR ⇒ classify Done (claim_state PrOpened).
        store
            .claim_job(&recon_job_row(82, "job-82", "verifying", "verify", Some("777")))
            .await
            .unwrap();
        // Seed a prior reconcile row whose claim_state is `Failed`
        // (terminal — rejects EVERY transition incl. →PrOpened).
        store
            .upsert_reconciliation_state(&crate::state::ReconciliationStateRow {
                job_id: "job-82".into(),
                attempt_id: "job-82-1".into(),
                issue_number: 82,
                claim_state: JobClaimState::Failed,
                lane_state: LaneState::Failed,
                decision: ReconciliationDecision::Failed,
                recovery_action: RecoveryAction::MarkFailed,
                stage: "verify".into(),
                stage_attempt_id: None,
                lease_id: None,
                cooldown_id: None,
                workpad_comment_id: None,
                branch_name: Some("overmind/issue-82".into()),
                pr_number: Some("777".into()),
                pr_url: Some("https://example/pr".into()),
                worktree_path: None,
                container_id: None,
                session_id: None,
                reconciled_at: NOW_72.into(),
                created_at: NOW_72.into(),
                updated_at: NOW_72.into(),
            })
            .await
            .unwrap();
        let wp = crate::workpad::FakeWorkpadStore::new();
        let gh = FakeBoundedPrLookup { number: None };
        let err = reconcile_before_dispatch(82, &store, &wp, &gh, NOW_72)
            .await
            .expect_err("a terminal prior claim_state must reject the transition LOUDLY");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("impossible claim-state transition")
                && msg.contains("job_claim_state_transition"),
            "loud typed #71 transition rejection: {msg}"
        );
    }
```

- [ ] **Step 2: Run tests to verify they fail (then pass — the orchestrator already exists from Task 3)**

Run: `cargo test -p overmind --lib reconcile_guard 2>&1 | tail -6`
Expected: these three tests are NEW assertions over the Task-3 orchestrator. They COMPILE immediately (orchestrator exists). Run once; if any FAIL, the failure pinpoints a real persistence/`try_transition` gap to fix in `reconcile_before_dispatch` before continuing. Expected after fix/confirm: all three `... ok`.

- [ ] **Step 3: Write minimal implementation**

The Task-3 orchestrator already records both rows on non-`Proceed`, skips recording on `Proceed`, and calls `try_transition` when a prior reconcile row exists. No new production code is required IF Step 2 is green. If `impossible_prior_transition_is_a_loud_err` fails, confirm the `if let Some(pr) = &ev.prior_reconcile { pr.claim_state.try_transition(outcome.claim_state).map_err(...)?; }` block is present and BEFORE `record_reconciliation_decision`; that exact block (from Task 3) is the implementation.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p overmind --lib reconcile_guard 2>&1 | tail -6`
Expected: PASS — `non_proceed_records_decision_and_state_rows_ac6`, `proceed_records_nothing`, `impossible_prior_transition_is_a_loud_err` all `... ok`; suite ends `... 0 failed`.

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/reconcile_guard.rs
git commit -m "$(cat <<'EOF'
Issue 72: reconcile_guard — AC6 persistence + Proceed-records-nothing + try_transition rejection coverage (Task 4)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

### Task 5: ADDITIVE `dispatch_once_reconciled` wrapper (D7) — bare `dispatch_once` byte-frozen — + AC7 integration tests

**Files:**
- Modify: `crates/master/src/dispatch.rs` (ADD a new `pub async fn dispatch_once_reconciled`; bare `dispatch_once` is NOT touched — byte-frozen, #62-safe — D1 explicitly permits "an additive insertion in `dispatch.rs`")
- Modify: `crates/master/src/reconcile_guard.rs` (no Noop seams — the wrapper threads the REAL `workpad`/`gh`; nothing test-gated is added to the non-test surface here)
- Modify: `crates/master/tests/dispatch_lifecycle.rs` (append the AC7 tests + a test-local `FakeWp` WorkpadStore + a test-local `FakeBoundedPrLookup`)
- Test: `crates/master/tests/dispatch_lifecycle.rs`, `crates/master/tests/all_cooldown_lifecycle.rs` (#64 non-regression, asserted UNCHANGED)

- [ ] **Step 1: Write the failing tests**

Append to `crates/master/tests/dispatch_lifecycle.rs` (the existing helpers `tmp_url`, `mk_cfg`, `acct`, `job_row`, `count`, `NOW`, `FakeReadyCandidateSource` are reused; add the imports + the test-local fakes + the AC7 tests). The AC7 tests exercise the REAL dispatch path through the new `dispatch_once_reconciled` wrapper (the operator path the `dispatch-once` CLI uses), threading test fakes for Workpad/gh:

```rust
use overmind::dispatch::{dispatch_once_reconciled, CandidateDisposition};
use overmind::reconcile_guard::BoundedPrLookup;
use overmind::workpad::{WorkpadComment, WorkpadStore};

// Test-local fakes (the crate's own `FakeWorkpadStore`/`FakeBoundedPrLookup`
// are `#[cfg(test)]`-gated inside the crate and NOT visible to this
// external integration-test crate). `FakeWp` mirrors
// `all_cooldown_lifecycle.rs:32-70` EXACTLY; `FakeBoundedPrLookup` is the
// minimal external impl of the `pub` `BoundedPrLookup` trait.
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

struct FakeBoundedPrLookup {
    number: Option<String>,
}
#[async_trait::async_trait]
impl BoundedPrLookup for FakeBoundedPrLookup {
    async fn open_pr_for_branch(&self, _branch: &str) -> anyhow::Result<Option<String>> {
        Ok(self.number.clone())
    }
}

/// AC7-1: clean proceed — a brand-new ready issue with no prior claim
/// still Starts through the `dispatch_once_reconciled` wrapper (the
/// guard is a no-op pass-through on Proceed; behaviour is unchanged
/// from #62's bare `dispatch_once`).
#[tokio::test]
async fn dispatch_once_clean_proceed_starts_unchanged() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(&[acct("acct-a")], AuditActorKind::Master, NOW)
        .await
        .unwrap();
    let (_f, cfg) = mk_cfg(2);
    let src = FakeReadyCandidateSource { numbers: vec![910] };
    let wp = FakeWp::new();
    let gh = FakeBoundedPrLookup { number: None };
    let (plan, summary) = dispatch_once_reconciled(&cfg, &store, &src, &wp, &gh, NOW)
        .await
        .unwrap();
    assert_eq!(summary.started, 1, "clean issue Starts: {plan:?}");
    assert!(plan.actions.iter().any(|a| matches!(
        a,
        DispatchAction::Start { issue_number: 910, .. }
    )));
    let db = dir.path().join("state.db");
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM account_leases WHERE released_at IS NULL"
        ),
        1,
        "clean proceed acquires exactly one lease (unchanged behaviour)"
    );
    // The guard recorded NO decision on a Proceed.
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM reconciliation_decisions"),
        0,
        "Proceed records no reconciliation decision"
    );
}

/// AC7-2: duplicate active job — a prior `executing` job (NOT leased,
/// so #62 would Tier-A resume it) is now GATED through the
/// `dispatch_once_reconciled` wrapper: the reconciliation guard
/// classifies `Blocked` (a duplicate-run conflict) ⇒ the issue never
/// enters the byte-frozen `dispatch_once` candidate list ⇒ surfaced as
/// Skip{AmbiguousReconcile}, NO lease.
#[tokio::test]
async fn dispatch_once_duplicate_active_job_is_gated_no_lease() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(&[acct("acct-a")], AuditActorKind::Master, NOW)
        .await
        .unwrap();
    store
        .claim_job(&job_row(920, "job-920", "executing", "execute", None))
        .await
        .unwrap();
    let (_f, cfg) = mk_cfg(4);
    let src = FakeReadyCandidateSource { numbers: vec![920] };
    let wp = FakeWp::new();
    let gh = FakeBoundedPrLookup { number: None };
    let (plan, summary) = dispatch_once_reconciled(&cfg, &store, &src, &wp, &gh, NOW)
        .await
        .unwrap();
    assert_eq!(summary.started, 0, "active job must NOT Start: {plan:?}");
    assert!(
        plan.actions.iter().any(|a| matches!(
            a,
            DispatchAction::Skip {
                issue_number: 920,
                reason: CandidateDisposition::AmbiguousReconcile,
            }
        )),
        "gated active job downgraded to Skip{{AmbiguousReconcile}}: {plan:?}"
    );
    let db = dir.path().join("state.db");
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM account_leases"),
        0,
        "duplicate-run prevention: NO lease acquired before the gate"
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM reconciliation_decisions WHERE job_id='job-920'"
        ),
        1,
        "the gating decision is recorded (AC6)"
    );
}

/// AC7-3: duplicate PR — PRE-#72-PLANNER NON-REGRESSION (honest framing,
/// Patch 6). This test does NOT exercise the #72 reconciliation gate:
/// the pre-existing #51/#62 PURE planner Skips a durable-`pr_number` row
/// as `ActivePr` BEFORE the candidate ever reaches `dispatch_once`'s
/// Start arm, so the #72 gate never runs for issue 930. It asserts only
/// that the pre-#72 duplicate-PR prevention still holds (issue NOT
/// Started, NO lease, DB-first, no gh). The #72 gate's duplicate-PR &
/// `Done` classification is GENUINELY covered by the `reconcile_guard`
/// unit tests (`d5_2_*`, `db_first_pr_skips_the_bounded_gh_call`,
/// `ambiguous_workpad_pr_opened_triggers_bounded_gh`) + the
/// `reconcile-dispatch` CLI verb + the `dispatch_once_reconciled`
/// Workpad-aware integration test below — NOT by this test.
#[tokio::test]
async fn dispatch_once_duplicate_pr_db_first_no_lease() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(&[acct("acct-a")], AuditActorKind::Master, NOW)
        .await
        .unwrap();
    store
        .claim_job(&job_row(930, "job-930", "verifying", "verify", Some("777")))
        .await
        .unwrap();
    let (_f, cfg) = mk_cfg(4);
    let src = FakeReadyCandidateSource { numbers: vec![930] };
    let wp = FakeWp::new();
    let gh = FakeBoundedPrLookup { number: None };
    let (plan, summary) = dispatch_once_reconciled(&cfg, &store, &src, &wp, &gh, NOW)
        .await
        .unwrap();
    assert_eq!(summary.started, 0, "duplicate PR must NOT Start: {plan:?}");
    // Pre-#72-planner non-regression: #51/#62's pure planner Skips a
    // pr_number row as ActivePr BEFORE the walk, so it never reaches the
    // Start arm and the #72 gate is NOT exercised here. This asserts the
    // pre-existing duplicate-PR prevention only: issue NOT started, NO
    // lease/PR-redispatch (DB-first, no gh).
    assert!(
        !plan.actions.iter().any(|a| matches!(
            a,
            DispatchAction::Start { issue_number: 930, .. }
        )),
        "issue 930 (durable PR) must never Start: {plan:?}"
    );
    let db = dir.path().join("state.db");
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM account_leases"),
        0,
        "pre-#72 duplicate-PR prevention: NO lease (DB-first, no gh)"
    );
}

/// AC7-4: parked-`pending` job RESUMES through the gate (Patch 1 + Patch
/// 3 semantics). This case REACHES the #72 gate's `Resume` continuation
/// path.
///
/// EXECUTION DEVIATION (plan==code sync): the plan assumed round-1
/// `dispatch_once_reconciled` would park the job `pending` via bare
/// `dispatch_once`; however bare `dispatch_once` does NOT do this (that
/// is `dispatch_once_with_pending`). The test instead pre-seeds the
/// parked state directly: `claim_job` sets the job `executing`, then
/// `record_selection{outcome_kind="all_cooldown"}` records the durable
/// all-cooldown evidence, then `set_job_state("pending")` transitions it
/// — reproducing the `parked_all_cooldown=true` Tier-A condition that
/// `dispatch_once_with_pending` would leave behind. Then a single
/// `dispatch_once_reconciled` call classifies `Resume` and continues.
/// Assertion intent unchanged (Resume → Start, no `AmbiguousReconcile`,
/// 0 reconciliation_decisions rows).
/// — a LEGITIMATE NON-CONFLICTING CONTINUATION (the AC1/AC5 resume path)
/// — so it CONTINUES to lease acquisition and is STARTED, and NO gating
/// reconciliation decision row is recorded for a clean Resume. (This is
/// the Proceed-or-Resume-continues rule that keeps #64's all-cooldown-
/// resume contract passing.)
#[tokio::test]
async fn dispatch_once_parked_pending_resumes_through_gate() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(&[acct("acct-a")], AuditActorKind::Master, NOW)
        .await
        .unwrap();
    // Cool the ONLY account (mirrors all_cooldown_lifecycle.rs:426-443).
    store
        .record_cooldown(
            &CooldownRecordInput {
                account_id: "acct-a".to_string(),
                provider: "claude".to_string(),
                classifier_reason: "rate_limited".to_string(),
                confidence: "high".to_string(),
                source: "http_status".to_string(),
                stage_attempt_id: None,
                cooldown_started_at: NOW.to_string(),
                cooldown_until: "2099-01-01T00:00:00.000Z".to_string(),
                clamp_evidence: None,
            },
            None,
            NOW,
        )
        .await
        .unwrap();
    // Claim issue 940 (the OLDER claimed job; it becomes all-cooldown
    // pending in round 1 — mirrors all_cooldown_lifecycle.rs:444-446).
    store
        .claim_job(&job_row(940, "job-940", "executing", "execute", None))
        .await
        .unwrap();
    let (_f, cfg) = mk_cfg(1); // exactly ONE lane (mirror #64)
    let wp = FakeWp::new();
    let gh = FakeBoundedPrLookup { number: None };
    let db = dir.path().join("state.db");

    // Round 1: only issue 940 ready, account cooled -> dispatch_once
    // records the `all_cooldown` selection and parks the job `pending`,
    // zero leases (mirror all_cooldown_lifecycle.rs:449-476).
    let src1 = FakeReadyCandidateSource { numbers: vec![940] };
    let (_p1, _s1) = dispatch_once_reconciled(&cfg, &store, &src1, &wp, &gh, NOW)
        .await
        .unwrap();
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM account_leases"),
        0,
        "round 1: zero leases while all-cooled"
    );
    assert_eq!(
        store.find_job_by_issue(940).await.unwrap().unwrap().state,
        "pending",
        "round 1: issue 940 parked pending"
    );

    // Clear the cooldown (mirror all_cooldown_lifecycle.rs:477-483).
    store
        .clear_cooldown("acct-a", AuditActorKind::Operator, NOW, None)
        .await
        .unwrap();

    // Round 2: the parked `pending` job classifies `Resume` (consistent
    // evidence, no lease/PR, no observable Workpad disagreement) ⇒ it
    // CONTINUES to lease acquisition (Patch-1 Proceed-or-Resume rule) and
    // is STARTED. A clean Resume records NO gating decision row.
    let later = "2026-05-19T02:00:00.000Z";
    let src2 = FakeReadyCandidateSource { numbers: vec![940] };
    let (plan2, summary2) = dispatch_once_reconciled(&cfg, &store, &src2, &wp, &gh, later)
        .await
        .unwrap();
    assert_eq!(
        summary2.started, 1,
        "round 2: the parked pending job RESUMES into a Start (Resume continues like Proceed): {plan2:?}"
    );
    assert!(
        plan2.actions.iter().any(|a| matches!(
            a,
            DispatchAction::Start { issue_number: 940, .. }
        )),
        "round 2: issue 940 Started via the Resume continuation path: {plan2:?}"
    );
    assert!(
        !plan2.actions.iter().any(|a| matches!(
            a,
            DispatchAction::Skip {
                issue_number: 940,
                reason: CandidateDisposition::AmbiguousReconcile,
            }
        )),
        "a clean Resume must NOT be downgraded to Skip{{AmbiguousReconcile}}: {plan2:?}"
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM account_leases WHERE released_at IS NULL"
        ),
        1,
        "round 2: the resumed pending job holds exactly one lease"
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM reconciliation_decisions WHERE job_id='job-940'"
        ),
        0,
        "a clean Resume is a non-conflicting continuation — NO gating decision row recorded (Patch-1/Patch-3 semantics)"
    );
}

/// AC7-5: ambiguous source-of-truth — PRE-#72-PLANNER NON-REGRESSION
/// (honest framing, Patch 6). This test does NOT exercise the #72
/// reconciliation gate: the pre-existing #51/#62 PURE planner maps any
/// non-empty prior row in an unknown jobs.state to a reject/surface
/// `AmbiguousReconcile` Skip BEFORE the candidate reaches
/// `dispatch_once`'s Start arm, so the #72 gate never runs for issue
/// 950. It asserts only that the pre-#72 ambiguous-prior prevention
/// still holds (issue NOT Started, NO lease). The #72 gate's ambiguous /
/// `PendingAttach` classification is GENUINELY covered by the
/// `reconcile_guard` unit tests (`d5_6_*`, `d5_total_*`,
/// `invariant_never_proceed_*`) + the `reconcile-dispatch` CLI verb +
/// the `dispatch_once_reconciled` Workpad-aware integration test — NOT
/// by this test.
#[tokio::test]
async fn dispatch_once_ambiguous_source_of_truth_is_gated() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(&[acct("acct-a")], AuditActorKind::Master, NOW)
        .await
        .unwrap();
    // An unknown jobs.state — #51/#62's frozen pure planner maps any
    // non-empty prior row to a reject/surface verdict BEFORE the walk,
    // so the #72 gate is NOT exercised here.
    store
        .claim_job(&job_row(950, "job-950", "weird-unknown", "plan", None))
        .await
        .unwrap();
    let (_f, cfg) = mk_cfg(4);
    let src = FakeReadyCandidateSource { numbers: vec![950] };
    let wp = FakeWp::new();
    let gh = FakeBoundedPrLookup { number: None };
    let (plan, summary) = dispatch_once_reconciled(&cfg, &store, &src, &wp, &gh, NOW)
        .await
        .unwrap();
    assert_eq!(summary.started, 0, "ambiguous prior must NOT Start: {plan:?}");
    let db = dir.path().join("state.db");
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM account_leases"),
        0,
        "pre-#72 ambiguous-prior prevention: NO lease"
    );
}

/// AC2/AC4 at the REAL dispatch path: a Workpad-aware integration case
/// proving `dispatch_once_reconciled` consults the REAL (test-fake)
/// Workpad + bounded gh. A prior `verifying` job with NO durable
/// `pr_number` but a Workpad whose machine block is `pr_opened` is
/// AMBIGUOUS ⇒ the wrapper consults the bounded gh (which finds PR
/// #424) ⇒ the guard classifies `Done` ⇒ gated, NO lease, decision
/// recorded. This is the case the bare byte-frozen `dispatch_once`
/// (no Workpad/gh) could NEVER detect — it is the AC2/AC4 coverage at
/// the operator dispatch path.
#[tokio::test]
async fn dispatch_once_reconciled_consults_workpad_and_bounded_gh() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(&[acct("acct-a")], AuditActorKind::Master, NOW)
        .await
        .unwrap();
    // Prior job, NO durable pr_number (DB inconclusive on PR).
    store
        .claim_job(&job_row(960, "job-960", "verifying", "verify", None))
        .await
        .unwrap();
    // A Workpad whose machine block says pr_opened (issue-side source) —
    // disagrees with the DB (no pr_number) ⇒ ambiguous ⇒ bounded gh.
    let wp = FakeWp::new();
    wp.create(
        960,
        &overmind::workpad::render_workpad_body(&overmind::workpad::WorkpadClaim {
            job_id: "job-960".into(),
            attempt_id: "job-960-att-1".into(),
            issue_number: 960,
            state: overmind::workpad::WorkpadState::PrOpened,
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeef".into(),
            account: "acct-seed".into(),
            lane: "lane-0".into(),
            stage: "verify".into(),
            updated_at: NOW.into(),
            last_heartbeat_at: None,
            blocked: None,
        }),
    )
    .await
    .unwrap();
    // The bounded gh lookup finds an existing PR for the branch.
    let gh = FakeBoundedPrLookup {
        number: Some("424".into()),
    };
    let (_f, cfg) = mk_cfg(4);
    let src = FakeReadyCandidateSource { numbers: vec![960] };
    let (plan, summary) = dispatch_once_reconciled(&cfg, &store, &src, &wp, &gh, NOW)
        .await
        .unwrap();
    assert_eq!(
        summary.started, 0,
        "Workpad pr_opened + gh-found PR ⇒ Done ⇒ NOT Started: {plan:?}"
    );
    let db = dir.path().join("state.db");
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM account_leases"),
        0,
        "Workpad/gh-detected duplicate-PR: NO lease"
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM reconciliation_decisions WHERE job_id='job-960'"
        ),
        1,
        "the Done (conflict) decision is recorded (AC6) — proves the wrapper consulted the real Workpad + bounded gh (AC2/AC4)"
    );
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p overmind --test dispatch_lifecycle 2>&1 | tail -12`
Expected: FAIL to compile — `cannot find function dispatch_once_reconciled in module overmind::dispatch` (the additive wrapper does not exist yet). Confirm the missing-symbol compile error before implementing.

- [ ] **Step 3: Write minimal implementation (ADDITIVE wrapper; bare `dispatch_once` BYTE-FROZEN)**

Bare `crates/master/src/dispatch.rs::dispatch_once` is **NOT touched** — it stays byte-frozen (#62-safe). Instead ADD a new public async wrapper to `crates/master/src/dispatch.rs`, placed immediately AFTER the `dispatch_once` function ends (after its closing `}` near line ~830), mirroring PRECISELY how `plan_gate.rs::dispatch_once_with_pending` (~lines 2367-2412) relates to the byte-frozen `dispatch_once` (call-the-frozen-fn + compose around it, return the same tuple shape). The wrapper runs the reconciliation gate with the REAL `workpad` + `gh` for each ready candidate BEFORE delegating, so a gated (conflict) issue never enters `dispatch_once`'s candidate list and acquires NO lease (the AC3 "before lease acquisition" guarantee), while a `Proceed` OR `Resume` candidate passes through to the byte-frozen `dispatch_once` unchanged (Patch-1 Proceed-or-Resume-continues rule):

```rust
/// #72 D7/AC1/AC2/AC3/AC4: the reconciliation-first dispatch wrapper.
/// ADDITIVE — bare `dispatch_once` is byte-FROZEN (#62-safe); this is
/// the operator dispatch path (the `dispatch-once` CLI routes here).
/// Mirrors `plan_gate.rs::dispatch_once_with_pending`'s relationship to
/// the frozen `dispatch_once`: it composes AROUND it. For each ready
/// candidate it runs the reconciliation guard with the REAL `workpad` +
/// `gh` BEFORE any lease: a `Proceed` OR `Resume` decision CONTINUES
/// (the AC1/AC5 resume path — behavior-equivalent to today; preserves
/// #64's all-cooldown-resume contract), every conflict
/// (`Blocked`/`PendingAttach`/`Failed`/`Done`/`Requeue`) is downgraded
/// to a `Skip{AmbiguousReconcile}` (NO lease, NO worker/lane) and
/// surfaced via `tracing::warn!`. The continuing issues are passed to
/// the byte-frozen `dispatch_once` via an in-process filtered
/// `ReadyCandidateSource`, so its existing acquire/record/touch
/// machinery runs UNCHANGED for them. SEPARATE from the byte-frozen #51
/// claim-time duplicate-dispatch guard.
pub async fn dispatch_once_reconciled(
    cfg: &crate::config::MasterConfig,
    state: &crate::state::StateStore,
    source: &dyn ReadyCandidateSource,
    workpad: &dyn crate::workpad::WorkpadStore,
    gh: &dyn crate::reconcile_guard::BoundedPrLookup,
    now: &str,
) -> anyhow::Result<(DispatchPlan, DispatchSummary)> {
    use anyhow::Context as _;

    // ---- 1. THE one bounded GitHub call (same as dispatch_once AC7).
    let ready: Vec<u64> = source
        .list_ready()
        .await
        .context("dispatch_once_reconciled: listing ready-for-agent candidates")?;

    // ---- 2. Gate each ready candidate with the REAL workpad + gh
    // BEFORE any lease. Proceed/Resume continue; conflicts are gated.
    let mut continuing: Vec<u64> = Vec::with_capacity(ready.len());
    let mut gated: Vec<DispatchAction> = Vec::new();
    for issue in ready {
        let recon = crate::reconcile_guard::reconcile_before_dispatch(
            issue, state, workpad, gh, now,
        )
        .await
        .with_context(|| {
            format!("dispatch_once_reconciled: reconcile gate for issue {issue}")
        })?;
        if matches!(
            recon.decision,
            crate::reconciliation::ReconciliationDecision::Proceed
                | crate::reconciliation::ReconciliationDecision::Resume
        ) {
            continuing.push(issue);
        } else {
            tracing::warn!(
                "dispatch_once_reconciled: issue {issue} GATED by the reconciliation guard \
                 (decision={} recovery={}): {}",
                recon.decision.as_str(),
                recon.recovery.as_str(),
                recon.rationale
            );
            gated.push(DispatchAction::Skip {
                issue_number: issue,
                reason: CandidateDisposition::AmbiguousReconcile,
            });
        }
    }

    // ---- 3. Delegate the continuing candidates to the BYTE-FROZEN
    // dispatch_once via an in-process filtered source (gated issues
    // never enter its candidate list ⇒ they acquire NO lease).
    struct FilteredSource(Vec<u64>);
    #[async_trait::async_trait]
    impl ReadyCandidateSource for FilteredSource {
        async fn list_ready(&self) -> anyhow::Result<Vec<u64>> {
            Ok(self.0.clone())
        }
    }
    let filtered = FilteredSource(continuing);
    let (inner_plan, _inner_summary) =
        crate::dispatch::dispatch_once(cfg, state, &filtered, now)
            .await
            .context("dispatch_once_reconciled: dispatch_once (continuing candidates)")?;

    // ---- 4. Merge the gated Skips with the frozen inner plan and
    // recompute the summary (same shape dispatch_once recomputes).
    let mut actions = inner_plan.actions;
    actions.extend(gated);
    let mut started = 0u32;
    let mut skipped = 0u32;
    let mut no_eligible = 0u32;
    let mut queued = 0u32;
    for a in &actions {
        match a {
            DispatchAction::Start { .. } => started += 1,
            DispatchAction::Skip { .. } => skipped += 1,
            DispatchAction::NoEligibleAccount { .. } => no_eligible += 1,
            DispatchAction::Queued { .. } => queued += 1,
        }
    }
    let summary = DispatchSummary {
        started,
        skipped,
        no_eligible,
        queued,
        lane_capacity: inner_plan.summary.lane_capacity,
        in_flight_before: inner_plan.summary.in_flight_before,
    };
    let final_plan = DispatchPlan {
        actions,
        summary,
    };
    Ok((final_plan, summary))
}
```

No Noop seams are added to `reconcile_guard.rs` (the wrapper threads the REAL `workpad`/`gh`; the in-`dispatch_once` Noop path of the pre-patch plan is removed in favor of this additive wrapper). Bare `dispatch_once` is byte-unchanged — so the existing #62 test `dispatch_once_ac4_resumable_preferred_over_new` (which calls bare `dispatch_once`) is UNAFFECTED and stays green UNCHANGED (NOT re-shaped — it never reaches the gate because it does not call the wrapper).

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p overmind --test dispatch_lifecycle 2>&1 | tail -8`
Expected: PASS — the AC7 tests `... ok` (`dispatch_once_clean_proceed_starts_unchanged`, `dispatch_once_duplicate_active_job_is_gated_no_lease`, `dispatch_once_duplicate_pr_db_first_no_lease`, `dispatch_once_parked_pending_resumes_through_gate`, `dispatch_once_ambiguous_source_of_truth_is_gated`, `dispatch_once_reconciled_consults_workpad_and_bounded_gh`), AND every pre-existing #62 `dispatch_lifecycle` test still `... ok` UNCHANGED (including `dispatch_once_ac4_resumable_preferred_over_new` — bare `dispatch_once` is byte-frozen, so there is NO #62 regression to re-shape). Suite ends `... 0 failed`.

- [ ] **Step 5: #64 all-cooldown-resume non-regression (Patch 2 — the Proceed-or-Resume-continues linchpin proof)**

Patch-1's Proceed-or-Resume-continues rule MUST keep #64's documented all-cooldown-resume contract passing WITHOUT modifying #64's test. Run:

Run: `cargo test -p overmind --test all_cooldown_lifecycle 2>&1 | tail -6`
Expected: FULLY green — `... 0 failed`. In particular `crates/master/tests/all_cooldown_lifecycle.rs::dispatch_resumes_older_pending_before_newer_ready_after_clear` MUST be green and UNMODIFIED: issue 81 parks `pending` under all-cooldown, then after the cooldown clears the parked `pending` job classifies `Resume` → continues (Patch-1) → Starts before the newer ready issue (the FROZEN Tier-A promotion). This test calls `plan_gate.rs::dispatch_once_with_pending` → bare `dispatch_once`, which is byte-frozen, so it is independent of the wrapper; the assertion here is that the Patch-1 semantics (Resume is a continuation, NOT a Skip) keep #64's contract intact. **If a future executor finds `dispatch_resumes_older_pending_before_newer_ready_after_clear` red, Patch 1 (Proceed-or-Resume-continues) was misapplied — do NOT modify that #64 test; fix the guard.**

- [ ] **Step 6: Full non-regression of the dispatch unit tests**

Run: `cargo test -p overmind --lib dispatch 2>&1 | tail -6`
Expected: PASS — every `dispatch_tests::*` (pure `plan_dispatch` tests) is UNCHANGED by #72 (the gate lives only in the additive `dispatch_once_reconciled` wrapper, not the pure planner and not bare `dispatch_once`). Suite ends `... 0 failed`.

- [ ] **Step 7: Commit**

```bash
git add crates/master/src/dispatch.rs crates/master/tests/dispatch_lifecycle.rs
git commit -m "$(cat <<'EOF'
Issue 72: dispatch — additive dispatch_once_reconciled wrapper (bare dispatch_once byte-frozen) + AC7 integration cases + #64 non-regression (Task 5)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

### Task 6: `reconcile-dispatch` read-only CLI verb (D8) + route `dispatch-once` CLI through `dispatch_once_reconciled` (Patch 5) + exit-code tests

**Files:**
- Modify: `crates/master/src/main.rs` (add `ReconcileDispatch` to `enum Commands`, a match arm, a `run_reconcile_dispatch` fn; AND route `run_dispatch_once` through `dispatch_once_reconciled` with the real `GhWorkpadStore` + `GhBoundedPrLookup` — Patch 5)
- Modify: `crates/master/tests/cli.rs` (append exit-code tests + the `install_fake_gh` helper)
- Test: `crates/master/tests/cli.rs`

- [ ] **Step 1: Write the failing tests**

`crates/master/tests/cli.rs` already defines the canonical binary helper at lines 31-33:

```rust
fn bin() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_BIN_EXE_overmind"))
}
```

Invoke the built `overmind` binary with `std::process::Command::new(bin())` (exactly as the existing `cli.rs` tests do, e.g. `version_flag_prints_version_and_exits_zero` and the `dispatch-once` test). DO NOT use a placeholder `overmind_bin()` — use `Command::new(bin())`.

CRITICAL (Patch 4): `run_reconcile_dispatch` eagerly calls `GhWorkpadStore::from_repo_path(repo_path)`, which unconditionally shells `gh repo view --json nameWithOwner -q .nameWithOwner` (`workpad.rs:237-261`) and the bounded-PR path may shell `gh pr list`. With NO fake `gh` and a remote-less tempdir those `gh` calls fail and the verb exits 1 — so `reconcile_dispatch_clean_issue_exits_0` and `reconcile_dispatch_gated_issue_exits_2` MUST install the PROVEN fake-`gh` PATH-shim (mirrors `crates/master/tests/cli.rs` lines ~1538-1564: `gh repo view` → a slug, `gh pr list` → `[]`) with `.env("PATH", <shim_dir>:<orig PATH>)` and pass `--repo-path <repo_dir>`. The fake-`gh` shim helper to add and reuse in those two tests:

```rust
/// Install a fake `gh` first on PATH: `repo view` → a slug, `pr list` →
/// `[]`, anything else → exit 0. Returns (shim_bin_dir, repo_dir).
/// Mirrors crates/master/tests/cli.rs:1538-1564 (proven in the
/// dispatch-once CLI test).
fn install_fake_gh(dir: &std::path::Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let bin_dir = dir.join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let gh_path = bin_dir.join("gh");
    std::fs::write(
        &gh_path,
        r#"#!/usr/bin/env bash
set -euo pipefail
if [[ "${1:-}" == "repo" && "${2:-}" == "view" ]]; then
  echo "Ciscodefran/overmind"; exit 0
fi
if [[ "${1:-}" == "pr" && "${2:-}" == "list" ]]; then
  echo '[]'; exit 0
fi
exit 0
"#,
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perm = std::fs::metadata(&gh_path).unwrap().permissions();
        perm.set_mode(0o755);
        std::fs::set_permissions(&gh_path, perm).unwrap();
    }
    let repo_dir = dir.join("repo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    (bin_dir, repo_dir)
}
```

Append these tests (using `Command::new(bin())` and, for the clean/gated cases, `install_fake_gh` + `.env("PATH", ...)` + `--repo-path`). `reconcile_dispatch_infra_error_on_missing_db_exits_1` is kept AS-IS (no shim — the missing-DB infra error fires before any `gh`):

```rust
#[test]
fn reconcile_dispatch_infra_error_on_missing_db_exits_1() {
    // DB open error (parent path is a file, so create_dir_all fails) ⇒
    // infra error ⇒ exit 1 (mirrors select-account / dispatch-once
    // infra-failure convention). The DB error fires BEFORE
    // GhWorkpadStore::from_repo_path is ever reached (no fake gh needed).
    //
    // EXECUTION DEVIATION (plan==code sync): the plan used
    // `sqlite://{tmp}/nope/state.db` with no file at `nope`, assuming
    // that would fail. It does NOT: `StateStore::open` calls
    // `create_dir_all` which would silently create the directory. The
    // test instead pre-creates a FILE at `nope` so that `create_dir_all`
    // fails with ENOTDIR (the path exists as a file, not a directory),
    // which triggers the infra-error exit 1 before slug resolution.
    let tmp = tempfile::tempdir().unwrap();
    // Create a FILE at "nope" so that StateStore::open's create_dir_all
    // fails with EEXIST (the path exists as a file, not a directory).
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
    // No fake gh needed: the DB-open infra error fires (exit 1)
    // BEFORE GhWorkpadStore::from_repo_path is ever reached.
    let out = std::process::Command::new(bin())
        .args(["--config", cfg.to_str().unwrap(), "reconcile-dispatch", "--issue", "1"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "DB open error ⇒ infra exit 1");
}

#[test]
fn reconcile_dispatch_clean_issue_exits_0() {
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
    // Pre-create + migrate the DB so it is a clean store with no jobs
    // (open() runs migrations); a never-claimed issue ⇒ Proceed ⇒ exit 0.
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let url = format!("sqlite://{}", db.display());
        overmind::state::StateStore::open(&url).await.unwrap();
    });
    // Patch 4: fake `gh` (repo view → slug, pr list → []) first on PATH
    // so GhWorkpadStore::from_repo_path succeeds in a remote-less tmp.
    let (bin_dir, repo_dir) = install_fake_gh(tmp.path());
    let orig_path = std::env::var("PATH").unwrap_or_default();
    let new_path = format!("{}:{}", bin_dir.display(), orig_path);
    let out = std::process::Command::new(bin())
        .env("PATH", &new_path)
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "reconcile-dispatch",
            "--issue",
            "12345",
            "--repo-path",
            repo_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "clean issue ⇒ Proceed ⇒ exit 0");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("proceed"), "prints the decision: {stdout}");
}

#[test]
fn reconcile_dispatch_gated_issue_exits_2() {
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
    // Seed an `executing` prior job for issue 999 ⇒ Blocked ⇒ exit 2.
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let url = format!("sqlite://{}", db.display());
        let store = overmind::state::StateStore::open(&url).await.unwrap();
        store
            .claim_job(&overmind::state::JobRow {
                job_id: "job-999".into(),
                attempt_id: "job-999-1".into(),
                issue_number: 999,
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
                branch_name: Some("overmind/issue-999".into()),
                pr_number: None,
                pr_url: None,
                last_heartbeat_at: None,
            })
            .await
            .unwrap();
    });
    // Patch 4: fake `gh` (repo view → slug, pr list → []) first on PATH
    // so GhWorkpadStore::from_repo_path succeeds in a remote-less tmp.
    let (bin_dir, repo_dir) = install_fake_gh(tmp.path());
    let orig_path = std::env::var("PATH").unwrap_or_default();
    let new_path = format!("{}:{}", bin_dir.display(), orig_path);
    let out = std::process::Command::new(bin())
        .env("PATH", &new_path)
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "reconcile-dispatch",
            "--issue",
            "999",
            "--repo-path",
            repo_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "gated decision ⇒ exit 2");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("blocked"), "prints the gating decision: {stderr}");
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p overmind --test cli reconcile_dispatch 2>&1 | tail -8`
Expected: FAIL — clap rejects the unknown `reconcile-dispatch` subcommand (exit code ≠ expected; e.g. exit 2 for a clap parse error on the clean/infra cases). Confirm the verb does not yet exist.

- [ ] **Step 3: Write minimal implementation**

In `crates/master/src/main.rs`, add this variant to `enum Commands` (place it immediately AFTER the `DispatchOnce { .. }` variant, before `AccountDisable`):

```rust
    /// Phase 2c (#72): diagnostic — run the reconciliation-first dispatch
    /// guard for one issue (read durable evidence DB-first, classify, and
    /// record a sanitized reconciliation decision on a conflict/gating
    /// outcome). READ-ONLY of dispatch: it acquires NO lease, allocates
    /// NO worker/lane, runs NO stage, and never writes/corrects the
    /// GitHub Workpad. SEPARATE from the #51 claim-time duplicate-dispatch
    /// guard. Exit 0 on a CONTINUE decision (`proceed` OR `resume` — the
    /// AC1/AC5 resume path), 2 on a conflict/gating decision
    /// (`blocked`/`pending_attach`/`failed`/`done`/`requeue`), 1 on infra
    /// error.
    ReconcileDispatch {
        /// Issue number to reconcile-check.
        #[arg(long)]
        issue: u64,
        /// Prepared local repo (used to resolve the GitHub repo slug for
        /// the bounded duplicate-PR lookup on ambiguous evidence).
        #[arg(long, value_name = "PATH", default_value = ".")]
        repo_path: std::path::PathBuf,
    },
```

Add the match arm in `fn main`'s `match cli.command { ... }` (immediately after the `Some(Commands::DispatchOnce { repo_path }) => run_dispatch_once(&cli.config, &repo_path),` line):

```rust
        Some(Commands::ReconcileDispatch { issue, repo_path }) => {
            run_reconcile_dispatch(&cli.config, issue, &repo_path)
        }
```

Add this function (place it immediately AFTER `fn run_dispatch_once` ends, before `fn run_claim_issue`):

```rust
fn run_reconcile_dispatch(
    config_path: &std::path::Path,
    issue: u64,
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
        // Resolve the repo slug for the bounded duplicate-PR lookup (used
        // ONLY on ambiguous evidence — AC4). A slug-resolution failure is
        // infra (exit 1), mirroring dispatch-once.
        let repo = match overmind::workpad::GhWorkpadStore::from_repo_path(repo_path) {
            Ok(w) => w.slug().to_string(),
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "reconcile-dispatch: resolving repo slug failed: {e:#}"
                );
                return ExitCode::from(1);
            }
        };
        let workpad = overmind::workpad::GhWorkpadStore::for_repo(repo.clone());
        let gh = overmind::reconcile_guard::GhBoundedPrLookup { repo };
        let now = overmind::protocol::now_rfc3339();
        match overmind::reconcile_guard::reconcile_before_dispatch(
            issue, &state, &workpad, &gh, &now,
        )
        .await
        {
            Ok(outcome) => {
                let line = format!(
                    "issue {issue}: decision={} recovery={} claim_state={} lane_state={} — {}",
                    outcome.decision.as_str(),
                    outcome.recovery.as_str(),
                    outcome.claim_state.as_str(),
                    outcome.lane_state.as_str(),
                    outcome.rationale
                );
                // Patch-1 semantics: `Proceed` OR `Resume` is a CONTINUE
                // (the AC1/AC5 resume path) ⇒ exit 0; every conflict/
                // gating decision ⇒ exit 2.
                if matches!(
                    outcome.decision,
                    overmind::reconciliation::ReconciliationDecision::Proceed
                        | overmind::reconciliation::ReconciliationDecision::Resume
                ) {
                    println!("{line}");
                    ExitCode::SUCCESS
                } else {
                    let _ = writeln!(io::stderr(), "{line}");
                    ExitCode::from(2)
                }
            }
            Err(e) => {
                let _ = writeln!(io::stderr(), "reconcile-dispatch failed: {e:#}");
                ExitCode::from(1)
            }
        }
    })
}
```

- [ ] **Step 4: Route the operator `dispatch-once` CLI through `dispatch_once_reconciled` (Patch 5 — make AC2/AC4 real on the operator path)**

The running operator dispatch path is the `dispatch-once` CLI → `run_dispatch_once` (`main.rs:1125-1177`). It currently calls bare `overmind::dispatch::dispatch_once(&cfg, &state, &source, &now)` (line ~1163), which does NO Workpad/gh — so AC2 (pending/blocked/pr_opened **Workpad** detection) and AC4 (bounded GitHub lookup on ambiguity) would be UNMET at the real dispatch path. Re-point that ONE call at the additive `dispatch_once_reconciled` wrapper with the real `GhWorkpadStore` + `GhBoundedPrLookup` (the repo slug is already resolved in that fn via `GhWorkpadStore::from_repo_path`). Replace ONLY the `match overmind::dispatch::dispatch_once(&cfg, &state, &source, &now).await {` site in `run_dispatch_once` with:

```rust
        let workpad = overmind::workpad::GhWorkpadStore::for_repo(repo.clone());
        let gh = overmind::reconcile_guard::GhBoundedPrLookup { repo: repo.clone() };
        let source = overmind::dispatch::GhReadyCandidateSource { repo };
        let now = overmind::protocol::now_rfc3339();
        match overmind::dispatch::dispatch_once_reconciled(
            &cfg, &state, &source, &workpad, &gh, &now,
        )
        .await
        {
```

(The existing `let source = overmind::dispatch::GhReadyCandidateSource { repo };` line is replaced by the three-line `workpad`/`gh`/`source` block above so `repo` is reused for all three — `repo` is the already-resolved slug `String` from the `GhWorkpadStore::from_repo_path(repo_path)` step just above; the rest of `run_dispatch_once` — the `Ok((plan, summary)) => { … sanitize_dispatch_summary … }` / `Err` arms — is UNCHANGED. Bare `dispatch_once` is NOT referenced by the CLI anymore but stays byte-frozen for #62 callers/tests and the `dispatch_once_with_pending` precedent.) Re-run `cargo test -p overmind --test cli 2>&1 | tail -6` and confirm the existing `dispatch-once` CLI test (the fake-`gh` one at `cli.rs:~1538`) still passes UNCHANGED — its fake `gh issue list` → `501\n502` + `gh pr list` (now reachable on ambiguity) must still yield the same `started=`/`queued=` sanitized summary (clean issues 501/502 ⇒ `Proceed` ⇒ pass-through, behavior-equivalent).

- [ ] **Step 5: Run tests to verify they pass**

Run: `cargo test -p overmind --test cli reconcile_dispatch 2>&1 | tail -8`
Expected: PASS — `reconcile_dispatch_infra_error_on_missing_db_exits_1`, `reconcile_dispatch_clean_issue_exits_0`, `reconcile_dispatch_gated_issue_exits_2` all `... ok`. Also run `cargo test -p overmind --test cli 2>&1 | tail -4` and confirm the pre-existing `dispatch-once` CLI test still `... ok` (Patch-5 routing is behavior-equivalent for clean `Proceed` candidates).

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/main.rs crates/master/tests/cli.rs
git commit -m "$(cat <<'EOF'
Issue 72: main — read-only reconcile-dispatch verb + route dispatch-once CLI through dispatch_once_reconciled + exit-code tests (Task 6)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

### Task 7: CONTEXT.md glossary term (D9)

**Files:**
- Modify: `CONTEXT.md` (insert after line 177 — the `**Recovery Action**:` term's `_Avoid_:` line — before `**Workpad Liveness Exposure**:`)

- [ ] **Step 1: Confirm the anchor**

Run: `grep -n '\*\*Recovery Action\*\*\|_Avoid_: recovery step, remediation, action blob\|\*\*Workpad Liveness Exposure\*\*' CONTEXT.md`
Expected: `**Recovery Action**:` at line ~175, its `_Avoid_: recovery step, remediation, action blob` at line ~177, `**Workpad Liveness Exposure**:` at line ~179. The new term is inserted between line 177 and line 179 (immediately after the Recovery Action `_Avoid_:` line, with one blank line separating).

- [ ] **Step 2: Insert the term**

After the line `_Avoid_: recovery step, remediation, action blob` and its following blank line, insert (preserving the existing `**Term**:` / body / `_Avoid_:` / blank-line style):

```markdown
**Reconciliation-First Dispatch Guard**:
The master-owned DISPATCH-TIME reconciliation gate (`reconcile_guard` module, Issue #72): for each ready dispatch candidate it reads durable evidence DB-FIRST (`find_job_by_issue`, `job_has_active_lease`, `active_cooldown_for`, `get_reconciliation_state`, the Workpad machine block), classifies it with the PURE total fail-closed `classify_reconcile` into a #71 **Reconciliation Decision** + **Recovery Action** + **Job Claim State** + **Lane State**, records a sanitized **Reconciliation Decision** (`record_reconciliation_decision` + `upsert_reconciliation_state`, rejecting impossible #71 transitions via `try_transition`) on ANY CONFLICT/gating outcome (any decision that is NOT `proceed` AND NOT `resume`) (AC6), and GATES dispatch (via the additive `dispatch_once_reconciled` wrapper — bare `dispatch_once` byte-frozen) BEFORE account-lease acquisition and worker/lane allocation so a `proceed` OR `resume` decision CONTINUES (the AC1/AC5 resume path — `resume` is a legitimate non-conflicting continuation, behavior-equivalent to `proceed`, preserving #64's all-cooldown-resume contract), and every conflict (`blocked`/`pending_attach`/`failed`/`done`/`requeue`) → the existing `Skip{AmbiguousReconcile}` downgrade, NO lease. Duplicate-PR prevention is DB-first: a durable `JobRow.pr_number` ⇒ `done` with NO GitHub call; a bounded `gh pr list --head <branch> --state all` (the production `GhBoundedPrLookup`, shaped like `dispatch.rs::GhReadyCandidateSource`'s `-R <repo>` + `spawn_blocking`) runs ONLY on ambiguous/conflicting evidence (AC4). The pending/blocked/pr_opened Workpad detection and the bounded-gh ambiguity lookup are exercised at the REAL operator dispatch path via `dispatch_once_reconciled` (real `GhWorkpadStore` + `GhBoundedPrLookup`) — the bare byte-frozen `dispatch_once` does NO Workpad/gh. It DECIDES + GATES only — it executes NO recovery (master-restart #73 / worker #74 / stage-output classifier #75 / pending-attach Workpad #76 / final smoke #77 are OUT) and never writes/corrects the GitHub **Overmind Workpad** (that stays #76 / #42-family). It is SEPARATE from and does NOT replace the #51 claim-time **Duplicate-Dispatch Guard** (`dispatch_guard.rs`, byte-frozen): that is the binary-on-prior-row pre-`claim-issue` check; this is the dispatch-time Phase-2c reconciliation gate consuming #71's **Reconciliation State** / **Reconciliation Decision**.
_Avoid_: duplicate-dispatch guard, claim guard, reconciliation pass, recovery executor, workpad reconciler
```

- [ ] **Step 3: Verify the insertion**

Run: `grep -n '\*\*Reconciliation-First Dispatch Guard\*\*\|\*\*Recovery Action\*\*\|\*\*Workpad Liveness Exposure\*\*' CONTEXT.md`
Expected: `**Recovery Action**:` then `**Reconciliation-First Dispatch Guard**:` then `**Workpad Liveness Exposure**:`, in that order, adjacent.

- [ ] **Step 4: Docs test still green**

Run: `cargo test -p overmind --test docs 2>&1 | tail -4`
Expected: PASS (CONTEXT.md is a glossary; `tests/docs.rs` validates structure if it does — it must remain `... 0 failed`).

- [ ] **Step 5: Commit**

```bash
git add CONTEXT.md
git commit -m "$(cat <<'EOF'
Issue 72: docs — CONTEXT.md Reconciliation-First Dispatch Guard glossary term (Task 7)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

### Task 8: `slice72_e2e.sh` + freeze + Phase-2a/2b/#71 non-regression (direct, not transitively chained) + full workspace gate + commit plan

**Files:**
- Create: `scripts/test/slice72_e2e.sh`
- Commit: this plan doc

- [ ] **Step 1: Write the e2e script**

Create `scripts/test/slice72_e2e.sh` with EXACTLY this content (mirrors `slice71_e2e.sh` idiom byte-for-byte where applicable):

```bash
#!/usr/bin/env bash
# Issue 72 (Phase 2c / Slice 2) — Reconciliation-first dispatch guard smoke.
# Additive: a new reconcile_guard module + a dispatch_once gate + a
# read-only CLI verb + one CONTEXT term. The #51 claim-time guard,
# plan_gate, workpad, and #71 reconciliation are byte-frozen.
#
# AC1: dispatch calls the reconciliation guard before lease acquisition.
# AC2: the guard detects active job/lease/PR, pending/blocked/pr_opened
#   Workpad, ambiguous prior attempt, and unresolved-dependency states.
# AC3: duplicate-run prevention is enforced before account-lease + lane.
# AC4: duplicate-PR prevention is DB-first; bounded gh only on ambiguity.
# AC5: outcomes are #71 ReconciliationDecision (proceed/resume/requeue/
#   pending_attach/blocked/failed/done).
# AC6: a conflict records a sanitized reconciliation decision.
# AC7: tests cover clean proceed, duplicate active job, duplicate PR,
#   stale Workpad, ambiguous source-of-truth.
#
# Deterministic offline harness — completes in seconds. Wall-clock guard
# < 12 min. Opt-in: OVERMIND_E2E=1; self-skips.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice72_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice72_e2e] $*"; }
fail() { echo "[slice72_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice72_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
START_EPOCH="$(date +%s)"

# --- AC2-AC6: the reconcile_guard module unit tests (classify_reconcile
# precedence, fail-closed invariant, sanitized rationale, BoundedPrLookup
# DB-first/no-gh + ambiguous-triggers-gh, persistence + try_transition).
if ! ( cd "$ROOT" && cargo test -p overmind reconcile_guard >/dev/null 2>&1 ); then
  fail "reconcile_guard unit tests failed (AC2-AC6)"
fi
ok "AC2-AC6 reconcile_guard classify + bounded-gh + persistence green"

# --- AC1/AC3/AC7: the dispatch_once_reconciled integration cases (clean
# proceed, duplicate active job gated, duplicate PR pre-#72-planner,
# parked-pending RESUMES through the gate [#64], ambiguous pre-#72-
# planner, Workpad+bounded-gh AC2/AC4).
if ! ( cd "$ROOT" && cargo test -p overmind --test dispatch_lifecycle >/dev/null 2>&1 ); then
  fail "dispatch_lifecycle AC7 integration cases failed (AC1/AC3/AC7)"
fi
ok "AC1/AC3/AC7 dispatch_once_reconciled gate integration green"

# --- #64 all-cooldown-resume NON-REGRESSION (Patch 2 — the Patch-1
# Proceed-or-Resume-continues linchpin proof). dispatch_resumes_older_
# pending_before_newer_ready_after_clear MUST stay green UNMODIFIED.
if ! ( cd "$ROOT" && cargo test -p overmind --test all_cooldown_lifecycle >/dev/null 2>&1 ); then
  fail "#64 all_cooldown_lifecycle regressed — Patch 1 (Proceed-or-Resume-continues) misapplied"
fi
ok "#64 all-cooldown-resume non-regression green (Resume continues, not gated)"

# --- AC8 (CLI): the read-only reconcile-dispatch verb exit codes (0/2/1).
if ! ( cd "$ROOT" && cargo test -p overmind --test cli reconcile_dispatch >/dev/null 2>&1 ); then
  fail "reconcile-dispatch CLI exit-code tests failed"
fi
ok "reconcile-dispatch CLI verb 0/2/1 exit convention green"

# --- Freeze: the FIVE named files MUST be byte-unchanged vs origin/main
# (#51 claim-time guard + plan_gate + workpad + #71 reconciliation +
# state.rs — the issue forbids touching jobs/JobRow/claim_job/migrations,
# all in state.rs; #72 reads them but writes NONE).
CHANGED="$(git -C "$ROOT" diff --stat origin/main -- \
  crates/master/src/dispatch_guard.rs \
  crates/master/src/plan_gate.rs \
  crates/master/src/workpad.rs \
  crates/master/src/reconciliation.rs \
  crates/master/src/state.rs)"
[[ -z "$CHANGED" ]] || fail "freeze breach (dispatch_guard/plan_gate/workpad/reconciliation/state changed): $CHANGED"
ok "freeze dispatch_guard.rs/plan_gate.rs/workpad.rs/reconciliation.rs/state.rs byte-unchanged"

# --- Phase-2a/2b/#71 non-regression. NOTE: slice72 does NOT transitively
# chain slice71_e2e, because slice71_e2e chains slice64_e2e whose blanket
# `git diff origin/main -- crates/master/src/dispatch.rs` byte-freeze (a
# Phase-2b scope boundary) is SUPERSEDED by #72's legitimate additive
# `dispatch_once_reconciled` wrapper (the AC1/AC3 deliverable). This is
# the exact precedent slice64_e2e itself set: it does not chain
# slice45_e2e (documenting its case-3 re-claim is "superseded by slice51
# AC3") — it chains the authoritative Phase-2a gate slice51_e2e and
# re-runs the intervening integration suites directly. We apply that
# documented pattern at the #72 layer. #72's OWN scope boundary is
# enforced above (dispatch_guard/plan_gate/workpad/reconciliation/state
# byte-unchanged; dispatch.rs is legitimately additive-only and NOT
# frozen by #72).
#
# (a) #71 reconciliation substrate, run directly (slice71_e2e's own
# scope — zero dispatch.rs conflict): the reconciliation enums/
# transition matrix/persistence + the v8 migration & v7->v8 compat.
if ! ( cd "$ROOT" && cargo test -p overmind reconciliation >/dev/null 2>&1 ); then
  fail "#71 reconciliation substrate regressed (AC7)"
fi
if ! ( cd "$ROOT" && \
    cargo test -p overmind --lib state::v3_tests::migration_v8_creates_reconciliation_schema_additively >/dev/null 2>&1 && \
    cargo test -p overmind --lib state::v3_tests::v7_db_with_phase2_rows_upgrades_to_v8_preserving_all_rows >/dev/null 2>&1 ); then
  fail "#71 v8 migration / v7->v8 compat regressed (AC7)"
fi
ok "AC7 #71 reconciliation substrate + v8 migration/compat green"

# (b) Phase-2b #62/#63 handoff integration, run directly (dispatch_
# lifecycle + all_cooldown_lifecycle already ran above; handoff_
# lifecycle is the remaining #63 suite — together = slice64_e2e's
# combined #62/#63/#64 integration coverage).
if ! ( cd "$ROOT" && cargo test -p overmind --test handoff_lifecycle >/dev/null 2>&1 ); then
  fail "#63 handoff_lifecycle integration regressed (AC7)"
fi
ok "AC7 Phase-2b #62/#63/#64 integration suites green (direct)"

# (c) Phase-2a authoritative gate: slice51_e2e is the canonical
# reviewable-PR + dispatch-guard smoke (the exact gate slice64_e2e
# chains; a pure behavioral smoke with no dispatch.rs freeze).
if ! ( cd "$ROOT" && OVERMIND_E2E=1 bash scripts/test/slice51_e2e.sh >/dev/null 2>&1 ); then
  fail "slice51_e2e (Phase-2a reviewable-PR + dispatch-guard) regressed (AC7)"
fi
ok "AC7 Phase-2a slice51_e2e still green (reviewable-PR + dispatch-guard preserved)"

ELAPSED=$(( $(date +%s) - START_EPOCH ))
(( ELAPSED < 720 )) || fail "wall clock ${ELAPSED}s exceeded 12 min sanity guard"
log "elapsed ${ELAPSED}s (< 12 min sanity guard)"
echo "[slice72_e2e] ALL OK"
```

- [ ] **Step 2: shellcheck the script**

Run: `shellcheck scripts/test/slice72_e2e.sh && chmod +x scripts/test/slice72_e2e.sh`
Expected: NO output from shellcheck (clean), exit 0.

- [ ] **Step 3: Run the freeze check standalone**

Run: `git diff --stat origin/main -- crates/master/src/dispatch_guard.rs crates/master/src/plan_gate.rs crates/master/src/workpad.rs crates/master/src/reconciliation.rs crates/master/src/state.rs`
Expected: EMPTY output (these five files are byte-unchanged by #72 — `state.rs` holds the `jobs`/`JobRow`/`claim_job`/migrations the issue forbids touching; #72 only reads them).

- [ ] **Step 4: Run the e2e end-to-end**

Run: `OVERMIND_E2E=1 bash scripts/test/slice72_e2e.sh 2>&1 | tail -12`
Expected: ends with `[slice72_e2e] ALL OK`; every `OK:` line printed; no `FAIL:`.

- [ ] **Step 5: Full workspace gate + record the cumulative count**

Run: `cargo test --locked --workspace 2>&1 | tail -3`
Expected: the final `cargo test:` summary line shows `0 failed`. Record the new `passed/ignored`. Plan-time baseline before #72 was **639 passed, 1 ignored, 0 failed**; #72 adds the `reconcile_guard` unit tests + 6 dispatch_lifecycle tests (clean proceed, duplicate active job gated, duplicate PR pre-#72-planner, parked-pending RESUMES through the gate, ambiguous pre-#72-planner, Workpad+bounded-gh AC2/AC4) + 3 cli tests, and re-shapes NO #62 test (bare `dispatch_once` is byte-frozen so the #62 `ac4_resumable` test is UNCHANGED — a pure additive count gain), so expect ~`660+ passed, 1 ignored, 0 failed`. If the ONLY failure is `heartbeat_db.rs::run_reaper_ticks_at_configured_interval`, that is the known timing flake (NOT a #72 regression) — re-run once: `cargo test --locked -p overmind --test heartbeat_db 2>&1 | tail -3` and confirm green.

- [ ] **Step 6: Commit the e2e + the plan doc**

```bash
git add scripts/test/slice72_e2e.sh docs/superpowers/plans/2026-05-19-issue-72-reconciliation-first-dispatch-guard.md
git commit -m "$(cat <<'EOF'
Issue 72: slice72_e2e smoke + plan doc + freeze-proof + Phase-2a/2b/#71 non-regression (Task 8)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Self-Review

| AC | Requirement | Task(s) |
|---|---|---|
| AC1 | Dispatch calls a reconciliation guard before starting/resuming/retrying | Task 5 (D7 `dispatch_once_reconciled` wrapper runs the gate before lease acq for starting AND resuming — a `Resume` decision CONTINUES to lease acquisition exactly like `Proceed`, the AC1 "resuming pending jobs" path, preserving #64's all-cooldown-resume contract), Task 3/4 (`reconcile_before_dispatch`) |
| AC2 | Guard detects active job, active lease, active PR, pending/blocked/pr_opened Workpad, ambiguous attempt, unresolved dependency | Task 2 (`classify_reconcile` D5 branches + exhaustive tests), Task 3 (Workpad/gh evidence). The pending/blocked/pr_opened **Workpad** detection at the REAL operator dispatch path is satisfied by the `dispatch_once_reconciled` wrapper (Task 5 — real `GhWorkpadStore`) + the Workpad-aware integration test; the bare byte-frozen `dispatch_once` does NO Workpad/gh and does NOT satisfy AC2 on its own |
| AC3 | Duplicate-run prevention BEFORE account-lease + worker/lane allocation | Task 5 (`dispatch_once_reconciled` runs the gate per ready candidate BEFORE delegating to the byte-frozen `dispatch_once`, so a gated issue never enters the candidate list and acquires NO lease — strictly before `LeaseRequest` / `acquire_stage_attempt_lease`) |
| AC4 | Duplicate-PR: master DB first, bounded GitHub only for ambiguous/conflicting | Task 2 (D5.2 DB-first), Task 3 (`BoundedPrLookup`, DB-first-no-gh + ambiguous-triggers-gh tests). The bounded GitHub lookup on ambiguity at the REAL operator dispatch path is satisfied by the `dispatch_once_reconciled` wrapper (Task 5 — real `GhBoundedPrLookup`) + the bounded-gh unit tests + the `reconcile-dispatch` CLI verb; the bare byte-frozen `dispatch_once` does NO gh and does NOT satisfy AC4 on its own |
| AC5 | Outcomes typed as proceed/resume/requeue/pending_attach/blocked/failed/done | Task 1 (`ReconcileOutcome` bundles #71 `ReconciliationDecision`), Task 2 (every branch maps to a #71 variant). `resume` is a first-class outcome and LEADS TO a resume: a `Resume` decision continues to lease acquisition (the AC1/AC5 resume path, behavior-equivalent to `Proceed`), it is NOT downgraded to a Skip |
| AC6 | Conflicting evidence records a reconciliation decision with sanitized guidance | Task 2 (D6 rationale test), Task 4 (`record_reconciliation_decision` + `upsert_reconciliation_state` + sanitized-rationale durable test) |
| AC7 | Tests: clean proceed, duplicate active job, duplicate PR, stale Workpad, ambiguous source-of-truth | Task 5 (6 `dispatch_lifecycle` integration tests through `dispatch_once_reconciled`: clean proceed, duplicate active job gated, duplicate PR [pre-#72-planner non-regression, honest], parked-pending RESUMES through the gate [#64/Patch-1], ambiguous [pre-#72-planner non-regression, honest], Workpad+bounded-gh AC2/AC4), Task 2/3/4 (the #72-gate's stale-Workpad/duplicate-PR/ambiguous classification is GENUINELY covered by the `reconcile_guard` unit tests `d5_*`/`invariant_*` + the bounded-gh tests + the AC6 persistence tests), Task 6 (`reconcile-dispatch` CLI verb), Task 8 (e2e chains them + #64 non-regression) |

**Spec coverage:** D1 (Task 1 — module + alphabetical lib.rs reg, freeze), D2 (Task 1 — `ReconcileOutcome` exact struct), D3 (Task 1/2/3 — evidence struct + pure classifier + async orchestrator; records ONLY on conflict, NOT on a clean `Resume`), D4 (Task 3 — `BoundedPrLookup` shaped like `GhReadyCandidateSource`, DB-first, ambiguous-only gh, trait-fake seam), D5 (Task 2 — full precedence + fail-closed invariant; `Resume` is the non-conflicting AC1/AC5 continuation), D6 (Task 2/4 — sanitized rationale unit + durable test), D7 (Task 5 — the ADDITIVE `dispatch_once_reconciled` wrapper, bare `dispatch_once` byte-frozen, `Proceed`/`Resume` continue, conflicts gated; no #62 test re-shape), D8 (Task 6 — CLI verb + 0/2/1 exits, `Proceed`/`Resume`→0), D9 (Task 7 — CONTEXT term at the exact anchor), D10 (Task 8 — slice72_e2e mirroring slice71, freeze of FIVE files incl. `state.rs`, #64 all-cooldown non-regression, Phase-2a/2b/#71 non-regression run DIRECTLY [slice64's blanket dispatch.rs freeze is superseded by #72's legitimate additive `dispatch_once_reconciled`; resolved with slice64_e2e's own slice45-superseded precedent — #71 substrate + Phase-2b suites direct + authoritative slice51_e2e gate], full workspace gate). No spec requirement is unmapped.

**Placeholder scan:** every code step contains complete Rust/SQL/bash; no `TODO`/`...`/"similar to"/"add error handling" prose. Task 5's AC7-4 (`dispatch_once_parked_pending_resumes_through_gate`) is fully written (no `let _ = stale;` placeholder — it uses the real #64 all-cooldown record/clear idiom). Task 6's CLI tests use the real `cli.rs:31-33` `bin()` helper via `std::process::Command::new(bin())` (no `overmind_bin()` placeholder) plus the proven `install_fake_gh` PATH-shim.

**Type consistency:** `ReconcileOutcome`/`ReconcileEvidence`/`ExistingJobSnapshot`/`PriorReconcileSnapshot` (Task 1) are used with identical field names/types in Tasks 2–6. `classify_reconcile` (Task 2), `BoundedPrLookup::open_pr_for_branch` (Task 3), `reconcile_before_dispatch(issue_number, state, workpad, gh, now)` (Task 3) have one consistent signature across Tasks 3–6. `dispatch_once_reconciled(cfg, state, source, workpad, gh, now)` (Task 5) is consistently named/threaded everywhere it is referenced (D7, Task 5 impl + tests, Task 6 CLI routing, Self-Review, e2e); bare `dispatch_once` is stated byte-frozen. `ReconciliationDecisionInput`/`ReconciliationStateRow` field names match the real `state.rs` (verified: lines 280-324). NO Noop seams exist (the wrapper threads the REAL `workpad`/`gh`). `#71` `try_transition`/`classify_job`/`as_str` signatures match `reconciliation.rs` (verified). `GhWorkpadStore::{from_repo_path,for_repo,slug}`, `GhReadyCandidateSource`, `protocol::now_rfc3339`, `pr_lifecycle::first_pr_from_list`, `workpad::render_workpad_body` are verified real APIs. The CONTEXT anchor (Recovery Action `_Avoid_:` line) is verified against the real file.

## Validation

Gate commands (all must be green before the work is considered complete):

- `cargo test --locked --workspace` — the CI gate. Expected: `… 0 failed`. Plan-time baseline (recorded by running it once before Task 1): **639 passed, 1 ignored, 0 failed** (26 suites). After #72: ~660+ passed, 1 ignored, 0 failed. The single known intermittent is `heartbeat_db.rs::run_reaper_ticks_at_configured_interval` (a timing flake — `gh run rerun --failed` mitigates; it is NOT a #72 regression — if it is the only red, re-run `cargo test --locked -p overmind --test heartbeat_db` once to confirm green). The prior #63 handoff time-bomb is FIXED in base (`0c7abce`), so the workspace baseline is genuinely 0-failed. With rtk in the shell the workspace test summary appears as a single line: `cargo test: <passed> passed, <ignored> ignored (26 suites, <secs>s)`.
- `cargo test -p overmind reconcile_guard` — all `reconcile_guard` unit tests green.
- `cargo test -p overmind --test dispatch_lifecycle` — the AC7 cases (clean proceed, duplicate active job gated, duplicate PR pre-#72-planner non-regression, parked-pending RESUMES through the gate, ambiguous pre-#72-planner non-regression, Workpad+bounded-gh AC2/AC4) + every pre-existing #62 `dispatch_lifecycle` test green UNCHANGED (the `Proceed`/`Resume` path is behavior-equivalent; bare `dispatch_once` is byte-frozen so the #62 `ac4_resumable` test is NOT re-shaped).
- `cargo test -p overmind --test all_cooldown_lifecycle` — #64 all-cooldown-resume non-regression green; `dispatch_resumes_older_pending_before_newer_ready_after_clear` stays green UNMODIFIED (the Patch-1 Proceed-or-Resume-continues linchpin proof).
- `cargo test -p overmind --test cli reconcile_dispatch` — exit-code 0/2/1 tests green. Also `cargo test -p overmind --test cli` — the pre-existing `dispatch-once` CLI test still green after the Patch-5 wrapper routing.
- `shellcheck scripts/test/slice72_e2e.sh` — clean (no output).
- `OVERMIND_E2E=1 bash scripts/test/slice72_e2e.sh` — ends `[slice72_e2e] ALL OK` (NOT run by CI — OVERMIND_E2E-gated).
- `git diff --stat origin/main -- crates/master/src/dispatch_guard.rs crates/master/src/plan_gate.rs crates/master/src/workpad.rs crates/master/src/reconciliation.rs crates/master/src/state.rs` — EMPTY (the FIVE frozen files, incl. `state.rs` holding `jobs`/`JobRow`/`claim_job`/migrations, are byte-unchanged; this is also asserted inside slice72_e2e.sh).
