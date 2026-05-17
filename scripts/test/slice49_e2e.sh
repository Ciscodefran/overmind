#!/usr/bin/env bash
# Issue 49 functional smoke: the Verify stage + the master's Final
# Transition Check end to end. `claim-issue` then `run-lane` then
# `execute-issue` then `verify-issue` for a claimed issue: the lane
# worktree is reused; a real LocalStageRunner shell `verify` stage runs
# INSIDE that worktree and writes a schema-valid
# .overmind/stages/verify.json whose evidence attests the
# workflow-required validation command + the verify.log path. On a clean
# gate + the master's Final Transition Check the durable jobs.state is
# the free-form `reviewable` marker while the Workpad stays `verifying`
# and reflects the reviewable outcome (Reviewable is NOT a 9th
# WorkpadState). A SECOND issue runs the SAME pipeline but the verify
# stage writes an INCONSISTENT verify.json (no command attestation) ->
# held `failed`/`invalid_stage_output`, NOT reviewable. #49 runs NO git
# commit/push/gh pr create (that is #50). The no-lane-worktree
# precondition (verify-issue before run-lane) and no-claimed-job both
# exit 2. Workpad I/O is stubbed by a fake `gh` on PATH (no GitHub
# access). Opt-in: set OVERMIND_E2E=1. Self-skips otherwise.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice49_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice49_e2e] $*"; }
fail() { echo "[slice49_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice49_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

# Fake `gh`: `repo view` returns a slug/branch; `api` records the
# Workpad to a per-issue file and serves it back on find. First on PATH.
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

# A real git repo. The `plan` shell stage writes a success plan.json;
# `execute` modifies a TRACKED file + writes the 3 pr drafts +
# execute.json; `verify` runs the workflow-required validation command
# (`true`) and writes a schema-valid verify.json whose evidence attests
# `verify-command: true` + the verify.log path. Provider-agnostic shell
# — proving the lane/runner/gate/final-check never branch on a provider.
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
    command: "bash .overmind-verify.sh"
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
echo "implemented by execute stage" >> src.txt
printf 'Issue 49: verify slice' > .overmind/pr/title.md
printf 'This PR implements + verifies the change.\n\nCloses #49.' > .overmind/pr/body.md
printf 'Issue 49: execute — worktree change + draft PR artifacts' > .overmind/pr/commit_message.md
cat > .overmind/stages/execute.json <<'J'
{"stage":"execute","status":"success","summary":"impl complete","evidence":["changed-files: src.txt","risk-notes: low; covered by tests"],"next_action":"verify","follow_up_requests":[],"workpad_update":{},"error":null}
J
EXEC
chmod +x "$REPO/.overmind-execute.sh"
# The verify stage runs the workflow-required validation command and
# writes verify.json attesting the command + the verify.log path.
# CMD is set to the literal rendered workflow command so sub-check (b)
# substring match passes: "verify-command: bash .overmind-verify.sh"
# contains "bash .overmind-verify.sh" (the rendered command). The runner
# already tees stdout/stderr to .overmind/logs/verify.log; the script
# touches it so sub-check (d) passes deterministically.
cat > "$REPO/.overmind-verify.sh" <<'VERIFY'
#!/usr/bin/env bash
set -euo pipefail
CMD="bash .overmind-verify.sh"
mkdir -p .overmind/stages .overmind/logs
: >> .overmind/logs/verify.log
if true; then ST=success; else ST=failed; fi
cat > .overmind/stages/verify.json <<J
{"stage":"verify","status":"$ST","summary":"validation run","evidence":["verify-command: $CMD","log: .overmind/logs/verify.log","exit-code: 0"],"next_action":"open the PR (deferred to #50)","follow_up_requests":[],"workpad_update":{},"error":null}
J
VERIFY
chmod +x "$REPO/.overmind-verify.sh"
echo "seed line" > "$REPO/src.txt"
git -C "$REPO" add -A
git -C "$REPO" commit -q -m "seed"

# ---------------------------------------------------------------------
# POSITIVE pipeline: issue 49 — a passing change reaches `reviewable`.
# ---------------------------------------------------------------------
ISSUE=49
: > "$OVERMIND_WP_FILE"

# Precondition guard: verify-issue BEFORE run-lane -> exit 2.
log "claim-issue $ISSUE"
"$BIN" --config "$CFG" claim-issue "$ISSUE" --repo-path "$REPO" >/dev/null \
  || fail "claim-issue failed"
grep -Eq '"state":[[:space:]]*"claimed"' "$OVERMIND_WP_FILE" \
  || fail "issue not claimed"

set +e
"$BIN" --config "$CFG" verify-issue "$ISSUE" --repo-path "$REPO" 2> "$WORK/pre.txt"
RC=$?
set -e
test "$RC" -eq 2 || fail "verify-issue before run-lane should exit 2, got $RC"
grep -q "run-lane" "$WORK/pre.txt" || fail "expected a clear run-lane-first message"
ok "verify-issue before run-lane -> exit 2 with a clear message"

log "run-lane $ISSUE"
"$BIN" --config "$CFG" run-lane "$ISSUE" --repo-path "$REPO" >/dev/null \
  || fail "run-lane failed"
grep -Eq '"state":[[:space:]]*"planning"' "$OVERMIND_WP_FILE" \
  || fail "run-lane did not reach planning"

log "execute-issue $ISSUE"
"$BIN" --config "$CFG" execute-issue "$ISSUE" --repo-path "$REPO" >/dev/null \
  || fail "execute-issue failed"
grep -Eq '"state":[[:space:]]*"executing"' "$OVERMIND_WP_FILE" \
  || fail "execute-issue did not reach executing"

log "verify-issue $ISSUE"
OUT="$("$BIN" --config "$CFG" verify-issue "$ISSUE" --repo-path "$REPO")"
echo "$OUT" | grep -q "verify-issue $ISSUE: verifying (reviewable)" \
  || fail "expected verify-issue verifying (reviewable), got: $OUT"
ok "verify-issue -> Workpad verifying, marked reviewable"

# The Workpad stays `verifying` and REFLECTS the reviewable outcome
# (Reviewable is NOT a 9th WorkpadState — D2).
grep -Eq '"state":[[:space:]]*"verifying"' "$OVERMIND_WP_FILE" \
  || fail "Workpad not verifying: $(cat "$OVERMIND_WP_FILE")"
grep -Eq '"stage":[[:space:]]*"verify"' "$OVERMIND_WP_FILE" \
  || fail "Workpad stage not verify: $(cat "$OVERMIND_WP_FILE")"
grep -q "reviewable" "$OVERMIND_WP_FILE" \
  || fail "Workpad body does not reflect the reviewable outcome"
grep -q "#50" "$OVERMIND_WP_FILE" \
  || fail "Workpad body does not reflect the #50 PR deferral"
ok "Workpad stays verifying and reflects reviewable + the #50 deferral"

# Recompute the lane worktree base exactly as lane_base() does (SHA-256
# of the canonicalized git common-dir, first 4 bytes as 8 hex digits;
# resolve a relative common-dir against $REPO — the #47 Task-8 defect).
_CDR="$(git -C "$REPO" rev-parse --git-common-dir)"
if [[ "$_CDR" = /* ]]; then COMMON_DIR="$(realpath "$_CDR")"
else COMMON_DIR="$(realpath "$REPO/$_CDR")"; fi
HEX8="$(printf '%s' "$COMMON_DIR" | sha256sum | cut -c1-8)"
WT="${TMPDIR:-/tmp}/overmind-lanes-${HEX8}/issue-$ISSUE"
test -d "$WT" || fail "lane worktree not found at $WT"

# verify.json is schema-valid (8 keys, stage:verify, success, the
# command + log evidence the Final Transition Check validated).
test -f "$WT/.overmind/stages/verify.json" || fail "verify.json missing"
python3 - "$WT/.overmind/stages/verify.json" <<'PY' || fail "verify.json schema-invalid"
import json, sys
o = json.load(open(sys.argv[1]))
need = {"stage","status","summary","evidence","next_action","follow_up_requests","workpad_update","error"}
assert set(o.keys()) == need, f"keys != 8: {sorted(o.keys())}"
assert o["stage"] == "verify", o["stage"]
assert o["status"] == "success", o["status"]
assert any("verify-command:" in e for e in o["evidence"]), o["evidence"]
assert any("verify.log" in e for e in o["evidence"]), o["evidence"]
PY
ok "verify.json schema-valid (8 keys, stage:verify, command+log evidence)"

# The Final Transition Check's evidence inputs are present: pr drafts +
# execute.json + a non-empty tracked change set + the verify.log.
test -s "$WT/.overmind/pr/title.md" || fail "pr/title.md missing/empty"
test -s "$WT/.overmind/pr/body.md" || fail "pr/body.md missing/empty"
test -s "$WT/.overmind/pr/commit_message.md" || fail "pr/commit_message.md missing/empty"
test -f "$WT/.overmind/stages/execute.json" || fail "execute.json missing"
test -f "$WT/.overmind/logs/verify.log" || fail "verify.log missing"
PORC="$(git -C "$WT" status --porcelain)"
echo "$PORC" | grep -q "src.txt" \
  || fail "tracked change set not visible in git status: $PORC"
echo "$PORC" | grep -q ".overmind" \
  && fail "artifact dir leaked into git status: $PORC"
ok "Final Transition Check evidence present (drafts, execute.json, change set, verify.log)"

# #49 ran NO git commit/push beyond what run-lane created (draft-only —
# PR creation is #50). HEAD is still the single seed commit.
COMMITS="$(git -C "$WT" rev-list --count HEAD)"
test "$COMMITS" -eq 1 || fail "verify must not commit (#49 is reviewable-only); commits=$COMMITS"
if grep -qiE 'pr create|pr edit' "$OVERMIND_GH_LOG"; then
  fail "#49 must not create/edit a PR (deferred to #50): $(cat "$OVERMIND_GH_LOG")"
fi
ok "no git commit/push + no gh pr create/edit by #49 (reviewable-only; PR is #50)"

# Durable record: state=reviewable, branch intact, container_id NULL on
# the shell path (D2/D4).
DB="$(python3 - "$WORK/state.db" <<'PY'
import sqlite3, sys
c = sqlite3.connect(sys.argv[1])
r = c.execute("SELECT state, stage, container_id, branch_name FROM jobs WHERE issue_number=49").fetchone()
print("\t".join("" if x is None else str(x) for x in r))
PY
)"
echo "$DB" | grep -q "reviewable" || fail "durable state not reviewable: $DB"
echo "$DB" | grep -q "overmind/issue-49" || fail "durable branch_name lost: $DB"
test "$(echo "$DB" | cut -f3)" = "" || fail "container_id must be NULL on the shell path: $DB"
ok "durable record: state=reviewable, branch intact, container_id NULL (shell path)"

# Idempotent re-run: verify-issue again must not crash; still reviewable.
OUT2="$("$BIN" --config "$CFG" verify-issue "$ISSUE" --repo-path "$REPO")"
echo "$OUT2" | grep -q "verify-issue $ISSUE: verifying (reviewable)" \
  || fail "idempotent re-run failed: $OUT2"
ok "verify-issue is idempotent on the existing lane worktree"

# ---------------------------------------------------------------------
# NEGATIVE pipeline: issue 77 — verify evidence is inconsistent (no
# command attestation) -> held `failed`/invalid_stage_output, NOT
# reviewable.
# ---------------------------------------------------------------------
NEG=77
: > "$OVERMIND_WP_FILE"
# A verify script that writes a verify.json with NO `verify-command:`
# evidence (the workflow-required command is unattested) -> the Final
# Transition Check sub-check (b) fails.
cat > "$REPO/.overmind-verify.sh" <<'BADVERIFY'
#!/usr/bin/env bash
set -euo pipefail
mkdir -p .overmind/stages .overmind/logs
: >> .overmind/logs/verify.log
cat > .overmind/stages/verify.json <<'J'
{"stage":"verify","status":"success","summary":"validation run","evidence":["ran some checks"],"next_action":"open the PR","follow_up_requests":[],"workpad_update":{},"error":null}
J
BADVERIFY
chmod +x "$REPO/.overmind-verify.sh"
git -C "$REPO" add -A
git -C "$REPO" commit -q -m "neg verify script"

"$BIN" --config "$CFG" claim-issue "$NEG" --repo-path "$REPO" >/dev/null \
  || fail "claim-issue (neg) failed"
"$BIN" --config "$CFG" run-lane "$NEG" --repo-path "$REPO" >/dev/null \
  || fail "run-lane (neg) failed"
"$BIN" --config "$CFG" execute-issue "$NEG" --repo-path "$REPO" >/dev/null \
  || fail "execute-issue (neg) failed"
OUTN="$("$BIN" --config "$CFG" verify-issue "$NEG" --repo-path "$REPO")"
echo "$OUTN" | grep -q "verify-issue $NEG: failed (invalid_stage_output)" \
  || fail "expected verify-issue failed (invalid_stage_output), got: $OUTN"
echo "$OUTN" | grep -q "reviewable" \
  && fail "an inconsistent verify must NOT be marked reviewable: $OUTN"
ok "inconsistent verify evidence -> held failed (invalid_stage_output), NOT reviewable"

grep -Eq '"state":[[:space:]]*"failed"' "$OVERMIND_WP_FILE" \
  || fail "Workpad (neg) not failed: $(cat "$OVERMIND_WP_FILE")"
grep -Eq '"reason":[[:space:]]*"invalid_stage_output"' "$OVERMIND_WP_FILE" \
  || fail "Workpad (neg) reason not invalid_stage_output: $(cat "$OVERMIND_WP_FILE")"
DBN="$(python3 - "$WORK/state.db" <<'PY'
import sqlite3, sys
c = sqlite3.connect(sys.argv[1])
print(c.execute("SELECT state FROM jobs WHERE issue_number=77").fetchone()[0])
PY
)"
test "$DBN" = "failed" || fail "durable (neg) state must be failed, got: $DBN"
test "$DBN" != "reviewable" || fail "durable (neg) state must not be reviewable"
ok "Workpad + durable record (neg): failed/invalid_stage_output, NOT reviewable"

# verify-issue on an unclaimed issue -> exit 2, clear message.
set +e
"$BIN" --config "$CFG" verify-issue 999 --repo-path "$REPO" 2> "$WORK/err.txt"
RC=$?
set -e
test "$RC" -eq 2 || fail "unclaimed verify-issue should exit 2, got $RC"
grep -q "no claimed job" "$WORK/err.txt" || fail "expected a clear no-claimed-job message"
ok "verify-issue on an unclaimed issue -> exit 2 with a clear message"

echo "[slice49_e2e] ALL OK"
