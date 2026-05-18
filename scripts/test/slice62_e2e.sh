#!/usr/bin/env bash
# Issue 62 (Phase 2b/Slice 4) smoke: parallel dispatch queue, offline +
# deterministic.
#
# AC1: deterministic eval; the number of starts is bounded by lease +
#   lane capacity (a fixed `now` ⇒ a fixed plan; `started` ≤ the enabled-
#   worker lane capacity, here max_lanes=2).
# AC2: concurrent jobs are fine, but a SINGLE job never gets overlapping
#   stage attempts — a 2nd `dispatch-once` is idempotent (the already-
#   leased jobs are excluded; NO new leases).
# AC3: the planner excludes active / PR / occupied / ambiguous candidates
#   (frozen `classify_dispatch` + `job_has_active_lease`); proven here by
#   the idempotent 2nd run (active-leased jobs ⇒ no re-start).
# AC4: a resumable older attempt is preferred over a brand-new one
#   (Tier-A before Tier-B in `plan_dispatch`; unit + integration tested in
#   `dispatch_once_ac4_resumable_preferred_over_new`). The e2e proves the
#   durable parallel-start + the idempotent exclusion.
# AC5: fake-runner smoke — an offline `dispatch-once` (a fake `gh` on
#   PATH, NO live provider) produces REAL leases / stage_attempts /
#   selections. #62 does NOT run stage containers — #63 (Framing 1,
#   documented, not a silent cut).
# AC6: each started candidate records a lease + a stage_attempt + a
#   selection-audit row (asserted by DB row counts).
# AC7: bounded GitHub — exactly ONE `gh issue list` per dispatch-once
#   (unit/integration-tested in `dispatch_once_bounded_github`); an
#   ambiguous candidate fails closed. No raw account_id leaks to stdout.
# D10: Phase-2a (gate/stage/workpad/claim/PR/dispatch_guard/lane) +
#   #59/#60/#61 (accounts/token_classifier/account_selector/workflow/
#   config) are byte-frozen vs origin/main; state.rs is additive read-only
#   (NO migration; schema_version stays 6).
#
# Deterministic offline harness — completes in seconds. A wall-clock
# sanity guard asserts < 12 min. Opt-in: OVERMIND_E2E=1; self-skips.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice62_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice62_e2e] $*"; }
fail() { echo "[slice62_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice62_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
START_EPOCH="$(date +%s)"

BIN="$ROOT/target/debug/overmind"
[[ -x "$BIN" ]] || { log "building overmind"; (cd "$ROOT" && cargo build -p overmind --bin overmind >/dev/null 2>&1); }
[[ -x "$BIN" ]] || fail "overmind binary not built"

# --- Fake `gh` on PATH: answers BOTH calls dispatch-once makes ---
# 1. `gh repo view --json nameWithOwner -q .nameWithOwner` (slug resolve)
# 2. `gh issue list -R <slug> --label ready-for-agent ... --jq .[].number`
# (the fake ignores cwd; --repo-path just has to exist).
mkdir -p "$WORK/bin"
cat > "$WORK/bin/gh" <<'GH'
#!/usr/bin/env bash
set -euo pipefail
if [[ "${1:-}" == "repo" && "${2:-}" == "view" ]]; then
  echo "Ciscodefran/overmind"
  exit 0
fi
if [[ "${1:-}" == "issue" && "${2:-}" == "list" ]]; then
  printf '%s\n%s\n' 601 602
  exit 0
fi
exit 0
GH
chmod +x "$WORK/bin/gh"
export PATH="$WORK/bin:$PATH"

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
    max_lanes: 2
    enabled: true
${1:+accounts:
$1}
YAML
}

REPO="$WORK/repo"
mkdir -p "$REPO"

# --- Bootstrap: sync TWO enabled, equally-weighted accounts ---
# Determinism rationale (AC1 "deterministic eval" + AC2 "concurrent jobs"):
# the PURE `plan_dispatch` models intra-round per-account lease-slot
# consumption — each emitted `Start` decrements the SELECTED account's
# working `active_lease_count`, so the NEXT same-round candidate's #61
# `select_account` sees that account `LeaseCapacitySaturated` (the hard
# filter) and is forced onto the OTHER eligible account (#62 D6/EXEC-D5
# fix). With TWO equally-weighted, never-selected accounts (each default
# `max_concurrent_leases`) the two ready issues (601/602) therefore Start
# on the TWO DISTINCT accounts DETERMINISTICALLY — the genuine AC1/AC2
# multi-account parallel demonstration. (Pre-fix the static pre-round
# snapshot let the per-issue seeded-hash tiebreak re-pick ONE account for
# both issues for some wall-clock `now`, wasting the 2nd free account +
# making `started` nondeterministic; that is now FIXED, not masked.)
mk_cfg '  - account_id: acct-62a
    alias: Pool62A
    group: team-62a
    provider: claude
    credential_ref: env:ACCT_62A
    enabled: true
    weight: 1
  - account_id: acct-62b
    alias: Pool62B
    group: team-62b
    provider: claude
    credential_ref: env:ACCT_62B
    enabled: true
    weight: 1'
OUT="$("$BIN" --config "$WORK/c.yaml" sync-accounts)"
echo "$OUT" | grep -q "created=2" || fail "initial sync should create 2: $OUT"
ok "bootstrap sync-accounts created=2 (two equally-weighted accounts)"

# --- AC4/no-migration: schema_version == 6, v6 tables + last_selected_at ---
V="$(python3 - "$DB" <<'PY'
import sqlite3,sys
c=sqlite3.connect(sys.argv[1])
print(c.execute("SELECT COALESCE(MAX(version),0) FROM schema_version").fetchone()[0])
PY
)"
[[ "$V" == "6" ]] || fail "schema_version expected 6 (no migration in #62), got $V"
for t in account_leases stage_attempts account_selections accounts account_audit_events account_cooldowns; do
  NT="$(python3 - "$DB" "$t" <<'PY'
import sqlite3,sys
c=sqlite3.connect(sys.argv[1])
print(c.execute("SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?",(sys.argv[2],)).fetchone()[0])
PY
)"
  [[ "$NT" == "1" ]] || fail "v6 table $t missing"
done
N_LSA="$(python3 - "$DB" <<'PY'
import sqlite3,sys
c=sqlite3.connect(sys.argv[1])
print(c.execute("SELECT count(*) FROM pragma_table_info('accounts') WHERE name='last_selected_at'").fetchone()[0])
PY
)"
[[ "$N_LSA" == "1" ]] || fail "accounts.last_selected_at column missing"
ok "AC4 schema_version=6 (no migration), v6 tables + last_selected_at present"

# --- AC1/AC6/AC5: offline dispatch-once produces real durable rows ---
if ! D1="$("$BIN" --config "$WORK/c.yaml" dispatch-once --repo-path "$REPO" 2>&1)"; then
  fail "dispatch-once exited non-zero: $D1"
fi
echo "$D1" | grep -q 'started=' || fail "summary missing started=: $D1"
echo "$D1" | grep -q 'queued=' || fail "summary missing queued=: $D1"
echo "$D1" | grep -q 'lane_capacity=' || fail "summary missing lane_capacity=: $D1"
# AC1/AC2: deterministic eval — both ready issues (601/602) Start in
# parallel, bounded by lane_capacity=2; the intra-round per-account
# lease-slot consumption (#62 D6/EXEC-D5) forces them onto the TWO
# DISTINCT accounts deterministically (no queueing).
echo "$D1" | grep -q 'started=2' || fail "AC1 expected started=2 (deterministic): $D1"
echo "$D1" | grep -q 'lane_capacity=2' || fail "AC1 expected lane_capacity=2: $D1"
echo "$D1" | grep -q 'queued=0' || fail "AC1 capacity sufficient, expected queued=0: $D1"
if grep -qE 'acct-62a|acct-62b' <<<"$D1"; then fail "summary leaked raw account_id: $D1"; fi
ok "AC1/AC2/AC5 dispatch-once deterministic started=2, sanitized summary, no raw account_id"

# AC6: each ready issue (601/602) ⇒ a started stage attempt ⇒ 1 lease +
# 1 stage_attempt + 1 selection-audit row; AC1/AC2: the 2 active leases
# are on the 2 DISTINCT accounts (count(DISTINCT account_id)==2).
NL="$(python3 - "$DB" <<'PY'
import sqlite3,sys
c=sqlite3.connect(sys.argv[1])
print(c.execute("SELECT count(*) FROM account_leases WHERE released_at IS NULL").fetchone()[0])
PY
)"
NLD="$(python3 - "$DB" <<'PY'
import sqlite3,sys
c=sqlite3.connect(sys.argv[1])
print(c.execute("SELECT count(DISTINCT account_id) FROM account_leases WHERE released_at IS NULL").fetchone()[0])
PY
)"
NS="$(python3 - "$DB" <<'PY'
import sqlite3,sys
c=sqlite3.connect(sys.argv[1])
print(c.execute("SELECT count(*) FROM stage_attempts").fetchone()[0])
PY
)"
NSEL="$(python3 - "$DB" <<'PY'
import sqlite3,sys
c=sqlite3.connect(sys.argv[1])
print(c.execute("SELECT count(*) FROM account_selections WHERE outcome_kind='selected'").fetchone()[0])
PY
)"
[[ "$NL" == "2" ]] || fail "AC6 expected 2 active leases, got $NL"
[[ "$NLD" == "2" ]] || fail "AC1/AC2 expected 2 leases on 2 DISTINCT accounts, got distinct=$NLD"
[[ "$NS" == "2" ]] || fail "AC6 expected 2 stage_attempts, got $NS"
[[ "$NSEL" == "2" ]] || fail "AC6 expected 2 selected selection-audit rows, got $NSEL"
ok "AC6 2 leases (on 2 DISTINCT accounts) + 2 stage_attempts + 2 selection-audit rows"

# --- AC2/AC3: a 2nd dispatch-once is idempotent (active-leased jobs
# excluded; the SINGLE-job no-overlapping-attempts invariant) ---
if ! D2="$("$BIN" --config "$WORK/c.yaml" dispatch-once --repo-path "$REPO" 2>&1)"; then
  fail "2nd dispatch-once non-zero: $D2"
fi
echo "$D2" | grep -q 'started=0' || fail "2nd dispatch-once must start nothing (active-leased jobs): $D2"
NL2="$(python3 - "$DB" <<'PY'
import sqlite3,sys
c=sqlite3.connect(sys.argv[1])
print(c.execute("SELECT count(*) FROM account_leases WHERE released_at IS NULL").fetchone()[0])
PY
)"
[[ "$NL2" == "2" ]] || fail "AC2/AC3 2nd run must NOT add leases (still 2), got $NL2"
ok "AC2/AC3 2nd dispatch-once idempotent (active-leased jobs excluded, no new leases)"

# AC7: the single-`gh issue list` boundedness + ambiguous-fail-closed are
# unit/integration-tested in `dispatch_lifecycle::dispatch_once_bounded_github`
# (no extra e2e step needed); no-leak in stdout is covered above.

# --- D10: Phase-2a + #59/#60/#61 freeze; state.rs additive-only ---
CHANGED="$(git -C "$ROOT" diff --stat origin/main -- \
  crates/master/src/stage.rs crates/master/src/plan_gate.rs \
  crates/master/src/pr_lifecycle.rs crates/master/src/dispatch_guard.rs \
  crates/master/src/workpad.rs crates/master/src/claim.rs \
  crates/master/src/lane.rs)"
[[ -z "$CHANGED" ]] || fail "Phase-2a modules changed: $CHANGED"
ok "D10 Phase-2a byte-unchanged"

FROZEN="$(git -C "$ROOT" diff origin/main -- \
  crates/master/src/accounts.rs crates/master/src/token_classifier.rs \
  crates/master/src/account_selector.rs crates/master/src/workflow.rs \
  crates/master/src/config.rs)"
[[ -z "$FROZEN" ]] || fail "#59/#60/#61 frozen modules changed: $FROZEN"
ok "D10 #59/#60/#61 accounts/token_classifier/account_selector/workflow/config byte-unchanged"

STMIG="$(git -C "$ROOT" diff origin/main -- crates/master/src/state.rs \
  | grep -E 'MIGRATIONS|fn run_migrations|ALTER TABLE|CREATE TABLE|CREATE INDEX' || true)"
[[ -z "$STMIG" ]] || fail "state.rs has a migration/schema hunk (#62 must be additive read-only): $STMIG"
ok "D10 state.rs additive-only (no migration; schema_version 6)"

ELAPSED=$(( $(date +%s) - START_EPOCH ))
(( ELAPSED < 720 )) || fail "wall clock ${ELAPSED}s exceeded 12 min sanity guard"
log "elapsed ${ELAPSED}s (< 12 min sanity guard)"
echo "[slice62_e2e] ALL OK"
