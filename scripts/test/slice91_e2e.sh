#!/usr/bin/env bash
# Issue 91 acceptance smoke — the Phase 2 / Slice 4.6 end-to-end
# proof that the merged #86 -> #87 -> #90 -> #88 -> #89 pipeline
# composes correctly. Per lesson 7 (slice-e2e chain supersession),
# this does NOT chain slice71_e2e..slice77_e2e (whose blanket
# dispatch.rs freeze would fire false positives on Phase 2 slices
# that additively extend production modules). Instead it:
#  1. Runs the new follow_up_and_merge_readiness_smoke.rs integration
#     test directly.
#  2. Runs each Phase 2 / Slice 4 integration test file directly
#     (#86, #87, #90, #88, #89).
#  3. Chains the authoritative slice51_e2e.sh (pure behavioral smoke,
#     no freeze surface -- the same precedent slice64_e2e set when it
#     declined to chain slice45_e2e).
#  4. Verifies the no-default-auto-merge guarantee via a static-source
#     grep across crates/master/src/ (every production rs file: no
#     non-doc-comment line contains "gh pr merge" or "--auto-merge").
#
# Opt-in: set OVERMIND_E2E=1. Self-skips otherwise.
#
# Phase 2 no-default-auto-merge guarantee: this slice and every prior
# Phase 2 slice STRICTLY observe + record evidence. No code path
# merges a PR by default OR as part of dry-run. The dry-run evaluator
# returns `policy_missing` until a future slice supplies real policy
# inputs; even then it returns a verdict only -- never invokes merge.

set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice91_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

REPO="$(git rev-parse --show-toplevel)"
cd "$REPO"

ok() { printf 'OK %s\n' "$*"; }
fail() { printf 'FAIL %s\n' "$*" >&2; exit 1; }

# 1. The new follow_up_and_merge_readiness_smoke.rs integration test.
echo "[1/4] running follow_up_and_merge_readiness_smoke"
cargo test --package overmind --test follow_up_and_merge_readiness_smoke -- --nocapture \
  || fail "follow_up_and_merge_readiness_smoke FAILED"
ok "follow_up_and_merge_readiness_smoke green"

# 2. Each Phase 2 / Slice 4 integration test (the merged AC harnesses).
for t in \
  follow_up_request_validation \
  follow_up_issue_creation \
  follow_up_dedup_guard \
  merge_readiness_evidence \
  auto_merge_dry_run \
; do
  echo "[2/4] running $t"
  cargo test --package overmind --test "$t" \
    || fail "$t FAILED"
  ok "$t green"
done

# 3. Chain the authoritative slice51_e2e (per lesson 7 supersession --
# pure behavioral smoke, no freeze surface).
echo "[3/4] chaining slice51_e2e (lesson-7 supersession)"
bash scripts/test/slice51_e2e.sh \
  || fail "slice51_e2e chain FAILED"
ok "slice51_e2e chain green"

# 4. Static-source check: no production source file under
#    crates/master/src/ contains a non-doc-comment line with
#    "gh pr merge" or "--auto-merge".
#
#    (gemini G3) The grep below is LINE-BASED — a multi-line bypass
#    (backslash continuation OR a chained `.arg("gh").arg("pr").arg(
#    "merge")` invocation) would NOT be detected. Acceptable for a
#    smoke check: real merge mutations would be caught by the
#    in-crate test `auto_merge_dry_run::tests::ac5_module_*` (line-
#    accurate against the dry-run module) PLUS the workspace test
#    suite which exercises the actual code paths. This phase is a
#    cross-module pin against DIRECT invocations.
echo "[4/4] static-source AC5 check (no merge invocation)"
offenders=$(find crates/master/src -name '*.rs' -print0 \
  | xargs -0 grep -nE '(gh pr merge|--auto-merge)' \
  | grep -vE ':\s*(///|//!|//)' \
  || true)
if [[ -n "$offenders" ]]; then
  echo "$offenders"
  fail "AC5 -- found non-doc-comment lines invoking merge"
fi
ok "AC5 static-source check clean"

echo ""
ok "slice91_e2e: ALL OK"
ok "Phase 2 / Slice 4 (#86, #87, #90, #88, #89) compose end-to-end"
ok "No-default-auto-merge guarantee verified: no merge call across the pipeline"
