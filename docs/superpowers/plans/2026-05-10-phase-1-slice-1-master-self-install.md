# Phase 1 / Slice 1: Master Self-Install — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Implement a single-command Ubuntu 22.04+ self-installer that turns a bare host into a working Overmind master (rabbitmq + nfs-server + docker + overmind user/dirs/SSH/systemd) plus a minimal Rust stub daemon, all idempotent and shellcheck-clean.

**Architecture:** Cargo workspace at the repo root with one bin crate (`crates/master`) containing a stub daemon that responds to `--version` / `--help` / `master` (idle-loop with SIGTERM/SIGINT handlers). A single shell installer at `scripts/install.sh` runs 13 numbered steps with per-step idempotency guards based on OS state (no marker files). NFS export is managed via `/etc/exports.d/overmind.exports` (single line, atomic replace) using `root_squash` only — no `anonuid` overrides. The host `overmind` user is created with `useradd --system` (allocator-chosen UID; UID 1000 is **not** required). Source is rsync'd to `/var/lib/overmind/source/` (overmind-owned) before cargo builds, isolating the operator's clone from any cargo-side effects.

**Tech Stack:** Bash 5+ (`set -Eeuo pipefail`, `inherit_errexit`), Rust 1.74+ stable (rustup-managed under `/home/overmind/.cargo`), libc 0.2 (signal handlers), shellcheck (CI lint), GitHub Actions (CI runner: `ubuntu-22.04`).

**Spec:** `docs/superpowers/specs/2026-05-09-master-self-install-design.md`. **Issue:** [#1](https://github.com/Ciscodefran/overmind/issues/1).

---

## File Structure

After this plan completes, the repo will have:

```
overmind/
├── Brainstorming.md                       # existing
├── .gitignore                             # existing
├── Cargo.toml                             # NEW: workspace root
├── Cargo.lock                             # NEW: auto-generated, committed
├── crates/
│   └── master/
│       ├── Cargo.toml                     # NEW: bin "overmind"
│       ├── src/main.rs                    # NEW: stub daemon
│       └── tests/cli.rs                   # NEW: integration tests
├── scripts/
│   ├── install.sh                         # NEW: master self-installer (single shell file)
│   ├── lib/
│   │   └── cidr.sh                        # NEW: validate_cidr() (sourced by install.sh + tests)
│   └── test/
│       └── smoke.sh                       # NEW: post-install AC checklist
├── systemd/
│   └── overmind.service                   # NEW: unit file (installed verbatim)
├── tests/
│   └── test_cidr.sh                       # NEW: table-driven tests for validate_cidr
├── .github/workflows/
│   └── ci.yml                             # NEW: shellcheck + cargo build + cargo test + cidr tests
└── docs/superpowers/
    ├── specs/2026-05-09-master-self-install-design.md   # existing
    └── plans/2026-05-10-phase-1-slice-1-master-self-install.md   # this file
```

**File responsibilities:**

| File | Responsibility |
|---|---|
| `Cargo.toml` (workspace) | Declare the workspace and its members; fix `resolver = "2"` for edition 2021. Nothing else. |
| `crates/master/Cargo.toml` | Declare the `overmind` binary, its single dep (`libc`), edition, version. |
| `crates/master/src/main.rs` | Subcommand dispatch (`--version`, `--help`, `master`, unknown), idle-loop daemon, SIGTERM/SIGINT handlers via `libc::signal`. |
| `crates/master/tests/cli.rs` | Integration tests that spawn the built binary and assert behaviors (exit codes, stdout/stderr, signal response). |
| `scripts/lib/cidr.sh` | Pure function `validate_cidr` — IPv4-CIDR shape validation. Sourced by both `install.sh` and `tests/test_cidr.sh`. |
| `scripts/install.sh` | Orchestrator: bash safety mode, ERR trap, log helpers, CLI parse, 13 numbered steps with per-step idempotency guards. |
| `scripts/test/smoke.sh` | Post-install assertion list — codifies issue #1's AC checklist. Invoked manually on a fresh VM. |
| `tests/test_cidr.sh` | Table-driven tests for `validate_cidr` — runs in CI, exit non-zero on any failure. |
| `systemd/overmind.service` | Systemd unit file. Installed verbatim to `/etc/systemd/system/`; no template substitution. |
| `.github/workflows/ci.yml` | CI gate: shellcheck on all bash, `cargo build --release`, `cargo test`, `bash tests/test_cidr.sh`. |

---

## Tasks

### Task 1: Scaffold cargo workspace with empty buildable binary

**Files:**
- Create: `Cargo.toml`
- Create: `crates/master/Cargo.toml`
- Create: `crates/master/src/main.rs`

- [ ] **Step 1: Create the workspace root `Cargo.toml`**

```toml
[workspace]
members = ["crates/master"]
resolver = "2"
```

- [ ] **Step 2: Create `crates/master/Cargo.toml`**

```toml
[package]
name = "overmind"
version = "0.1.0"
edition = "2021"
publish = false

[[bin]]
name = "overmind"
path = "src/main.rs"

[dependencies]
```

(Dependencies stay empty for now; `libc` is added in Task 3 when the signal handler needs it.)

- [ ] **Step 3: Create `crates/master/src/main.rs` (placeholder)**

```rust
fn main() {
    println!("overmind (Slice 1 stub — placeholder, replaced in Task 2)");
}
```

- [ ] **Step 4: Verify the workspace builds**

Run: `cargo build --release`
Expected: compiles successfully, produces `target/release/overmind`.

- [ ] **Step 5: Verify the binary runs**

Run: `./target/release/overmind`
Expected: prints `overmind (Slice 1 stub — placeholder, replaced in Task 2)`, exits 0.

- [ ] **Step 6: Commit**

```bash
git add Cargo.toml crates/master/Cargo.toml crates/master/src/main.rs
git commit -m "Slice 1: scaffold cargo workspace and overmind bin crate (#1)"
```

The auto-generated `Cargo.lock` will appear after Task 3 once we have a real dependency; commit it then.

---

### Task 2: Implement `--version`, `--help`, no-args; integration tests (TDD)

**Files:**
- Create: `crates/master/tests/cli.rs`
- Modify: `crates/master/src/main.rs`

- [ ] **Step 1: Write the failing integration tests**

Create `crates/master/tests/cli.rs`:

```rust
use std::process::Command;

fn bin() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_BIN_EXE_overmind"))
}

#[test]
fn version_flag_prints_version_and_exits_zero() {
    let out = Command::new(bin()).arg("--version").output().unwrap();
    assert!(out.status.success(), "expected exit 0, got {:?}", out.status);
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.starts_with("overmind "),
        "stdout did not start with 'overmind ': {stdout:?}"
    );
}

#[test]
fn short_version_flag_works() {
    let out = Command::new(bin()).arg("-V").output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8(out.stdout).unwrap().starts_with("overmind "));
}

#[test]
fn help_flag_exits_zero_with_nonempty_stdout() {
    let out = Command::new(bin()).arg("--help").output().unwrap();
    assert!(out.status.success());
    assert!(!out.stdout.is_empty(), "help should print to stdout");
}

#[test]
fn short_help_flag_works() {
    let out = Command::new(bin()).arg("-h").output().unwrap();
    assert!(out.status.success());
    assert!(!out.stdout.is_empty());
}

#[test]
fn no_args_prints_help_and_exits_zero() {
    let out = Command::new(bin()).output().unwrap();
    assert!(out.status.success());
    assert!(!out.stdout.is_empty());
}
```

- [ ] **Step 2: Run the tests; expect failures**

Run: `cargo test`
Expected: 5 tests fail. The placeholder `main.rs` ignores args and prints a fixed string, so `version_flag_prints_version_and_exits_zero` (and others) fail because stdout doesn't start with `overmind ` followed by the actual version.

- [ ] **Step 3: Replace `crates/master/src/main.rs` with the dispatching version**

```rust
use std::env;
use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version") | Some("-V") => {
            println!("overmind {VERSION}");
            ExitCode::SUCCESS
        }
        Some("--help") | Some("-h") | None => {
            print_help();
            ExitCode::SUCCESS
        }
        Some("master") => {
            // Filled in in Task 3.
            eprintln!("[overmind master] not yet implemented (Task 3)");
            ExitCode::SUCCESS
        }
        Some(_other) => {
            // Filled in in Task 4.
            print_help();
            ExitCode::SUCCESS
        }
    }
}

fn print_help() {
    println!(
        "overmind {VERSION}\n\
         USAGE:\n\
         \x20   overmind master       Run the master daemon (Slice 1 stub: idle until SIGTERM)\n\
         \x20   overmind --version    Print version and exit\n\
         \x20   overmind --help       Print this help"
    );
}
```

- [ ] **Step 4: Run the tests; expect 5 passes**

Run: `cargo test`
Expected: all 5 tests pass.

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/main.rs crates/master/tests/cli.rs
git commit -m "Slice 1: implement overmind --version / --help / no-args (#1)"
```

---

### Task 3: Implement `overmind master` with SIGTERM/SIGINT handling (TDD)

**Files:**
- Modify: `crates/master/Cargo.toml` (add `libc` dep)
- Modify: `crates/master/src/main.rs`
- Modify: `crates/master/tests/cli.rs`

- [ ] **Step 1: Add the failing test**

Append to `crates/master/tests/cli.rs`:

```rust
#[test]
fn master_responds_to_sigterm_within_thirty_seconds() {
    use std::process::Stdio;
    use std::thread;
    use std::time::{Duration, Instant};

    let mut child = Command::new(bin())
        .arg("master")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn overmind master");

    // Give the child a tick to install signal handlers.
    thread::sleep(Duration::from_millis(500));

    let pid = child.id() as i32;
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }

    let start = Instant::now();
    loop {
        match child.try_wait().expect("try_wait") {
            Some(status) => {
                assert!(status.success(), "expected clean exit, got {status:?}");
                return;
            }
            None => {
                if start.elapsed() > Duration::from_secs(30) {
                    let _ = child.kill();
                    panic!("overmind master did not exit within 30s of SIGTERM");
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
}
```

The test imports `libc` from the package's regular dependency tree; integration tests under `tests/` see all `[dependencies]`.

- [ ] **Step 2: Add the libc dependency**

Edit `crates/master/Cargo.toml`'s `[dependencies]` section to be:

```toml
[dependencies]
libc = "0.2"
```

- [ ] **Step 3: Run the test; expect failure**

Run: `cargo test master_responds_to_sigterm_within_thirty_seconds`
Expected: test compiles (libc is now available), but fails — the current `master` arm is a stub that returns immediately (`ExitCode::SUCCESS`). The test sends SIGTERM to a process that's already exited, then `try_wait` returns the success status — which actually passes the inner assert. **However**, this is fragile (race-conditional pass).

To make the failure unambiguous, modify the placeholder branch in `crates/master/src/main.rs` first to block forever without a handler. Replace the `Some("master") =>` arm temporarily with:

```rust
        Some("master") => {
            eprintln!("[overmind master] blocking without handler (will be replaced)");
            loop {
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        }
```

Re-run the test: it should now fail with the panic `overmind master did not exit within 30s of SIGTERM`.

- [ ] **Step 4: Implement the real `run_master`**

Replace `crates/master/src/main.rs` with:

```rust
use std::env;
use std::io::{self, Write};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const VERSION: &str = env!("CARGO_PKG_VERSION");

static STOP: AtomicBool = AtomicBool::new(false);

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version") | Some("-V") => {
            println!("overmind {VERSION}");
            ExitCode::SUCCESS
        }
        Some("--help") | Some("-h") | None => {
            print_help();
            ExitCode::SUCCESS
        }
        Some("master") => run_master(),
        Some(_other) => {
            // Filled in in Task 4.
            print_help();
            ExitCode::SUCCESS
        }
    }
}

fn print_help() {
    println!(
        "overmind {VERSION}\n\
         USAGE:\n\
         \x20   overmind master       Run the master daemon (Slice 1 stub: idle until SIGTERM)\n\
         \x20   overmind --version    Print version and exit\n\
         \x20   overmind --help       Print this help"
    );
}

fn run_master() -> ExitCode {
    eprintln!("[overmind master] starting (Slice 1 stub, version {VERSION})");
    install_signal_handlers();
    while !STOP.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(1000));
    }
    eprintln!("[overmind master] received shutdown signal, exiting cleanly");
    let _ = io::stderr().flush();
    ExitCode::SUCCESS
}

extern "C" fn handle_signal(_sig: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

fn install_signal_handlers() {
    unsafe {
        libc::signal(libc::SIGTERM, handle_signal as libc::sighandler_t);
        libc::signal(libc::SIGINT, handle_signal as libc::sighandler_t);
    }
}
```

- [ ] **Step 5: Run the SIGTERM test; expect pass**

Run: `cargo test master_responds_to_sigterm_within_thirty_seconds -- --nocapture`
Expected: test passes within ~1 second (handler flips STOP, idle loop's next 1s wake notices, daemon exits 0).

- [ ] **Step 6: Run the full test suite**

Run: `cargo test`
Expected: 6 tests pass.

- [ ] **Step 7: Commit**

```bash
git add crates/master/Cargo.toml crates/master/src/main.rs crates/master/tests/cli.rs Cargo.lock
git commit -m "Slice 1: implement overmind master idle daemon with SIGTERM/SIGINT (#1)"
```

`Cargo.lock` is now generated and committed for reproducibility.

---

### Task 4: Implement unknown-subcommand error (TDD)

**Files:**
- Modify: `crates/master/src/main.rs`
- Modify: `crates/master/tests/cli.rs`

- [ ] **Step 1: Add the failing test**

Append to `crates/master/tests/cli.rs`:

```rust
#[test]
fn unknown_subcommand_exits_two_with_error_on_stderr() {
    let out = Command::new(bin()).arg("bogus").output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "expected exit 2 for unknown subcommand, got {:?}",
        out.status
    );
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("unknown subcommand"),
        "stderr should mention 'unknown subcommand', got: {stderr:?}"
    );
    assert!(
        stderr.contains("bogus"),
        "stderr should mention the bad subcommand name, got: {stderr:?}"
    );
}
```

- [ ] **Step 2: Run; expect failure**

Run: `cargo test unknown_subcommand_exits_two_with_error_on_stderr`
Expected: fails — current arm exits 0 and prints help to stdout, not an error to stderr.

- [ ] **Step 3: Implement the unknown-subcommand branch**

Edit `crates/master/src/main.rs` — replace the `Some(_other) =>` arm with:

```rust
        Some(other) => {
            let _ = writeln!(io::stderr(), "overmind: unknown subcommand '{other}'");
            print_help();
            ExitCode::from(2)
        }
```

- [ ] **Step 4: Run; expect pass**

Run: `cargo test`
Expected: 7 tests pass.

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/main.rs crates/master/tests/cli.rs
git commit -m "Slice 1: exit 2 with stderr message on unknown overmind subcommand (#1)"
```

---

### Task 5: Create the systemd unit file

**Files:**
- Create: `systemd/overmind.service`

- [ ] **Step 1: Create the unit file**

Write `systemd/overmind.service` exactly as below:

```ini
[Unit]
Description=Overmind master daemon
Documentation=https://github.com/Ciscodefran/overmind
After=network-online.target rabbitmq-server.service nfs-kernel-server.service docker.service
Wants=network-online.target
Requires=rabbitmq-server.service nfs-kernel-server.service

[Service]
Type=simple
User=overmind
Group=overmind
ExecStart=/usr/local/bin/overmind master
Restart=on-failure
RestartSec=5s
TimeoutStopSec=30s
KillMode=mixed
KillSignal=SIGTERM

NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=read-only
ReadWritePaths=/srv/overmind /var/lib/overmind
PrivateTmp=true

StandardOutput=journal
StandardError=journal
SyslogIdentifier=overmind

[Install]
WantedBy=multi-user.target
```

- [ ] **Step 2: Lint with `systemd-analyze` if available**

Run (locally; this is a best-effort sanity check, not a CI gate):

```bash
systemd-analyze verify systemd/overmind.service 2>&1 || true
```

Expected: warnings about the unit not being installed in the system are OK; syntax errors are not. If the `[Unit]`/`[Service]`/`[Install]` directives all parse, this is fine.

- [ ] **Step 3: Commit**

```bash
git add systemd/overmind.service
git commit -m "Slice 1: add systemd unit file for overmind master daemon (#1)"
```

---

### Task 6: Implement `validate_cidr` in `scripts/lib/cidr.sh` with table-driven tests (TDD)

**Files:**
- Create: `tests/test_cidr.sh`
- Create: `scripts/lib/cidr.sh`

- [ ] **Step 1: Write the failing tests**

Create `tests/test_cidr.sh`:

```bash
#!/usr/bin/env bash
# Table-driven tests for validate_cidr (scripts/lib/cidr.sh)
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=../scripts/lib/cidr.sh
source "${SCRIPT_DIR}/../scripts/lib/cidr.sh"

pass=0
fail=0
expect() {
  local desc=$1 expected=$2 input=$3
  local result=0
  if validate_cidr "$input"; then result=0; else result=1; fi
  if [[ $result -eq $expected ]]; then
    printf 'PASS  %-32s (%s)\n' "$desc" "$input"
    pass=$((pass + 1))
  else
    printf 'FAIL  %-32s (%s) got=%d expected=%d\n' "$desc" "$input" "$result" "$expected"
    fail=$((fail + 1))
  fi
}

# Valid IPv4 CIDRs (expect 0 = pass)
expect "default tailnet"      0 "100.64.0.0/10"
expect "private /8"           0 "10.0.0.0/8"
expect "private /16"          0 "192.168.1.0/24"
expect "loopback /8"          0 "127.0.0.0/8"
expect "max prefix /32"       0 "10.0.0.0/32"
expect "min prefix /0"        0 "0.0.0.0/0"
expect "all-ones"             0 "255.255.255.255/32"

# Invalid (expect 1 = reject)
expect "missing prefix"       1 "10.0.0.0"
expect "empty"                1 ""
expect "octet 256"            1 "256.0.0.1/8"
expect "octet 999"            1 "999.0.0.1/8"
expect "prefix 33"            1 "10.0.0.0/33"
expect "prefix negative"      1 "10.0.0.0/-1"
expect "non-numeric octet"    1 "10.0.0.a/8"
expect "leading dot"          1 ".10.0.0.0/8"
expect "trailing slash"       1 "10.0.0.0/"
expect "leading slash only"   1 "/10"
expect "non-numeric prefix"   1 "10.0.0.0/abc"
expect "ipv6 not supported"   1 "::1/128"
expect "extra octet"          1 "10.0.0.0.0/8"
expect "missing octet"        1 "10.0.0/8"
expect "spaces"               1 "10.0.0.0 /8"
expect "leading zero octet"   1 "010.0.0.0/8"

printf '\n%d passed, %d failed\n' "$pass" "$fail"
[[ $fail -eq 0 ]]
```

- [ ] **Step 2: Run; expect failure**

Run: `bash tests/test_cidr.sh`
Expected: fails — `scripts/lib/cidr.sh` doesn't exist yet, so `source` errors.

- [ ] **Step 3: Implement `scripts/lib/cidr.sh`**

Create `scripts/lib/cidr.sh`:

```bash
#!/usr/bin/env bash
# scripts/lib/cidr.sh — sourced by install.sh and tests
#
# validate_cidr <string>
#   Returns 0 if the string is a syntactically valid IPv4 CIDR.
#   Returns 1 otherwise.
#
#   Valid: octets 0-255 with no leading zeros (except "0"),
#          prefix 0-32 with no leading zeros (except "0").
#   Does not validate routability or network sanity (0.0.0.0/0 passes).

validate_cidr() {
  local cidr=${1-}
  local ip prefix
  case "$cidr" in
    */*) ip=${cidr%/*}; prefix=${cidr#*/} ;;
    *) return 1 ;;
  esac

  # Prefix: 0..32, no leading zeros except "0" itself.
  case "$prefix" in
    0|[1-9]|[12][0-9]|3[0-2]) ;;
    *) return 1 ;;
  esac

  # IP: four dot-separated octets, no leading zeros, each 0..255.
  local IFS=.
  # shellcheck disable=SC2206
  local octets=( $ip )
  [[ ${#octets[@]} -eq 4 ]] || return 1

  local octet
  for octet in "${octets[@]}"; do
    case "$octet" in
      0|[1-9]|[1-9][0-9]|1[0-9][0-9]|2[0-4][0-9]|25[0-5]) ;;
      *) return 1 ;;
    esac
  done
  return 0
}
```

- [ ] **Step 4: Run; expect all pass**

Run: `bash tests/test_cidr.sh`
Expected: every row prints `PASS`, ends with `21 passed, 0 failed`, exits 0.

- [ ] **Step 5: Lint**

Run: `shellcheck scripts/lib/cidr.sh tests/test_cidr.sh`
Expected: no warnings.

- [ ] **Step 6: Commit**

```bash
git add scripts/lib/cidr.sh tests/test_cidr.sh
git commit -m "Slice 1: validate_cidr() with table-driven tests (#1)"
```

---

### Task 7: install.sh skeleton + step 00 (preflight + arg parsing)

**Files:**
- Create: `scripts/install.sh`

- [ ] **Step 1: Write the installer skeleton with step 00 wired in**

Create `scripts/install.sh`:

```bash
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
# shellcheck source=lib/cidr.sh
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

# ===== Main =====
main() {
  parse_args "$@"
  step 00 "preflight" step_00_preflight is_done_00
  log_info "all steps complete"
}

main "$@"
```

- [ ] **Step 2: Make it executable**

Run: `chmod +x scripts/install.sh`

- [ ] **Step 3: Lint**

Run: `shellcheck scripts/install.sh`
Expected: no warnings.

- [ ] **Step 4: Verify `--help` and `--version` work without root**

Run:
```bash
./scripts/install.sh --help
./scripts/install.sh --version
```
Expected: help/version print and exit 0.

- [ ] **Step 5: Verify root check fires**

Run: `./scripts/install.sh` (without sudo)
Expected: `[ERR ] must be run as root (use sudo)` on stderr; exit 1.

- [ ] **Step 6: Verify CIDR validation rejects bogus values**

Run: `sudo ./scripts/install.sh --private-network-cidr 999.0.0.0/8`
Expected: `[ERR ] invalid --private-network-cidr: '999.0.0.0/8'`; exit 1.
(Run on whatever host is convenient; on a non-Ubuntu host, this also exercises the Ubuntu-check path.)

- [ ] **Step 7: Commit**

```bash
git add scripts/install.sh
git commit -m "Slice 1: install.sh skeleton + step 00 preflight (#1)"
```

---

### Task 8: install.sh step 01 — apt install

**Files:**
- Modify: `scripts/install.sh`

- [ ] **Step 1: Add the apt step before `main`**

Insert into `scripts/install.sh`, just before the `# ===== Main =====` block:

```bash
# ===== Step 01: apt install =====
APT_PACKAGES=(
  rabbitmq-server
  nfs-kernel-server
  docker.io
  tini
  git
  curl
  jq
  sqlite3
  build-essential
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
```

- [ ] **Step 2: Wire it into `main`**

In `main()`, add the line after step 00:

```bash
  step 01 "apt-install" step_01_apt is_done_01
```

- [ ] **Step 3: Lint**

Run: `shellcheck scripts/install.sh`
Expected: no warnings.

- [ ] **Step 4: Commit**

```bash
git add scripts/install.sh
git commit -m "Slice 1: install.sh step 01 — apt install with build-essential (#1)"
```

---

### Task 9: install.sh step 02 — overmind system user

**Files:**
- Modify: `scripts/install.sh`

- [ ] **Step 1: Add step 02**

Insert into `scripts/install.sh`, just before `# ===== Main =====`:

```bash
# ===== Step 02: overmind system user (allocator-chosen UID, see spec §3 D9) =====
is_done_02() { getent passwd overmind >/dev/null; }

step_02_user() {
  log_info "creating overmind system user (allocator-chosen UID)"
  useradd --system --create-home --shell /bin/bash overmind
}
```

- [ ] **Step 2: Wire into `main`**

```bash
  step 02 "user" step_02_user is_done_02
```

- [ ] **Step 3: Lint**

Run: `shellcheck scripts/install.sh`
Expected: no warnings.

- [ ] **Step 4: Commit**

```bash
git add scripts/install.sh
git commit -m "Slice 1: install.sh step 02 — create overmind system user (#1)"
```

---

### Task 10: install.sh step 03 — service directories

**Files:**
- Modify: `scripts/install.sh`

- [ ] **Step 1: Add step 03**

Insert before `# ===== Main =====`:

```bash
# ===== Step 03: service directories (overmind:overmind, mode 0750) =====
SERVICE_DIRS=(
  /srv/overmind
  /srv/overmind/auth
  /srv/overmind/projects
  /srv/overmind/worktrees-meta
  /var/lib/overmind
  /var/lib/overmind/source
  /var/lib/overmind/build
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
```

- [ ] **Step 2: Wire into `main`**

```bash
  step 03 "service-dirs" step_03_dirs is_done_03
```

- [ ] **Step 3: Lint**

Run: `shellcheck scripts/install.sh`
Expected: no warnings.

- [ ] **Step 4: Commit**

```bash
git add scripts/install.sh
git commit -m "Slice 1: install.sh step 03 — service directories at /srv/overmind and /var/lib/overmind (#1)"
```

---

### Task 11: install.sh step 04 — SSH keypair

**Files:**
- Modify: `scripts/install.sh`

- [ ] **Step 1: Add step 04**

Insert before `# ===== Main =====`:

```bash
# ===== Step 04: ed25519 SSH keypair for the overmind user =====
SSH_KEY=/home/overmind/.ssh/id_ed25519

is_done_04() {
  [[ -f "$SSH_KEY" ]] || return 1
  [[ "$(stat -c '%a' "$SSH_KEY" 2>/dev/null || true)" == "600" ]]
}

step_04_ssh() {
  install -d -m 0700 -o overmind -g overmind /home/overmind/.ssh
  sudo -u overmind ssh-keygen -t ed25519 -N '' -C "overmind-master@$(hostname)" -f "$SSH_KEY"
}
```

- [ ] **Step 2: Wire into `main`**

```bash
  step 04 "ssh-key" step_04_ssh is_done_04
```

- [ ] **Step 3: Lint**

Run: `shellcheck scripts/install.sh`
Expected: no warnings.

- [ ] **Step 4: Commit**

```bash
git add scripts/install.sh
git commit -m "Slice 1: install.sh step 04 — ed25519 SSH keypair for overmind user (#1)"
```

---

### Task 12: install.sh step 05 — NFS export

**Files:**
- Modify: `scripts/install.sh`

- [ ] **Step 1: Add step 05**

Insert before `# ===== Main =====`:

```bash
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
```

Note: `is_done_05` reads the file via `$(cat ...)`, which strips trailing newlines. The desired-content comparison is therefore newline-insensitive on the trailing edge. The single line we write has no embedded newlines, so this is robust.

- [ ] **Step 2: Wire into `main`**

```bash
  step 05 "nfs-export" step_05_nfs is_done_05
```

- [ ] **Step 3: Lint**

Run: `shellcheck scripts/install.sh`
Expected: no warnings.

- [ ] **Step 4: Commit**

```bash
git add scripts/install.sh
git commit -m "Slice 1: install.sh step 05 — NFS export via /etc/exports.d/overmind.exports (#1)"
```

---

### Task 13: install.sh step 06 — enable systemd dependencies

**Files:**
- Modify: `scripts/install.sh`

- [ ] **Step 1: Add step 06**

Insert before `# ===== Main =====`:

```bash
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
```

- [ ] **Step 2: Wire into `main`**

```bash
  step 06 "systemd-deps" step_06_systemd_deps is_done_06
```

- [ ] **Step 3: Lint**

Run: `shellcheck scripts/install.sh`
Expected: no warnings.

- [ ] **Step 4: Commit**

```bash
git add scripts/install.sh
git commit -m "Slice 1: install.sh step 06 — enable rabbitmq, nfs, docker systemd units (#1)"
```

---

### Task 14: install.sh step 07 — Rust toolchain (rustup as overmind user)

**Files:**
- Modify: `scripts/install.sh`

- [ ] **Step 1: Add step 07**

Insert before `# ===== Main =====`:

```bash
# ===== Step 07: Rust toolchain for the overmind user (spec §3 D3) =====
CARGO_BIN=/home/overmind/.cargo/bin/cargo

is_done_07() { [[ -x "$CARGO_BIN" ]]; }

step_07_rust() {
  log_info "installing rustup (minimal stable) as overmind user"
  sudo -u overmind sh -c '
    set -eu
    curl --proto =https --tlsv1.2 -sSf https://sh.rustup.rs \
      | sh -s -- -y --default-toolchain stable --profile minimal --no-modify-path
  '
}
```

- [ ] **Step 2: Wire into `main`**

```bash
  step 07 "rust-toolchain" step_07_rust is_done_07
```

- [ ] **Step 3: Lint**

Run: `shellcheck scripts/install.sh`
Expected: no warnings.

- [ ] **Step 4: Commit**

```bash
git add scripts/install.sh
git commit -m "Slice 1: install.sh step 07 — rustup minimal stable for overmind user (#1)"
```

---

### Task 15: install.sh step 08 — source mirror + cargo build

**Files:**
- Modify: `scripts/install.sh`

- [ ] **Step 1: Add step 08**

Insert before `# ===== Main =====`:

```bash
# ===== Step 08: rsync source to /var/lib/overmind/source/ and cargo build (spec §3 D8) =====
MIRROR_DIR=/var/lib/overmind/source
BUILD_DIR=/var/lib/overmind/build
BUILD_ARTIFACT="${BUILD_DIR}/release/overmind"

is_done_08() { return 1; }  # let cargo's incremental compilation be the idempotency

step_08_build() {
  log_info "rsync ${SOURCE_ROOT}/ -> ${MIRROR_DIR}/"
  rsync -a --delete --exclude='.git/' "${SOURCE_ROOT}/" "${MIRROR_DIR}/"
  # Files written by root rsync need re-ownership so the overmind user can build:
  chown -R overmind:overmind "${MIRROR_DIR}" "${BUILD_DIR}"
  log_info "cargo build --release (as overmind user)"
  sudo -u overmind "${CARGO_BIN}" build --release \
    --manifest-path "${MIRROR_DIR}/Cargo.toml" \
    --target-dir "${BUILD_DIR}"
  if [[ ! -x "$BUILD_ARTIFACT" ]]; then
    log_err "build artifact not produced at $BUILD_ARTIFACT"
    exit 1
  fi
}
```

- [ ] **Step 2: Wire into `main`**

```bash
  step 08 "build" step_08_build is_done_08
```

- [ ] **Step 3: Lint**

Run: `shellcheck scripts/install.sh`
Expected: no warnings.

- [ ] **Step 4: Commit**

```bash
git add scripts/install.sh
git commit -m "Slice 1: install.sh step 08 — source mirror + cargo build as overmind (#1)"
```

---

### Task 16: install.sh step 09 — install binary to /usr/local/bin/overmind

**Files:**
- Modify: `scripts/install.sh`

- [ ] **Step 1: Add step 09**

Insert before `# ===== Main =====`:

```bash
# ===== Step 09: install /usr/local/bin/overmind =====
INSTALL_BIN=/usr/local/bin/overmind

is_done_09() {
  [[ -x "$INSTALL_BIN" ]] || return 1
  [[ -x "$BUILD_ARTIFACT" ]] || return 1
  local installed_sha artifact_sha
  installed_sha="$(sha256sum "$INSTALL_BIN"      | awk '{print $1}')"
  artifact_sha="$(sha256sum  "$BUILD_ARTIFACT"   | awk '{print $1}')"
  [[ "$installed_sha" == "$artifact_sha" ]]
}

step_09_install_bin() {
  install -m 0755 -o root -g root "$BUILD_ARTIFACT" "$INSTALL_BIN"
  OVERMIND_BIN_CHANGED=1
}
```

- [ ] **Step 2: Wire into `main`**

```bash
  step 09 "install-binary" step_09_install_bin is_done_09
```

- [ ] **Step 3: Lint**

Run: `shellcheck scripts/install.sh`
Expected: no warnings.

- [ ] **Step 4: Commit**

```bash
git add scripts/install.sh
git commit -m "Slice 1: install.sh step 09 — install overmind binary with sha256 idempotency (#1)"
```

---

### Task 17: install.sh step 10 — install systemd unit

**Files:**
- Modify: `scripts/install.sh`

- [ ] **Step 1: Add step 10**

Insert before `# ===== Main =====`:

```bash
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
```

- [ ] **Step 2: Wire into `main`**

```bash
  step 10 "install-unit" step_10_install_unit is_done_10
```

- [ ] **Step 3: Lint**

Run: `shellcheck scripts/install.sh`
Expected: no warnings.

- [ ] **Step 4: Commit**

```bash
git add scripts/install.sh
git commit -m "Slice 1: install.sh step 10 — install overmind.service unit with sha256 idempotency (#1)"
```

---

### Task 18: install.sh step 11 — enable + start overmind.service

**Files:**
- Modify: `scripts/install.sh`

- [ ] **Step 1: Add step 11**

Insert before `# ===== Main =====`:

```bash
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
```

- [ ] **Step 2: Wire into `main`**

```bash
  step 11 "start-service" step_11_start is_done_11
```

- [ ] **Step 3: Lint**

Run: `shellcheck scripts/install.sh`
Expected: no warnings.

- [ ] **Step 4: Commit**

```bash
git add scripts/install.sh
git commit -m "Slice 1: install.sh step 11 — enable+start overmind.service with restart-on-change (#1)"
```

---

### Task 19: install.sh step 12 — finalize (print public key + worker setup)

**Files:**
- Modify: `scripts/install.sh`

- [ ] **Step 1: Add step 12**

Insert before `# ===== Main =====`:

```bash
# ===== Step 12: finalize — print public key + worker setup instructions =====
is_done_12() { return 1; }  # informational, runs every invocation

step_12_finalize() {
  local pubkey
  pubkey="$(cat /home/overmind/.ssh/id_ed25519.pub)"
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

================================================================================
EOF
}
```

- [ ] **Step 2: Wire into `main`**

```bash
  step 12 "finalize" step_12_finalize is_done_12
```

- [ ] **Step 3: Lint**

Run: `shellcheck scripts/install.sh`
Expected: no warnings.

- [ ] **Step 4: Commit**

```bash
git add scripts/install.sh
git commit -m "Slice 1: install.sh step 12 — print public key + worker setup instructions (#1)"
```

---

### Task 20: scripts/test/smoke.sh — post-install AC checklist

**Files:**
- Create: `scripts/test/smoke.sh`

- [ ] **Step 1: Create the smoke script**

```bash
#!/usr/bin/env bash
# scripts/test/smoke.sh — Slice 1 acceptance-criteria assertions.
# Run on the master host AFTER scripts/install.sh completes.
# Exit 0 if all checks pass; non-zero otherwise.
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

exit "$fail"
```

- [ ] **Step 2: Make it executable**

Run: `chmod +x scripts/test/smoke.sh`

- [ ] **Step 3: Lint**

Run: `shellcheck scripts/test/smoke.sh`
Expected: no warnings.

- [ ] **Step 4: Commit**

```bash
git add scripts/test/smoke.sh
git commit -m "Slice 1: smoke.sh post-install AC checklist (#1)"
```

---

### Task 21: GitHub Actions CI workflow

**Files:**
- Create: `.github/workflows/ci.yml`

- [ ] **Step 1: Create the workflow**

```yaml
name: ci
on:
  push:
    branches: [main]
  pull_request:

jobs:
  lint-and-test:
    name: lint + cargo + cidr
    runs-on: ubuntu-22.04
    steps:
      - uses: actions/checkout@v4

      - name: shellcheck
        run: shellcheck scripts/install.sh scripts/lib/*.sh scripts/test/*.sh tests/test_cidr.sh

      - name: rust toolchain (stable)
        uses: dtolnay/rust-toolchain@stable

      - name: cargo build
        run: cargo build --release --locked

      - name: cargo test
        run: cargo test --locked

      - name: cidr table tests
        run: bash tests/test_cidr.sh
```

`--locked` is added to ensure CI doesn't silently update `Cargo.lock`. `dtolnay/rust-toolchain@stable` is a small, well-maintained action that pulls the canonical stable toolchain into the runner without polluting the workflow with rustup-init noise.

- [ ] **Step 2: Verify the YAML parses locally (best-effort)**

If `yq` is installed: `yq eval '.' .github/workflows/ci.yml >/dev/null` — expected: no output, exit 0. If not, skip; GitHub will validate on push.

- [ ] **Step 3: Commit**

```bash
git add .github/workflows/ci.yml
git commit -m "Slice 1: CI workflow — shellcheck, cargo build/test, cidr tests (#1)"
```

---

### Task 22: Final shellcheck + cargo sweep

This task is a single read-the-output gate. No code changes unless lint actually surfaces something.

**Files:** none changed (unless lint surfaces a real issue)

- [ ] **Step 1: Run shellcheck on every shell file**

Run:
```bash
shellcheck scripts/install.sh scripts/lib/*.sh scripts/test/*.sh tests/test_cidr.sh
```
Expected: zero warnings, zero errors. If anything fires, fix it inline (do not silence with `# shellcheck disable=` unless the disable is genuinely justified) and amend the relevant commit.

- [ ] **Step 2: Run `cargo build --release --locked`**

Expected: succeeds with the artifact at `target/release/overmind`.

- [ ] **Step 3: Run `cargo test --locked`**

Expected: 7 tests pass.

- [ ] **Step 4: Run `bash tests/test_cidr.sh`**

Expected: `21 passed, 0 failed`, exit 0.

- [ ] **Step 5: Commit (only if lint surfaced fixes)**

If steps 1-4 surfaced no issues, this task has no commit. If a fix was needed:

```bash
git add <fixed-files>
git commit -m "Slice 1: shellcheck/cargo cleanup pass (#1)"
```

---

### Task 23: Tier 2 manual VM verification

This task is the manual verification gate. It's the only way to validate AC items that depend on a real systemd + NFS host. It is **not** automated in this slice (Slice 8 will add cross-host VM automation).

**Files:** none changed.

**Pre-requisite:** access to a fresh Ubuntu 22.04+ VM (cloud, multipass, vagrant, lxd — operator's choice). Ideally with `tailscale up` already run, but not required (preflight emits a warning, not an abort).

- [ ] **Step 1: Sync the branch to the VM and run install (Phase 1 of spec §9 Tier 2)**

On the VM:
```bash
git clone https://github.com/Ciscodefran/overmind.git /opt/overmind
cd /opt/overmind
git checkout <branch>          # whatever branch this work lives on
sudo ./scripts/install.sh
```
Expected: installer prints step-by-step progress, ends with the "Overmind master is installed and running" banner, exits 0.

- [ ] **Step 2: Run `smoke.sh`**

```bash
sudo ./scripts/test/smoke.sh
```
Expected: every line says `PASS`, exit code 0.

- [ ] **Step 3: Idempotent re-run (Phase 2 of Tier 2)**

```bash
sudo ./scripts/install.sh 2>&1 | tee /tmp/second-run.log
grep -q 'skipping' /tmp/second-run.log
! grep -qE 'systemctl restart|enable --now overmind' /tmp/second-run.log
sudo ./scripts/test/smoke.sh
```
Expected: every step except 00 (preflight), 08 (cargo build, idempotent via incremental compilation), and 12 (finalize, informational) logs `skipping (already done)`. No service restarts. smoke.sh still PASSes.

- [ ] **Step 4: CIDR-replacement re-run (Phase 3 of Tier 2 — regression coverage for spec §3 D6)**

```bash
sudo ./scripts/install.sh --private-network-cidr 10.42.0.0/16 \
  2>&1 | tee /tmp/third-run.log
exportfs -v | awk '$1 == "/srv/overmind"' | grep -q "10.42.0.0/16"
! exportfs -v | awk '$1 == "/srv/overmind"' | grep -q "100.64.0.0/10"
test "$(exportfs -v | awk '$1 == "/srv/overmind"' | wc -l)" -eq 1
sudo ./scripts/test/smoke.sh
```
Expected: new CIDR present, old CIDR gone, exactly one export line, smoke.sh still PASSes.

- [ ] **Step 5: Manual abort-path checks (spec §10 row "aborts cleanly")**

Run each on the VM (or wherever convenient) and confirm the error message + non-zero exit:

```bash
# (a) without sudo
./scripts/install.sh
# Expected stderr: "must be run as root (use sudo)", exit 1.

# (b) with invalid CIDR
sudo ./scripts/install.sh --private-network-cidr 999.0.0.0/8
# Expected stderr: "invalid --private-network-cidr: '999.0.0.0/8'", exit 1.

# (c) on a non-Ubuntu host (e.g., a Debian or macOS box, if available)
sudo ./scripts/install.sh
# Expected stderr: "Ubuntu only; detected: ...", exit 1.
```

- [ ] **Step 6: Update issue #1**

Per spec §11, update the issue body to reflect the four superseded AC rows:
- `id overmind reports UID 1000, GID 1000` → `getent passwd overmind` returns a record (UID allocator-chosen).
- `/srv/overmind owned by 1000:1000` → `/srv/overmind owned by overmind:overmind` (symbolic).
- `exportfs -v ... anonuid=1000,anongid=1000` → `exportfs -v` lists exactly one line with `root_squash` and no `anonuid`.
- Remove `aborts when UID 1000 is taken by a different user`.

This is a one-time documentation edit on the GitHub issue itself, not a code commit. After updating, mark the issue's checklist accordingly.

- [ ] **Step 7: Final summary on the PR**

When opening the Slice 1 PR, include in the description:
- Spec link: `docs/superpowers/specs/2026-05-09-master-self-install-design.md`
- Plan link: `docs/superpowers/plans/2026-05-10-phase-1-slice-1-master-self-install.md`
- Tier 1 evidence: GitHub Actions green ✅
- Tier 2 evidence: paste the `smoke.sh` `PASS` output from steps 2, 3, and 4 of this task, plus the abort-path stderr from step 5.
- Note that issue #1 ACs were updated per the deviation in §3 D6/D7/D9.

---

## Self-Review Notes

Spec coverage check (post-write):

| Spec section | Covered by tasks |
|---|---|
| §1 Goal | All tasks (Slice 1 deliverables) |
| §3 D1 (build from source) | T1, T15 |
| §3 D2 (clone-first) | T7 (SOURCE_ROOT autodetect), T23 |
| §3 D3 (rustup as overmind, absolute path) | T14, T15 |
| §3 D4 (provider-neutral CIDR flag/env/default) | T7 (parse_args, preflight) |
| §3 D5 (single shell file + extracted cidr.sh) | T6, T7-T19 |
| §3 D6 (managed /etc/exports.d file) | T12, T20 |
| §3 D7 (no anonuid, root_squash explicit) | T12, T20 |
| §3 D8 (source mirror) | T15 |
| §3 D9 (allocator-chosen UID, no UID-1000 abort) | T9, T20 |
| §4 Repository layout | T1 (workspace), T5, T6, T7, T20, T21 |
| §5 13-step sequence | T7-T19 (one task per step) |
| §6 Stub daemon behaviors | T2, T3, T4 (all four behaviors via TDD) |
| §7 systemd unit directives | T5 |
| §8 Error handling (set -Eeuo, ERR trap, log_*) | T7 (skeleton) |
| §8 Preflight aborts (root/Ubuntu/CIDR) | T7 (step 00) |
| §8 Tailscale warning (non-blocking) | T7 (step 00) |
| §9 Tier 1 (CI gates) | T6 (cidr tests), T21 (workflow) |
| §9 Tier 2 (manual VM) | T23 |
| §9 smoke.sh contents | T20 |
| §10 ACs | T20 (smoke), T23 (manual rows) |
| §11 Issue #1 update follow-up | T23 step 6 |

No gaps identified.

Type-consistency check: function names referenced in the plan (`step`, `validate_cidr`, `is_done_NN`, `step_NN_*`, `parse_args`, `usage`, `log_info`, `log_warn`, `log_err`, `log_step`, `on_error`, `_desired_export_line`, `run_master`, `print_help`, `install_signal_handlers`, `handle_signal`) are all defined exactly once and used consistently. The Rust functions (`main`, `print_help`, `run_master`, `install_signal_handlers`, `handle_signal`) match their call sites.
