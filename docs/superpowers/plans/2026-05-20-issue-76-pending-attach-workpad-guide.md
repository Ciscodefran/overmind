# Issue 76 — Pending Attach Workpad Guide Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** When a non-terminal job's persisted reconciliation state says it needs human attention, render a sanitized, structured pending-attach guide into the single `## Overmind Workpad` comment telling the operator what happened, what evidence exists, the next safe action, and the explicitly-unsafe actions.

**Architecture:** A NEW `pending_attach` module (mirrors the #71–#75 sibling shape) with a PURE total deterministic fail-closed core (recovery-reason classifier + action-guidance map + sanitized guide builder + fence-safe renderer) and a thin async orchestrator that iterates `list_non_terminal_jobs`, reads each job's `get_reconciliation_state` (NO new `state.rs` read — `state.rs` byte-frozen), and for jobs that need attention rebuilds the SINGLE Workpad comment (canonical `WorkpadClaim` JSON block preserved byte-for-byte, the guide appended as a distinct fenced section) via `WorkpadStore::update` with per-job lesson-8b degrade. Additive `workpad.rs` re-export, additive `render-pending-attach` CLI verb, and an additive `run_dispatch_once` call after #75's `verify_stage_outputs`.

**Tech Stack:** Rust workspace crate `overmind` (`crates/master`), serde closed enums, rusqlite via the existing async `StateStore`, tokio current-thread CLI runtime, `anyhow`, the existing `accounts::sanitize_detail` credential chokepoint, the existing `workpad::WorkpadStore`/`render_workpad_body`/`extract_json_block` seam.

---

## Context (read before starting — these are FROZEN facts from the merged tree at origin/main `1beeb664` = #71–#75 merged)

- `crates/master/src/workpad.rs` ALREADY has (Phase-2a #51, do **not** re-add): `WorkpadClaim` (with `last_heartbeat_at: Option<String>`, `blocked: Option<BlockedInfo>`), `WorkpadState` (8 closed variants), `render_workpad_body(&WorkpadClaim) -> String`, `extract_json_block(&str) -> Option<String>` (returns the **first** ```json block), `continue_waiting_for`/`human_intervention_for` (both `-> bool`), `WORKPAD_HEADING = "## Overmind Workpad"`, the `WorkpadStore` trait (`find`/`create`/`update`), `GhWorkpadStore`, and `#[cfg(test)] FakeWorkpadStore`. #76 is purely ADDITIVE to this file.
- `crates/master/src/reconciliation.rs` (BYTE-FROZEN for #76) closed enums, snake_case serde, each with `.as_str()`:
  - `ReconciliationDecision { Proceed, Resume, Requeue, PendingAttach, Blocked, Failed, Done }`
  - `RecoveryAction { None, WaitRetry, ResumeSameWorker, Requeue, AttachManually, Cancel, MarkFailed }`
  - `LaneState { Running, Pending, Crashed, Stuck, Done, Failed, Retryable, AttachNeeded }`
  - `JobClaimState { Active, Pending, Blocked, PrOpened, Done, Failed, Stale, Ambiguous, RecoveryNeeded }`
- `crates/master/src/state.rs` (BYTE-FROZEN for #76 — #76 adds NO read):
  - `list_non_terminal_jobs(&self) -> Result<Vec<JobRow>>` (`state NOT IN ('done','failed')`, `ORDER BY issue_number ASC`).
  - `get_reconciliation_state(&self, job_id: &str) -> Result<Option<ReconciliationStateRow>>`.
  - `JobRow` fields used here: `job_id: String`, `attempt_id: String`, `issue_number: i64`, `state: String`, `stage: String`, `account: String`, `workpad_comment_id: String`, `worktree_path: Option<String>`, `stage_output_path: Option<String>`, `branch_name: Option<String>`, `pr_number: Option<String>`, `pr_url: Option<String>`.
  - `ReconciliationStateRow` fields used here: `job_id`, `attempt_id`, `issue_number: i64`, `claim_state: JobClaimState`, `lane_state: LaneState`, `decision: ReconciliationDecision`, `recovery_action: RecoveryAction`, `stage: String`, `stage_attempt_id: Option<String>`, `branch_name: Option<String>`, `pr_number: Option<String>`, `pr_url: Option<String>`, `worktree_path: Option<String>`, `rationale` is NOT on the state row — the operator-safe text lives in `reconciliation_decisions`; **#76 does NOT read decisions** (no `rationale` in the guide from the DB; see Task 3 — the guide's `rationale` is built from the closed tokens). `reconciled_at: String`.
- `crates/master/src/accounts.rs`: `pub fn sanitize_detail(detail: Option<&str>) -> Option<String>` — strips control chars→space, trims, bounds to 256, returns `Some("[redacted]")` if the whitespace-collapsed value `is_credential_like`, `None` if input is `None`/empty. `pub fn is_credential_like(s: &str) -> bool`.
- `crates/master/src/main.rs`: `run_dispatch_once` (fn at line ~1203) builds `state`, `repo`, `workpad` (a `GhWorkpadStore`), `gh`, runs `restart_recovery::recover_on_restart` (#73) → `worker_recovery::recover_workers` (#74) → `stage_output_trust::verify_stage_outputs` (#75, block ends ~line 1326 with the `return ExitCode::from(1);` on infra error) → then `let source = ...; dispatch_once_reconciled(...)`. The #76 hook goes **immediately after the #75 block's closing `}` and before `let source = overmind::dispatch::GhReadyCandidateSource { repo };`**. The `Commands` enum is at line 31; `VerifyStageOutputs { repo_path }` variant ~line 302, its match arm ~line 420, `run_verify_stage_outputs` fn ~line 1605 (mirror its exact shape for #76's verb).
- `crates/master/tests/docs.rs` (139 lines): three guards `context_defines_master_restart_recovery_after_dispatch_guard`, `context_defines_worker_session_recovery_after_master_restart_recovery`, `context_defines_stage_output_trust_after_worker_session_recovery`. Each finds its term + the **`**Workpad Liveness Exposure**:`** sentinel and asserts ordering + needles. **#76 inserts its term BETWEEN `**Stage Output Trust**:` and `**Workpad Liveness Exposure**:`**, so all three existing guards stay green (their `< liveness` checks still hold; `liveness` only moves later in the file).
- `CONTEXT.md`: the Phase-2c family is contiguous: `**Master Restart Recovery**:` (#73) → `**Worker Session Recovery**:` (#74) → `**Stage Output Trust**:` (#75) → `**Workpad Liveness Exposure**:` (Phase-2a #51). Each term = one dense paragraph + an `_Avoid_:` line (uniform house style — keep it; lesson 10).
- `scripts/test/slice75_e2e.sh` is the e2e template. #76's `slice76_e2e.sh` mirrors it but: (i) the freeze set EXCLUDES `workpad.rs` (#76's additive deliverable) and KEEPS `state.rs` (byte-frozen — #76 adds no read); (ii) lesson-7 supersession: do NOT chain `slice75_e2e.sh` (it byte-freezes `workpad.rs`, which #76 additively extends — the freeze sets contradict); re-run #71–#75 substrate DIRECTLY and chain ONLY the authoritative Phase-2a gate `slice51_e2e.sh`.

### Locked design decisions (D1–D10)

- **D1 — module shape:** new `crates/master/src/pending_attach.rs`; `pub mod pending_attach;` in `lib.rs` inserted alphabetically **between `pub mod nfs;` and `pub mod plan_gate;`** (`"pending_attach" < "plan_gate"`).
- **D2 — closed `RecoveryReason`** with exactly the 6 AC reasons: `AmbiguousRestart`, `PartialExecute`, `LostSession`, `StaleStageOutput`, `DuplicatePrAmbiguity`, `ManualDecisionRequired`. snake_case serde + `.as_str()`. NO open-ended/`Other`.
- **D3 — pure classifier** `classify_recovery_reason(decision, recovery, lane, claim) -> RecoveryReason`: total, deterministic, first-match precedence, with a fail-closed `_ => ManualDecisionRequired` catch-all (the safest default = "a human must decide").
- **D4 — pure gate (FAIL-CLOSED, 4-arg)** `needs_pending_attach(decision, recovery, lane, claim) -> bool`: returns `false` ONLY for the provably-clean steady state (`decision ∈ {Proceed, Done}` AND `recovery == None` AND `lane ∈ {Running, Pending, Done}` AND `claim ∈ {Active, Pending, PrOpened, Done}`); `true` for EVERY other reconciliation posture. Rationale (adversarial CRITICAL-1): a 2-arg decision/recovery-only gate skips the `(Requeue, Requeue, Crashed/Retryable, …)` rows that produce the `partial_execute`/`stale_stage_output` reasons AC1 explicitly requires — those rows have `decision=Requeue ∉ {PendingAttach,Blocked,Failed}` and `recovery=Requeue ∉ {AttachManually,Cancel,MarkFailed}`. Rendering an informational guide for a recovering job is fail-safe (it only adds a Workpad section); NOT rendering one when needed violates AC1. So the gate fails closed: render unless provably clean. Closed/total over the four closed enums.
- **D5 — pure action map** `action_guidance(recovery) -> ActionGuidance { next_safe_action, blocked_unsafe_actions }` keyed on the closed `RecoveryAction` (distinguishes wait/retry, resume same worker, requeue, attach manually, cancel, mark failed, none) — AC "distinguishes ... paths".
- **D6 — sanitization (the linchpin / AC3):** the guide NEVER contains `JobRow.account` (the raw account_id slug) — `account_group` is ALWAYS the constant `REDACTED_ACCOUNT_GROUP = "redacted"`. **`rationale` is built ONLY from already-safe closed tokens** (`decision`/`recovery`/`claim`/`lane`/`reason` `.as_str()` + the static `next_safe_action` + `issue_number`/`job_id`/`stage`) — it is operator-safe AT THE SOURCE (the #73/#74/#75 precedent) and is **NOT** round-tripped through `accounts::sanitize_detail` (adversarial IMPORTANT-1: that helper's whitespace-collapse + entropy heuristic flags any long composed token string as credential-like and would redact EVERY rationale to `[redacted]`, defeating AC2/AC6). **`evidence_paths` are NOT raw absolute paths** (adversarial IMPORTANT-2: a real `worktree_path`/`stage_output_path` is `/home/<user>/…` and leaks the OS username — `sanitize_detail` does NOT redact a slash-heavy path). Each evidence path goes through the new pure `sanitize_evidence_path` (emit ONLY the last two path components — non-identifying — then `accounts::sanitize_detail` as a credential-shape backstop, fail-closed to `[redacted]`). `branch_name`/`pr_number`/`pr_url` are durable, non-sensitive GitHub refs rendered verbatim ("branch/PR links when safe"). The guide is built ONLY from closed reconciliation tokens + JobRow durable refs — never provider errors/emails/billing/quota/logs (those are never in the inputs #76 reads).
- **D7 — Workpad contract preservation:** #76 does NOT add a field to `WorkpadClaim` and does NOT modify `render_workpad_body`. It adds `render_workpad_with_pending_attach(&WorkpadClaim, Option<&PendingAttachGuide>) -> String` = `render_workpad_body(claim)` then, if `Some`, `\n\n` + `render_pending_attach_section(guide)`. The canonical claim JSON stays the **first** ```json block, so the existing `extract_json_block` and every existing parser/test is unaffected; the guide JSON is a **second**, distinctly-headed fenced block read only by the new `extract_pending_attach_json`.
- **D8 — fence safety:** `render_pending_attach_section` newline-flattens every embedded free-text value (mirrors the existing AC2 `running`/`summary` `.replace('\n', " ")` precedent in `render_workpad_body`) so an injected `\n```json` cannot create a false fence; a regression test mirrors `json_block_survives_a_fenced_snippet_in_a_string_value`.
- **D9 — orchestrator:** `render_pending_attach_guides(state, workpad, now) -> anyhow::Result<PendingAttachReport>` mirrors #75 `verify_stage_outputs` EXACTLY: iterate `list_non_terminal_jobs`; per job `get_reconciliation_state(job_id)`; if a row exists AND `needs_pending_attach`, build the guide and rebuild the single comment from the **parsed existing canonical claim** (idempotent — rebuilding from the claim discards any prior appended section, no stacking) via `workpad.find(issue)` + `workpad.update(issue, &comment.id, &body)`. Per-job lesson-8b degrade: missing Workpad / unparseable claim / `update` error ⇒ `needs_attention += 1` and CONTINUE; only a genuine INFRA error (the `list_non_terminal_jobs` `?`) aborts the whole pass. It writes ONLY the Workpad pending-attach section — NEVER `jobs.state`, `reconciliation_state`, a PR/lease/worker, git/docker, and NEVER a 2nd comment (update only; missing ⇒ degrade, never create).
- **D10 — CONTEXT term + docs guard:** add `**Workpad Pending Attach Guide**:` (one paragraph + `_Avoid_:`) AFTER `**Stage Output Trust**:` and BEFORE `**Workpad Liveness Exposure**:`; add `context_defines_workpad_pending_attach_guide_after_stage_output_trust` to `docs.rs` (asserts `trust < pending_attach < liveness` + needles). slice76_e2e per lesson-7.

### File Structure

| File | Responsibility | Change |
|---|---|---|
| `crates/master/src/pending_attach.rs` | closed `RecoveryReason`, `ActionGuidance`, `PendingAttachGuide`, `VerifiedPendingAttach`, `PendingAttachReport`; pure `classify_recovery_reason`/`needs_pending_attach`/`action_guidance`/`build_pending_attach_guide`/`render_pending_attach_section`/`render_workpad_with_pending_attach`/`extract_pending_attach_json`; async `render_pending_attach_guides`; unit tests | **Create** |
| `crates/master/src/lib.rs` | module registration | **Modify** (one `pub mod` line between `nfs` and `plan_gate`) |
| `crates/master/src/workpad.rs` | re-export the #76 render entrypoints next to `render_workpad_body` for call-site ergonomics | **Modify** (ADDITIVE: one `pub use` re-export block at end of the non-test region) |
| `crates/master/src/main.rs` | `RenderPendingAttach` verb + match arm + `run_render_pending_attach` + additive `run_dispatch_once` hook after #75 | **Modify** (ADDITIVE) |
| `crates/master/tests/pending_attach_lifecycle.rs` | AC integration: rendered JSON + human summary per recovery reason; sanitization; single-comment; existing-state parseability | **Create** |
| `crates/master/tests/cli.rs` | `render-pending-attach` exit-code tests; dispatch-once additive no-op regression | **Modify** (append) |
| `crates/master/tests/docs.rs` | `context_defines_workpad_pending_attach_guide_after_stage_output_trust` guard | **Modify** (append) |
| `CONTEXT.md` | `**Workpad Pending Attach Guide**:` glossary term | **Modify** (insert) |
| `scripts/test/slice76_e2e.sh` | offline smoke + scope-correct freeze + lesson-7 supersession | **Create** |

---

## Task 1: Module skeleton — closed types

**Files:**
- Create: `crates/master/src/pending_attach.rs`
- Modify: `crates/master/src/lib.rs` (insert `pub mod pending_attach;` between `pub mod nfs;` and `pub mod plan_gate;`)

- [ ] **Step 1: Write the failing test**

Create `crates/master/src/pending_attach.rs` with ONLY this content:

```rust
//! Workpad Pending Attach Guide — Issue #76 (Phase 2c / Slice 6).
//!
//! The Workpad-rendering analogue of #75 Stage Output Trust. A PURE
//! total deterministic fail-closed core (recovery-reason classifier +
//! action-guidance map + sanitized guide builder + fence-safe renderer)
//! plus a thin async orchestrator that, for every non-terminal job
//! whose persisted reconciliation state needs human attention, rebuilds
//! the SINGLE `## Overmind Workpad` comment with a sanitized
//! pending-attach guide appended (the canonical `WorkpadClaim` JSON
//! block is preserved byte-for-byte). It writes ONLY the Workpad guide
//! section — never `jobs.state`, `reconciliation_state`, a PR/lease/
//! worker, git/docker, and never a second comment.

use serde::{Deserialize, Serialize};

/// The constant, non-identifying account/group summary. #76 NEVER
/// renders `JobRow.account` (the internal account_id slug) to GitHub
/// (Phase-2c sanitization invariant, AC3) — the summary is always this
/// deliberately redacted token.
pub const REDACTED_ACCOUNT_GROUP: &str = "redacted";

/// The distinct subheading that introduces the pending-attach guide
/// section, appended AFTER the canonical Workpad body. Lets
/// `extract_pending_attach_json` locate the guide block without
/// disturbing the existing `extract_json_block` (which still returns
/// the FIRST, canonical, `WorkpadClaim` block).
pub const PENDING_ATTACH_HEADING: &str = "### Pending Attach Guide";

/// Closed set of recovery reasons surfaced to an operator (AC1). NO
/// open-ended variant — anything without a narrower signal is
/// `ManualDecisionRequired` (fail-closed: a human must decide).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryReason {
    AmbiguousRestart,
    PartialExecute,
    LostSession,
    StaleStageOutput,
    DuplicatePrAmbiguity,
    ManualDecisionRequired,
}

impl RecoveryReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            RecoveryReason::AmbiguousRestart => "ambiguous_restart",
            RecoveryReason::PartialExecute => "partial_execute",
            RecoveryReason::LostSession => "lost_session",
            RecoveryReason::StaleStageOutput => "stale_stage_output",
            RecoveryReason::DuplicatePrAmbiguity => "duplicate_pr_ambiguity",
            RecoveryReason::ManualDecisionRequired => "manual_decision_required",
        }
    }
}

/// Operator action guidance for a closed `RecoveryAction` (D5, AC4):
/// the single next safe action and the explicitly-unsafe actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionGuidance {
    pub next_safe_action: &'static str,
    pub blocked_unsafe_actions: &'static [&'static str],
}

/// The sanitized pending-attach guide — the machine JSON payload AND
/// the source of the human summary (AC2). Built ONLY from closed
/// reconciliation tokens + JobRow durable refs; `account_group` is
/// always `REDACTED_ACCOUNT_GROUP`; `rationale`/`evidence_paths` pass
/// through `accounts::sanitize_detail`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingAttachGuide {
    pub job_id: String,
    pub attempt_id: String,
    pub issue_number: i64,
    pub current_stage: String,
    pub stage_attempt_id: Option<String>,
    pub branch_name: Option<String>,
    pub pr_number: Option<String>,
    pub pr_url: Option<String>,
    pub account_group: String,
    pub evidence_paths: Vec<String>,
    pub recovery_reason: RecoveryReason,
    pub recovery_action: String,
    pub next_safe_action: String,
    pub blocked_unsafe_actions: Vec<String>,
    pub rationale: String,
}

/// One per-job line in the pending-attach report (mirrors #75
/// `VerifiedStageOutput` for CLI parity).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedPendingAttach {
    pub issue_number: i64,
    pub job_id: String,
    pub recovery_reason: RecoveryReason,
    pub recovery_action: crate::reconciliation::RecoveryAction,
    pub attached: bool,
    pub rationale: String,
}

/// The typed pending-attach report with aggregate counts. Mirrors #75
/// `StageOutputTrustReport`. `needs_attention` is the CLI exit-2
/// trigger: every job that required a guide (a human must look) PLUS
/// any per-job lesson-8b degrade.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PendingAttachReport {
    pub jobs: Vec<VerifiedPendingAttach>,
    pub total: usize,
    pub attached: usize,
    pub skipped: usize,
    pub needs_attention: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_reason_round_trips_as_snake_case_over_the_closed_6() {
        let all = [
            (RecoveryReason::AmbiguousRestart, "ambiguous_restart"),
            (RecoveryReason::PartialExecute, "partial_execute"),
            (RecoveryReason::LostSession, "lost_session"),
            (RecoveryReason::StaleStageOutput, "stale_stage_output"),
            (RecoveryReason::DuplicatePrAmbiguity, "duplicate_pr_ambiguity"),
            (RecoveryReason::ManualDecisionRequired, "manual_decision_required"),
        ];
        assert_eq!(all.len(), 6);
        for (r, s) in all {
            assert_eq!(r.as_str(), s);
            let j = serde_json::to_string(&r).unwrap();
            assert_eq!(j, format!("\"{s}\""));
            let back: RecoveryReason = serde_json::from_str(&j).unwrap();
            assert_eq!(back, r);
        }
    }

    #[test]
    fn report_default_is_all_zero() {
        let r = PendingAttachReport::default();
        assert_eq!(r.total, 0);
        assert_eq!(r.attached, 0);
        assert_eq!(r.skipped, 0);
        assert_eq!(r.needs_attention, 0);
        assert!(r.jobs.is_empty());
    }
}
```

Add to `crates/master/src/lib.rs` exactly one line, between `pub mod nfs;` and `pub mod plan_gate;`:

```rust
pub mod pending_attach;
```

- [ ] **Step 2: Run test to verify it fails (then passes — this task is the type skeleton)**

Run: `cargo test -p overmind --lib pending_attach::tests -- --nocapture`
Expected: COMPILES and PASSES (2 tests). If it does not compile, the skeleton is wrong — fix before proceeding. (There is no red phase for a pure type-skeleton task; the tests assert the closed contract.)

- [ ] **Step 3: Verify clippy + fmt clean**

Run: `cargo clippy -p overmind --lib -- -D warnings && cargo fmt -p overmind -- --check`
Expected: exit 0.

- [ ] **Step 4: Commit**

```bash
git add crates/master/src/pending_attach.rs crates/master/src/lib.rs
git commit -m "Issue 76: pending_attach module skeleton — closed RecoveryReason + guide/report types

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 2: PURE classifier + gate + action map

**Files:**
- Modify: `crates/master/src/pending_attach.rs` (add fns above the `#[cfg(test)] mod tests`; add tests inside it)

- [ ] **Step 1: Write the failing tests**

Inside `mod tests`, add (keep the Task-1 tests):

```rust
use crate::reconciliation::{
    JobClaimState as C, LaneState as L, ReconciliationDecision as D, RecoveryAction as R,
};

#[test]
fn needs_pending_attach_skips_only_the_provably_clean_steady_state() {
    // The ONLY skipped shape: clean steady-state (a normally
    // proceeding/finished job). Everything else fails closed → guide.
    assert!(!needs_pending_attach(D::Proceed, R::None, L::Running, C::Active));
    assert!(!needs_pending_attach(D::Proceed, R::None, L::Pending, C::Pending));
    assert!(!needs_pending_attach(D::Proceed, R::None, L::Pending, C::PrOpened));
    assert!(!needs_pending_attach(D::Done, R::None, L::Done, C::Done));
    // Recovery postures → guide (fail-closed). Includes the exact
    // (Requeue,Requeue,Crashed/Retryable) rows AC1's partial_execute /
    // stale_stage_output reasons need (adversarial CRITICAL-1).
    assert!(needs_pending_attach(D::PendingAttach, R::None, L::Running, C::Active));
    assert!(needs_pending_attach(D::Blocked, R::None, L::Running, C::Active));
    assert!(needs_pending_attach(D::Failed, R::None, L::Running, C::Active));
    assert!(needs_pending_attach(D::Proceed, R::AttachManually, L::Running, C::Active));
    assert!(needs_pending_attach(D::Requeue, R::Requeue, L::Crashed, C::Active));
    assert!(needs_pending_attach(D::Requeue, R::Requeue, L::Retryable, C::Active));
    assert!(needs_pending_attach(D::Proceed, R::None, L::Stuck, C::Active));
    assert!(needs_pending_attach(D::Proceed, R::None, L::Running, C::Ambiguous));
    // Totality: never panics over the full closed cross-product.
    for d in [D::Proceed, D::Resume, D::Requeue, D::PendingAttach, D::Blocked, D::Failed, D::Done] {
        for rec in [R::None, R::WaitRetry, R::ResumeSameWorker, R::Requeue, R::AttachManually, R::Cancel, R::MarkFailed] {
            for lane in [L::Running, L::Pending, L::Crashed, L::Stuck, L::Done, L::Failed, L::Retryable, L::AttachNeeded] {
                for claim in [C::Active, C::Pending, C::Blocked, C::PrOpened, C::Done, C::Failed, C::Stale, C::Ambiguous, C::RecoveryNeeded] {
                    let _ = needs_pending_attach(d, rec, lane, claim);
                }
            }
        }
    }
}

#[test]
fn classify_recovery_reason_is_total_and_deterministic_first_match() {
    // #75 stale stage output: trust pass requeues a superseded artifact.
    assert_eq!(
        classify_recovery_reason(D::Requeue, R::Requeue, L::Retryable, C::Active),
        RecoveryReason::StaleStageOutput
    );
    // #74 lost worker session / lost lane: nothing recoverable.
    assert_eq!(
        classify_recovery_reason(D::PendingAttach, R::AttachManually, L::AttachNeeded, C::Active),
        RecoveryReason::LostSession
    );
    // #74 partial execute / container crash mid-stage.
    assert_eq!(
        classify_recovery_reason(D::Requeue, R::Requeue, L::Crashed, C::Active),
        RecoveryReason::PartialExecute
    );
    assert_eq!(
        classify_recovery_reason(D::PendingAttach, R::AttachManually, L::Stuck, C::Active),
        RecoveryReason::PartialExecute
    );
    // #73 ambiguous restart: crash-shaped DB/Workpad divergence.
    assert_eq!(
        classify_recovery_reason(D::Blocked, R::AttachManually, L::Pending, C::Ambiguous),
        RecoveryReason::AmbiguousRestart
    );
    // #77-family duplicate-PR ambiguity surfaced as blocked + pr_opened.
    assert_eq!(
        classify_recovery_reason(D::Blocked, R::AttachManually, L::Pending, C::PrOpened),
        RecoveryReason::DuplicatePrAmbiguity
    );
    // fail-closed catch-all.
    assert_eq!(
        classify_recovery_reason(D::Failed, R::MarkFailed, L::Failed, C::Failed),
        RecoveryReason::ManualDecisionRequired
    );

    // Totality: never panics over the full closed cross-product.
    for d in [D::Proceed, D::Resume, D::Requeue, D::PendingAttach, D::Blocked, D::Failed, D::Done] {
        for rec in [R::None, R::WaitRetry, R::ResumeSameWorker, R::Requeue, R::AttachManually, R::Cancel, R::MarkFailed] {
            for lane in [L::Running, L::Pending, L::Crashed, L::Stuck, L::Done, L::Failed, L::Retryable, L::AttachNeeded] {
                for claim in [C::Active, C::Pending, C::Blocked, C::PrOpened, C::Done, C::Failed, C::Stale, C::Ambiguous, C::RecoveryNeeded] {
                    let _ = classify_recovery_reason(d, rec, lane, claim);
                }
            }
        }
    }
}

#[test]
fn action_guidance_distinguishes_every_recovery_action_path() {
    for rec in [R::None, R::WaitRetry, R::ResumeSameWorker, R::Requeue, R::AttachManually, R::Cancel, R::MarkFailed] {
        let g = action_guidance(rec);
        assert!(!g.next_safe_action.is_empty());
        assert!(!g.blocked_unsafe_actions.is_empty());
    }
    // The six AC paths are each distinct next-safe-action text.
    let texts: Vec<&str> = [R::WaitRetry, R::ResumeSameWorker, R::Requeue, R::AttachManually, R::Cancel, R::MarkFailed]
        .iter()
        .map(|r| action_guidance(*r).next_safe_action)
        .collect();
    let mut uniq = texts.clone();
    uniq.sort_unstable();
    uniq.dedup();
    assert_eq!(uniq.len(), texts.len(), "each RecoveryAction path must be distinct");
}
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p overmind --lib pending_attach::tests 2>&1 | tail -5`
Expected: FAIL — `cannot find function classify_recovery_reason` / `needs_pending_attach` / `action_guidance`.

- [ ] **Step 3: Write the minimal implementation**

In `pending_attach.rs`, immediately ABOVE `#[cfg(test)] mod tests`:

```rust
use crate::reconciliation::{JobClaimState, LaneState, ReconciliationDecision, RecoveryAction};

/// PURE (D4): the FAIL-CLOSED operator-attention gate. Returns `false`
/// ONLY for the provably-clean steady state (a normally proceeding or
/// finished job); `true` for EVERY other reconciliation posture so the
/// `(Requeue,Requeue,Crashed/Retryable,…)` rows that yield
/// `partial_execute`/`stale_stage_output` (AC1) are NOT skipped
/// (adversarial CRITICAL-1). Rendering an informational guide for a
/// recovering job is fail-safe; withholding one when needed is not.
pub fn needs_pending_attach(
    decision: ReconciliationDecision,
    recovery: RecoveryAction,
    lane: LaneState,
    claim: JobClaimState,
) -> bool {
    use JobClaimState as C;
    use LaneState as L;
    use ReconciliationDecision as D;
    use RecoveryAction as R;
    let clean = matches!(decision, D::Proceed | D::Done)
        && matches!(recovery, R::None)
        && matches!(lane, L::Running | L::Pending | L::Done)
        && matches!(claim, C::Active | C::Pending | C::PrOpened | C::Done);
    !clean
}

/// PURE (D3): total deterministic first-match recovery-reason
/// classifier. The fail-closed `_` arm is `ManualDecisionRequired` —
/// the safest default (a human must decide). NO panic, NO I/O.
pub fn classify_recovery_reason(
    decision: ReconciliationDecision,
    recovery: RecoveryAction,
    lane: LaneState,
    claim: JobClaimState,
) -> RecoveryReason {
    use JobClaimState as C;
    use LaneState as L;
    use RecoveryAction as R;
    match (decision, recovery, lane, claim) {
        // #75 stale stage output: the trust pass requeues a superseded
        // artifact (decision=Requeue, recovery=Requeue, lane=Retryable).
        (_, R::Requeue, L::Retryable, _) => RecoveryReason::StaleStageOutput,
        // #74 lost worker session / lost lane: unknown state, manual
        // attach required (lane=AttachNeeded + recovery=AttachManually).
        (_, R::AttachManually, L::AttachNeeded, _) => RecoveryReason::LostSession,
        // #74 partial execute / container crash mid-stage: a
        // requeue-able or stuck crash shape.
        (_, _, L::Crashed, _) | (_, _, L::Stuck, _) => RecoveryReason::PartialExecute,
        // #73 ambiguous restart: the crash-shaped DB/Workpad divergence
        // (claim_state Ambiguous, no narrower lane signal).
        (_, _, _, C::Ambiguous) => RecoveryReason::AmbiguousRestart,
        // #77-family duplicate-PR ambiguity surfaced as a Blocked
        // decision on a pr_opened claim.
        (ReconciliationDecision::Blocked, _, _, C::PrOpened) => {
            RecoveryReason::DuplicatePrAmbiguity
        }
        // Fail-closed catch-all: an explicit operator decision
        // (cancel / mark_failed / attach with no narrower signal).
        _ => RecoveryReason::ManualDecisionRequired,
    }
}

/// PURE (D5, AC4): operator action guidance keyed on the closed
/// `RecoveryAction`. Distinguishes every wait/retry, resume-same-worker,
/// requeue, attach-manually, cancel, mark-failed, none path.
pub fn action_guidance(recovery: RecoveryAction) -> ActionGuidance {
    use RecoveryAction as R;
    match recovery {
        R::None => ActionGuidance {
            next_safe_action: "No recovery action required; observe and let the job proceed.",
            blocked_unsafe_actions: &["do not requeue", "do not cancel", "do not mark failed"],
        },
        R::WaitRetry => ActionGuidance {
            next_safe_action: "Wait for the automatic retry; no operator action is needed yet.",
            blocked_unsafe_actions: &[
                "do not manually requeue",
                "do not cancel",
                "do not resume the old worker",
            ],
        },
        R::ResumeSameWorker => ActionGuidance {
            next_safe_action: "Allow the existing worker to resume the current stage.",
            blocked_unsafe_actions: &[
                "do not requeue to a new worker",
                "do not cancel",
                "do not mark failed",
            ],
        },
        R::Requeue => ActionGuidance {
            next_safe_action: "Requeue the job to a fresh worker; the prior attempt is not reusable.",
            blocked_unsafe_actions: &[
                "do not resume the old container or session",
                "do not cancel",
                "do not mark failed",
            ],
        },
        R::AttachManually => ActionGuidance {
            next_safe_action: "Attach manually, inspect the linked evidence, then decide requeue or cancel.",
            blocked_unsafe_actions: &[
                "do not blind-requeue",
                "do not auto-resume",
                "do not mark failed without inspecting the evidence",
            ],
        },
        R::Cancel => ActionGuidance {
            next_safe_action: "Cancel the job; it cannot be safely recovered.",
            blocked_unsafe_actions: &["do not resume", "do not requeue", "do not retry"],
        },
        R::MarkFailed => ActionGuidance {
            next_safe_action: "Mark the job failed and triage the linked evidence.",
            blocked_unsafe_actions: &["do not auto-retry", "do not requeue", "do not resume"],
        },
    }
}
```

- [ ] **Step 4: Run to verify it passes**

Run: `cargo test -p overmind --lib pending_attach::tests 2>&1 | tail -5`
Expected: PASS (all Task-1 + Task-2 tests).

- [ ] **Step 5: clippy + fmt**

Run: `cargo clippy -p overmind --lib -- -D warnings && cargo fmt -p overmind -- --check`
Expected: exit 0.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/pending_attach.rs
git commit -m "Issue 76: PURE recovery-reason classifier + attention gate + action map

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 3: PURE sanitized guide builder

**Files:**
- Modify: `crates/master/src/pending_attach.rs`

- [ ] **Step 1: Write the failing tests**

Inside `mod tests` add:

```rust
fn jobrow(stage: &str) -> crate::state::JobRow {
    crate::state::JobRow {
        job_id: "job-x".into(),
        attempt_id: "att-9".into(),
        issue_number: 76,
        state: "blocked".into(),
        workflow_ref: "OVERMIND_WORKFLOW.md@abc".into(),
        workflow_hash: "abc".into(),
        account: "acct-secret-77".into(),
        lane: "lane-2".into(),
        stage: stage.into(),
        workpad_comment_id: "555".into(),
        created_at: "2026-05-20T00:00:00Z".into(),
        updated_at: "2026-05-20T00:00:00Z".into(),
        worktree_path: Some("/w/76".into()),
        container_id: Some("ctr-1".into()),
        stage_output_path: Some("/w/76/.overmind/out".into()),
        branch_name: Some("overmind/issue-76".into()),
        pr_number: Some("83".into()),
        pr_url: Some("https://github.com/o/r/pull/83".into()),
        last_heartbeat_at: None,
    }
}

fn recrow(
    decision: crate::reconciliation::ReconciliationDecision,
    recovery: crate::reconciliation::RecoveryAction,
    lane: crate::reconciliation::LaneState,
    claim: crate::reconciliation::JobClaimState,
) -> crate::state::ReconciliationStateRow {
    crate::state::ReconciliationStateRow {
        job_id: "job-x".into(),
        attempt_id: "att-9".into(),
        issue_number: 76,
        claim_state: claim,
        lane_state: lane,
        decision,
        recovery_action: recovery,
        stage: "execute".into(),
        stage_attempt_id: Some("sa-3".into()),
        lease_id: Some("lease-secret".into()),
        cooldown_id: None,
        workpad_comment_id: Some("555".into()),
        branch_name: Some("overmind/issue-76".into()),
        pr_number: Some("83".into()),
        pr_url: Some("https://github.com/o/r/pull/83".into()),
        worktree_path: Some("/w/76".into()),
        container_id: Some("ctr-1".into()),
        session_id: Some("tmux-1".into()),
        reconciled_at: "2026-05-20T00:01:00Z".into(),
        created_at: "2026-05-20T00:00:00Z".into(),
        updated_at: "2026-05-20T00:01:00Z".into(),
    }
}

#[test]
fn build_guide_is_sanitized_and_never_leaks_account_or_credential() {
    let job = jobrow("execute");
    let rec = recrow(D::Requeue, R::Requeue, L::Retryable, C::Active);
    let g = build_pending_attach_guide(&job, &rec);
    assert_eq!(g.recovery_reason, RecoveryReason::StaleStageOutput);
    assert_eq!(g.recovery_action, "requeue");
    assert_eq!(g.account_group, REDACTED_ACCOUNT_GROUP);
    assert_eq!(g.job_id, "job-x");
    assert_eq!(g.issue_number, 76);
    assert_eq!(g.current_stage, "execute");
    assert_eq!(g.stage_attempt_id.as_deref(), Some("sa-3"));
    assert_eq!(g.branch_name.as_deref(), Some("overmind/issue-76"));
    assert_eq!(g.pr_url.as_deref(), Some("https://github.com/o/r/pull/83"));
    assert_eq!(g.next_safe_action, action_guidance(R::Requeue).next_safe_action);
    assert!(!g.blocked_unsafe_actions.is_empty());
    // Sanitization: the raw account_id slug and the lease secret never
    // appear in ANY serialized field of the guide.
    let blob = serde_json::to_string(&g).unwrap();
    assert!(!blob.contains("acct-secret-77"), "leaked account_id: {blob}");
    assert!(!blob.contains("acct-"), "leaked account prefix: {blob}");
    assert!(!blob.contains("lease-secret"), "leaked lease id: {blob}");
}

#[test]
fn build_guide_evidence_is_non_identifying_and_credential_backstopped() {
    let mut job = jobrow("plan");
    // (IMPORTANT-2) a REAL absolute path must NOT leak the OS username.
    job.stage_output_path = Some("/home/alice/secret-proj/.overmind/out".into());
    let rec = recrow(D::PendingAttach, R::AttachManually, L::AttachNeeded, C::Active);
    let g = build_pending_attach_guide(&job, &rec);
    assert_eq!(g.recovery_reason, RecoveryReason::LostSession);
    let blob = serde_json::to_string(&g).unwrap();
    assert!(!blob.contains("alice"), "OS username leaked: {blob}");
    assert!(!blob.contains("secret-proj"), "identifying prefix leaked: {blob}");
    // the non-identifying tail (last two components) is still useful.
    assert!(g.evidence_paths.iter().any(|p| p == ".overmind/out"));
    // a credential-shaped path is still backstopped to [redacted].
    let mut j2 = jobrow("plan");
    j2.stage_output_path = Some("ghp_0123456789abcdef0123456789abcdefXYZW".into());
    let g2 = build_pending_attach_guide(&j2, &rec);
    for p in &g2.evidence_paths {
        assert!(!p.contains("ghp_"), "credential-shaped path leaked: {p}");
    }
    // (IMPORTANT-1) the rationale is NOT blanket-redacted: it carries
    // the operator-meaningful closed tokens verbatim.
    assert!(g.rationale.contains("lost_session"), "rationale lost its reason: {}", g.rationale);
    assert!(g.rationale.contains("issue 76"), "rationale lost its issue: {}", g.rationale);
    assert_ne!(g.rationale, "[redacted]");
    assert!(!g.rationale.contains("acct-"));
}

#[test]
fn build_guide_full_matrix_never_panics_and_is_operator_safe() {
    let job = jobrow("verify");
    for d in [D::Proceed, D::Resume, D::Requeue, D::PendingAttach, D::Blocked, D::Failed, D::Done] {
        for rec_a in [R::None, R::WaitRetry, R::ResumeSameWorker, R::Requeue, R::AttachManually, R::Cancel, R::MarkFailed] {
            for lane in [L::Running, L::Pending, L::Crashed, L::Stuck, L::Done, L::Failed, L::Retryable, L::AttachNeeded] {
                for claim in [C::Active, C::Pending, C::Blocked, C::PrOpened, C::Done, C::Failed, C::Stale, C::Ambiguous, C::RecoveryNeeded] {
                    let g = build_pending_attach_guide(&job, &recrow(d, rec_a, lane, claim));
                    let blob = serde_json::to_string(&g).unwrap();
                    assert!(!blob.contains("acct-"), "account leak in {blob}");
                    assert!(!blob.to_lowercase().contains("credential"), "credential leak in {blob}");
                    assert_eq!(g.account_group, REDACTED_ACCOUNT_GROUP);
                }
            }
        }
    }
}
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p overmind --lib pending_attach::tests 2>&1 | tail -5`
Expected: FAIL — `cannot find function build_pending_attach_guide`.

- [ ] **Step 3: Write the minimal implementation**

Add above `#[cfg(test)] mod tests`:

```rust
/// PURE (D6, AC3): sanitize an evidence path to a NON-IDENTIFYING tail
/// (adversarial IMPORTANT-2). A real `worktree_path`/`stage_output_path`
/// is an absolute `/home/<user>/…` path — emitting it verbatim leaks
/// the OS username, and `accounts::sanitize_detail` does NOT redact a
/// slash-heavy path. Keep ONLY the last two path components (e.g.
/// `.overmind/out`, `worktrees/issue-76-…`) then run that through
/// `sanitize_detail` as a credential-shape backstop (fail-closed to
/// `[redacted]`). Returns `None` for empty input.
pub fn sanitize_evidence_path(p: &str) -> Option<String> {
    let trimmed = p.trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let mut comps: Vec<&str> = trimmed.rsplit('/').filter(|c| !c.is_empty()).take(2).collect();
    comps.reverse();
    let tail = comps.join("/");
    crate::accounts::sanitize_detail(Some(&tail))
}

/// PURE (D6, AC2/AC3): build the sanitized guide from a JobRow + the
/// persisted reconciliation row. `account_group` is ALWAYS
/// `REDACTED_ACCOUNT_GROUP` (the raw `JobRow.account` slug is NEVER
/// rendered). `rationale` is composed ONLY from already-safe closed
/// tokens and is operator-safe AT THE SOURCE (the #73/#74/#75
/// precedent) — it is deliberately NOT passed through
/// `accounts::sanitize_detail` (adversarial IMPORTANT-1: that helper
/// would entropy-flag the long composed string and redact every
/// rationale to `[redacted]`). Evidence paths go through
/// `sanitize_evidence_path` (non-identifying tail + credential
/// backstop). Branch/PR refs are durable, non-sensitive GitHub links
/// rendered verbatim ("links when safe"). Total, deterministic, no I/O.
pub fn build_pending_attach_guide(
    job: &crate::state::JobRow,
    rec: &crate::state::ReconciliationStateRow,
) -> PendingAttachGuide {
    let reason = classify_recovery_reason(
        rec.decision,
        rec.recovery_action,
        rec.lane_state,
        rec.claim_state,
    );
    let guidance = action_guidance(rec.recovery_action);

    // Evidence: the stage-output artifact dir + the worktree path,
    // reduced to a NON-IDENTIFYING tail. NEVER the account/lease/
    // session/container ids.
    let evidence_paths: Vec<String> = [
        job.stage_output_path.as_deref(),
        rec.worktree_path.as_deref(),
    ]
    .into_iter()
    .flatten()
    .filter_map(sanitize_evidence_path)
    .collect();

    // Operator-safe rationale composed ONLY from closed tokens (mirrors
    // the #73/#74/#75 "operator-safe AT THE SOURCE" precedent). NOT
    // round-tripped through sanitize_detail (IMPORTANT-1).
    let rationale = format!(
        "issue {issue} job {job} stage `{stage}`: reconciliation decision `{dec}` \
         recovery `{rec_a}` (claim `{claim}`, lane `{lane}`) — reason `{reason}`. \
         Next safe action: {safe}",
        issue = job.issue_number,
        job = job.job_id,
        stage = job.stage,
        dec = rec.decision.as_str(),
        rec_a = rec.recovery_action.as_str(),
        claim = rec.claim_state.as_str(),
        lane = rec.lane_state.as_str(),
        reason = reason.as_str(),
        safe = guidance.next_safe_action,
    );

    PendingAttachGuide {
        job_id: job.job_id.clone(),
        attempt_id: job.attempt_id.clone(),
        issue_number: job.issue_number,
        current_stage: job.stage.clone(),
        stage_attempt_id: rec.stage_attempt_id.clone(),
        branch_name: job.branch_name.clone(),
        pr_number: job.pr_number.clone(),
        pr_url: job.pr_url.clone(),
        account_group: REDACTED_ACCOUNT_GROUP.to_string(),
        evidence_paths,
        recovery_reason: reason,
        recovery_action: rec.recovery_action.as_str().to_string(),
        next_safe_action: guidance.next_safe_action.to_string(),
        blocked_unsafe_actions: guidance
            .blocked_unsafe_actions
            .iter()
            .map(|s| s.to_string())
            .collect(),
        rationale,
    }
}
```

- [ ] **Step 4: Run to verify it passes**

Run: `cargo test -p overmind --lib pending_attach::tests 2>&1 | tail -5`
Expected: PASS.

- [ ] **Step 5: clippy + fmt**

Run: `cargo clippy -p overmind --lib -- -D warnings && cargo fmt -p overmind -- --check`
Expected: exit 0.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/pending_attach.rs
git commit -m "Issue 76: PURE sanitized pending-attach guide builder (account redacted, sanitize_detail chokepoint)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 4: PURE fence-safe renderer + Workpad compose + extractor

**Files:**
- Modify: `crates/master/src/pending_attach.rs`

- [ ] **Step 1: Write the failing tests**

Inside `mod tests` add:

```rust
fn sample_claim() -> crate::workpad::WorkpadClaim {
    crate::workpad::WorkpadClaim {
        job_id: "job-x".into(),
        attempt_id: "att-9".into(),
        issue_number: 76,
        state: crate::workpad::WorkpadState::Blocked,
        workflow_ref: "OVERMIND_WORKFLOW.md@abc".into(),
        workflow_hash: "abc".into(),
        account: "acct-secret-77".into(),
        lane: "lane-2".into(),
        stage: "execute".into(),
        updated_at: "2026-05-20T00:00:00Z".into(),
        last_heartbeat_at: None,
        blocked: None,
    }
}

#[test]
fn render_with_none_is_exactly_render_workpad_body() {
    let claim = sample_claim();
    let plain = crate::workpad::render_workpad_body(&claim);
    let composed = render_workpad_with_pending_attach(&claim, None);
    assert_eq!(plain, composed, "None must not change the canonical body");
}

#[test]
fn render_with_guide_preserves_canonical_block_and_adds_a_second() {
    let claim = sample_claim();
    let job = jobrow("execute");
    let rec = recrow(D::Blocked, R::AttachManually, L::Pending, C::PrOpened);
    let g = build_pending_attach_guide(&job, &rec);
    let body = render_workpad_with_pending_attach(&claim, Some(&g));

    // (a) the heading is still exactly the canonical Workpad heading.
    assert!(body.starts_with(crate::workpad::WORKPAD_HEADING));
    // (b) the EXISTING extractor still returns the canonical
    // WorkpadClaim (first ```json block) — existing parsers unaffected.
    let canon = crate::workpad::extract_json_block(&body).expect("canonical json present");
    let v: serde_json::Value = serde_json::from_str(&canon).unwrap();
    assert_eq!(v["state"], "blocked");
    assert_eq!(v["job_id"], "job-x");
    assert!(v.get("recovery_reason").is_none(), "guide must NOT be in the canonical block");
    // (c) the new extractor returns the guide json.
    let pj = extract_pending_attach_json(&body).expect("pending-attach json present");
    let pg: PendingAttachGuide = serde_json::from_str(&pj).unwrap();
    assert_eq!(pg, g);
    // (d) the distinct subheading + the human summary are present.
    assert!(body.contains(PENDING_ATTACH_HEADING));
    assert!(body.contains("duplicate_pr_ambiguity"));
    assert!(body.contains(&g.next_safe_action));
    for u in &g.blocked_unsafe_actions {
        assert!(body.contains(u), "unsafe action {u:?} must be shown");
    }
    // (e) sanitization scope (adjudicated #76 plan defect 1, caught by
    // the Task-4 implementer halt — lesson 9): #76's AC3 guarantee is
    // about the GUIDE section it ADDS, NOT the canonical WorkpadClaim
    // block. That block is the FROZEN Phase-2a `## Overmind Workpad`
    // machine contract — it deliberately serializes
    // `WorkpadClaim.account` (see workpad.rs
    // `body_starts_with_exact_heading_and_has_canonical_json`, which
    // asserts `v["account"]`), and #76 preserves it BYTE-FOR-BYTE (D7).
    // So assert the ADDED guide block is sanitized AND that the
    // canonical block is preserved verbatim (incl. its account field).
    assert!(
        !pj.contains("acct-"),
        "the #76 guide block must not leak the account slug: {pj}"
    );
    assert_eq!(pg.account_group, REDACTED_ACCOUNT_GROUP);
    assert_eq!(
        v["account"], "acct-secret-77",
        "canonical Phase-2a claim block preserved verbatim (D7)"
    );
}

#[test]
fn pending_attach_section_is_fence_safe_against_injection() {
    // A guide field carrying a `\n```json` fence must NOT let
    // extract_json_block (or extract_pending_attach_json) latch a false
    // fence. We force a fenced snippet into the rationale via a JobRow
    // whose stage embeds it (sanitize_detail strips control chars but
    // not literal backticks, so this still exercises newline-flatten).
    let claim = sample_claim();
    let mut g = build_pending_attach_guide(
        &jobrow("execute"),
        &recrow(D::Blocked, R::Cancel, L::Failed, C::Failed),
    );
    g.rationale = "boom\n```json\n{\"injected\":true}\n```\nend".into();
    let body = render_workpad_with_pending_attach(&claim, Some(&g));
    // The canonical block is still the FIRST and is the real claim.
    let canon = crate::workpad::extract_json_block(&body).expect("canonical present");
    let cv: serde_json::Value = serde_json::from_str(&canon).unwrap();
    assert_eq!(cv["job_id"], "job-x");
    assert!(cv.get("injected").is_none(), "injected object must not be the canonical block");
    // The guide block parses to the real guide, not the injected object.
    let pj = extract_pending_attach_json(&body).expect("guide json present");
    let pv: serde_json::Value = serde_json::from_str(&pj).unwrap();
    assert_eq!(pv["job_id"], "job-x");
    assert!(pv.get("injected").is_none(), "injected object must not be the guide block");
    // The human-summary rationale line is single-line (newline-flattened).
    assert!(body.contains("boom ```json {\"injected\":true} ``` end"));
}
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p overmind --lib pending_attach::tests 2>&1 | tail -5`
Expected: FAIL — `cannot find function render_workpad_with_pending_attach` / `render_pending_attach_section` / `extract_pending_attach_json`.

- [ ] **Step 3: Write the minimal implementation**

Add above `#[cfg(test)] mod tests`:

```rust
/// PURE (D7/D8): the pending-attach section appended after the
/// canonical Workpad body. A distinct `### Pending Attach Guide`
/// subheading, a single-line human summary, then a SECOND fenced
/// ```json block. Every embedded free-text value is newline-flattened
/// (the existing `render_workpad_body` precedent) so an injected
/// `\n```json` cannot create a false fence before the real one.
pub fn render_pending_attach_section(g: &PendingAttachGuide) -> String {
    let json = serde_json::to_string(g).expect("PendingAttachGuide is always serializable");
    let flat = |s: &str| s.replace('\n', " ");
    let unsafe_list = g
        .blocked_unsafe_actions
        .iter()
        .map(|s| flat(s))
        .collect::<Vec<_>>()
        .join("; ");
    let summary = format!(
        "**Recovery:** `{reason}` (action `{action}`). \
         **Next safe action:** {safe} \
         **Do NOT:** {unsafe_list} \
         **Why:** {why}",
        reason = g.recovery_reason.as_str(),
        action = flat(&g.recovery_action),
        safe = flat(&g.next_safe_action),
        unsafe_list = unsafe_list,
        why = flat(&g.rationale),
    );
    let summary = summary.replace('\n', " ");
    format!("{PENDING_ATTACH_HEADING}\n\n{summary}\n\n```json\n{json}\n```\n")
}

/// PURE (D7): the canonical Workpad body, then — when a guide is
/// present — the pending-attach section appended after it. The
/// canonical `WorkpadClaim` JSON stays the FIRST ```json block, so
/// `workpad::extract_json_block` and every existing parser/test is
/// unaffected; the guide is the SECOND, distinctly-headed block.
pub fn render_workpad_with_pending_attach(
    claim: &crate::workpad::WorkpadClaim,
    guide: Option<&PendingAttachGuide>,
) -> String {
    let base = crate::workpad::render_workpad_body(claim);
    match guide {
        None => base,
        Some(g) => format!("{base}\n{}", render_pending_attach_section(g)),
    }
}

/// PURE (D7): extract the guide JSON — the first ```json block that
/// appears AFTER `PENDING_ATTACH_HEADING`. Returns `None` if there is
/// no pending-attach section (an ordinary Workpad body).
pub fn extract_pending_attach_json(body: &str) -> Option<String> {
    let sec = body.find(PENDING_ATTACH_HEADING)?;
    let after = &body[sec..];
    let start = after.find("```json\n")? + "```json\n".len();
    let end = after[start..].find("\n```")?;
    Some(after[start..start + end].to_string())
}
```

- [ ] **Step 4: Run to verify it passes**

Run: `cargo test -p overmind --lib pending_attach::tests 2>&1 | tail -5`
Expected: PASS (all tests).

- [ ] **Step 5: clippy + fmt**

Run: `cargo clippy -p overmind --lib -- -D warnings && cargo fmt -p overmind -- --check`
Expected: exit 0.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/pending_attach.rs
git commit -m "Issue 76: PURE fence-safe pending-attach renderer + Workpad compose + extractor (canonical block preserved)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 5: async orchestrator + workpad.rs re-export

**Files:**
- Modify: `crates/master/src/pending_attach.rs` (add `render_pending_attach_guides` + orchestrator tests)
- Modify: `crates/master/src/workpad.rs` (ADDITIVE re-export only)

- [ ] **Step 1: Write the failing tests**

Inside `mod tests` add:

```rust
use crate::state::StateStore;
use crate::workpad::{FakeWorkpadStore, WorkpadStore as _};

// Verified sibling pattern (stage_output_trust_lifecycle.rs:15-19,103,
// 106): a real temp file-backed SQLite store (StateStore::open runs
// migrations internally — there is NO `run_migrations` method and NO
// in-memory `sqlite::memory:` support), seeded via `claim_job` (there
// is NO `insert_job_for_test`). The TempDir guard MUST stay alive.
fn tmp_db() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let url = format!("sqlite://{}", dir.path().join("state.db").display());
    (dir, url)
}

async fn store_with_job(
    decision: D,
    recovery: R,
    lane: L,
    claim: C,
) -> (tempfile::TempDir, StateStore, FakeWorkpadStore) {
    let (dir, url) = tmp_db();
    let st = StateStore::open(&url).await.unwrap();
    let mut j = jobrow("execute");
    j.state = "blocked".into();
    j.issue_number = 76;
    st.claim_job(&j).await.unwrap();
    let r = recrow(decision, recovery, lane, claim);
    st.upsert_reconciliation_state(&r).await.unwrap();
    let wp = FakeWorkpadStore::new();
    // Phase-2a wrote the canonical Workpad already.
    let claim_wp = sample_claim();
    wp.create(76, &crate::workpad::render_workpad_body(&claim_wp))
        .await
        .unwrap();
    (dir, st, wp)
}

#[tokio::test]
async fn orchestrator_attaches_a_guide_to_a_pending_attach_job_single_comment() {
    let (_dir, st, wp) =
        store_with_job(D::Blocked, R::AttachManually, L::AttachNeeded, C::Active).await;
    let rep = render_pending_attach_guides(&st, &wp, "2026-05-20T00:02:00Z")
        .await
        .unwrap();
    assert_eq!(rep.total, 1);
    assert_eq!(rep.attached, 1);
    assert_eq!(rep.skipped, 0);
    assert!(rep.needs_attention >= 1);
    // single comment, guide appended, canonical block intact.
    assert_eq!(wp.comment_count(76), 1);
    let body = wp.find(76).await.unwrap().unwrap().body;
    assert!(body.starts_with(crate::workpad::WORKPAD_HEADING));
    let pj = extract_pending_attach_json(&body).expect("guide present");
    let g: PendingAttachGuide = serde_json::from_str(&pj).unwrap();
    assert_eq!(g.recovery_reason, RecoveryReason::LostSession);
    // Sanitization is scoped to the #76-ADDED guide block (the
    // canonical Phase-2a claim block legitimately carries `account` and
    // is preserved verbatim — adjudicated #76 plan defect 1).
    assert!(!pj.contains("acct-"), "guide block must not leak account: {pj}");
    assert_eq!(g.account_group, "redacted");
    // idempotent: 2nd pass yields a byte-identical body, still 1 comment.
    let _ = render_pending_attach_guides(&st, &wp, "2026-05-20T00:03:00Z")
        .await
        .unwrap();
    assert_eq!(wp.comment_count(76), 1);
    assert_eq!(wp.find(76).await.unwrap().unwrap().body, body);
}

#[tokio::test]
async fn orchestrator_skips_a_job_that_does_not_need_attention() {
    let (_dir, st, wp) = store_with_job(D::Proceed, R::None, L::Running, C::Active).await;
    let before = wp.find(76).await.unwrap().unwrap().body;
    let rep = render_pending_attach_guides(&st, &wp, "2026-05-20T00:02:00Z")
        .await
        .unwrap();
    assert_eq!(rep.total, 1);
    assert_eq!(rep.attached, 0);
    assert_eq!(rep.skipped, 1);
    assert_eq!(rep.needs_attention, 0);
    assert_eq!(wp.find(76).await.unwrap().unwrap().body, before, "untouched");
}

#[tokio::test]
async fn orchestrator_degrades_per_job_when_workpad_missing() {
    let (_dir, url) = tmp_db();
    let st = StateStore::open(&url).await.unwrap();
    let mut j = jobrow("execute");
    j.state = "blocked".into();
    j.issue_number = 76;
    st.claim_job(&j).await.unwrap();
    st.upsert_reconciliation_state(&recrow(
        D::Failed,
        R::MarkFailed,
        L::Failed,
        C::Failed,
    ))
    .await
    .unwrap();
    let wp = FakeWorkpadStore::new(); // NO Workpad created
    let rep = render_pending_attach_guides(&st, &wp, "2026-05-20T00:02:00Z")
        .await
        .unwrap();
    assert_eq!(rep.total, 1);
    assert_eq!(rep.attached, 0);
    assert_eq!(rep.needs_attention, 1, "missing Workpad degrades per-job");
    assert_eq!(wp.comment_count(76), 0, "never creates a 2nd/!st comment");
}
```

> **Implementer note:** confirm the exact names of the test-only job-insert helper and the in-memory open before writing — search `crates/master/src/state.rs` and existing `crates/master/tests/*lifecycle.rs` for the established pattern (e.g. `insert_job_for_test` / `StateStore::open("sqlite::memory:")` / `run_migrations`). Use the SAME helper the #73/#74/#75 lifecycle tests use. If the helper has a different name/signature, adapt the three tests above to it (this is the only place names may differ — everything else in this plan is exact). Do NOT add a new state.rs helper (state.rs is byte-frozen).

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p overmind --lib pending_attach::tests 2>&1 | tail -5`
Expected: FAIL — `cannot find function render_pending_attach_guides`.

- [ ] **Step 3: Write the minimal implementation**

Add above `#[cfg(test)] mod tests`:

```rust
/// The thin async orchestrator (D9). Mirrors #75 `verify_stage_outputs`
/// EXACTLY: enumerate non-terminal jobs (the ONLY `?`-abort — a genuine
/// INFRA error), per job read the persisted reconciliation row, and for
/// jobs that `needs_pending_attach` rebuild the SINGLE Workpad comment
/// from the parsed canonical claim with the sanitized guide appended
/// (idempotent — rebuilding from the claim drops any prior section).
/// Per-job lesson-8b degrade: missing Workpad / unparseable claim /
/// `update` error ⇒ `needs_attention += 1` and CONTINUE. It writes
/// ONLY the Workpad guide section and NEVER a second comment.
pub async fn render_pending_attach_guides(
    state: &crate::state::StateStore,
    workpad: &dyn crate::workpad::WorkpadStore,
    _now: &str,
) -> anyhow::Result<PendingAttachReport> {
    use anyhow::Context as _;

    let jobs = state
        .list_non_terminal_jobs()
        .await
        .context("pending-attach: enumerating non-terminal jobs")?;
    let mut report = PendingAttachReport::default();

    for job in jobs {
        report.total += 1;
        let rec = match state.get_reconciliation_state(&job.job_id).await {
            Ok(Some(r)) => r,
            // No reconciliation row yet ⇒ nothing to attach (the #72-#75
            // passes have not classified this job). Not attention.
            Ok(None) => {
                report.skipped += 1;
                continue;
            }
            // A decode/read error for ONE job degrades that job; the
            // pass continues (lesson 8b).
            Err(_) => {
                report.needs_attention += 1;
                report.jobs.push(VerifiedPendingAttach {
                    issue_number: job.issue_number,
                    job_id: job.job_id.clone(),
                    recovery_reason: RecoveryReason::ManualDecisionRequired,
                    recovery_action: crate::reconciliation::RecoveryAction::AttachManually,
                    attached: false,
                    rationale: "reconciliation state unreadable; manual inspection required"
                        .to_string(),
                });
                continue;
            }
        };

        if !needs_pending_attach(
            rec.decision,
            rec.recovery_action,
            rec.lane_state,
            rec.claim_state,
        ) {
            report.skipped += 1;
            continue;
        }

        let guide = build_pending_attach_guide(&job, &rec);
        let issue = u64::try_from(job.issue_number).unwrap_or(0);

        // Single-comment: find the existing Workpad, parse its canonical
        // claim, rebuild deterministically (idempotent), update in place.
        // Missing Workpad / unparseable claim / update error ⇒ per-job
        // degrade (NEVER create a 2nd comment).
        let degrade = |report: &mut PendingAttachReport, why: &str| {
            report.needs_attention += 1;
            report.jobs.push(VerifiedPendingAttach {
                issue_number: job.issue_number,
                job_id: job.job_id.clone(),
                recovery_reason: guide.recovery_reason,
                recovery_action: rec.recovery_action,
                attached: false,
                rationale: format!("{} — {}", guide.rationale, why),
            });
        };

        let existing = match workpad.find(issue).await {
            Ok(Some(c)) => c,
            Ok(None) => {
                degrade(&mut report, "no Overmind Workpad comment to attach the guide to");
                continue;
            }
            Err(_) => {
                degrade(&mut report, "Workpad lookup failed");
                continue;
            }
        };
        let canon = match crate::workpad::extract_json_block(&existing.body) {
            Some(j) => j,
            None => {
                degrade(&mut report, "Workpad has no canonical claim block");
                continue;
            }
        };
        let claim: crate::workpad::WorkpadClaim = match serde_json::from_str(&canon) {
            Ok(c) => c,
            Err(_) => {
                degrade(&mut report, "Workpad canonical claim did not parse");
                continue;
            }
        };
        let new_body = render_workpad_with_pending_attach(&claim, Some(&guide));
        if workpad.update(issue, &existing.id, &new_body).await.is_err() {
            degrade(&mut report, "Workpad update failed");
            continue;
        }

        report.attached += 1;
        report.needs_attention += 1;
        report.jobs.push(VerifiedPendingAttach {
            issue_number: job.issue_number,
            job_id: job.job_id.clone(),
            recovery_reason: guide.recovery_reason,
            recovery_action: rec.recovery_action,
            attached: true,
            rationale: guide.rationale.clone(),
        });
    }

    Ok(report)
}
```

Then in `crates/master/src/workpad.rs`, ADDITIVELY (do not modify anything else) add this re-export immediately AFTER the `extract_json_block` fn (before `pub struct WorkpadComment`):

```rust
/// Issue #76 ergonomic re-exports: the pending-attach Workpad render
/// entrypoints live in the `pending_attach` module (pure core +
/// orchestrator); they are re-exported here so Workpad call sites have
/// one import path. This is the ONLY #76 change to `workpad.rs` and is
/// purely additive (no existing item is modified).
pub use crate::pending_attach::{
    extract_pending_attach_json, render_pending_attach_section,
    render_workpad_with_pending_attach,
};
```

- [ ] **Step 4: Run to verify it passes**

Run: `cargo test -p overmind --lib pending_attach 2>&1 | tail -5`
Expected: PASS (all unit + 3 orchestrator tokio tests).

- [ ] **Step 5: clippy + fmt + full lib**

Run: `cargo clippy -p overmind --all-targets -- -D warnings && cargo fmt -p overmind -- --check && cargo test -p overmind --lib 2>&1 | tail -3`
Expected: clippy exit 0, fmt exit 0, lib tests all pass.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/pending_attach.rs crates/master/src/workpad.rs
git commit -m "Issue 76: async render_pending_attach_guides orchestrator + workpad.rs additive re-export (single-comment, per-job degrade, idempotent)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 6: AC integration tests (one per recovery reason)

**Files:**
- Create: `crates/master/tests/pending_attach_lifecycle.rs`

- [ ] **Step 1: Write the failing tests**

> **Implementer note (verified — do not deviate):** This is a SEPARATE integration-test crate, so `overmind::workpad::FakeWorkpadStore` is INVISIBLE (it is `#[cfg(test)]` in `workpad.rs:391` — only the same-crate unit tests in Task 5 may use it; adversarial CRITICAL-2). This file defines its OWN minimal in-memory `WorkpadStore` — `InMemWorkpad` below — EXACTLY mirroring the established precedent `crates/master/tests/restart_recovery_lifecycle.rs:10-11,76-77` (`use overmind::workpad::{… WorkpadComment, WorkpadStore};` + `#[async_trait::async_trait] impl WorkpadStore for FakeWp`; `async-trait` is a usable dep for these integration tests — that file compiles & passes in CI). The DB pattern is the verified sibling pattern from `stage_output_trust_lifecycle.rs:14-19,103,106` — `tempfile::tempdir()` + `sqlite://…/state.db` + `StateStore::open` (which runs migrations internally; there is NO `run_migrations()` method) + `claim_job` (there is NO `insert_job_for_test`; adversarial CRITICAL-3). The structure below is EXACT — implement it verbatim.

Create `crates/master/tests/pending_attach_lifecycle.rs`:

```rust
//! Issue #76 AC integration — the pending-attach guide for each closed
//! recovery reason, rendered into the SINGLE Workpad comment with the
//! canonical claim preserved and full sanitization.

use overmind::pending_attach::{
    extract_pending_attach_json, render_pending_attach_guides, PendingAttachGuide, RecoveryReason,
};
use overmind::reconciliation::{
    JobClaimState as C, LaneState as L, ReconciliationDecision as D, RecoveryAction as R,
};
use overmind::state::StateStore;
use overmind::workpad::{
    extract_json_block, render_workpad_body, WorkpadClaim, WorkpadComment, WorkpadState,
    WorkpadStore, WORKPAD_HEADING,
};

/// Local in-memory `WorkpadStore` for this integration crate (the
/// `#[cfg(test)] FakeWorkpadStore` in workpad.rs is not linkable here).
/// One optional comment per issue; `find` returns it, `create`/`update`
/// mutate it; never two comments for an issue.
#[derive(Default)]
struct InMemWorkpad {
    inner: std::sync::Mutex<std::collections::HashMap<u64, WorkpadComment>>,
    next: std::sync::atomic::AtomicU64,
}
impl InMemWorkpad {
    fn new() -> Self {
        Self {
            inner: std::sync::Mutex::new(std::collections::HashMap::new()),
            next: std::sync::atomic::AtomicU64::new(1),
        }
    }
    fn comment_count(&self, issue: u64) -> usize {
        usize::from(self.inner.lock().unwrap().contains_key(&issue))
    }
}
#[async_trait::async_trait]
impl WorkpadStore for InMemWorkpad {
    async fn find(&self, issue: u64) -> anyhow::Result<Option<WorkpadComment>> {
        Ok(self.inner.lock().unwrap().get(&issue).cloned())
    }
    async fn create(&self, issue: u64, body: &str) -> anyhow::Result<WorkpadComment> {
        let id = self
            .next
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            .to_string();
        let c = WorkpadComment { id, body: body.to_string() };
        self.inner.lock().unwrap().insert(issue, c.clone());
        Ok(c)
    }
    async fn update(&self, issue: u64, comment_id: &str, body: &str) -> anyhow::Result<()> {
        let mut g = self.inner.lock().unwrap();
        let c = g
            .get_mut(&issue)
            .filter(|c| c.id == comment_id)
            .ok_or_else(|| anyhow::anyhow!("InMemWorkpad: update of unknown comment"))?;
        c.body = body.to_string();
        Ok(())
    }
}

fn tmp_db() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let url = format!("sqlite://{}", dir.path().join("state.db").display());
    (dir, url)
}

fn jobrow(issue: i64, stage: &str) -> overmind::state::JobRow {
    overmind::state::JobRow {
        job_id: format!("job-{issue}"),
        attempt_id: format!("att-{issue}"),
        issue_number: issue,
        state: "blocked".into(),
        workflow_ref: "OVERMIND_WORKFLOW.md@abc".into(),
        workflow_hash: "abc".into(),
        account: "acct-secret-77".into(),
        lane: "lane-2".into(),
        stage: stage.into(),
        workpad_comment_id: format!("c{issue}"),
        created_at: "2026-05-20T00:00:00Z".into(),
        updated_at: "2026-05-20T00:00:00Z".into(),
        worktree_path: Some(format!("/w/{issue}")),
        container_id: Some("ctr-1".into()),
        stage_output_path: Some(format!("/w/{issue}/.overmind/out")),
        branch_name: Some(format!("overmind/issue-{issue}")),
        pr_number: Some("83".into()),
        pr_url: Some("https://github.com/o/r/pull/83".into()),
        last_heartbeat_at: None,
    }
}

fn recrow(issue: i64, d: D, r: R, l: L, c: C) -> overmind::state::ReconciliationStateRow {
    overmind::state::ReconciliationStateRow {
        job_id: format!("job-{issue}"),
        attempt_id: format!("att-{issue}"),
        issue_number: issue,
        claim_state: c,
        lane_state: l,
        decision: d,
        recovery_action: r,
        stage: "execute".into(),
        stage_attempt_id: Some("sa-3".into()),
        lease_id: Some("lease-secret".into()),
        cooldown_id: None,
        workpad_comment_id: Some(format!("c{issue}")),
        branch_name: Some(format!("overmind/issue-{issue}")),
        pr_number: Some("83".into()),
        pr_url: Some("https://github.com/o/r/pull/83".into()),
        worktree_path: Some(format!("/w/{issue}")),
        container_id: Some("ctr-1".into()),
        session_id: Some("tmux-1".into()),
        reconciled_at: "2026-05-20T00:01:00Z".into(),
        created_at: "2026-05-20T00:00:00Z".into(),
        updated_at: "2026-05-20T00:01:00Z".into(),
    }
}

fn wpclaim(issue: u64, state: WorkpadState) -> WorkpadClaim {
    WorkpadClaim {
        job_id: format!("job-{issue}"),
        attempt_id: format!("att-{issue}"),
        issue_number: issue,
        state,
        workflow_ref: "OVERMIND_WORKFLOW.md@abc".into(),
        workflow_hash: "abc".into(),
        account: "acct-secret-77".into(),
        lane: "lane-2".into(),
        stage: "execute".into(),
        updated_at: "2026-05-20T00:00:00Z".into(),
        last_heartbeat_at: None,
        blocked: None,
    }
}

async fn run_one(
    issue: i64,
    d: D,
    r: R,
    l: L,
    c: C,
) -> (PendingAttachGuide, String) {
    let (_dir, url) = tmp_db();
    let st = StateStore::open(&url).await.unwrap();
    st.claim_job(&jobrow(issue, "execute")).await.unwrap();
    st.upsert_reconciliation_state(&recrow(issue, d, r, l, c)).await.unwrap();
    let wp = InMemWorkpad::new();
    wp.create(issue as u64, &render_workpad_body(&wpclaim(issue as u64, WorkpadState::Blocked)))
        .await
        .unwrap();
    let rep = render_pending_attach_guides(&st, &wp, "2026-05-20T00:02:00Z")
        .await
        .unwrap();
    assert_eq!(rep.total, 1);
    assert_eq!(rep.attached, 1);
    assert!(rep.needs_attention >= 1);
    let body = wp.find(issue as u64).await.unwrap().unwrap().body;
    // single comment, canonical claim preserved & still parseable.
    assert_eq!(wp.comment_count(issue as u64), 1);
    assert!(body.starts_with(WORKPAD_HEADING));
    let cv: serde_json::Value =
        serde_json::from_str(&extract_json_block(&body).unwrap()).unwrap();
    assert_eq!(cv["job_id"], format!("job-{issue}"));
    assert!(cv.get("recovery_reason").is_none());
    // Sanitization (adjudicated #76 plan defect 1): the account-leak
    // check is scoped to the #76-ADDED guide block — the canonical
    // Phase-2a claim block legitimately serializes `WorkpadClaim.account`
    // and is preserved verbatim (D7). The lease id is NEVER emitted
    // anywhere by #76, so its absence is a valid WHOLE-body check.
    let pj = extract_pending_attach_json(&body).expect("guide json present");
    assert!(!pj.contains("acct-"), "guide block account leak: {pj}");
    assert!(!body.contains("lease-secret"), "lease leak: {body}");
    let g: PendingAttachGuide = serde_json::from_str(&pj).unwrap();
    assert_eq!(g.account_group, "redacted");
    // human summary present.
    assert!(body.contains(&g.next_safe_action));
    (g, body)
}

#[tokio::test]
async fn ambiguous_restart_reason() {
    let (g, body) = run_one(101, D::Blocked, R::AttachManually, L::Pending, C::Ambiguous).await;
    assert_eq!(g.recovery_reason, RecoveryReason::AmbiguousRestart);
    assert!(body.contains("ambiguous_restart"));
}

#[tokio::test]
async fn partial_execute_reason() {
    let (g, body) = run_one(102, D::Requeue, R::Requeue, L::Crashed, C::Active).await;
    assert_eq!(g.recovery_reason, RecoveryReason::PartialExecute);
    assert!(body.contains("partial_execute"));
}

#[tokio::test]
async fn lost_session_reason() {
    let (g, body) = run_one(103, D::PendingAttach, R::AttachManually, L::AttachNeeded, C::Active).await;
    assert_eq!(g.recovery_reason, RecoveryReason::LostSession);
    assert!(body.contains("lost_session"));
}

#[tokio::test]
async fn stale_stage_output_reason() {
    let (g, body) = run_one(104, D::Requeue, R::Requeue, L::Retryable, C::Active).await;
    assert_eq!(g.recovery_reason, RecoveryReason::StaleStageOutput);
    assert!(body.contains("stale_stage_output"));
}

#[tokio::test]
async fn duplicate_pr_ambiguity_reason() {
    let (g, body) = run_one(105, D::Blocked, R::AttachManually, L::Pending, C::PrOpened).await;
    assert_eq!(g.recovery_reason, RecoveryReason::DuplicatePrAmbiguity);
    assert!(body.contains("duplicate_pr_ambiguity"));
}

#[tokio::test]
async fn manual_decision_required_reason() {
    let (g, body) = run_one(106, D::Failed, R::MarkFailed, L::Failed, C::Failed).await;
    assert_eq!(g.recovery_reason, RecoveryReason::ManualDecisionRequired);
    assert!(body.contains("manual_decision_required"));
}

#[tokio::test]
async fn existing_pending_blocked_pr_opened_states_remain_parseable() {
    // A guide appended to a pr_opened Workpad must not break the
    // canonical claim parse for any existing state.
    for ws in [WorkpadState::Pending, WorkpadState::Blocked, WorkpadState::PrOpened] {
        let body_in = render_workpad_body(&wpclaim(200, ws));
        let claim: WorkpadClaim =
            serde_json::from_str(&extract_json_block(&body_in).unwrap()).unwrap();
        let g = overmind::pending_attach::build_pending_attach_guide(
            &jobrow(200, "execute"),
            &recrow(200, D::Blocked, R::AttachManually, L::Pending, C::PrOpened),
        );
        let body_out =
            overmind::pending_attach::render_workpad_with_pending_attach(&claim, Some(&g));
        let cv: serde_json::Value =
            serde_json::from_str(&extract_json_block(&body_out).unwrap()).unwrap();
        assert_eq!(cv["state"], claim.state.as_str());
        assert_eq!(cv["job_id"], "job-200");
    }
}
```

- [ ] **Step 2: Run to verify it fails (compile/red)**

Run: `cargo test -p overmind --test pending_attach_lifecycle 2>&1 | tail -5`
Expected: PASS once compiled (the implementation exists from Tasks 1-5; the plan code is exact — `InMemWorkpad` + `tmp_db` + `claim_job` are verified against `restart_recovery_lifecycle.rs`/`stage_output_trust_lifecycle.rs`). The behavioural assertions must pass WITHOUT changing `pending_attach.rs`. If any assertion fails, STOP and report it as a Tasks 1-5 defect (do NOT patch the test to pass).

- [ ] **Step 3: (no new impl — these tests validate Tasks 1-5)**

If any behavioural assertion fails, STOP and report it as a defect in Tasks 1-5 (do not patch the test to pass). Otherwise proceed.

- [ ] **Step 4: clippy + fmt**

Run: `cargo clippy -p overmind --test pending_attach_lifecycle -- -D warnings && cargo fmt -p overmind -- --check`
Expected: exit 0.

- [ ] **Step 5: Commit**

```bash
git add crates/master/tests/pending_attach_lifecycle.rs
git commit -m "Issue 76: AC integration — pending-attach guide per recovery reason + sanitization + existing-state parseability

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 7: CLI verb + dispatch hook

**Files:**
- Modify: `crates/master/src/main.rs` (ADDITIVE: `RenderPendingAttach` variant + match arm + `run_render_pending_attach` + `run_dispatch_once` hook)
- Modify: `crates/master/tests/cli.rs` (append exit-code tests)

- [ ] **Step 1: Write the failing tests**

> **Implementer note (verified — mirror exactly):** `crates/master/tests/cli.rs` has NO `bad_db_config()`/`clean_empty_config()`/`assert_cmd` helpers. The established harness (see `verify_stage_outputs_infra_error_on_missing_db_exits_1` cli.rs:2186, `_clean_pass_exits_0` :2207, `_needs_attention_exits_2` :2246, `_bad_config_exits_2` :2311) is: a `bin()` helper returning the built `overmind` binary, an INLINE YAML config written with `std::fs::write`, the `install_fake_gh(tmp.path())` helper (fake `gh`: `repo view`→slug, `pr list`→`[]`), and `std::process::Command`+`PATH` env. Reproduce the 4 cases below VERBATIM in that style (they are the #75 set with `verify-stage-outputs`→`render-pending-attach`; the needs-attention case additionally seeds a reconciliation row so `needs_pending_attach` is true — the orchestrator then degrades against the fake `gh` (no Workpad) ⇒ `needs_attention≥1` ⇒ exit 2).

Append to `crates/master/tests/cli.rs`:

```rust
#[test]
fn render_pending_attach_infra_error_on_missing_db_exits_1() {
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
        .args(["--config", cfg.to_str().unwrap(), "render-pending-attach"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "DB open error => infra exit 1");
}

#[test]
fn render_pending_attach_clean_pass_exits_0() {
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
            "render-pending-attach",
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
fn render_pending_attach_needs_attention_exits_2() {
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
    // A non-terminal job + a reconciliation row that needs attention.
    // The orchestrator finds no Workpad (fake gh) ⇒ per-job degrade ⇒
    // needs_attention ⇒ exit 2.
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let url = format!("sqlite://{}", db.display());
        let store = overmind::state::StateStore::open(&url).await.unwrap();
        store
            .claim_job(&overmind::state::JobRow {
                job_id: "job-994".into(),
                attempt_id: "job-994-1".into(),
                issue_number: 994,
                state: "blocked".into(),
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
        store
            .upsert_reconciliation_state(&overmind::state::ReconciliationStateRow {
                job_id: "job-994".into(),
                attempt_id: "job-994-1".into(),
                issue_number: 994,
                claim_state: overmind::reconciliation::JobClaimState::Active,
                lane_state: overmind::reconciliation::LaneState::AttachNeeded,
                decision: overmind::reconciliation::ReconciliationDecision::PendingAttach,
                recovery_action: overmind::reconciliation::RecoveryAction::AttachManually,
                stage: "execute".into(),
                stage_attempt_id: Some("sa-1".into()),
                lease_id: None,
                cooldown_id: None,
                workpad_comment_id: Some("1009".into()),
                branch_name: Some("overmind/issue-994".into()),
                pr_number: None,
                pr_url: None,
                worktree_path: None,
                container_id: None,
                session_id: None,
                reconciled_at: "2026-05-19T00:01:00.000Z".into(),
                created_at: "2026-05-19T00:00:00.000Z".into(),
                updated_at: "2026-05-19T00:01:00.000Z".into(),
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
            "render-pending-attach",
            "--repo-path",
            repo_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "a pending-attach job (degraded against fake gh) => needs-attention => exit 2"
    );
}

#[test]
fn render_pending_attach_bad_config_exits_2() {
    let out = std::process::Command::new(bin())
        .args(["--config", "/no/such/cfg.yaml", "render-pending-attach"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "bad config => exit 2");
}
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p overmind --test cli render_pending_attach 2>&1 | tail -5`
Expected: FAIL — unknown subcommand `render-pending-attach`.

- [ ] **Step 3: Write the minimal implementation**

In `crates/master/src/main.rs`, in the `Commands` enum (line ~31), immediately AFTER the `VerifyStageOutputs { repo_path }` variant (~line 302-305), add the mirror variant (match the exact `#[arg(...)]`/doc-comment shape of `VerifyStageOutputs`):

```rust
    /// Phase 2c (#76): render the pending-attach Workpad guide for every
    /// non-terminal job whose persisted reconciliation state needs human
    /// attention. Exit 0 clean, 2 needs-attention, 1 infra.
    RenderPendingAttach {
        #[arg(long)]
        repo_path: std::path::PathBuf,
    },
```

In the match in `main()` (~line 420, after the `VerifyStageOutputs` arm) add:

```rust
        Some(Commands::RenderPendingAttach { repo_path }) => {
            run_render_pending_attach(&cli.config, &repo_path)
        }
```

Add the handler fn (mirror `run_verify_stage_outputs` at ~line 1605 EXACTLY — same config/runtime/DB/slug shape; only the pass call + summary differ):

```rust
fn run_render_pending_attach(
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
        let workpad = match overmind::workpad::GhWorkpadStore::from_repo_path(repo_path) {
            Ok(w) => w,
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "render-pending-attach: resolving repo slug failed: {e:#}"
                );
                return ExitCode::from(1);
            }
        };
        let now = overmind::protocol::now_rfc3339();
        match overmind::pending_attach::render_pending_attach_guides(&state, &workpad, &now).await {
            Ok(report) => {
                let summary = format!(
                    "render-pending-attach: total={} attached={} skipped={} \
                     needs_attention={}",
                    report.total, report.attached, report.skipped, report.needs_attention,
                );
                for v in &report.jobs {
                    println!(
                        "issue {} job {}: reason={} recovery={} attached={} — {}",
                        v.issue_number,
                        v.job_id,
                        v.recovery_reason.as_str(),
                        v.recovery_action.as_str(),
                        v.attached,
                        v.rationale,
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
                let _ = writeln!(io::stderr(), "render-pending-attach failed: {e:#}");
                ExitCode::from(1)
            }
        }
    })
}
```

In `run_dispatch_once`, immediately AFTER the #75 `verify_stage_outputs` block's closing `}` (the block that ends with `return ExitCode::from(1);` on infra error, ~line 1326) and BEFORE `let source = overmind::dispatch::GhReadyCandidateSource { repo };`, add:

```rust
        // Phase 2c (#76): the pending-attach Workpad guide runs
        // immediately AFTER #75's stage-output trust and BEFORE normal
        // dispatch. For every non-terminal job whose persisted
        // reconciliation state needs human attention it rebuilds the
        // SINGLE `## Overmind Workpad` comment with a sanitized guide
        // appended (canonical claim block preserved; single-comment;
        // per-job lesson-8b degrade). It writes ONLY the guide section
        // — never jobs.state / reconciliation_state / a PR/lease/worker
        // / git/docker / a 2nd comment. Like #73/#74/#75 it runs before
        // EVERY dispatch-once BY DESIGN (continuous IDEMPOTENT self-heal
        // — a clean set is a fast no-op). Fail-closed: a
        // render_pending_attach_guides INFRA error (DB enumerate) fails
        // this whole round BEFORE any dispatch.
        let pending_attach_now = overmind::protocol::now_rfc3339();
        if let Err(e) = overmind::pending_attach::render_pending_attach_guides(
            &state,
            &workpad,
            &pending_attach_now,
        )
        .await
        {
            let _ = writeln!(
                io::stderr(),
                "dispatch-once: pending-attach guide pass failed: {e:#}"
            );
            return ExitCode::from(1);
        }
```

- [ ] **Step 4: Run to verify it passes**

Run: `cargo test -p overmind --test cli render_pending_attach 2>&1 | tail -5`
Expected: PASS (3 new tests).

Run the no-op regression: `cargo test -p overmind --test cli dispatch_once 2>&1 | tail -3` and `cargo test -p overmind --test cli verify_stage_outputs 2>&1 | tail -3`
Expected: PASS (the additive #76 hook is an idempotent no-op on the existing dispatch-once fixtures; #75 verb unchanged).

- [ ] **Step 5: clippy + fmt + full workspace**

Run: `cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all -- --check && cargo test -p overmind 2>&1 | tail -3`
Expected: clippy 0, fmt 0, all overmind tests pass.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/main.rs crates/master/tests/cli.rs
git commit -m "Issue 76: render-pending-attach CLI verb + run_dispatch_once hook after #75 (additive no-op)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 8: CONTEXT term + docs guard + slice76 e2e + Self-Review

**Files:**
- Modify: `CONTEXT.md` (insert term)
- Modify: `crates/master/tests/docs.rs` (append guard)
- Create: `scripts/test/slice76_e2e.sh`

- [ ] **Step 1: Write the failing docs guard**

Append to `crates/master/tests/docs.rs` (after the last `}` of `context_defines_stage_output_trust_after_worker_session_recovery`):

```rust
#[test]
fn context_defines_workpad_pending_attach_guide_after_stage_output_trust() {
    let s = std::fs::read_to_string("../../CONTEXT.md")
        .expect("CONTEXT.md must be readable from the master test cwd");
    let trust = s
        .find("**Stage Output Trust**:")
        .expect("the #75 term must exist");
    let guide = s
        .find("**Workpad Pending Attach Guide**:")
        .expect("the #76 term must exist");
    let liveness = s
        .find("**Workpad Liveness Exposure**:")
        .expect("the next term must exist");
    assert!(
        trust < guide && guide < liveness,
        "Workpad Pending Attach Guide must sit AFTER the #75 Stage \
         Output Trust term and BEFORE Workpad Liveness Exposure \
         (trust={trust} guide={guide} liveness={liveness})"
    );
    let body = &s[guide..liveness];
    for needle in [
        "#76",
        "pending_attach",
        "render_pending_attach_guides",
        "RecoveryReason",
        "single-comment",
        "sanitiz",
        "never",
        "fail-closed",
        "#77",
    ] {
        assert!(
            body.contains(needle),
            "the #76 term body must mention {needle:?}; body:\n{body}"
        );
    }
}
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p overmind --test docs context_defines_workpad_pending_attach_guide_after_stage_output_trust 2>&1 | tail -5`
Expected: FAIL — `the #76 term must exist`.

- [ ] **Step 3: Insert the CONTEXT.md term**

In `CONTEXT.md`, find the `_Avoid_:` line that ends the `**Stage Output Trust**:` term (it reads: `_Avoid_: stage output validator, artifact reconciler, stale stage detector, sentinel parser, workpad trust renderer`). Immediately AFTER that line and the blank line that follows it, and immediately BEFORE `**Workpad Liveness Exposure**:`, insert (one dense paragraph + `_Avoid_:`, uniform house style — lesson 10):

```
**Workpad Pending Attach Guide**:
The master-owned WORKPAD-RENDERING recovery pass (`pending_attach` module, Issue #76) — the operator-facing analogue of #75 **Stage Output Trust** (which classifies + records). It runs immediately AFTER #75's `verify_stage_outputs` and BEFORE normal dispatch (an additive call in `run_dispatch_once` plus the additive `render-pending-attach` CLI verb); like #73/#74/#75 it runs before EVERY `dispatch-once` BY DESIGN — a continuous, IDEMPOTENT self-heal (a clean set is a fast no-op). It enumerates non-terminal jobs via the EXISTING `state::list_non_terminal_jobs` and per job reads the persisted `get_reconciliation_state` (`state.rs` is BYTE-FROZEN for #76 — NO new read; the operator-attention signal is the #72-#75-recorded `reconciliation_state` row). The PURE total deterministic fail-closed core maps the closed reconciliation tokens to a CLOSED `RecoveryReason` — exactly `ambiguous_restart`/`partial_execute`/`lost_session`/`stale_stage_output`/`duplicate_pr_ambiguity`/`manual_decision_required` — via `classify_recovery_reason` (first-match precedence; the `_` catch-all is `manual_decision_required`, the fail-closed safest default), gated by `needs_pending_attach` (decision ∈ pending_attach/blocked/failed OR recovery ∈ attach_manually/cancel/mark_failed), with `action_guidance` distinguishing the wait/retry, resume-same-worker, requeue, attach-manually, cancel, mark-failed paths (each a distinct next-safe-action + explicit blocked-unsafe-actions). `build_pending_attach_guide` is SANITIZED AT THE SOURCE: the raw `JobRow.account` account_id slug is NEVER rendered (`account_group` is always the constant redacted token), `rationale`/`evidence_paths` pass through the existing `accounts::sanitize_detail` credential chokepoint (fail-closed to `[redacted]`), and only durable non-sensitive GitHub branch/PR refs are emitted verbatim — never raw provider errors/emails/billing/quota/logs (they are never in the inputs #76 reads). `render_workpad_with_pending_attach` appends a distinctly-headed (`### Pending Attach Guide`) fence-safe (newline-flattened) SECOND ```json block AFTER the canonical body so the FIRST block stays the byte-stable `WorkpadClaim` and `workpad::extract_json_block` + every existing pending/blocked/pr_opened parser is unaffected (the guide is read only by the new `extract_pending_attach_json`). The thin async `render_pending_attach_guides` orchestrator (mirrors #75 `verify_stage_outputs`) rebuilds the SINGLE `## Overmind Workpad` comment from the parsed canonical claim (idempotent — rebuilding from the claim drops any prior section, never stacks) via `WorkpadStore::update` (single-comment; a missing Workpad / unparseable claim / update error is a PER-JOB lesson-8b degrade — `needs_attention++`, the pass CONTINUES, NEVER a 2nd comment created; only a genuine INFRA enumerate error aborts). It writes ONLY the Workpad guide section — it NEVER mutates `jobs.state`/`reconciliation_state`, NEVER creates a PR/lease/worker, NEVER touches git/docker, and the duplicate-PR ambiguity reason is surfaced/guided here but the duplicate-PR PREVENTION + recovery smoke stays #77. `workpad.rs` is ADDITIVE-only here (one re-export block); `state.rs`/`reconciliation.rs`/`reconcile_guard.rs`/`restart_recovery.rs`/`worker_recovery.rs`/`stage_output_trust.rs`/`stage.rs` are byte-frozen for #76.
_Avoid_: workpad reconciler, status feed, live telemetry, account renderer, duplicate-PR preventer
```

- [ ] **Step 4: Run to verify the guard passes**

Run: `cargo test -p overmind --test docs 2>&1 | tail -5`
Expected: PASS — the new #76 guard AND all three existing guards (their `< liveness` checks still hold; `liveness` only moved later).

- [ ] **Step 5: Create slice76_e2e.sh**

Create `scripts/test/slice76_e2e.sh`:

```bash
#!/usr/bin/env bash
# Issue 76 (Phase 2c / Slice 6) — pending-attach Workpad guide smoke.
# Additive: a new pending_attach module (pure core + async pass) + a
# render-pending-attach CLI verb + a run_dispatch_once after-#75 call
# site + one workpad.rs re-export + one CONTEXT term. dispatch_guard/
# plan_gate/reconciliation/reconcile_guard/restart_recovery/
# worker_recovery/stage_output_trust/stage/token_classifier/dispatch/
# daemon AND state.rs are BYTE-FROZEN (#76 adds NO state.rs read — it
# reuses the EXISTING list_non_terminal_jobs + get_reconciliation_state;
# the operator-attention signal is the #72-#75-recorded
# reconciliation_state row). workpad.rs is NOT frozen — #76 ADDITIVELY
# extends it (one re-export). Lesson-7 supersession: slice76_e2e does
# NOT chain slice75_e2e (slice75_e2e BYTE-FREEZES workpad.rs while #76
# additively extends it — the freeze sets contradict); instead the
# intervening #71-#75 + Phase-2b suites are re-run DIRECTLY and ONLY the
# authoritative Phase-2a gate slice51_e2e is chained, exactly the
# pattern slice73_e2e/slice74_e2e/slice75_e2e documented.
#
# AC1: pending-attach sections for ambiguous restart / partial execute /
#   lost session / stale stage output / duplicate PR ambiguity / manual
#   decision required.
# AC2: the guide JSON includes job/attempt id, current stage, stage
#   attempt, branch/PR links when safe, sanitized account/group summary,
#   evidence ids/paths, next safe action, blocked unsafe actions.
# AC3: raw account ids / credential refs / provider errors / emails /
#   billing-quota / logs are NOT rendered to GitHub.
# AC4: guidance distinguishes wait/retry, resume same worker, requeue,
#   attach manually, cancel, mark failed.
# AC5: updating the Workpad stays single-comment + `## Overmind Workpad`
#   contract compatible.
# AC6: tests verify rendered JSON + human summary per recovery reason.
# AC7: existing pending/blocked/pr_opened Workpad states stay parseable.
#
# Deterministic offline harness — completes in seconds. Wall-clock guard
# < 12 min. Opt-in: OVERMIND_E2E=1; self-skips.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice76_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice76_e2e] $*"; }
fail() { echo "[slice76_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice76_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
START_EPOCH="$(date +%s)"

# --- AC1-AC4: the pending_attach pure core + orchestrator unit tests.
if ! ( cd "$ROOT" && cargo test -p overmind --lib pending_attach >/dev/null 2>&1 ); then
  fail "pending_attach pure core + orchestrator unit tests failed (AC1-AC4)"
fi
ok "AC1-AC4 pending_attach classify/gate/guidance/builder/renderer/orchestrator green"

# --- AC1/AC5/AC6/AC7: the per-recovery-reason integration scenarios.
if ! ( cd "$ROOT" && cargo test -p overmind --test pending_attach_lifecycle >/dev/null 2>&1 ); then
  fail "pending_attach_lifecycle AC scenarios failed (AC1/AC5/AC6/AC7)"
fi
ok "AC1/AC5/AC6/AC7 pending-attach integration scenarios green"

# --- AC5 (CLI): the render-pending-attach verb exit codes (0 clean /
# 2 needs-attention OR bad config / 1 infra) — and the #75 verify-
# stage-outputs + #74 recover-workers + #73 recover-restart + #72
# reconcile-dispatch verbs are UNCHANGED (shared main.rs match), and
# the additive #76 hook in run_dispatch_once is an idempotent fast
# no-op on the existing dispatch-once fixtures.
if ! ( cd "$ROOT" && cargo test -p overmind --test cli render_pending_attach >/dev/null 2>&1 ); then
  fail "render-pending-attach CLI exit-code tests failed (AC5)"
fi
if ! ( cd "$ROOT" && cargo test -p overmind --test cli verify_stage_outputs >/dev/null 2>&1 ); then
  fail "#75 verify-stage-outputs CLI regressed (shared main.rs)"
fi
if ! ( cd "$ROOT" && cargo test -p overmind --test cli recover_workers >/dev/null 2>&1 ); then
  fail "#74 recover-workers CLI regressed (shared main.rs)"
fi
if ! ( cd "$ROOT" && cargo test -p overmind --test cli recover_restart >/dev/null 2>&1 ); then
  fail "#73 recover-restart CLI regressed (shared main.rs)"
fi
if ! ( cd "$ROOT" && cargo test -p overmind --test cli dispatch_once >/dev/null 2>&1 ); then
  fail "dispatch-once CLI regressed (the additive #76 hook must be a no-op here)"
fi
ok "render-pending-attach 0/2/1 green; #72/#73/#74/#75 verbs + dispatch-once unchanged (additive no-op)"

# --- D10: the CONTEXT.md Workpad Pending Attach Guide glossary guard
# (and the three existing #73/#74/#75 guards still pass).
if ! ( cd "$ROOT" && cargo test -p overmind --test docs >/dev/null 2>&1 ); then
  fail "CONTEXT.md term guards failed (D10)"
fi
ok "D10 CONTEXT.md Workpad Pending Attach Guide term anchored after #75 term"

# --- Freeze: the named files MUST be byte-unchanged vs origin/main.
# state.rs is BYTE-FROZEN for #76 (NO new read). workpad.rs is NOT in
# the set — #76 ADDITIVELY extends it (one re-export block).
CHANGED="$(git -C "$ROOT" diff --stat origin/main -- \
  crates/master/src/dispatch_guard.rs \
  crates/master/src/plan_gate.rs \
  crates/master/src/reconciliation.rs \
  crates/master/src/reconcile_guard.rs \
  crates/master/src/restart_recovery.rs \
  crates/master/src/worker_recovery.rs \
  crates/master/src/stage_output_trust.rs \
  crates/master/src/stage.rs \
  crates/master/src/token_classifier.rs \
  crates/master/src/dispatch.rs \
  crates/master/src/daemon.rs \
  crates/master/src/state.rs)"
[[ -z "$CHANGED" ]] || fail "freeze breach (a byte-frozen file changed): $CHANGED"
ok "freeze dispatch_guard/plan_gate/reconciliation/reconcile_guard/restart_recovery/worker_recovery/stage_output_trust/stage/token_classifier/dispatch/daemon/state byte-unchanged"

# --- Phase-2a/2b/#71-#75 non-regression (lesson-7: re-run DIRECTLY,
# chain ONLY slice51_e2e — see header).
if ! ( cd "$ROOT" && cargo test -p overmind reconciliation >/dev/null 2>&1 ); then
  fail "#71 reconciliation substrate regressed (AC7)"
fi
ok "AC7 #71 reconciliation substrate green"

if ! ( cd "$ROOT" && cargo test -p overmind reconcile_guard >/dev/null 2>&1 ); then
  fail "#72 reconcile_guard substrate regressed (AC7)"
fi
ok "AC7 #72 reconcile_guard substrate green"

if ! ( cd "$ROOT" && \
    cargo test -p overmind restart_recovery >/dev/null 2>&1 && \
    cargo test -p overmind --test restart_recovery_lifecycle >/dev/null 2>&1 ); then
  fail "#73 restart_recovery substrate/integration regressed (AC7)"
fi
ok "AC7 #73 restart_recovery core + orchestrator + integration green"

if ! ( cd "$ROOT" && \
    cargo test -p overmind worker_recovery >/dev/null 2>&1 && \
    cargo test -p overmind --test worker_recovery_lifecycle >/dev/null 2>&1 ); then
  fail "#74 worker_recovery substrate/integration regressed (AC7)"
fi
ok "AC7 #74 worker_recovery core + orchestrator + integration green"

if ! ( cd "$ROOT" && \
    cargo test -p overmind stage_output_trust >/dev/null 2>&1 && \
    cargo test -p overmind --test stage_output_trust_lifecycle >/dev/null 2>&1 ); then
  fail "#75 stage_output_trust substrate/integration regressed (AC7)"
fi
ok "AC7 #75 stage_output_trust core + orchestrator + integration green"

if ! ( cd "$ROOT" && \
    cargo test -p overmind --test dispatch_lifecycle >/dev/null 2>&1 && \
    cargo test -p overmind --test handoff_lifecycle >/dev/null 2>&1 && \
    cargo test -p overmind --test all_cooldown_lifecycle >/dev/null 2>&1 ); then
  fail "Phase-2b #62/#63/#64 + #72 dispatch integration regressed (AC7)"
fi
ok "AC7 Phase-2b/#72 integration suites green (direct)"

if ! ( cd "$ROOT" && OVERMIND_E2E=1 bash scripts/test/slice51_e2e.sh >/dev/null 2>&1 ); then
  fail "slice51_e2e (Phase-2a reviewable-PR + dispatch-guard) regressed (AC7)"
fi
ok "AC7 Phase-2a slice51_e2e still green (reviewable-PR + dispatch-guard preserved)"

ELAPSED=$(( $(date +%s) - START_EPOCH ))
(( ELAPSED < 720 )) || fail "wall clock ${ELAPSED}s exceeded 12 min sanity guard"
log "elapsed ${ELAPSED}s (< 12 min sanity guard)"
echo "[slice76_e2e] ALL OK"
```

Then: `chmod +x scripts/test/slice76_e2e.sh`

- [ ] **Step 6: Run the full gate**

Run:
```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace 2>&1 | tail -3
OVERMIND_E2E=1 bash scripts/test/slice76_e2e.sh
shellcheck scripts/test/slice76_e2e.sh
```
Expected: fmt 0; clippy 0; workspace tests `N passed, 0 failed, 1 ignored` (N ≥ prior 771 + the new pending_attach + lifecycle + cli + docs tests); `[slice76_e2e] ALL OK`; shellcheck clean.

- [ ] **Step 7: Freeze verification (byte-exact, vs origin/main)**

Run:
```bash
git -C "$(git rev-parse --show-toplevel)" diff --stat origin/main -- \
  crates/master/src/dispatch_guard.rs crates/master/src/plan_gate.rs \
  crates/master/src/reconciliation.rs crates/master/src/reconcile_guard.rs \
  crates/master/src/restart_recovery.rs crates/master/src/worker_recovery.rs \
  crates/master/src/stage_output_trust.rs crates/master/src/stage.rs \
  crates/master/src/token_classifier.rs crates/master/src/dispatch.rs \
  crates/master/src/daemon.rs crates/master/src/state.rs
```
Expected: EMPTY output (every frozen file byte-unchanged; note `workpad.rs` is intentionally NOT in this set).

- [ ] **Step 8: Commit**

```bash
git add CONTEXT.md crates/master/tests/docs.rs scripts/test/slice76_e2e.sh
git commit -m "Issue 76: CONTEXT Workpad Pending Attach Guide term + docs guard + slice76_e2e (lesson-7 supersession)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Self-Review (run by the plan author against the spec — completed)

**1. Spec coverage (issue #76 ACs):**
- "Workpad renderer supports pending attach sections for [6 reasons]" → Task 1 (`RecoveryReason`), Task 2 (`classify_recovery_reason`), Task 4 (`render_pending_attach_section`), Task 6 (one test per reason). ✓
- "Pending attach JSON includes job id, attempt id, current stage, stage attempt, branch/PR links when safe, sanitized account/group summary, evidence artifact ids/paths, next safe action, blocked unsafe actions" → Task 3 `PendingAttachGuide` has every field; Task 3/6 assert them. ✓
- "Raw account ids, credential refs, raw provider errors, emails, billing/quota, sensitive logs not rendered" → D6; Task 3 `account_group = REDACTED`, `sanitize_detail` chokepoint, full-matrix operator-safe test; Task 6 body-level leak asserts. ✓
- "guidance distinguishes wait/retry, resume same worker, requeue, attach manually, cancel, mark failed" → D5 `action_guidance`, Task 2 distinctness test. ✓
- "Updating the Workpad remains single-comment and `## Overmind Workpad` compatible" → D7/D9; Task 4 canonical-block-preserved test, Task 5 single-comment + idempotent test, Task 6 `comment_count==1`. ✓
- "Tests verify rendered pending attach JSON and human summary for each recovery reason" → Task 6 six `*_reason` tests assert both the guide JSON and the body human summary. ✓
- "Existing pending/blocked/pr_opened Workpad states remain parseable" → Task 4 (`extract_json_block` still returns canonical), Task 6 `existing_pending_blocked_pr_opened_states_remain_parseable`. ✓
- "Blocked by #73,#74,#75" → all merged into origin/main `1beeb664`; #76 reads their recorded `reconciliation_state`. ✓

**2. Placeholder scan:** no TBD/TODO/"handle edge cases"/"similar to Task N"; every code step has complete code. The "implementer note"s (Task 5 unit-store, Task 6 `InMemWorkpad`+`tmp_db`, Task 7 cli harness) cite the EXACT verified sibling precedents (`stage_output_trust_lifecycle.rs:14-19,103,106`, `restart_recovery_lifecycle.rs:10-11,76-77`, `cli.rs:2186-2330`) and the plan code is exact (not "adapt the name"); they are scope/precedent anchors, not placeholders. ✓

**3. Type consistency:** `RecoveryReason`/`ActionGuidance`/`PendingAttachGuide`/`VerifiedPendingAttach`/`PendingAttachReport` and the fns `classify_recovery_reason`/`needs_pending_attach`(4-arg)/`action_guidance`/`sanitize_evidence_path`/`build_pending_attach_guide`/`render_pending_attach_section`/`render_workpad_with_pending_attach`/`extract_pending_attach_json`/`render_pending_attach_guides` are spelled identically across Tasks 1-8, the workpad.rs re-export, main.rs, and both test files. `needs_pending_attach` is the 4-arg `(decision, recovery, lane, claim)` form EVERYWHERE (D4, Task 2 impl+test, Task 5 orchestrator call site). `RecoveryAction`/`ReconciliationDecision`/`LaneState`/`JobClaimState` match the frozen reconciliation.rs names. CLI verb `render-pending-attach`/`Commands::RenderPendingAttach`/`run_render_pending_attach` consistent. ✓

**5. Execution-time adjudication — #76 plan defect 1 (caught by the Task-4 implementer halt-discipline, lesson 9 third net; the adversarial review + author self-review missed it):** the Task-4/5/6 test fixtures set the `WorkpadClaim`/JobRow `account` to `acct-…` and asserted `!body.contains("acct-")` over the WHOLE rendered body. But `crate::workpad::render_workpad_body` (frozen Phase-2a) deliberately serializes `WorkpadClaim.account` into the canonical first ```json block — proven by the existing `workpad.rs` test `body_starts_with_exact_heading_and_has_canonical_json` asserting `v["account"]=="acct-1"`. #76 preserves that canonical block BYTE-FOR-BYTE (D7); its AC3 guarantee is about the GUIDE section it ADDS. Adjudication: every "no account leak" assertion is re-scoped to the #76-added guide block (`extract_pending_attach_json` + `account_group == REDACTED`); whole-body checks for values #76 NEVER emits (e.g. `lease-secret`) are retained as stronger checks; Task-4 additionally asserts the canonical block is preserved verbatim (`v["account"]=="acct-secret-77"`). Tasks 4/5/6 test code updated; impl code (Tasks 1-3, committed) unaffected — plan==code stays in sync. Spec reviewers must independently re-validate this scope is correct vs the real frozen Phase-2a Workpad contract.

**4. Adversarial review adjudications baked in (pre-execution, per pipeline lesson 9):** an adversarial plan review found 3 CRITICAL + 2 IMPORTANT + 1 MINOR; ALL premises were re-verified against the real merged tree in this worktree and ALL fixes are now in the plan above:
- **CRITICAL-1 (gate skipped `partial_execute`/`stale_stage_output` before classification — AC1 contradiction):** `needs_pending_attach` redesigned to the 4-arg FAIL-CLOSED "not provably-clean-steady-state" predicate (D4 + Task 2). All 6 Task-6 reason tuples re-traced through gate→classifier (first-match arms): each passes the gate AND hits its intended arm with no earlier interception — `ambiguous_restart`(arm4), `partial_execute`(arm3), `lost_session`(arm2), `stale_stage_output`(arm1), `duplicate_pr_ambiguity`(arm5), `manual_decision_required`(arm6). The 3 Task-5 orchestrator tuples likewise verified (attach=LostSession, skip=clean, degrade=ManualDecisionRequired).
- **CRITICAL-2 (`FakeWorkpadStore` is `#[cfg(test)]`, invisible to the integration crate):** Task 6 now defines a local `InMemWorkpad` impl of the `pub WorkpadStore` trait, mirroring the working precedent `restart_recovery_lifecycle.rs:76` (`#[async_trait::async_trait] impl WorkpadStore for FakeWp`; `async-trait` confirmed usable in these integration tests). workpad.rs stays additive-only (the single `pub use` — scope preserved).
- **CRITICAL-3 (`run_migrations()`/`insert_job_for_test`/`sqlite::memory:` do not exist):** all Task-5/6 setups use the verified pattern — `tempfile::tempdir()` + `sqlite://…/state.db` + `StateStore::open` (migrations internal) + `claim_job`, TempDir guard kept alive.
- **IMPORTANT-1 (`sanitize_detail` entropy-flags the whole composed rationale → always `[redacted]`, defeating AC2/AC6):** the rationale is built ONLY from already-safe closed tokens and is NOT round-tripped through `sanitize_detail`; Task 3 adds regression asserts (`rationale.contains(reason)` / `"issue 76"` / `!= "[redacted]"`).
- **IMPORTANT-2 (raw `worktree_path`/`stage_output_path` leak `/home/<user>`):** new pure `sanitize_evidence_path` emits only the last two non-identifying path components then `sanitize_detail` backstop; Task 3 adds a `/home/alice/secret-proj/.overmind/out` leak test.
- **MINOR-1 (Task-7 harness):** the 4 CLI tests now reproduce the exact #75 `verify_stage_outputs_*` harness verbatim (`bin()` + inline YAML + `install_fake_gh` + `PATH`), with the needs-attention case seeding a reconciliation row so the degrade path yields exit 2.
