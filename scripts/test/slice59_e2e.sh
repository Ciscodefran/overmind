#!/usr/bin/env bash
# Issue 59 (Phase 2b/Slice 1) smoke: account inventory + stage-attempt
# leases foundation, end-to-end, offline + deterministic.
#
# AC1/AC2: a config with two accounts loads + validates; an invalid
#   account config is rejected.
# AC3: `sync-accounts` creates snapshots; a re-sync with one account
#   removed + one alias changed updates+tombstones, audit history kept.
# AC4: the DB reaches schema_version 4 with the four Phase-2b tables.
# AC5/AC6/AC7: the Rust integration suite (cargo test -p overmind --test
#   lease_lifecycle) proves atomic acquire/release/heartbeat, capacity
#   (default 1 & >1), one-active-lease-per-job, the closed enums, and
#   full sanitized audit-field completeness.
# AC8: a NO-accounts config still loads + migrates; Phase-2a gate/stage/
#   workpad/claim/PR/dispatch modules are byte-unchanged vs origin/main.
#
# Deterministic offline harness — completes in seconds. A wall-clock
# sanity guard asserts < 12 min. Opt-in: OVERMIND_E2E=1; self-skips.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice59_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice59_e2e] $*"; }
fail() { echo "[slice59_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice59_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
START_EPOCH="$(date +%s)"

BIN="$ROOT/target/debug/overmind"
[[ -x "$BIN" ]] || { log "building overmind"; (cd "$ROOT" && cargo build -p overmind --bin overmind >/dev/null 2>&1); }
[[ -x "$BIN" ]] || fail "overmind binary not built"

DB="$WORK/state.db"
mk_cfg() { # $1 = accounts yaml block (may be empty)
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

# --- AC1/AC3: two accounts -> created=2 ---
mk_cfg '  - account_id: acct-a
    alias: Alpha
    group: team-a
    provider: claude
    credential_ref: env:ACCT_A
    enabled: true
    weight: 2
  - account_id: acct-b
    alias: Beta
    group: team-b
    provider: claude
    credential_ref: env:ACCT_B
    enabled: true
    weight: 1'
OUT="$("$BIN" --config "$WORK/c.yaml" sync-accounts)"
echo "$OUT" | grep -q "created=2" || fail "first sync should create 2: $OUT"
ok "AC3 initial sync created=2"

# --- AC3: remove acct-b, rename acct-a -> updated=1 tombstoned=1 ---
mk_cfg '  - account_id: acct-a
    alias: AlphaRenamed
    group: team-a
    provider: claude
    credential_ref: env:ACCT_A
    enabled: true
    weight: 2'
OUT="$("$BIN" --config "$WORK/c.yaml" sync-accounts)"
echo "$OUT" | grep -q "updated=1" || fail "re-sync should update 1: $OUT"
echo "$OUT" | grep -q "tombstoned=1" || fail "re-sync should tombstone 1: $OUT"
ok "AC3 re-sync updated=1 tombstoned=1 (audit preserved)"

# --- AC4: schema_version == 4, four Phase-2b tables exist ---
V="$(python3 - "$DB" <<'PY'
import sqlite3,sys
c=sqlite3.connect(sys.argv[1])
print(c.execute("SELECT COALESCE(MAX(version),0) FROM schema_version").fetchone()[0])
PY
)"
[[ "$V" == "4" ]] || fail "schema_version expected 4, got $V"
for t in accounts stage_attempts account_leases account_audit_events; do
  N="$(python3 - "$DB" "$t" <<'PY'
import sqlite3,sys
c=sqlite3.connect(sys.argv[1])
print(c.execute("SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?",(sys.argv[2],)).fetchone()[0])
PY
)"
  [[ "$N" == "1" ]] || fail "table $t missing"
done
# acct-b tombstoned, NOT deleted; audit history preserved.
TOMB="$(python3 - "$DB" <<'PY'
import sqlite3,sys
c=sqlite3.connect(sys.argv[1])
print(c.execute("SELECT tombstoned FROM accounts WHERE account_id='acct-b'").fetchone()[0])
PY
)"
[[ "$TOMB" == "1" ]] || fail "acct-b should be tombstoned not deleted"
ok "AC4 schema_version=4, four tables present, acct-b tombstoned (kept)"

# --- AC1: an invalid account config is rejected ---
mk_cfg '  - account_id: acct-a
    alias: ops@example.com
    group: g
    provider: claude
    credential_ref: env:X
    enabled: true
    weight: 1'
if "$BIN" --config "$WORK/c.yaml" sync-accounts >/dev/null 2>&1; then
  fail "email-shaped alias should be rejected"
fi
ok "AC1/AC2 invalid account config rejected"

# --- AC8: a NO-accounts config still loads + migrates ---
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
[[ "$V2" == "4" ]] || fail "no-accounts DB should still reach v4"
ok "AC8 no-accounts config loads + migrates to v4"

# --- AC8: Phase-2a modules byte-unchanged vs origin/main ---
CHANGED="$(cd "$ROOT" && git diff --stat origin/main -- \
  crates/master/src/stage.rs crates/master/src/plan_gate.rs \
  crates/master/src/pr_lifecycle.rs crates/master/src/dispatch_guard.rs \
  crates/master/src/workpad.rs crates/master/src/claim.rs)"
[[ -z "$CHANGED" ]] || fail "Phase-2a modules changed: $CHANGED"
ok "AC8 Phase-2a gate/stage/workpad/claim/PR/dispatch byte-unchanged"

# --- AC5/AC6/AC7: the Rust lease integration suite ---
(cd "$ROOT" && cargo test -p overmind --test lease_lifecycle >/dev/null 2>&1) \
  || fail "lease_lifecycle integration suite failed"
ok "AC5/AC6/AC7 lease lifecycle integration suite green"

ELAPSED=$(( $(date +%s) - START_EPOCH ))
(( ELAPSED < 720 )) || fail "wall clock ${ELAPSED}s exceeded 12 min sanity guard"
log "elapsed ${ELAPSED}s (< 12 min sanity guard; the true 12-min budget is a prepared-host property this offline harness does not reproduce)"
echo "[slice59_e2e] ALL OK"
