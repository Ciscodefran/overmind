#!/usr/bin/env bash
# Issue 50 functional smoke: the master-owned PR Lifecycle end to end.
# `claim-issue` then `run-lane` then `execute-issue` then `verify-issue`
# then `open-pr-issue` for a claimed issue: the lane worktree is reused;
# the master commits the execute change set (using
# pr/commit_message.md), pushes the lane branch to an offline bare
# remote, composes the PR body FRESH from the stage outputs (the 8
# frozen sections + the Smoke Test minimum fields), runs `gh pr create
# --body-file`, persists pr_number/pr_url, and transitions the Workpad
# to `pr_opened` (durable jobs.state=pr_opened). A SECOND open-pr-issue
# detects the duplicate (durable pr_number) and does NOT create a second
# PR (idempotent). A SECOND issue whose verify.json carries a blocking
# follow-up is held `blocked`/blocking_dependency_unresolved with NO PR.
# open-pr-issue BEFORE verify-issue (not reviewable) exits 2. Unlike
# #48/#49 this smoke ASSERTS `gh pr create` IS in $OVERMIND_GH_LOG.
# Workpad + gh I/O is stubbed by a fake `gh` on PATH (no GitHub
# access); `git push` targets an offline bare remote. Opt-in: set
# OVERMIND_E2E=1. Self-skips otherwise.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice50_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice50_e2e] $*"; }
fail() { echo "[slice50_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice50_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

# Fake `gh`: `repo view` -> slug/branch; `issue view --json title` ->
# a title; `pr list --head` -> [] unless OVERMIND_PR_EXISTS=1 then an
# existing PR; `pr create` -> log + emit a PR url, copying --body-file
# aside to $OVERMIND_PR_BODY for assertions; `api` -> persist+serve the
# Workpad. First on PATH. All calls logged to $OVERMIND_GH_LOG.
mkdir -p "$WORK/bin"
export OVERMIND_WP_FILE="$WORK/workpad.md"
export OVERMIND_GH_LOG="$WORK/gh_calls.log"
export OVERMIND_PR_BODY="$WORK/pr_body.md"
: > "$OVERMIND_GH_LOG"
cat > "$WORK/bin/gh" <<'GH'
#!/usr/bin/env bash
set -euo pipefail
echo "gh $*" >> "$OVERMIND_GH_LOG"
if [[ "${1:-}" == "repo" && "${2:-}" == "view" ]]; then
  if [[ "$*" == *defaultBranchRef* ]]; then echo "main"; else echo "Ciscodefran/overmind"; fi
  exit 0
fi
if [[ "${1:-}" == "issue" && "${2:-}" == "view" ]]; then
  echo "Master-owned PR lifecycle"; exit 0
fi
if [[ "${1:-}" == "pr" && "${2:-}" == "list" ]]; then
  if [[ "${OVERMIND_PR_EXISTS:-0}" == "1" ]]; then
    echo '[{"number":424,"url":"https://github.com/Ciscodefran/overmind/pull/424"}]'
  else
    echo '[]'
  fi
  exit 0
fi
if [[ "${1:-}" == "pr" && "${2:-}" == "create" ]]; then
  for ((k=1;k<=$#;k++)); do
    if [[ "${!k}" == "--body-file" ]]; then n=$((k+1)); cp "${!n}" "$OVERMIND_PR_BODY"; fi
  done
  echo "https://github.com/Ciscodefran/overmind/pull/777"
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

# A real git repo. plan -> success plan.json; execute -> modify a
# TRACKED file + the 3 pr drafts + execute.json; verify -> a
# schema-valid verify.json attesting the command. An offline bare
# remote so `git push -u origin <branch>` works without network.
REPO="$WORK/repo"
mkdir -p "$REPO"
git -C "$REPO" init -q -b main
git -C "$REPO" config user.email t@t
git -C "$REPO" config user.name t
git init -q --bare "$WORK/remote.git"
git -C "$REPO" remote add origin "$WORK/remote.git"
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
printf 'Issue 50: PR lifecycle' > .overmind/pr/title.md
printf 'This PR implements the master-owned PR lifecycle.\n\nCloses #50.' > .overmind/pr/body.md
printf 'Issue 50: execute — worktree change + draft PR artifacts' > .overmind/pr/commit_message.md
cat > .overmind/stages/execute.json <<'J'
{"stage":"execute","status":"success","summary":"impl complete","evidence":["changed-files: src.txt","risk-notes: low; covered by tests"],"next_action":"verify","follow_up_requests":[],"workpad_update":{},"error":null}
J
EXEC
chmod +x "$REPO/.overmind-execute.sh"
cat > "$REPO/.overmind-verify.sh" <<'VERIFY'
#!/usr/bin/env bash
set -euo pipefail
CMD="bash .overmind-verify.sh"
mkdir -p .overmind/stages .overmind/logs
: >> .overmind/logs/verify.log
cat > .overmind/stages/verify.json <<J
{"stage":"verify","status":"success","summary":"validation run","evidence":["verify-command: $CMD","log: .overmind/logs/verify.log","exit-code: 0"],"next_action":"open the PR","follow_up_requests":[],"workpad_update":{},"error":null}
J
VERIFY
chmod +x "$REPO/.overmind-verify.sh"
echo "seed line" > "$REPO/src.txt"
git -C "$REPO" add -A
git -C "$REPO" commit -q -m "seed"

# ---------------------------------------------------------------------
# POSITIVE pipeline: issue 50 — stage outputs compose into a reviewable
# 8-section PR; `gh pr create` IS invoked (the #48/#49 inversion).
# ---------------------------------------------------------------------
ISSUE=50
: > "$OVERMIND_WP_FILE"

log "claim-issue $ISSUE"
"$BIN" --config "$CFG" claim-issue "$ISSUE" --repo-path "$REPO" >/dev/null \
  || fail "claim-issue failed"

# Precondition guard: open-pr-issue BEFORE verify-issue -> exit 2.
set +e
"$BIN" --config "$CFG" open-pr-issue "$ISSUE" --repo-path "$REPO" 2> "$WORK/pre.txt"
RC=$?
set -e
test "$RC" -eq 2 || fail "open-pr-issue before run-lane should exit 2, got $RC"
grep -q "run-lane" "$WORK/pre.txt" || fail "expected a clear run-lane-first message"
ok "open-pr-issue before run-lane -> exit 2"

log "run-lane $ISSUE"
"$BIN" --config "$CFG" run-lane "$ISSUE" --repo-path "$REPO" >/dev/null \
  || fail "run-lane failed"

# open-pr-issue after run-lane but before verify (not reviewable) -> 2.
"$BIN" --config "$CFG" execute-issue "$ISSUE" --repo-path "$REPO" >/dev/null \
  || fail "execute-issue failed"
set +e
"$BIN" --config "$CFG" open-pr-issue "$ISSUE" --repo-path "$REPO" 2> "$WORK/pre2.txt"
RC=$?
set -e
test "$RC" -eq 2 || fail "open-pr-issue before verify-issue should exit 2, got $RC"
grep -q "not reviewable" "$WORK/pre2.txt" \
  || fail "expected a clear not-reviewable message: $(cat "$WORK/pre2.txt")"
grep -q "verify-issue" "$WORK/pre2.txt" \
  || fail "expected the message to name verify-issue"
ok "open-pr-issue before verify-issue (not reviewable) -> exit 2 with a clear message"

log "verify-issue $ISSUE"
"$BIN" --config "$CFG" verify-issue "$ISSUE" --repo-path "$REPO" >/dev/null \
  || fail "verify-issue failed"

log "open-pr-issue $ISSUE"
OUT="$("$BIN" --config "$CFG" open-pr-issue "$ISSUE" --repo-path "$REPO")"
echo "$OUT" | grep -q "open-pr-issue $ISSUE: pr_opened (#777 https://github.com/Ciscodefran/overmind/pull/777)" \
  || fail "expected open-pr-issue pr_opened (#777 …), got: $OUT"
ok "open-pr-issue -> pr_opened (#777)"

# The #48/#49 INVERSION: `gh pr create` IS in the gh log.
grep -qiE 'gh pr create' "$OVERMIND_GH_LOG" \
  || fail "#50 MUST run gh pr create: $(cat "$OVERMIND_GH_LOG")"
grep -qiE 'gh pr create.*--body-file' "$OVERMIND_GH_LOG" \
  || fail "gh pr create must use --body-file"
grep -qiE 'gh pr create.*--head overmind/issue-50' "$OVERMIND_GH_LOG" \
  || fail "gh pr create must pass --head overmind/issue-50"
grep -qiE 'gh pr create.*--base main' "$OVERMIND_GH_LOG" \
  || fail "gh pr create must pass --base main"
ok "gh pr create IS invoked with --body-file/--head/--base (the #48/#49 inversion)"

# The composed PR body has ALL 8 frozen sections + Smoke Test minimum
# fields (AC3/AC4).
test -s "$OVERMIND_PR_BODY" || fail "PR body file not captured"
for H in "## Issue" "## Plan" "## Changes" "## Verification" "## Smoke Test" "## Risk" "## Follow-ups" "## Overmind Evidence"; do
  grep -qF "$H" "$OVERMIND_PR_BODY" || fail "PR body missing section: $H"
done
grep -qF "Closes #50" "$OVERMIND_PR_BODY" || fail "PR body missing issue linkage Closes #50"
grep -qF -- "- issue number: 50" "$OVERMIND_PR_BODY" || fail "Smoke Test missing issue number"
grep -qF "OVERMIND_WORKFLOW.md@" "$OVERMIND_PR_BODY" || fail "Smoke Test missing workflow ref"
grep -qE "completion status: plan=success execute=success verify=success" "$OVERMIND_PR_BODY" \
  || fail "Smoke Test missing Plan->Execute->Verify completion status"
grep -qF "time-to-PR:" "$OVERMIND_PR_BODY" || fail "Smoke Test missing time-to-PR"
grep -qF "final workpad state: pr_opened" "$OVERMIND_PR_BODY" || fail "Smoke Test missing final workpad state"
grep -qF "pending/blocking reason code: none" "$OVERMIND_PR_BODY" || fail "Smoke Test missing reason code field"
# The 8 headings appear in the FROZEN order.
ORDER="$(grep -oE '^## (Issue|Plan|Changes|Verification|Smoke Test|Risk|Follow-ups|Overmind Evidence)$' "$OVERMIND_PR_BODY" | tr '\n' '|')"
test "$ORDER" = "## Issue|## Plan|## Changes|## Verification|## Smoke Test|## Risk|## Follow-ups|## Overmind Evidence|" \
  || fail "PR body sections out of frozen order: $ORDER"
ok "PR body has all 8 frozen sections in order + the Smoke Test minimum fields"

# The Workpad transitioned to pr_opened (AC2) + durable state/pr_number.
grep -Eq '"state":[[:space:]]*"pr_opened"' "$OVERMIND_WP_FILE" \
  || fail "Workpad not pr_opened: $(cat "$OVERMIND_WP_FILE")"
ok "Workpad transitioned to pr_opened (AC2)"

_CDR="$(git -C "$REPO" rev-parse --git-common-dir)"
if [[ "$_CDR" = /* ]]; then COMMON_DIR="$(realpath "$_CDR")"
else COMMON_DIR="$(realpath "$REPO/$_CDR")"; fi
HEX8="$(printf '%s' "$COMMON_DIR" | sha256sum | cut -c1-8)"
WT="${TMPDIR:-/tmp}/overmind-lanes-${HEX8}/issue-$ISSUE"
test -d "$WT" || fail "lane worktree not found at $WT"

# A real overmind commit landed (HEAD > the single seed), .overmind/ is
# NOT committed (the #47 per-worktree exclude), branch pushed to origin.
COMMITS="$(git -C "$WT" rev-list --count HEAD)"
test "$COMMITS" -ge 2 || fail "expected an overmind commit on top of the seed; commits=$COMMITS"
git -C "$WT" show --name-only --pretty=format: HEAD | grep -q "src.txt" \
  || fail "tracked change not committed"
git -C "$WT" show --name-only --pretty=format: HEAD | grep -q ".overmind" \
  && fail "the artifact dir leaked into the commit"
git -C "$WORK/remote.git" rev-parse --verify -q "refs/heads/overmind/issue-$ISSUE" >/dev/null \
  || fail "lane branch not pushed to origin"
ok "real commit (pr/commit_message.md) + .overmind excluded + branch pushed"

DB="$(python3 - "$WORK/state.db" <<'PY'
import sqlite3, sys
c = sqlite3.connect(sys.argv[1])
r = c.execute("SELECT state, pr_number, pr_url, branch_name, worktree_path FROM jobs WHERE issue_number=50").fetchone()
print("\t".join("" if x is None else str(x) for x in r))
PY
)"
echo "$DB" | grep -q "pr_opened" || fail "durable state not pr_opened: $DB"
echo "$DB" | grep -q "777" || fail "durable pr_number not persisted: $DB"
echo "$DB" | grep -q "overmind/issue-50" || fail "durable branch_name lost (full-overwrite footgun!): $DB"
test -n "$(echo "$DB" | cut -f5)" || fail "durable worktree_path NULLed (full-overwrite footgun!): $DB"
ok "durable record: state=pr_opened, pr_number/pr_url set, branch+worktree carried forward"

# Idempotent / duplicate-PR detection: a SECOND open-pr-issue must NOT
# create a second PR (durable short-circuit — AC6 layer 1).
CREATES_BEFORE="$(grep -c 'pr create' "$OVERMIND_GH_LOG" || true)"
OUT2="$("$BIN" --config "$CFG" open-pr-issue "$ISSUE" --repo-path "$REPO")"
echo "$OUT2" | grep -q "open-pr-issue $ISSUE: already_open (#777" \
  || fail "second open-pr-issue should be already_open, got: $OUT2"
CREATES_AFTER="$(grep -c 'pr create' "$OVERMIND_GH_LOG" || true)"
test "$CREATES_BEFORE" = "$CREATES_AFTER" \
  || fail "a duplicate PR was created (creates $CREATES_BEFORE -> $CREATES_AFTER)"
ok "duplicate-PR detected: second open-pr-issue is already_open, NO second gh pr create (AC6)"

# ---------------------------------------------------------------------
# NEGATIVE pipeline: issue 88 — verify.json carries a BLOCKING
# follow-up -> held `blocked`/blocking_dependency_unresolved, NO PR.
# ---------------------------------------------------------------------
NEG=88
: > "$OVERMIND_WP_FILE"
cat > "$REPO/.overmind-verify.sh" <<'BADVERIFY'
#!/usr/bin/env bash
set -euo pipefail
mkdir -p .overmind/stages .overmind/logs
: >> .overmind/logs/verify.log
cat > .overmind/stages/verify.json <<'J'
{"stage":"verify","status":"success","summary":"validation run","evidence":["verify-command: bash .overmind-verify.sh","log: .overmind/logs/verify.log"],"next_action":"open the PR","follow_up_requests":[{"kind":"non_blocking","title":"placeholder","body":"keeps verify gate green","labels":[],"blocks_current_job":false}],"workpad_update":{},"error":null}
J
BADVERIFY
chmod +x "$REPO/.overmind-verify.sh"
git -C "$REPO" add -A
git -C "$REPO" commit -q -m "neg verify (non-blocking so verify gate proceeds)"

"$BIN" --config "$CFG" claim-issue "$NEG" --repo-path "$REPO" >/dev/null || fail "claim (neg) failed"
"$BIN" --config "$CFG" run-lane "$NEG" --repo-path "$REPO" >/dev/null || fail "run-lane (neg) failed"
"$BIN" --config "$CFG" execute-issue "$NEG" --repo-path "$REPO" >/dev/null || fail "execute (neg) failed"
"$BIN" --config "$CFG" verify-issue "$NEG" --repo-path "$REPO" >/dev/null || fail "verify (neg) failed"
# Now inject a BLOCKING follow-up into the persisted verify.json (the
# DEFENSIVE D6 path: a blocking follow-up the verify gate did not see).
_CDR="$(git -C "$REPO" rev-parse --git-common-dir)"
if [[ "$_CDR" = /* ]]; then COMMON_DIR="$(realpath "$_CDR")"
else COMMON_DIR="$(realpath "$REPO/$_CDR")"; fi
HEX8="$(printf '%s' "$COMMON_DIR" | sha256sum | cut -c1-8)"
NWT="${TMPDIR:-/tmp}/overmind-lanes-${HEX8}/issue-$NEG"
cat > "$NWT/.overmind/stages/verify.json" <<'J'
{"stage":"verify","status":"success","summary":"validation run","evidence":["verify-command: bash .overmind-verify.sh"],"next_action":"open the PR","follow_up_requests":[{"kind":"blocking","title":"ship #99 first","body":"hard dependency","labels":["blocked-by"],"blocks_current_job":true}],"workpad_update":{},"error":null}
J
CREATES_PRE="$(grep -c 'pr create' "$OVERMIND_GH_LOG" || true)"
OUTN="$("$BIN" --config "$CFG" open-pr-issue "$NEG" --repo-path "$REPO")"
echo "$OUTN" | grep -q "open-pr-issue $NEG: blocked (blocking_dependency_unresolved)" \
  || fail "expected open-pr-issue blocked (blocking_dependency_unresolved), got: $OUTN"
CREATES_POST="$(grep -c 'pr create' "$OVERMIND_GH_LOG" || true)"
test "$CREATES_PRE" = "$CREATES_POST" \
  || fail "a blocking follow-up must open NO PR (creates $CREATES_PRE -> $CREATES_POST)"
grep -Eq '"state":[[:space:]]*"blocked"' "$OVERMIND_WP_FILE" \
  || fail "Workpad (neg) not blocked: $(cat "$OVERMIND_WP_FILE")"
grep -Eq '"reason":[[:space:]]*"blocking_dependency_unresolved"' "$OVERMIND_WP_FILE" \
  || fail "Workpad (neg) reason not blocking_dependency_unresolved"
DBN="$(python3 - "$WORK/state.db" <<'PY'
import sqlite3, sys
c = sqlite3.connect(sys.argv[1])
r = c.execute("SELECT state, pr_number FROM jobs WHERE issue_number=88").fetchone()
print("\t".join("" if x is None else str(x) for x in r))
PY
)"
echo "$DBN" | grep -q "blocked" || fail "durable (neg) state must be blocked: $DBN"
test -z "$(echo "$DBN" | cut -f2)" || fail "a blocked job must have NO pr_number: $DBN"
ok "blocking follow-up -> held blocked/blocking_dependency_unresolved, NO PR (D6 defensive)"

# open-pr-issue on an unclaimed issue -> exit 2, clear message.
set +e
"$BIN" --config "$CFG" open-pr-issue 999 --repo-path "$REPO" 2> "$WORK/err.txt"
RC=$?
set -e
test "$RC" -eq 2 || fail "unclaimed open-pr-issue should exit 2, got $RC"
grep -q "no claimed job" "$WORK/err.txt" || fail "expected a clear no-claimed-job message"
ok "open-pr-issue on an unclaimed issue -> exit 2 with a clear message"

echo "[slice50_e2e] ALL OK"
