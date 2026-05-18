#!/usr/bin/env bash
# Issue 63 (Phase 2b/Slice 5) smoke: Execute handoff evidence + account
# reroute, offline + deterministic.
#
# AC1: master writes .overmind/handoff/execute-<sa>.json with stage,
#   stage attempt, alias/group, plan/spec, commits, changed files,
#   last/next step, handoff_safety (asserted via the handoff_lifecycle
#   integration test's manifest assertions).
# AC2: manifest indexes evidence; NO raw account_id / provider blob
#   (asserted: the manifest body contains neither).
# AC3: token exhaustion + safe handoff reroutes to a DIFFERENT eligible
#   account on a NEW lease (asserted: a 2nd lease on acct-b).
# AC4: ambiguous/unsafe -> Workpad pending partial_execute_needs_handoff
#   (sanitized).
# AC5: retry chain linked (stage_attempts.retry_of_stage_attempt_id).
# AC6: retry cap -> pending retry_limit_needs_operator_review.
# AC7: Phase-2a reviewable-PR path (pr_lifecycle.rs) BYTE-FROZEN.
# D-freeze: Phase-2a + #59/#60/#61/#62 leaves byte-frozen vs origin/main;
#   state.rs has EXACTLY the v7 additive migration; schema_version == 7.
#
# Deterministic offline harness — completes in seconds. Wall-clock guard
# < 12 min. Opt-in: OVERMIND_E2E=1; self-skips.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice63_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice63_e2e] $*"; }
fail() { echo "[slice63_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice63_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
START_EPOCH="$(date +%s)"

# --- AC1-AC6: the handoff_lifecycle integration test is the offline,
# deterministic, fake-free proof (real temp StateStore + tmp git
# worktree). Run it explicitly here as the slice's behavioural gate.
if ! ( cd "$ROOT" && cargo test -p overmind --test handoff_lifecycle >/dev/null 2>&1 ); then
  fail "handoff_lifecycle integration test failed (AC1-AC6 behavioural gate)"
fi
ok "AC1-AC6 handoff_lifecycle integration green (manifest/reroute/pending/cap)"

# --- AC7 + D-freeze: Phase-2a + #59/#60/#61/#62 leaves byte-frozen ---
CHANGED="$(git -C "$ROOT" diff --stat origin/main -- \
  crates/master/src/stage.rs crates/master/src/pr_lifecycle.rs \
  crates/master/src/dispatch_guard.rs crates/master/src/workpad.rs \
  crates/master/src/claim.rs crates/master/src/lane.rs)"
[[ -z "$CHANGED" ]] || fail "Phase-2a modules changed (AC7 + freeze): $CHANGED"
ok "AC7 Phase-2a (incl. pr_lifecycle.rs) byte-unchanged"

FROZEN="$(git -C "$ROOT" diff origin/main -- \
  crates/master/src/accounts.rs crates/master/src/token_classifier.rs \
  crates/master/src/account_selector.rs crates/master/src/dispatch.rs \
  crates/master/src/workflow.rs)"
[[ -z "$FROZEN" ]] || fail "#59/#60/#61/#62 frozen leaves changed: $FROZEN"
ok "D-freeze accounts/token_classifier/account_selector/dispatch/workflow byte-unchanged"

# state.rs must have EXACTLY the v7 additive migration (no destructive
# change). The grep proves a v7 entry + the two ALTERs + handoff_events.
STDIFF="$(git -C "$ROOT" diff origin/main -- crates/master/src/state.rs)"
echo "$STDIFF" | grep -qE 'ALTER TABLE stage_attempts ADD COLUMN retry_of_stage_attempt_id' \
  || fail "state.rs missing the v7 stage_attempts.retry_of_stage_attempt_id ALTER"
echo "$STDIFF" | grep -qE 'CREATE TABLE handoff_events' \
  || fail "state.rs missing the v7 handoff_events table"
if echo "$STDIFF" | grep -qE 'DROP TABLE|DROP COLUMN|DELETE FROM'; then
  fail "state.rs has a DESTRUCTIVE change (must be additive only)"
fi
ok "D-freeze state.rs v7 additive-only (no destructive change)"

# schema_version == 7 from a fresh migrated DB. The migration probe
# `cargo test` opens a StateStore + runs run_migrations + asserts
# MAX(version)==7 + the additive table/columns (MINOR-3: NO python
# heredoc placeholder — that throwaway block had no assertion and would
# trip the shellcheck CI gate; this single cargo-test probe IS the
# behavioural proof of schema 7).
if ! ( cd "$ROOT" && cargo test -p overmind --lib state::v3_tests::migration_v7_creates_handoff_schema_additively >/dev/null 2>&1 ); then
  fail "migration v7 schema test failed (schema_version must be 7)"
fi
ok "schema_version == 7 (migration_v7_creates_handoff_schema_additively green)"

ELAPSED=$(( $(date +%s) - START_EPOCH ))
(( ELAPSED < 720 )) || fail "wall clock ${ELAPSED}s exceeded 12 min sanity guard"
log "elapsed ${ELAPSED}s (< 12 min sanity guard)"
echo "[slice63_e2e] ALL OK"
