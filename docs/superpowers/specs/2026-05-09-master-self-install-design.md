# Master Self-Install Design (Phase 1 / Slice 1)

**Status:** Approved (brainstorming complete)
**Issue:** [#1 — Phase 1 / Slice 1: Master self-install](https://github.com/Ciscodefran/overmind/issues/1)
**Parent:** PRD §16 Phase 1 (Cluster Foundation), see `Brainstorming.md`
**Authors:** Cisco (jsktec@gmail.com), Claude (Opus 4.7)
**Date:** 2026-05-09

---

## 1. Goal

Turn a bare Ubuntu 22.04+ host into a working Overmind master with **one command** the operator runs after cloning the repo:

```
sudo ./scripts/install.sh
```

By the time the script exits 0, the host has:
- `overmind` system user (allocator-chosen UID/GID; see §3 D9 for why UID 1000 is no longer pinned)
- `/srv/overmind/{auth,projects,worktrees-meta}` directory tree owned by `overmind:overmind`, mode 0750
- ed25519 SSH keypair at `/home/overmind/.ssh/`
- NFSv4 export of `/srv/overmind` to a configurable private network CIDR
- `rabbitmq-server`, `nfs-kernel-server`, `docker.io` services active
- `/usr/local/bin/overmind` binary built from this repo's master crate
- `overmind.service` systemd unit registered, enabled, and running

Re-running the script is a no-op (exit 0, no service restarts).

## 2. Non-goals (explicit, for scope discipline)

- **Tailscale install/auth/up.** Operator pre-installs Tailscale (or another private network) and authenticates separately. Documented in README as the recommended deployment path; the installer does not check for it.
- **RabbitMQ application-layer state** (vhosts, users, permissions). RabbitMQ is left at defaults; Slice 2 (tracer bullet) adds the AMQP user/vhost when worker connections need it.
- **Configuration file** (`/etc/overmind/master.yaml`). Slice 3 introduces the YAML config loader; Slice 1's stub daemon needs no config.
- **Worker bootstrap.** Slice 4 handles SSH-driven worker setup. Slice 1 only prints the public key and the worker setup command for operator copy-paste.
- **Real master logic** (job submission, RabbitMQ producer/consumer, NFS-aware coordination). Slice 2+ replaces the stub daemon.
- **macOS master.** Phase 1 is Ubuntu-only; macOS deferred to Phase 2d.
- **Uninstaller / rollback.** Out of scope; idempotent re-run plus manual cleanup is sufficient for Slice 1.
- **Automated VM-based E2E.** Deferred to Slice 8 (Phase 1 exit), which already needs cross-host VM automation for `submit-test-job`.

## 3. Architectural decisions

The four foundational decisions (resolved during brainstorming):

| # | Question | Decision |
|---|---|---|
| D1 | Where does the `overmind` binary come from? | Build from source on the host. Slice 1 scaffolds the cargo workspace + a minimal stub daemon, and the installer runs `cargo build --release` on the master. |
| D2 | How is the installer invoked? | Clone-first: operator runs `git clone` + `sudo ./scripts/install.sh`. No `curl \| bash` bootstrap layer; no release pipeline dependency. |
| D3 | How is the Rust toolchain provisioned? | The canonical cargo path is **`/home/overmind/.cargo/bin/cargo`**. Step 07 checks `test -x` on that path; if absent, the installer runs `rustup-init -y --default-toolchain stable --profile minimal` as the `overmind` user, which creates exactly that file. The installer **always** invokes cargo by absolute path — never bare `cargo` — to avoid `sudo`'s `secure_path` stripping `/home/overmind/.cargo/bin` from PATH. The `cargo build --release` step runs as the `overmind` user. Operators who already have a system-wide cargo elsewhere can opt in by symlinking it to the canonical path before running the installer; this keeps the installer's PATH model invariant. |
| D4 | How is the network CIDR for NFS export determined? | Provider-neutral. Flag `--private-network-cidr` > env `OVERMIND_PRIVATE_NETWORK_CIDR` > default `100.64.0.0/10` (the recommended Tailscale tailnet range, but only a default — Headscale/WireGuard/VPC operators pass their own). The installer validates CIDR format only; it does not check for any specific VPN daemon. |

The structural decision:

| # | Question | Decision |
|---|---|---|
| D5 | Installer code layout? | Single shell script `scripts/install.sh`. Step functions + per-step idempotency guards. The only extracted helper is `scripts/lib/cidr.sh::validate_cidr` (because it's a pure function with table-driven test value). All other code stays in `install.sh`. Modularization deferred to Slice 4 if and when SSH worker bootstrap genuinely shares primitives. |

NFS export decisions (added after adversarial review of the initial spec, 2026-05-10):

| # | Question | Decision |
|---|---|---|
| D6 | How is the NFS export line stored? | A dedicated file `/etc/exports.d/overmind.exports` containing exactly one line for `/srv/overmind`. The installer owns this file: every run compares desired content to actual content and atomically rewrites (stage+rename) on mismatch, then `exportfs -ra`. **Why this matters:** appending to `/etc/exports` with an exact-line idempotency guard would leave stale CIDRs exported when an operator re-runs with a different `--private-network-cidr` — the old line stays, the new line is appended, and the previous network keeps access indefinitely. Owning a dedicated file makes CIDR replacement safe by construction. `nfs-kernel-server` on Ubuntu 22.04+ reads `/etc/exports.d/*.exports` natively. |
| D7 | Anonymous-UID mapping for the export | Kernel default `root_squash`, stated explicitly for intent. No `anonuid` / `anongid` overrides. **Why this matters:** setting `anonuid` to match the service-owner UID — as the original AC's `anonuid=1000,anongid=1000` did, when the service owner was also UID 1000 — maps client root (squashed by NFS) to the service-owner identity. Any host within the configured CIDR can then write to `/srv/overmind` as if it were the master service, defeating `root_squash`. The principle is general: never set `anonuid` to a UID that owns writable service state. Worker writes do not depend on `anonuid` either way: containers present their real UID through RPC credentials, and `anonuid` is consulted only for squashed root. Without the override, kernel-default mapping (squashed root → `nobody`/UID 65534) cannot write to a 0750 owner-only directory, which is the correct behavior. **AC divergence:** issue #1 row 8 currently mandates `anonuid=1000,anongid=1000` in `exportfs -v` output; this spec supersedes that and the issue's AC needs updating (tracked in §11). |
| D8 | Where does cargo build, given that the cloned source tree is operator/root-owned? | The installer mirrors the source tree to `/var/lib/overmind/source/` (owned by `overmind:overmind`) via `rsync -a --delete --exclude=.git` on every run, then builds inside the mirror. **Why this matters:** the documented flow is `git clone … && sudo ./scripts/install.sh`, which leaves the clone owned by the operator (or root). When step 08 runs as the `overmind` user, cargo needs to write `Cargo.lock`, the build-script fingerprint cache, and incremental metadata — and even though `--target-dir` redirects the bulk of artifacts, cargo will still touch `Cargo.lock` in the workspace root. Without a writable workspace, the build fails with EACCES. Mirroring isolates the operator's clone from any cargo-side effects, makes the build reproducible regardless of where the operator clones to, and naturally supports re-runs (rsync's `--delete` keeps the mirror in lockstep with the source). The mirror is fast on subsequent runs (small repo, hardlink-friendly) and excludes `.git/` because the build doesn't need history. |
| D9 | Host service UID vs cluster runtime UID | The host's `overmind` system user is created with `useradd --system --create-home --shell /bin/bash overmind` — **allocator-chosen UID**, not a hard-coded UID 1000. The installer reuses an existing `overmind` user if one exists (no UID check); it does **not** abort because UID 1000 is occupied by some other user. **Why this matters:** the original PRD coupled host-service-UID = container-runtime-UID = 1000. That's a category error: container UIDs map onto the NFS server through RPC credentials and anonymous-UID semantics, not through the host service user's identity. The host's `overmind` UID is purely an internal master-side detail. Forcing UID 1000 makes the installer abort on hosts where UID 1000 is already taken (a `ubuntu` cloud-init user, a docker-installed system user, a developer's primary account on their dev machine), which is hostile UX for a coupling that buys nothing in Slice 1. **Cluster runtime UID is deferred to Slice 5** (NFS worker), where there's actual worker code and real cross-host writes to validate against. If Slice 5 decides workers must run as a specific numeric UID, that slice owns the corresponding `chown -R` migration of `/srv/overmind`. **AC divergence:** issue #1 mandates UID/GID 1000 in two of its rows; this spec supersedes both, and the issue's AC needs updating (tracked in §11). |

## 4. Repository layout (post-Slice-1)

```
overmind/
├── Brainstorming.md                   # existing PRD
├── .gitignore                         # existing
├── Cargo.toml                         # NEW: workspace root
├── crates/
│   └── master/
│       ├── Cargo.toml                 # NEW: bin "overmind"
│       └── src/main.rs                # NEW: stub daemon
├── scripts/
│   ├── install.sh                     # NEW: master self-installer
│   ├── lib/
│   │   └── cidr.sh                    # NEW: validate_cidr() (sourced by install.sh)
│   └── test/
│       └── smoke.sh                   # NEW: post-install AC checklist
├── systemd/
│   └── overmind.service               # NEW: unit file (installed verbatim)
├── tests/
│   └── test_cidr.sh                   # NEW: table-driven test for validate_cidr
└── docs/
    └── superpowers/specs/
        └── 2026-05-09-master-self-install-design.md   # this document
```

## 5. Installer step sequence

`scripts/install.sh` runs the following 13 steps in order. Each step has an `is_done_NN()` guard that checks **OS state** (not a marker file) and skips the step if the goal is already satisfied.

| # | Step | Idempotency guard |
|---|---|---|
| 00 | CLI parse + preflight: `--private-network-cidr` parsing, `--help`, `--version`, root check, Ubuntu 22.04+ check, CIDR format validation | runs every invocation |
| 01 | apt install: `rabbitmq-server nfs-kernel-server docker.io docker-compose-v2 tini git curl jq sqlite3 build-essential rsync shellcheck` | `dpkg -s <pkg>` for all packages → all OK ⇒ skip. **`build-essential` is required**: rustup ships rustc/cargo but no system linker (`cc`, `ld`); on a minimal Ubuntu image the stub crate's link step fails without it. `rsync` is required by step 08, `docker-compose-v2` by the bootstrap e2e harness, and `shellcheck` by the operator-run verification gate. |
| 02 | Create `overmind` system user with allocator-chosen UID/GID | `getent passwd overmind` returns a record ⇒ skip (any existing UID is reused — see §3 D9). Otherwise: `useradd --system --create-home --shell /bin/bash overmind`. No UID-1000 check, no abort if UID 1000 is occupied by another user. |
| 03 | Create service directories: `/srv/overmind/{auth,projects,worktrees-meta}`, `/var/lib/overmind`, `/var/lib/overmind/source`, `/var/lib/overmind/build` (all owned by `overmind:overmind`, mode 0750) | `stat -c '%U:%G %a'` ⇒ `overmind:overmind 750` on every path ⇒ skip. The two subdirs under `/var/lib/overmind` are required before step 08: `source/` is the rsync mirror target (D8), `build/` is the cargo `--target-dir`. `/var/lib/overmind` itself is also the path declared in the systemd unit's `ReadWritePaths=`. Symbolic ownership (not numeric) — see §3 D9. |
| 04 | Generate ed25519 SSH keypair at `/home/overmind/.ssh/id_ed25519` | private key exists with mode 0600 ⇒ skip |
| 05 | Ensure `/etc/exports.d/` exists, then write `/etc/exports.d/overmind.exports` (single line owned by the installer) and run `exportfs -ra` | First `install -d -m 0755 -o root -g root /etc/exports.d` (no-op if it already exists; `nfs-common` ships it on most Ubuntu installs but minimal images may lack it). Then compare desired single-line content to the existing managed file (file missing or content differs ⇒ atomically stage+rename a new file with mode 0644 owned by `root:root`, then `exportfs -ra`); identical content ⇒ skip the rewrite. The installer never touches `/etc/exports`. |
| 06 | systemd: enable + start `rabbitmq-server`, `nfs-kernel-server`, `docker` | all three `is-enabled` AND `is-active` ⇒ skip |
| 07 | Provision Rust toolchain (as `overmind` user, only if missing) | `test -x /home/overmind/.cargo/bin/cargo` ⇒ skip. Otherwise: `sudo -u overmind sh -c 'curl --proto =https --tlsv1.2 -sSf https://sh.rustup.rs \| sh -s -- -y --default-toolchain stable --profile minimal --no-modify-path'`. (`--no-modify-path` keeps rustup from rewriting `~/.profile`; the installer doesn't depend on PATH modifications because all cargo invocations are absolute.) |
| 08 | Mirror source to `/var/lib/overmind/source/` and build master crate | First `rsync -a --delete --exclude=.git "$SOURCE_ROOT/" /var/lib/overmind/source/` where `SOURCE_ROOT="$(cd "$(dirname "$0")/.." && pwd)"`. The destination is pre-created in step 03 with ownership `overmind:overmind` and mode `0750`; rsync preserves source file modes but does not change destination dir ownership, which is exactly what we want. Then build with: `sudo -u overmind /home/overmind/.cargo/bin/cargo build --release --manifest-path /var/lib/overmind/source/Cargo.toml --target-dir /var/lib/overmind/build`. **Always absolute cargo path** — sudo's `secure_path` does not include `/home/overmind/.cargo/bin`. Building inside the mirror (D8) means cargo can freely write `Cargo.lock` and incremental metadata without touching the operator's clone. Cargo's own incremental compilation provides idempotency: a no-op rebuild costs ~hundreds of ms and is more correct than a custom mtime/Cargo.lock heuristic. |
| 09 | Install binary to `/usr/local/bin/overmind` | Build artifact path: `/var/lib/overmind/build/release/overmind` (cargo's standard `<target-dir>/release/<bin-name>` layout). sha256 of installed binary equals sha256 of build artifact ⇒ skip; otherwise `install -m 0755 -o root -g root` (atomic via stage+rename). On change, set `OVERMIND_BIN_CHANGED=1`. |
| 10 | Install systemd unit to `/etc/systemd/system/overmind.service` | sha256 match ⇒ skip; otherwise write + `systemctl daemon-reload`. On change, set `OVERMIND_UNIT_CHANGED=1`. |
| 11 | Enable + start `overmind.service` | If `is-enabled` and `is-active` are both true AND `OVERMIND_BIN_CHANGED` and `OVERMIND_UNIT_CHANGED` are both unset ⇒ skip. Otherwise: `systemctl enable --now overmind.service`, then `systemctl restart overmind.service` if either flag is set. |
| 12 | Print SSH public key + worker setup instructions | informational, runs every invocation |

### Idempotency policy

- **No marker files.** OS state is the source of truth: `dpkg -s`, `getent`, `stat`, `systemctl is-active`, sha256.
- **Partial-failure recovery is "re-run."** If step 7 fails, fix the cause and re-run; steps 1–6 skip via guards, execution resumes at 7.
- **No rollback.** Auto-undo of installed packages, systemd units, or NFS exports has too high a blast radius. A future `scripts/uninstall.sh` (out of scope) can address operator-driven teardown.

### NFS export line (exact, single line in `/etc/exports.d/overmind.exports`)

```
/srv/overmind <private-network-cidr>(rw,sync,root_squash,no_subtree_check)
```

- `<private-network-cidr>` is substituted with the resolved CIDR (flag > env > default).
- `root_squash` is the kernel default; stated explicitly as documentation-as-config so the intent survives copy-edits.
- `no_root_squash` is **not** used.
- `anonuid` / `anongid` are intentionally absent (see §3 D7).
- The file's single-line discipline is what makes idempotent CIDR replacement safe (see §3 D6); a future maintainer should not add a second export line to this file.

## 6. Stub master daemon

The Slice 1 binary is intentionally minimal — just enough for `systemctl is-active overmind` to read `active (running)`. Slice 2+ replaces it.

### `crates/master/Cargo.toml`

- `name = "overmind"`, `version = "0.1.0"`, `edition = "2021"`, `publish = false`
- One dependency: `libc = "0.2"` (only for SIGTERM/SIGINT handlers; no `tokio`, no `tracing`, no `clap` until a slice actually uses them)

### `crates/master/src/main.rs`

Required behaviors (the spec does not pin source code; any implementation that satisfies these and the `cargo test` cases in §9 is conformant):

- `overmind --version` / `-V` → prints `overmind <version>` to stdout, exit 0
- `overmind --help` / `-h` / no args → prints usage to stdout, exit 0
- `overmind master` → logs a startup line to stderr, enters an idle loop with 1-second ticks, installs SIGTERM and SIGINT handlers that set an atomic stop flag, and exits 0 cleanly within 30 seconds of receiving either signal (logging a shutdown line)
- `overmind <unknown>` → prints `overmind: unknown subcommand '<arg>'` to stderr followed by usage, exit 2

The startup log line should include the version string so journald output is self-identifying for the operator.

## 7. systemd unit (`systemd/overmind.service`)

Installed verbatim to `/etc/systemd/system/overmind.service`. Key directives:

- `Type=simple`, `ExecStart=/usr/local/bin/overmind master`
- `User=overmind`, `Group=overmind` (symbolic; numeric UID/GID is allocator-chosen — see §3 D9)
- `Requires=rabbitmq-server.service nfs-kernel-server.service`, `After=network-online.target rabbitmq-server.service nfs-kernel-server.service docker.service`
- `Restart=on-failure`, `RestartSec=5s`, `TimeoutStopSec=30s`
- `KillMode=mixed`, `KillSignal=SIGTERM`
- Hardening: `NoNewPrivileges=true`, `ProtectSystem=strict`, `ProtectHome=read-only`, `ReadWritePaths=/srv/overmind /var/lib/overmind`, `PrivateTmp=true`
- Logging: `StandardOutput=journal`, `StandardError=journal`, `SyslogIdentifier=overmind`
- `WantedBy=multi-user.target`

## 8. Error handling

### Bash safety mode

```bash
set -Eeuo pipefail
shopt -s inherit_errexit
IFS=$'\n\t'
```

### ERR trap

`trap 'on_error $? $LINENO ...' ERR` reports: failing step name (via `CURRENT_STEP` set on each step entry), file:line, function stack, the failing command, exit code, and a re-run hint that includes the original argv.

### Logging

All output via `log_info` / `log_warn` / `log_err` / `log_step` to stderr, prefix `[overmind-install] [LEVEL]`. No `--quiet`; verbose by default.

### Preflight aborts (step 00)

| Condition | Message |
|---|---|
| Not run as root | "must be run as root (use sudo)" |
| `/etc/os-release` ID ≠ ubuntu | "Ubuntu only; detected: $ID. macOS master is out of scope for Phase 1." |
| Ubuntu version < 22 | "Ubuntu 22.04+ required; detected: $VERSION_ID" |
| Invalid `--private-network-cidr` | "invalid --private-network-cidr: '$cidr'" |

(UID-1000-occupancy is **not** an abort condition; see §3 D9.)

### Preflight warnings (continue)

- `tailscale status` not present or no tailnet IP detected → warn `"tailscale not detected. If you intend to deploy on Tailscale, run 'tailscale up' before connecting workers. Continuing with private-network CIDR=$cidr..."`. **This is not abort** — provider-neutral policy.

### Failure model summary

| Property | Behavior |
|---|---|
| Detection | `set -e` + ERR trap |
| Reporting | step name, file:line, function stack, command, exit code, re-run hint |
| Recovery | operator fixes cause, re-runs same command; idempotency guards skip completed steps |
| Rollback | none |
| Concurrency protection | none (single-operator tool; concurrent invocations fail naturally via `set -e` on apt/systemd lock contention) |

## 9. Testing strategy

Three tiers; only Tiers 1 and 2 are in Slice 1's scope.

### Tier 1 — In-repo, runs in CI on every PR

| Gate | Command | Pass condition |
|---|---|---|
| Shell lint | `shellcheck scripts/install.sh scripts/lib/*.sh scripts/test/*.sh` | 0 warnings |
| Build | `cargo build --release` | exit 0 |
| Rust tests | `cargo test` | all cases pass; covers `--version`, `--help`, unknown-subcommand exit 2, SIGTERM-causes-clean-exit-within-30s |
| CIDR table tests | `bash tests/test_cidr.sh` | every table case passes; covers valid CIDRs (`10.0.0.0/8`, `100.64.0.0/10`, `192.168.1.0/24`), invalid octets (`256.0.0.1/8`), invalid prefix (`10.0.0.0/33`), missing prefix, malformed strings |

### Tier 2 — Slice 1 verification (manual, fresh Ubuntu 22.04+ VM)

Operator/reviewer runs three phases:

**(1) Initial install + AC checklist:**
```
git clone https://github.com/Ciscodefran/overmind.git /opt/overmind
cd /opt/overmind
sudo ./scripts/install.sh
./scripts/test/smoke.sh                              # AC checklist as assertions
```

**(2) Idempotent no-op re-run:**
```
sudo ./scripts/install.sh 2>&1 | tee second-run.log  # same args
grep -q 'skipping' second-run.log && \
  ! grep -q 'restart\|enabled --now' second-run.log  # no service churn
./scripts/test/smoke.sh                              # still passes
```

**(3) CIDR-replacement regression check (covers D6):**
```
sudo ./scripts/install.sh --private-network-cidr 10.42.0.0/16 \
  2>&1 | tee third-run.log
exportfs -v | awk '$1 == "/srv/overmind"' | grep -q "10.42.0.0/16"      # new CIDR present
! exportfs -v | awk '$1 == "/srv/overmind"' | grep -q "100.64.0.0/10"   # old CIDR gone
test "$(exportfs -v | awk '$1 == "/srv/overmind"' | wc -l)" -eq 1       # exactly one line
./scripts/test/smoke.sh                                                  # still passes
```

Phase (3) is the regression test for the adversarial-review finding that an append-only export design would silently retain access for the old CIDR. It must be run by anyone reviewing changes to step 05 of the installer.

`scripts/test/smoke.sh` codifies issue #1's acceptance criteria as `check "<name>" "<command>"` lines. Exit 0 = all AC items pass.

```bash
#!/usr/bin/env bash
set -euo pipefail
fail=0
check() { if eval "$2"; then echo "PASS  $1"; else echo "FAIL  $1"; fail=1; fi; }

# Helper: lines from `exportfs -v` belonging to /srv/overmind
overmind_exports() { exportfs -v | awk '$1 == "/srv/overmind"'; }

check "overmind.service active"       'systemctl is-active --quiet overmind'
check "rabbitmq-server active"        'systemctl is-active --quiet rabbitmq-server'
check "nfs-kernel-server active"      'systemctl is-active --quiet nfs-kernel-server'
check "docker active"                 'systemctl is-active --quiet docker'
check "overmind user exists"          'getent passwd overmind >/dev/null'
check "overmind group exists"         'getent group  overmind >/dev/null'
check "/home/overmind owned"          'test "$(stat -c "%U:%G" /home/overmind)" = "overmind:overmind"'
check "/srv/overmind owner+mode"      'test "$(stat -c "%U:%G %a" /srv/overmind)" = "overmind:overmind 750"'
check "/srv/overmind/auth"            'test "$(stat -c "%U:%G %a" /srv/overmind/auth)" = "overmind:overmind 750"'
check "/srv/overmind/projects"        'test "$(stat -c "%U:%G %a" /srv/overmind/projects)" = "overmind:overmind 750"'
check "/var/lib/overmind owned"       'test "$(stat -c "%U:%G" /var/lib/overmind)" = "overmind:overmind"'
check "ssh key 0600"                  'test "$(stat -c "%a" /home/overmind/.ssh/id_ed25519)" = "600"'
check "ssh pubkey exists"             'test -f /home/overmind/.ssh/id_ed25519.pub'

# NFS export: exactly one line, root-squashed, no anonuid override
check "managed export file exists"    'test -f /etc/exports.d/overmind.exports'
check "managed export file 1 line"    'test "$(wc -l < /etc/exports.d/overmind.exports)" -eq 1'
check "/etc/exports untouched"        '! grep -qE "^[[:space:]]*/srv/overmind\\b" /etc/exports'
check "exportfs has 1 overmind line"  'test "$(overmind_exports | wc -l)" -eq 1'
check "export honors root_squash"     '! overmind_exports | grep -q "no_root_squash"'
check "export has no anonuid=1000"    '! overmind_exports | grep -qE "anonuid=1000|anongid=1000"'

check "binary at /usr/local/bin"      'test -x /usr/local/bin/overmind'
check "binary --version works"        '/usr/local/bin/overmind --version | grep -q "^overmind "'

exit "$fail"
```

### Tier 3 — Out of scope for Slice 1

Vagrant/Multipass/qemu-based automated E2E lands in Slice 8 (Phase 1 exit verification — `submit-test-job` E2E), where master+worker VM coordination is already required.

### Explicitly not done

- **Container-based integration tests.** systemd-in-container, NFS server in container, and `/etc/exports` isolation make AC verification infeasible without distorting the installer.
- **Mock systemd / mock apt.** The installer's value is OS side effects; mocked tests provide no signal.
- **Rollback tests.** No rollback exists.
- **Concurrency tests.** Single-operator tool; `set -e` plus apt/systemd lock contention is sufficient.

## 10. Acceptance criteria (this spec governs; supersedes issue #1 row 8)

- [ ] On a fresh Ubuntu 22.04+ host, running the installer end-to-end produces an `overmind.service` in `active (running)` state.
- [ ] **(revised)** `getent passwd overmind` returns a record. The numeric UID/GID is allocator-chosen by `useradd --system`; specific UID values are deliberately not pinned by Slice 1 (rationale and original-AC divergence: §3 D9). Subsequent runs reuse whatever UID the existing `overmind` user holds.
- [ ] `systemctl is-active rabbitmq-server` returns `active`.
- [ ] `systemctl is-active nfs-kernel-server` returns `active`.
- [ ] `systemctl is-active docker` returns `active`.
- [ ] `ls -ld /srv/overmind /srv/overmind/auth /srv/overmind/projects` shows owner `overmind:overmind` (symbolic) and mode `0750`.
- [ ] `/home/overmind/.ssh/id_ed25519` and `id_ed25519.pub` exist with correct permissions; installer prints the public key and worker setup instructions.
- [ ] **(revised)** `exportfs -v` lists exactly one export line for `/srv/overmind` matching the configured `<private-network-cidr>`, with `root_squash` in effect (no `no_root_squash`) and **no** `anonuid` / `anongid` overrides. The export is sourced from `/etc/exports.d/overmind.exports`; `/etc/exports` is untouched. Rationale and original-AC divergence: see §3 D6 and D7.
- [ ] Re-running the installer with the same args is a no-op (exit 0, no service restart, idempotent).
- [ ] Re-running with a **different** `--private-network-cidr` replaces the export atomically (old CIDR no longer appears in `exportfs -v`, exactly one export line remains). Regression coverage: §9 Tier 2 phase (3).
- [ ] **(revised)** Installer aborts cleanly with a clear error when run on non-Ubuntu, when run without root, or when given an invalid `--private-network-cidr`. (UID-1000 occupancy is **no longer** a failure mode — see §3 D9 and the removed preflight check in §8.)

**Verification mapping:**
- Rows 1–8: automated by `scripts/test/smoke.sh` on a fresh VM.
- Row 9 (same-args idempotent re-run): verified by the Tier 2 second-run procedure (re-run produces no `restart` / `enable --now` log lines and `smoke.sh` still passes).
- Row 10 (CIDR-replacement re-run): verified by Tier 2 phase (3).
- Row 11 (clean abort on non-Ubuntu / non-root / invalid CIDR): only CIDR validation has Tier 1 unit coverage (`tests/test_cidr.sh`). The non-Ubuntu and non-root abort branches require host-shaping that's not unit-testable, so they are verified by a brief manual exercise on (a) a non-Ubuntu host (e.g., Debian or macOS) and (b) running the installer without `sudo`. Each must produce the documented error message and a non-zero exit.

## 11. Open questions and follow-ups

None block implementation of the spec as written.

**Follow-up required outside this spec:**

1. **Update issue #1 ACs to match this spec.** Three rows of issue #1 are superseded:
   - Row "id overmind reports UID 1000, GID 1000" → revised: `getent passwd overmind` returns a record; UID/GID is allocator-chosen. Rationale: §3 D9.
   - Row "/srv/overmind owned by 1000:1000" → revised: owned by `overmind:overmind` (symbolic). Rationale: §3 D9.
   - Row "anonuid=1000,anongid=1000" → revised: no `anonuid`/`anongid` overrides; `root_squash` only. Rationale: §3 D7.
   - Row "aborts when UID 1000 is taken by a different user" → removed (UID-1000 occupancy is not a failure mode under the revised design).

   Owner of issue #1 or the operator merging Slice 1 should update the issue body before close so the issue's history correctly reflects the shipped behavior.

**Minor questions for plan review:**

1. Should `scripts/install.sh` accept `--clone-source-dir <path>` to override autodetection of the source root? Default behavior (use `$(dirname "$0")/..`) covers the documented clone-first flow; a flag would only matter if someone runs the script outside its repo. Defer unless requested.
2. Should `install.sh` invoke `smoke.sh` automatically on success? Current design keeps them separate so smoke is an independent verification (and so a buggy installer that masks AC failures via its own smoke run is caught by reviewers running smoke.sh directly). Worth confirming during plan review that this separation is the intended posture.

## 12. References

- Issue: https://github.com/Ciscodefran/overmind/issues/1
- PRD: `Brainstorming.md` (sections 4 cluster topology, 5.1 user/UID, 7.1 NFS, 16 roadmap)
- ADRs: none yet (this is the first slice; ADRs accumulate as design decisions need durable cross-slice references)
