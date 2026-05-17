#!/usr/bin/env bash
# Issue 47 functional smoke: the single-account lane runtime end to
# end. `claim-issue` then `run-lane` for a plannable issue: a git
# worktree + branch overmind/issue-<N> is created, the `.overmind/`
# artifact dir is git-excluded via a genuinely per-worktree
# core.excludesFile (extensions.worktreeConfig + git config --worktree
# -> a per-worktree <gitdir>/overmind-exclude file; NOT info/exclude,
# which git commondir-redirects for linked worktrees), the artifact
# tree skeleton is scaffolded, the runtime durable record is persisted,
# and a real LocalStageRunner shell `plan` stage runs INSIDE the
# worktree -> Workpad `planning` + proceed. The artifact dir is
# excluded: `git status --porcelain` inside the worktree is clean (NOT
# `git check-ignore` — git 2.43 does not honor per-worktree
# core.excludesFile for check-ignore; `git status` DOES). Workpad I/O is
# stubbed by a fake `gh` on PATH (no GitHub access). Opt-in: set
# OVERMIND_E2E=1. Self-skips otherwise.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice47_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice47_e2e] $*"; }
fail() { echo "[slice47_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice47_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

# Fake `gh`: `repo view` returns a slug/branch; `api` records the
# Workpad to a file and serves it back on find. First on PATH.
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

# A real git repo whose `plan` shell stage writes a success plan.json
# INSIDE whatever worktree it runs in. The command is provider-agnostic
# shell — proving the lane/runner/gate never branch on a provider.
REPO="$WORK/repo"
mkdir -p "$REPO"
git -C "$REPO" init -q -b main
git -C "$REPO" config user.email t@t
git -C "$REPO" config user.name t
cat > "$REPO/OVERMIND_WORKFLOW.md" <<'WF'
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
cat > "$REPO/.overmind-plan.sh" <<'PLAN'
#!/usr/bin/env bash
set -euo pipefail
mkdir -p .overmind/stages
cat > .overmind/stages/plan.json <<'J'
{"stage":"plan","status":"success","summary":"plan ready","evidence":["mapped acceptance criteria"],"next_action":"proceed to execute","follow_up_requests":[],"workpad_update":{},"error":null}
J
PLAN
chmod +x "$REPO/.overmind-plan.sh"
git -C "$REPO" add -A
git -C "$REPO" commit -q -m "seed"

ISSUE=47
: > "$OVERMIND_WP_FILE"
log "claim-issue $ISSUE"
"$BIN" --config "$CFG" claim-issue "$ISSUE" --repo-path "$REPO" >/dev/null \
  || fail "claim-issue failed"
grep -Eq '"state":[[:space:]]*"claimed"' "$OVERMIND_WP_FILE" \
  || fail "issue not claimed"

log "run-lane $ISSUE"
OUT="$("$BIN" --config "$CFG" run-lane "$ISSUE" --repo-path "$REPO")"
echo "$OUT" | grep -q "run-lane $ISSUE: planning" \
  || fail "expected run-lane planning, got: $OUT"
ok "run-lane -> Workpad planning (proceed)"

# The Workpad reflects planning.
grep -Eq '"state":[[:space:]]*"planning"' "$OVERMIND_WP_FILE" \
  || fail "Workpad not planning: $(cat "$OVERMIND_WP_FILE")"

# The deterministic worktree was created with the right branch.
# Compute the lane_base the same way lane_base() does: SHA-256 of the
# canonicalized git common-dir, first 4 bytes as 8 hex digits.
_CDR="$(git -C "$REPO" rev-parse --git-common-dir)"
if [[ "$_CDR" = /* ]]; then COMMON_DIR="$(realpath "$_CDR")"
else COMMON_DIR="$(realpath "$REPO/$_CDR")"; fi
HEX8="$(printf '%s' "$COMMON_DIR" | sha256sum | cut -c1-8)"
WT_BASE="${TMPDIR:-/tmp}/overmind-lanes-${HEX8}"
WT="$WT_BASE/issue-$ISSUE"
test -d "$WT" || fail "worktree dir not created at $WT"
BR="$(git -C "$WT" rev-parse --abbrev-ref HEAD)"
test "$BR" = "overmind/issue-$ISSUE" || fail "wrong branch: $BR"
ok "worktree + branch overmind/issue-$ISSUE created"

# The artifact tree skeleton was scaffolded inside the worktree.
test -f "$WT/.overmind/issue.json" || fail "issue.json missing"
test -f "$WT/.overmind/workflow.json" || fail "workflow.json missing"
test -d "$WT/.overmind/stages" || fail "stages/ missing"
test -d "$WT/.overmind/logs" || fail "logs/ missing"
test -d "$WT/.overmind/pr" || fail "pr/ missing"
# D5: no Execute/Verify/PR contents.
test ! -f "$WT/.overmind/stages/execute.json" || fail "execute.json must NOT exist (#48)"
test ! -f "$WT/.overmind/stages/verify.json" || fail "verify.json must NOT exist (#49)"
test ! -f "$WT/.overmind/pr/title.md" || fail "pr/title.md must NOT exist (#50)"
# The plan stage actually ran inside the lane.
test -f "$WT/.overmind/stages/plan.json" || fail "plan.json not produced in the lane"
ok "artifact tree scaffolded + plan stage ran inside the lane"

# The artifact dir is git-excluded: status clean inside the worktree
# (NOT check-ignore — git 2.43 linked-worktree limitation).
PORC="$(git -C "$WT" status --porcelain)"
echo "$PORC" | grep -q ".overmind" \
  && fail "artifact dir leaked into git status: $PORC"
ok "artifact dir git-excluded (git status --porcelain clean)"

# The runtime durable record was persisted.
WT_DB="$(python3 - "$WORK/state.db" <<'PY'
import sqlite3, sys
c = sqlite3.connect(sys.argv[1])
r = c.execute("SELECT worktree_path, branch_name, stage_output_path, state FROM jobs WHERE issue_number=47").fetchone()
print("\t".join("" if x is None else str(x) for x in r))
PY
)"
echo "$WT_DB" | grep -q "overmind/issue-47" \
  || fail "durable branch_name not persisted: $WT_DB"
echo "$WT_DB" | grep -q ".overmind/stages" \
  || fail "durable stage_output_path not persisted: $WT_DB"
echo "$WT_DB" | grep -q "planning" \
  || fail "durable state not advanced to planning: $WT_DB"
ok "runtime durable record persisted (worktree/branch/stage_output/state)"

# Idempotent re-run: run-lane again must not crash (pre-existing
# worktree + branch); still proceeds.
OUT2="$("$BIN" --config "$CFG" run-lane "$ISSUE" --repo-path "$REPO")"
echo "$OUT2" | grep -q "run-lane $ISSUE: planning" \
  || fail "idempotent re-run failed: $OUT2"
ok "run-lane is idempotent on a pre-existing worktree"

# run-lane on an unclaimed issue -> exit 2, clear message.
set +e
"$BIN" --config "$CFG" run-lane 999 --repo-path "$REPO" 2> "$WORK/err.txt"
RC=$?
set -e
test "$RC" -eq 2 || fail "unclaimed run-lane should exit 2, got $RC"
grep -q "no claimed job" "$WORK/err.txt" || fail "expected a clear no-claimed-job message"
ok "run-lane on an unclaimed issue -> exit 2 with a clear message"

# Third run: fully remove the worktree (simulating a crash/cleanup),
# then run-lane a third time and assert it recovers via the
# prune-then-add contract and still reports planning.
git -C "$REPO" worktree remove --force "$WT" 2>/dev/null || true
OUT3="$("$BIN" --config "$CFG" run-lane "$ISSUE" --repo-path "$REPO")"
echo "$OUT3" | grep -q "run-lane $ISSUE: planning" \
  || fail "third run (post worktree-remove recovery) failed: $OUT3"
grep -Eq '"state":[[:space:]]*"planning"' "$OVERMIND_WP_FILE" \
  || fail "Workpad not planning after third run: $(cat "$OVERMIND_WP_FILE")"
ok "run-lane recovers from a fully-removed worktree (third run)"

echo "[slice47_e2e] ALL OK"
