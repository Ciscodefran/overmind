#!/usr/bin/env bash
# Issue 73 (Phase 2c / Slice 3) — Master restart recovery smoke.
# Additive: a new restart_recovery module (pure core + async pass) + an
# ADDITIVE state.rs read (list_non_terminal_jobs) + a recover-restart CLI
# verb + a run_dispatch_once before-dispatch call site + one CONTEXT term.
# dispatch_guard/plan_gate/workpad/reconciliation/reconcile_guard are
# byte-frozen; state.rs is ADDITIVE-only (NOT byte-frozen — #73
# legitimately adds the ONE list read #72 lacked, the same supersession
# precedent as slice64->#72 dispatch.rs).
#
# AC1: master startup runs a reconciliation pass over non-terminal jobs
#   before normal dispatch.
# AC2: active jobs with consistent durable evidence -> resumable/pending/
#   done/failed per typed reconciliation outcomes.
# AC3: open-PR evidence -> pr_opened/done with NO new PR.
# AC4: missing/conflicting Workpad/DB/stage -> #72 pending_attach/blocked
#   decision; #73 LEAVES jobs.state UNCHANGED (#71's *->blocked is an
#   illegal non-terminal transition) and surfaces operator attention via
#   the report needs_attention + per-job rationale + #72's
#   already-recorded reconciliation row; the CLI exits 2.
# AC5: account cooldown + lease state respected on resume/requeue.
# AC6: recovered jobs still continue the FIXED Plan -> Execute -> Verify.
# AC7: tests simulate shutdown between stages, after PR creation, and
#   during an ambiguous GitHub update.
#
# Deterministic offline harness — completes in seconds. Wall-clock guard
# < 12 min. Opt-in: OVERMIND_E2E=1; self-skips.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice73_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice73_e2e] $*"; }
fail() { echo "[slice73_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice73_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
START_EPOCH="$(date +%s)"

# --- AC2-AC6: the restart_recovery module unit tests (map_recovery D4/D5
# precedence, apply_one #71 try_transition/assert_forward_stage guards,
# fail-closed loud impossible transition, idempotence, the
# recover_on_restart orchestrator over a real temp StateStore).
if ! ( cd "$ROOT" && cargo test -p overmind restart_recovery >/dev/null 2>&1 ); then
  fail "restart_recovery unit + orchestrator tests failed (AC2-AC6)"
fi
ok "AC2-AC6 restart_recovery pure core + apply guards + orchestrator green"

# --- D2: the ADDITIVE list_non_terminal_jobs state.rs read unit tests.
if ! ( cd "$ROOT" && cargo test -p overmind --lib state::recon_tests::list_non_terminal_jobs >/dev/null 2>&1 ); then
  fail "state::list_non_terminal_jobs additive read tests failed (D2)"
fi
ok "D2 state.rs additive list_non_terminal_jobs read green"

# --- AC1/AC3/AC4/AC6/AC7: the master-shutdown integration scenarios
# (between stages -> resumable & stage preserved; after PR -> pr_opened &
# NO duplicate PR; ambiguous GH -> jobs.state LEFT UNCHANGED for operator
# attach [#71 *->blocked is illegal], needs_attention + rationale +
# #72's recorded reconciliation row carry AC4; fixed
# Plan->Execute->Verify preserved).
if ! ( cd "$ROOT" && cargo test -p overmind --test restart_recovery_lifecycle >/dev/null 2>&1 ); then
  fail "restart_recovery_lifecycle AC7 shutdown scenarios failed (AC1/AC3/AC4/AC6/AC7)"
fi
ok "AC1/AC3/AC4/AC6/AC7 master-shutdown integration scenarios green"

# --- AC1/D6 (CLI): the recover-restart verb exit codes (0 clean / 2
# needs-attention / 1 infra) — and the #72 reconcile-dispatch verb is
# UNCHANGED (regression guard for the shared main.rs).
if ! ( cd "$ROOT" && cargo test -p overmind --test cli recover_restart >/dev/null 2>&1 ); then
  fail "recover-restart CLI exit-code tests failed (AC1/D6)"
fi
if ! ( cd "$ROOT" && cargo test -p overmind --test cli reconcile_dispatch >/dev/null 2>&1 ); then
  fail "#72 reconcile-dispatch CLI regressed (shared main.rs)"
fi
ok "recover-restart 0/2/1 exit convention green; #72 reconcile-dispatch unchanged"

# --- AC4 (explicit): a #72 pending_attach/blocked decision must LEAVE
# the durable jobs.state UNCHANGED (#71's *->blocked is an illegal
# non-terminal transition — #73 never writes it) AND still surface
# operator attention via the report needs_attention (CLI exit 2). The
# integration test asserts the durable row stays "pending"; the CLI
# test asserts the exit-2 operator-attention code. Pin both by name so
# this AC4 invariant is an explicit smoke gate (NOT a jobs.state=blocked
# write).
if ! ( cd "$ROOT" && cargo test -p overmind --test restart_recovery_lifecycle \
    shutdown_during_ambiguous_github_update_is_left_for_attach_with_guidance >/dev/null 2>&1 ); then
  fail "AC4: ambiguous-evidence job must be LEFT UNCHANGED (jobs.state stays pending, NOT blocked)"
fi
if ! ( cd "$ROOT" && cargo test -p overmind --test cli recover_restart_needs_attention_exits_2 >/dev/null 2>&1 ); then
  fail "AC4: a needs-attention pass must still exit 2 (operator-attention code)"
fi
ok "AC4 durable jobs.state UNCHANGED for pending_attach/blocked + pass still exits 2 (operator attention)"

# --- D8: the CONTEXT.md Master Restart Recovery glossary term guard.
if ! ( cd "$ROOT" && cargo test -p overmind --test docs >/dev/null 2>&1 ); then
  fail "CONTEXT.md Master Restart Recovery term guard failed (D8)"
fi
ok "D8 CONTEXT.md Master Restart Recovery term anchored after #72 term"

# --- Freeze: the FIVE named files MUST be byte-unchanged vs origin/main
# (#51 claim-time guard + plan_gate + workpad + #71 reconciliation + #72
# reconcile_guard). #73 only READs/`use`s them.
CHANGED="$(git -C "$ROOT" diff --stat origin/main -- \
  crates/master/src/dispatch_guard.rs \
  crates/master/src/plan_gate.rs \
  crates/master/src/workpad.rs \
  crates/master/src/reconciliation.rs \
  crates/master/src/reconcile_guard.rs)"
[[ -z "$CHANGED" ]] || fail "freeze breach (dispatch_guard/plan_gate/workpad/reconciliation/reconcile_guard changed): $CHANGED"
ok "freeze dispatch_guard.rs/plan_gate.rs/workpad.rs/reconciliation.rs/reconcile_guard.rs byte-unchanged"

# --- state.rs is ADDITIVE-only (NOT byte-frozen): #73 legitimately adds
# the ONE list_non_terminal_jobs read #72 lacked. NO destructive change,
# NO jobs ALTER, NO migration-tuple renumber, NO JobRow struct change
# (mirrors slice71_e2e's additive-only assertion idiom).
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

# --- Phase-2a/2b/#71/#72 non-regression. NOTE: slice73 does NOT
# transitively chain slice72_e2e, because slice72_e2e's blanket
# `git diff origin/main -- crates/master/src/state.rs` byte-freeze (a
# #72 scope boundary) is SUPERSEDED by #73's legitimate ADDITIVE
# `list_non_terminal_jobs` read (the AC1/AC2 deliverable — the issue
# requires inspecting durable jobs and #72 left no list API). This is
# the exact precedent slice72_e2e itself documented: it does not chain
# slice71_e2e — it re-runs the intervening suites DIRECTLY and chains
# ONLY the authoritative Phase-2a behavioral gate slice51_e2e (no
# freeze). We apply that documented pattern at the #73 layer. #73's OWN
# scope boundary is enforced above (the five files byte-unchanged;
# state.rs additive-only).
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

# (c) Phase-2b #62/#63/#64 + #72 dispatch integration, run directly.
if ! ( cd "$ROOT" && \
    cargo test -p overmind --test dispatch_lifecycle >/dev/null 2>&1 && \
    cargo test -p overmind --test handoff_lifecycle >/dev/null 2>&1 && \
    cargo test -p overmind --test all_cooldown_lifecycle >/dev/null 2>&1 ); then
  fail "Phase-2b #62/#63/#64 + #72 dispatch integration regressed (AC7)"
fi
ok "AC7 Phase-2b/#72 integration suites green (direct)"

# (d) Phase-2a authoritative gate: slice51_e2e (pure behavioral, no
# freeze) — the exact gate slice72_e2e chains.
if ! ( cd "$ROOT" && OVERMIND_E2E=1 bash scripts/test/slice51_e2e.sh >/dev/null 2>&1 ); then
  fail "slice51_e2e (Phase-2a reviewable-PR + dispatch-guard) regressed (AC7)"
fi
ok "AC7 Phase-2a slice51_e2e still green (reviewable-PR + dispatch-guard preserved)"

ELAPSED=$(( $(date +%s) - START_EPOCH ))
(( ELAPSED < 720 )) || fail "wall clock ${ELAPSED}s exceeded 12 min sanity guard"
log "elapsed ${ELAPSED}s (< 12 min sanity guard)"
echo "[slice73_e2e] ALL OK"
