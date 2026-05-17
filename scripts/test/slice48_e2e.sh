#!/usr/bin/env bash
# Issue 48 functional smoke: the Execute stage end to end. `claim-issue`
# then `run-lane` then `execute-issue` for a claimed issue: the lane
# worktree from run-lane is reused; a real LocalStageRunner shell
# `execute` stage runs INSIDE that worktree and (a) modifies a TRACKED
# file, (b) writes .overmind/pr/{title,body,commit_message}.md, (c)
# writes a schema-valid .overmind/stages/execute.json -> Workpad
# `executing` + proceed. The artifact dir (.overmind/) stays
# git-excluded (inherited from #47's per-worktree core.excludesFile):
# `git status --porcelain` in the worktree shows ONLY the tracked-file
# change, NOT .overmind/ (NOT `git check-ignore` — git 2.43
# linked-worktree limitation). #48 runs NO git commit/push/gh pr create
# (drafts only). The no-lane-worktree precondition (execute-issue before
# run-lane) and no-claimed-job both exit 2. Workpad I/O is stubbed by a
# fake `gh` on PATH (no GitHub access). Opt-in: set OVERMIND_E2E=1.
# Self-skips otherwise.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice48_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice48_e2e] $*"; }
fail() { echo "[slice48_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice48_e2e] OK: $*"; }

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
# and whose `execute` shell stage modifies a TRACKED file + writes the
# 3 pr drafts + execute.json INSIDE whatever worktree it runs in. The
# commands are provider-agnostic shell — proving the lane/runner/gate
# never branch on a provider.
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
    runner: shell
    command: "bash .overmind-execute.sh"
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
cat > "$REPO/.overmind-execute.sh" <<'EXEC'
#!/usr/bin/env bash
set -euo pipefail
mkdir -p .overmind/stages .overmind/pr
# (a) modify a TRACKED file (impl change).
echo "implemented by execute stage" >> src.txt
# (b) the 3 PR draft artifacts (TEXT — NOT git operations).
printf 'Issue 48: execute stage' > .overmind/pr/title.md
printf 'This PR implements the execute stage.\n\nCloses #48.' > .overmind/pr/body.md
printf 'Issue 48: execute — worktree change + draft PR artifacts' > .overmind/pr/commit_message.md
# (c) the schema-valid execute.json (changed-files / risk-notes ride in
# the EXISTING evidence[] strings — no schema change).
cat > .overmind/stages/execute.json <<'J'
{"stage":"execute","status":"success","summary":"impl complete","evidence":["changed-files: src.txt","risk-notes: low; covered by tests"],"next_action":"open the PR (deferred to #50)","follow_up_requests":[],"workpad_update":{},"error":null}
J
EXEC
chmod +x "$REPO/.overmind-execute.sh"
echo "seed line" > "$REPO/src.txt"
git -C "$REPO" add -A
git -C "$REPO" commit -q -m "seed"

ISSUE=48
: > "$OVERMIND_WP_FILE"

# Precondition guard: execute-issue BEFORE run-lane -> exit 2 (no lane
# worktree). Claim first so the failure is specifically the missing
# worktree, not a missing claim.
log "claim-issue $ISSUE"
"$BIN" --config "$CFG" claim-issue "$ISSUE" --repo-path "$REPO" >/dev/null \
  || fail "claim-issue failed"
grep -Eq '"state":[[:space:]]*"claimed"' "$OVERMIND_WP_FILE" \
  || fail "issue not claimed"

set +e
"$BIN" --config "$CFG" execute-issue "$ISSUE" --repo-path "$REPO" 2> "$WORK/pre.txt"
RC=$?
set -e
test "$RC" -eq 2 || fail "execute-issue before run-lane should exit 2, got $RC"
grep -q "run-lane" "$WORK/pre.txt" || fail "expected a clear run-lane-first message"
ok "execute-issue before run-lane -> exit 2 with a clear message"

log "run-lane $ISSUE"
"$BIN" --config "$CFG" run-lane "$ISSUE" --repo-path "$REPO" >/dev/null \
  || fail "run-lane failed"
grep -Eq '"state":[[:space:]]*"planning"' "$OVERMIND_WP_FILE" \
  || fail "run-lane did not reach planning"

log "execute-issue $ISSUE"
OUT="$("$BIN" --config "$CFG" execute-issue "$ISSUE" --repo-path "$REPO")"
echo "$OUT" | grep -q "execute-issue $ISSUE: executing" \
  || fail "expected execute-issue executing, got: $OUT"
ok "execute-issue -> Workpad executing (proceed)"

# The Workpad reflects executing.
grep -Eq '"state":[[:space:]]*"executing"' "$OVERMIND_WP_FILE" \
  || fail "Workpad not executing: $(cat "$OVERMIND_WP_FILE")"
grep -Eq '"stage":[[:space:]]*"execute"' "$OVERMIND_WP_FILE" \
  || fail "Workpad stage not execute: $(cat "$OVERMIND_WP_FILE")"

# Recompute the lane worktree base exactly as lane_base() does (SHA-256
# of the canonicalized git common-dir, first 4 bytes as 8 hex digits;
# resolve a relative common-dir against $REPO — the #47 Task-8 defect).
_CDR="$(git -C "$REPO" rev-parse --git-common-dir)"
if [[ "$_CDR" = /* ]]; then COMMON_DIR="$(realpath "$_CDR")"
else COMMON_DIR="$(realpath "$REPO/$_CDR")"; fi
HEX8="$(printf '%s' "$COMMON_DIR" | sha256sum | cut -c1-8)"
WT="${TMPDIR:-/tmp}/overmind-lanes-${HEX8}/issue-$ISSUE"
test -d "$WT" || fail "lane worktree not found at $WT"

# (a) the execute stage modified a TRACKED file -> shows in git status.
PORC="$(git -C "$WT" status --porcelain)"
echo "$PORC" | grep -q "src.txt" \
  || fail "tracked-file modification not visible in git status: $PORC"
grep -q "implemented by execute stage" "$WT/src.txt" \
  || fail "tracked file not actually modified"
ok "execute stage modified a tracked file (visible in git status)"

# (b) the 3 PR draft artifacts exist with content.
test -s "$WT/.overmind/pr/title.md" || fail "pr/title.md missing/empty"
test -s "$WT/.overmind/pr/body.md" || fail "pr/body.md missing/empty"
test -s "$WT/.overmind/pr/commit_message.md" || fail "pr/commit_message.md missing/empty"
grep -q "Closes #48" "$WT/.overmind/pr/body.md" \
  || fail "pr/body.md does not contain the expected draft body"
ok "the 3 PR draft artifacts written with content"

# (c) execute.json is schema-valid (re-parse with the binary's own
# parser path is covered by unit tests; here assert it is present +
# stage:execute + the evidence carries changed-files/risk-notes).
test -f "$WT/.overmind/stages/execute.json" || fail "execute.json missing"
python3 - "$WT/.overmind/stages/execute.json" <<'PY' || fail "execute.json schema-invalid"
import json, sys
o = json.load(open(sys.argv[1]))
need = {"stage","status","summary","evidence","next_action","follow_up_requests","workpad_update","error"}
assert set(o.keys()) == need, f"keys != 8: {sorted(o.keys())}"
assert o["stage"] == "execute", o["stage"]
assert o["status"] == "success", o["status"]
assert any("changed-files" in e for e in o["evidence"]), o["evidence"]
assert any("risk-notes" in e for e in o["evidence"]), o["evidence"]
PY
ok "execute.json schema-valid (8 keys, stage:execute, changed-files+risk in evidence)"

# The artifact dir stays git-excluded: `git status --porcelain` does NOT
# list .overmind/ (only the tracked src.txt change). Inherited from #47.
echo "$PORC" | grep -q ".overmind" \
  && fail "artifact dir leaked into git status: $PORC"
ok "artifact dir still git-excluded (.overmind/ absent from git status)"

# D3: #48 ran NO git commit/push/branch beyond what run-lane created.
# The worktree HEAD is still the lane branch with the seed commit only
# (the execute stage did NOT commit).
COMMITS="$(git -C "$WT" rev-list --count HEAD)"
test "$COMMITS" -eq 1 || fail "execute stage must not commit (#48 is draft-only); commits=$COMMITS"
BR="$(git -C "$WT" rev-parse --abbrev-ref HEAD)"
test "$BR" = "overmind/issue-$ISSUE" || fail "unexpected branch $BR"
ok "no git commit/push by #48 (draft-only; HEAD still the single seed commit)"

# AC4/D3: #48 must not create or edit a PR (deferred to #50).
if grep -qiE 'pr create|pr edit' "$OVERMIND_GH_LOG"; then
  fail "#48 must not create/edit a PR (deferred to #50): $(cat "$OVERMIND_GH_LOG")"
fi
ok "no gh pr create/edit by #48 (draft-only — AC4/D3)"

# Durable runtime record: container_id is None on the shell path (D5);
# the #47-persisted worktree/branch fields are intact.
DB="$(python3 - "$WORK/state.db" <<'PY'
import sqlite3, sys
c = sqlite3.connect(sys.argv[1])
r = c.execute("SELECT state, stage, container_id, worktree_path, branch_name FROM jobs WHERE issue_number=48").fetchone()
print("\t".join("" if x is None else str(x) for x in r))
PY
)"
echo "$DB" | grep -q "executing" || fail "durable state not executing: $DB"
echo "$DB" | grep -q "overmind/issue-48" || fail "durable branch_name lost: $DB"
# container_id column is empty (None) on the shell path.
test "$(echo "$DB" | cut -f3)" = "" || fail "container_id must be NULL on the shell path: $DB"
ok "durable record: state=executing, branch intact, container_id NULL (shell path, D5)"

# Idempotent re-run: execute-issue again must not crash; still proceeds.
OUT2="$("$BIN" --config "$CFG" execute-issue "$ISSUE" --repo-path "$REPO")"
echo "$OUT2" | grep -q "execute-issue $ISSUE: executing" \
  || fail "idempotent re-run failed: $OUT2"
ok "execute-issue is idempotent on the existing lane worktree"

# execute-issue on an unclaimed issue -> exit 2, clear message.
set +e
"$BIN" --config "$CFG" execute-issue 999 --repo-path "$REPO" 2> "$WORK/err.txt"
RC=$?
set -e
test "$RC" -eq 2 || fail "unclaimed execute-issue should exit 2, got $RC"
grep -q "no claimed job" "$WORK/err.txt" || fail "expected a clear no-claimed-job message"
ok "execute-issue on an unclaimed issue -> exit 2 with a clear message"

echo "[slice48_e2e] ALL OK"
