#!/usr/bin/env bash
# scripts/test/slice5_e2e.sh — opt-in Slice 5 end-to-end smoke.
#
# Skipped silently unless OVERMIND_E2E=1. Builds on the slice 4 compose
# harness; spins up worker + nfs-server, bootstraps the worker against
# the master's config, then runs the four AC-driven cases.
# shellcheck disable=SC2317,SC2329
set -Eeuo pipefail
shopt -s inherit_errexit
IFS=$'\n\t'

COMPOSE_FILE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/bootstrap_e2e.compose.yaml"
WORK_DIR="$(mktemp -d -t overmind-slice5-e2e.XXXXXX)"
# Host directory bind-mounted into nfs-server's /srv/overmind AND read
# locally by the master via `read_local_marker`. Both ends see the
# same bytes, so `submit-test-job` (with NFS assertion default-on, slice 8) can diff against the
# real exported content rather than a host file that doesn't exist.
SRV_OVERMIND="$WORK_DIR/srv-overmind"
trap cleanup EXIT

log() { printf '[slice5-e2e] %s\n' "$*" >&2; }
fail() { printf '[slice5-e2e] FAIL %s\n' "$*" >&2; exit 1; }
ok()   { printf '[slice5-e2e] OK   %s\n' "$*" >&2; }

cleanup() {
  sudo -u overmind docker compose -f "$COMPOSE_FILE" down -v >/dev/null 2>&1 || true
  # The nfs-server entrypoint chowns the marker to 1000:1000; remove as
  # root so the cleanup doesn't fail under a non-root test user.
  sudo rm -rf "$WORK_DIR" 2>/dev/null || rm -rf "$WORK_DIR"
}

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  log "skipped (OVERMIND_E2E != 1)"
  exit 0
fi

require() {
  command -v "$1" >/dev/null 2>&1 || fail "missing command: $1"
}
require docker
require ssh
require sudo

mkdir -p "$SRV_OVERMIND"
export OVERMIND_E2E_SRV_OVERMIND="$SRV_OVERMIND"

log "bringing up worker + nfs-server (shared volume: $SRV_OVERMIND)"
sudo -u overmind --preserve-env=OVERMIND_E2E_SRV_OVERMIND \
  docker compose -f "$COMPOSE_FILE" up -d worker nfs-server

# Wait for worker sshd.
for _ in $(seq 1 30); do
  if nc -z 127.0.0.1 2222 2>/dev/null; then
    break
  fi
  sleep 1
done
nc -z 127.0.0.1 2222 || fail "sshd never came up on 127.0.0.1:2222"

# Wait for nfs-server to write the marker into the bind-mounted host dir.
log "waiting for nfs-server to populate $SRV_OVERMIND/test-marker.txt"
for _ in $(seq 1 60); do
  if [[ -f "$SRV_OVERMIND/test-marker.txt" ]]; then
    break
  fi
  sleep 1
done
[[ -f "$SRV_OVERMIND/test-marker.txt" ]] \
  || fail "nfs-server never wrote $SRV_OVERMIND/test-marker.txt"

CFG="$WORK_DIR/overmind.yaml"
cat > "$CFG" <<EOF
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "$SRV_OVERMIND"
  nfs_host: "nfs-server"
workers:
  - id: worker-01
    host: 127.0.0.1
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
EOF

OVERMIND_BIN="${OVERMIND_BIN:-./target/debug/overmind}"
if [[ ! -x "$OVERMIND_BIN" ]]; then
  log "building $OVERMIND_BIN"
  cargo build -p overmind
fi

log "Case 1: bootstrap + submit-test-job (NFS assertion default-on)"
sudo -u overmind "$OVERMIND_BIN" --config "$CFG" bootstrap-worker worker-01 \
  || fail "Case 1: bootstrap-worker failed"

fstab_count=$(sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker \
  bash -c "grep -c '/mnt/overmind' /etc/fstab")
[[ "$fstab_count" == "1" ]] || fail "Case 1: expected 1 fstab /mnt/overmind line, got $fstab_count"

owner=$(sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker \
  bash -c "stat -c '%u' /mnt/overmind/test-marker.txt")
[[ "$owner" == "1000" ]] || fail "Case 1: marker owner UID=$owner, expected 1000"

sudo -u overmind "$OVERMIND_BIN" --config "$CFG" submit-test-job worker-01 --no-assert-heartbeat --no-assert-registry \
  || fail "Case 1: submit-test-job (NFS default-on) returned non-zero"
ok "Case 1"

log "Case 2: marker missing"
sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T nfs-server \
  rm /srv/overmind/test-marker.txt
out_path="$WORK_DIR/case2.out"
# SC2024: redirect runs in the outer shell (test runner owns $WORK_DIR);
# we deliberately want the file owned by the test user, not overmind.
# shellcheck disable=SC2024
if sudo -u overmind "$OVERMIND_BIN" --config "$CFG" submit-test-job worker-01 --no-assert-heartbeat --no-assert-registry > "$out_path" 2>&1; then
  fail "Case 2: expected non-zero exit, got 0; output: $(cat "$out_path")"
fi
grep -q 'pre-dispatch marker read failed' "$out_path" \
  || fail "Case 2: expected 'pre-dispatch marker read failed' in output, got: $(cat "$out_path")"
ok "Case 2"

# Restore the marker for subsequent cases.
sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T nfs-server \
  bash -c 'printf "overmind-master-%s\n" "$(date +%s)" > /srv/overmind/test-marker.txt && chown 1000:1000 /srv/overmind/test-marker.txt && chmod 0644 /srv/overmind/test-marker.txt'

log "Case 4: re-bootstrap idempotency"
out_path="$WORK_DIR/case4.out"
if ! sudo -u overmind "$OVERMIND_BIN" --config "$CFG" bootstrap-worker worker-01 2>&1 | tee "$out_path"; then
  fail "Case 4: re-bootstrap returned non-zero; output: $(cat "$out_path")"
fi
grep -q '\[SKIP\] 03 fstab-mount: fstab block unchanged' "$out_path" \
  || fail "Case 4: expected [SKIP] 03 fstab-mount line, got: $(cat "$out_path")"
fstab_count=$(sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker \
  bash -c "grep -c '/mnt/overmind' /etc/fstab")
[[ "$fstab_count" == "1" ]] || fail "Case 4: expected 1 fstab /mnt/overmind line after re-run, got $fstab_count"
managed_count=$(sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker \
  bash -c "grep -c '>>> overmind nfs <<<' /etc/fstab")
[[ "$managed_count" == "1" ]] || fail "Case 4: expected 1 managed-block start marker, got $managed_count"
ok "Case 4"

log "Case 3: NFS server stopped mid-job"
# The default NFS-assertion cmd is `cat /mnt/overmind/test-marker.txt` —
# too fast to exercise the watchdog. Force a long-runner via the
# dedicated OVERMIND_ASSERT_NFS_TEST_CMD env (defined in
# crates/master/src/submit.rs). The plain OVERMIND_TEST_CMD does NOT
# apply on the NFS-assertion path — see Codex r3 finding #2.
# Case 3 does NOT assert the diff — the long-runner doesn't produce a
# single marker line.
export OVERMIND_ASSERT_NFS_TEST_CMD='["sh","-c","while sleep 1; do cat /mnt/overmind/test-marker.txt >/dev/null; done"]'

out_path="$WORK_DIR/case3.stderr"

# Start the submit in the background so we can stop the NFS server
# while it's in flight.
( sudo -u overmind "$OVERMIND_BIN" --config "$CFG" submit-test-job worker-01 --no-assert-heartbeat --no-assert-registry 2> "$out_path" || true ) &
submit_pid=$!
sleep 3

log "Case 3: stopping nfs-server"
sudo -u overmind docker compose -f "$COMPOSE_FILE" stop nfs-server

# Wait for the master process to exit (max 35 s — master timeout 30s).
for _ in $(seq 1 35); do
  if ! kill -0 "$submit_pid" 2>/dev/null; then
    break
  fi
  sleep 1
done
kill -0 "$submit_pid" 2>/dev/null && fail "Case 3: master did not exit within 35s"

# Capture worker journal since the submit started.
worker_journal=$(sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker \
  bash -c "journalctl -u overmind-worker.service --no-pager --since '1 minute ago'")
if ! grep -q 'NFS unreachable (in-flight)' <<< "$worker_journal"; then
  fail "Case 3: worker journal missing 'NFS unreachable (in-flight)'; journal: $worker_journal"
fi
ok "Case 3"

unset OVERMIND_ASSERT_NFS_TEST_CMD

# Bring the NFS server back up so the cleanup trap can take it down
# cleanly via `compose down`.
sudo -u overmind docker compose -f "$COMPOSE_FILE" start nfs-server >/dev/null 2>&1 || true
