#!/usr/bin/env bash
# Phase 2f (#150) — static shape test for the reconcile-trigger workflow.
# Asserts the four declared triggers, the self-hosted runner label set,
# the secret-bearing request shape, and the env-var indirection for the
# secret. Fails closed: missing assertions exit non-zero.
set -euo pipefail

WORKFLOW="${WORKFLOW:-.github/workflows/reconcile-trigger.yml}"

if [ ! -f "$WORKFLOW" ]; then
  echo "FAIL: $WORKFLOW does not exist"
  exit 1
fi

require_yaml() {
  python3 - "$WORKFLOW" "$1" <<'PY'
import sys
try:
    import yaml
except ImportError:
    print("FAIL: Python 'yaml' package (PyYAML) is not installed; install with 'pip install pyyaml' (or 'apt install python3-yaml')")
    sys.exit(1)
path, expr = sys.argv[1], sys.argv[2]
with open(path) as f:
    doc = yaml.safe_load(f)
ok = eval(expr, {"doc": doc})
if not ok:
    print(f"FAIL: assertion failed: {expr}")
    sys.exit(1)
PY
}

# AC1: four trigger events declared.
require_yaml "'labeled' in doc[True]['issues']['types']"
require_yaml "'completed' in doc[True]['check_suite']['types']"
require_yaml "'submitted' in doc[True]['pull_request_review']['types']"
require_yaml "'main' in doc[True]['push']['branches']"

# AC1: self-hosted runner labels include the overmind tag.
require_yaml "set(['self-hosted','linux','x64','overmind']).issubset(set(doc['jobs']['reconcile']['runs-on']))"

# AC2: secret carried in env (not inlined on command line), referenced
# from the masked secrets context. Use the YAML parser so optional
# quoting around the GitHub Actions expression doesn't break the test
# (PyYAML normalises e.g. `"${{ secrets.X }}"` to the same string).
# Single quotes preserve the literal GitHub Actions `${{ ... }}` expression.
# shellcheck disable=SC2016
require_yaml 'any(step.get("env", {}).get("OVERMIND_TRIGGER_SECRET") == "${{ secrets.OVERMIND_TRIGGER_SECRET }}" for step in doc["jobs"]["reconcile"]["steps"])'

# AC3: curl call hits the /reconcile path and sends the required header
# from the env var. The endpoint failure must propagate (curl --fail*).
grep -q '/reconcile' "$WORKFLOW" \
  || { echo "FAIL: workflow must POST to /reconcile"; exit 1; }
grep -q 'X-Overmind-Trigger-Secret: ' "$WORKFLOW" \
  || { echo "FAIL: workflow must send X-Overmind-Trigger-Secret"; exit 1; }
grep -Eq 'curl[^|]*--fail(-with-body)?' "$WORKFLOW" \
  || { echo "FAIL: curl must use --fail / --fail-with-body so non-2xx fails the workflow"; exit 1; }

# AC2: secret must not be inlined into the curl command line (only
# referenced as the env-var expansion). Catches the regression of someone
# changing the header to a literal substitution.
if grep -Eq 'X-Overmind-Trigger-Secret:[[:space:]]*\$\{\{[[:space:]]*secrets\.' "$WORKFLOW"; then
  echo "FAIL: do not inline secrets context into curl header; pass via env var"
  exit 1
fi

echo "OK: reconcile-trigger workflow shape test passed"
