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

# --- Phase-2a/2b/#71 non-regression: chain the prior slice's FINAL smoke
# exactly as slice71_e2e chained slice64_e2e (re-use, no new mechanism).
if ! ( cd "$ROOT" && OVERMIND_E2E=1 bash scripts/test/slice71_e2e.sh >/dev/null 2>&1 ); then
  fail "slice71_e2e (Phase-2a/2b/#71 non-regression) regressed (AC7)"
fi
ok "AC7 Phase-2a/2b/#71 slice71_e2e still green (full prior-slice non-regression)"

ELAPSED=$(( $(date +%s) - START_EPOCH ))
(( ELAPSED < 720 )) || fail "wall clock ${ELAPSED}s exceeded 12 min sanity guard"
log "elapsed ${ELAPSED}s (< 12 min sanity guard)"
echo "[slice72_e2e] ALL OK"
