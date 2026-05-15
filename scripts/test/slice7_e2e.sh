#!/usr/bin/env bash
# scripts/test/slice7_e2e.sh — Slice 7 e2e harness.
#
# Opt-in via OVERMIND_E2E=1. Requires:
#   - root (uses systemctl)
#   - install.sh already run on this host (slice 1–6 prereqs)
#   - a rabbitmq-server reachable on amqp://localhost:5672
#   - an `overmind` + `overmind-worker` build available on $PATH
#
# Per [[feedback_test_scripts_use_overmind_user]], every overmind call
# runs as the overmind user via sudo -u.
# shellcheck disable=SC2317,SC2329
set -Eeuo pipefail
shopt -s inherit_errexit
IFS=$'\n\t'

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "[slice7-e2e] OVERMIND_E2E=1 not set — skipping (use 'OVERMIND_E2E=1 sudo ./slice7_e2e.sh')"
  exit 0
fi

CONFIG=${OVERMIND_CONFIG:-/etc/overmind/config.yaml}
WORKER_ID="${WORKER_ID:-slice7-w01}"
HB_INT="${OVERMIND_HEARTBEAT_INTERVAL_SECS:-3}"
STATE_DB=$(awk -F\" '/database_url:/ {gsub(/sqlite:\/\//,"",$2); print $2}' "$CONFIG")

log()  { printf '[slice7-e2e] %s\n' "$*" >&2; }

assert() {
  local what="$1" cond="$2"
  if eval "$cond"; then
    log "PASS  $what"
  else
    log "FAIL  $what  (cond: $cond)"
    exit 1
  fi
}

# Spawn the worker as a backgrounded `overmind-worker` process. Stored
# PID in the script-scope var WORKER_PID for the trap.
WORKER_PID=""
start_worker() {
  log "starting worker (id=$WORKER_ID, interval=${HB_INT}s)"
  sudo -u overmind \
    OVERMIND_MASTER_AMQP="amqp://localhost:5672" \
    OVERMIND_HEARTBEAT_INTERVAL_SECS="$HB_INT" \
    overmind-worker --id "$WORKER_ID" >/tmp/slice7-worker.log 2>&1 &
  WORKER_PID=$!
  log "worker PID=$WORKER_PID"
}

stop_worker() {
  if [[ -n "$WORKER_PID" ]] && kill -0 "$WORKER_PID" 2>/dev/null; then
    log "stopping worker PID=$WORKER_PID"
    kill -TERM "$WORKER_PID" || true
    wait "$WORKER_PID" 2>/dev/null || true
    WORKER_PID=""
  fi
}

cleanup() {
  stop_worker || true
}
trap cleanup EXIT

# ============================================================
# Case 1: happy path — worker comes up, status shows stale=false
# ============================================================
case_1() {
  log "=== Case 1: happy path ==="
  systemctl is-active --quiet overmind || systemctl start overmind
  start_worker
  # Wait one interval + 2s grace for the first heartbeat to round-trip.
  sleep $((HB_INT + 2))
  local json
  json=$(sudo -u overmind overmind --config "$CONFIG" status --json)
  log "status JSON: $json"
  assert "row present"        "echo '$json' | grep -q '\"$WORKER_ID\"'"
  assert "stale=false"        "echo '$json' | grep -q '\"stale\":false'"
  assert "last_seen present"  "echo '$json' | grep -q '\"last_seen_at\"'"
}

case_1

# ============================================================
# Case 2: worker stops → status shows stale=true within ~stale_threshold
# ============================================================
# Threshold is configured in /etc/overmind/config.yaml (master.heartbeat.
# stale_threshold_seconds, default 30). To keep CI fast, the harness can
# point at a test config with threshold=9 if STALE_THRESHOLD_SECS is set.
case_2() {
  log "=== Case 2: stale flip ==="
  local threshold=${STALE_THRESHOLD_SECS:-30}
  stop_worker
  # Reaper runs every 5s by default. Worst-case window is threshold + reaper.
  local deadline=$((SECONDS + threshold + 10))
  while (( SECONDS < deadline )); do
    local json
    json=$(sudo -u overmind overmind --config "$CONFIG" status --json)
    if echo "$json" | grep -q "\"$WORKER_ID\".*\"stale\":true"; then
      log "stale flipped at SECONDS=$SECONDS (window ≤ threshold+10s)"
      return 0
    fi
    sleep 1
  done
  log "FAIL Case 2: stale did NOT flip within threshold+10s"
  log "  last status: $(sudo -u overmind overmind --config "$CONFIG" status --json)"
  exit 1
}

# ============================================================
# Case 3: worker re-starts → stale=false within one heartbeat interval
# ============================================================
case_3() {
  log "=== Case 3: refresh after restart ==="
  start_worker
  local deadline=$((SECONDS + HB_INT + 3))
  while (( SECONDS < deadline )); do
    local json
    json=$(sudo -u overmind overmind --config "$CONFIG" status --json)
    if echo "$json" | grep -q "\"$WORKER_ID\".*\"stale\":false"; then
      log "stale cleared at SECONDS=$SECONDS"
      return 0
    fi
    sleep 1
  done
  log "FAIL Case 3: stale did NOT clear within HB+3s"
  exit 1
}

case_2
case_3

log "=== Cases 1-3 PASS ==="
