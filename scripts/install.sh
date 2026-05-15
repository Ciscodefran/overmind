#!/usr/bin/env bash
# scripts/install.sh — Overmind master self-installer (Phase 1 / Slice 1)
# See docs/superpowers/specs/2026-05-09-master-self-install-design.md
set -Eeuo pipefail
shopt -s inherit_errexit
IFS=$'\n\t'

# ===== Globals =====
readonly INSTALLER_VERSION="0.1.0"
readonly PRIVATE_NETWORK_CIDR_DEFAULT="100.64.0.0/10"

ORIG_ARGS=("$@")
SOURCE_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CURRENT_STEP="(init)"
PRIVATE_NETWORK_CIDR=""
OVERMIND_BIN_CHANGED=0
OVERMIND_UNIT_CHANGED=0
# Populated by main() right after step 02 — the overmind user's actual home
# (which may differ from /home/overmind if the user pre-existed with a
# system-allocated home like /var/lib/overmind).
OVERMIND_HOME=""
SSH_KEY=""
CARGO_BIN=""

# ===== Logging =====
log_info() { printf '[overmind-install] [INFO] %s\n' "$*" >&2; }
log_warn() { printf '[overmind-install] [WARN] %s\n' "$*" >&2; }
log_err()  { printf '[overmind-install] [ERR ] %s\n' "$*" >&2; }
log_step() { printf '[overmind-install] [STEP] %s\n' "$*" >&2; }

# ===== Error trap =====
on_error() {
  local exit_code=$1 line=$2 cmd=$3 funcs=$4
  log_err "step ${CURRENT_STEP} failed at ${BASH_SOURCE[1]:-?}:${line}"
  log_err "  in function: ${funcs}"
  log_err "  command:     ${cmd}"
  log_err "  exit code:   ${exit_code}"
  log_err "  re-run:      sudo $0 ${ORIG_ARGS[*]}"
  exit "$exit_code"
}
trap 'on_error $? $LINENO "$BASH_COMMAND" "${FUNCNAME[*]:-MAIN}"' ERR

# ===== Lib =====
# shellcheck source=scripts/lib/cidr.sh
# shellcheck disable=SC1091
source "${SOURCE_ROOT}/scripts/lib/cidr.sh"

# ===== Helpers =====
usage() {
  cat <<'EOF'
overmind master self-installer

USAGE:
  sudo ./scripts/install.sh [OPTIONS]

OPTIONS:
  --private-network-cidr CIDR   CIDR allowed to mount the NFS export
                                (default: env OVERMIND_PRIVATE_NETWORK_CIDR
                                 or 100.64.0.0/10)
  --help, -h                    Show this help and exit
  --version                     Print installer version and exit

ENV:
  OVERMIND_PRIVATE_NETWORK_CIDR   Same as --private-network-cidr; flag wins.
EOF
}

parse_args() {
  PRIVATE_NETWORK_CIDR="${OVERMIND_PRIVATE_NETWORK_CIDR:-${PRIVATE_NETWORK_CIDR_DEFAULT}}"
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --private-network-cidr)
        [[ $# -ge 2 ]] || { log_err "--private-network-cidr requires a value"; usage; exit 2; }
        PRIVATE_NETWORK_CIDR="$2"; shift 2 ;;
      --private-network-cidr=*)
        PRIVATE_NETWORK_CIDR="${1#*=}"; shift ;;
      --help|-h) usage; exit 0 ;;
      --version) printf 'overmind-install %s\n' "$INSTALLER_VERSION"; exit 0 ;;
      *) log_err "unknown argument: $1"; usage; exit 2 ;;
    esac
  done
}

step() {
  local num=$1 desc=$2 fn=$3 guard=$4
  CURRENT_STEP="${num} ${desc}"
  if "$guard"; then
    log_info "step ${num} (${desc}): skipping (already done)"
  else
    log_step "step ${num} (${desc}): running"
    "$fn"
  fi
}

# ===== Step 00: preflight =====
is_done_00() { return 1; }  # always run preflight

step_00_preflight() {
  if [[ "$(id -u)" -ne 0 ]]; then
    log_err "must be run as root (use sudo)"
    exit 1
  fi

  if [[ ! -r /etc/os-release ]]; then
    log_err "/etc/os-release not readable; cannot verify Ubuntu"
    exit 1
  fi
  local ubuntu_id ubuntu_version_id ubuntu_major
  ubuntu_id="$(awk -F= '$1=="ID"{gsub(/"/,""); print $2}' /etc/os-release)"
  ubuntu_version_id="$(awk -F= '$1=="VERSION_ID"{gsub(/"/,""); print $2}' /etc/os-release)"
  if [[ "${ubuntu_id}" != "ubuntu" ]]; then
    log_err "Ubuntu only; detected: ${ubuntu_id:-unknown}. macOS master is out of scope for Phase 1."
    exit 1
  fi
  ubuntu_major="${ubuntu_version_id%%.*}"
  if [[ "${ubuntu_major:-0}" -lt 22 ]]; then
    log_err "Ubuntu 22.04+ required; detected: ${ubuntu_version_id:-unknown}"
    exit 1
  fi

  if ! validate_cidr "$PRIVATE_NETWORK_CIDR"; then
    log_err "invalid --private-network-cidr: '$PRIVATE_NETWORK_CIDR'"
    exit 1
  fi

  if ! command -v tailscale >/dev/null 2>&1 \
       || ! tailscale status >/dev/null 2>&1 \
       || [[ -z "$(tailscale ip -4 2>/dev/null || true)" ]]; then
    log_warn "tailscale not detected. If you intend to deploy on Tailscale, run 'tailscale up' before connecting workers. Continuing with private-network CIDR=${PRIVATE_NETWORK_CIDR}..."
  fi

  log_info "preflight OK (cidr=${PRIVATE_NETWORK_CIDR}, ubuntu ${ubuntu_version_id})"
}

# ===== Step 01: apt install =====
APT_PACKAGES=(
  rabbitmq-server
  nfs-kernel-server
  docker.io
  docker-compose-v2
  tini
  git
  curl
  jq
  sqlite3
  build-essential
  rsync
  shellcheck
)

is_done_01() {
  local pkg
  for pkg in "${APT_PACKAGES[@]}"; do
    dpkg -s "$pkg" >/dev/null 2>&1 || return 1
  done
  return 0
}

step_01_apt() {
  log_info "apt-get update"
  apt-get update -qq
  log_info "apt-get install ${APT_PACKAGES[*]}"
  DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends "${APT_PACKAGES[@]}"
}

# ===== Step 02: overmind system user (allocator-chosen UID, see spec §3 D9) =====
is_done_02() { getent passwd overmind >/dev/null; }

step_02_user() {
  log_info "creating overmind system user (allocator-chosen UID)"
  useradd --system --create-home --shell /bin/bash overmind
}

# ===== Step 03: service directories (overmind:overmind, mode 0750) =====
SERVICE_DIRS=(
  /srv/overmind
  /srv/overmind/auth
  /srv/overmind/projects
  /srv/overmind/worktrees-meta
  /var/lib/overmind
  /var/lib/overmind/source
  /var/lib/overmind/build
  /var/lib/overmind/registry
)

is_done_03() {
  local dir
  for dir in "${SERVICE_DIRS[@]}"; do
    [[ -d "$dir" ]] || return 1
    [[ "$(stat -c '%U:%G %a' "$dir" 2>/dev/null || true)" == "overmind:overmind 750" ]] || return 1
  done
  return 0
}

step_03_dirs() {
  local dir
  for dir in "${SERVICE_DIRS[@]}"; do
    install -d -m 0750 -o overmind -g overmind "$dir"
  done
}

# ===== Step 04: ed25519 SSH keypair for the overmind user =====
# SSH_KEY is set in main() once OVERMIND_HOME is resolved (after step 02).

is_done_04() {
  [[ -f "$SSH_KEY" ]] || return 1
  [[ "$(stat -c '%a' "$SSH_KEY" 2>/dev/null || true)" == "600" ]]
}

step_04_ssh() {
  install -d -m 0700 -o overmind -g overmind "${OVERMIND_HOME}/.ssh"
  sudo -u overmind ssh-keygen -t ed25519 -N '' -C "overmind-master@$(hostname)" -f "$SSH_KEY"
}

# ===== Step 05: NFS export via /etc/exports.d/overmind.exports (spec §3 D6, D7) =====
NFS_EXPORTS_FILE=/etc/exports.d/overmind.exports

_desired_export_line() {
  printf '/srv/overmind %s(rw,sync,root_squash,no_subtree_check)' "$PRIVATE_NETWORK_CIDR"
}

is_done_05() {
  [[ -f "$NFS_EXPORTS_FILE" ]] || return 1
  local actual desired
  desired="$(_desired_export_line)"
  actual="$(cat "$NFS_EXPORTS_FILE" 2>/dev/null || true)"
  [[ "$actual" == "$desired" ]]
}

step_05_nfs() {
  install -d -m 0755 -o root -g root /etc/exports.d
  local tmp
  tmp="$(mktemp)"
  _desired_export_line > "$tmp"
  printf '\n' >> "$tmp"  # trailing newline for cleanliness
  install -m 0644 -o root -g root "$tmp" "$NFS_EXPORTS_FILE"
  rm -f "$tmp"
  exportfs -ra
}

# ===== Step 06: enable + start systemd dependencies =====
SYSTEMD_DEPS=(rabbitmq-server nfs-kernel-server docker)

is_done_06() {
  local svc
  for svc in "${SYSTEMD_DEPS[@]}"; do
    systemctl is-enabled --quiet "$svc" || return 1
    systemctl is-active  --quiet "$svc" || return 1
  done
  return 0
}

step_06_systemd_deps() {
  local svc
  for svc in "${SYSTEMD_DEPS[@]}"; do
    systemctl enable --now "$svc"
  done
}

# ===== Step 06.5: docker group (Slice 2 prerequisite) =====
is_done_06_5() {
  id -nG overmind 2>/dev/null | tr ' ' '\n' | grep -qx docker
}

step_06_5_docker_group() {
  log_info "step 06.5: adding overmind to docker group"
  usermod -aG docker overmind
}

# ===== Step 06.7: NFS test-marker (Slice 5) =====
# Writes /srv/overmind/test-marker.txt with `overmind-master-<unix-ts>\n`
# the first time it runs. Re-runs preserve the timestamp but reassert
# owner 1000:1000 and mode 0644 (so slice 5 e2e and operator clobbers
# of the file's metadata heal without losing the original timestamp).
MARKER_PATH=/srv/overmind/test-marker.txt

is_done_06_7() {
  [[ -f "$MARKER_PATH" ]] || return 1
  local owner mode
  owner="$(stat -c '%u:%g' "$MARKER_PATH" 2>/dev/null || echo '')"
  mode="$(stat -c '%a' "$MARKER_PATH" 2>/dev/null || echo '')"
  [[ "$owner" == "1000:1000" ]] && [[ "$mode" == "644" ]]
}

step_06_7_test_marker() {
  if [[ ! -f "$MARKER_PATH" ]]; then
    printf 'overmind-master-%s\n' "$(date +%s)" > "$MARKER_PATH"
  fi
  chown 1000:1000 "$MARKER_PATH"
  chmod 0644 "$MARKER_PATH"
}

# ===== Step 07: Rust toolchain for the overmind user (spec §3 D3) =====
# CARGO_BIN is set in main() once OVERMIND_HOME is resolved (after step 02).

is_done_07() { [[ -x "$CARGO_BIN" ]]; }

step_07_rust() {
  log_info "installing rustup (minimal stable) as overmind user"
  install -d -m 0755 -o overmind -g overmind "$OVERMIND_HOME"
  install -d -m 0755 -o overmind -g overmind "$OVERMIND_HOME/.cargo" "$OVERMIND_HOME/.rustup"
  # Pin rustup/cargo state to the passwd-resolved overmind home. Do not rely on
  # sudo's HOME handling; operators run this script from arbitrary shells.
  sudo -u overmind env \
    HOME="$OVERMIND_HOME" \
    CARGO_HOME="$OVERMIND_HOME/.cargo" \
    RUSTUP_HOME="$OVERMIND_HOME/.rustup" \
    bash -c '
    set -Eeuo pipefail
    curl --proto =https --tlsv1.2 -sSf https://sh.rustup.rs \
      | sh -s -- -y --default-toolchain stable --profile minimal --no-modify-path
    test -x "$CARGO_HOME/bin/cargo"
  '
  if [[ ! -x "$CARGO_BIN" ]]; then
    log_err "rustup completed but cargo was not installed at $CARGO_BIN"
    log_err "cargo/rustup state under $OVERMIND_HOME:"
    find "$OVERMIND_HOME/.cargo" "$OVERMIND_HOME/.rustup" -maxdepth 3 -mindepth 1 -print 2>/dev/null >&2 || true
    exit 1
  fi
}

# ===== Step 08: rsync source to /var/lib/overmind/source/ and cargo build (spec §3 D8) =====
MIRROR_DIR=/var/lib/overmind/source
BUILD_DIR=/var/lib/overmind/build
BUILD_ARTIFACT="${BUILD_DIR}/release/overmind"
WORKER_BUILD_ARTIFACT="${BUILD_DIR}/release/overmind-worker"

is_done_08() { return 1; }  # let cargo's incremental compilation be the idempotency

step_08_build() {
  log_info "rsync ${SOURCE_ROOT}/ -> ${MIRROR_DIR}/"
  # rsync --chown sets owner/group at copy time, avoiding a post-hoc recursive
  # chown on the mirror. BUILD_DIR is created by step 03 with overmind:overmind
  # ownership, and cargo runs as the overmind user, so artifacts inside
  # BUILD_DIR are already owned correctly — no recursive chown needed.
  rsync -a --delete --chown=overmind:overmind --exclude='.git/' \
    "${SOURCE_ROOT}/" "${MIRROR_DIR}/"
  log_info "cargo build --release (as overmind user)"
  sudo -u overmind env \
    HOME="$OVERMIND_HOME" \
    CARGO_HOME="$OVERMIND_HOME/.cargo" \
    RUSTUP_HOME="$OVERMIND_HOME/.rustup" \
    "${CARGO_BIN}" build --release \
    --manifest-path "${MIRROR_DIR}/Cargo.toml" \
    --target-dir "${BUILD_DIR}"
  if [[ ! -x "$BUILD_ARTIFACT" ]]; then
    log_err "master build artifact not produced at $BUILD_ARTIFACT"
    exit 1
  fi
  if [[ ! -x "$WORKER_BUILD_ARTIFACT" ]]; then
    log_err "worker build artifact not produced at $WORKER_BUILD_ARTIFACT"
    exit 1
  fi
}

# ===== Step 09: install /usr/local/bin/overmind and /usr/local/bin/overmind-worker =====
INSTALL_BIN=/usr/local/bin/overmind
INSTALL_WORKER_BIN=/usr/local/bin/overmind-worker

is_done_09() {
  [[ -x "$INSTALL_BIN" ]] || return 1
  [[ -x "$INSTALL_WORKER_BIN" ]] || return 1
  [[ -x "$BUILD_ARTIFACT" ]] || return 1
  [[ -x "$WORKER_BUILD_ARTIFACT" ]] || return 1
  local installed_sha artifact_sha worker_installed_sha worker_artifact_sha
  installed_sha="$(sha256sum "$INSTALL_BIN"             | awk '{print $1}')"
  artifact_sha="$(sha256sum  "$BUILD_ARTIFACT"          | awk '{print $1}')"
  worker_installed_sha="$(sha256sum "$INSTALL_WORKER_BIN"      | awk '{print $1}')"
  worker_artifact_sha="$(sha256sum  "$WORKER_BUILD_ARTIFACT"   | awk '{print $1}')"
  [[ "$installed_sha" == "$artifact_sha" ]] || return 1
  [[ "$worker_installed_sha" == "$worker_artifact_sha" ]]
}

step_09_install_bin() {
  install -m 0755 -o root -g root "$BUILD_ARTIFACT" "$INSTALL_BIN"
  install -m 0755 -o root -g root "$WORKER_BUILD_ARTIFACT" "$INSTALL_WORKER_BIN"
  OVERMIND_BIN_CHANGED=1
}

# ===== Step 10: install /etc/systemd/system/overmind.service =====
SYSTEMD_UNIT_SRC="${SOURCE_ROOT}/systemd/overmind.service"
SYSTEMD_UNIT_DST=/etc/systemd/system/overmind.service

is_done_10() {
  [[ -f "$SYSTEMD_UNIT_DST" ]] || return 1
  [[ -f "$SYSTEMD_UNIT_SRC" ]] || return 1
  local src_sha dst_sha
  src_sha="$(sha256sum "$SYSTEMD_UNIT_SRC" | awk '{print $1}')"
  dst_sha="$(sha256sum "$SYSTEMD_UNIT_DST" | awk '{print $1}')"
  [[ "$src_sha" == "$dst_sha" ]]
}

step_10_install_unit() {
  install -m 0644 -o root -g root "$SYSTEMD_UNIT_SRC" "$SYSTEMD_UNIT_DST"
  systemctl daemon-reload
  OVERMIND_UNIT_CHANGED=1
}

# ===== Step 10.5: render default /etc/overmind/config.yaml (Slice 6) =====
DEFAULT_CONFIG_DST=/etc/overmind/config.yaml

is_done_10_5() { [[ -f "$DEFAULT_CONFIG_DST" ]]; }

step_10_5_default_config() {
  install -d -m 0755 -o root -g root /etc/overmind
  local tmp
  tmp="$(mktemp)"
  cat > "$tmp" <<'YAML'
# /etc/overmind/config.yaml — written by install.sh on first run.
# Edit to add workers and switch master-facing host:port
# (docker_registry, nfs_host). Re-running install.sh will NOT
# overwrite this file once it exists; delete the file and re-run to
# regenerate defaults.
master:
  bind_addr: "0.0.0.0:8080"
  nfs_export: "/srv/overmind"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/lib/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_host: "localhost"

workers: []
YAML
  install -m 0640 -o root -g overmind "$tmp" "$DEFAULT_CONFIG_DST"
  rm -f "$tmp"
  log_info "wrote default config to $DEFAULT_CONFIG_DST"
}

# ===== Step 11: enable + start overmind.service =====
is_done_11() {
  [[ "$OVERMIND_BIN_CHANGED"  -eq 0 ]] || return 1
  [[ "$OVERMIND_UNIT_CHANGED" -eq 0 ]] || return 1
  systemctl is-enabled --quiet overmind || return 1
  systemctl is-active  --quiet overmind || return 1
  return 0
}

step_11_start() {
  systemctl enable --now overmind
  if [[ "$OVERMIND_BIN_CHANGED" -eq 1 ]] || [[ "$OVERMIND_UNIT_CHANGED" -eq 1 ]]; then
    systemctl restart overmind
  fi
}

# ===== Step 11.5: build + push tracer image to local registry (Slice 6) =====
is_done_11_5() { return 1; }  # always re-run; build is cheap if image cache is warm

step_11_5_build_tracer() {
  # Wait for the master daemon's registry sidecar to be ready.
  local deadline=$((SECONDS + 30))
  until curl -fsS -o /dev/null http://localhost:5000/v2/_catalog 2>/dev/null; do
    if (( SECONDS >= deadline )); then
      log_err "registry did not become ready within 30s (overmind master daemon may have failed to start)"
      log_err "  recent journal:"
      journalctl -u overmind --no-pager -n 30 >&2 || true
      exit 1
    fi
    sleep 1
  done
  log_info "registry ready; building + pushing tracer image"

  # --config uses overmind::config::DEFAULT_CONFIG_PATH (/etc/overmind/config.yaml).
  # Step 10.5 guaranteed the file exists.
  sudo -u overmind env \
    HOME="$OVERMIND_HOME" \
    /usr/local/bin/overmind \
      build-tracer --context "${MIRROR_DIR}/docker/tracer"

  # Sanity check: the catalog now lists overmind/tracer.
  local catalog
  catalog=$(curl -fsS http://localhost:5000/v2/_catalog)
  if [[ "$catalog" != *'"overmind/tracer"'* ]]; then
    log_err "tracer push reported success but registry catalog does not list it: $catalog"
    exit 1
  fi
  log_info "tracer image is live in registry"
}

# ===== Step 12: finalize — print public key + worker setup instructions =====
is_done_12() { return 1; }  # informational, runs every invocation

step_12_finalize() {
  local pubkey
  pubkey="$(cat "${OVERMIND_HOME}/.ssh/id_ed25519.pub")"
  cat <<EOF

================================================================================
  Overmind master is installed and running.
================================================================================

Public key (add to each worker's ~overmind/.ssh/authorized_keys):

${pubkey}

Worker setup (run on each worker host):

  sudo useradd --system --create-home --shell /bin/bash overmind
  sudo install -d -m 0700 -o overmind -g overmind /home/overmind/.ssh
  printf '%s\n' '${pubkey}' | sudo tee -a /home/overmind/.ssh/authorized_keys
  sudo chown overmind:overmind /home/overmind/.ssh/authorized_keys
  sudo chmod 0600 /home/overmind/.ssh/authorized_keys

NFS mount (run on each worker host):

  sudo apt-get install -y nfs-common
  sudo install -d -m 0755 -o root -g root /mnt/overmind
  echo '<master-host>:/srv/overmind /mnt/overmind nfs4 defaults,_netdev 0 0' \\
    | sudo tee -a /etc/fstab
  sudo mount /mnt/overmind

Private registry:
  - The master is now running a Docker registry on http://\$(hostname):5000
  - Workers bootstrapped with \`overmind bootstrap-worker <id>\` will pull the
    tracer image from this registry over your private network.
  - This registry is unauthenticated and serves plain HTTP. Restrict access
    via your private overlay network's ACL (Tailscale ACL, WireGuard peer
    list, firewall — whichever you use). To verify externally, from a host
    OUTSIDE the private network run:
        curl --connect-timeout 3 http://\$(hostname):5000/v2/_catalog
    This MUST fail with a connection timeout or refused.

================================================================================
EOF
}

# ===== Main =====
main() {
  parse_args "$@"
  step 00 "preflight" step_00_preflight is_done_00
  step 01 "apt-install" step_01_apt is_done_01
  step 02 "user" step_02_user is_done_02
  # Resolve overmind home from passwd (honors any non-default home a
  # pre-existing overmind user might have).
  OVERMIND_HOME="$(getent passwd overmind | cut -d: -f6)"
  if [[ -z "$OVERMIND_HOME" ]]; then
    log_err "overmind user has no home directory in passwd; aborting"
    exit 1
  fi
  SSH_KEY="${OVERMIND_HOME}/.ssh/id_ed25519"
  CARGO_BIN="${OVERMIND_HOME}/.cargo/bin/cargo"
  step 03 "service-dirs" step_03_dirs is_done_03
  step 04 "ssh-key" step_04_ssh is_done_04
  step 05 "nfs-export" step_05_nfs is_done_05
  step 06 "systemd-deps" step_06_systemd_deps is_done_06
  step 06.5 "docker-group" step_06_5_docker_group is_done_06_5
  step 06.7 "test-marker" step_06_7_test_marker is_done_06_7
  step 07 "rust-toolchain" step_07_rust is_done_07
  step 08 "build" step_08_build is_done_08
  step 09 "install-binary" step_09_install_bin is_done_09
  step 10   "install-unit"    step_10_install_unit      is_done_10
  step 10.5 "default-config"  step_10_5_default_config  is_done_10_5
  step 11   "start-service"   step_11_start              is_done_11
  step 11.5 "build-tracer"    step_11_5_build_tracer     is_done_11_5
  step 12   "finalize"        step_12_finalize           is_done_12
  log_info "all steps complete"
}

main "$@"
