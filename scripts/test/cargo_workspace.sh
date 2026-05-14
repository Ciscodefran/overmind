#!/usr/bin/env bash
# Run workspace cargo commands from either a developer checkout or a
# Slice-1-installed master VM.
set -euo pipefail

usage() {
  cat >&2 <<'EOF'
usage: scripts/test/cargo_workspace.sh <cargo-subcommand> [cargo-args...]

Examples:
  scripts/test/cargo_workspace.sh build --release --locked --workspace
  scripts/test/cargo_workspace.sh test --locked --workspace

On a developer machine this uses `cargo` from PATH.
On a Slice-1-installed VM where only the overmind user's rustup toolchain
exists, this falls back to:

  sudo -u overmind <overmind-home>/.cargo/bin/cargo ... \
    --manifest-path /var/lib/overmind/source/Cargo.toml \
    --target-dir /var/lib/overmind/build

If that installed VM state is missing or stale, this script runs
`sudo ./scripts/install.sh` once, then retries the same lookup.
EOF
}

if [[ $# -lt 1 || "${1:-}" == "-h" || "${1:-}" == "--help" ]]; then
  usage
  exit 64
fi

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
install_script="$repo_root/scripts/install.sh"

has_arg() {
  local needle=$1 arg
  shift
  for arg in "$@"; do
    [[ "$arg" == "$needle" ]] && return 0
  done
  return 1
}

if command -v cargo >/dev/null 2>&1; then
  cd "$repo_root"
  exec cargo "$@"
fi

resolve_overmind_paths() {
  overmind_home="$(getent passwd overmind 2>/dev/null | cut -d: -f6 || true)"
  cargo_bin="${overmind_home}/.cargo/bin/cargo"
  manifest_path="/var/lib/overmind/source/Cargo.toml"
  target_dir="/var/lib/overmind/build"
}

ensure_installed_vm_state() {
  resolve_overmind_paths
  if [[ -n "$overmind_home" && -x "$cargo_bin" && -f "$manifest_path" ]]; then
    return 0
  fi

  printf 'cargo_workspace: installed VM cargo state is missing; running sudo %s\n' "$install_script" >&2
  sudo "$install_script"
  resolve_overmind_paths

  if [[ -z "$overmind_home" ]]; then
    printf 'cargo_workspace: install completed but overmind user does not exist\n' >&2
    exit 127
  fi
  if [[ ! -x "$cargo_bin" ]]; then
    printf 'cargo_workspace: install completed but cargo was not found at %s\n' "$cargo_bin" >&2
    exit 127
  fi
  if [[ ! -f "$manifest_path" ]]; then
    printf 'cargo_workspace: install completed but %s does not exist\n' "$manifest_path" >&2
    exit 1
  fi
}

ensure_installed_vm_state

cmd=(
  sudo -u overmind env
  "HOME=$overmind_home"
  "CARGO_HOME=$overmind_home/.cargo"
  "RUSTUP_HOME=$overmind_home/.rustup"
  "$cargo_bin" "$@"
)
if ! has_arg "--manifest-path" "$@"; then
  cmd+=(--manifest-path "$manifest_path")
fi
if ! has_arg "--target-dir" "$@"; then
  cmd+=(--target-dir "$target_dir")
fi

exec "${cmd[@]}"
