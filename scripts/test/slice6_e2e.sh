#!/usr/bin/env bash
# scripts/test/slice6_e2e.sh — opt-in Slice 6 end-to-end smoke.
#
# Skipped silently unless OVERMIND_E2E=1. Follows the slice 5 pattern:
# the master runs on the host as the `overmind` user; only the worker
# and nfs-server live in compose. The new piece is `overmind master`
# running as a background process, which brings up the registry sidecar
# and is the system-under-test for cases 2-4.
# shellcheck disable=SC2317,SC2329
set -Eeuo pipefail
shopt -s inherit_errexit
IFS=$'\n\t'

COMPOSE_FILE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/bootstrap_e2e.compose.yaml"
WORK_DIR="$(mktemp -d -t overmind-slice6-e2e.XXXXXX)"
SRV_OVERMIND="$WORK_DIR/srv-overmind"
MASTER_PID=""

log()  { printf '[slice6-e2e] %s\n' "$*" >&2; }
fail() { printf '[slice6-e2e] FAIL %s\n' "$*" >&2; exit 1; }
ok()   { printf '[slice6-e2e] OK   %s\n' "$*" >&2; }

cleanup() {
  if [[ -n "$MASTER_PID" ]] && kill -0 "$MASTER_PID" 2>/dev/null; then
    log "stopping master daemon (pid=$MASTER_PID)"
    kill -TERM "$MASTER_PID" 2>/dev/null || true
    wait "$MASTER_PID" 2>/dev/null || true
  fi
  # Best-effort: remove the registry container if the daemon's cleanup didn't run.
  sudo -u overmind docker rm -f overmind-registry >/dev/null 2>&1 || true
  sudo -u overmind docker compose -f "$COMPOSE_FILE" down -v >/dev/null 2>&1 || true
  sudo rm -rf "$WORK_DIR" 2>/dev/null || rm -rf "$WORK_DIR"
}
trap cleanup EXIT

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  log "skipped (OVERMIND_E2E != 1)"
  exit 0
fi

require() { command -v "$1" >/dev/null 2>&1 || fail "missing command: $1"; }
require docker; require ssh; require sudo; require jq; require curl

mkdir -p "$SRV_OVERMIND"
sudo -u overmind install -d -o overmind -g overmind "$WORK_DIR/registry-data"
export OVERMIND_E2E_SRV_OVERMIND="$SRV_OVERMIND"

log "building master binary"
cargo build -p overmind
OVERMIND_BIN="./target/debug/overmind"

# Use a host-port-routable address for docker_registry so the worker
# (in compose) can resolve it. host.docker.internal works on
# Linux compose if `host-gateway` is set up; we keep things simple by
# binding the registry to 0.0.0.0:5000 on the host and reaching it
# from inside the worker container via the docker0 bridge gateway.
# On Linux compose, `host.docker.internal` resolves when `extra_hosts:
# - "host.docker.internal:host-gateway"` is set on the service. For
# this harness, we rely on the worker's default route through the
# compose bridge; the registry IP for the worker is the gateway IP.
# The compose worker entrypoint will need to learn this IP via
# `ip route show default | awk '/default/ {print $3}'` then we put that
# in the config we hand to bootstrap-worker.

CFG="$WORK_DIR/overmind.yaml"
# Initial pass: docker_registry will be filled in after we know the
# gateway IP (see step 2 below).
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

# Override the daemon's bind-mount source via env so the temp registry
# data lives under $WORK_DIR (cleanup-friendly). Slice 6's registry
# module uses the constant /var/lib/overmind/registry by default;
# the harness needs root + this path to exist with overmind ownership.
sudo install -d -m 0750 -o overmind -g overmind /var/lib/overmind/registry

log "spawning master daemon"
sudo -u overmind "$OVERMIND_BIN" --config "$CFG" master &
MASTER_PID=$!
log "master pid=$MASTER_PID"

# Wait for the registry sidecar to be ready.
for _ in $(seq 1 30); do
  if curl -fsS -o /dev/null http://localhost:5000/v2/_catalog 2>/dev/null; then
    break
  fi
  sleep 1
done
curl -fsS -o /dev/null http://localhost:5000/v2/_catalog 2>/dev/null \
  || fail "registry never became ready on localhost:5000"
ok "registry up"

log "build-tracer pushes to localhost:5000/overmind/tracer:latest"
sudo -u overmind "$OVERMIND_BIN" --config "$CFG" build-tracer --context ./docker/tracer \
  || fail "build-tracer failed"
curl -fsS http://localhost:5000/v2/_catalog | jq -r '.repositories[]' | grep -qx 'overmind/tracer' \
  || fail "catalog does not list overmind/tracer"
ok "build-tracer pushed"

log "bringing up worker + nfs-server"
sudo -u overmind --preserve-env=OVERMIND_E2E_SRV_OVERMIND \
  docker compose -f "$COMPOSE_FILE" up -d worker nfs-server

# Wait for worker sshd + nfs marker (mirrors slice 5 e2e).
for _ in $(seq 1 30); do nc -z 127.0.0.1 2222 2>/dev/null && break; sleep 1; done
nc -z 127.0.0.1 2222 || fail "sshd never came up on 127.0.0.1:2222"
for _ in $(seq 1 60); do [[ -f "$SRV_OVERMIND/test-marker.txt" ]] && break; sleep 1; done
[[ -f "$SRV_OVERMIND/test-marker.txt" ]] || fail "nfs-server never wrote test-marker.txt"

# Find the gateway IP visible to the worker (this is the host's IP on the
# compose bridge). The default route's `via` is what we want.
GATEWAY=$(sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker \
  sh -c "ip route show default | awk '/default/ {print \$3}'")
[[ -n "$GATEWAY" ]] || fail "could not resolve compose gateway IP from worker"
log "compose gateway IP: $GATEWAY"

# Rewrite the config's docker_registry to use the gateway IP.
sed -i "s|docker_registry: \"localhost:5000\"|docker_registry: \"$GATEWAY:5000\"|" "$CFG"

log "Case 1: bootstrap worker-01 with docker_registry=$GATEWAY:5000"
sudo -u overmind "$OVERMIND_BIN" --config "$CFG" bootstrap-worker worker-01 \
  || fail "Case 1: bootstrap-worker failed"

# Verify daemon.json was written on the worker.
daemon_json=$(sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker \
  sudo cat /etc/docker/daemon.json)
echo "$daemon_json" | jq -e --arg r "$GATEWAY:5000" '."insecure-registries" | index($r)' >/dev/null \
  || fail "Case 1: worker /etc/docker/daemon.json missing $GATEWAY:5000 in insecure-registries; got: $daemon_json"

# Verify the worker can pull from the registry.
sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker \
  sudo -u overmind docker pull "$GATEWAY:5000/overmind/tracer:latest" \
  || fail "Case 1: worker docker pull failed"

# Submit a --assert-nfs job; the worker spawns the tracer container from
# the master's registry image and reads the marker.
sudo -u overmind "$OVERMIND_BIN" --config "$CFG" submit-test-job --assert-nfs worker-01 \
  || fail "Case 1: submit-test-job --assert-nfs returned non-zero"
ok "Case 1 (happy path)"

log "Case 2: daemon.json idempotency — re-bootstrap does not restart docker"

# Capture the pre-state on the worker.
pre_sha=$(sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker \
  sudo sha256sum /etc/docker/daemon.json | awk '{print $1}')
pre_start=$(sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker \
  sudo systemctl show docker --property=ActiveEnterTimestamp --value)

# Re-run bootstrap (no actual config drift — same config that produced
# the daemon.json we captured above).
sudo -u overmind "$OVERMIND_BIN" --config "$CFG" bootstrap-worker worker-01 \
  || fail "Case 2: re-bootstrap returned non-zero"

post_sha=$(sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker \
  sudo sha256sum /etc/docker/daemon.json | awk '{print $1}')
post_start=$(sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker \
  sudo systemctl show docker --property=ActiveEnterTimestamp --value)

[[ "$pre_sha" == "$post_sha" ]] \
  || fail "Case 2: daemon.json SHA changed across no-op bootstrap (pre=$pre_sha post=$post_sha)"
[[ "$pre_start" == "$post_start" ]] \
  || fail "Case 2: docker.service was restarted across no-op bootstrap (pre=$pre_start post=$post_start)"
ok "Case 2 (daemon.json idempotency)"

log "Case 3: registry persists across master daemon restart"

# Stop the running daemon cleanly.
kill -TERM "$MASTER_PID"
wait "$MASTER_PID" 2>/dev/null || true
# Container should be gone (Task 6 stops + removes on SIGTERM).
sudo -u overmind docker ps -a --filter name=overmind-registry --format '{{.Status}}' \
  | grep -q . \
  && fail "Case 3 (pre-restart): overmind-registry container should be gone after SIGTERM"

# Respawn the daemon. Per spec D3, the data dir persists, so the
# overmind/tracer image must still be in the registry catalog
# without a re-push.
sudo -u overmind "$OVERMIND_BIN" --config "$CFG" master &
MASTER_PID=$!
for _ in $(seq 1 30); do
  curl -fsS -o /dev/null http://localhost:5000/v2/_catalog 2>/dev/null && break
  sleep 1
done
curl -fsS -o /dev/null http://localhost:5000/v2/_catalog 2>/dev/null \
  || fail "Case 3: registry never came back after daemon respawn"

# The image must still be there — without us pushing again.
curl -fsS http://localhost:5000/v2/_catalog | jq -r '.repositories[]' | grep -qx 'overmind/tracer' \
  || fail "Case 3: tracer image lost across daemon restart (catalog: $(curl -fsS http://localhost:5000/v2/_catalog))"

# And the worker can pull it (proves the image bytes really survived).
sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker \
  sudo -u overmind docker pull "$GATEWAY:5000/overmind/tracer:latest" \
  || fail "Case 3: worker pull failed after daemon restart"
ok "Case 3 (persistence)"

log "Case 4: clean stop — daemon SIGTERM removes overmind-registry container"

kill -TERM "$MASTER_PID"
wait "$MASTER_PID" 2>/dev/null || true
MASTER_PID=""

# Container must be gone — D16 (spec §3): the daemon stops + removes
# overmind-registry on SIGTERM before exiting.
container=$(sudo -u overmind docker ps -a --filter name=overmind-registry --format '{{.Status}}')
[[ -z "$container" ]] \
  || fail "Case 4: overmind-registry container still present after SIGTERM: $container"
ok "Case 4 (clean stop)"

log "all slice6 e2e cases passed"
