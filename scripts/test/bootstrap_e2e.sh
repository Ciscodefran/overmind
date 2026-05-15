#!/usr/bin/env bash
# scripts/test/bootstrap_e2e.sh — opt-in Slice 4 end-to-end smoke for
# `overmind bootstrap-worker`. Skipped silently unless
# OVERMIND_BOOTSTRAP_E2E=1. See spec §13.5.
# shellcheck disable=SC2317,SC2329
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
# When the script is invoked by root (the typical case on a Slice-1
# host), mktemp -d makes WORK_DIR mode 0700 root:root, which blocks the
# subsequent `sudo -u overmind --config "$WORK_DIR/..."` reads from
# traversing it. Make the directory world-traversable; individual files
# inside get their own `chmod a+r` as they are created.
chmod 0755 "$WORK_DIR"
CONFIG_FILE="$WORK_DIR/config.yaml"
# Slice 5 compose requires a host path to bind-mount into nfs-server's
# /srv/overmind. The slice 4 cases do not read the marker themselves —
# the nfs-server entrypoint will populate this directory at startup.
SRV_OVERMIND="$WORK_DIR/srv-overmind"
mkdir -p "$SRV_OVERMIND"
chmod 0755 "$SRV_OVERMIND"
# Resolve overmind user's actual home dir — install.sh creates a SYSTEM
# user via `useradd --system --create-home`, and on some Debian/Ubuntu
# configs that yields /var/lib/overmind rather than /home/overmind.
OVERMIND_HOME="$(getent passwd overmind 2>/dev/null | cut -d: -f6)"
[[ -n "$OVERMIND_HOME" ]] \
  || { printf '[e2e] FAIL preflight: overmind user not in passwd database (run install.sh)\n' >&2; exit 1; }
SSH_CONFIG="${OVERMIND_HOME}/.ssh/config"
MASTER_SSH_KEY="${OVERMIND_HOME}/.ssh/id_ed25519"
MASTER_SSH_PUBKEY="${OVERMIND_HOME}/.ssh/id_ed25519.pub"
SSH_CONFIG_BACKUP=""
trap cleanup EXIT

log()  { printf '[e2e] %s\n' "$*" >&2; }
fail() { printf '[e2e] FAIL %s\n' "$*" >&2; exit 1; }
ok()   { printf '[e2e] OK   %s\n' "$*" >&2; }

cleanup() {
  if [[ -n "$SSH_CONFIG_BACKUP" && -f "$SSH_CONFIG_BACKUP" ]]; then
    sudo -u overmind cp "$SSH_CONFIG_BACKUP" "$SSH_CONFIG" 2>/dev/null || true
  fi
  if [[ "${KEEP_E2E:-0}" -ne 1 ]]; then
    sudo -u overmind docker compose -f "$COMPOSE_FILE" down -v >/dev/null 2>&1 || true
    sudo -u overmind docker rm -f overmind-slice4-uid-mismatch >/dev/null 2>&1 || true
  fi
  # The nfs-server entrypoint chowns the bind-mounted dir to 1000:1000;
  # remove as root so the cleanup doesn't fail under a non-root test
  # runner. Fall back to a plain rm if sudo is unavailable.
  sudo rm -rf "$WORK_DIR" 2>/dev/null || rm -rf "$WORK_DIR"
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
[[ -f "$MASTER_SSH_PUBKEY" ]] || fail "preflight: master pubkey at $MASTER_SSH_PUBKEY missing"
ok "preflight passed"

# ===== Write tmp config =====
cat >"$CONFIG_FILE" <<EOF
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "nfs-server"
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
log "compose: bringing up disposable worker and nfs-server"
OVERMIND_E2E_PUBKEY="$MASTER_SSH_PUBKEY" \
OVERMIND_E2E_SRV_OVERMIND="$SRV_OVERMIND" \
  sudo -u overmind --preserve-env=OVERMIND_E2E_PUBKEY,OVERMIND_E2E_SRV_OVERMIND \
    docker compose -f "$COMPOSE_FILE" up -d worker nfs-server >/dev/null
# Wait for sshd.
end=$((SECONDS + 60))
while (( SECONDS < end )); do
  if sudo -u overmind ssh \
      -i "$MASTER_SSH_KEY" \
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
    -i "$MASTER_SSH_KEY" \
    -o BatchMode=yes \
    -o StrictHostKeyChecking=accept-new \
    -p "$WORKER_SSH_PORT" \
    "${WORKER_SSH_USER}@${WORKER_HOST}" true \
  || fail "compose: sshd did not come up within 60 s"
ok "compose: sshd reachable"

# Wait for nfs-server NFS exports to be reachable from worker.
log "waiting for nfs-server NFS exports to be reachable from worker"
nfs_attempts=0
while (( nfs_attempts < 30 )); do
  if sudo -u overmind docker compose -f "$COMPOSE_FILE" exec -T worker bash -c \
      "mkdir -p /tmp/nfs-probe && mount.nfs4 -o nfsvers=4.2 nfs-server:/srv/overmind /tmp/nfs-probe 2>/dev/null && umount /tmp/nfs-probe" \
      >/dev/null 2>&1; then
    ok "nfs-server reachable"
    break
  fi
  sleep 1
  (( nfs_attempts++ )) || true
done
if (( nfs_attempts >= 30 )); then
  fail "nfs-server never became reachable on the compose network"
fi

# ===== Resolve host gateway and rewrite config URL =====
# The worker runs inside a Docker container, so `localhost:5672` inside
# the container is NOT the host's rabbitmq. With the Slice-4-followup
# readiness probe (Issue #15), bootstrap-worker now waits for the
# worker to register as a consumer — so the worker's first connect must
# actually succeed. Resolve the host gateway from inside the container
# (same pattern Case 7 uses) and rewrite the config URL so the worker
# can reach the host's rabbitmq (listening on 0.0.0.0:5672). The master
# also reaches that address via the docker bridge, so a single URL
# works for both ends.
host_gateway=$(sudo -u overmind docker exec overmind-slice4-worker getent hosts host.docker.internal | awk '{print $1}' || true)
if [[ -z "$host_gateway" ]]; then
  # On Linux, host.docker.internal isn't always set; fall back to the
  # docker0 gateway visible from inside the container.
  host_gateway=$(sudo -u overmind docker exec overmind-slice4-worker bash -c "ip route | awk '/default/ {print \$3}'")
fi
[[ -n "$host_gateway" ]] || fail "compose: could not resolve host gateway from within container"
log "compose: using host gateway $host_gateway for amqp URL"
sed -i "s|rabbitmq_url: \"amqp://localhost:5672\"|rabbitmq_url: \"amqp://${host_gateway}:5672\"|" "$CONFIG_FILE"
grep -q "rabbitmq_url: \"amqp://${host_gateway}:5672\"" "$CONFIG_FILE" \
  || fail "compose: failed to rewrite rabbitmq_url in $CONFIG_FILE"

# ===== Helper: run bootstrap-worker, capture stdout/stderr/exit =====
run_bootstrap_worker() {
  local stdout_file=$1 stderr_file=$2
  # SC2024: redirect here is performed by the invoking shell (root), not sudo — intentional.
  # shellcheck disable=SC2024
  sudo -u overmind "$overmind_bin" \
    --config "$CONFIG_FILE" \
    bootstrap-worker "$WORKER_ID" \
    --ssh-identity "$MASTER_SSH_KEY" \
    >"$stdout_file" 2>"$stderr_file"
}

# NOTE: bootstrap-worker connects to port 22 by default; the compose maps
# host 2222 → container 22. This harness uses ssh -p 2222 manually for its
# own probes, but the overmind binary itself doesn't yet have a --ssh-port
# flag. The simplest fix is to add a per-user SSH config entry on the
# master test box so `Host 127.0.0.1` uses `Port 2222`. The first invocation
# below sets that up if missing.
ensure_ssh_port_alias() {
  # Back up the existing config (if any) once for cleanup, then add the
  # port-2222 alias if not already present.
  if [[ -z "$SSH_CONFIG_BACKUP" ]]; then
    SSH_CONFIG_BACKUP="$WORK_DIR/ssh-config.bak"
    if sudo -u overmind test -f "$SSH_CONFIG"; then
      sudo -u overmind cp "$SSH_CONFIG" "$SSH_CONFIG_BACKUP"
    else
      : >"$SSH_CONFIG_BACKUP"
    fi
  fi
  if ! sudo -u overmind grep -qE '^Host 127\.0\.0\.1$' "$SSH_CONFIG" 2>/dev/null; then
    sudo -u overmind tee -a "$SSH_CONFIG" >/dev/null <<EOF
Host 127.0.0.1
  Port ${WORKER_SSH_PORT}
EOF
    sudo -u overmind chmod 0600 "$SSH_CONFIG"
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

# Issue #14: unit installed mode + no credentials.
container_exec stat -c '%U:%G %a' /etc/systemd/system/overmind-worker.service \
  | grep -qx "root:root 644" \
  || fail "case 1: unit file wrong owner/mode"
if container_exec grep -q 'amqp://' /etc/systemd/system/overmind-worker.service; then
  fail "case 1: unit file leaks amqp:// URL"
fi

# Issue #14: env file mode + content.
container_exec stat -c '%U:%G %a' /etc/overmind/worker.env \
  | grep -qx "root:root 600" \
  || fail "case 1: /etc/overmind/worker.env wrong owner/mode"
container_exec grep -qE '^OVERMIND_MASTER_AMQP=' /etc/overmind/worker.env \
  || fail "case 1: env file missing OVERMIND_MASTER_AMQP="

# Issue #14: process argv hides the URL.
worker_pid=$(container_exec systemctl show -p MainPID --value overmind-worker.service | tr -d '\r')
if container_exec sh -c "tr '\\0' ' ' </proc/$worker_pid/cmdline" 2>/dev/null \
    | grep -q -- '--master-amqp'; then
  fail "case 1: worker process argv leaks --master-amqp"
fi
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
grep -Eq "bin_changed=0 unit_changed=0 env_changed=0" "$case2_stdout" \
  || fail "case 2: expected 'bin_changed=0 unit_changed=0 env_changed=0', stdout:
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

# ===== Case 4b: env file changed → service restarts =====
log "case 4b: env file changed → service restarts"
# Bump the URL by appending a trailing slash — same broker (default vhost
# per AMQP), but the env file's sha changes, so env_changed=1 fires AND
# the worker can still consume after the restart. Switching to an
# unreachable URL here (the previous design) would make the worker
# crash-loop and trip the new readiness probe — that scenario is
# covered intentionally by Case 4c below.
sed -i "s|rabbitmq_url: \"amqp://${host_gateway}:5672\"|rabbitmq_url: \"amqp://${host_gateway}:5672/\"|" "$CONFIG_FILE"
grep -q "rabbitmq_url: \"amqp://${host_gateway}:5672/\"" "$CONFIG_FILE" \
  || fail "case 4b: sed did not mutate $CONFIG_FILE — config schema may have drifted"
case4b_pre_pid=$(container_main_pid)
case4b_stdout="$WORK_DIR/case4b.stdout"
case4b_stderr="$WORK_DIR/case4b.stderr"
set +e
run_bootstrap_worker "$case4b_stdout" "$case4b_stderr"
case4b_exit=$?
set -e
[[ "$case4b_exit" -eq 0 ]] || fail "case 4b: exit=$case4b_exit
--- stderr ---
$(cat "$case4b_stderr")"
grep -Eq "env_changed=1" "$case4b_stdout" \
  || fail "case 4b: expected 'env_changed=1', stdout:
$(cat "$case4b_stdout")"
case4b_post_pid=$(container_main_pid)
[[ "$case4b_pre_pid" != "$case4b_post_pid" ]] \
  || fail "case 4b: MainPID unchanged after env file change ($case4b_pre_pid)"
container_exec systemctl is-active --quiet overmind-worker.service \
  || fail "case 4b: service not active after restart"
ok "case 4b passed (MainPID $case4b_pre_pid -> $case4b_post_pid)"

# ===== Case 4c: probe times out on bad rabbitmq_url =====
# Slice-4-followup (Issue #15): bootstrap-worker now waits up to 15 s
# for the worker to register as a consumer of test.jobs.<worker-id>.
# Pointing rabbitmq_url at an unreachable port (TCPMUX/1) causes
# probe_once to fail every iteration and wait_for_consumer to return
# WorkerNotReady. The bash script itself still succeeds (env file
# changed → systemd restart triggered → systemctl is-active true);
# the failure surface is the master-side probe.
log "case 4c: probe times out when rabbitmq_url is unreachable"
# Case 4b left the URL at amqp://${host_gateway}:5672/. Bump it to
# port 1 (TCPMUX, nothing listens on master or worker) so the probe
# loop hits ECONNREFUSED every iteration and exhausts the 15 s budget.
sed -i "s|rabbitmq_url: \"amqp://${host_gateway}:5672/\"|rabbitmq_url: \"amqp://127.0.0.1:1\"|" "$CONFIG_FILE"
grep -q 'rabbitmq_url: "amqp://127.0.0.1:1"' "$CONFIG_FILE" \
  || fail "case 4c: sed did not mutate $CONFIG_FILE — Case 4b's URL may have changed"
case4c_stdout="$WORK_DIR/case4c.stdout"
case4c_stderr="$WORK_DIR/case4c.stderr"
case4c_start=$SECONDS
set +e
run_bootstrap_worker "$case4c_stdout" "$case4c_stderr"
case4c_exit=$?
set -e
case4c_dur=$((SECONDS - case4c_start))
[[ "$case4c_exit" -eq 1 ]] || fail "case 4c: expected exit 1, got $case4c_exit
--- stderr ---
$(cat "$case4c_stderr")"
(( case4c_dur >= 13 )) || fail "case 4c: probe returned too quickly (${case4c_dur}s); expected ≥ 13s for a 15s deadline"
(( case4c_dur <= 17 )) || fail "case 4c: probe took too long (${case4c_dur}s); expected ≤ 17s for a 15s deadline"
grep -Eq "did not register a consumer within 15s" "$case4c_stderr" \
  || fail "case 4c: stderr should mention probe timeout, got:
$(cat "$case4c_stderr")"
# Restore the working URL. Case 5/6 use their own configs but the worker
# in the existing container is now crash-looping with the bad URL — that
# is acceptable; Case 7 will re-bootstrap with a different (correct) URL
# via case7_config.
sed -i "s|rabbitmq_url: \"amqp://127.0.0.1:1\"|rabbitmq_url: \"amqp://${host_gateway}:5672/\"|" "$CONFIG_FILE"
ok "case 4c passed (${case4c_dur}s)"

# ===== Case 5: UID mismatch =====
# We can't trivially mutate UID 1000 inside the existing container
# (changing the active user's uid mid-flight is hostile). Instead, spin
# up a sibling Ubuntu container with overmind at UID 1010 and point a
# second config at it. The first container stays running for Case 7.
log "case 5: UID mismatch"
case5_config="$WORK_DIR/case5.config.yaml"
case5_worker_id="worker-slice4-uid-mismatch"
case5_container="overmind-slice4-uid-mismatch"
case5_port=2223
cat >"$case5_config" <<EOF
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "nfs-server"
workers:
  - id: ${case5_worker_id}
    host: 127.0.0.1
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
EOF
chmod a+r "$case5_config"

sudo -u overmind docker run -d --rm \
  --name "$case5_container" \
  -p "127.0.0.1:${case5_port}:22" \
  -v "$MASTER_SSH_PUBKEY:/seed/id_ed25519.pub:ro" \
  ubuntu:22.04 \
  bash -c '
    set -e
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
    apt-get install -y -qq --no-install-recommends openssh-server sudo ca-certificates
    # UID 1010 (NOT 1000)
    groupadd -g 1010 overmind
    useradd -m -u 1010 -g 1010 -s /bin/bash overmind
    usermod -aG sudo overmind
    echo "overmind ALL=(ALL) NOPASSWD: ALL" >/etc/sudoers.d/overmind
    chmod 0440 /etc/sudoers.d/overmind
    install -d -m 0700 -o overmind -g overmind /home/overmind/.ssh
    cp /seed/id_ed25519.pub /home/overmind/.ssh/authorized_keys
    chown overmind:overmind /home/overmind/.ssh/authorized_keys
    chmod 0600 /home/overmind/.ssh/authorized_keys
    mkdir -p /run/sshd && ssh-keygen -A
    exec /usr/sbin/sshd -D -e
  ' >/dev/null

# Add port alias for 127.0.0.1:2223 — temporary override file.
case5_ssh_alias="$WORK_DIR/ssh-alias-case5"
cat >"$case5_ssh_alias" <<EOF
Host 127.0.0.1
  Port ${case5_port}
EOF
# SC2024: redirect is performed by the invoking shell (root), not sudo — intentional.
# shellcheck disable=SC2024
sudo -u overmind tee "$SSH_CONFIG" >/dev/null <"$case5_ssh_alias"

# Wait for sshd.
end=$((SECONDS + 60))
while (( SECONDS < end )); do
  if sudo -u overmind ssh -i "$MASTER_SSH_KEY" \
      -o BatchMode=yes -o StrictHostKeyChecking=accept-new -o ConnectTimeout=2 \
      -p "$case5_port" "overmind@127.0.0.1" true 2>/dev/null; then
    break
  fi
  sleep 1
done

case5_stdout="$WORK_DIR/case5.stdout"
case5_stderr="$WORK_DIR/case5.stderr"
set +e
# SC2024: redirect is performed by the invoking shell (root), not sudo — intentional.
# shellcheck disable=SC2024
sudo -u overmind "$overmind_bin" \
  --config "$case5_config" \
  bootstrap-worker "$case5_worker_id" \
  --ssh-identity "$MASTER_SSH_KEY" \
  >"$case5_stdout" 2>"$case5_stderr"
case5_exit=$?
set -e

# Restore the alias for subsequent cases. The backup may pre-date the
# port-2222 alias added by ensure_ssh_port_alias (e.g. on a clean host
# where the original config was empty), so re-run the alias setup to
# guarantee Cases 6-7 still resolve 127.0.0.1 to port 2222.
sudo -u overmind cp "$SSH_CONFIG_BACKUP" "$SSH_CONFIG"
ensure_ssh_port_alias
sudo -u overmind docker rm -f "$case5_container" >/dev/null 2>&1 || true

[[ "$case5_exit" -eq 1 ]] || fail "case 5: expected exit 1, got $case5_exit
--- stderr ---
$(cat "$case5_stderr")"
grep -Eq "step 01" "$case5_stderr" \
  || fail "case 5: stderr should mention step 01 uid-check, got:
$(cat "$case5_stderr")"
grep -Eq "UID/GID 1000:1000" "$case5_stderr" \
  || fail "case 5: stderr should mention the 1000:1000 contract, got:
$(cat "$case5_stderr")"
ok "case 5 passed (UID mismatch fast-fail before any mutation)"

# ===== Case 6: non-Ubuntu =====
# Master-side fast-fail (config says os: macos). The script never runs.
log "case 6: non-Ubuntu (master-side fast-fail)"
case6_config="$WORK_DIR/case6.config.yaml"
cat >"$case6_config" <<EOF
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "nfs-server"
workers:
  - id: mac-fake
    host: 127.0.0.1
    ssh_user: overmind
    os: macos
    max_lanes: 1
    enabled: true
EOF
chmod a+r "$case6_config"
case6_start=$SECONDS
set +e
# SC2024: redirect is performed by the invoking shell (root), not sudo — intentional.
# shellcheck disable=SC2024
sudo -u overmind "$overmind_bin" \
  --config "$case6_config" bootstrap-worker mac-fake \
  >"$WORK_DIR/case6.stdout" 2>"$WORK_DIR/case6.stderr"
case6_exit=$?
set -e
case6_dur=$((SECONDS - case6_start))
[[ "$case6_exit" -eq 1 ]] || fail "case 6: expected exit 1, got $case6_exit"
(( case6_dur <= 2 )) || fail "case 6: took ${case6_dur}s; expected fast-fail (≤2s)"
grep -Eq "Slice 4 supports Ubuntu only" "$WORK_DIR/case6.stderr" \
  || fail "case 6: stderr should mention 'Slice 4 supports Ubuntu only', got:
$(cat "$WORK_DIR/case6.stderr")"
ok "case 6 passed (${case6_dur}s)"

# ===== Case 7: submit-test-job round-trip against the bootstrapped worker =====
# The container from Case 1 is still running; the worker daemon is
# active. Verifying that the Slice 2/3 tracer flow still works against a
# bootstrap-installed worker is AC #10.
#
# The container needs to reach the master's rabbitmq-server. Since
# rabbitmq listens on 0.0.0.0:5672 and the compose network maps
# back to the host, the URL inside the container should be
# `amqp://host.docker.internal:5672`. We rewrite the config for Case 7
# accordingly.
log "case 7: submit-test-job after bootstrap"
case7_config="$WORK_DIR/case7.config.yaml"
host_gateway=$(sudo -u overmind docker exec overmind-slice4-worker getent hosts host.docker.internal | awk '{print $1}' || true)
if [[ -z "$host_gateway" ]]; then
  # On Linux, host.docker.internal isn't always set; fall back to the
  # docker0 gateway visible from inside the container.
  host_gateway=$(sudo -u overmind docker exec overmind-slice4-worker bash -c "ip route | awk '/default/ {print \$3}'")
fi
[[ -n "$host_gateway" ]] || fail "case 7: could not resolve host gateway from within container"
log "case 7: using host gateway $host_gateway for amqp URL"
cat >"$case7_config" <<EOF
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://${host_gateway}:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "nfs-server"
workers:
  - id: ${WORKER_ID}
    host: ${WORKER_HOST}
    ssh_user: ${WORKER_SSH_USER}
    os: ubuntu
    max_lanes: 1
    enabled: true
EOF
chmod a+r "$case7_config"
# Re-bootstrap with the updated URL so /etc/overmind/worker.env matches
# the broker URL the in-host RabbitMQ is reachable at (via host network).
# SC2024: redirect is performed by the invoking shell (root), not sudo — intentional.
# shellcheck disable=SC2024
sudo -u overmind "$overmind_bin" --config "$case7_config" \
  bootstrap-worker "$WORKER_ID" \
  --ssh-identity "$MASTER_SSH_KEY" \
  >"$WORK_DIR/case7-bootstrap.stdout" 2>"$WORK_DIR/case7-bootstrap.stderr" \
  || fail "case 7: re-bootstrap with updated AMQP URL failed
$(cat "$WORK_DIR/case7-bootstrap.stderr")"

# Bootstrap-worker now blocks on consumer registration internally
# (Issue #15), so the historical rabbitmqctl polling loop here is
# redundant — removed.

case7_stdout="$WORK_DIR/case7.stdout"
case7_stderr="$WORK_DIR/case7.stderr"
case7_start=$SECONDS
set +e
# SC2024: redirect is performed by the invoking shell (root), not sudo — intentional.
# shellcheck disable=SC2024
sudo -u overmind "$overmind_bin" \
  --config "$case7_config" submit-test-job "$WORKER_ID" \
  >"$case7_stdout" 2>"$case7_stderr"
case7_exit=$?
set -e
case7_dur=$((SECONDS - case7_start))
[[ "$case7_exit" -eq 0 ]] || fail "case 7: submit-test-job exit=$case7_exit (${case7_dur}s)
--- master stderr ---
$(cat "$case7_stderr")"
(( case7_dur <= 30 )) || fail "case 7: took ${case7_dur}s; expected ≤ 30 s"
grep -Eq "done exit=0" "$case7_stderr" \
  || fail "case 7: master stderr missing 'done exit=0', got:
$(cat "$case7_stderr")"
ok "case 7 passed (${case7_dur}s)"

# Clean up the consumer queue.
rabbitmqctl delete_queue "test.jobs.${WORKER_ID}" >/dev/null 2>&1 || true

log "all cases passed"
exit 0
