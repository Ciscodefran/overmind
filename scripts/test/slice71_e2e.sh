#!/usr/bin/env bash
# Issue 71 (Phase 2c / Slice 1) — Reconciliation state model smoke.
# Purely-additive substrate: two new tables (migration v8), four closed
# enums + validated transition helpers + persistence. NO reconciliation
# execution, dispatch wiring, or recovery (those are #72-#77). Phase
# 2a/2b runtime is byte-frozen.
#
# AC1: migration v8 adds reconciliation_state + reconciliation_decisions
#   (the durable claim/lane state, decision, recovery action, and the
#   reconciled_at last-reconciled timestamp).
# AC2: JobClaimState distinguishes active/pending/blocked/pr_opened/done/
#   failed/stale/ambiguous/recovery_needed without replacing WorkpadState.
# AC3: LaneState covers running/pending/crashed/stuck/done/failed/
#   retryable/attach_needed.
# AC4: transition helpers reject impossible transitions and preserve the
#   fixed Plan -> Execute -> Verify runtime (stage_rank/assert_forward_stage).
# AC5: reconciliation_state references stage attempt, lease, cooldown,
#   Workpad comment id, branch, PR, worktree, container/session ids.
# AC6: unit tests cover serialization, migration compatibility, and
#   invalid-transition rejection.
# AC7: existing Phase-2a/2b rows remain readable (v7->v8 upgrade test +
#   the Phase-2a/2b non-regression chain).
#
# Deterministic offline harness — completes in seconds. Wall-clock guard
# < 12 min. Opt-in: OVERMIND_E2E=1; self-skips.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice71_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice71_e2e] $*"; }
fail() { echo "[slice71_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice71_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
START_EPOCH="$(date +%s)"

# --- AC2-AC6: the reconciliation module unit tests (enums, classify_job,
# transition matrix, stage_rank/assert_forward_stage) + the state.rs
# persistence round-trips (upsert/get/record/list, unparseable-loud-err,
# AC7 coexistence). The `reconciliation` filter matches the module tests
# AND the state.rs recon_tests + the v8 migration tests by name.
if ! ( cd "$ROOT" && cargo test -p overmind reconciliation >/dev/null 2>&1 ); then
  fail "reconciliation unit/integration tests failed (AC2-AC6)"
fi
ok "AC2-AC6 reconciliation enums + transitions + persistence green"

# --- AC1 + AC7 (schema): a fresh migrated DB reaches schema_version == 8
# with reconciliation_state + reconciliation_decisions present & empty,
# and a hand-built v7 DB with Phase-2/2a/2b rows upgrades preserving them.
if ! ( cd "$ROOT" && \
    cargo test -p overmind --lib state::v3_tests::migration_v8_creates_reconciliation_schema_additively >/dev/null 2>&1 && \
    cargo test -p overmind --lib state::v3_tests::v7_db_with_phase2_rows_upgrades_to_v8_preserving_all_rows >/dev/null 2>&1 ); then
  fail "migration v8 schema/compat test failed (schema_version must be 8; v7 rows must survive)"
fi
ok "AC1/AC7 schema_version == 8; reconciliation tables present/empty; v7 rows survive"

# --- AC7 + freeze: the three named files MUST be byte-unchanged vs
# origin/main (the slice scope boundary: no dispatch/claim/lane runtime).
CHANGED="$(git -C "$ROOT" diff --stat origin/main -- \
  crates/master/src/dispatch_guard.rs \
  crates/master/src/plan_gate.rs \
  crates/master/src/workpad.rs)"
[[ -z "$CHANGED" ]] || fail "freeze breach (dispatch_guard/plan_gate/workpad changed): $CHANGED"
ok "AC7 freeze dispatch_guard.rs/plan_gate.rs/workpad.rs byte-unchanged"

# state.rs must be ADDITIVE-only: no destructive change; v8 IS added
# (this slice's whole point) but no prior migration tuple is renumbered
# and no jobs ALTER is introduced.
STDIFF="$(git -C "$ROOT" diff origin/main -- crates/master/src/state.rs)"
if echo "$STDIFF" | grep -qE 'DROP TABLE|DROP COLUMN|DELETE FROM|ALTER TABLE jobs'; then
  fail "state.rs has a DESTRUCTIVE or jobs-ALTER change (must be additive only)"
fi
ok "freeze state.rs additive-only (no destructive change, no jobs ALTER)"

# --- AC7 Phase-2a/2b non-regression: chain the prior FINAL Phase-2b
# smoke exactly as slice64_e2e chained slice51_e2e (re-use, no new
# mechanism). slice64_e2e itself runs the #62/#63/#64 integration
# suites + slice51_e2e (the Phase-2a reviewable-PR + dispatch-guard
# authoritative gate).
if ! ( cd "$ROOT" && OVERMIND_E2E=1 bash scripts/test/slice64_e2e.sh >/dev/null 2>&1 ); then
  fail "slice64_e2e (Phase-2a/2b final smoke) regressed (AC7)"
fi
ok "AC7 Phase-2a/2b slice64_e2e still green (full prior-slice non-regression)"

ELAPSED=$(( $(date +%s) - START_EPOCH ))
(( ELAPSED < 720 )) || fail "wall clock ${ELAPSED}s exceeded 12 min sanity guard"
log "elapsed ${ELAPSED}s (< 12 min sanity guard)"
echo "[slice71_e2e] ALL OK"
