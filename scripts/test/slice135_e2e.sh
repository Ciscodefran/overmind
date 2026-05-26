#!/usr/bin/env bash
# Phase 2e / Slice 2.6 (#135) acceptance smoke — chains the merged
# Phase-2e Slice 1 acceptance smoke (slice122_e2e) and runs the full
# workspace tests carrying the six #135 acceptance tests + the
# dependency_preflight, dependency_reconciliation, dependency_validation,
# dependency_source, dependency_label_decision, and dependency_graph
# unit suites that compose Slice 2.
#
# Gate: OVERMIND_E2E=1 (otherwise a fast no-op so default CI without the
# env var stays green).
#
# Ubuntu prerequisites: a working `cargo` toolchain; `bash`; no Docker
# required because every Phase 2e Slice 2 substrate is exercised through
# its fake-seam in the in-Rust acceptance tests under
# `crates/master/src/dependency_smoke.rs`.
set -euo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice135_e2e: skipped (set OVERMIND_E2E=1 to run)" >&2
  exit 0
fi

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$REPO_ROOT"

echo "==> slice135_e2e: chaining slice122_e2e (lesson-7 supersession)"
bash scripts/test/slice122_e2e.sh

echo "==> slice135_e2e: cargo test --workspace (carries the six #135 acceptance tests + the Slice 2 module suites)"
cargo test --workspace --no-fail-fast

echo "==> slice135_e2e: PASS"
