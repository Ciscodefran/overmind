#!/usr/bin/env bash
# scripts/worker-bootstrap.sh — Slice 4 remote bootstrap payload.
# Piped to the worker over `ssh ... bash -s -- <args>` from the master.
# The systemd unit body lives in systemd/overmind-worker.service and is
# rendered + scp'd by the master; this script must never re-render it.
# Drift guarded by script_does_not_embed_systemd_unit in
# crates/master/tests/bootstrap.rs. Full step inventory: spec §8.
# shellcheck disable=SC2317
set -Eeuo pipefail
shopt -s inherit_errexit
IFS=$'\n\t'

# ===== Positional args =====
if [[ $# -ne 7 ]]; then
  printf '[ERR] usage: worker-bootstrap.sh <worker-id> <bin-sha> <unit-sha> <env-sha> <remote-tmpdir> <nfs-host> <docker-registry> (got %d args)\n' "$#" >&2
  exit 2
fi
WORKER_ID="$1"
EXPECTED_BIN_SHA="$2"
EXPECTED_UNIT_SHA="$3"
EXPECTED_ENV_SHA="$4"
REMOTE_TMPDIR="$5"
NFS_HOST="$6"
DOCKER_REGISTRY="$7"
# The master `mktemp -d`'s this directory (mode 0700, owned by ssh_user)
# before scp'ing the binary, rendered unit, and env file into it. Files
# derived from REMOTE_TMPDIR are kept on names the master also knows so
# the two sides stay in sync without an extra round-trip.
REMOTE_TMP_BIN="${REMOTE_TMPDIR}/overmind-worker"
REMOTE_TMP_UNIT="${REMOTE_TMPDIR}/overmind-worker.service"
REMOTE_TMP_ENV="${REMOTE_TMPDIR}/worker.env"

# ===== Globals =====
SUDO=""
BIN_CHANGED=0
UNIT_CHANGED=0
ENV_CHANGED=0
CURRENT_STEP="(init)"
INSTALL_BIN=/usr/local/bin/overmind-worker
INSTALL_UNIT=/etc/systemd/system/overmind-worker.service
INSTALL_ENV=/etc/overmind/worker.env

# Clean up the master-allocated tmpdir on any exit path (success, ERR
# trap, or unhandled signal). The `|| true` keeps cleanup non-fatal if
# the directory was already removed or never created.
trap 'rm -rf "${REMOTE_TMPDIR:-}" 2>/dev/null || true' EXIT

# ===== Logging =====
log_step() { printf '[STEP] %02d %s\n' "$1" "$2" >&2; }
log_skip() { printf '[SKIP] %02d %s: %s\n' "$1" "$2" "$3" >&2; }
log_err()  { printf '[ERR] %02d %s: %s\n' "$1" "$2" "$3" >&2; }
log_info() { printf '[INFO] %02d %s: %s\n' "$1" "$2" "$3" >&2; }

# ===== Error trap =====
on_error() {
  local exit_code=$1 line=$2 cmd=$3
  printf '[ERR] step %s aborted at line %d: %s (exit %d)\n' "$CURRENT_STEP" "$line" "$cmd" "$exit_code" >&2
  exit "$exit_code"
}
trap 'on_error $? $LINENO "$BASH_COMMAND"' ERR

# ===== Helpers =====
sha256_of() { sha256sum "$1" | awk '{print $1}'; }
sha256_or_empty() {
  local p=$1
  if [[ -f "$p" ]]; then sha256_of "$p"; else printf ''; fi
}

# ===== Step 00: preflight =====
step_00_preflight() {
  CURRENT_STEP="00 preflight"
  log_step 0 preflight
  if [[ "$(id -u)" -eq 0 ]]; then
    SUDO=""
  elif sudo -n true 2>/dev/null; then
    SUDO="sudo -n"
  else
    log_err 0 preflight "need root or passwordless sudo for user '$(id -un)'"
    exit 1
  fi
  if [[ ! -r /etc/os-release ]]; then
    log_err 0 preflight "/etc/os-release not readable"
    exit 1
  fi
  local os_id os_ver os_major
  os_id=$(awk -F= '$1=="ID"{gsub(/"/,""); print $2}' /etc/os-release)
  os_ver=$(awk -F= '$1=="VERSION_ID"{gsub(/"/,""); print $2}' /etc/os-release)
  os_major=${os_ver%%.*}
  if [[ "$os_id" != "ubuntu" ]]; then
    log_err 0 preflight "Ubuntu only; detected: ${os_id:-unknown} ${os_ver:-?}. macOS worker bootstrap is out of scope for Slice 4."
    exit 1
  fi
  if [[ "${os_major:-0}" -lt 22 ]]; then
    log_err 0 preflight "Ubuntu 22.04+ required; detected: ${os_ver:-unknown}"
    exit 1
  fi
  for arg_name in WORKER_ID EXPECTED_BIN_SHA EXPECTED_UNIT_SHA EXPECTED_ENV_SHA REMOTE_TMPDIR NFS_HOST DOCKER_REGISTRY; do
    local v="${!arg_name}"
    if [[ -z "$v" ]]; then
      log_err 0 preflight "positional arg $arg_name is empty"
      exit 1
    fi
  done
  if [[ ! -d "$REMOTE_TMPDIR" ]]; then
    log_err 0 preflight "REMOTE_TMPDIR '$REMOTE_TMPDIR' does not exist or is not a directory"
    exit 1
  fi
  log_info 0 preflight "ubuntu $os_ver, SUDO='${SUDO:-(none — root)}'"
}

# ===== Step 01: uid-check =====
step_01_uid_check() {
  CURRENT_STEP="01 uid-check"
  log_step 1 uid-check
  if ! getent passwd overmind >/dev/null; then
    log_err 1 uid-check "overmind user does not exist (PRD §5.1 prerequisite)"
    exit 1
  fi
  if ! getent group overmind >/dev/null; then
    log_err 1 uid-check "overmind group does not exist"
    exit 1
  fi
  local u g gg
  u=$(id -u overmind)
  g=$(id -g overmind)
  gg=$(getent group overmind | awk -F: '{print $3}')
  if [[ "$u" != "1000" || "$g" != "1000" || "$gg" != "1000" ]]; then
    log_err 1 uid-check "Linux worker 'overmind' user must be UID/GID 1000:1000 (got u=$u g=$g group-gid=$gg)"
    exit 1
  fi
  log_info 1 uid-check "overmind=1000:1000 ok"
}

# ===== Step 02: apt-install =====
APT_PACKAGES=(docker.io nfs-common tini git curl jq)
step_02_apt_install() {
  CURRENT_STEP="02 apt-install"
  log_step 2 apt-install
  local missing=()
  for pkg in "${APT_PACKAGES[@]}"; do
    if ! dpkg -s "$pkg" >/dev/null 2>&1; then
      missing+=("$pkg")
    fi
  done
  if [[ ${#missing[@]} -eq 0 ]]; then
    log_skip 2 apt-install "all packages present"
    return 0
  fi
  log_info 2 apt-install "installing: ${missing[*]}"
  $SUDO apt-get update -qq
  DEBIAN_FRONTEND=noninteractive $SUDO apt-get install -y -qq --no-install-recommends "${missing[@]}"
}

# ===== Step 03: docker-group =====
step_03_docker_group() {
  CURRENT_STEP="03 docker-group"
  log_step 3 docker-group
  if id -nG overmind | tr ' ' '\n' | grep -qx docker; then
    log_skip 3 docker-group "overmind already in docker group"
    return 0
  fi
  $SUDO usermod -aG docker overmind
}

# ===== Step 03.7: /etc/docker/daemon.json insecure-registries (Slice 6) =====
DOCKER_DAEMON_JSON=/etc/docker/daemon.json

step_03_7_docker_daemon_json() {
  CURRENT_STEP="03.7 docker-daemon-json"
  log_step 3 docker-daemon-json

  # jq is in APT_PACKAGES (already present from slice 4 step 02).
  if ! command -v jq >/dev/null 2>&1; then
    log_err 3 docker-daemon-json "jq not on PATH (apt-install step should have provided it)"
    exit 1
  fi

  local current desired current_sha desired_sha
  if [[ -s "$DOCKER_DAEMON_JSON" ]]; then
    current=$(cat "$DOCKER_DAEMON_JSON")
  else
    current='{}'
  fi
  # Merge: preserve any other operator dockerd keys (storage-driver,
  # etc.) AND preserve any pre-existing entries in `insecure-registries`
  # (per Codex PR review high finding #2). The previous implementation
  # replaced the whole array, silently breaking workers that already
  # trusted another internal registry. `unique` keeps the array
  # de-duplicated when this step runs more than once with the same
  # value.
  desired=$(printf '%s' "$current" | jq --arg r "$DOCKER_REGISTRY" \
    '."insecure-registries" = ((."insecure-registries" // []) + [$r] | unique)')
  current_sha=$(printf '%s' "$current" | sha256sum | awk '{print $1}')
  desired_sha=$(printf '%s' "$desired" | sha256sum | awk '{print $1}')

  if [[ "$current_sha" == "$desired_sha" ]]; then
    log_skip 3 docker-daemon-json "daemon.json already correct"
    return 0
  fi

  $SUDO install -d -m 0755 -o root -g root /etc/docker
  local tmp
  tmp=$(mktemp)
  printf '%s\n' "$desired" > "$tmp"
  $SUDO install -m 0644 -o root -g root "$tmp" "$DOCKER_DAEMON_JSON"
  rm -f "$tmp"
  $SUDO systemctl restart docker.service
  log_info 3 docker-daemon-json "daemon.json updated; docker restarted"
}

# ===== Step 03.5: NFS fstab + mount (Slice 5) =====
NFS_FSTAB_BEGIN="# >>> overmind nfs <<<"
NFS_FSTAB_END="# >>> end overmind nfs <<<"
NFS_MOUNTPOINT="/mnt/overmind"

step_03_5_fstab_mount() {
  CURRENT_STEP="03.5 fstab-mount"
  log_step 3 fstab-mount
  $SUDO install -d -m 0755 -o root -g root "$NFS_MOUNTPOINT"

  # Idempotency: only mutate /etc/fstab when the existing managed block
  # differs from the desired one. The AC's "exactly one entry" check is
  # necessary but not sufficient — we must also not rewrite when the
  # content is already correct, so re-bootstrap of a correct host is a
  # true no-op for /etc/fstab.
  local desired_block current_block
  desired_block=$(printf '%s\n%s:/srv/overmind %s nfs4 _netdev,nfsvers=4.2,hard,intr 0 0\n%s' \
    "$NFS_FSTAB_BEGIN" "$NFS_HOST" "$NFS_MOUNTPOINT" "$NFS_FSTAB_END")
  current_block=$(sed -n "\|$NFS_FSTAB_BEGIN|,\|$NFS_FSTAB_END|p" /etc/fstab)

  local fstab_changed=0
  if [[ "$current_block" != "$desired_block" ]]; then
    $SUDO sed -i "\|$NFS_FSTAB_BEGIN|,\|$NFS_FSTAB_END|d" /etc/fstab
    printf '%s\n' "$desired_block" | $SUDO tee -a /etc/fstab >/dev/null
    fstab_changed=1
    log_info 3 fstab-mount "fstab block updated"
  else
    log_skip 3 fstab-mount "fstab block unchanged"
  fi

  # Mount only when the block changed or /mnt/overmind is not yet a
  # mountpoint. A re-bootstrap of a correctly-mounted worker performs
  # zero mount syscalls; only the cheap verifications below still run.
  if [[ "$fstab_changed" -eq 1 ]] || ! mountpoint -q "$NFS_MOUNTPOINT"; then
    if ! $SUDO mount -a; then
      log_err 3 fstab-mount "'mount -a' failed; check NFS server reachability at $NFS_HOST"
      exit 1
    fi
  fi
  if ! mountpoint -q "$NFS_MOUNTPOINT"; then
    log_err 3 fstab-mount "$NFS_MOUNTPOINT did not mount after 'mount -a'"
    exit 1
  fi

  # AC: marker present + owner UID is 1000.
  local marker="$NFS_MOUNTPOINT/test-marker.txt"
  if [[ ! -e "$marker" ]]; then
    log_err 3 fstab-mount "marker missing at $marker — master needs install.sh step 06.7 or 'overmind reset-nfs-marker'"
    exit 1
  fi
  local owner
  owner=$(stat -c '%u' "$marker")
  if [[ "$owner" != "1000" ]]; then
    log_err 3 fstab-mount "marker owner UID=$owner, expected 1000 (NFS UID contract broken)"
    exit 1
  fi
  log_info 3 fstab-mount "mounted $NFS_MOUNTPOINT, marker UID ok"
}

# ===== Step 04: /var/overmind layout =====
VAR_OVERMIND_DIRS=(build-cache lanes state worktrees-meta)
step_04_var_overmind_layout() {
  CURRENT_STEP="04 var-overmind-layout"
  log_step 4 var-overmind-layout
  for d in "${VAR_OVERMIND_DIRS[@]}"; do
    $SUDO install -d -m 0750 -o 1000 -g 1000 "/var/overmind/$d"
  done
}

# ===== Step 05: install worker binary =====
step_05_install_worker_binary() {
  CURRENT_STEP="05 install-worker-binary"
  log_step 5 install-worker-binary
  if [[ ! -f "$REMOTE_TMP_BIN" ]]; then
    log_err 5 install-worker-binary "scp'd binary missing at $REMOTE_TMP_BIN"
    exit 1
  fi
  local candidate_sha installed_sha
  candidate_sha=$(sha256_of "$REMOTE_TMP_BIN")
  if [[ "$candidate_sha" != "$EXPECTED_BIN_SHA" ]]; then
    log_err 5 install-worker-binary "scp'd binary sha mismatch (expected=$EXPECTED_BIN_SHA got=$candidate_sha)"
    exit 1
  fi
  installed_sha=$(sha256_or_empty "$INSTALL_BIN")
  if [[ "$candidate_sha" == "$installed_sha" ]]; then
    log_skip 5 install-worker-binary "binary unchanged ($installed_sha)"
  else
    $SUDO install -m 0755 -o root -g root "$REMOTE_TMP_BIN" "$INSTALL_BIN"
    BIN_CHANGED=1
    log_info 5 install-worker-binary "installed $INSTALL_BIN"
  fi
  rm -f "$REMOTE_TMP_BIN"
}

# ===== Step 06: /etc/overmind layout =====
step_06_etc_overmind_layout() {
  CURRENT_STEP="06 etc-overmind-layout"
  log_step 6 etc-overmind-layout
  $SUDO install -d -m 0755 -o root -g root /etc/overmind
}

# ===== Step 07: install systemd unit =====
step_07_install_systemd_unit() {
  CURRENT_STEP="07 install-systemd-unit"
  log_step 7 install-systemd-unit
  if [[ ! -f "$REMOTE_TMP_UNIT" ]]; then
    log_err 7 install-systemd-unit "scp'd unit missing at $REMOTE_TMP_UNIT"
    exit 1
  fi
  local candidate_sha installed_sha
  candidate_sha=$(sha256_of "$REMOTE_TMP_UNIT")
  if [[ "$candidate_sha" != "$EXPECTED_UNIT_SHA" ]]; then
    log_err 7 install-systemd-unit "scp'd unit sha mismatch (expected=$EXPECTED_UNIT_SHA got=$candidate_sha)"
    exit 1
  fi
  installed_sha=$(sha256_or_empty "$INSTALL_UNIT")
  if [[ "$candidate_sha" == "$installed_sha" ]]; then
    log_skip 7 install-systemd-unit "unit unchanged ($installed_sha)"
  else
    $SUDO install -m 0644 -o root -g root "$REMOTE_TMP_UNIT" "$INSTALL_UNIT"
    UNIT_CHANGED=1
    log_info 7 install-systemd-unit "installed $INSTALL_UNIT"
  fi
  rm -f "$REMOTE_TMP_UNIT"
}

# ===== Step 08: install env file =====
step_08_install_env_file() {
  CURRENT_STEP="08 install-env-file"
  log_step 8 install-env-file
  if [[ ! -f "$REMOTE_TMP_ENV" ]]; then
    log_err 8 install-env-file "scp'd env file missing at $REMOTE_TMP_ENV"
    exit 1
  fi
  local candidate_sha installed_sha
  candidate_sha=$(sha256_of "$REMOTE_TMP_ENV")
  if [[ "$candidate_sha" != "$EXPECTED_ENV_SHA" ]]; then
    log_err 8 install-env-file "scp'd env file sha mismatch (expected=$EXPECTED_ENV_SHA got=$candidate_sha)"
    exit 1
  fi
  installed_sha=$(sha256_or_empty "$INSTALL_ENV")
  if [[ "$candidate_sha" == "$installed_sha" ]]; then
    log_skip 8 install-env-file "env file unchanged ($installed_sha)"
  else
    $SUDO install -m 0600 -o root -g root "$REMOTE_TMP_ENV" "$INSTALL_ENV"
    ENV_CHANGED=1
    log_info 8 install-env-file "installed $INSTALL_ENV"
  fi
  rm -f "$REMOTE_TMP_ENV"
}

# ===== Step 09: daemon-reload =====
# env-file changes don't require daemon-reload — systemd re-reads
# EnvironmentFile= on each unit start.
step_09_daemon_reload() {
  CURRENT_STEP="09 daemon-reload"
  log_step 9 daemon-reload
  if [[ "$UNIT_CHANGED" -eq 1 ]]; then
    $SUDO systemctl daemon-reload
    log_info 9 daemon-reload "reloaded"
  else
    log_skip 9 daemon-reload "unit unchanged"
  fi
}

# ===== Step 10: enable =====
step_10_enable() {
  CURRENT_STEP="10 enable"
  log_step 10 enable
  if $SUDO systemctl is-enabled --quiet overmind-worker.service; then
    log_skip 10 enable "already enabled"
  else
    $SUDO systemctl enable overmind-worker.service
  fi
}

# ===== Step 11: start-or-restart =====
step_11_start_or_restart() {
  CURRENT_STEP="11 start-or-restart"
  log_step 11 start-or-restart
  if [[ "$BIN_CHANGED" -eq 1 || "$UNIT_CHANGED" -eq 1 || "$ENV_CHANGED" -eq 1 ]]; then
    $SUDO systemctl restart overmind-worker.service
    log_info 11 start-or-restart "restarted (bin_changed=$BIN_CHANGED unit_changed=$UNIT_CHANGED env_changed=$ENV_CHANGED)"
  elif ! $SUDO systemctl is-active --quiet overmind-worker.service; then
    $SUDO systemctl start overmind-worker.service
    log_info 11 start-or-restart "started cold"
  else
    log_skip 11 start-or-restart "service already active and unchanged; not restarting"
  fi
}

# ===== Step 12: verify-active =====
step_12_verify_active() {
  CURRENT_STEP="12 verify-active"
  log_step 12 verify-active
  if ! $SUDO systemctl is-active --quiet overmind-worker.service; then
    log_err 12 verify-active "service is not active; recent journal:"
    $SUDO journalctl -u overmind-worker.service -n 20 --no-pager >&2 || true
    exit 1
  fi
}

# ===== Step 13: summary =====
step_13_summary() {
  CURRENT_STEP="13 summary"
  log_step 13 summary
  printf 'bootstrap OK worker=%s bin_changed=%d unit_changed=%d env_changed=%d\n' "$WORKER_ID" "$BIN_CHANGED" "$UNIT_CHANGED" "$ENV_CHANGED"
}

# ===== Main =====
main() {
  step_00_preflight
  step_01_uid_check
  step_02_apt_install
  step_03_docker_group
  step_03_7_docker_daemon_json
  step_03_5_fstab_mount
  step_04_var_overmind_layout
  step_05_install_worker_binary
  step_06_etc_overmind_layout
  step_07_install_systemd_unit
  step_08_install_env_file
  step_09_daemon_reload
  step_10_enable
  step_11_start_or_restart
  step_12_verify_active
  step_13_summary
}

main "$@"
