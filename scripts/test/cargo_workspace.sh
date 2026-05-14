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

On a Slice-1-installed VM this uses the overmind user's rustup toolchain,
regardless of the operator shell's PATH:

  sudo -u overmind <overmind-home>/.cargo/bin/cargo ... \
    --manifest-path /var/lib/overmind/source/Cargo.toml \
    --target-dir /var/lib/overmind/build

On a developer machine without an installed overmind VM state, this uses
`cargo` from PATH.
EOF
}

if [[ $# -lt 1 || "${1:-}" == "-h" || "${1:-}" == "--help" ]]; then
  usage
  exit 64
fi

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"

has_arg() {
  local needle=$1 arg
  shift
  for arg in "$@"; do
    [[ "$arg" == "$needle" ]] && return 0
  done
  return 1
}

overmind_home="$(getent passwd overmind 2>/dev/null | cut -d: -f6 || true)"
cargo_bin="${overmind_home}/.cargo/bin/cargo"
manifest_path="/var/lib/overmind/source/Cargo.toml"
target_dir="/var/lib/overmind/build"

if [[ -n "$overmind_home" || -f "$manifest_path" || -d "$target_dir" ]]; then
  if [[ -z "$overmind_home" ]]; then
    printf 'cargo_workspace: installed VM state detected but overmind user does not exist\n' >&2
    exit 127
  fi
  if [[ ! -x "$cargo_bin" ]]; then
    printf 'cargo_workspace: cargo not found at %s\n' "$cargo_bin" >&2
    printf 'Run sudo ./scripts/install.sh again; step 07 provisions this toolchain.\n' >&2
    exit 127
  fi
  if [[ ! -f "$manifest_path" ]]; then
    printf 'cargo_workspace: %s does not exist\n' "$manifest_path" >&2
    printf 'Run sudo ./scripts/install.sh again; step 08 mirrors the source tree there.\n' >&2
    exit 1
  fi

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
fi

if command -v cargo >/dev/null 2>&1; then
  cd "$repo_root"
  exec cargo "$@"
fi

printf 'cargo_workspace: cargo not found on PATH and no installed overmind VM state was found\n' >&2
printf 'Run sudo ./scripts/install.sh, or install Rust for the current user.\n' >&2
exit 127
