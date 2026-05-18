#!/usr/bin/env bash
# Issue 61 (Phase 2b/Slice 3) smoke: account-selection policy + selection
# audit, end-to-end, offline + deterministic.
#
# AC1: the pure selector hard-filters BEFORE diversity/weighted-LRU
#   (`cargo test --lib account_selector_tests`, no live provider calls).
# AC2: a workflow `account_policy` carrying a credential-like / shape-
#   violating string is REJECTED at parse time
#   (`cargo test --lib account_policy_credential_like_is_rejected`).
# AC3: the weighted-LRU comparator is deterministic (pinned in the same
#   `account_selector_tests` closed-enum + determinism suite).
# AC4: the DB reaches schema_version=6 with the `account_selections`
#   table + the additive `accounts.last_selected_at` column (migration v6
#   appended; the v1–v5 tables all still present).
# AC5: `select-account --issue <i> --stage <s>` prints the sanitized
#   GitHub-facing summary (alias/group + aggregate counts, NO raw
#   account_id) and persists an `account_selections` row whose
#   `detail_ref` names ONLY the restricted 0600 file; no credential
#   marker appears in any column or in CLI stdout.
# AC6: typed-mapping satisfied (`SelectionOutcome::NoEligibleAllCooldown`
#   vs `NoEligibleBlocked{NoSelectionReason}`); the ACTUAL Workpad
#   pending/blocked WRITE is #62/#64 — flagged in D9/Framing 1, NOT a
#   silent cut (MINOR-5).  (No e2e step asserts a Workpad write here.)
# AC7: a Phase-2a single-account config with NO `account_policy` /
#   `accounts` block still loads + migrates to v6.
# D10: Phase-2a gate/stage/workpad/claim/PR/dispatch/lane are byte-
#   unchanged vs origin/main; #59/#60 accounts.rs + token_classifier.rs
#   are frozen byte-for-byte.
#
# Deterministic offline harness — completes in seconds. A wall-clock
# sanity guard asserts < 12 min. Opt-in: OVERMIND_E2E=1; self-skips.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice61_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice61_e2e] $*"; }
fail() { echo "[slice61_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice61_e2e] OK: $*"; }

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

# --- AC4 bootstrap: sync TWO enabled accounts so the DB + rows exist ---
mk_cfg '  - account_id: acct-61a
    alias: Pool61A
    group: team-61a
    provider: claude
    credential_ref: env:ACCT_61A
    enabled: true
    weight: 1
  - account_id: acct-61b
    alias: Pool61B
    group: team-61b
    provider: claude
    credential_ref: env:ACCT_61B
    enabled: true
    weight: 1'
OUT="$("$BIN" --config "$WORK/c.yaml" sync-accounts)"
echo "$OUT" | grep -q "created=2" || fail "initial sync should create 2: $OUT"
ok "bootstrap sync-accounts created=2"

# --- AC4: schema_version == 6, account_selections + last_selected_at ---
V="$(python3 - "$DB" <<'PY'
import sqlite3,sys
c=sqlite3.connect(sys.argv[1])
print(c.execute("SELECT COALESCE(MAX(version),0) FROM schema_version").fetchone()[0])
PY
)"
[[ "$V" == "6" ]] || fail "schema_version expected 6, got $V"
N_SEL="$(python3 - "$DB" <<'PY'
import sqlite3,sys
c=sqlite3.connect(sys.argv[1])
print(c.execute("SELECT count(*) FROM sqlite_master WHERE type='table' AND name='account_selections'").fetchone()[0])
PY
)"
[[ "$N_SEL" == "1" ]] || fail "account_selections table missing"
N_LSA="$(python3 - "$DB" <<'PY'
import sqlite3,sys
c=sqlite3.connect(sys.argv[1])
print(c.execute("SELECT count(*) FROM pragma_table_info('accounts') WHERE name='last_selected_at'").fetchone()[0])
PY
)"
[[ "$N_LSA" == "1" ]] || fail "accounts.last_selected_at column missing"
for t in accounts stage_attempts account_leases account_audit_events account_cooldowns; do
  NT="$(python3 - "$DB" "$t" <<'PY'
import sqlite3,sys
c=sqlite3.connect(sys.argv[1])
print(c.execute("SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?",(sys.argv[2],)).fetchone()[0])
PY
)"
  [[ "$NT" == "1" ]] || fail "v1-v5 table $t missing"
done
ok "AC4 schema_version=6, account_selections + last_selected_at present, v1-v5 tables intact"

# --- AC1/AC3: pure selector closed-enum + hard-filter + determinism ---
if ! ( cd "$ROOT" && cargo test -p overmind --lib account_selector_tests >/dev/null 2>&1 ); then
  fail "account_selector_tests failed"
fi
ok "AC1/AC3 account_selector_tests green (hard-filter-before-diversity/LRU + deterministic comparator)"

# --- AC4/AC5: selection-audit integration lifecycle ---
if ! ( cd "$ROOT" && cargo test -p overmind --test selection_lifecycle >/dev/null 2>&1 ); then
  fail "selection_lifecycle integration suite failed"
fi
ok "AC4/AC5 selection_lifecycle integration suite green"

# --- AC2: a credential-like workflow account_policy is REJECTED ---
# Materialize the offending manifest for the record (the invariant itself
# is unit-tested; this proves AC2 enforcement is wired + green).
cat > "$WORK/wf_cred.md" <<'MANIFEST'
---
version: 1
account_policy:
  provider_allow: ["sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"]
stages:
  - id: plan
    runner: shell
    command: "true"
  - id: execute
    runner: claude
    prompt_template: "do {{ issue_number }}"
  - id: verify
    runner: shell
    command: "cargo test"
---
# docs
MANIFEST
[[ -f "$WORK/wf_cred.md" ]] || fail "AC2 manifest fixture not written"
if ! ( cd "$ROOT" && cargo test -p overmind --lib account_policy_credential_like_is_rejected >/dev/null 2>&1 ); then
  fail "AC2 credential rejection not enforced"
fi
ok "AC2 credential-like workflow account_policy rejected at parse time"

# --- AC5/AC4: select-account + restricted detail + no-leak ---
# select-account must exit 0; capture stdout for the shape assertions.
if ! SEL_OUT="$("$BIN" --config "$WORK/c.yaml" select-account --issue 61 --stage execute)"; then
  fail "select-account exited non-zero: $SEL_OUT"
fi
echo "$SEL_OUT" | grep -q 'selected=' || fail "summary missing selected=: $SEL_OUT"
echo "$SEL_OUT" | grep -q 'policy=' || fail "summary missing policy=: $SEL_OUT"
echo "$SEL_OUT" | grep -q 'eligible=' || fail "summary missing eligible=: $SEL_OUT"
echo "$SEL_OUT" | grep -q 'diversity=' || fail "summary missing diversity=: $SEL_OUT"
if grep -q 'acct-61a' <<<"$SEL_OUT"; then fail "summary leaked raw account_id acct-61a: $SEL_OUT"; fi
if grep -q 'acct-61b' <<<"$SEL_OUT"; then fail "summary leaked raw account_id acct-61b: $SEL_OUT"; fi
ok "AC5 select-account printed sanitized summary, no raw account_id in stdout"

# AC5/AC4: an account_selections row exists with a restricted detail_ref.
DREF="$(python3 - "$DB" <<'PY'
import sqlite3,sys
c=sqlite3.connect(sys.argv[1])
r=c.execute("SELECT detail_ref FROM account_selections WHERE detail_ref LIKE 'selection-%.txt'").fetchone()
print(r[0] if r else "")
PY
)"
[[ -n "$DREF" ]] || fail "no account_selections row with a selection-%.txt detail_ref"
ok "AC4 account_selections row persisted with restricted detail_ref=$DREF"

# AC5/D8: no credential-like marker in ANY account_selections column.
COL_CHECK="$(python3 - "$DB" <<'PY'
import sqlite3,sys
c=sqlite3.connect(sys.argv[1])
rows=c.execute("SELECT * FROM account_selections").fetchall()
leak=False
for row in rows:
    for col in row:
        if col and "sk-ant-api03-" in str(col):
            leak=True
print("LEAK" if leak else "CLEAN")
PY
)"
[[ "$COL_CHECK" == "CLEAN" ]] || fail "credential-like marker found in account_selections column (D8 violation)"
ok "AC5/D8 credential marker absent from all account_selections columns"

# AC4/D8: the restricted detail file exists under <db-dir>/restricted/
# and is mode 0600 (the #60 evidence-file check, adapted glob).
RESTRICTED_DIR="$WORK/restricted"
DETAIL_FILE="$RESTRICTED_DIR/$DREF"
[[ -f "$DETAIL_FILE" ]] || fail "restricted detail file missing: $DETAIL_FILE"
FILE_MODE="$(python3 - "$DETAIL_FILE" <<'PY'
import os,sys,stat
m=stat.S_IMODE(os.stat(sys.argv[1]).st_mode)
print(oct(m))
PY
)"
[[ "$FILE_MODE" == "0o600" ]] || fail "restricted detail file mode expected 0o600, got $FILE_MODE"
ok "AC4/D8 restricted selection-*.txt detail file exists at 0600"

# --- AC7: a no-accounts / no-policy config still migrates to v6 ---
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
[[ "$V2" == "6" ]] || fail "no-accounts/no-policy DB should still reach v6, got $V2"
ok "AC7 Phase-2a no-account_policy config loads + migrates to v6"

# --- D10: Phase-2a + #59/#60 freeze ---
CHANGED="$(git -C "$ROOT" diff --stat origin/main -- \
  crates/master/src/stage.rs crates/master/src/plan_gate.rs \
  crates/master/src/pr_lifecycle.rs crates/master/src/dispatch_guard.rs \
  crates/master/src/workpad.rs crates/master/src/claim.rs \
  crates/master/src/lane.rs)"
[[ -z "$CHANGED" ]] || fail "Phase-2a modules changed: $CHANGED"
ok "D10 Phase-2a gate/stage/workpad/claim/PR/dispatch/lane byte-unchanged"

ACCTS="$(git -C "$ROOT" diff origin/main -- \
  crates/master/src/accounts.rs crates/master/src/token_classifier.rs)"
[[ -z "$ACCTS" ]] || fail "#59/#60 accounts.rs/token_classifier.rs changed: $ACCTS"
ok "D10 #59/#60 accounts.rs + token_classifier.rs byte-unchanged"

ELAPSED=$(( $(date +%s) - START_EPOCH ))
(( ELAPSED < 720 )) || fail "wall clock ${ELAPSED}s exceeded 12 min sanity guard"
log "elapsed ${ELAPSED}s (< 12 min sanity guard)"
echo "[slice61_e2e] ALL OK"
