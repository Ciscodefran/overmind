#!/usr/bin/env bash
# scripts/test/slice8_e2e.sh — Slice 8 (Phase 1 exit verification) e2e harness.
#
# Opt-in via OVERMIND_E2E=1. Requires:
#   - root (uses systemctl, edits /srv/overmind)
#   - install.sh already run on this host (slice 1–7 prereqs)
#   - a rabbitmq-server reachable on amqp://localhost:5672
#   - `overmind` + `overmind-worker` builds available on $PATH
#   - The worker host must be able to reach docker.io for Case 4.
#
# Per [[feedback_test_scripts_use_overmind_user]], every overmind call
# runs as the overmind user via sudo -u.
# shellcheck disable=SC2317,SC2329,SC2016
set -Eeuo pipefail
shopt -s inherit_errexit
IFS=$'\n\t'

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "[slice8-e2e] OVERMIND_E2E=1 not set — skipping (use 'OVERMIND_E2E=1 sudo ./slice8_e2e.sh')"
  exit 0
fi

CONFIG=${OVERMIND_CONFIG:-/etc/overmind/config.yaml}
WORKER_ID="${WORKER_ID:-slice8-w01}"
HB_INT="${OVERMIND_HEARTBEAT_INTERVAL_SECS:-3}"
STALE_THRESHOLD_SECS="${STALE_THRESHOLD_SECS:-9}"

# Discover cluster-specific paths from config-show (single source of truth).
NFS_EXPORT=$(sudo -u overmind overmind --config "$CONFIG" config-show \
              | awk -F'"' '/nfs_export:/ {print $2}')
REGISTRY_HOST=$(sudo -u overmind overmind --config "$CONFIG" config-show \
              | awk -F'"' '/docker_registry:/ {print $2}')
MARKER_PATH="$NFS_EXPORT/test-marker.txt"

log()  { printf '[slice8-e2e] %s\n' "$*" >&2; }
assert() {
  local what="$1" cond="$2"
  if eval "$cond"; then log "PASS  $what"; else log "FAIL  $what  (cond: $cond)"; exit 1; fi
}

WORKER_PID=""
start_worker() {
  log "starting worker (id=$WORKER_ID, interval=${HB_INT}s)"
  sudo -u overmind \
    OVERMIND_MASTER_AMQP="amqp://localhost:5672" \
    OVERMIND_HEARTBEAT_INTERVAL_SECS="$HB_INT" \
    bash -c 'overmind-worker --id "$1" >/tmp/slice8-worker.log 2>&1' _ "$WORKER_ID" &
  WORKER_PID=$!
  sleep $((HB_INT + 2))   # ensure first heartbeat lands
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
  # Restore marker if a case mutated it.
  sudo -u overmind overmind --config "$CONFIG" reset-nfs-marker || true
}
trap cleanup EXIT

systemctl is-active --quiet overmind || systemctl start overmind

# ============================================================
# Case 1: healthy cluster → verify-phase-1 exits 0
# ============================================================
case_1() {
  log "=== Case 1: healthy cluster ==="
  start_worker
  set +e
  out=$(sudo -u overmind overmind --config "$CONFIG" verify-phase-1 2>&1)
  code=$?
  set -e
  log "verify-phase-1 stdout/stderr: $out"
  assert "exit 0" "[[ $code -eq 0 ]]"
  assert "OK worker= line" 'echo "$out" | grep -q "OK worker=$WORKER_ID"'
  assert "readiness 1/1" 'echo "$out" | grep -q "Phase 1 readiness: 1/1 workers OK"'
}

# ============================================================
# Case 2: stop worker → --assert-heartbeat FAIL + exit 1
# ============================================================
case_2() {
  log "=== Case 2: stopped worker (heartbeat stale + submit timeout) ==="
  stop_worker
  # Wait long enough for the reaper to flip stale + the master to have
  # missed several heartbeats.
  sleep $((STALE_THRESHOLD_SECS + 4))
  set +e
  out=$(sudo -u overmind overmind --config "$CONFIG" verify-phase-1 2>&1)
  code=$?
  set -e
  log "verify-phase-1 stdout/stderr: $out"
  assert "exit 1" "[[ $code -eq 1 ]]"
  assert "FAIL worker= line" 'echo "$out" | grep -q "FAIL worker=$WORKER_ID"'
  assert "submit line" 'echo "$out" | grep -q "submit:"'
  assert "--assert-heartbeat fail" 'echo "$out" | grep -q "\-\-assert-heartbeat:"'
  assert "threshold evidence" "echo \"\$out\" | grep -qE 'last_seen_at = [0-9]+s ago, > [0-9]+s threshold'"
}

# ============================================================
# Case 3: edit marker mid-flight → --assert-nfs FAIL
# ============================================================
case_3() {
  log "=== Case 3: NFS marker edited mid-flight ==="
  start_worker
  # Slice 5 escape hatch: force the container to sleep before reading,
  # giving us time to edit the marker.
  sudo -u overmind overmind --config "$CONFIG" reset-nfs-marker
  ORIG=$(cat "$MARKER_PATH")
  set +e
  ( sleep 1 && echo "tampered-by-test" | sudo tee "$MARKER_PATH" >/dev/null ) &
  EDIT_PID=$!
  out=$(sudo -u overmind \
    OVERMIND_ASSERT_NFS_TEST_CMD='["sh","-c","sleep 3; cat /mnt/overmind/test-marker.txt"]' \
    overmind --config "$CONFIG" verify-phase-1 "$WORKER_ID" 2>&1)
  code=$?
  wait "$EDIT_PID" 2>/dev/null || true
  set -e
  log "verify-phase-1 stdout/stderr: $out"
  assert "exit 1" "[[ $code -eq 1 ]]"
  assert "--assert-nfs failure line" 'echo "$out" | grep -q "\-\-assert-nfs:"'
  assert "mid-flight or mismatch evidence" \
    'echo "$out" | grep -qE "marker changed mid-flight|worker stdout mismatch"'
  # Restore marker for subsequent cases.
  echo "$ORIG" | sudo tee "$MARKER_PATH" >/dev/null
}

# ============================================================
# Case 4: registry mismatch via OVERMIND_TEST_IMAGE (D46)
# ============================================================
case_4() {
  log "=== Case 4: registry mismatch (D46 env hatch) ==="
  set +e
  out=$(sudo -u overmind \
    OVERMIND_TEST_IMAGE="docker.io/library/busybox:latest" \
    overmind --config "$CONFIG" verify-phase-1 "$WORKER_ID" 2>&1)
  code=$?
  set -e
  log "verify-phase-1 stdout/stderr: $out"
  assert "exit 1" "[[ $code -eq 1 ]]"
  assert "--assert-registry failure line" 'echo "$out" | grep -q "\-\-assert-registry:"'
  assert "image_pulled mentions busybox" 'echo "$out" | grep -q "image_pulled = docker.io/library/busybox:latest"'
  assert "expected prefix mentions configured host" \
    "echo \"\$out\" | grep -q \"expected prefix $REGISTRY_HOST/\""
}

# ============================================================
# Case 5: --no-assert-* reproduces slice-2 behaviour (exit 0,
#         no DB lookup, no post-marker re-read)
# ============================================================
case_5() {
  log "=== Case 5: all assertions off → slice-2 wire-parity ==="
  set +e
  out=$(sudo -u overmind \
    overmind --config "$CONFIG" submit-test-job "$WORKER_ID" \
      --no-assert-heartbeat --no-assert-nfs --no-assert-registry 2>&1)
  code=$?
  set -e
  log "submit-test-job stdout/stderr: $out"
  assert "exit 0" "[[ $code -eq 0 ]]"
  assert "OK worker= line" 'echo "$out" | grep -q "OK worker=$WORKER_ID"'
  # All three skipped → render_one emits =skip markers, not assertion evidence.
  assert "heartbeat=skip token" 'echo "$out" | grep -q "heartbeat=skip"'
  assert "nfs_marker=skip token" 'echo "$out" | grep -q "nfs_marker=skip"'
  assert "registry=skip token" 'echo "$out" | grep -q "registry=skip"'
}

case_1
case_2
case_3
case_4
case_5

log "=== ALL CASES PASS ==="
