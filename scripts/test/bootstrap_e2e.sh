#!/usr/bin/env bash
# scripts/test/bootstrap_e2e.sh — opt-in Slice 4 end-to-end smoke for
# `overmind bootstrap-worker`. Skipped silently unless
# OVERMIND_BOOTSTRAP_E2E=1. See spec §13.5.
# shellcheck disable=SC2317
set -Eeuo pipefail
shopt -s inherit_errexit
IFS=$'\n\t'

# ===== Globals =====
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
COMPOSE_FILE="$SCRIPT_DIR/bootstrap_e2e.compose.yaml"
WORKER_ID="worker-slice4-e2e"
WORKER_HOST="127.0.0.1"
WORKER_SSH_USER="overmind"
WORKER_SSH_PORT="2222"
WORK_DIR="$(mktemp -d -t overmind-slice4.XXXXXX)"
CONFIG_FILE="$WORK_DIR/config.yaml"
trap cleanup EXIT

log()  { printf '[e2e] %s\n' "$*" >&2; }
fail() { printf '[e2e] FAIL %s\n' "$*" >&2; exit 1; }
ok()   { printf '[e2e] OK   %s\n' "$*" >&2; }

cleanup() {
  if [[ "${KEEP_E2E:-0}" -ne 1 ]]; then
    sudo -u overmind docker compose -f "$COMPOSE_FILE" down -v >/dev/null 2>&1 || true
  fi
  rm -rf "$WORK_DIR"
}

# ===== Opt-in gate =====
if [[ "${OVERMIND_BOOTSTRAP_E2E:-}" != "1" ]]; then
  log "skipped — set OVERMIND_BOOTSTRAP_E2E=1 to run"
  exit 0
fi

# ===== Preflight =====
log "preflight: checking prerequisites"
overmind_bin="$(command -v overmind || true)"
[[ -x "$overmind_bin" ]] || fail "preflight: 'overmind' binary not on PATH"
[[ -f /usr/local/bin/overmind-worker ]] || fail "preflight: /usr/local/bin/overmind-worker missing"
command -v docker >/dev/null 2>&1 || fail "preflight: docker not on PATH"
sudo -u overmind docker compose version >/dev/null 2>&1 || fail "preflight: 'docker compose' unavailable to overmind user"
sudo -u overmind docker info >/dev/null 2>&1 || fail "preflight: 'docker info' failed for overmind user"
[[ -f /home/overmind/.ssh/id_ed25519.pub ]] || fail "preflight: master pubkey at /home/overmind/.ssh/id_ed25519.pub missing"
ok "preflight passed"

# ===== Write tmp config =====
cat >"$CONFIG_FILE" <<EOF
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
workers:
  - id: ${WORKER_ID}
    host: ${WORKER_HOST}
    ssh_user: ${WORKER_SSH_USER}
    os: ubuntu
    max_lanes: 1
    enabled: true
EOF
chmod a+r "$CONFIG_FILE"

# ===== Compose up =====
log "compose: bringing up disposable worker"
OVERMIND_E2E_PUBKEY="/home/overmind/.ssh/id_ed25519.pub" \
  sudo -u overmind docker compose -f "$COMPOSE_FILE" up -d >/dev/null
# Wait for sshd.
end=$((SECONDS + 60))
while (( SECONDS < end )); do
  if sudo -u overmind ssh \
      -i /home/overmind/.ssh/id_ed25519 \
      -o BatchMode=yes \
      -o StrictHostKeyChecking=accept-new \
      -o ConnectTimeout=2 \
      -p "$WORKER_SSH_PORT" \
      "${WORKER_SSH_USER}@${WORKER_HOST}" \
      true 2>/dev/null; then
    break
  fi
  sleep 1
done
sudo -u overmind ssh \
    -i /home/overmind/.ssh/id_ed25519 \
    -o BatchMode=yes \
    -o StrictHostKeyChecking=accept-new \
    -p "$WORKER_SSH_PORT" \
    "${WORKER_SSH_USER}@${WORKER_HOST}" true \
  || fail "compose: sshd did not come up within 60 s"
ok "compose: sshd reachable"

# ===== Helper: run bootstrap-worker, capture stdout/stderr/exit =====
run_bootstrap_worker() {
  local stdout_file=$1 stderr_file=$2
  # SC2024: redirect here is performed by the invoking shell (root), not sudo — intentional.
  # shellcheck disable=SC2024
  sudo -u overmind "$overmind_bin" \
    --config "$CONFIG_FILE" \
    bootstrap-worker "$WORKER_ID" \
    --ssh-identity /home/overmind/.ssh/id_ed25519 \
    >"$stdout_file" 2>"$stderr_file"
}

# NOTE: bootstrap-worker connects to port 22 by default; the compose maps
# host 2222 → container 22. This harness uses ssh -p 2222 manually for its
# own probes, but the overmind binary itself doesn't yet have a --ssh-port
# flag. The simplest fix is to add a per-user SSH config entry on the
# master test box so `Host 127.0.0.1` uses `Port 2222`. The first invocation
# below sets that up if missing.
ensure_ssh_port_alias() {
  local cfg=/home/overmind/.ssh/config
  if ! sudo -u overmind grep -qE '^Host 127\.0\.0\.1$' "$cfg" 2>/dev/null; then
    sudo -u overmind tee -a "$cfg" >/dev/null <<EOF
Host 127.0.0.1
  Port ${WORKER_SSH_PORT}
EOF
    sudo -u overmind chmod 0600 "$cfg"
  fi
}
ensure_ssh_port_alias

# ===== Case 1: fresh bootstrap =====
log "case 1: fresh bootstrap"
case1_stdout="$WORK_DIR/case1.stdout"
case1_stderr="$WORK_DIR/case1.stderr"
set +e
run_bootstrap_worker "$case1_stdout" "$case1_stderr"
case1_exit=$?
set -e
[[ "$case1_exit" -eq 0 ]] || fail "case 1: exit=$case1_exit
--- stdout ---
$(cat "$case1_stdout")
--- stderr ---
$(cat "$case1_stderr")"
grep -Eq "bootstrap OK worker=${WORKER_ID}" "$case1_stdout" \
  || fail "case 1: missing 'bootstrap OK' summary in stdout"

# Container assertions.
container_exec() {
  sudo -u overmind docker exec overmind-slice4-worker "$@"
}
container_exec systemctl is-active --quiet overmind-worker.service \
  || fail "case 1: overmind-worker.service not active in container"
for d in build-cache lanes state worktrees-meta; do
  container_exec stat -c '%U:%G %a' "/var/overmind/$d" \
    | grep -qx "overmind:overmind 750" \
    || fail "case 1: /var/overmind/$d wrong owner/mode"
done
master_sha=$(sha256sum /usr/local/bin/overmind-worker | awk '{print $1}')
container_sha=$(container_exec sha256sum /usr/local/bin/overmind-worker | awk '{print $1}')
[[ "$master_sha" == "$container_sha" ]] \
  || fail "case 1: installed binary sha mismatch (master=$master_sha worker=$container_sha)"
ok "case 1 passed"

# ===== Helper: capture MainPID from systemctl show =====
container_main_pid() {
  container_exec systemctl show -p MainPID --value overmind-worker.service | tr -d '\r'
}

# ===== Case 2: re-run no-op =====
log "case 2: re-run no-op"
case1_main_pid=$(container_main_pid)
case2_stdout="$WORK_DIR/case2.stdout"
case2_stderr="$WORK_DIR/case2.stderr"
set +e
run_bootstrap_worker "$case2_stdout" "$case2_stderr"
case2_exit=$?
set -e
[[ "$case2_exit" -eq 0 ]] || fail "case 2: exit=$case2_exit
--- stderr ---
$(cat "$case2_stderr")"
grep -Eq "bin_changed=0 unit_changed=0" "$case2_stdout" \
  || fail "case 2: expected 'bin_changed=0 unit_changed=0', stdout:
$(cat "$case2_stdout")"
case2_main_pid=$(container_main_pid)
[[ "$case1_main_pid" == "$case2_main_pid" ]] \
  || fail "case 2: MainPID changed ($case1_main_pid -> $case2_main_pid); service was restarted unexpectedly"
ok "case 2 passed (MainPID unchanged: $case2_main_pid)"

# ===== Case 3: binary changed =====
log "case 3: binary changed → service restarts"
real_bin=/usr/local/bin/overmind-worker
backup_bin="$WORK_DIR/overmind-worker.real"
fake_bin="$WORK_DIR/overmind-worker.fake"
sudo cp "$real_bin" "$backup_bin"
# Build a bytewise-different binary that still execs cleanly: append a
# harmless byte. Modern Linux ELF loaders ignore appended bytes outside
# the program headers, so the resulting file boots the same code path
# but has a different sha256.
cp "$backup_bin" "$fake_bin"
printf 'X' >>"$fake_bin"
sudo install -m 0755 "$fake_bin" "$real_bin"
case3_stdout="$WORK_DIR/case3.stdout"
case3_stderr="$WORK_DIR/case3.stderr"
set +e
run_bootstrap_worker "$case3_stdout" "$case3_stderr"
case3_exit=$?
set -e
# Restore the real binary regardless of test outcome.
sudo install -m 0755 "$backup_bin" "$real_bin"
[[ "$case3_exit" -eq 0 ]] || fail "case 3: exit=$case3_exit
--- stderr ---
$(cat "$case3_stderr")"
grep -Eq "bin_changed=1" "$case3_stdout" \
  || fail "case 3: expected 'bin_changed=1', stdout:
$(cat "$case3_stdout")"
case3_main_pid=$(container_main_pid)
[[ "$case2_main_pid" != "$case3_main_pid" ]] \
  || fail "case 3: MainPID unchanged ($case2_main_pid); restart did not happen"
ok "case 3 passed (MainPID $case2_main_pid -> $case3_main_pid)"

# Bring the container's installed binary back into sync with the
# now-restored master binary so subsequent cases compare against the
# real binary.
log "case 3: re-bootstrap to re-sync container binary"
case3b_stdout="$WORK_DIR/case3b.stdout"
case3b_stderr="$WORK_DIR/case3b.stderr"
set +e
run_bootstrap_worker "$case3b_stdout" "$case3b_stderr"
case3b_exit=$?
set -e
[[ "$case3b_exit" -eq 0 ]] || fail "case 3b: resync exit=$case3b_exit
$(cat "$case3b_stderr")"

# ===== Case 4: unit changed =====
log "case 4: unit changed → service restarts"
container_exec rm -f /etc/systemd/system/overmind-worker.service
case4_stdout="$WORK_DIR/case4.stdout"
case4_stderr="$WORK_DIR/case4.stderr"
case4_pre_pid=$(container_main_pid)
set +e
run_bootstrap_worker "$case4_stdout" "$case4_stderr"
case4_exit=$?
set -e
[[ "$case4_exit" -eq 0 ]] || fail "case 4: exit=$case4_exit
--- stderr ---
$(cat "$case4_stderr")"
grep -Eq "unit_changed=1" "$case4_stdout" \
  || fail "case 4: expected 'unit_changed=1', stdout:
$(cat "$case4_stdout")"
case4_post_pid=$(container_main_pid)
[[ "$case4_pre_pid" != "$case4_post_pid" ]] \
  || fail "case 4: MainPID unchanged after unit replace"
container_exec systemctl is-active --quiet overmind-worker.service \
  || fail "case 4: service not active after restart"
ok "case 4 passed (MainPID $case4_pre_pid -> $case4_post_pid)"

log "cases 1-4 complete; cases 5/6/7 land in Task 16"
exit 0
