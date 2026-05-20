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
