#!/usr/bin/env bash
# Issue 46 functional smoke: the Plan gate end to end with a real
# LocalStageRunner shell stage. A plannable issue (stage emits a
# success plan.json) -> Workpad `planning` + proceed; an ambiguous
# issue (emits pending/ambiguous_requirements) -> Workpad `pending` +
# that reason; an oversized/policy issue (emits
# blocked/repo_policy_denied) -> Workpad `blocked` + that reason.
# Workpad I/O is stubbed by a fake `gh` on PATH (no GitHub access).
# Opt-in: set OVERMIND_E2E=1. Self-skips otherwise.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice46_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice46_e2e] $*"; }
fail() { echo "[slice46_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice46_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

# Fake `gh`: `repo view` returns a slug/branch; `api` records the
# Workpad to a file and serves it back on find (so the single-Workpad
# find-or-update path is genuinely exercised). First on PATH.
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
  if [[ "$*" == *"--method POST"* || "$*" == *"--method PATCH"* ]]; then
    for a in "$@"; do
      if [[ "$a" == body=@* ]]; then cp "${a#body=@}" "$OVERMIND_WP_FILE"; fi
    done
    echo "1001"; exit 0
  fi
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

# A repo whose `plan` shell stage writes a plan.json chosen by the
# OVERMIND_PLAN_STATUS env var (success | pending | blocked). The
# command is provider-agnostic shell — proving the runner/gate never
# branch on a provider.
make_repo() {
  local repo="$1"
  mkdir -p "$repo"
  cat > "$repo/OVERMIND_WORKFLOW.md" <<'WF'
---
version: 1
stages:
  - id: plan
    runner: shell
    command: "bash .overmind-plan.sh"
  - id: execute
    runner: claude
    prompt_template: "do {{ issue_number }}"
  - id: verify
    runner: shell
    command: "cargo test --workspace"
---
# e2e workflow
WF
  cat > "$repo/.overmind-plan.sh" <<'PLAN'
#!/usr/bin/env bash
set -euo pipefail
mkdir -p .overmind/stages
case "${OVERMIND_PLAN_STATUS:-success}" in
  success)
    cat > .overmind/stages/plan.json <<'J'
{"stage":"plan","status":"success","summary":"plan ready","evidence":["mapped acceptance criteria"],"next_action":"proceed to execute","follow_up_requests":[],"workpad_update":{},"error":null}
J
    ;;
  pending)
    cat > .overmind/stages/plan.json <<'J'
{"stage":"plan","status":"pending","summary":"requirements ambiguous","evidence":[],"next_action":"ask product","follow_up_requests":[],"workpad_update":{},"error":{"code":"ambiguous_requirements","message":"missing acceptance criteria"}}
J
    ;;
  blocked)
    cat > .overmind/stages/plan.json <<'J'
{"stage":"plan","status":"blocked","summary":"exceeds repo policy","evidence":[],"next_action":"split the issue","follow_up_requests":[],"workpad_update":{},"error":{"code":"repo_policy_denied","message":"touches release tooling"}}
J
    ;;
esac
PLAN
  chmod +x "$repo/.overmind-plan.sh"
}

claim_then_assert() {
  local issue="$1" repo="$2" status="$3" want_state="$4" want_reason="$5"
  : > "$OVERMIND_WP_FILE"
  "$BIN" --config "$CFG" claim-issue "$issue" --repo-path "$repo" >/dev/null \
    || fail "claim-issue $issue failed"
  grep -Eq '"state":[[:space:]]*"claimed"' "$OVERMIND_WP_FILE" \
    || fail "issue $issue not claimed"
  OUT="$(OVERMIND_PLAN_STATUS="$status" "$BIN" --config "$CFG" plan-issue "$issue" --repo-path "$repo")"
  echo "$OUT" | grep -q "plan-issue $issue: $want_state" \
    || fail "expected stdout '$want_state' for issue $issue, got: $OUT"
  grep -Eq "\"state\":[[:space:]]*\"$want_state\"" "$OVERMIND_WP_FILE" \
    || fail "Workpad not $want_state for issue $issue: $(cat "$OVERMIND_WP_FILE")"
  if [[ -n "$want_reason" ]]; then
    grep -Eq "\"reason\":[[:space:]]*\"$want_reason\"" "$OVERMIND_WP_FILE" \
      || fail "Workpad missing reason $want_reason for issue $issue"
  fi
  head -1 "$OVERMIND_WP_FILE" | grep -qx "## Overmind Workpad" \
    || fail "missing heading for issue $issue"
}

# --- Case 1: plannable issue -> planning / proceed ---
R1="$WORK/repo_ok"; make_repo "$R1"
claim_then_assert 46 "$R1" success planning ""
ok "plannable issue -> Workpad planning (proceed)"

# --- Case 2: ambiguous issue -> pending / ambiguous_requirements ---
R2="$WORK/repo_ambig"; make_repo "$R2"
claim_then_assert 47 "$R2" pending pending ambiguous_requirements
ok "ambiguous issue -> Workpad pending / ambiguous_requirements"

# --- Case 3: oversized/policy issue -> blocked / repo_policy_denied ---
R3="$WORK/repo_policy"; make_repo "$R3"
claim_then_assert 48 "$R3" blocked blocked repo_policy_denied
ok "oversized/policy issue -> Workpad blocked / repo_policy_denied"

# --- Case 4: plan-issue on an unclaimed issue -> exit 2, no Workpad change ---
: > "$OVERMIND_WP_FILE"
set +e
"$BIN" --config "$CFG" plan-issue 999 --repo-path "$R1" 2> "$WORK/err.txt"
RC=$?
set -e
test "$RC" -eq 2 || fail "unclaimed plan-issue should exit 2, got $RC"
grep -q "no claimed job" "$WORK/err.txt" || fail "expected a clear no-claimed-job message"
ok "plan-issue on an unclaimed issue -> exit 2 with a clear message"

echo "[slice46_e2e] ALL OK"
