#!/usr/bin/env bash
# Issue 75 (Phase 2c / Slice 5) — stage output trust & stale detection
# smoke. Additive: a new stage_output_trust module (pure core + async
# pass) + a verify-stage-outputs CLI verb + a run_dispatch_once
# after-#74 call site + one CONTEXT term. dispatch_guard/plan_gate/
# workpad/reconciliation/reconcile_guard/restart_recovery/
# worker_recovery/stage/token_classifier/dispatch/daemon AND state.rs
# are BYTE-FROZEN (D6: #75 adds NO state.rs read — attempt identity
# uses the EXISTING get_account_lease_for_job_latest +
# get_reconciliation_state reads; this is STRONGER than #73/#74's
# additive-only and is the lesson-7 supersession at the #75 layer:
# slice75_e2e does NOT chain slice74_e2e — slice74_e2e treats state.rs
# as additive while #75 byte-freezes it, so the freeze sets differ;
# instead the intervening #71-#74 + Phase-2b suites are re-run DIRECTLY
# and ONLY the authoritative Phase-2a gate slice51_e2e is chained,
# exactly the pattern slice73_e2e/slice74_e2e documented).
#
# AC1: the trust classifier returns the closed outcomes trusted/stale/
#   ignored/contradictory/invalid/missing/attach_needed.
# AC2: trust checks validate stage/status/attempt id/lease+account
#   metadata (where 2b enabled)/referenced evidence paths/timestamps/
#   current job-stage consistency.
# AC3: natural-language sentinels are fallback/compat ONLY and cannot
#   override canonical structured output.
# AC4: stale output from a previous attempt cannot advance the job.
# AC5: contradictory output vs Workpad/DB/PR records a reconciliation
#   decision and fails closed.
# AC6: trusted output advances recovery to the next fixed stage / final
#   PR state without rerunning completed work.
# AC7: tests cover missing/malformed/stale/mismatched-attempt/
#   contradictory/trusted for Plan, Execute, Verify.
#
# Deterministic offline harness — completes in seconds. Wall-clock guard
# < 12 min. Opt-in: OVERMIND_E2E=1; self-skips.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice75_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice75_e2e] $*"; }
fail() { echo "[slice75_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice75_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
START_EPOCH="$(date +%s)"

# --- AC1-AC6: the stage_output_trust module unit tests (the pure
# classify_stage_output_trust precedence core incl. AC3 sentinel
# subordination + AC4 stale-no-advance + AC5 contradictory-fail-closed
# + the never-panics/operator-safe full-matrix oracle; the
# verify_stage_outputs orchestrator over a real temp StateStore incl.
# the per-job lesson-8b degrade + the I3 two-rows-same-issue + the
# idempotent-2nd-pass).
if ! ( cd "$ROOT" && cargo test -p overmind --lib stage_output_trust >/dev/null 2>&1 ); then
  fail "stage_output_trust pure core + orchestrator unit tests failed (AC1-AC6)"
fi
ok "AC1-AC6 stage_output_trust classify core + orchestrator green"

# --- AC7: the integration scenarios (missing/malformed/stale/
# mismatched-attempt/contradictory/trusted across Plan,Execute,Verify;
# AC5 records-a-decision; AC6 operator-safe rationale; the no-lease /
# never-moves-stage invariant).
if ! ( cd "$ROOT" && cargo test -p overmind --test stage_output_trust_lifecycle >/dev/null 2>&1 ); then
  fail "stage_output_trust_lifecycle AC7 scenarios failed (AC5/AC6/AC7)"
fi
ok "AC5/AC6/AC7 stage-output-trust integration scenarios green"

# --- AC1/D9 (CLI): the verify-stage-outputs verb exit codes (0 clean /
# 2 needs-attention OR bad config / 1 infra) — and the #74 recover-
# workers + #73 recover-restart + #72 reconcile-dispatch verbs are
# UNCHANGED (shared main.rs match), and the additive #75
# verify_stage_outputs call in run_dispatch_once is an idempotent fast
# no-op on the existing dispatch-once fixtures.
if ! ( cd "$ROOT" && cargo test -p overmind --test cli verify_stage_outputs >/dev/null 2>&1 ); then
  fail "verify-stage-outputs CLI exit-code tests failed (AC1/D9)"
fi
if ! ( cd "$ROOT" && cargo test -p overmind --test cli recover_workers >/dev/null 2>&1 ); then
  fail "#74 recover-workers CLI regressed (shared main.rs)"
fi
if ! ( cd "$ROOT" && cargo test -p overmind --test cli recover_restart >/dev/null 2>&1 ); then
  fail "#73 recover-restart CLI regressed (shared main.rs)"
fi
if ! ( cd "$ROOT" && cargo test -p overmind --test cli reconcile_dispatch >/dev/null 2>&1 ); then
  fail "#72 reconcile-dispatch CLI regressed (shared main.rs)"
fi
if ! ( cd "$ROOT" && cargo test -p overmind --test cli dispatch_once >/dev/null 2>&1 ); then
  fail "dispatch-once CLI regressed (the additive #75 verify_stage_outputs wiring must be a no-op here)"
fi
ok "verify-stage-outputs 0/2/1 green; #72/#73/#74 verbs + dispatch-once unchanged (additive no-op)"

# --- D10: the CONTEXT.md Stage Output Trust glossary term guard.
if ! ( cd "$ROOT" && cargo test -p overmind --test docs >/dev/null 2>&1 ); then
  fail "CONTEXT.md Stage Output Trust term guard failed (D10)"
fi
ok "D10 CONTEXT.md Stage Output Trust term anchored after #74 term"

# --- Freeze: the named files MUST be byte-unchanged vs origin/main.
# state.rs is BYTE-FROZEN for #75 (D6: NO new read — attempt identity
# uses the EXISTING get_account_lease_for_job_latest +
# get_reconciliation_state).
CHANGED="$(git -C "$ROOT" diff --stat origin/main -- \
  crates/master/src/dispatch_guard.rs \
  crates/master/src/plan_gate.rs \
  crates/master/src/workpad.rs \
  crates/master/src/reconciliation.rs \
  crates/master/src/reconcile_guard.rs \
  crates/master/src/restart_recovery.rs \
  crates/master/src/worker_recovery.rs \
  crates/master/src/stage.rs \
  crates/master/src/token_classifier.rs \
  crates/master/src/dispatch.rs \
  crates/master/src/daemon.rs \
  crates/master/src/state.rs)"
[[ -z "$CHANGED" ]] || fail "freeze breach (a byte-frozen file changed): $CHANGED"
ok "freeze dispatch_guard/plan_gate/workpad/reconciliation/reconcile_guard/restart_recovery/worker_recovery/stage/token_classifier/dispatch/daemon/state byte-unchanged (D6 state.rs byte-frozen)"

# --- Phase-2a/2b/#71/#72/#73/#74 non-regression. slice75 does NOT
# transitively chain slice74_e2e (slice74_e2e asserts state.rs
# ADDITIVE-only for its own active_lease_for_job read; #75 byte-FREEZES
# state.rs — the freeze sets differ, so chaining would contradict). Per
# the documented slice73/slice74 supersession pattern we re-run the
# intervening suites DIRECTLY and chain ONLY the authoritative Phase-2a
# behavioral gate slice51_e2e.
#
# (a) #71 reconciliation substrate.
if ! ( cd "$ROOT" && cargo test -p overmind reconciliation >/dev/null 2>&1 ); then
  fail "#71 reconciliation substrate regressed (AC7)"
fi
ok "AC7 #71 reconciliation substrate green"

# (b) #72 reconcile_guard substrate.
if ! ( cd "$ROOT" && cargo test -p overmind reconcile_guard >/dev/null 2>&1 ); then
  fail "#72 reconcile_guard substrate regressed (AC7)"
fi
ok "AC7 #72 reconcile_guard substrate green"

# (c) #73 restart_recovery substrate + integration.
if ! ( cd "$ROOT" && \
    cargo test -p overmind restart_recovery >/dev/null 2>&1 && \
    cargo test -p overmind --test restart_recovery_lifecycle >/dev/null 2>&1 ); then
  fail "#73 restart_recovery substrate/integration regressed (AC7)"
fi
ok "AC7 #73 restart_recovery core + orchestrator + integration green"

# (d) #74 worker_recovery substrate + integration.
if ! ( cd "$ROOT" && \
    cargo test -p overmind worker_recovery >/dev/null 2>&1 && \
    cargo test -p overmind --test worker_recovery_lifecycle >/dev/null 2>&1 ); then
  fail "#74 worker_recovery substrate/integration regressed (AC7)"
fi
ok "AC7 #74 worker_recovery core + orchestrator + integration green"

# (e) Phase-2b #62/#63/#64 + #72 dispatch integration.
if ! ( cd "$ROOT" && \
    cargo test -p overmind --test dispatch_lifecycle >/dev/null 2>&1 && \
    cargo test -p overmind --test handoff_lifecycle >/dev/null 2>&1 && \
    cargo test -p overmind --test all_cooldown_lifecycle >/dev/null 2>&1 ); then
  fail "Phase-2b #62/#63/#64 + #72 dispatch integration regressed (AC7)"
fi
ok "AC7 Phase-2b/#72 integration suites green (direct)"

# (f) Phase-2a authoritative gate: slice51_e2e (pure behavioral, no
# freeze) — the exact gate slice73_e2e/slice74_e2e chain.
if ! ( cd "$ROOT" && OVERMIND_E2E=1 bash scripts/test/slice51_e2e.sh >/dev/null 2>&1 ); then
  fail "slice51_e2e (Phase-2a reviewable-PR + dispatch-guard) regressed (AC7)"
fi
ok "AC7 Phase-2a slice51_e2e still green (reviewable-PR + dispatch-guard preserved)"

ELAPSED=$(( $(date +%s) - START_EPOCH ))
(( ELAPSED < 720 )) || fail "wall clock ${ELAPSED}s exceeded 12 min sanity guard"
log "elapsed ${ELAPSED}s (< 12 min sanity guard)"
echo "[slice75_e2e] ALL OK"
