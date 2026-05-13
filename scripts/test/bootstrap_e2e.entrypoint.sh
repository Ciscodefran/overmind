#!/usr/bin/env bash
# scripts/test/bootstrap_e2e.entrypoint.sh — runs once inside the disposable
# worker container to set up the overmind user + sshd unit, then exec's
# systemd as PID 1. Mounted into the container at /seed/entrypoint.sh by
# bootstrap_e2e.compose.yaml.
set -e
export DEBIAN_FRONTEND=noninteractive

# One-time guard: when systemd respawns this container layer on reboot,
# /seed/.bootstrap-done is preserved and we skip the slow apt path.
SEED_DONE=/seed/.bootstrap-done
if [[ ! -f "$SEED_DONE" ]]; then
  apt-get update -qq
  apt-get install -y -qq --no-install-recommends \
    openssh-server sudo systemd systemd-sysv ca-certificates curl
  groupadd -g 1000 overmind 2>/dev/null || true
  id -u overmind >/dev/null 2>&1 || useradd -m -u 1000 -g 1000 -s /bin/bash overmind
  usermod -aG sudo overmind
  echo 'overmind ALL=(ALL) NOPASSWD: ALL' >/etc/sudoers.d/overmind
  chmod 0440 /etc/sudoers.d/overmind
  install -d -m 0700 -o overmind -g overmind /home/overmind/.ssh
  cp /seed/id_ed25519.pub /home/overmind/.ssh/authorized_keys
  chown overmind:overmind /home/overmind/.ssh/authorized_keys
  chmod 0600 /home/overmind/.ssh/authorized_keys
  ssh-keygen -A
  systemctl enable ssh.service
  touch "$SEED_DONE"
fi

# Hand off to systemd as PID 1. The compose stop_signal=SIGRTMIN+3 makes
# `docker stop` shut systemd down cleanly.
exec /sbin/init
