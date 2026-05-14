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
trap cleanup EXIT

log() { printf '[slice5-e2e] %s\n' "$*" >&2; }
fail() { printf '[slice5-e2e] FAIL %s\n' "$*" >&2; exit 1; }
ok()   { printf '[slice5-e2e] OK   %s\n' "$*" >&2; }

cleanup() {
  sudo -u overmind docker compose -f "$COMPOSE_FILE" down -v >/dev/null 2>&1 || true
  rm -rf "$WORK_DIR"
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

log "bringing up worker + nfs-server"
sudo -u overmind docker compose -f "$COMPOSE_FILE" up -d worker nfs-server

# Wait for worker sshd.
for _ in $(seq 1 30); do
  if nc -z 127.0.0.1 2222 2>/dev/null; then
    break
  fi
  sleep 1
done
nc -z 127.0.0.1 2222 || fail "sshd never came up on 127.0.0.1:2222"

# Wait for nfs-server.
log "waiting for nfs-server"
for _ in $(seq 1 60); do
  if sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T nfs-server \
      test -f /srv/overmind/test-marker.txt; then
    break
  fi
  sleep 1
done
sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T nfs-server \
    test -f /srv/overmind/test-marker.txt \
  || fail "nfs-server never wrote /srv/overmind/test-marker.txt"

CFG="$WORK_DIR/overmind.yaml"
cat > "$CFG" <<EOF
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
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

log "Case 1: bootstrap + submit-test-job --assert-nfs"
sudo -u overmind "$OVERMIND_BIN" --config "$CFG" bootstrap-worker worker-01 \
  || fail "Case 1: bootstrap-worker failed"

fstab_count=$(sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker \
  bash -c "grep -c '/mnt/overmind' /etc/fstab")
[[ "$fstab_count" == "1" ]] || fail "Case 1: expected 1 fstab /mnt/overmind line, got $fstab_count"

owner=$(sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker \
  bash -c "stat -c '%u' /mnt/overmind/test-marker.txt")
[[ "$owner" == "1000" ]] || fail "Case 1: marker owner UID=$owner, expected 1000"

sudo -u overmind "$OVERMIND_BIN" --config "$CFG" submit-test-job --assert-nfs worker-01 \
  || fail "Case 1: submit-test-job --assert-nfs returned non-zero"
ok "Case 1"

log "Case 2: marker missing"
sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T nfs-server \
  rm /srv/overmind/test-marker.txt
out_path="$WORK_DIR/case2.stderr"
if sudo -u overmind "$OVERMIND_BIN" --config "$CFG" submit-test-job --assert-nfs worker-01 2> "$out_path"; then
  fail "Case 2: expected non-zero exit, got 0; stderr: $(cat "$out_path")"
fi
grep -q 'marker missing' "$out_path" \
  || fail "Case 2: expected 'marker missing' in stderr, got: $(cat "$out_path")"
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
