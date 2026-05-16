#!/usr/bin/env bash
# Issue 45 functional smoke: valid OVERMIND_WORKFLOW.md -> `claimed`;
# invalid (missing) -> `blocked`/`invalid_workflow`. Workpad I/O is
# stubbed by a fake `gh` on PATH, so this runs with no GitHub access.
# Opt-in: set OVERMIND_E2E=1. Self-skips otherwise.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice45_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice45_e2e] $*"; }
fail() { echo "[slice45_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice45_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

# Fake `gh`: `repo view` returns a slug/branch; `api` records the
# Workpad to a file and echoes a comment id. Put it first on PATH.
mkdir -p "$WORK/bin"
export OVERMIND_WP_FILE="$WORK/workpad.md"
export OVERMIND_GH_LOG="$WORK/gh_calls.log"
: > "$OVERMIND_GH_LOG"
cat > "$WORK/bin/gh" <<'GH'
#!/usr/bin/env bash
set -euo pipefail
echo "gh $*" >> "$OVERMIND_GH_LOG"
if [[ "${1:-}" == "repo" && "${2:-}" == "view" ]]; then
  if [[ "$*" == *defaultBranchRef* ]]; then echo "main"; else echo "Ciscodefran/overmind"; fi
  exit 0
fi
if [[ "${1:-}" == "api" ]]; then
  # create (POST)/update (PATCH): capture the @file body, echo a fixed id.
  if [[ "$*" == *"--method POST"* || "$*" == *"--method PATCH"* ]]; then
    for a in "$@"; do
      if [[ "$a" == body=@* ]]; then cp "${a#body=@}" "$OVERMIND_WP_FILE"; fi
    done
    echo "1001"; exit 0
  fi
  # find (GET): emit one compact NDJSON line iff a Workpad exists, so
  # the find-or-update path is genuinely exercised (review MI4).
  if [[ -s "$OVERMIND_WP_FILE" ]]; then
    python3 - "$OVERMIND_WP_FILE" <<'PY'
import json, sys
print(json.dumps({"id": 1001, "body": open(sys.argv[1]).read()}))
PY
  fi
  exit 0
fi
exit 0
GH
chmod +x "$WORK/bin/gh"
export PATH="$WORK/bin:$PATH"

# Minimal valid master config (sqlite state DB in the work dir).
CFG="$WORK/config.yaml"
cat > "$CFG" <<YAML
master:
  bind_addr: "127.0.0.1:0"
  rabbitmq_url: "amqp://guest:guest@127.0.0.1:5672/%2f"
  database_url: "sqlite://$WORK/state.db"
  docker_registry: "127.0.0.1:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "127.0.0.1"
workers: []
YAML

log "building overmind"
( cd "$ROOT" && cargo build -p overmind --quiet )
BIN="$ROOT/target/debug/overmind"

# --- Case 1: valid workflow -> claimed ---
REPO_OK="$WORK/repo_ok"
mkdir -p "$REPO_OK"
cp "$ROOT/docs/examples/OVERMIND_WORKFLOW.md" "$REPO_OK/OVERMIND_WORKFLOW.md"
: > "$OVERMIND_WP_FILE"
OUT="$("$BIN" --config "$CFG" claim-issue 45 --repo-path "$REPO_OK" --account a1 --lane 0)"
echo "$OUT" | grep -q "claimed issue 45" || fail "expected claimed, got: $OUT"
grep -Eq '"state":[[:space:]]*"claimed"' "$OVERMIND_WP_FILE" || fail "Workpad not claimed: $(cat "$OVERMIND_WP_FILE")"
head -1 "$OVERMIND_WP_FILE" | grep -qx "## Overmind Workpad" || fail "missing heading"
ok "valid workflow -> claimed + Workpad json state=claimed"

# --- Case 2: missing workflow -> blocked/invalid_workflow ---
REPO_BAD="$WORK/repo_bad"
mkdir -p "$REPO_BAD"   # no OVERMIND_WORKFLOW.md
: > "$OVERMIND_WP_FILE"
OUT="$("$BIN" --config "$CFG" claim-issue 99 --repo-path "$REPO_BAD")"
echo "$OUT" | grep -q "blocked issue 99: invalid_workflow" || fail "expected blocked, got: $OUT"
grep -Eq '"state":[[:space:]]*"blocked"' "$OVERMIND_WP_FILE" || fail "Workpad not blocked"
grep -Eq '"reason":[[:space:]]*"invalid_workflow"' "$OVERMIND_WP_FILE" || fail "missing reason code"
ok "missing workflow -> blocked/invalid_workflow, no claim"

# --- Case 3: re-running the claim updates the ONE Workpad (no dup) ---
: > "$OVERMIND_WP_FILE"
: > "$OVERMIND_GH_LOG"
"$BIN" --config "$CFG" claim-issue 77 --repo-path "$REPO_OK" >/dev/null
"$BIN" --config "$CFG" claim-issue 77 --repo-path "$REPO_OK" >/dev/null
grep -q -- "--method POST" "$OVERMIND_GH_LOG" || fail "first run should create (POST)"
grep -q -- "--method PATCH" "$OVERMIND_GH_LOG" || fail "second run should update (PATCH)"
test "$(grep -c -- '--method POST' "$OVERMIND_GH_LOG")" -eq 1 \
  || fail "more than one POST = duplicate Workpad"
grep -Eq '"state":[[:space:]]*"claimed"' "$OVERMIND_WP_FILE" || fail "not claimed after re-run"
ok "re-run updates the single Workpad (1 POST then PATCH, no duplicate)"

echo "[slice45_e2e] ALL OK"
