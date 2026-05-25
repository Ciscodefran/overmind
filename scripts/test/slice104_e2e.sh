#!/usr/bin/env bash
# Phase 2d / Slice 5.6 (#104) acceptance smoke — chains the merged
# Phase-2 substrates and the four Phase-2d implementation slices.
#
# Gate: OVERMIND_E2E=1 (otherwise a fast no-op so CI without the env
# var stays green).
#
# Ubuntu prerequisites: a working `cargo` toolchain; `bash`; no Docker
# required because every #99-#102 substrate is exercised through its
# fake-seam in the integration test.
set -euo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice104_e2e: skipped (set OVERMIND_E2E=1 to run)" >&2
  exit 0
fi

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$REPO_ROOT"

echo "==> slice104_e2e: chaining slice51_e2e (lesson-7 supersession)"
bash scripts/test/slice51_e2e.sh

echo "==> slice104_e2e: chaining slice91_e2e (#91 follow-up + merge readiness)"
bash scripts/test/slice91_e2e.sh

echo "==> slice104_e2e: cargo test --workspace (carries the six #104 AC tests)"
cargo test --workspace --no-fail-fast

echo "==> slice104_e2e: PASS"
