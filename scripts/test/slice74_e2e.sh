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
