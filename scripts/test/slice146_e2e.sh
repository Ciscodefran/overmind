#!/usr/bin/env bash
# slice146_e2e.sh — Dependency-Aware Ready Queue merged smoke (#146).
#
# Proves the merged #142 -> #143 -> #144 -> #145 stack composes: the 8
# acceptance scenarios (FakeGithub + reconcile_dependencies) plus the
# live dispatch no-lease guarantee from the #145 integration tests.
#
# Per lesson 7 (slice-e2e chain supersession) this chains slice91_e2e
# (the latest merge-readiness smoke) for full-pipeline coverage rather
# than re-chaining every prior slice.
#
# Opt-in: set OVERMIND_E2E=1. Self-skips otherwise.

set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice146_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

REPO="$(git rev-parse --show-toplevel)"
cd "$REPO"

ok() { printf 'OK %s\n' "$*"; }
fail() { printf 'FAIL %s\n' "$*" >&2; exit 1; }

echo "[1/3] running dependency_smoke (8 AC scenarios)"
cargo test -p overmind --test dependency_smoke -- --ignored --nocapture \
  || fail "dependency_smoke FAILED"
ok "dependency_smoke green (8 scenarios)"

echo "[2/3] running dispatch_lifecycle dep_reconcile (live no-lease guarantee)"
cargo test -p overmind --test dispatch_lifecycle dep_reconcile \
  || fail "dispatch_lifecycle dep_reconcile FAILED"
ok "dispatch_lifecycle dep_reconcile green"

echo "[3/3] chaining slice91_e2e (lesson-7 supersession)"
OVERMIND_E2E=1 bash "$REPO/scripts/test/slice91_e2e.sh" \
  || fail "slice91_e2e chain FAILED"
ok "slice91_e2e chain green"

echo ""
ok "slice146_e2e: ALL OK"
ok "Dependency-Aware Ready Queue (#142-#145) composes end-to-end"
ok "Stale blocked work is never leased after reconciliation"
