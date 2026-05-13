# Phase 1 / Slice 4 — SSH-based idempotent worker bootstrap (Ubuntu) Design

**Status:** Brainstorming (awaiting user approval)
**Issue:** [#4 — Phase 1 / Slice 4: SSH-based idempotent worker bootstrap (Ubuntu)](https://github.com/Ciscodefran/overmind/issues/4)
**Parent:** PRD §16 Phase 1 (Cluster Foundation); bootstrap contract `Brainstorming.md` §5.2; worker UID/GID contract §5.1
**Blocked by:** [#3](https://github.com/Ciscodefran/overmind/issues/3) (closed — Slice 3 YAML config loader)
**Authors:** Cisco (jsktec@gmail.com), Claude (Opus 4.7)
**Date:** 2026-05-13

---

## 1. Goal

Add a new master CLI subcommand:

```text
overmind [--config <path>] bootstrap-worker <worker-id>
```

that SSHes from the master to a configured Ubuntu worker host and runs an idempotent remote bootstrap, leaving the host ready to participate in the Slice 2 tracer flow. By the time this slice exits:

- `crates/master` ships a `bootstrap` module that loads the Slice 3 config, looks up the named worker, fast-fails on unknown / disabled / non-Ubuntu workers before any SSH attempt, and orchestrates the remote bootstrap.
- A vendored bash payload at `scripts/worker-bootstrap.sh` runs the remote steps in order: OS check → UID/GID check → apt → docker group → `/var/overmind/` layout → install `overmind-worker` binary → install systemd unit → daemon-reload / enable / start. Re-running the bootstrap on an already-correct host is a no-op that does **not** restart the worker service.
- A vendored systemd unit template at `systemd/overmind-worker.service` is rendered with the worker id and master AMQP URL on the remote host.
- After bootstrap, `systemctl is-active overmind-worker.service` reports `active`, and `overmind --config <path> submit-test-job <worker-id>` succeeds against the bootstrapped worker using the same config that drove the bootstrap.
- Errors are attributed to the failing step (`[STEP] step_NN <name>` / `[ERR] step_NN <name>: <message>`) and the master command exits non-zero.

The Slice 1 master daemon stub stays unchanged. A later slice's master daemon will perform bootstrap-on-startup (PRD §5.2); Slice 4 only ships the manual operator command.

## 2. Non-goals (scope discipline)

- **macOS worker bootstrap.** The `os: macos` config value is rejected with a clear error at the master before any SSH attempt. The macOS branch lands in a later phase.
- **Automatic bootstrap-on-startup.** A later slice's master daemon will invoke `bootstrap-worker` on its `enabled: true` workers at boot (PRD §5.2 trigger); Slice 4 ships only the manual subcommand.
- **NFS mount registration / fstab entries.** Worker NFS layout, mount validation, and the cross-host runtime-UID question for `/srv/overmind` are owned by [#5](https://github.com/Ciscodefran/overmind/issues/5) (Slice 5 — NFS worker). Slice 4 only verifies that the worker host's `overmind` user is at UID/GID `1000:1000` so the NFS contract is **possible**.
- **Docker registry plumbing / agent image pull.** PRD §5.2 step 9 ("agent image pull") is Slice 6 territory. Slice 4 installs the worker daemon binary only.
- **Heartbeat protocol changes.** Slice 7 owns the structured worker → master heartbeat. Slice 4's worker daemon continues to run with its Slice 2/3 behavior.
- **Multi-worker fan-out (`overmind bootstrap-all`).** Slice 4 is one worker per invocation. Operators run the command per worker; the master daemon orchestrates fan-out later.
- **Master config changes.** Schema is frozen post-Slice-3; Slice 4 only reads existing fields.
- **Removing the worker's `OVERMIND_RABBITMQ_URL` env fallback.** Slice 3 §10 noted this fallback "can be removed" once SSH bootstrap plumbs the URL. Slice 4 plumbs the URL into the systemd unit but **leaves the fallback intact** to keep manual worker invocations (e.g. CI, debugging) working. Removal is its own follow-up; not in this slice's diff.
- **Worker-side `--config` file.** Workers remain config-file-free in Phase 1; the systemd unit carries the AMQP URL as a CLI arg.
- **Telegram / failure-notification integration** (PRD §5.2 "실패 처리"). Phase 2 territory.
- **Pre-existing host-key trust** (e.g. populating `known_hosts`). Slice 4 uses `StrictHostKeyChecking=accept-new` so the first connect TOFU-pins the worker, and subsequent runs verify against `known_hosts`. Bulk pre-population is an operator concern, not a Slice 4 deliverable.
- **Worker binary built on the worker host.** The Slice 4 binary is the master's pre-built `/usr/local/bin/overmind-worker` from `install.sh` step 09. Single-arch (`x86_64-linux`) for Phase 1.

## 3. Architectural decisions

| # | Question | Decision |
|---|---|---|
| D1 | SSH transport? | The system `ssh` and `scp` binaries, invoked via `tokio::process::Command`. The remote payload is piped to `ssh ... bash -s -- <args>` on stdin (no remote temp file). Rationale: mirrors `scripts/install.sh`'s bash-first idiom the project already operates; the operator's `~/.ssh/config` and `known_hosts` apply naturally; no new SDK dependency for what is structurally one SSH exec call. Pure-Rust `russh` was considered and rejected for Slice 4 — host-key handling, agent integration, key-format coverage, and structured remote-step reporting are all outside this slice's scope. |
| D2 | SSH identity? | Default: lookup `getent passwd overmind` for its home, use `<home>/.ssh/id_ed25519` (the keypair `install.sh` step 04 already generated). Override: `--ssh-identity <PATH>` flag. Documented precedence: explicit flag > `overmind`'s `~/.ssh/id_ed25519` > error. When the resolved key file is unreadable by the calling user, fail with a clear error naming the path (the calling user is typically root, sudo'd, or `overmind` itself — all of which can read the file with appropriate sudo). |
| D3 | SSH flags? | `-o BatchMode=yes -o StrictHostKeyChecking=accept-new -o ConnectTimeout=10 -o ServerAliveInterval=30 -i <identity>`. `BatchMode=yes` prevents any prompt from ever blocking; `accept-new` TOFU-pins first connect without re-prompting; `ConnectTimeout=10` bounds reachability checks; `ServerAliveInterval=30` keeps the channel alive during slow apt steps. `scp` uses the same `-i` and `-o StrictHostKeyChecking=accept-new -o BatchMode=yes`. |
| D4 | Remote payload delivery? | Vendored at `scripts/worker-bootstrap.sh` and piped through `ssh ... bash -s -- <worker-id> <expected-bin-sha> <remote-tmp-bin-path> <expected-unit-sha> <remote-tmp-unit-path>` (five positional args; full surface in §8). Single SSH exec; the script's text is in version control and shellcheck-clean. The bash side **does not render** the systemd unit — it only installs a pre-rendered file the master has already scp'd (see D6). Alternative ("scp the script then exec") was rejected as a needless extra round-trip. |
| D5 | Binary + unit delivery? | Two scp transfers from the master to the worker before the ssh exec: (a) `/usr/local/bin/overmind-worker` → `/tmp/overmind-worker.<unique>`; (b) the in-memory Rust-rendered unit text → `/tmp/overmind-worker.service.<unique>`. After both uploads, the bootstrap step compares each candidate file's sha256 to the expected sha passed as a CLI arg (defense-in-depth against partial uploads), then to the installed file's sha (or empty), and `install -m <mode> -o root -g root <tmp> <dst>` only when content differs. Tmp files removed at end of each step. Mode `0755` for the binary, `0644` for the unit. |
| D6 | Systemd unit shape & single source of truth? | The vendored template at `systemd/overmind-worker.service` is **the only** place the unit body lives. The master `include_str!`s this file at compile time, runs `render_unit_template(worker_id, master_amqp)` over it (substitutes `__OVERMIND_WORKER_ID__` / `__OVERMIND_MASTER_AMQP__`, percent-escapes `%` in the AMQP URL → §9), and scp's the rendered text to the worker. The bootstrap script never re-renders the unit and contains no heredoc copy of it — eliminating the drift class where a script edit could install a stale unit while the vendored template + golden test still pass. `User=overmind`, `Group=overmind`, `After=docker.service network-online.target`, `Restart=on-failure`, `RestartSec=5s`, `ProtectSystem=strict`, `ReadWritePaths=/var/overmind`. `ExecStart=/usr/local/bin/overmind-worker --id __OVERMIND_WORKER_ID__ --master-amqp __OVERMIND_MASTER_AMQP__`. A non-opt-in grep test (§13.4) asserts `scripts/worker-bootstrap.sh` contains no copy of the unit's distinguishing markers, so a future edit that re-introduces a heredoc fails CI. |
| D7 | Worker UID/GID `1000:1000`? | The remote bootstrap **verifies** `id -u overmind = 1000` AND `id -g overmind = 1000` AND `getent group overmind` exists at GID 1000. **It does not create the user.** Failure prints a clear "Linux worker `overmind` user must be UID/GID 1000:1000 (got u=X g=Y)" and aborts before any package or filesystem mutation. This is consistent with the issue's prerequisite boundary and with the [[feedback_uid_separation]] memory's "Slice 5 owns the final cross-host runtime UID/GID policy" note: Slice 4 commits to the PRD-stated worker-host UID contract because the systemd unit and `/var/overmind` ownership require a numeric UID **on the worker**, while Slice 1's allocator-chosen UID on the master is **untouched**. If a future PRD revision changes the worker UID, that change starts in the PRD and propagates here. |
| D8 | `/var/overmind/` layout? | Bootstrap creates four directories with `install -d -m 0750 -o 1000 -g 1000`: `build-cache`, `lanes`, `state`, `worktrees-meta`. Mode `0750` matches Slice 1's `/srv/overmind` choice. Re-runs MUST NOT delete existing contents — `install -d` is used precisely for its safe "create-or-leave" semantics. The `lanes/` directory is intentionally left empty; later phases populate `lanes/<lane-id>/` (state.json, claude-config/, heartbeat) on lane spawn. |
| D9 | Package set? | `docker.io`, `nfs-common`, `tini`, `git`, `curl`, `jq`. Idempotency: per-package `dpkg -s <pkg> >/dev/null 2>&1` guard. `apt-get update` runs once at most, only if at least one package is missing. `DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends ...` matches `install.sh`'s style. |
| D10 | Docker group? | `usermod -aG docker overmind` only when `id -nG overmind \| tr ' ' '\n' \| grep -qx docker` returns false. Matches `install.sh` step 06.5. |
| D11 | OS detection? | First substantive step: parse `/etc/os-release`, require `ID=ubuntu` and `VERSION_ID` major ≥ 22. Failure prints `Ubuntu only; detected: <id> <version>. macOS worker bootstrap is out of scope for Slice 4.` and aborts before any package or service mutation. The master ALSO pre-checks `worker.os == WorkerOs::Ubuntu` from the config and fails before the SSH attempt entirely — D11's remote check is defense-in-depth for the "config says ubuntu but the host disagrees" case (e.g. config typo on a freshly re-imaged macOS host). |
| D12 | Idempotency change-detection? | Two flags in the remote script: `BIN_CHANGED` (binary sha mismatch → install → set 1) and `UNIT_CHANGED` (unit content sha mismatch → write → set 1). After all install steps run, if `UNIT_CHANGED == 1` → `systemctl daemon-reload`. If `BIN_CHANGED == 1` OR `UNIT_CHANGED == 1` → `systemctl restart overmind-worker.service`. Else if `systemctl is-active --quiet overmind-worker.service` is false → `systemctl start overmind-worker.service`. Else → leave running (this is the "re-run no-op" path AC mandates). `systemctl enable --now` is **not** used because it implies start; the change-detection branch handles start/restart explicitly. |
| D13 | Error attribution? | Bootstrap script enters each step with `printf '[STEP] %02d %s\n' "$num" "$name" >&2` and on failure prints `printf '[ERR] %02d %s: %s\n' "$num" "$name" "$msg" >&2` then exits non-zero. The master's `tokio::process::Command` captures the child's stderr verbatim and streams it to its own stderr. On non-zero exit, the master tail-greps the captured stderr for the last `[STEP]` line and appends `bootstrap failed for worker '<id>' at step '<step-name>': remote exit <code>`. |
| D14 | AMQP URL plumbing? | The master passes `cfg.master.rabbitmq_url` literally as the `__OVERMIND_MASTER_AMQP__` substitution. The spec explicitly documents that for **remote** workers operators MUST set `master.rabbitmq_url` to a URL the worker can reach (e.g. `amqp://<master-private-network-ip>:5672`, not `amqp://localhost:5672`). Slice 3's `docs/examples/config.minimal.yaml` continues to use `localhost` because that example is a single-box smoke; the example is not the production template. The Slice 4 `bootstrap-worker` flow does **not** rewrite or validate the URL syntactically; if it's wrong the worker daemon will fail to connect at startup with a clear AMQP error in the journal. |
| D15 | CLI surface? | New subcommand `bootstrap-worker <worker-id>` on the master CLI, with new flag `--ssh-identity <PATH>` (per-invocation override). Global `--config <path>` (Slice 3) still applies. No `--dry-run` in Slice 4 — operators who want a dry-run can read the vendored `scripts/worker-bootstrap.sh` directly; re-evaluate the flag if a real use-case appears in a later slice (auto-bootstrap-on-startup, where unattended dry-runs may become useful). |
| D16 | Exit codes? | `0` success; `1` runtime failure (SSH/scp transport error, remote step failure, unknown / disabled worker, non-Ubuntu config); `2` usage / config error (clap parse, missing config, malformed YAML, validate error). Matches Slice 3's policy: clap-parseable args that fail at lookup → 1; clap-unparseable args or unreadable config → 2. The "non-Ubuntu" master-side fast-fail is a runtime lookup result, so it returns 1 (not 2) — same reasoning as Slice 3's unknown-worker-id case. |
| D17 | Provider-neutral language? | Per [[feedback_provider_neutral_networking]]: the spec, the script, and any docs in this slice talk about "the worker host" / "SSH transport" / "private network address" — no mention of Tailscale / Headscale / WireGuard / OpenVPN. The recommended-deployment doc continues to call out Tailscale as a reference, but that document is unchanged by Slice 4. |
| D18 | Test scripts privilege boundary? | Per [[feedback-test-scripts-use-overmind-user]]: the new `scripts/test/bootstrap_e2e.sh` performs any `docker` invocations through `sudo -u overmind`. `ssh`/`scp` invocations against the disposable worker container also go through `sudo -u overmind` (so the master-side SSH identity is `overmind`'s key on the host running the test, matching how the deployed binary works). |

## 4. Repository layout (post-Slice-4)

```
overmind/
├── Cargo.toml                                              # unchanged
├── crates/
│   ├── master/
│   │   ├── Cargo.toml                                      # unchanged
│   │   ├── src/
│   │   │   ├── lib.rs                                      # edited: + pub mod bootstrap;
│   │   │   ├── config.rs                                   # unchanged
│   │   │   ├── protocol.rs                                 # unchanged
│   │   │   ├── amqp.rs                                     # unchanged
│   │   │   ├── submit.rs                                   # unchanged
│   │   │   ├── bootstrap.rs                                # NEW: BootstrapPlan, run_bootstrap, BootstrapError, render_unit
│   │   │   └── main.rs                                     # edited: + Commands::BootstrapWorker { worker_id, ssh_identity }
│   │   └── tests/
│   │       ├── cli.rs                                      # edited: + bootstrap_worker_unknown/disabled/non_ubuntu/missing_config tests
│   │       ├── protocol.rs                                 # unchanged
│   │       ├── config.rs                                   # unchanged
│   │       ├── bootstrap.rs                                # NEW: resolve_ssh_identity integration tests
│   │       └── fixtures/
│   │           └── overmind-worker.rendered                # NEW: golden fixture for render_unit_template_matches_vendored_file
│   └── worker/                                             # unchanged
├── docs/
│   ├── examples/
│   │   └── config.minimal.yaml                             # unchanged (note in spec re: rabbitmq_url for remote workers)
│   └── superpowers/
│       ├── plans/                                          # …existing slice 1+2+3 plans + Slice 4 plan written next…
│       └── specs/
│           ├── 2026-05-09-master-self-install-design.md
│           ├── 2026-05-13-phase-1-slice-2-tracer-bullet.md
│           ├── 2026-05-13-phase-1-slice-3-yaml-config.md
│           └── 2026-05-13-phase-1-slice-4-ssh-worker-bootstrap.md  # this document
├── scripts/
│   ├── install.sh                                          # unchanged
│   ├── lib/cidr.sh                                         # unchanged
│   ├── worker-bootstrap.sh                                 # NEW: remote payload
│   └── test/
│       ├── smoke.sh                                        # unchanged
│       ├── e2e_tracer.sh                                   # unchanged
│       └── bootstrap_e2e.sh                                # NEW: opt-in OVERMIND_BOOTSTRAP_E2E=1 docker-compose e2e
└── systemd/
    ├── overmind.service                                    # unchanged
    └── overmind-worker.service                             # NEW: unit template with placeholders
```

**File responsibilities (new and changed):**

| File | Responsibility |
|---|---|
| `crates/master/src/lib.rs` | Add `pub mod bootstrap;` next to the existing `config`, `protocol`, `amqp`, `submit`. |
| `crates/master/src/bootstrap.rs` | Public surface: `pub async fn run_bootstrap(cfg: &MasterConfig, worker_id: &str, config_path: &Path, ssh_identity: Option<&Path>) -> ExitCode`. Internal helpers: `resolve_ssh_identity`, `render_unit_template` (the unit's only renderer; `include_str!`s `systemd/overmind-worker.service`), `spawn_ssh`, `spawn_scp`, error enum `BootstrapError`. The function performs config lookup (unknown / disabled / non-ubuntu → exit 1, no SSH), resolves the SSH identity, renders the unit text in memory, scp's the binary and the rendered unit to the worker, runs `ssh ... bash -s` with the vendored script piped on stdin, streams remote stderr, and maps exit codes per D16. |
| `crates/master/src/main.rs` | Add `Commands::BootstrapWorker { worker_id, ssh_identity }`. Dispatch builds a tokio current-thread runtime (same pattern as `submit-test-job`) and awaits `bootstrap::run_bootstrap`. |
| `crates/master/tests/cli.rs` | Adds: `bootstrap_worker_unknown_id_exits_1_fast`, `bootstrap_worker_disabled_exits_1_fast`, `bootstrap_worker_non_ubuntu_exits_1_fast` (configures a worker with `os: macos`), `bootstrap_worker_missing_config_exits_2`, `bootstrap_worker_help_mentions_ssh_identity`. None of these tests reach SSH (they fail before that), so no SSH binary or remote host is required. |
| `crates/master/src/bootstrap.rs` (`#[cfg(test)] mod tests`) | In-source unit tests for the pure helpers: `render_unit_template_substitutes_placeholders`, `render_unit_template_rejects_unsubstituted_marker`, `render_unit_template_matches_vendored_file` (round-trip against the `include_str!` template). |
| `crates/master/tests/bootstrap.rs` (NEW) | Integration tests against the filesystem helpers and the drift guard: `resolve_ssh_identity_uses_flag_when_set`, `resolve_ssh_identity_errors_when_flag_path_missing`, `resolve_ssh_identity_errors_when_flag_path_unreadable`, `script_does_not_embed_systemd_unit` (mandatory drift guard — §13.4). These exercise the pure logic without invoking `ssh`. |
| `scripts/worker-bootstrap.sh` | The remote payload. Step-based bash, same `step` / `is_done` / `log_*` idiom as `install.sh`. Accepts five positional args: `<worker-id> <expected-bin-sha> <remote-tmp-bin-path> <expected-unit-sha> <remote-tmp-unit-path>` (full surface in §8). **Installs but does not render** the systemd unit — the master rendered it from `systemd/overmind-worker.service` and scp'd the result. Exits non-zero on any step failure with `[ERR] step_NN <name>: <msg>` to stderr. |
| `systemd/overmind-worker.service` | **The only place the systemd unit body lives.** Vendored template with `__OVERMIND_WORKER_ID__` and `__OVERMIND_MASTER_AMQP__` placeholders. Compiled into the master binary via `include_str!` and rendered by `bootstrap.rs::render_unit_template`. The rendered text is scp'd to the worker; the bash script never re-renders it. A drift-guard test (§13.4) keeps it that way. |
| `scripts/test/bootstrap_e2e.sh` | Opt-in (`OVERMIND_BOOTSTRAP_E2E=1`) end-to-end test. Uses `docker compose` to bring up one disposable Ubuntu 22.04 container running `sshd` with the `overmind` user at UID/GID `1000:1000` and the master's public key authorized. Runs `bootstrap-worker` against it; asserts every AC. See §13.3. |

## 5. CLI surface (post-Slice-4)

```
overmind [--config <path>] <subcommand>

Subcommands:
  status                                  Load and validate the config; print canonical YAML to stdout
  submit-test-job <worker-id>             Publish a tracer job to the named worker and await reply
  bootstrap-worker <worker-id>            Bootstrap the named Ubuntu worker over SSH (idempotent)
  master                                  Slice 1 idle stub

Global options:
  --config <path>                         Path to the master config file
                                            [default: /etc/overmind/config.yaml]
  -V, --version
  -h, --help

bootstrap-worker options:
  --ssh-identity <PATH>                   SSH private key for the master->worker connection
                                            [default: ~overmind/.ssh/id_ed25519]
```

**Exit codes:** unchanged from Slice 3 (`0` success, `1` runtime, `2` config/usage). The new code paths slot in as documented in D16.

## 6. Public API (`crates/master/src/bootstrap.rs`)

```rust
use crate::config::{MasterConfig, WorkerEntry, WorkerOs};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Entry point invoked from `main.rs`. Returns the ExitCode `main()` should
/// propagate. `config_path` is included in error messages so stderr names the
/// file at fault, the same convention `submit::submit_test_job` uses.
pub async fn run_bootstrap(
    cfg: &MasterConfig,
    worker_id: &str,
    config_path: &Path,
    ssh_identity: Option<&Path>,
) -> ExitCode;

/// Resolve the SSH identity path. Precedence: explicit flag > `overmind`
/// user's `~/.ssh/id_ed25519` (via `getent passwd`). Errors when the path
/// doesn't exist or isn't readable by the calling process.
pub fn resolve_ssh_identity(flag: Option<&Path>) -> Result<PathBuf, BootstrapError>;

/// Substitute `__OVERMIND_WORKER_ID__` and `__OVERMIND_MASTER_AMQP__` in
/// the embedded unit template. `master_amqp` is **systemd-escaped** before
/// substitution (`%` → `%%`) so that valid percent-encoded URL components
/// (e.g. RabbitMQ's `amqp://u:p@h:5672/%2f` vhost form) are not mistaken
/// for systemd unit specifiers in `ExecStart=`. Returns Err if any
/// `__OVERMIND_*__` token remains in the output (defense-in-depth against
/// future template edits that introduce new placeholders without updating
/// this function).
pub fn render_unit_template(worker_id: &str, master_amqp: &str)
    -> Result<String, BootstrapError>;

#[derive(Debug)]
pub enum BootstrapError {
    UnknownWorker { id: String, config_path: PathBuf },
    DisabledWorker { id: String, config_path: PathBuf },
    NonUbuntuConfig { id: String, os: WorkerOs, config_path: PathBuf },
    SshIdentityMissing { path: PathBuf },
    SshIdentityUnreadable { path: PathBuf, source: std::io::Error },
    SshSpawn { source: std::io::Error },
    ScpFailure { exit_code: Option<i32>, stderr: String },
    RemoteStepFailure { worker_id: String, last_step: Option<String>, exit_code: Option<i32> },
    UnitTemplate(String),
}
```

`BootstrapError` does **not** wrap `ConfigError`; the master CLI loads + validates the config in `main.rs` (just like `submit-test-job`) before calling `run_bootstrap`, so config errors return exit `2` from the dispatcher and `BootstrapError` only carries the runtime / SSH / remote concerns that yield exit `1`.

## 7. Flow — `overmind bootstrap-worker <worker-id>`

1. Parse CLI with clap; resolve `--config` and `--ssh-identity`.
2. `config::load_from_path(&path)` → on any error, print to stderr, exit `2` (identical to `submit-test-job`).
3. `cfg.find_worker(worker_id)`:
   - `None` → `BootstrapError::UnknownWorker` → stderr `unknown worker-id '<id>' in <path>` → exit `1`. **No SSH attempt.**
   - `Some(w)` if `!w.enabled` → `BootstrapError::DisabledWorker` → stderr `worker '<id>' is disabled in <path>` → exit `1`. **No SSH attempt.**
   - `Some(w)` if `w.os != WorkerOs::Ubuntu` → `BootstrapError::NonUbuntuConfig` → stderr `worker '<id>' os=<os>; Slice 4 supports Ubuntu only` → exit `1`. **No SSH attempt.**
4. `resolve_ssh_identity(ssh_identity.as_deref())` → return `BootstrapError::SshIdentity*` → exit `1` if the key isn't there.
5. Render the unit text in Rust: `unit_text = render_unit_template(worker_id, &cfg.master.rabbitmq_url)?`. The template source is `include_str!("../../../systemd/overmind-worker.service")` — the vendored file is the only place the unit body exists. Compute `unit_sha = sha256(unit_text)`. Write `unit_text` to a local `tempfile::NamedTempFile` so scp has a real file to transfer.
6. Compute the master-side binary sha: `bin_sha = sha256(/usr/local/bin/overmind-worker)`. The path is hardcoded in Slice 4 (same as `install.sh` step 09's `INSTALL_WORKER_BIN`); a future slice can make it configurable. If the file is absent or unreadable, fail before any SSH attempt with `master overmind-worker binary at /usr/local/bin/overmind-worker is missing` → exit `1`.
7. Two scp transfers, sequentially (each its own `scp` invocation; identical SSH options to D3):
   - `scp -i <key> ... /usr/local/bin/overmind-worker <ssh_user>@<host>:/tmp/overmind-worker.<unique>`
   - `scp -i <key> ... <local-tempfile> <ssh_user>@<host>:/tmp/overmind-worker.service.<unique>`
   The unique suffix is `<pid>-<unix-nanos>` so concurrent invocations against different workers don't collide on the local filesystem. Stream stderr verbatim; either non-zero exit → `BootstrapError::ScpFailure` → exit `1`.
8. `ssh -i <key> -o BatchMode=yes -o StrictHostKeyChecking=accept-new -o ConnectTimeout=10 -o ServerAliveInterval=30 <ssh_user>@<host> bash -s -- '<worker-id>' '<bin-sha>' '<remote-tmp-bin-path>' '<unit-sha>' '<remote-tmp-unit-path>'` with the contents of `scripts/worker-bootstrap.sh` piped on stdin. **Note:** `master-amqp` is no longer a positional arg — it's baked into the pre-rendered unit text the script installs. Stream stderr verbatim; on success → exit `0`.
9. On SSH non-zero exit: tail-grep the captured stderr for the last `[STEP]` line, emit `bootstrap failed for worker '<id>' at step '<step-name>': remote exit <code>` on the master's own stderr, return exit `1`.

The flow is synchronous from the operator's standpoint but runs inside a tokio current-thread runtime so the SSH child's stderr can be streamed concurrently with stdout draining. No AMQP traffic on this path; the master never opens a broker connection during `bootstrap-worker`.

## 8. Remote bootstrap script — step inventory (`scripts/worker-bootstrap.sh`)

The script accepts five positional args:

```text
$1 = worker_id            # e.g. "worker-01"
$2 = expected_bin_sha     # sha256 hex of the candidate binary
$3 = remote_tmp_bin_path  # e.g. "/tmp/overmind-worker.12345-1715638217123456789"
$4 = expected_unit_sha    # sha256 hex of the candidate rendered unit text
$5 = remote_tmp_unit_path # e.g. "/tmp/overmind-worker.service.12345-1715638217123456789"
```

The script **does not** render the systemd unit; the master rendered it from `systemd/overmind-worker.service` (single source of truth — D6) and scp'd the result to `$5`. The script's job is to install both pre-rendered artifacts idempotently.

Style mirrors `install.sh`: `set -Eeuo pipefail`, `shopt -s inherit_errexit`, an ERR trap that names the failing step, a `step` dispatcher that calls `is_done_NN` then either skips or runs `step_NN_<name>`. The two change-detection flags are `BIN_CHANGED=0` and `UNIT_CHANGED=0`, hoisted to globals before any step runs.

| # | Name | What it does | Idempotency contract |
|---|---|---|---|
| 00 | `preflight` | Resolve the privilege model (sets `$SUDO` for later steps — see §10): if `id -u` == `0` → `SUDO=""`; else require `sudo -n true` to succeed → `SUDO="sudo -n"`; if neither (non-root AND `sudo -n` fails) → abort `step 00 preflight: need root or passwordless sudo for user '<whoami>'` **before any mutation**. Detect Ubuntu via `/etc/os-release`, require `ID=ubuntu` and `VERSION_ID` major ≥ 22. Validate that all five positional args are non-empty. | Always runs. Read-only. The canonical `ssh_user: overmind` path arrives non-root and exits this step with `SUDO="sudo -n"`. |
| 01 | `uid-check` | Verify `id -u overmind` == `1000` AND `id -g overmind` == `1000` AND `getent group overmind` is at GID `1000`. If `overmind` user doesn't exist at all → clear error with the issue's exact "prerequisite" wording. | Always runs. Read-only. |
| 02 | `apt-install` | For each of `docker.io nfs-common tini git curl jq`, `dpkg -s <pkg>` → if all present, skip. Else `apt-get update -qq` then `DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends <missing-pkgs>`. | Skipped if every package is installed. Never replaces an installed package. |
| 03 | `docker-group` | If `id -nG overmind \| tr ' ' '\n' \| grep -qx docker` → skip. Else `usermod -aG docker overmind`. | Same idempotency rule as `install.sh` step 06.5. |
| 04 | `var-overmind-layout` | For each of `build-cache lanes state worktrees-meta`: `install -d -m 0750 -o 1000 -g 1000 /var/overmind/<dir>`. | `install -d` is safe-create; existing files inside each directory are untouched. The step never runs `rm -rf` or any deletion. |
| 05 | `install-worker-binary` | Sha256 the master-supplied candidate at `$3`, compare to the supplied `$2` (defense-in-depth against scp partial uploads). Sha256 `/usr/local/bin/overmind-worker` if present, else use `""`. If different → `install -m 0755 -o root -g root "$3" /usr/local/bin/overmind-worker` and set `BIN_CHANGED=1`. Remove the tmp file. | Skipped if shas match; the binary on the worker is never replaced unless content actually differs. |
| 06 | `install-systemd-unit` | Sha256 the master-supplied candidate at `$5`, compare to the supplied `$4` (defense-in-depth against scp partial uploads — `[ERR] step 06: rendered unit sha mismatch (expected=<X> got=<Y>)`). Sha256 `/etc/systemd/system/overmind-worker.service` if present, else use `""`. If different → `install -m 0644 -o root -g root "$5" /etc/systemd/system/overmind-worker.service` and set `UNIT_CHANGED=1`. Remove the tmp file. **No rendering, no heredoc, no substitution** — that all happened on the master in Rust (D6). | Skipped if shas match. Re-running with the same rendered text is a no-op. |
| 07 | `daemon-reload` | If `UNIT_CHANGED == 1` → `systemctl daemon-reload`. | Conditional, idempotent. |
| 08 | `enable` | If `systemctl is-enabled --quiet overmind-worker.service` returns non-zero → `systemctl enable overmind-worker.service`. | Conditional. |
| 09 | `start-or-restart` | If `BIN_CHANGED == 1` OR `UNIT_CHANGED == 1` → `systemctl restart overmind-worker.service`. Else if `! systemctl is-active --quiet overmind-worker.service` → `systemctl start overmind-worker.service`. Else → log `service already active and unchanged; not restarting`. | This is the AC's "Re-running bootstrap when the binary and unit are unchanged does not restart the running service" guarantee. |
| 10 | `verify-active` | `systemctl is-active --quiet overmind-worker.service` → if false, fail with the step name and the last 20 lines of `journalctl -u overmind-worker.service`. | Always runs. Read-only. |
| 11 | `summary` | Print one-line summary: `bootstrap OK worker=<id> bin_changed=<0\|1> unit_changed=<0\|1>` to stdout. | Always runs. |

Each step's `is_done_NN` and `step_NN_<name>` functions are tiny; the script's overall structure is the `install.sh` pattern. The script is **shellcheck-clean** (CI enforces; see §13).

## 9. Systemd unit template (`systemd/overmind-worker.service`)

The exact vendored text:

```ini
[Unit]
Description=Overmind worker daemon
Documentation=https://github.com/Ciscodefran/overmind
After=network-online.target docker.service
Wants=network-online.target
Requires=docker.service

[Service]
Type=simple
User=overmind
Group=overmind
ExecStart=/usr/local/bin/overmind-worker --id __OVERMIND_WORKER_ID__ --master-amqp __OVERMIND_MASTER_AMQP__
Restart=on-failure
RestartSec=5s
TimeoutStopSec=30s
KillMode=mixed
KillSignal=SIGTERM

NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=read-only
ReadWritePaths=/var/overmind
PrivateTmp=true

StandardOutput=journal
StandardError=journal
SyslogIdentifier=overmind-worker

[Install]
WantedBy=multi-user.target
```

Notes:

- `User=overmind`, `Group=overmind` resolve to UID/GID `1000:1000` per the §3 D7 contract. The unit references them symbolically; the numeric lock-in lives in the prerequisite check, not in the unit text.
- `ReadWritePaths=/var/overmind` is the entire worker-local state surface. `ProtectSystem=strict` keeps the rest of `/` read-only; `ProtectHome=read-only` lets the binary read `~overmind` (for future config files) without write capability.
- `Requires=docker.service`: the worker can't usefully run without a docker daemon. Slice 5's NFS dependency is **not** added in Slice 4 because the Slice 2 worker doesn't mount NFS yet; the next slice that introduces NFS volume access will append `Requires=` / `After=` for the NFS client unit at that time.
- Two placeholders only. `bootstrap.rs::render_unit_template` rejects any `__OVERMIND_*__` token still present in the output — so future placeholder additions surface as test failures rather than silent-empty CLI args.
- **systemd specifier escape.** `master_amqp` is run through a `%` → `%%` substitution in Rust **before** it replaces `__OVERMIND_MASTER_AMQP__`. systemd treats `%X` sequences in `ExecStart=` as unit specifiers (`%n`, `%i`, `%H`, …); a literal percent must be written as `%%` per `systemd.unit(5)` "Specifiers". A common, valid RabbitMQ URL like `amqp://user:pass@host:5672/%2f` (the URL-encoded form of the default `/` vhost) would otherwise be silently corrupted at unit load. systemd un-escapes `%%` back to `%` when constructing the actual argv, so the worker process receives the correct unencoded `--master-amqp amqp://user:pass@host:5672/%2f`. `worker_id` is **not** percent-escaped because Slice 3 validation guarantees it's non-empty and the field is a simple ASCII identifier; if a future schema change allows `%` in worker ids, this rule extends. The substitution is a Rust-only operation (D6) — there is no mirror in bash because the bash script never renders the unit.
- **Single source of truth.** `systemd/overmind-worker.service` is the only file containing the unit body. The master `include_str!`s it, renders, scp's the result. The script installs whatever the master sent — sha-verified at install time (§8 step 06). A non-opt-in CI test (§13.4) greps `scripts/worker-bootstrap.sh` to assert it contains none of the unit's distinguishing markers (`ExecStart=`, `__OVERMIND_WORKER_ID__`, `WantedBy=multi-user.target`), preventing a regression where a future edit re-embeds the unit.

## 10. SSH / scp invocation details

**Master-side caller identity.** Bootstrap is intended to be run as the host's `overmind` user (whose `~/.ssh/id_ed25519` is the master's identity from `install.sh` step 04). Operators typically invoke `sudo -u overmind /usr/local/bin/overmind bootstrap-worker <id>` from a fresh shell. Root and non-`overmind` users can also invoke the binary as long as they can read the SSH identity (root always can; other users via sudo). The flag `--ssh-identity` exists for the rare case where someone wants to test with a non-default key.

**Remote-side identity.** The script runs as whatever user the SSH session lands as. Per config, that's `worker.ssh_user` (typically `overmind`, but operator-configurable). Several steps need root (apt, install -d to `/var/overmind`, install -m to `/usr/local/bin`, `systemctl`). Two valid configurations:

1. **`ssh_user: overmind` with sudoers NOPASSWD** (PRD §5.1 prerequisite). The script detects "I'm not root" and re-execs each privileged step under `sudo -n` (`-n` to fail loudly if NOPASSWD isn't configured). This is the canonical Phase 1 path.
2. **`ssh_user: root`** for environments that prefer it. The script runs unchanged; the no-sudo branch.

The script's first behavior in step 00 is: `if [[ "$(id -u)" -ne 0 ]]; then SUDO="sudo -n"; else SUDO=""; fi`. Every subsequent privileged command is `$SUDO <cmd>`. Read-only commands (`id -u overmind`, `dpkg -s`, `getent`, `systemctl is-active`) do not need `sudo`.

**Process model.** The master uses `tokio::process::Command` with `stdin(Stdio::piped())` to feed the script and `stderr(Stdio::piped())` to capture and re-emit remote stderr. The script's stdout is captured but not re-emitted to the master's stdout (master stdout is reserved for `[OK] worker '<id>' bootstrapped` or similar success lines). On the master, an async task forwards stderr line-by-line to its own `tracing::warn!` / `tracing::error!` (lines starting with `[ERR]` route to error level; everything else to warn).

**Connection retries.** None in Slice 4. SSH/scp transport errors propagate as exit `1` immediately. Bootstrapping is operator-invoked in Slice 4; auto-retry policy belongs to a later slice's master daemon.

## 11. Idempotency contracts (formal)

The following invariants are guaranteed by §8's step structure:

| Invariant | Guard |
|---|---|
| Re-running on a fully-bootstrapped host produces zero `[STEP] ... running` lines (every step reports "already done") and zero side effects on the worker daemon. | `is_done_NN` predicates for steps 02 through 09; step 09's "already active and unchanged" branch. |
| `/var/overmind/{build-cache,lanes,state,worktrees-meta}` contents are never deleted. | The script contains no `rm -rf` or any deletion targeting these paths. Only the two `/tmp/overmind-worker.<unique>` and `/tmp/overmind-worker.service.<unique>` upload tmps are removed (steps 05 and 06). |
| The systemd unit body cannot drift from the vendored template. | `systemd/overmind-worker.service` is the only source; master renders + scps; mandatory `script_does_not_embed_systemd_unit` test (§13.4) prevents script-side re-rendering. |
| The worker service is restarted **only** when the binary or unit content changed. | Step 09's branch logic — `restart` requires `BIN_CHANGED == 1 \|\| UNIT_CHANGED == 1`; otherwise `start` (cold) or no-op (warm). |
| Concurrent bootstraps against the **same** worker may collide and the second SSH invocation is allowed to fail. | Out of scope for Slice 4; operators are expected to serialize their own invocations. |
| Concurrent bootstraps against **different** workers never share remote tmp paths. | `<unique>` suffix in the remote tmp path; remote state is per-host. |

## 12. Error model & exit codes

| Condition | Master output (stderr) | Exit |
|---|---|---|
| `--config` parse / validate / IO fails | `error: failed to read \|parse\|invalid config <path>: <msg>` (Slice 3 message) | 2 |
| Unknown worker id | `unknown worker-id '<id>' in <path>` | 1 |
| Disabled worker | `worker '<id>' is disabled in <path>` | 1 |
| Worker `os` is not `ubuntu` | `worker '<id>' os=<os>; Slice 4 supports Ubuntu only` | 1 |
| SSH identity missing or unreadable | `ssh identity '<path>' missing\|unreadable: <io-error>` | 1 |
| Master-side overmind-worker binary missing | `master overmind-worker binary at /usr/local/bin/overmind-worker is missing` | 1 |
| `scp` transport failure | `scp to <host> failed (exit <n>): <stderr-tail>` | 1 |
| `ssh` connect / transport failure | `ssh to <ssh_user>@<host> failed (exit <n>): <stderr-tail>` | 1 |
| Remote step failure | `[ERR] step_NN <name>: <message>` (streamed from worker) + `bootstrap failed for worker '<id>' at step '<step-name>': remote exit <code>` | 1 |
| Success | `bootstrap OK worker=<id> bin_changed=<0\|1> unit_changed=<0\|1>` to stdout | 0 |

Worker UID/GID mismatch, OS check failure, missing `overmind` user, missing apt package install permissions — all surface as remote step failures (step 00 or 01).

## 13. Tests

### 13.1 Unit tests (`crates/master/src/bootstrap.rs`, `#[cfg(test)] mod tests`)

- `render_unit_template_substitutes_placeholders` — substitute `worker-01` and `amqp://m:5672`; assert both placeholders gone and both literal values present.
- `render_unit_template_rejects_unsubstituted_marker` — call with a synthetic template that contains an unhandled `__OVERMIND_FOO__` token; assert `BootstrapError::UnitTemplate`.
- `render_unit_template_escapes_percent_in_amqp` — call with `master_amqp = "amqp://u:p@h:5672/%2f"`; assert the rendered `ExecStart=` line ends with `--master-amqp amqp://u:p@h:5672/%%2f` (double-percent). Pinpoint the rendered substring with `.contains(...)` against the literal expected fragment so the test fails clearly on a regression. Defensive: also assert no single `%` followed by an alpha-or-non-`%` character appears in the line.
- `render_unit_template_passes_through_amqp_without_percent_unchanged` — `master_amqp = "amqp://localhost:5672"` (no `%`); assert the literal URL appears unchanged in `ExecStart=`. Pairs with the previous test to prove the substitution is idempotent on `%`-free inputs.
- `render_unit_template_matches_vendored_file` — `include_str!("../../../systemd/overmind-worker.service")` rendered with fixed inputs equals a golden fixture (committed under `crates/master/tests/fixtures/overmind-worker.rendered`). Catches accidental edits to either file. The fixture's `ExecStart=` line uses a `%`-free AMQP URL so this test stays decoupled from the percent-escape rule (covered by the two tests above).

### 13.2 Integration tests (`crates/master/tests/bootstrap.rs`)

- `resolve_ssh_identity_uses_flag_when_set` — pass a `tempfile::NamedTempFile`'s path; assert the function returns it.
- `resolve_ssh_identity_errors_when_flag_path_missing` — pass `/no/such/file`; assert `SshIdentityMissing`.
- `resolve_ssh_identity_errors_when_flag_path_unreadable` — chmod `000`; assert `SshIdentityUnreadable`.

`resolve_ssh_identity` paths that hit `getent passwd overmind` are exercised only when `overmind` exists on the test host (CI-dependent); the test is gated behind `cfg!(target_os = "linux")` and a `getent passwd overmind` precheck so it's a real assertion on the install.sh-prepared host and a skip on Mac CI runners.

### 13.3 CLI integration tests (`crates/master/tests/cli.rs`)

Every test below writes a tmp config to `${tmp}/config.yaml` and invokes the binary with `--config ${tmp}/config.yaml`. No SSH is reached; each test asserts the master-side fast-fail path.

- `bootstrap_worker_unknown_id_exits_1_fast` — config without `ghost`; run `overmind --config ... bootstrap-worker ghost`; assert exit 1, wall clock < 1.0 s, stderr contains `unknown worker-id 'ghost'`.
- `bootstrap_worker_disabled_exits_1_fast` — config with `ghost` `enabled: false`; assert exit 1 + stderr contains `worker 'ghost' is disabled`.
- `bootstrap_worker_non_ubuntu_exits_1_fast` — config with `os: macos`; assert exit 1 + stderr contains `Slice 4 supports Ubuntu only`.
- `bootstrap_worker_missing_config_exits_2` — `--config /tmp/does-not-exist.yaml`; assert exit 2 + stderr names the path.
- `bootstrap_worker_help_mentions_ssh_identity` — `overmind bootstrap-worker --help` contains `--ssh-identity`.

### 13.4 Bash script tests (mandatory, non-opt-in)

- `shellcheck scripts/worker-bootstrap.sh` is added to the repo's existing shellcheck pass (or a new CI step if none exists). The script must pass cleanly with the same exclusions `install.sh` uses (`SC2016`, `SC2317`, `SC1091`).
- **Unit-template drift guard.** A new Rust integration test `script_does_not_embed_systemd_unit` (in `crates/master/tests/bootstrap.rs`) reads `scripts/worker-bootstrap.sh` via `include_str!("../../../scripts/worker-bootstrap.sh")` and asserts the string contains **none** of the unit's distinguishing markers: `ExecStart=/usr/local/bin/overmind-worker`, `__OVERMIND_WORKER_ID__`, `__OVERMIND_MASTER_AMQP__`, `WantedBy=multi-user.target`. This makes a future regression (someone re-introducing a bash heredoc to "render" the unit) fail CI immediately, not just under opt-in E2E. The test runs on every `cargo test` invocation.
- **Forbidden-rendering guard.** Same test additionally asserts that `scripts/worker-bootstrap.sh` does not contain the string `cat >.*overmind-worker.service` (a heredoc redirection pattern) — a quick lexical check against the obvious way someone might re-implement local rendering.

### 13.5 End-to-end (`scripts/test/bootstrap_e2e.sh`)

Opt-in via `OVERMIND_BOOTSTRAP_E2E=1`. Skips silently otherwise. Steps:

1. **Compose up** a single Ubuntu 22.04 container running `sshd`, with the `overmind` user at UID/GID `1000:1000`, sudoers NOPASSWD, the master's `~overmind/.ssh/id_ed25519.pub` in `/home/overmind/.ssh/authorized_keys`, and the host's docker socket bind-mounted (the worker daemon inside the container needs Docker; for E2E we share the host docker rather than nest-running dind). The compose file lives at `scripts/test/bootstrap_e2e.compose.yaml`.
2. **Write a tmp config** naming the disposable worker (`host` = container IP on the compose network; `ssh_user: overmind`; `os: ubuntu`; `max_lanes: 1`; `enabled: true`). `rabbitmq_url` = `amqp://<host-network-ip>:5672` resolvable from inside the container.
3. **Case 1 — fresh bootstrap:** `sudo -u overmind /usr/local/bin/overmind --config <tmp> bootstrap-worker <id>`; assert exit 0; assert in-container `systemctl is-active overmind-worker.service` returns `active`; assert `/var/overmind/{build-cache,lanes,state,worktrees-meta}` exist with mode `0750` and owner `1000:1000`; assert `/usr/local/bin/overmind-worker` sha matches master's; assert master stdout contains `bootstrap OK worker=<id>`.
4. **Case 2 — re-run no-op:** invoke the same command again; assert exit 0; assert master stdout contains `bin_changed=0 unit_changed=0`; assert the worker service's `MainPID` (via `systemctl show -p MainPID`) is unchanged from Case 1 (proves no restart).
5. **Case 3 — binary changed:** `touch` a fake delta into the master's `/usr/local/bin/overmind-worker` (test harness moves the real one aside, copies a bytewise-different binary in). Re-invoke; assert exit 0; assert `bin_changed=1`; assert `MainPID` differs (restart happened). Restore the real binary.
6. **Case 4 — unit changed:** delete the container's `/etc/systemd/system/overmind-worker.service`. Re-invoke; assert exit 0; assert `unit_changed=1`; assert service active and `MainPID` differs.
7. **Case 5 — UID mismatch:** stop and restart compose with the container's `overmind` user at UID `1010` (not `1000`). Re-invoke; assert exit `1`; assert master stderr contains `step 01` and `UID/GID 1000:1000`. No package or filesystem mutation should have happened — assertion: `/var/overmind/` doesn't exist (or its mtime hasn't changed, depending on the prior state).
8. **Case 6 — non-Ubuntu:** point a (separate) Alpine compose container at the bootstrap; assert exit `1`; assert stderr contains `Ubuntu only`. The Alpine container is not started by default — Case 6 is opt-in via a second env var to keep the standard CI fast.
9. **Case 7 — submit-test-job after bootstrap:** with the bootstrapped worker still running (Case 1's container, post-Case 4), publish a tracer job: `sudo -u overmind /usr/local/bin/overmind --config <tmp> submit-test-job <id>`; assert exit 0 within 30 s; assert master stderr contains `done exit=0`. This is AC #10 (post-bootstrap tracer flow).

The E2E script cleans up: `docker compose down -v`, `rabbitmqctl delete_queue test.jobs.<id>`, `rm -rf <tmp>`.

### 13.6 Manual gate (per AC #1)

A fresh Ubuntu 22.04 VM smoke remains the manual acceptance gate for host-level systemd / docker behavior. The spec doesn't try to automate it; the operator runs `install.sh` on the master, prepares the VM per PRD §5.1 prerequisites, writes a config naming the VM, and runs `bootstrap-worker`. Acceptance is "exit 0, service active, submit-test-job succeeds".

## 14. Wire-protocol & broker behavior

**Unchanged from Slice 3.** No new AMQP queues, no new message fields, no new exchanges. Slice 4 is entirely a deployment / bootstrap layer; it does not touch the worker daemon's runtime behavior or the master ↔ worker wire protocol.

## 15. Acceptance criteria mapping

| AC | Implementation site | Test |
|---|---|---|
| `overmind bootstrap-worker worker-01` SSHes to that worker and completes on fresh Ubuntu 22.04+ with `overmind` UID/GID 1000:1000 | `bootstrap.rs::run_bootstrap` + `scripts/worker-bootstrap.sh` | `bootstrap_e2e.sh` Case 1; manual VM gate |
| Unknown worker ids and disabled workers fail before any SSH attempt with non-zero exit | `run_bootstrap` config-lookup branch | `cli.rs::bootstrap_worker_unknown_id_exits_1_fast`, `bootstrap_worker_disabled_exits_1_fast` |
| Non-Ubuntu hosts fail with a clear OS error and exit code 1 | Master pre-check + remote step 00 OS detect | `cli.rs::bootstrap_worker_non_ubuntu_exits_1_fast`; `bootstrap_e2e.sh` Case 6 |
| Ubuntu hosts without `overmind` UID/GID 1000:1000 fail before package/service mutation | Remote step 01 uid-check before any apt or fs work | `bootstrap_e2e.sh` Case 5 |
| Bootstrap creates `/var/overmind/{build-cache,lanes,state,worktrees-meta}` owned 1000:1000 | Remote step 04 | `bootstrap_e2e.sh` Case 1 assertions on the four paths |
| Re-running bootstrap does not remove existing contents | §11 idempotency contract; script has no `rm -rf` against these paths | `bootstrap_e2e.sh` Case 2 (re-run); `worker-bootstrap.sh` itself is reviewed for any deletion |
| Re-running on an already-correct worker exits 0 with a "no changes" summary | Step 09's no-op branch + step 11's summary | `bootstrap_e2e.sh` Case 2 |
| Re-running with unchanged binary/unit does not restart the service | Step 09's branch logic | `bootstrap_e2e.sh` Case 2's `MainPID` invariant |
| Changed binary or unit → update only the changed artifact, restart as needed | Step 05/06 sha compare + step 09 branch | `bootstrap_e2e.sh` Cases 3, 4 |
| After bootstrap, `systemctl is-active overmind-worker.service` reports `active` | Step 09 (start/restart) + step 10 (verify) | `bootstrap_e2e.sh` Case 1 |
| Existing Phase 1 tracer flow runs against the bootstrapped worker | Slice 3 `submit-test-job` against the same config | `bootstrap_e2e.sh` Case 7 |
| SSH interruption / remote step failure reports the failing step | Master tail-grep on `[STEP]` lines; remote `[ERR]` line on failure | Manual VM gate + a unit test on the tail-grep helper (in `bootstrap.rs`) |
| Automated coverage of config lookup/error paths and script idempotency | §13.3 CLI tests; §13.5 E2E re-run case | Same |

## 16. Operator-facing changes (changelog notes for the release)

- New CLI: `overmind bootstrap-worker <worker-id>` with optional `--ssh-identity <path>`.
- New file installed on each worker: `/etc/systemd/system/overmind-worker.service`. Owned by `root:root` mode `0644`. Written by the bootstrap; do not hand-edit (a re-bootstrap will rewrite it).
- New worker-local layout: `/var/overmind/{build-cache,lanes,state,worktrees-meta}`. Mode `0750`, owner `1000:1000`. Contents are persistent across re-bootstrap.
- Worker host prerequisite (PRD §5.1 reaffirmed): the `overmind` user MUST exist at UID/GID `1000:1000` with passwordless sudo (or the worker must be reached as `ssh_user: root`, but `overmind` is the canonical path).
- `master.rabbitmq_url` in the config now matters not just to the master-side `submit-test-job` but to the **worker** too — the bootstrap plumbs that URL into the worker's systemd unit. Operators with remote workers MUST set `master.rabbitmq_url` to a URL the worker can reach (NOT `amqp://localhost:5672` unless every worker shares the master's network namespace). The Slice 3 example file's `localhost` value remains correct only for single-box smoke; remote-worker operators copy and edit the example accordingly.

## 17. Open questions

None — all D1–D18 decisions are resolved during brainstorming. The next step is the implementation plan via the `writing-plans` skill.
