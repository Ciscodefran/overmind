#!/usr/bin/env bash
# Issue 64 (Phase 2b/Slice 6) — FINAL Phase-2b smoke: all-accounts-
# cooling-down pending state, sanitized Workpad evidence, minimal manual
# account ops, account-aware parallelism + cooldown resilience, with the
# Phase-2a reviewable-PR contract byte-frozen. Deterministic + offline.
#
# AC1: all-cooldown -> WorkpadState::Pending w/ stage, stage attempt,
#   sanitized alias/group summaries, earliest cooldown_until,
#   next_retry_at, operator options (all_cooldown_lifecycle integration).
# AC2: dispatch excludes the cooled job (zero leases); after clearing a
#   cooldown the FROZEN Tier-A promotion resumes the OLDER pending job
#   before the NEWER ready issue (all_cooldown_lifecycle integration).
# AC3: a HARD non-cooldown exclusion (disabled account) -> DISTINCT
#   blocked outcome, NOT all-cooldown (all_cooldown_lifecycle).
# AC4: manual account ops update DB state + append AccountUpdated audit
#   (closed actor kind, NULL actor id, ts, old/new state, sanitized
#   reason) — all_cooldown_lifecycle + the cli.rs verb tests.
# AC5: account-aware parallelism + token-exhaustion reroute + safe
#   handoff + all-cooldown pending proven by the #62 dispatch_lifecycle
#   + #63 handoff_lifecycle + #64 all_cooldown_lifecycle integration
#   suites run together here as the behavioural proof.
# AC6: no raw account_id / credential_ref / provider blob / billing /
#   email in the Workpad body (all_cooldown_lifecycle AC6 asserts).
# AC7: Phase-2a reviewable-PR path byte-frozen + #59/#60/#61/#62/#63
#   leaves frozen; state.rs additive-only; schema_version == 7.
#
# Deterministic offline harness — completes in seconds. Wall-clock guard
# < 12 min. Opt-in: OVERMIND_E2E=1; self-skips.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice64_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice64_e2e] $*"; }
fail() { echo "[slice64_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice64_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
START_EPOCH="$(date +%s)"

# --- AC1-AC6: the all_cooldown_lifecycle integration test is the
# offline, deterministic, fake-free behavioural proof (real temp
# StateStore + tmp MasterConfig + test-local Workpad fake).
if ! ( cd "$ROOT" && cargo test -p overmind --test all_cooldown_lifecycle >/dev/null 2>&1 ); then
  fail "all_cooldown_lifecycle integration test failed (AC1-AC4/AC6 behavioural gate)"
fi
ok "AC1-AC6 all_cooldown_lifecycle integration green (pending/exclude/blocked/manual-ops/no-leak)"

# --- AC4: the manual account CLI verbs (real overmind binary).
# (cargo test accepts one TESTNAME filter; run the three verbs sequentially)
if ! ( cd "$ROOT" && \
    cargo test -p overmind --test cli account_disable_then_enable_exit_0_with_lines >/dev/null 2>&1 && \
    cargo test -p overmind --test cli account_disable_idempotent_unchanged_exits_0 >/dev/null 2>&1 && \
    cargo test -p overmind --test cli account_reset_health_exits_0 >/dev/null 2>&1 ); then
  fail "manual account CLI verb tests failed (AC4)"
fi
ok "AC4 manual account CLI verbs green (account-disable/enable/reset-health)"

# --- AC5: account-aware parallelism + cooldown reroute + safe handoff +
# all-cooldown pending — the #62/#63/#64 integration suites together.
if ! ( cd "$ROOT" && cargo test -p overmind --test dispatch_lifecycle --test handoff_lifecycle --test all_cooldown_lifecycle >/dev/null 2>&1 ); then
  fail "combined dispatch+handoff+all-cooldown integration failed (AC5)"
fi
ok "AC5 account-aware parallelism + reroute/handoff + all-cooldown resilience green"

# --- AC7 + freeze: Phase-2a reviewable-PR + #59/#60/#61/#62/#63 leaves
# byte-frozen vs origin/main.
CHANGED="$(git -C "$ROOT" diff --stat origin/main -- \
  crates/master/src/stage.rs crates/master/src/pr_lifecycle.rs \
  crates/master/src/dispatch_guard.rs crates/master/src/workpad.rs \
  crates/master/src/claim.rs crates/master/src/lane.rs)"
[[ -z "$CHANGED" ]] || fail "Phase-2a modules changed (AC7 + freeze): $CHANGED"
ok "AC7 Phase-2a (incl. pr_lifecycle.rs) byte-unchanged"

FROZEN="$(git -C "$ROOT" diff origin/main -- \
  crates/master/src/accounts.rs crates/master/src/token_classifier.rs \
  crates/master/src/account_selector.rs crates/master/src/dispatch.rs \
  crates/master/src/execute_handoff.rs crates/master/src/workflow.rs)"
[[ -z "$FROZEN" ]] || fail "#59/#60/#61/#62/#63 frozen leaves changed: $FROZEN"
ok "freeze accounts/token_classifier/account_selector/dispatch/execute_handoff/workflow byte-unchanged"

# state.rs must be ADDITIVE-only — no DROP/DELETE and the schema stays
# at v7 (NO v8 migration; #64 reuses accounts.enabled — see plan D1).
STDIFF="$(git -C "$ROOT" diff origin/main -- crates/master/src/state.rs)"
if echo "$STDIFF" | grep -qE 'DROP TABLE|DROP COLUMN|DELETE FROM'; then
  fail "state.rs has a DESTRUCTIVE change (must be additive only)"
fi
if echo "$STDIFF" | grep -qE 'MIGRATIONS.*\(\s*8\s*,|\(\s*8\s*,\s*$'; then
  fail "state.rs added a v8 migration (plan D1: NO v8 — reuse accounts.enabled)"
fi
ok "freeze state.rs additive-only (no destructive change, no v8 migration)"

# schema_version == 7 from a fresh migrated DB (the #63 v7 probe is
# unchanged by #64; this single cargo-test probe IS the schema proof).
if ! ( cd "$ROOT" && cargo test -p overmind --lib state::v3_tests::migration_v7_creates_handoff_schema_additively >/dev/null 2>&1 ); then
  fail "migration v7 schema test failed (schema_version must be 7)"
fi
ok "schema_version == 7 (migration_v7_creates_handoff_schema_additively green)"

# Phase-2a non-regression: slice51_e2e is the authoritative Phase-2a
# dispatch-guard + reviewable-PR smoke (slice45_e2e pre-dates the
# dispatch_guard added in Issue #51 and its case-3 re-claim check is
# superseded by slice51 AC3; slice51 is the canonical gate).
if ! ( cd "$ROOT" && OVERMIND_E2E=1 bash scripts/test/slice51_e2e.sh >/dev/null 2>&1 ); then
  fail "slice51_e2e (Phase-2a reviewable-PR + dispatch-guard) regressed (AC7)"
fi
ok "AC7 Phase-2a slice51_e2e still green (reviewable-PR + dispatch-guard contract preserved)"

ELAPSED=$(( $(date +%s) - START_EPOCH ))
(( ELAPSED < 720 )) || fail "wall clock ${ELAPSED}s exceeded 12 min sanity guard"
log "elapsed ${ELAPSED}s (< 12 min sanity guard)"
echo "[slice64_e2e] ALL OK"
