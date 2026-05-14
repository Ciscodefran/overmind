#!/usr/bin/env bash
# scripts/test/smoke.sh — Slice 1 acceptance-criteria assertions.
# Run on the master host AFTER scripts/install.sh completes.
# Exit 0 if all checks pass; non-zero otherwise.
# shellcheck disable=SC2016,SC2317,SC2329
set -euo pipefail

fail=0
check() {
  local desc=$1 cmd=$2
  if eval "$cmd"; then
    printf 'PASS  %s\n' "$desc"
  else
    printf 'FAIL  %s\n' "$desc"
    fail=1
  fi
}

# Helper: lines in `exportfs -v` output that belong to /srv/overmind
overmind_exports() { exportfs -v | awk '$1 == "/srv/overmind"'; }

# --- systemd services ---
check "overmind.service active"       'systemctl is-active --quiet overmind'
check "rabbitmq-server active"        'systemctl is-active --quiet rabbitmq-server'
check "nfs-kernel-server active"      'systemctl is-active --quiet nfs-kernel-server'
check "docker active"                 'systemctl is-active --quiet docker'

# --- overmind user (symbolic, not numeric) ---
check "overmind user exists"          'getent passwd overmind >/dev/null'
check "overmind group exists"         'getent group  overmind >/dev/null'
check "/home/overmind owned"          'test "$(stat -c "%U:%G" /home/overmind)" = "overmind:overmind"'
check "overmind in docker group"      'id -nG overmind | tr " " "\n" | grep -qx docker'

# --- service directories ---
check "/srv/overmind owner+mode"      'test "$(stat -c "%U:%G %a" /srv/overmind)" = "overmind:overmind 750"'
check "/srv/overmind/auth"            'test "$(stat -c "%U:%G %a" /srv/overmind/auth)" = "overmind:overmind 750"'
check "/srv/overmind/projects"        'test "$(stat -c "%U:%G %a" /srv/overmind/projects)" = "overmind:overmind 750"'
check "/srv/overmind/worktrees-meta"  'test "$(stat -c "%U:%G %a" /srv/overmind/worktrees-meta)" = "overmind:overmind 750"'
check "/var/lib/overmind owned"       'test "$(stat -c "%U:%G" /var/lib/overmind)" = "overmind:overmind"'

# --- SSH key ---
check "ssh privkey 0600"              'test "$(stat -c "%a" /home/overmind/.ssh/id_ed25519)" = "600"'
check "ssh pubkey exists"             'test -f /home/overmind/.ssh/id_ed25519.pub'

# --- NFS export (managed file, exactly one line, root_squash) ---
check "managed export file exists"    'test -f /etc/exports.d/overmind.exports'
check "managed export file 1 line"    'test "$(wc -l < /etc/exports.d/overmind.exports)" -eq 1'
check "/etc/exports untouched"        '! grep -qE "^[[:space:]]*/srv/overmind\b" /etc/exports'
check "exportfs has 1 overmind line"  'test "$(overmind_exports | wc -l)" -eq 1'
check "export honors root_squash"     '! overmind_exports | grep -q "no_root_squash"'
check "export has no anonuid=1000"    '! overmind_exports | grep -qE "anonuid=1000|anongid=1000"'

# --- binary ---
check "binary at /usr/local/bin"      'test -x /usr/local/bin/overmind'
check "binary --version works"        '/usr/local/bin/overmind --version | grep -q "^overmind "'
check "overmind-worker on PATH"        'test -x /usr/local/bin/overmind-worker'

# --- live ping: prove end-to-end round-trip as the overmind user ---
# Runs the entire master ↔ worker ↔ Docker round-trip under `sudo -u overmind`
# so that the host user (whoever ran smoke.sh) does NOT need to be in the
# docker group. This preserves the privilege boundary install.sh sets up.
# May take up to ~30 s on first run if busybox:latest still needs pulling.
live_ping() {
  local worker_id worker_log stdout_file stderr_file config_file
  local worker_pid=""
  local exit_code=0
  worker_id="smoke-ping-$$-$(date +%s)"
  worker_log="$(mktemp -t overmind-smoke-worker.XXXXXX)"
  stdout_file="$(mktemp -t overmind-smoke-out.XXXXXX)"
  stderr_file="$(mktemp -t overmind-smoke-err.XXXXXX)"
  config_file="$(mktemp -t overmind-smoke-config.XXXXXX.yaml)"

  cat >"$config_file" <<EOF
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
workers:
  - id: ${worker_id}
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
EOF
  # The 'overmind' user has to read this file from its own process.
  chmod a+r "$config_file"

  # Positive smoke check: status loads + validates the temp config.
  if ! sudo -u overmind /usr/local/bin/overmind --config "$config_file" status >/dev/null 2>"$stderr_file"; then
    printf 'live_ping: status failed against tmp config\n--- stderr ---\n' >&2
    cat "$stderr_file" >&2
    rm -f "$worker_log" "$stdout_file" "$stderr_file" "$config_file"
    return 1
  fi

  # shellcheck disable=SC2024
  sudo -u overmind /usr/local/bin/overmind-worker --id "$worker_id" \
    >"$worker_log" 2>&1 &
  worker_pid=$!

  local end=$((SECONDS + 10))
  while (( SECONDS < end )); do
    if rabbitmqctl list_consumers 2>/dev/null \
        | awk '{print $1}' | grep -qx "test.jobs.${worker_id}"; then
      break
    fi
    sleep 0.2
  done

  if ! rabbitmqctl list_consumers 2>/dev/null \
      | awk '{print $1}' | grep -qx "test.jobs.${worker_id}"; then
    printf 'live_ping: worker never registered as consumer within 10s\n--- worker log ---\n' >&2
    cat "$worker_log" >&2
    exit_code=1
  else
    set +e
    # shellcheck disable=SC2024
    sudo -u overmind /usr/local/bin/overmind --config "$config_file" submit-test-job "$worker_id" \
      >"$stdout_file" 2>"$stderr_file"
    exit_code=$?
    set -e

    if (( exit_code != 0 )); then
      printf 'live_ping: submit-test-job exit=%d\n--- master stderr ---\n' "$exit_code" >&2
      cat "$stderr_file" >&2
      printf '\n--- worker log ---\n' >&2
      cat "$worker_log" >&2
    elif ! grep -Eq "done exit=0" "$stderr_file"; then
      printf 'live_ping: submit succeeded but master stderr missing "done exit=0"\n' >&2
      cat "$stderr_file" >&2
      exit_code=1
    fi
  fi

  if [[ -n "$worker_pid" ]] && kill -0 "$worker_pid" 2>/dev/null; then
    kill "$worker_pid" 2>/dev/null || true
    wait "$worker_pid" 2>/dev/null || true
  fi
  if command -v rabbitmqctl >/dev/null 2>&1; then
    rabbitmqctl delete_queue "test.jobs.${worker_id}" >/dev/null 2>&1 || true
  fi
  rm -f "$worker_log" "$stdout_file" "$stderr_file" "$config_file"

  return "$exit_code"
}

check "live ping (overmind round-trip)" 'live_ping'

exit "$fail"
