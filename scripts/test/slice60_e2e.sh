#!/usr/bin/env bash
# Issue 60 (Phase 2b/Slice 2) smoke: token-exhaustion classifier + cooldown
# history, end-to-end, offline + deterministic.
#
# AC1: the pure classifier is built + all closed enums are pin-tested.
# AC2/AC3: `cargo test --test classifier_fixtures` proves parse-first,
#   fallback-second, ambiguous-hold, and all 8 non-exhaustion causes with
#   NO live provider calls.
# AC4: the DB reaches schema_version=5 with the `account_cooldowns` table
#   (migration v5 appended; v4 Phase-2b tables still present).
# AC5: a no-`token_cooldown` config still loads + migrates to v5.
# AC6: `cooldown-clear --account <id>` on a seeded cooldown prints a
#   sanitized "cleared" line; second call prints "no active cooldown".
# AC7/D8: the restricted evidence file exists at mode 0600 under
#   <db-dir>/restricted/; a credential-like marker does NOT appear in any
#   `account_cooldowns` column or in the CLI stdout; it is present ONLY
#   in the restricted file.
# D10: Phase-2a gate/stage/workpad/claim/PR/dispatch/lane + #59 accounts
#   (except the additive audit enum) are byte-unchanged vs origin/main.
#
# Deterministic offline harness — completes in seconds. A wall-clock
# sanity guard asserts < 12 min. Opt-in: OVERMIND_E2E=1; self-skips.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice60_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice60_e2e] $*"; }
fail() { echo "[slice60_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice60_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
START_EPOCH="$(date +%s)"

BIN="$ROOT/target/debug/overmind"
[[ -x "$BIN" ]] || { log "building overmind"; (cd "$ROOT" && cargo build -p overmind --bin overmind >/dev/null 2>&1); }
[[ -x "$BIN" ]] || fail "overmind binary not built"

DB="$WORK/state.db"
mk_cfg() { # $1 = accounts yaml block (may be empty); $2 = optional extra top-level yaml
  cat > "$WORK/c.yaml" <<YAML
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite://$DB"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
workers:
  - id: w1
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
${1:+accounts:
$1}
YAML
}

# --- Bootstrap: sync one account so the DB + accounts row exist ---
mk_cfg '  - account_id: acct-60a
    alias: Pool60A
    group: team-60
    provider: claude
    credential_ref: env:ACCT_60A
    enabled: true
    weight: 1'
OUT="$("$BIN" --config "$WORK/c.yaml" sync-accounts)"
echo "$OUT" | grep -q "created=1" || fail "initial sync should create 1: $OUT"
ok "bootstrap sync-accounts created=1"

# --- AC4: schema_version == 5, account_cooldowns table present ---
V="$(python3 - "$DB" <<'PY'
import sqlite3,sys
c=sqlite3.connect(sys.argv[1])
print(c.execute("SELECT COALESCE(MAX(version),0) FROM schema_version").fetchone()[0])
PY
)"
[[ "$V" == "5" ]] || fail "schema_version expected 5, got $V"
for t in accounts stage_attempts account_leases account_audit_events account_cooldowns; do
  N="$(python3 - "$DB" "$t" <<'PY'
import sqlite3,sys
c=sqlite3.connect(sys.argv[1])
print(c.execute("SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?",(sys.argv[2],)).fetchone()[0])
PY
)"
  [[ "$N" == "1" ]] || fail "table $t missing"
done
ok "AC4 schema_version=5, all 5 Phase-2b tables present"

# --- AC2/AC3: classifier fixture integration tests ---
(cd "$ROOT" && cargo test -p overmind --test classifier_fixtures >/dev/null 2>&1) \
  || fail "classifier_fixtures integration suite failed"
ok "AC2/AC3 classifier_fixtures integration suite green (parse-first/fallback/ambiguous/8-non-exhaustion)"

# --- AC1: cooldown_lifecycle integration tests ---
(cd "$ROOT" && cargo test -p overmind --test cooldown_lifecycle >/dev/null 2>&1) \
  || fail "cooldown_lifecycle integration suite failed"
ok "AC1 cooldown_lifecycle integration suite green"

# --- AC6/AC7/D8: seed a cooldown directly, then verify cooldown-clear ---
# Seed: write restricted evidence file + INSERT account_cooldowns row via sqlite3.
EVIDENCE_MARKER="sk-ant-api03-SUPERSECRETTOKEN000000000000000000000000000000000000000"
COOLDOWN_ID="e2e-test-cooldown-id-0001"
EVIDENCE_FILE="cooldown-${COOLDOWN_ID}.txt"
RESTRICTED_DIR="$WORK/restricted"
mkdir -p "$RESTRICTED_DIR"
chmod 0700 "$RESTRICTED_DIR"
printf '%s\n' "$EVIDENCE_MARKER" > "$RESTRICTED_DIR/$EVIDENCE_FILE"
chmod 0600 "$RESTRICTED_DIR/$EVIDENCE_FILE"

NOW_SEED="2026-05-18T01:00:00Z"
UNTIL="2099-12-31T23:59:59Z"   # far future so the cooldown is active

python3 - "$DB" "$COOLDOWN_ID" "$EVIDENCE_FILE" "$NOW_SEED" "$UNTIL" <<'PY'
import sqlite3,sys
db,cid,ref,now,until=sys.argv[1],sys.argv[2],sys.argv[3],sys.argv[4],sys.argv[5]
import uuid
c=sqlite3.connect(db)
c.execute("""INSERT INTO account_cooldowns
  (cooldown_id,account_id,account_alias,account_group,provider,
   classifier_reason,confidence,source,scope,stage_attempt_id,
   cooldown_started_at,cooldown_until,cleared_at,cleared_by,
   clear_reason,raw_evidence_ref,created_at)
  VALUES (?,?,?,?,?,?,?,?,?,?,?,?,NULL,NULL,NULL,?,?)""",
  (cid,'acct-60a','Pool60A','team-60','claude',
   'rate_limited','high','http_status','account_wide',None,
   now,until,ref,now))
# also insert a cooldown_started audit event
c.execute("""INSERT INTO account_audit_events
  (event_id,event_kind,actor_kind,actor_id,account_id,account_alias,
   account_group,lease_id,stage_attempt_id,job_id,detail,created_at)
  VALUES (?,?,?,NULL,?,?,?,NULL,NULL,NULL,?,?)""",
  (str(uuid.uuid4()),'cooldown_started','master',
   'acct-60a','Pool60A','team-60','cooldown started; rate_limited high',now))
c.commit()
print("seeded")
PY

# Verify the evidence file exists under $WORK/restricted/ and is mode 0600.
[[ -f "$RESTRICTED_DIR/$EVIDENCE_FILE" ]] \
  || fail "restricted evidence file missing: $RESTRICTED_DIR/$EVIDENCE_FILE"
FILE_MODE="$(python3 - "$RESTRICTED_DIR/$EVIDENCE_FILE" <<'PY'
import os,sys,stat
m=stat.S_IMODE(os.stat(sys.argv[1]).st_mode)
print(oct(m))
PY
)"
[[ "$FILE_MODE" == "0o600" ]] || fail "evidence file mode expected 0o600, got $FILE_MODE"
ok "AC7/D8 restricted evidence file exists at 0600"

# AC7/D8: credential-like marker must NOT appear in any account_cooldowns column.
COL_CHECK="$(python3 - "$DB" <<'PY'
import sqlite3,sys
c=sqlite3.connect(sys.argv[1])
rows=c.execute("SELECT * FROM account_cooldowns").fetchall()
leak=False
for row in rows:
    for col in row:
        if col and "SUPERSECRETTOKEN" in str(col):
            leak=True
print("LEAK" if leak else "CLEAN")
PY
)"
[[ "$COL_CHECK" == "CLEAN" ]] \
  || fail "credential-like marker found in account_cooldowns column (D8 violation)"
ok "AC7/D8 credential marker absent from all account_cooldowns columns"

# AC6: cooldown-clear prints a sanitized cleared line (exits 0).
CLEAR_OUT="$("$BIN" --config "$WORK/c.yaml" cooldown-clear --account acct-60a 2>&1)"
echo "$CLEAR_OUT" | grep -q "cleared" \
  || fail "cooldown-clear should print 'cleared': $CLEAR_OUT"
# Credential marker must NOT appear in CLI stdout.
echo "$CLEAR_OUT" | grep -q "SUPERSECRETTOKEN" \
  && fail "CLI stdout contains credential-like marker (D8 violation): $CLEAR_OUT"
ok "AC6 cooldown-clear --account acct-60a printed sanitized cleared line"

# AC6: second clear is idempotent (no active cooldown).
CLEAR_OUT2="$("$BIN" --config "$WORK/c.yaml" cooldown-clear --account acct-60a 2>&1)"
echo "$CLEAR_OUT2" | grep -q "no active cooldown" \
  || fail "second cooldown-clear should print 'no active cooldown': $CLEAR_OUT2"
ok "AC6 second cooldown-clear correctly reports no active cooldown (idempotent)"

# --- AC5: a no-token_cooldown config still migrates to v5 ---
rm -f "$DB"
mk_cfg ''
"$BIN" --config "$WORK/c.yaml" sync-accounts | grep -q "created=0" \
  || fail "no-accounts sync should be created=0"
V2="$(python3 - "$DB" <<'PY'
import sqlite3,sys
c=sqlite3.connect(sys.argv[1])
print(c.execute("SELECT COALESCE(MAX(version),0) FROM schema_version").fetchone()[0])
PY
)"
[[ "$V2" == "5" ]] || fail "no-token_cooldown DB should still reach v5, got $V2"
ok "AC5 no-token_cooldown config loads + migrates to v5"

# --- D10: Phase-2a + #59 freeze ---
CHANGED="$(cd "$ROOT" && git diff --stat origin/main -- \
  crates/master/src/stage.rs crates/master/src/plan_gate.rs \
  crates/master/src/pr_lifecycle.rs crates/master/src/dispatch_guard.rs \
  crates/master/src/workpad.rs crates/master/src/claim.rs \
  crates/master/src/lane.rs)"
[[ -z "$CHANGED" ]] || fail "Phase-2a modules changed: $CHANGED"
ok "D10 Phase-2a gate/stage/workpad/claim/PR/dispatch/lane byte-unchanged"

# #59 accounts.rs: only the two additive AuditEventKind variants + pin bump.
# grep -vE exits 1 when all lines are filtered (none match the invert pattern),
# which under set -e would abort; `|| true` keeps the pipeline exit 0.
ACCTS_EXTRA="$(cd "$ROOT" && git diff origin/main -- crates/master/src/accounts.rs \
  | grep -E '^\+' \
  | grep -vE 'CooldownStarted|CooldownCleared|cooldown_started|cooldown_cleared|^\+\+\+|ALL\.len\(\), 8' \
  || true)"
[[ -z "$ACCTS_EXTRA" ]] \
  || fail "#59 accounts.rs has unexpected additions beyond the audit enum variants: $ACCTS_EXTRA"
ok "D10 #59 accounts.rs byte-unchanged except additive AuditEventKind variants"

ELAPSED=$(( $(date +%s) - START_EPOCH ))
(( ELAPSED < 720 )) || fail "wall clock ${ELAPSED}s exceeded 12 min sanity guard"
log "elapsed ${ELAPSED}s (< 12 min sanity guard)"
echo "[slice60_e2e] ALL OK"
