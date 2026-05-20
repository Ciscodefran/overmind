#!/usr/bin/env bash
# Issue 77 (Phase 2c / Slice 7) — Recovery smoke + duplicate-PR prevention.
# Acceptance slice for the #42 recovery PRD: representative interruption
# cases over the merged #71–#76 substrate. Purely test/script/docs-
# additive (NO production code change); ALL Phase-2c production
# (`pending_attach.rs`/`stage_output_trust.rs`/`worker_recovery.rs`/
# `restart_recovery.rs`/`reconciliation.rs`/`reconcile_guard.rs`/
# `dispatch_guard.rs`/`workpad.rs`/`plan_gate.rs`/`stage.rs`/
# `token_classifier.rs`/`dispatch.rs`/`daemon.rs`/`state.rs`) is
# BYTE-FROZEN. Lesson-7 supersession: re-run the intervening #71–#76 +
# Phase-2b suites DIRECTLY and chain ONLY the authoritative Phase-2a
# gate `slice51_e2e` (the established pattern slice73–slice76 documented).
#
# AC1: representative interruption cases (master restart, worker/
#   container interruption, ambiguous GitHub/network, stale stage output,
#   duplicate active job, duplicate active PR) are covered by the
#   merged lifecycle suites we re-run here.
# AC2: cleanly recoverable jobs resume/finish without duplicate
#   execution or duplicate PR creation — proved by
#   `pr_lifecycle::open_pr_durable_pr_number_short_circuits_to_already_open`
#   and `dispatch_guard::pr_number_some_is_reject_active_pr_regardless_of_state`.
# AC3: ambiguous or unsafe jobs enter precise pending_attach/failed
#   states with Workpad guidance — proved by `pending_attach_lifecycle`'s
#   per-recovery-reason tests.
# AC4: stage outputs are trusted/ignored/marked stale per #75 —
#   `stage_output_trust_lifecycle`.
# AC5: recovery respects Phase-2b lease/cooldown + no sensitive leak —
#   `all_cooldown_lifecycle` + `recovery_smoke` no-leak assertion.
# AC6: Plan→Execute→Verify preserved — `recovery_smoke`'s
#   stage-preservation assertion + #71 `assert_forward_stage` core tests.
# AC7: Phase-2a + Phase-2b smokes still pass.
#
# Deterministic offline harness — completes in seconds. Wall-clock guard
# < 12 min. Opt-in: OVERMIND_E2E=1; self-skips.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice77_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice77_e2e] $*"; }
fail() { echo "[slice77_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice77_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
START_EPOCH="$(date +%s)"

# --- AC1/AC6 cross-pipeline integration: the new recovery_smoke test
# proves the full #73→#74→#75→#76 pipeline composes idempotently with
# no leak and preserves the fixed Plan→Execute→Verify stage.
if ! ( cd "$ROOT" && cargo test -p overmind --test recovery_smoke >/dev/null 2>&1 ); then
  fail "recovery_smoke cross-pipeline integration failed (AC1/AC6)"
fi
ok "AC1/AC6 recovery_smoke cross-pipeline integration green"

# --- AC1 (master restart): #73 lifecycle.
if ! ( cd "$ROOT" && \
    cargo test -p overmind restart_recovery >/dev/null 2>&1 && \
    cargo test -p overmind --test restart_recovery_lifecycle >/dev/null 2>&1 ); then
  fail "#73 restart_recovery (master-restart case) regressed (AC1)"
fi
ok "AC1 master-restart case green (#73)"

# --- AC1 (worker/container interruption): #74 lifecycle.
if ! ( cd "$ROOT" && \
    cargo test -p overmind worker_recovery >/dev/null 2>&1 && \
    cargo test -p overmind --test worker_recovery_lifecycle >/dev/null 2>&1 ); then
  fail "#74 worker_recovery (worker/container-interruption case) regressed (AC1)"
fi
ok "AC1 worker/container-interruption case green (#74)"

# --- AC1/AC4 (stale stage output): #75 lifecycle.
if ! ( cd "$ROOT" && \
    cargo test -p overmind stage_output_trust >/dev/null 2>&1 && \
    cargo test -p overmind --test stage_output_trust_lifecycle >/dev/null 2>&1 ); then
  fail "#75 stage_output_trust (stale-stage-output case) regressed (AC1/AC4)"
fi
ok "AC1/AC4 stale-stage-output case green (#75)"

# --- AC1/AC3 (pending attach + ambiguous): #76 lifecycle.
if ! ( cd "$ROOT" && \
    cargo test -p overmind pending_attach >/dev/null 2>&1 && \
    cargo test -p overmind --test pending_attach_lifecycle >/dev/null 2>&1 ); then
  fail "#76 pending_attach (pending-attach + ambiguous-restart cases) regressed (AC1/AC3)"
fi
ok "AC1/AC3 pending-attach + ambiguous-restart cases green (#76)"

# --- AC1/AC2 (duplicate active job + duplicate active PR): the
# dispatch-guard + pr_lifecycle + #72 reconcile_guard surfaces.
if ! ( cd "$ROOT" && \
    cargo test -p overmind dispatch_guard >/dev/null 2>&1 && \
    cargo test -p overmind reconcile_guard >/dev/null 2>&1 && \
    cargo test -p overmind --test dispatch_lifecycle >/dev/null 2>&1 ); then
  fail "duplicate-job / duplicate-PR prevention regressed (AC1/AC2)"
fi
ok "AC1/AC2 duplicate-job + duplicate-PR prevention green (dispatch_guard + reconcile_guard + dispatch_lifecycle)"

# --- AC1 (ambiguous GitHub/network): #72 reconcile_guard bounded gh
# lookup AND #71 substrate.
if ! ( cd "$ROOT" && cargo test -p overmind reconciliation >/dev/null 2>&1 ); then
  fail "#71 reconciliation substrate regressed (AC1 ambiguous-update foundation)"
fi
ok "AC1 ambiguous-GitHub/network case green (#71/#72 substrate)"

# --- AC5 (lease/cooldown + Phase-2b non-regression).
if ! ( cd "$ROOT" && \
    cargo test -p overmind --test handoff_lifecycle >/dev/null 2>&1 && \
    cargo test -p overmind --test all_cooldown_lifecycle >/dev/null 2>&1 ); then
  fail "Phase-2b lease/cooldown (AC5) regressed"
fi
ok "AC5 Phase-2b lease/cooldown green (handoff_lifecycle + all_cooldown_lifecycle)"

# --- D7: the CONTEXT.md Recovery Smoke glossary guard (and the four
# existing #73/#74/#75/#76 guards still pass).
if ! ( cd "$ROOT" && cargo test -p overmind --test docs >/dev/null 2>&1 ); then
  fail "CONTEXT.md term guards failed (D7)"
fi
ok "D7 CONTEXT.md Recovery Smoke term anchored after #76 term"

# --- Freeze: ALL Phase-2c + Phase-2a/2b production MUST be byte-unchanged
# vs origin/main (#77 is purely test/script/docs-additive).
CHANGED="$(git -C "$ROOT" diff --stat origin/main -- \
  crates/master/src/dispatch_guard.rs \
  crates/master/src/plan_gate.rs \
  crates/master/src/reconciliation.rs \
  crates/master/src/reconcile_guard.rs \
  crates/master/src/restart_recovery.rs \
  crates/master/src/worker_recovery.rs \
  crates/master/src/stage_output_trust.rs \
  crates/master/src/pending_attach.rs \
  crates/master/src/workpad.rs \
  crates/master/src/stage.rs \
  crates/master/src/token_classifier.rs \
  crates/master/src/dispatch.rs \
  crates/master/src/daemon.rs \
  crates/master/src/state.rs)"
[[ -z "$CHANGED" ]] || fail "freeze breach (a Phase-2c/2a/2b production file changed): $CHANGED"
ok "freeze ALL Phase-2c production + state/dispatch/workpad byte-unchanged"

# --- AC7: Phase-2a authoritative gate.
if ! ( cd "$ROOT" && OVERMIND_E2E=1 bash scripts/test/slice51_e2e.sh >/dev/null 2>&1 ); then
  fail "slice51_e2e (Phase-2a reviewable-PR + dispatch-guard) regressed (AC7)"
fi
ok "AC7 Phase-2a slice51_e2e still green"

ELAPSED=$(( $(date +%s) - START_EPOCH ))
(( ELAPSED < 720 )) || fail "wall clock ${ELAPSED}s exceeded 12 min sanity guard"
log "elapsed ${ELAPSED}s (< 12 min sanity guard)"
echo "[slice77_e2e] ALL OK"
