# Phase 1 / Slice 3 — YAML config loader (master + workers) Design

**Status:** Approved (brainstorming complete)
**Issue:** [#3 — Phase 1 / Slice 3: YAML config loader — master + workers sections (PRD §15.1 subset)](https://github.com/Ciscodefran/overmind/issues/3)
**Parent:** PRD §16 Phase 1 (Cluster Foundation); schema source `Brainstorming.md` §15.1
**Blocked by:** [#2](https://github.com/Ciscodefran/overmind/issues/2) (closed — Slice 2 tracer bullet)
**Authors:** Cisco (jsktec@gmail.com), Claude (Opus 4.7)
**Date:** 2026-05-13

---

## 1. Goal

Replace Slice 2's hardcoded RabbitMQ URL and hardcoded `worker-01` id with a typed, validated YAML config (`/etc/overmind/config.yaml`). Phase 1 surfaces only the `master` and `workers` sections of the full PRD §15.1 schema; `accounts`, `projects`, `policies`, and `notifications` are deferred.

By the time this slice exits:

- `crates/master` ships a `config` module that parses `/etc/overmind/config.yaml` into a typed `MasterConfig` struct.
- A new `overmind status` subcommand loads, validates, and prints the config — the AC's dry-run command.
- `overmind submit-test-job <worker-id>` resolves the worker from config; unknown ids fail with a clear error **before any AMQP connection is attempted**.
- The master CLI moves from hand-rolled dispatch to clap v4 (derive). Global `--config <path>` flag, default `/etc/overmind/config.yaml`.
- The worker daemon renames its `--rabbitmq-url` flag to `--master-amqp` per the issue; it remains config-file-free in Phase 1.
- `docs/examples/config.minimal.yaml` provides a working example covering Phase 1 fields.
- Slice 2's smoke + e2e scripts continue to pass, now driven by a hermetic temporary config rather than hardcoded constants.

The Slice 1 master daemon (`overmind master`) remains an idle stub; it accepts `--config` for forward compatibility but does not yet consume it (Slice 6 wires daemon state).

## 2. Non-goals (scope discipline)

- **`accounts`, `projects`, `policies`, `notifications` top-level sections** (PRD §15.1). These are rejected by `deny_unknown_fields` in Phase 1; they land in later phases.
- **`lane_resources` sub-key on worker entries** (PRD §15.1 example). Phase 1 schema lists only the six worker fields named in the issue; `lane_resources` is rejected by `deny_unknown_fields`. Re-enabled in slice 7 with the lane lifecycle.
- **Hot-reload / SIGHUP** (PRD §15.3). All Slice 3 binaries read config once at startup.
- **`secrets.env` loader** (PRD §15.2). No secret material is consumed in Phase 1 beyond the worker daemon's `OVERMIND_RABBITMQ_URL` fallback (see §10).
- **Master daemon wiring.** `overmind master` accepts `--config` but does nothing with it yet.
- **Schema versioning / migration.** First introduce when a breaking PRD §15.1 change actually ships.
- **Syntactic URL / path validation.** `rabbitmq_url`, `database_url`, `nfs_export`, `host` are checked for non-empty only. Connectivity errors surface at use-site (slice 2's existing flow already does this for AMQP).
- **macOS host support for the master.** Phase 1 is Ubuntu-only on the master; the `os: macos` enum value is accepted for worker entries because workers may already be macOS (slice 7 territory).
- **Multi-file or directory-based config** (e.g., `conf.d/`). Single file at `/etc/overmind/config.yaml`, overridable with `--config`.

## 3. Architectural decisions

| # | Question | Decision |
|---|---|---|
| D1 | YAML library? | `serde_yml = "0.0.12"` (the actively maintained fork of the archived `serde_yaml`). Pinned to a single version in `[workspace.dependencies]` to keep the master and any future worker-side consumer aligned. |
| D2 | Where does the loader live? | New module `crates/master/src/config.rs`, exported via `crates/master/src/lib.rs` as `pub mod config;`. Matches Slice 2's `protocol` / `amqp` / `submit` sibling layout. |
| D3 | Master CLI parser? | Migrate from hand-rolled `args.first()` dispatch to **clap v4 with `derive`**. Slice 2's spec deferred this "until more flags accumulate"; that's now (global `--config` plus three subcommands). `clap` is already in `[workspace.dependencies]` for the worker crate. |
| D4 | `--config` flag placement? | Global flag positioned **before** the subcommand: `overmind --config <path> <sub>`. Available to every subcommand. Default value `/etc/overmind/config.yaml`. The Slice 1 `master` arm accepts but ignores it; `status` and `submit-test-job` consume it. |
| D5 | Dry-run subcommand name & behavior? | `overmind status`. Slice 3 behavior: load + validate the config, re-serialize as canonical YAML to stdout, exit 0. On any error: human-readable message to stderr prefixed with the config path, exit 2. Future slices will extend `status` with liveness checks (broker reachable, workers responsive); the name is chosen to absorb that growth without rename. |
| D6 | `status` output format? | Re-serialize the loaded `MasterConfig` as YAML through `serde_yml::to_string`. Deterministic, diffable, and proves the loader round-trips. No extra "loaded N workers" header — keep the output a single valid YAML document so it can be piped into another tool. |
| D7 | Unknown-field handling? | **Strict.** `#[serde(deny_unknown_fields)]` on every struct, including the top-level `MasterConfig`. `accounts`, `projects`, `policies`, `notifications`, and `lane_resources` from the full PRD example are rejected with a clear "unknown field" message. Operators add sections only as they're enabled per slice. Matches the issue's explicit "deny-list extras to catch typos" requirement. |
| D8 | `os` field type? | `WorkerOs::Ubuntu \| WorkerOs::Macos` enum with `#[serde(rename_all = "lowercase")]`. Unknown variants produce a serde error with the offending value in the message. |
| D9 | Validation beyond serde? | A post-deserialize `validate(&MasterConfig, &Path)` pass enforces: (a) every `master` string field (`bind_addr`, `rabbitmq_url`, `database_url`, `docker_registry`, `nfs_export`) is non-empty after trimming, (b) duplicate worker ids → error citing the duplicated id, (c) empty `id` / `host` / `ssh_user` → error citing the field and worker index, (d) `max_lanes == 0` → error citing the worker id. The `&Path` argument is threaded through so `ConfigError::Validate` carries the source file for stderr. Serde's required-field check only verifies that the key is present, not that the value is non-empty — without (a), `rabbitmq_url: ""` would deserialize fine and the failure would surface later as a less actionable AMQP error. URL / path syntactic validation deliberately omitted. |
| D10 | Worker CLI rename? | Rename `--rabbitmq-url` → `--master-amqp` per the issue. No alias retained — Phase 1 is pre-1.0 and Slice 2 just shipped, so there are no external consumers. The env-var fallback stays `OVERMIND_RABBITMQ_URL` (slice 2's `AMQP_URL_ENV`) **on the worker side only**, because the worker has no config file in Phase 1 (D11) and therefore needs an env-or-flag mechanism to learn the master broker URL. The master side drops the fallback entirely (D12). |
| D11 | Worker daemon reads master config? | **No.** The worker binary remains config-file-free in Slice 3: `--id` (required), `--master-amqp` (optional, env fallback). SSH bootstrap (Slice 4) will eventually push the master AMQP URL onto worker hosts, removing the manual step. |
| D12 | How does `submit-test-job` use the config? | 1. Load and validate config from `--config` or default. 2. Look up `worker_id` in `workers[]`. 3. If missing → exit 1 with "unknown worker-id 'X' in <config-path>"; **before** `AmqpClient::connect`. 4. If `enabled: false` → exit 1 with "worker 'X' is disabled in <config-path>"; also before AMQP. 5. Use `master.rabbitmq_url` from the config as the broker URL — **the config is authoritative; there is no master-side env-var override**. The Slice 2 `OVERMIND_RABBITMQ_URL` fallback is removed from the master path. Allowing a stale shell or systemd env var to silently re-route a validated worker config to a different broker is exactly the failure mode this loader exists to prevent (cross-environment leakage, hard-to-debug timeouts, duplicate execution if the same worker id exists elsewhere) and the override is not represented in `status` output. Tests that need a different broker URL write the value they want into the temp config file rather than overriding via env. |
| D13 | Error type? | `pub enum ConfigError { Io(io::Error, PathBuf), Parse(serde_yml::Error, PathBuf), Validate(String, PathBuf) }`, with `Display` producing one-line, path-prefixed messages. `anyhow::Error` at call sites converts via `?`. The `PathBuf` field keeps the config path in every error so stderr output is actionable. |
| D14 | Default config path? | Compile-time constant `pub const DEFAULT_CONFIG_PATH: &str = "/etc/overmind/config.yaml";`. Used as clap's default value and referenced in `--help`. |
| D15 | Smoke / e2e test approach? | Both `scripts/test/smoke.sh` and `scripts/test/e2e_tracer.sh` write a temporary `config.yaml` to `${TMPDIR:-/tmp}/overmind-test.<pid>/config.yaml` and invoke `overmind --config <tmp>/config.yaml ...`. Keeps tests hermetic, root-free, and parallel-safe. Adds a new e2e case: unknown worker-id fast-fail without broker reachable. |
| D16 | Example config location? | `docs/examples/config.minimal.yaml`. Header comment cites PRD §15.1 and notes the Phase 1 scope. Contents mirror Slice 2's hardcoded values (`worker-01`, `amqp://localhost:5672`) so an operator can copy it onto a slice-1-installed box and run the slice-2 tracer flow with zero further edits. |
| D17 | Exit code policy? | `0` success, `1` runtime failure (AMQP, container, worker error — unchanged from Slice 2), `2` usage / config error (parse, validate, missing file, unknown subcommand, bad clap input). Aligns with the master CLI's existing `ExitCode::from(2)` for usage errors. |

## 4. Repository layout (post-Slice-3)

```
overmind/
├── Brainstorming.md
├── Cargo.toml                                              # edited: add serde_yml + clap to workspace deps
├── Cargo.lock                                              # regenerated
├── crates/
│   ├── master/
│   │   ├── Cargo.toml                                      # edited: add serde_yml, clap deps
│   │   ├── src/
│   │   │   ├── lib.rs                                      # edited: + pub mod config;
│   │   │   ├── config.rs                                   # NEW: MasterConfig, MasterSection, WorkerEntry, WorkerOs, ConfigError, load_from_path, validate
│   │   │   ├── protocol.rs                                 # unchanged
│   │   │   ├── amqp.rs                                     # unchanged
│   │   │   ├── submit.rs                                   # edited: accepts pre-loaded MasterConfig + worker_id, picks rabbitmq_url from config; AMQP_URL_ENV resolution removed from this path
│   │   │   └── main.rs                                     # REWRITTEN: clap v4 derive; global --config; status / submit-test-job / master subcommands
│   │   └── tests/
│   │       ├── cli.rs                                      # edited: + status (happy path, missing file, bad YAML), + submit-test-job unknown-id-no-amqp
│   │       ├── protocol.rs                                 # unchanged
│   │       └── config.rs                                   # NEW: minimal-valid, missing-required-field, duplicate-worker-id, unknown-top-level-field, unknown-os-variant, lane_resources-rejected, empty-id-rejected, max_lanes_zero-rejected
│   └── worker/
│       ├── Cargo.toml                                      # unchanged
│       └── src/
│           ├── main.rs                                     # edited: --rabbitmq-url → --master-amqp
│           ├── runtime.rs                                  # unchanged
│           └── docker.rs                                   # unchanged
├── docs/
│   ├── examples/
│   │   └── config.minimal.yaml                             # NEW
│   └── superpowers/
│       ├── plans/                                          # …existing slice 1+2 plans…
│       └── specs/
│           ├── 2026-05-09-master-self-install-design.md
│           ├── 2026-05-13-phase-1-slice-2-tracer-bullet.md
│           └── 2026-05-13-phase-1-slice-3-yaml-config.md   # this document
└── scripts/
    ├── install.sh                                          # unchanged
    └── test/
        ├── smoke.sh                                        # edited: write tmp config, pass --config
        └── e2e_tracer.sh                                   # edited: write tmp config, add unknown-worker fast-fail case
```

**File responsibilities (new and changed):**

| File | Responsibility |
|---|---|
| `Cargo.toml` (workspace) | Add `serde_yml = "0.0.12"` to `[workspace.dependencies]`. `clap` is already there from Slice 2. |
| `crates/master/Cargo.toml` | Add `serde_yml.workspace = true` and `clap.workspace = true`. |
| `crates/master/src/lib.rs` | Add `pub mod config;` alongside the existing `protocol`, `amqp`, `submit`. |
| `crates/master/src/config.rs` | Types (`MasterConfig`, `MasterSection`, `WorkerEntry`, `WorkerOs`), error enum (`ConfigError`), constants (`DEFAULT_CONFIG_PATH`), and functions (`load_from_path`, `validate`, `MasterConfig::find_worker`). |
| `crates/master/src/main.rs` | clap v4 derive. Global `--config` flag (default `DEFAULT_CONFIG_PATH`). Subcommands `master`, `status`, `submit-test-job`. Each subcommand dispatcher loads the config once (except `master`, which ignores it for now), maps `ConfigError` → exit 2 with stderr, then awaits the async flow on a current-thread tokio runtime where needed. |
| `crates/master/src/submit.rs` | Signature change: `pub async fn submit_test_job(cfg: &MasterConfig, worker_id: &str) -> ExitCode`. Pre-AMQP lookup via `cfg.find_worker(worker_id)`; unknown / disabled → return `ExitCode::from(1)` with a tracing error before any AMQP call. Broker URL comes from `cfg.master.rabbitmq_url` only — no env-var override on this path (the Slice 2 `AMQP_URL_ENV` resolution is removed from `submit.rs`). Config is the single source of truth. |
| `crates/master/tests/cli.rs` | New cases: `status` prints YAML and exits 0 on a hand-written minimal config; `status` exits 2 with stderr on missing / malformed file; `submit-test-job` with an unknown worker-id exits 1 quickly (under 1s wall clock — proves no AMQP wait) and emits the "unknown worker-id" error to stderr; `--help` mentions `--config`. |
| `crates/master/tests/config.rs` | All four AC-mandated cases plus `unknown_os`, `lane_resources_rejected`, `empty_id`, `max_lanes_zero`. Each test feeds a literal `&str` into `serde_yml::from_str::<MasterConfig>` plus `validate` and asserts the error shape. |
| `crates/worker/src/main.rs` | Rename `--rabbitmq-url` → `--master-amqp` (struct field, clap `value_name`, help text). |
| `docs/examples/config.minimal.yaml` | Minimum valid Phase 1 config. Single `worker-01` matching Slice 2's hardcoded value. Header comment cites PRD §15.1 and notes Phase 1 scope. |
| `scripts/test/smoke.sh` | Write `${tmp}/config.yaml`, invoke `overmind --config ${tmp}/config.yaml status` as a positive check, then proceed with the existing `submit-test-job` flow using the same `--config`. |
| `scripts/test/e2e_tracer.sh` | Same temp-config setup as smoke. Existing AMQP-up cases keep working. New case 4 (unknown worker-id fast-fail): with broker running but the requested id absent from config, assert exit 1 within ~1 s. |

## 5. Phase 1 config schema (formal)

The structs below define the **complete** Phase 1 surface. Anything outside this surface is rejected.

```rust
// crates/master/src/config.rs

pub const DEFAULT_CONFIG_PATH: &str = "/etc/overmind/config.yaml";

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MasterConfig {
    pub master: MasterSection,
    pub workers: Vec<WorkerEntry>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MasterSection {
    pub bind_addr: String,        // e.g. "0.0.0.0:8080"
    pub rabbitmq_url: String,     // e.g. "amqp://localhost:5672"
    pub database_url: String,     // e.g. "sqlite:///var/overmind/state.db"
    pub docker_registry: String,  // e.g. "localhost:5000"
    pub nfs_export: String,       // e.g. "/srv/overmind"
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerEntry {
    pub id: String,               // unique within workers[]
    pub host: String,
    pub ssh_user: String,
    pub os: WorkerOs,
    pub max_lanes: u32,           // > 0
    pub enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkerOs { Ubuntu, Macos }
```

Public API:

```rust
pub fn load_from_path(path: &Path) -> Result<MasterConfig, ConfigError>;
pub fn validate(cfg: &MasterConfig, path: &Path) -> Result<(), ConfigError>;

impl MasterConfig {
    pub fn find_worker(&self, id: &str) -> Option<&WorkerEntry>;
}

pub enum ConfigError {
    Io(io::Error, PathBuf),
    Parse(serde_yml::Error, PathBuf),
    Validate(String, PathBuf),
}
```

`load_from_path` performs `Io` → `Parse` → `validate` in order. The error's `PathBuf` field carries the config path through to `Display` so stderr always says **which** file failed.

## 6. CLI surface (post-Slice-3)

```
overmind [--config <path>] <subcommand>

Subcommands:
  status                          Load and validate the config; print canonical YAML to stdout (Slice 3 dry-run)
  submit-test-job <worker-id>     Resolve worker from config; publish a tracer job and await reply (Slice 2 flow, now config-driven)
  master                          Slice 1 idle stub. Accepts --config but does not yet consume it.

Global options:
  --config <path>                 Path to the master config file
                                    [default: /etc/overmind/config.yaml]
  -V, --version
  -h, --help

(Slice 3 does not bind --config to an environment variable; flag-only. See §10.)
```

**Exit codes:**

| Code | Meaning |
|---|---|
| 0 | Success |
| 1 | Runtime failure (AMQP error, timeout, container failure, unknown-worker-id-at-submit) |
| 2 | Usage / config error (clap parse error, missing config file, malformed YAML, validation failure) |

Wherever Slice 2 returned `1` for AMQP / timeout / container failures, Slice 3 preserves that behavior. Wherever Slice 2 returned `2` for "missing or extra worker-id", Slice 3 preserves that too. The new code paths (config parse, validate) all return `2`. **Exception:** an unknown worker-id at `submit-test-job` returns `1` (not `2`), because clap successfully parsed the arg — the runtime lookup failed. This matches Slice 2's AC #5 wording ("fails fast with exit code 1") for the analogous "no queue" case.

## 7. Flow — `overmind status`

1. Parse CLI with clap. Global `--config` resolves to a `PathBuf`.
2. `config::load_from_path(&path)` →
   - On `Io` error: print `error: failed to read <path>: <io-error>` to stderr, exit 2.
   - On `Parse` error: print `error: failed to parse <path>: <serde-yml-error>` to stderr, exit 2. The serde_yml error already includes line/column.
   - On `Validate` error: print `error: invalid config <path>: <message>` to stderr, exit 2.
3. `serde_yml::to_string(&cfg)` → print to stdout.
4. Exit 0.

No tokio runtime is started; `status` is synchronous.

## 8. Flow — `overmind submit-test-job <worker-id>`

1. Parse CLI; resolve `--config`.
2. Load + validate config as above (exit 2 on any error).
3. `cfg.find_worker(worker_id)`:
   - `None` → tracing::error!("unknown worker-id '{worker_id}' in {path}"), return `ExitCode::from(1)`. **No AMQP connection attempted.**
   - `Some(w)` if `!w.enabled` → tracing::error!("worker '{worker_id}' is disabled in {path}"), return `ExitCode::from(1)`. **No AMQP connection attempted.**
4. Broker URL is `cfg.master.rabbitmq_url`. No env-var override is consulted on the master path — what `status` printed is exactly what `submit-test-job` will connect to. (Tests that need a different broker URL write it into the temp config file, not into the environment.)
5. From here on, the Slice 2 flow is unchanged: open tokio runtime, `AmqpClient::connect`, declare reply queue, `publish_job_mandatory`, await reply / deadline. Same exit codes for AMQP outcomes.

The pre-AMQP fast-fail is what makes AC #2 testable without a broker.

## 9. Flow — `overmind master`

Slice 1 stub, unchanged. Clap parses `--config` and ignores the value. Documented in the spec so a future change is a behavioral edit, not a CLI rewrite.

## 10. Environment variables

| Var | Used by | Effect |
|---|---|---|
| `OVERMIND_RABBITMQ_URL` | worker daemon **only** | Fallback for `--master-amqp` when the flag is absent. The worker has no config file in Phase 1 (per D11), so an env-or-flag mechanism is the only way to point it at the broker. **Removed from the master `submit-test-job` path in this slice** — config is authoritative on the master side. |
| `OVERMIND_TEST_CMD` | master `submit-test-job` | Carried over from Slice 2 — overrides the busybox cmd. Not advertised in `--help`. Stays env-driven because it is genuinely a test-time knob and has no operational meaning. |

The asymmetry between worker and master on `OVERMIND_RABBITMQ_URL` is deliberate: the master has a validated config that names the broker, and silently letting a shell/systemd env var re-route a configured worker to a different broker is the exact failure mode the config loader exists to prevent. Once SSH bootstrap (Slice 4) plumbs the master URL onto the worker host, the env-var fallback on the worker side becomes unnecessary too and can be removed.

Slice 3 **does not** introduce `OVERMIND_CONFIG` as an env var for `--config`. The default path is sufficient; adding env support is a one-line clap attribute we can flip in a later slice if a use case appears. Avoiding it now keeps `which config is in effect` unambiguous: it's either the default or whatever was on the command line.

## 11. Example config

`docs/examples/config.minimal.yaml`:

```yaml
# Overmind master config — Phase 1 minimum (PRD §15.1 subset)
#
# Only the `master` and `workers` sections are recognized in Phase 1.
# `accounts`, `projects`, `policies`, `notifications`, and worker
# `lane_resources` arrive in later phases and are rejected if present.

master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"

workers:
  - id: worker-01
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
```

This file, dropped at `/etc/overmind/config.yaml` on a Slice-1-installed host, lets the Slice 2 tracer flow run with zero further edits (`host: localhost` because the worker is started manually on the same box in Phase 1).

## 12. Validation rules (formal)

Applied in `validate(&MasterConfig, &Path)` after a successful `serde_yml::from_str`:

| Rule | Error message (Display of `ConfigError::Validate`) |
|---|---|
| `master.bind_addr` non-empty after trim | `invalid config <path>: master.bind_addr is empty` |
| `master.rabbitmq_url` non-empty after trim | `invalid config <path>: master.rabbitmq_url is empty` |
| `master.database_url` non-empty after trim | `invalid config <path>: master.database_url is empty` |
| `master.docker_registry` non-empty after trim | `invalid config <path>: master.docker_registry is empty` |
| `master.nfs_export` non-empty after trim | `invalid config <path>: master.nfs_export is empty` |
| All `workers[].id` are unique | `invalid config <path>: duplicate worker id '<id>'` |
| Each `workers[].id` is non-empty after trim | `invalid config <path>: workers[<index>].id is empty` |
| Each `workers[].host` is non-empty after trim | `invalid config <path>: workers[<index>].host is empty` |
| Each `workers[].ssh_user` is non-empty after trim | `invalid config <path>: workers[<index>].ssh_user is empty` |
| Each `workers[].max_lanes > 0` | `invalid config <path>: workers[<index>] '<id>' has max_lanes=0` |

Serde's required-field check verifies that each key is **present**, not that its string value is non-empty — `rabbitmq_url: ""` parses fine without the explicit rules above. The non-empty rules in `validate()` close that gap so the operator gets a config error at `status` time rather than an AMQP/path error at runtime.

Required-field absence (an entirely missing key) is surfaced by serde itself with a message like `missing field 'rabbitmq_url' at line N column M`; we route this through `ConfigError::Parse` and prefix the file path. We do not write a custom "required field" check.

## 13. Tests

### 13.1 Unit tests (`crates/master/src/config.rs`, `#[cfg(test)] mod tests`)

These exercise the pure parsing layer (string → `MasterConfig` via `serde_yml::from_str`):

- `minimal_valid_config_parses` — the example from §11 round-trips.
- `missing_master_rabbitmq_url_rejected` — yields `ConfigError::Parse` mentioning the missing field.
- `unknown_top_level_field_rejected` — feeding `notifications: {}` produces a parse error mentioning `notifications`.
- `unknown_master_field_rejected` — same for an extra key under `master`.
- `unknown_worker_field_rejected` — `lane_resources: { cpus: "2" }` under a worker is rejected (this is the PRD-example-but-not-Phase-1 case).
- `unknown_os_variant_rejected` — `os: freebsd` produces a parse error.
- `os_ubuntu_and_macos_both_accepted` — round-trips both enum values.

### 13.2 Validation tests (`crates/master/tests/config.rs`)

- `duplicate_worker_id_rejected` — two workers with `id: worker-01` produce `ConfigError::Validate` mentioning `worker-01`.
- `empty_worker_id_rejected`.
- `empty_worker_host_rejected`.
- `empty_worker_ssh_user_rejected`.
- `max_lanes_zero_rejected`.
- `empty_master_rabbitmq_url_rejected` — confirms serde-parses-but-validate-rejects, with the error message identifying `master.rabbitmq_url`.
- `empty_master_bind_addr_rejected` — same gap for the other master string fields, one representative test (the rule is symmetrical across all five).
- `whitespace_only_master_field_rejected` — `rabbitmq_url: "   "` produces the same error (covers the `trim` half of the rule).
- `enabled_false_worker_passes_validation` — disabled workers are valid; the "disabled" check is at `submit-test-job` time, not at config-load time.

### 13.3 CLI integration tests (`crates/master/tests/cli.rs`)

In every case below, "the tmp config" refers to a file written at `${tmp}/config.yaml` (the file path, not the directory). Tests invoke the binary with `--config ${tmp}/config.yaml`. Pointing `--config` at a directory would short-circuit into the `ConfigError::Io` path before any of the behavior under test ran.

- `status_prints_yaml_and_exits_0` — write a tmp config, run `overmind --config ${tmp}/config.yaml status`, assert exit 0 and stdout contains `worker-01`.
- `status_missing_file_exits_2` — run against a non-existent path (e.g. `${tmp}/does-not-exist.yaml`); assert exit 2 and stderr contains the path.
- `status_malformed_yaml_exits_2` — feed `not: valid: yaml::` written to `${tmp}/config.yaml`; assert exit 2 and stderr mentions parse error.
- `submit_test_job_unknown_worker_id_exits_1_fast` — write a valid config without `ghost` to `${tmp}/config.yaml`, run `overmind --config ${tmp}/config.yaml submit-test-job ghost`, assert exit 1 within 1.0s wall clock and stderr mentions "unknown worker-id 'ghost'". Proves no AMQP attempt (broker doesn't need to be reachable; the test simply doesn't connect).
- `submit_test_job_disabled_worker_exits_1_fast` — same as above but the config contains `ghost` with `enabled: false`. Invoke `overmind --config ${tmp}/config.yaml submit-test-job ghost`; assert exit 1 within 1.0s and stderr mentions "worker 'ghost' is disabled".
- `submit_test_job_ignores_rabbitmq_env_var` — regression test against the silent-divergence failure mode that drove the env-override removal. Write a valid config whose `master.rabbitmq_url` points at `amqp://127.0.0.1:1` (a port nothing is listening on). Run `overmind --config ${tmp}/config.yaml submit-test-job worker-01` with `OVERMIND_RABBITMQ_URL=amqp://broker-that-must-not-be-used:5672` set in the environment. Assert the connect attempt targets the config URL (port 1, connection refused) — not the env-var URL. Proves `submit.rs` does not consult the env var on the master side.
- `help_mentions_config` — `overmind --help` output contains `--config`.

### 13.4 End-to-end (`scripts/test/e2e_tracer.sh`)

Opt-in via `OVERMIND_E2E=1` (Slice 2 contract preserved). Each existing case is wrapped to write a temp config before running. **New case** appended:

- **Case 4 — unknown-worker fast-fail:** With broker up and `worker-01` running, submit to `worker-99` (absent from config). Assert exit 1 within 1.5s wall clock. This is the e2e counterpart to the CLI test; the CLI test proves the code path, the e2e test proves the deployed binary still routes config errors before AMQP.

### 13.5 Smoke (`scripts/test/smoke.sh`)

Existing assertions preserved (overmind in docker group, etc.). Adds: write a temp config to `${tmp}/config.yaml` and run `overmind --config ${tmp}/config.yaml status` as the first positive smoke step. Then continue the existing `submit-test-job` flow with the same `--config ${tmp}/config.yaml` value.

## 14. Wire-protocol & broker behavior

**Unchanged from Slice 2.** No new AMQP queues, no new message fields, no new exchanges. The Slice 2 spec §5 wire protocol stays exactly as-is. Slice 3 only changes where the master *gets its values from*, not what it puts on the wire.

## 15. Acceptance criteria mapping

| AC | Implementation site | Test |
|---|---|---|
| `overmind --config /etc/overmind/config.yaml status` prints loaded sections; stderr+nonzero exit on invalid input | `main.rs` status arm + `config::load_from_path` + `serde_yml::to_string` | `tests/cli.rs::status_*` |
| Tracer flow uses loaded config; unknown worker id fails before AMQP | `submit.rs` updated signature; pre-AMQP `find_worker` lookup | `tests/cli.rs::submit_test_job_unknown_worker_id_exits_1_fast` + e2e Case 4 |
| Unknown top-level YAML field → clear validation error | `#[serde(deny_unknown_fields)]` on `MasterConfig` | `config.rs::tests::unknown_top_level_field_rejected` |
| Duplicate worker id → clear validation error | `validate()` duplicate-id pass | `tests/config.rs::duplicate_worker_id_rejected` |
| Unit tests cover minimal valid, missing field, dup id, unknown field | All four in §13.1 and §13.2 | Same |

## 16. Operator-facing changes (changelog notes for the release)

- New required file: `/etc/overmind/config.yaml`. A minimal example lives at `docs/examples/config.minimal.yaml`.
- New CLI: `overmind --config <path>` (global), `overmind status`.
- **Breaking, worker daemon:** `--rabbitmq-url` is now `--master-amqp`. Update launch scripts and any systemd units.
- **Breaking, master:** `submit-test-job` no longer reads `OVERMIND_RABBITMQ_URL`. The broker URL comes from `master.rabbitmq_url` in the config. Operators or scripts that set the env var to redirect the master must instead point `--config` at a file whose `rabbitmq_url` carries the desired value. (Worker daemon continues to honor `OVERMIND_RABBITMQ_URL` as a fallback for `--master-amqp` — see §10.)
- `submit-test-job` no longer accepts an arbitrary worker id; the id must be present and `enabled: true` in the config.
- Exit-code policy: config errors are exit 2; runtime failures (including unknown-worker-at-submit) are exit 1.

## 17. Open questions

None — all D1–D17 decisions are resolved during brainstorming. The next step is the implementation plan.
