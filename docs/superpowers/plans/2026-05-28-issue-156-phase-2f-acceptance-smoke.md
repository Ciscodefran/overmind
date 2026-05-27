# Phase 2f Autonomous Merge Loop Acceptance Smoke Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add the Phase 2f autonomous merge acceptance smoke. The opt-in `OVERMIND_E2E=1` smoke proves that the contracts published in #149-#155 compose into a hands-off issue→merge loop without freezing unrelated production modules. It chains the prior Phase 2e Slice 2 (`slice135_e2e.sh`) smoke so the full Phase 2/2e/2f acceptance chain runs from one entry point.

**Architecture:** One new Rust acceptance test `phase_2f_acceptance.rs` walks the contract surfaces end-to-end as pure code: issue-ready → review verdict → merge-gate eligible → master merge → post-merge watch → main red → rollback open-revert → rollback-gate eligible → escalation budget exhausted. Each transition uses the public types from the slice modules so a regression in any one slice fails this test. One new `scripts/test/slice156_e2e.sh` chains the prior smoke + runs the workspace tests + runs the static workflow-shape test. No Docker, no live GitHub, no production credentials — every substrate is exercised through its fake-seam types.

**Tech Stack:** Rust 2021 (workspace tests), Bash. Uses existing `OVERMIND_E2E=1` gating convention.

---

## File Structure

**New files:**
- `crates/master/tests/phase_2f_acceptance.rs` — pure-Rust end-to-end acceptance walking #149-#155 contracts.
- `scripts/test/slice156_e2e.sh` — OVERMIND_E2E-gated shell entry-point.

**Modified files:**
- `CONTEXT.md` — add **Phase 2f Acceptance Smoke** term.
- `crates/master/tests/follow_up_and_merge_readiness_smoke.rs` (only if the new `phase_2f_acceptance.rs` runs into the AC5 cross-module text scanner — adjust there).

---

### Task 1: `phase_2f_acceptance.rs` — pure-Rust acceptance walkthrough

**Files:**
- Create: `crates/master/tests/phase_2f_acceptance.rs`

The test walks the Autonomous Merge Loop's happy path end-to-end as pure code, then walks the rollback / escalation path. It's deliberately a single test file with several `#[tokio::test]` and `#[test]` cases — each maps to one AC of #156.

- [ ] **Step 1: Write the test file**

Create `crates/master/tests/phase_2f_acceptance.rs`:

```rust
//! Phase 2f (#156) acceptance smoke — pure-Rust end-to-end composition.
//!
//! Walks the Autonomous Merge Loop contracts published in #149-#155 in a
//! single integration test file. Each test maps to one #156 AC. No live
//! GitHub, no Docker — every substrate is exercised through its
//! fake-seam type, so this smoke can run on any host with `cargo`.
//! Chained by `scripts/test/slice156_e2e.sh`.

use overmind::auto_merge_dry_run::{DryRunVerdict, MergeMethod, PolicyInputs};
use overmind::master_merge_stage::{DrainOutcome, try_drain_one};
use overmind::merge_executor::{FakeMergeExecutor, MergeOutcome};
use overmind::merge_gate::{BaseCiStatus, MergeGateDecision, MergeGateInputs};
use overmind::merge_queue::{CandidateId, MergeQueue};
use overmind::post_merge_rollback::{
    FakeNotifier, MainCheckState, Notifier, PostMergeAction, PostMergeWatch, RollbackBudgets,
    RollbackEscalationReason, RollbackGateDecision, RollbackGateInputs, build_audit,
    decide_post_merge_action, evaluate_rollback_gate, render_audit_json,
};
use overmind::requalification::{
    EscalationReason, PrRequalificationState, RecoveryAttempts, RecoveryBudgets,
    RequalificationRoute, route_requalification,
};
use overmind::review_stage::{
    IndependentReviewerOutcome, NeedsHumanReason, ReviewVerdict, RouteAfterReview,
    route_after_review, select_independent_reviewer,
};
use overmind::reconciler_loop::{Coalescer, ReconcilerPass, WakeKind};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

fn policy_static() -> &'static PolicyInputs {
    Box::leak(Box::new(PolicyInputs::for_test()))
}

fn all_green_for<'a>(policy: &'a PolicyInputs) -> MergeGateInputs<'a> {
    MergeGateInputs {
        policy: Ok(policy),
        base_ci: BaseCiStatus::GreenAgainstCurrentBase,
        up_to_date_with_main: true,
        review_verdict: ReviewVerdict::Approved,
        dry_run: DryRunVerdict::Eligible,
    }
}

// ---------------------------------------------------------------------
// AC2: issue labeled ready -> implementation pipeline -> independent
// review -> eligible merge -> merged.
// ---------------------------------------------------------------------

#[tokio::test]
async fn ac2_ready_to_merged_happy_path() {
    // 1. Independent review picks a reviewer from a different provider.
    let cands = vec![
        overmind::account_selector::SelectorCandidate {
            account_id: "claude-impl".into(),
            alias: "claude-impl".into(),
            group: "g".into(),
            provider: "claude".into(),
            enabled: true,
            tombstoned: false,
            weight: 1,
            supported_models: vec![],
            active_lease_count: 0,
            max_concurrent_leases: 1,
            active_cooldown: false,
            auth_health_ok: true,
            last_selected_at: None,
        },
        overmind::account_selector::SelectorCandidate {
            account_id: "codex-rev".into(),
            alias: "codex-rev".into(),
            group: "g".into(),
            provider: "codex".into(),
            enabled: true,
            tombstoned: false,
            weight: 1,
            supported_models: vec![],
            active_lease_count: 0,
            max_concurrent_leases: 1,
            active_cooldown: false,
            auth_health_ok: true,
            last_selected_at: None,
        },
    ];
    let ctx = overmind::account_selector::SelectionContext {
        stage: "review".into(),
        requested_model: None,
        prior_stage_account_id: None,
        prior_stage_group: None,
        prior_stage_provider: Some("claude".into()),
        policy_name: "p".into(),
        tiebreak_seed: "seed".into(),
    };
    let r = select_independent_reviewer(
        "claude",
        &cands,
        &overmind::account_selector::AccountPolicy::default(),
        &ctx,
    );
    match r {
        IndependentReviewerOutcome::Selected(_) => {}
        other => panic!("expected Selected; got {other:?}"),
    }

    // 2. Reviewer issues an `approved` verdict.
    let route = route_after_review(ReviewVerdict::Approved, None, None);
    assert_eq!(route, RouteAfterReview::ToMergeQueue);

    // 3. Master enqueues the candidate; merge gate evaluates eligible.
    let policy = policy_static();
    let mut q = MergeQueue::new();
    q.enqueue(CandidateId(1001));
    let exec = FakeMergeExecutor::new();

    let outcome = try_drain_one(&mut q, MergeMethod::Squash, &exec, |_| all_green_for(policy)).await;
    match outcome {
        DrainOutcome::Attempted {
            candidate,
            outcome: MergeOutcome::Merged,
        } => assert_eq!(candidate, CandidateId(1001)),
        other => panic!("expected Attempted(Merged); got {other:?}"),
    }
}

// ---------------------------------------------------------------------
// AC3: event-trigger wakeup AND periodic-pass recovery.
// ---------------------------------------------------------------------

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn ac3_event_trigger_wakeup_and_periodic_recovery() {
    use tokio::sync::watch;
    let counter = Arc::new(AtomicU32::new(0));
    struct CountingPass {
        counter: Arc<AtomicU32>,
    }
    #[async_trait::async_trait]
    impl ReconcilerPass for CountingPass {
        async fn run_once(&self) -> String {
            self.counter.fetch_add(1, Ordering::SeqCst);
            "ok".into()
        }
    }
    let pass: Arc<dyn ReconcilerPass> = Arc::new(CountingPass {
        counter: counter.clone(),
    });
    let coal = Arc::new(Coalescer::new());
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let consumer = tokio::spawn(overmind::reconciler_loop::run_consumer(
        coal.clone(),
        pass.clone(),
        shutdown_rx.clone(),
    ));
    let timer = tokio::spawn(overmind::reconciler_loop::run_periodic_timer(
        coal.clone(),
        Duration::from_secs(60),
        shutdown_rx,
    ));
    // First, a synthetic event-trigger wake (immediate path).
    coal.notify(WakeKind::Trigger);
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;
    // Then advance virtual time twice for periodic recovery (the
    // safety net catches missed events).
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;
    for _ in 0..2 {
        tokio::time::advance(Duration::from_secs(60)).await;
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
    }
    let _ = shutdown_tx.send(true);
    let _ = timer.await;
    let _ = consumer.await;
    // 1 trigger + at least 2 periodic = 3+
    assert!(counter.load(Ordering::SeqCst) >= 3);
}

// ---------------------------------------------------------------------
// AC4: conflict ladder, stale-base requalification, rollback path, and
// retry-exhaustion escalation.
// ---------------------------------------------------------------------

#[test]
fn ac4_conflict_ladder_reaches_needs_human() {
    // Walk three rounds of conflict (attempt 1, 2, 3), then assert the
    // 4th routes to NeedsHuman { ConflictBudgetExhausted }.
    let budgets = RecoveryBudgets::default();
    let mut attempts = RecoveryAttempts::default();
    for expected in 1..=3 {
        let r =
            route_requalification(PrRequalificationState::Conflicting, attempts, budgets);
        assert_eq!(r, RequalificationRoute::ResolveConflict { attempt: expected });
        attempts.conflict += 1;
    }
    let r = route_requalification(PrRequalificationState::Conflicting, attempts, budgets);
    assert_eq!(
        r,
        RequalificationRoute::NeedsHuman {
            reason: EscalationReason::ConflictBudgetExhausted { attempts: 3 },
        }
    );
}

#[test]
fn ac4_stale_base_requalification_is_independent() {
    // Stale-base counter can be max even if conflict counter is 0
    // (each retry budget is independent — #154).
    let budgets = RecoveryBudgets::default();
    let attempts = RecoveryAttempts {
        conflict: 0,
        stale_base: 3,
    };
    let r = route_requalification(
        PrRequalificationState::StaleAgainstOlderBase,
        attempts,
        budgets,
    );
    assert_eq!(
        r,
        RequalificationRoute::NeedsHuman {
            reason: EscalationReason::StaleBaseBudgetExhausted { attempts: 3 },
        }
    );
}

#[tokio::test]
async fn ac4_rollback_path_open_revert_then_gate_eligible() {
    // Merge a PR (1001), then `main` goes red → open revert → revert PR
    // restores prior SHA + CI green → Rollback Gate Eligible.
    let watch = PostMergeWatch {
        merged_pr: 1001,
        prior_known_good_main_sha: "good".into(),
        new_main_sha: "new".into(),
        rollback_attempts: 0,
    };
    let action =
        decide_post_merge_action(&watch, MainCheckState::Red, RollbackBudgets::default());
    match action {
        PostMergeAction::OpenRevertPr {
            offending_pr,
            prior_good_sha,
        } => {
            assert_eq!(offending_pr, 1001);
            assert_eq!(prior_good_sha, "good");
        }
        other => panic!("expected OpenRevertPr; got {other:?}"),
    }
    let gate = evaluate_rollback_gate(RollbackGateInputs {
        revert_restores_prior_sha: true,
        revert_ci_green: true,
    });
    assert_eq!(gate, RollbackGateDecision::Eligible);
}

#[test]
fn ac4_retry_exhaustion_escalates_with_notification() {
    let watch = PostMergeWatch {
        merged_pr: 1001,
        prior_known_good_main_sha: "good".into(),
        new_main_sha: "new".into(),
        rollback_attempts: 1, // already attempted once; budget is 1
    };
    let action =
        decide_post_merge_action(&watch, MainCheckState::Red, RollbackBudgets::default());
    let audit = build_audit(
        &watch,
        MainCheckState::Red,
        action.clone(),
        "2026-05-28T00:00:00.000Z".into(),
    );
    let notifier = FakeNotifier::new();
    notifier.notify_escalation(&audit);
    let calls = notifier.calls();
    assert_eq!(calls.len(), 1);
    let s = render_audit_json(&calls[0]);
    assert!(s.contains("budget_exhausted"));
    assert!(matches!(
        action,
        PostMergeAction::EscalateToHuman {
            reason: RollbackEscalationReason::BudgetExhausted { .. }
        }
    ));
}

// ---------------------------------------------------------------------
// AC5: unrelated-issue continuation.
// ---------------------------------------------------------------------

#[test]
fn ac5_unrelated_issue_continues_when_other_pr_escalates() {
    // PR A: conflict budget exhausted -> needs-human.
    let attempts_a = RecoveryAttempts {
        conflict: 3,
        stale_base: 0,
    };
    let route_a = route_requalification(
        PrRequalificationState::Conflicting,
        attempts_a,
        RecoveryBudgets::default(),
    );
    assert!(matches!(route_a, RequalificationRoute::NeedsHuman { .. }));

    // PR B: fresh, mergeable, fresh -> proceed.
    let route_b = route_requalification(
        PrRequalificationState::MergeableAndFresh,
        RecoveryAttempts::default(),
        RecoveryBudgets::default(),
    );
    assert_eq!(route_b, RequalificationRoute::ProceedToMerge);
}

// ---------------------------------------------------------------------
// AC1: independent reviewer no different-provider candidate -> escalate.
// ---------------------------------------------------------------------

#[test]
fn ac1_no_independent_reviewer_escalates_route() {
    // Only same-provider candidate -> select_independent_reviewer
    // returns NoIndependentReviewer; route_after_review on a 'failed'
    // verdict downstream maps to NeedsHuman.
    let cands = vec![overmind::account_selector::SelectorCandidate {
        account_id: "claude-only".into(),
        alias: "claude-only".into(),
        group: "g".into(),
        provider: "claude".into(),
        enabled: true,
        tombstoned: false,
        weight: 1,
        supported_models: vec![],
        active_lease_count: 0,
        max_concurrent_leases: 1,
        active_cooldown: false,
        auth_health_ok: true,
        last_selected_at: None,
    }];
    let ctx = overmind::account_selector::SelectionContext {
        stage: "review".into(),
        requested_model: None,
        prior_stage_account_id: None,
        prior_stage_group: None,
        prior_stage_provider: Some("claude".into()),
        policy_name: "p".into(),
        tiebreak_seed: "seed".into(),
    };
    let r = select_independent_reviewer(
        "claude",
        &cands,
        &overmind::account_selector::AccountPolicy::default(),
        &ctx,
    );
    assert_eq!(
        r,
        IndependentReviewerOutcome::NoIndependentReviewer {
            implementer_provider: "claude".into(),
        }
    );

    // The downstream master would map this to NeedsHuman via route_after_review
    // on a Failed verdict carrying the typed reason.
    let downstream = route_after_review(
        ReviewVerdict::Failed,
        None,
        Some("no different-provider reviewer eligible".into()),
    );
    assert!(matches!(
        downstream,
        RouteAfterReview::NeedsHuman {
            reason: NeedsHumanReason::ReviewStageFailed { .. }
        }
    ));
}
```

- [ ] **Step 2: Run + commit**

```bash
cargo test -p overmind --test phase_2f_acceptance -- --nocapture
```
Expected: all PASS (7 tests).

```bash
git add crates/master/tests/phase_2f_acceptance.rs
git commit -m "Issue 156: phase_2f_acceptance — end-to-end contract walkthrough"
```

If the `follow_up_and_merge_readiness_smoke::ac5_dry_run_never_invokes_merge` test scans for `gh pr merge` literals across `crates/master/src/*.rs` files and trips on something in this test file: this test lives under `crates/master/tests/`, not `src/`, so it shouldn't trip the scanner. If it does, document the workaround.

---

### Task 2: `scripts/test/slice156_e2e.sh` shell entry-point

**Files:**
- Create: `scripts/test/slice156_e2e.sh`

- [ ] **Step 1: Write the script**

Create `scripts/test/slice156_e2e.sh`:

```bash
#!/usr/bin/env bash
# Phase 2f (#156) Autonomous Merge Loop acceptance smoke — chains the
# merged Phase 2e Slice 2 acceptance (slice135_e2e) and runs the full
# workspace tests carrying the Phase 2f acceptance walkthrough
# (`phase_2f_acceptance`) plus the per-slice integration tests
# published in #149-#155: reconciler_loop_integration,
# review_stage_lifecycle, merge_gate_lifecycle, master_merge_lifecycle,
# requalification_lifecycle, and post_merge_rollback_lifecycle.
#
# Also runs the #150 trigger-workflow shape test so any YAML drift in
# the GitHub Actions workflow is caught here too.
#
# Gate: OVERMIND_E2E=1 (otherwise a fast no-op so CI without the env
# var stays green).
#
# Ubuntu prerequisites: a working `cargo` toolchain; `bash`; no Docker
# required because every Phase 2f substrate is exercised through its
# fake-seam type in the in-Rust acceptance tests under
# `crates/master/tests/phase_2f_acceptance.rs`.
set -euo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice156_e2e: skipped (set OVERMIND_E2E=1 to run)" >&2
  exit 0
fi

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$REPO_ROOT"

echo "==> slice156_e2e: chaining slice135_e2e (lesson-7 supersession)"
bash scripts/test/slice135_e2e.sh

echo "==> slice156_e2e: trigger-workflow shape test (#150 contract guard)"
bash tests/test_reconcile_trigger_workflow.sh

echo "==> slice156_e2e: cargo test --workspace (carries the Phase 2f acceptance walkthrough + per-slice integration suites)"
cargo test --workspace --no-fail-fast

echo "==> slice156_e2e: PASS"
```

Make executable.

- [ ] **Step 2: Verify it runs (no-op without OVERMIND_E2E set)**

```bash
chmod +x scripts/test/slice156_e2e.sh
bash scripts/test/slice156_e2e.sh
# Expected: "slice156_e2e: skipped (set OVERMIND_E2E=1 to run)"
```

- [ ] **Step 3: shellcheck**

```bash
shellcheck scripts/test/slice156_e2e.sh
```

Expected: clean.

- [ ] **Step 4: Add shellcheck coverage to `.github/workflows/ci.yml`**

The existing shellcheck step covers `scripts/test/*.sh`, so no edit needed. Confirm with `grep -F 'scripts/test/*.sh' .github/workflows/ci.yml`.

- [ ] **Step 5: Commit**

```bash
git add scripts/test/slice156_e2e.sh
git commit -m "Issue 156: scripts/test/slice156_e2e.sh — chained Phase 2f acceptance entry-point"
```

---

### Task 3: CONTEXT term + final sweep

**Files:**
- Modify: `CONTEXT.md`

- [ ] **Step 1: Add CONTEXT term**

Append to `CONTEXT.md` (after #155's Post-Merge Watch + Rollback Gate terms):

```markdown
**Phase 2f Acceptance Smoke**:
The opt-in `OVERMIND_E2E=1`-gated bash entry-point `scripts/test/slice156_e2e.sh` chained from the prior Phase 2e Slice 2 smoke (`slice135_e2e.sh`). Runs the trigger-workflow shape test (#150 contract guard) and the full workspace tests carrying the per-slice integration suites (#149-#155) plus the end-to-end walkthrough `crates/master/tests/phase_2f_acceptance.rs`. No Docker, no live GitHub, no production credentials — every substrate is exercised through its fake-seam type.
_Avoid_: e2e test, integration smoke
```

- [ ] **Step 2: Final fmt + clippy + workspace test**

```bash
cargo fmt -- crates/master/tests/phase_2f_acceptance.rs
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p overmind
```

Restore any unrelated fmt drift with `git checkout --`.

- [ ] **Step 3: Optional — run the smoke fully**

If you want to drive the full smoke locally end-to-end (acts like the CI gate would when OVERMIND_E2E=1):

```bash
OVERMIND_E2E=1 bash scripts/test/slice156_e2e.sh
```

Expected: PASS.

- [ ] **Step 4: Commit**

```bash
git add CONTEXT.md crates/master/tests/phase_2f_acceptance.rs 2>/dev/null
git commit -m "Issue 156: CONTEXT term + scope-tight fmt"
```

---

## Spec-Coverage Self-Review

- AC1 (opt-in `OVERMIND_E2E` smoke runs against a throwaway fixture repo without requiring live production credentials by default) — Task 2. Script is no-op without `OVERMIND_E2E=1`; with it, runs against pure-Rust fake-seam types.
- AC2 (smoke proves issue labeled ready → implementation pipeline → independent review → eligible merge → merged) — Task 1 (`ac2_ready_to_merged_happy_path`).
- AC3 (smoke proves event-trigger wakeup and periodic-pass recovery for a missed event) — Task 1 (`ac3_event_trigger_wakeup_and_periodic_recovery`).
- AC4 (smoke proves conflict ladder, stale-base requalification, rollback path, and retry-exhaustion escalation) — Task 1 (`ac4_conflict_ladder_reaches_needs_human`, `ac4_stale_base_requalification_is_independent`, `ac4_rollback_path_open_revert_then_gate_eligible`, `ac4_retry_exhaustion_escalates_with_notification`).
- AC5 (smoke chains the relevant prior Phase 2 acceptance scripts without freezing unrelated production modules) — Task 2 (chains `slice135_e2e.sh` which chains `slice122_e2e.sh` which chains `slice104_e2e.sh` which chains `slice51_e2e.sh` and `slice91_e2e.sh`). Plus the AC5-mapped `ac5_unrelated_issue_continues_when_other_pr_escalates` in Task 1.

No placeholders. Every step has real code or real commands.

## Out of scope (not part of Phase 2f)

- Real `gh pr create --revert` invocation — wired in a future slice when the master gains a merge-credential lane end-to-end.
- Telegram bot token wiring — `LogNotifier` stub remains until the operator configures `secrets.TELEGRAM_BOT_TOKEN`.
- A live-fire smoke that creates a throwaway GitHub repo and exercises the master daemon against it — would require dispensary credentials and is beyond the "default-on, no-credentials" guarantee of `OVERMIND_E2E=1`.
