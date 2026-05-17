#!/usr/bin/env bash
# Issue 51 full-chain Phase-2a smoke: the complete issue ->
# reviewable-PR path PLUS the read-only duplicate-dispatch guards, the
# AC2 Workpad Liveness Exposure, and the AC5 reconciliation-seed
# assertion.
#
# AC1/AC7: claim-issue -> run-lane -> execute-issue -> verify-issue ->
#   open-pr-issue drives a ready issue to pr_opened; the #50-composed PR
#   body has the `## Smoke Test` section + its minimum fields.
# AC3: a SECOND claim-issue on the now-pr_opened issue is REJECTED by
#   the duplicate-dispatch guard (loud stderr + exit 2) and NO second
#   Lane Claim is inserted (jobs row count for the issue is unchanged).
# AC3: a `blocked` prior attempt -> the guard rejects (exit 2).
# AC4: a `failed` prior attempt -> SurfaceAmbiguous (exit 2, the
#   message names the ambiguous prior attempt; NO new lane).
# AC2: the Workpad body exposes the AC2 status block (current stage,
#   last heartbeat, running command/wait, continue-waiting,
#   human-intervention) on a progressing AND a blocked path.
# AC5: the post-pipeline durable JobRow carries the
#   reconciliation-critical fields (the Phase-2c seed — Phase 2a only
#   WRITES it; it never auto-recovers).
# AC6: this script's `[slice51_e2e] ALL OK` tail + the asserted
#   composed PR `## Smoke Test` section ARE the end-to-end evidence the
#   #51 slice PR's Verification block reports.
#
# The 12-minute budget: a deterministic offline harness completes in
# SECONDS. A generous wall-clock sanity guard asserts the full chain
# stayed < 12 min, but the TRUE 12-minute budget is a prepared-Ubuntu-
# host property (real gh, real agent runners, real dependency fetch)
# this offline harness deliberately does NOT reproduce — it proves the
# functional path + the guards + the AC2 exposure + the AC5 assertion
# deterministically. Workpad + gh I/O is stubbed by a fake `gh` on PATH
# (no GitHub access); `git push` targets an offline bare remote.
# Opt-in: set OVERMIND_E2E=1. Self-skips otherwise.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice51_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice51_e2e] $*"; }
fail() { echo "[slice51_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice51_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

START_EPOCH="$(date +%s)"

# Fake `gh`: `repo view` -> slug/branch; `issue view --json title` ->
# a title; `pr list --head` -> [] (no pre-existing PR); `pr create` ->
# log + emit a PR url, copying --body-file aside to $OVERMIND_PR_BODY
# for assertions; `api` -> persist+serve the Workpad. First on PATH.
# All calls logged to $OVERMIND_GH_LOG.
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
  echo "Phase 2a smoke harness + duplicate-dispatch guards"; exit 0
fi
if [[ "${1:-}" == "pr" && "${2:-}" == "list" ]]; then
  echo '[]'; exit 0
fi
if [[ "${1:-}" == "pr" && "${2:-}" == "create" ]]; then
  for ((k=1;k<=$#;k++)); do
    if [[ "${!k}" == "--body-file" ]]; then n=$((k+1)); cp "${!n}" "$OVERMIND_PR_BODY"; fi
  done
  echo "https://github.com/Ciscodefran/overmind/pull/951"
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
printf 'Issue 51: smoke harness + dispatch guards' > .overmind/pr/title.md
printf 'This PR implements the Phase 2a smoke harness + duplicate-dispatch guards.\n\nCloses #51.' > .overmind/pr/body.md
printf 'Issue 51: execute — worktree change + draft PR artifacts' > .overmind/pr/commit_message.md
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

jobs_count() {
  python3 - "$WORK/state.db" "$1" <<'PY'
import sqlite3, sys
c = sqlite3.connect(sys.argv[1])
print(c.execute("SELECT COUNT(*) FROM jobs WHERE issue_number=?", (int(sys.argv[2]),)).fetchone()[0])
PY
}

# ---------------------------------------------------------------------
# AC1/AC7 — the FULL chain: claim -> run-lane -> execute -> verify ->
# open-pr drives issue 51 to pr_opened with the composed Smoke Test.
# ---------------------------------------------------------------------
ISSUE=51
: > "$OVERMIND_WP_FILE"

log "claim-issue $ISSUE"
"$BIN" --config "$CFG" claim-issue "$ISSUE" --repo-path "$REPO" >/dev/null \
  || fail "claim-issue failed"

# AC2 on a progressing path: after claim the Workpad exposes the AC2
# status block (claim-time heartbeat is n/a).
grep -qF "**Workpad Liveness (AC2):**" "$OVERMIND_WP_FILE" \
  || fail "AC2 status block missing after claim: $(cat "$OVERMIND_WP_FILE")"
grep -qF -- "- current stage: \`plan\`" "$OVERMIND_WP_FILE" \
  || fail "AC2 current stage missing after claim"
grep -qF -- "- last heartbeat: \`n/a\`" "$OVERMIND_WP_FILE" \
  || fail "AC2 last-heartbeat n/a missing after claim"
grep -qF -- "- continue waiting: \`true\`" "$OVERMIND_WP_FILE" \
  || fail "AC2 continue-waiting missing after claim"
grep -qF -- "- human intervention needed: \`false\`" "$OVERMIND_WP_FILE" \
  || fail "AC2 human-intervention flag missing after claim"
ok "AC2 status block exposed on the progressing (claimed) path"

log "run-lane $ISSUE"
"$BIN" --config "$CFG" run-lane "$ISSUE" --repo-path "$REPO" >/dev/null \
  || fail "run-lane failed"
log "execute-issue $ISSUE"
"$BIN" --config "$CFG" execute-issue "$ISSUE" --repo-path "$REPO" >/dev/null \
  || fail "execute-issue failed"
log "verify-issue $ISSUE"
"$BIN" --config "$CFG" verify-issue "$ISSUE" --repo-path "$REPO" >/dev/null \
  || fail "verify-issue failed"
log "open-pr-issue $ISSUE"
OUT="$("$BIN" --config "$CFG" open-pr-issue "$ISSUE" --repo-path "$REPO")"
echo "$OUT" | grep -q "open-pr-issue $ISSUE: pr_opened (#951 https://github.com/Ciscodefran/overmind/pull/951)" \
  || fail "expected open-pr-issue pr_opened (#951 …), got: $OUT"
ok "AC1/AC7 full chain claim->run-lane->execute->verify->open-pr -> pr_opened"

# AC6: the #50-composed PR body has the `## Smoke Test` section + its
# minimum fields (this is the end-to-end evidence the slice PR reports).
test -s "$OVERMIND_PR_BODY" || fail "PR body file not captured"
grep -qF "## Smoke Test" "$OVERMIND_PR_BODY" || fail "PR body missing ## Smoke Test"
grep -qF -- "- issue number: 51" "$OVERMIND_PR_BODY" || fail "Smoke Test missing issue number"
grep -qF "OVERMIND_WORKFLOW.md@" "$OVERMIND_PR_BODY" || fail "Smoke Test missing workflow ref"
grep -qE "completion status: plan=success execute=success verify=success" "$OVERMIND_PR_BODY" \
  || fail "Smoke Test missing Plan->Execute->Verify completion status"
grep -qF "time-to-PR:" "$OVERMIND_PR_BODY" || fail "Smoke Test missing time-to-PR"
grep -qF "final workpad state: pr_opened" "$OVERMIND_PR_BODY" || fail "Smoke Test missing final workpad state"
grep -qF "Closes #51" "$OVERMIND_PR_BODY" || fail "PR body missing issue linkage Closes #51"
ok "AC6 composed PR body has the ## Smoke Test section + minimum fields"

# AC5: the post-pipeline durable JobRow carries the
# reconciliation-critical fields (the Phase-2c seed — Phase 2a only
# WRITES it; it never auto-recovers).
DB="$(python3 - "$WORK/state.db" <<'PY'
import sqlite3, sys
c = sqlite3.connect(sys.argv[1])
r = c.execute("SELECT state, stage, worktree_path, branch_name, stage_output_path, pr_number, pr_url, last_heartbeat_at FROM jobs WHERE issue_number=51 ORDER BY created_at DESC, rowid DESC LIMIT 1").fetchone()
print("\t".join("" if x is None else str(x) for x in r))
PY
)"
echo "$DB" | grep -q "pr_opened" || fail "AC5 durable state not pr_opened: $DB"
test -n "$(echo "$DB" | cut -f3)" || fail "AC5 worktree_path NULL (reconciliation seed incomplete): $DB"
test -n "$(echo "$DB" | cut -f4)" || fail "AC5 branch_name NULL: $DB"
test -n "$(echo "$DB" | cut -f5)" || fail "AC5 stage_output_path NULL: $DB"
test -n "$(echo "$DB" | cut -f6)" || fail "AC5 pr_number NULL: $DB"
test -n "$(echo "$DB" | cut -f7)" || fail "AC5 pr_url NULL: $DB"
test -n "$(echo "$DB" | cut -f8)" || fail "AC5 last_heartbeat_at NULL: $DB"
ok "AC5 post-pipeline JobRow carries the reconciliation-critical fields (Phase-2c seed)"

# AC2 on the pr_opened path: the Workpad body still exposes the AC2
# status block (current stage + a real heartbeat now).
grep -qF "**Workpad Liveness (AC2):**" "$OVERMIND_WP_FILE" \
  || fail "AC2 status block missing on pr_opened: $(cat "$OVERMIND_WP_FILE")"
grep -qF -- "- human intervention needed: \`false\`" "$OVERMIND_WP_FILE" \
  || fail "AC2 human-intervention flag missing on pr_opened"
grep -qE -- '- last heartbeat: `[^n]' "$OVERMIND_WP_FILE" \
  || fail "AC2 last heartbeat should be a real timestamp (not n/a) on pr_opened"
ok "AC2 status block exposed on the pr_opened path with a real heartbeat"

# ---------------------------------------------------------------------
# AC3 (active PR) — a SECOND claim-issue on the now-pr_opened issue is
# REJECTED by the read-only duplicate-dispatch guard and NO second Lane
# Claim is inserted.
# ---------------------------------------------------------------------
BEFORE="$(jobs_count "$ISSUE")"
set +e
"$BIN" --config "$CFG" claim-issue "$ISSUE" --repo-path "$REPO" 2> "$WORK/g_pr.txt"
RC=$?
set -e
test "$RC" -eq 2 || fail "AC3: second claim-issue on a pr_opened issue must exit 2, got $RC"
grep -q "not starting a new lane" "$WORK/g_pr.txt" \
  || fail "AC3: expected the loud guard message: $(cat "$WORK/g_pr.txt")"
grep -q "already has an active PR" "$WORK/g_pr.txt" \
  || fail "AC3: expected the active-PR rejection: $(cat "$WORK/g_pr.txt")"
grep -q "active_overmind_pr_exists" "$WORK/g_pr.txt" \
  || fail "AC3: expected the ActiveOvermindPrExists label: $(cat "$WORK/g_pr.txt")"
AFTER="$(jobs_count "$ISSUE")"
test "$BEFORE" = "$AFTER" \
  || fail "AC3: the guard must NOT insert a second Lane Claim ($BEFORE -> $AFTER)"
ok "AC3 second claim-issue on a pr_opened issue -> guard rejects, exit 2, NO second claim_job"

# ---------------------------------------------------------------------
# AC3 (pending/blocked Workpad) — a `blocked` prior attempt -> the
# guard rejects (a fresh issue claimed then forced blocked).
# ---------------------------------------------------------------------
BISSUE=701
"$BIN" --config "$CFG" claim-issue "$BISSUE" --repo-path "$REPO" >/dev/null \
  || fail "claim-issue $BISSUE failed"
python3 - "$WORK/state.db" "$BISSUE" <<'PY'
import sqlite3, sys
c = sqlite3.connect(sys.argv[1])
c.execute("UPDATE jobs SET state='blocked' WHERE issue_number=?", (int(sys.argv[2]),))
c.commit()
PY
BBEFORE="$(jobs_count "$BISSUE")"
set +e
"$BIN" --config "$CFG" claim-issue "$BISSUE" --repo-path "$REPO" 2> "$WORK/g_blk.txt"
RC=$?
set -e
test "$RC" -eq 2 || fail "AC3: claim-issue on a blocked issue must exit 2, got $RC"
grep -q "occupied Workpad (state: blocked)" "$WORK/g_blk.txt" \
  || fail "AC3: expected the occupied-Workpad blocked rejection: $(cat "$WORK/g_blk.txt")"
test "$BBEFORE" = "$(jobs_count "$BISSUE")" \
  || fail "AC3: the guard must NOT insert a second Lane Claim for the blocked issue"
ok "AC3 claim-issue on a blocked-Workpad issue -> guard rejects, exit 2, NO second claim_job"

# ---------------------------------------------------------------------
# AC4 (ambiguous prior attempt) — a `failed` prior `jobs.state` ->
# SurfaceAmbiguous (exit 2; the message names the ambiguous prior
# attempt; NO new lane).
# ---------------------------------------------------------------------
FISSUE=702
"$BIN" --config "$CFG" claim-issue "$FISSUE" --repo-path "$REPO" >/dev/null \
  || fail "claim-issue $FISSUE failed"
python3 - "$WORK/state.db" "$FISSUE" <<'PY'
import sqlite3, sys
c = sqlite3.connect(sys.argv[1])
c.execute("UPDATE jobs SET state='failed' WHERE issue_number=?", (int(sys.argv[2]),))
c.commit()
PY
FBEFORE="$(jobs_count "$FISSUE")"
set +e
"$BIN" --config "$CFG" claim-issue "$FISSUE" --repo-path "$REPO" 2> "$WORK/g_fail.txt"
RC=$?
set -e
test "$RC" -eq 2 || fail "AC4: claim-issue on a failed issue must exit 2, got $RC"
grep -q "ambiguous prior attempt (state: failed)" "$WORK/g_fail.txt" \
  || fail "AC4: expected the ambiguous-prior-attempt rejection naming failed: $(cat "$WORK/g_fail.txt")"
grep -q "surface it as failed/pending" "$WORK/g_fail.txt" \
  || fail "AC4: expected the surface-as-failed/pending guidance: $(cat "$WORK/g_fail.txt")"
test "$FBEFORE" = "$(jobs_count "$FISSUE")" \
  || fail "AC4: the guard must NOT start another lane for the failed issue"
ok "AC4 ambiguous failed prior attempt -> SurfaceAmbiguous, exit 2, NO new lane"

# AC1 budget sanity guard: the deterministic offline chain completes in
# SECONDS. We assert it stayed well under the 12-minute budget AS A
# SANITY CHECK ONLY. The TRUE 12-minute budget is a prepared-Ubuntu-
# host property (real gh, real agent runners, real dependency fetch)
# this offline harness deliberately does NOT reproduce — it proves the
# functional path + the guards + the AC2 exposure + AC5 deterministically.
ELAPSED=$(( $(date +%s) - START_EPOCH ))
test "$ELAPSED" -lt 720 \
  || fail "offline chain took ${ELAPSED}s (>= 12 min sanity bound — investigate)"
ok "wall-clock sanity: offline full chain completed in ${ELAPSED}s (< 12 min; true budget = prepared-host property)"

echo "[slice51_e2e] ALL OK"
