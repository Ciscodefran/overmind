#!/usr/bin/env bash
# Phase 2f (#156) Autonomous Merge Loop acceptance smoke — chains the
# merged Phase 2e Slice 2 acceptance (slice135_e2e) and runs the full
# workspace tests carrying the Phase 2f acceptance walkthrough
# (`phase_2f_acceptance`) plus the per-slice integration tests
# published in #149-#155: reconciler_loop_integration,
# review_stage_lifecycle, merge_gate_lifecycle, master_merge_lifecycle,
# requalification_lifecycle, and post_merge_rollback_lifecycle.
#
# Also runs the #150 trigger-workflow shape test so any YAML drift in
# the GitHub Actions workflow is caught here too.
#
# Gate: OVERMIND_E2E=1 (otherwise a fast no-op so CI without the env
# var stays green).
#
# Ubuntu prerequisites: a working `cargo` toolchain; `bash`; no Docker
# required because every Phase 2f substrate is exercised through its
# fake-seam type in the in-Rust acceptance tests under
# `crates/master/tests/phase_2f_acceptance.rs`.
set -euo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice156_e2e: skipped (set OVERMIND_E2E=1 to run)" >&2
  exit 0
fi

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$REPO_ROOT"

echo "==> slice156_e2e: chaining slice135_e2e (lesson-7 supersession)"
bash scripts/test/slice135_e2e.sh

echo "==> slice156_e2e: trigger-workflow shape test (#150 contract guard)"
bash tests/test_reconcile_trigger_workflow.sh

echo "==> slice156_e2e: cargo test --workspace (carries the Phase 2f acceptance walkthrough + per-slice integration suites)"
cargo test --workspace --no-fail-fast

echo "==> slice156_e2e: PASS"
