#!/usr/bin/env bash
# scripts/test/smoke.sh — Slice 1 acceptance-criteria assertions.
# Run on the master host AFTER scripts/install.sh completes.
# Exit 0 if all checks pass; non-zero otherwise.
# shellcheck disable=SC2016,SC2317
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

exit "$fail"
