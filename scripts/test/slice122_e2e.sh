#!/usr/bin/env bash
# Phase 2e / Slice 1.7 (#122) acceptance smoke — chains the merged
# Phase-2 substrates, the four Phase-2d implementation slices via
# slice104_e2e, and the six Phase-2e Slice-1 implementation slices
# (#116..#121) via the workspace test suite.
#
# Gate: OVERMIND_E2E=1 (otherwise a fast no-op so CI without the env
# var stays green).
#
# Ubuntu prerequisites: a working `cargo` toolchain; `bash`; no Docker
# required because every #116..#121 substrate is exercised through its
# fake-seam in the integration test.
set -euo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice122_e2e: skipped (set OVERMIND_E2E=1 to run)" >&2
  exit 0
fi

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$REPO_ROOT"

echo "==> slice122_e2e: chaining slice104_e2e (lesson-7 supersession)"
bash scripts/test/slice104_e2e.sh

echo "==> slice122_e2e: cargo test --workspace (carries the six #122 AC tests + composite)"
cargo test --workspace --no-fail-fast

echo "==> slice122_e2e: PASS"
