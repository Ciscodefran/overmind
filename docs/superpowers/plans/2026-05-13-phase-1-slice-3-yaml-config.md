# Phase 1 / Slice 3 — YAML Config Loader Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace Slice 2's hardcoded RabbitMQ URL and worker id with a typed, validated YAML config loader (PRD §15.1 `master` + `workers` subset), add an `overmind status` dry-run subcommand, and migrate the master CLI to clap.

**Architecture:** New `config` module in `crates/master` exposes `MasterConfig`, `ConfigError`, `load_from_path`, `validate`. The master CLI moves to `clap` v4 (derive) with a global `--config <path>` flag (default `/etc/overmind/config.yaml`) and three subcommands: `master`, `status`, `submit-test-job`. `submit-test-job` now resolves worker-id against the loaded config **before** any AMQP connection, and the `OVERMIND_RABBITMQ_URL` env-var override is removed from the master path so `status` output and actual broker routing cannot diverge. Worker daemon renames `--rabbitmq-url` to `--master-amqp` (env fallback preserved).

**Tech Stack:** Rust 2021, tokio, lapin, clap v4 (derive), `serde_yml = "0.0.12"` (active fork of the archived `serde_yaml`), serde + serde_json, anyhow, tracing.

**Spec:** `docs/superpowers/specs/2026-05-13-phase-1-slice-3-yaml-config.md`

---

## Working assumptions for the implementer

- Branch: create a new branch off `main` (e.g. `slice-3/yaml-config`). Each task ends in a commit on this branch.
- The repo's TDD style is "red commits compile but their tests fail at runtime" (cf. Slice 2 commit `cd02332 Slice 2: failing CLI tests for submit-test-job (TDD red)`). Red commit messages should include `(TDD red)`; the matching green commit drops the tag.
- Wherever a step says `cargo test -p overmind <filter>`, restrict the test selection so the rest of the workspace's existing tests aren't re-run on each iteration. Run `cargo test --workspace` only at task boundaries.
- Wherever a step says `Run:` followed by a command, run it from the repo root unless otherwise specified.
- The implementation refines one spec detail: `submit_test_job` takes three arguments (`cfg: &MasterConfig, worker_id: &str, config_path: &Path`) rather than the two-arg signature shown in spec §4. The third argument carries the path for the unknown-worker / disabled-worker error messages described in spec §8. This deviation is documented inline in Task 13 — flag it in the PR description.

---

## File map

**Create:**
- `crates/master/src/config.rs` — types, errors, loader, validator (Tasks 2–9)
- `crates/master/tests/config.rs` — integration tests for the loader (Task 10)
- `docs/examples/config.minimal.yaml` — operator-facing example (Task 15)

**Modify:**
- `Cargo.toml` — workspace deps (Task 1)
- `crates/master/Cargo.toml` — crate deps (Task 1)
- `crates/master/src/lib.rs` — `pub mod config;` (Task 2)
- `crates/master/src/main.rs` — clap rewrite + status + submit-test-job wiring (Tasks 11–13)
- `crates/master/src/submit.rs` — new signature, pre-AMQP fast-fail, env-var override removed (Task 13)
- `crates/master/tests/cli.rs` — adjust two existing tests for clap wording + add new cases (Tasks 11–13)
- `crates/worker/src/main.rs` — `--rabbitmq-url` → `--master-amqp` (Task 14)
- `scripts/test/smoke.sh` — write tmp config, pass `--config` (Task 16)
- `scripts/test/e2e_tracer.sh` — per-case tmp configs + new Case 4 (Task 17)

---

## Task 1: Add workspace and crate dependencies

**Files:**
- Modify: `Cargo.toml`
- Modify: `crates/master/Cargo.toml`

- [ ] **Step 1: Add `serde_yml` to workspace dependencies**

In `Cargo.toml`, inside `[workspace.dependencies]`, insert the line (keep alphabetical order):

```toml
serde_yml = "0.0.12"
```

The final block should look like (existing keys unchanged, only `serde_yml` is new):

```toml
[workspace.dependencies]
anyhow = "1"
bollard = "0.17"
chrono = { version = "0.4", default-features = false, features = ["clock", "serde"] }
clap = { version = "4", features = ["derive"] }
futures-util = "0.3"
lapin = "2"
libc = "0.2"
serde = { version = "1", features = ["derive"] }
serde_json = "1"
serde_yml = "0.0.12"
tokio = { version = "1", features = ["full"] }
tokio-executor-trait = "2"
tokio-reactor-trait = "1"
tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter", "fmt"] }
uuid = { version = "1", features = ["v4", "serde"] }
```

- [ ] **Step 2: Add `clap` and `serde_yml` to the master crate's deps**

In `crates/master/Cargo.toml`, under `[dependencies]`, add (keep alphabetical with existing keys):

```toml
clap.workspace = true
serde_yml.workspace = true
```

The final `[dependencies]` block should be:

```toml
[dependencies]
anyhow.workspace = true
chrono.workspace = true
clap.workspace = true
futures-util.workspace = true
lapin.workspace = true
libc.workspace = true
serde.workspace = true
serde_json.workspace = true
serde_yml.workspace = true
tokio.workspace = true
tokio-executor-trait.workspace = true
tokio-reactor-trait.workspace = true
tracing.workspace = true
tracing-subscriber.workspace = true
uuid.workspace = true
```

- [ ] **Step 3: Build the workspace to confirm deps resolve**

Run: `cargo build --workspace`
Expected: builds cleanly, downloads/compiles `serde_yml`. No code changes yet so existing binaries still build.

- [ ] **Step 4: Commit**

```bash
git add Cargo.toml Cargo.lock crates/master/Cargo.toml
git commit -m "Slice 3: add serde_yml + clap deps to the master crate"
```

---

## Task 2: Config module scaffold + minimal-valid parse test

**Files:**
- Create: `crates/master/src/config.rs`
- Modify: `crates/master/src/lib.rs`

- [ ] **Step 1: Add `pub mod config;` to lib.rs**

In `crates/master/src/lib.rs`, append the new module declaration. Final contents:

```rust
//! Overmind master library — types and helpers shared with the worker.

pub mod amqp;
pub mod config;
pub mod protocol;
pub mod submit;
```

- [ ] **Step 2: Create `crates/master/src/config.rs` with types and the example-round-trip test**

Note: this initial version intentionally does NOT use `deny_unknown_fields`. Task 3 adds it via TDD-red commits. WorkerOs is fully specified now because the example config below references `os: ubuntu`.

```rust
//! Master configuration loader — PRD §15.1 (Phase 1 subset).
//!
//! Only the `master` and `workers` sections are recognized in Phase 1.
//! See `docs/superpowers/specs/2026-05-13-phase-1-slice-3-yaml-config.md`.

use serde::{Deserialize, Serialize};

/// Compile-time default path used by the `--config` CLI flag and shown in
/// `--help`.
pub const DEFAULT_CONFIG_PATH: &str = "/etc/overmind/config.yaml";

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MasterConfig {
    pub master: MasterSection,
    pub workers: Vec<WorkerEntry>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MasterSection {
    pub bind_addr: String,
    pub rabbitmq_url: String,
    pub database_url: String,
    pub docker_registry: String,
    pub nfs_export: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct WorkerEntry {
    pub id: String,
    pub host: String,
    pub ssh_user: String,
    pub os: WorkerOs,
    pub max_lanes: u32,
    pub enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkerOs {
    Ubuntu,
    Macos,
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL_VALID: &str = r#"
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
"#;

    #[test]
    fn minimal_valid_config_parses() {
        let cfg: MasterConfig = serde_yml::from_str(MINIMAL_VALID).expect("parse minimal");
        assert_eq!(cfg.master.rabbitmq_url, "amqp://localhost:5672");
        assert_eq!(cfg.workers.len(), 1);
        assert_eq!(cfg.workers[0].id, "worker-01");
        assert_eq!(cfg.workers[0].os, WorkerOs::Ubuntu);
        assert_eq!(cfg.workers[0].max_lanes, 1);
        assert!(cfg.workers[0].enabled);
    }
}
```

- [ ] **Step 3: Run the unit test**

Run: `cargo test -p overmind config::tests::minimal_valid_config_parses`
Expected: PASS (the structs are correctly shaped to parse the example).

- [ ] **Step 4: Commit**

```bash
git add crates/master/src/lib.rs crates/master/src/config.rs
git commit -m "Slice 3: config module scaffold — types + minimal-valid round-trip"
```

---

## Task 3: Strict unknown-field rejection (TDD red → green)

**Files:**
- Modify: `crates/master/src/config.rs`

- [ ] **Step 1: Add three failing tests for unknown-field rejection (TDD red)**

In `crates/master/src/config.rs`, inside `mod tests`, append:

```rust
    const UNKNOWN_TOP_LEVEL: &str = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
workers: []
notifications:
  telegram: {}
"#;

    const UNKNOWN_MASTER_FIELD: &str = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  bogus_field: "x"
workers: []
"#;

    const UNKNOWN_WORKER_FIELD_LANE_RESOURCES: &str = r#"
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
    lane_resources:
      cpus: "2"
"#;

    #[test]
    fn unknown_top_level_field_rejected() {
        let err = serde_yml::from_str::<MasterConfig>(UNKNOWN_TOP_LEVEL).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("notifications"),
            "expected error mentioning 'notifications', got: {msg}"
        );
    }

    #[test]
    fn unknown_master_field_rejected() {
        let err = serde_yml::from_str::<MasterConfig>(UNKNOWN_MASTER_FIELD).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("bogus_field"),
            "expected error mentioning 'bogus_field', got: {msg}"
        );
    }

    #[test]
    fn unknown_worker_field_rejected() {
        let err =
            serde_yml::from_str::<MasterConfig>(UNKNOWN_WORKER_FIELD_LANE_RESOURCES).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("lane_resources"),
            "expected error mentioning 'lane_resources', got: {msg}"
        );
    }
```

- [ ] **Step 2: Run the new tests — they should FAIL (TDD red)**

Run: `cargo test -p overmind config::tests::unknown_`
Expected: three failures. Without `deny_unknown_fields`, serde silently ignores extra keys, so the configs deserialize successfully and the `unwrap_err()` panics.

- [ ] **Step 3: Commit the red**

```bash
git add crates/master/src/config.rs
git commit -m "Slice 3: failing tests for unknown-field rejection (TDD red)"
```

- [ ] **Step 4: Add `#[serde(deny_unknown_fields)]` to every struct (TDD green)**

In `crates/master/src/config.rs`, add the attribute above each of `MasterConfig`, `MasterSection`, and `WorkerEntry`. Final struct headers:

```rust
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MasterConfig {
    pub master: MasterSection,
    pub workers: Vec<WorkerEntry>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MasterSection {
    pub bind_addr: String,
    pub rabbitmq_url: String,
    pub database_url: String,
    pub docker_registry: String,
    pub nfs_export: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerEntry {
    pub id: String,
    pub host: String,
    pub ssh_user: String,
    pub os: WorkerOs,
    pub max_lanes: u32,
    pub enabled: bool,
}
```

- [ ] **Step 5: Run the tests — they should PASS now**

Run: `cargo test -p overmind config::tests`
Expected: all four tests pass (`minimal_valid_config_parses`, `unknown_top_level_field_rejected`, `unknown_master_field_rejected`, `unknown_worker_field_rejected`).

- [ ] **Step 6: Commit the green**

```bash
git add crates/master/src/config.rs
git commit -m "Slice 3: deny_unknown_fields on every config struct"
```

---

## Task 4: WorkerOs enum behavior tests

**Files:**
- Modify: `crates/master/src/config.rs`

- [ ] **Step 1: Add two tests covering enum accept/reject**

Append in `mod tests`:

```rust
    #[test]
    fn os_ubuntu_and_macos_both_accepted() {
        let yaml = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
workers:
  - id: worker-01
    host: a
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
  - id: worker-02
    host: b
    ssh_user: overmind
    os: macos
    max_lanes: 1
    enabled: true
"#;
        let cfg: MasterConfig = serde_yml::from_str(yaml).expect("parse");
        assert_eq!(cfg.workers[0].os, WorkerOs::Ubuntu);
        assert_eq!(cfg.workers[1].os, WorkerOs::Macos);
    }

    #[test]
    fn unknown_os_variant_rejected() {
        let yaml = r#"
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
    os: freebsd
    max_lanes: 1
    enabled: true
"#;
        let err = serde_yml::from_str::<MasterConfig>(yaml).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("freebsd") || msg.contains("variant"),
            "expected error mentioning 'freebsd' or 'variant', got: {msg}"
        );
    }
```

- [ ] **Step 2: Run the tests — expected PASS**

Run: `cargo test -p overmind config::tests::os_`  and  `cargo test -p overmind config::tests::unknown_os_variant_rejected`
Expected: both pass; the enum was correctly shaped from Task 2.

- [ ] **Step 3: Commit**

```bash
git add crates/master/src/config.rs
git commit -m "Slice 3: WorkerOs accept/reject tests"
```

---

## Task 5: `ConfigError` + `load_from_path` (TDD red → green)

**Files:**
- Modify: `crates/master/src/config.rs`

- [ ] **Step 1: Add `ConfigError`, `Display`, and a `load_from_path` stub returning `todo!()`**

In `crates/master/src/config.rs`, add the imports at the top of the file and the new types and function (after the existing structs, before `mod tests`):

```rust
use std::fmt;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub enum ConfigError {
    Io(std::io::Error, PathBuf),
    Parse(serde_yml::Error, PathBuf),
    Validate(String, PathBuf),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Io(e, p) => {
                write!(f, "error: failed to read {}: {e}", p.display())
            }
            ConfigError::Parse(e, p) => {
                write!(f, "error: failed to parse {}: {e}", p.display())
            }
            ConfigError::Validate(msg, p) => {
                write!(f, "error: invalid config {}: {msg}", p.display())
            }
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ConfigError::Io(e, _) => Some(e),
            ConfigError::Parse(e, _) => Some(e),
            ConfigError::Validate(_, _) => None,
        }
    }
}

/// Read and parse the master config at `path`. Does NOT run `validate()`;
/// callers compose the two steps. `load_from_path` is the convenience
/// wrapper that does both and is what `main.rs` calls.
pub fn read_from_path(path: &Path) -> Result<MasterConfig, ConfigError> {
    let bytes = std::fs::read(path).map_err(|e| ConfigError::Io(e, path.to_path_buf()))?;
    let cfg: MasterConfig = serde_yml::from_slice(&bytes)
        .map_err(|e| ConfigError::Parse(e, path.to_path_buf()))?;
    Ok(cfg)
}

/// Read, parse, and validate the master config at `path`. This is the
/// entry point used by the CLI.
pub fn load_from_path(path: &Path) -> Result<MasterConfig, ConfigError> {
    let cfg = read_from_path(path)?;
    validate(&cfg, path)?;
    Ok(cfg)
}

/// Post-deserialize validation. See spec §12. Currently a stub —
/// upcoming tasks add rules.
pub fn validate(_cfg: &MasterConfig, _path: &Path) -> Result<(), ConfigError> {
    todo!("validate is implemented in Tasks 6–8")
}
```

- [ ] **Step 2: Add tests for `load_from_path` error paths (TDD red)**

Inside `mod tests`, append:

```rust
    use std::io::Write;
    use tempfile::NamedTempFile;

    fn write_tmp_yaml(body: &str) -> NamedTempFile {
        let mut f = NamedTempFile::new().expect("tmp file");
        f.write_all(body.as_bytes()).expect("write");
        f
    }

    #[test]
    fn load_missing_file_returns_io_error() {
        let path = std::path::Path::new("/tmp/overmind-config-does-not-exist.yaml.does-not-exist");
        let err = load_from_path(path).unwrap_err();
        match err {
            ConfigError::Io(_, p) => assert_eq!(p, path),
            other => panic!("expected Io, got {other:?}"),
        }
    }

    #[test]
    fn load_malformed_yaml_returns_parse_error() {
        let f = write_tmp_yaml("not: valid: yaml::\n  - [oops");
        let err = load_from_path(f.path()).unwrap_err();
        match err {
            ConfigError::Parse(_, p) => assert_eq!(p, f.path()),
            other => panic!("expected Parse, got {other:?}"),
        }
    }

    #[test]
    fn load_missing_required_field_returns_parse_error() {
        // rabbitmq_url is missing
        let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
workers: []
"#;
        let f = write_tmp_yaml(body);
        let err = load_from_path(f.path()).unwrap_err();
        match err {
            ConfigError::Parse(inner, _) => {
                assert!(
                    inner.to_string().contains("rabbitmq_url"),
                    "expected missing-field error mentioning 'rabbitmq_url', got: {inner}"
                );
            }
            other => panic!("expected Parse, got {other:?}"),
        }
    }
```

Then add `tempfile` to the dev-dependencies of the master crate. In `crates/master/Cargo.toml`, add a new section (after `[dependencies]`):

```toml
[dev-dependencies]
tempfile = "3"
```

- [ ] **Step 3: Run the new tests — they FAIL (TDD red)**

Run: `cargo test -p overmind config::tests::load_`
Expected: `load_missing_file_returns_io_error` passes (the file isn't read because validate hasn't run, but `read_from_path` returns Io first, and `load_from_path` propagates). `load_malformed_yaml_returns_parse_error` and `load_missing_required_field_returns_parse_error` reach the parse-success branch and panic in `todo!("validate ...")`.

If `load_missing_file_returns_io_error` also fails because the runtime tempfile path collides on your machine, change the literal to a unique enough nonexistent path (e.g., add `std::process::id()`).

- [ ] **Step 4: Commit the red**

```bash
git add crates/master/src/config.rs crates/master/Cargo.toml Cargo.lock
git commit -m "Slice 3: ConfigError + load_from_path scaffold with failing tests (TDD red)"
```

- [ ] **Step 5: Make `validate` a no-op so the green tests can pass**

Replace the `validate` body in `crates/master/src/config.rs`:

```rust
pub fn validate(_cfg: &MasterConfig, _path: &Path) -> Result<(), ConfigError> {
    Ok(())
}
```

Tasks 6–8 will fill in the actual rules via further TDD red→green cycles.

- [ ] **Step 6: Run the loader tests — expected PASS**

Run: `cargo test -p overmind config::tests::load_`
Expected: all three pass.

- [ ] **Step 7: Commit the green**

```bash
git add crates/master/src/config.rs
git commit -m "Slice 3: load_from_path returns typed ConfigError (no-op validate)"
```

---

## Task 6: `validate()` — duplicate worker id (TDD red → green)

**Files:**
- Modify: `crates/master/src/config.rs`

- [ ] **Step 1: Add a failing test for duplicate-id rejection**

Inside `mod tests`, append:

```rust
    #[test]
    fn duplicate_worker_id_rejected() {
        let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
workers:
  - id: worker-01
    host: a
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
  - id: worker-01
    host: b
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
"#;
        let f = write_tmp_yaml(body);
        let err = load_from_path(f.path()).unwrap_err();
        match err {
            ConfigError::Validate(msg, p) => {
                assert_eq!(p, f.path());
                assert!(
                    msg.contains("duplicate worker id 'worker-01'"),
                    "expected duplicate-id message, got: {msg}"
                );
            }
            other => panic!("expected Validate, got {other:?}"),
        }
    }
```

- [ ] **Step 2: Run it — expected FAIL**

Run: `cargo test -p overmind config::tests::duplicate_worker_id_rejected`
Expected: fails — `validate` is currently a no-op so `load_from_path` returns Ok.

- [ ] **Step 3: Commit the red**

```bash
git add crates/master/src/config.rs
git commit -m "Slice 3: failing test for duplicate-worker-id rejection (TDD red)"
```

- [ ] **Step 4: Implement the duplicate-id check in `validate`**

Replace the `validate` body:

```rust
pub fn validate(cfg: &MasterConfig, path: &Path) -> Result<(), ConfigError> {
    let mut seen = std::collections::HashSet::<&str>::new();
    for w in &cfg.workers {
        if !seen.insert(w.id.as_str()) {
            return Err(ConfigError::Validate(
                format!("duplicate worker id '{}'", w.id),
                path.to_path_buf(),
            ));
        }
    }
    Ok(())
}
```

- [ ] **Step 5: Run the test — expected PASS**

Run: `cargo test -p overmind config::tests::duplicate_worker_id_rejected`
Expected: passes.

- [ ] **Step 6: Commit the green**

```bash
git add crates/master/src/config.rs
git commit -m "Slice 3: validate() rejects duplicate worker ids"
```

---

## Task 7: `validate()` — non-empty rules (TDD red → green)

**Files:**
- Modify: `crates/master/src/config.rs`

- [ ] **Step 1: Add failing tests for non-empty rules**

Inside `mod tests`, append:

```rust
    fn body_with_master_field(field: &str, value: &str) -> String {
        // Replace the named master field's value with `value`.
        let mut out = String::from(
            r#"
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
"#,
        );
        // crude but sufficient: replace `field: "<old>"` with `field: "<value>"`.
        let needle_prefix = format!("  {field}: \"");
        let start = out
            .find(&needle_prefix)
            .unwrap_or_else(|| panic!("field '{field}' not found in template"));
        let value_start = start + needle_prefix.len();
        let value_end = out[value_start..].find('"').unwrap() + value_start;
        out.replace_range(value_start..value_end, value);
        out
    }

    #[test]
    fn empty_master_rabbitmq_url_rejected() {
        let body = body_with_master_field("rabbitmq_url", "");
        let f = write_tmp_yaml(&body);
        let err = load_from_path(f.path()).unwrap_err();
        match err {
            ConfigError::Validate(msg, _) => assert!(
                msg.contains("master.rabbitmq_url is empty"),
                "got: {msg}"
            ),
            other => panic!("expected Validate, got {other:?}"),
        }
    }

    #[test]
    fn empty_master_bind_addr_rejected() {
        let body = body_with_master_field("bind_addr", "");
        let f = write_tmp_yaml(&body);
        let err = load_from_path(f.path()).unwrap_err();
        match err {
            ConfigError::Validate(msg, _) => {
                assert!(msg.contains("master.bind_addr is empty"), "got: {msg}")
            }
            other => panic!("expected Validate, got {other:?}"),
        }
    }

    #[test]
    fn whitespace_only_master_field_rejected() {
        let body = body_with_master_field("rabbitmq_url", "   ");
        let f = write_tmp_yaml(&body);
        let err = load_from_path(f.path()).unwrap_err();
        match err {
            ConfigError::Validate(msg, _) => assert!(
                msg.contains("master.rabbitmq_url is empty"),
                "got: {msg}"
            ),
            other => panic!("expected Validate, got {other:?}"),
        }
    }

    #[test]
    fn empty_worker_id_rejected() {
        let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
workers:
  - id: ""
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
"#;
        let f = write_tmp_yaml(body);
        let err = load_from_path(f.path()).unwrap_err();
        match err {
            ConfigError::Validate(msg, _) => {
                assert!(msg.contains("workers[0].id is empty"), "got: {msg}")
            }
            other => panic!("expected Validate, got {other:?}"),
        }
    }

    #[test]
    fn empty_worker_host_rejected() {
        let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
workers:
  - id: worker-01
    host: ""
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
"#;
        let f = write_tmp_yaml(body);
        let err = load_from_path(f.path()).unwrap_err();
        match err {
            ConfigError::Validate(msg, _) => {
                assert!(msg.contains("workers[0].host is empty"), "got: {msg}")
            }
            other => panic!("expected Validate, got {other:?}"),
        }
    }

    #[test]
    fn empty_worker_ssh_user_rejected() {
        let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
workers:
  - id: worker-01
    host: localhost
    ssh_user: ""
    os: ubuntu
    max_lanes: 1
    enabled: true
"#;
        let f = write_tmp_yaml(body);
        let err = load_from_path(f.path()).unwrap_err();
        match err {
            ConfigError::Validate(msg, _) => {
                assert!(msg.contains("workers[0].ssh_user is empty"), "got: {msg}")
            }
            other => panic!("expected Validate, got {other:?}"),
        }
    }
```

- [ ] **Step 2: Run them — expected FAIL**

Run: `cargo test -p overmind config::tests::empty_  ` (note the trailing space; or run each by full name)
Expected: six failures — `validate` currently only checks duplicates.

- [ ] **Step 3: Commit the red**

```bash
git add crates/master/src/config.rs
git commit -m "Slice 3: failing tests for non-empty master+worker rules (TDD red)"
```

- [ ] **Step 4: Implement the non-empty rules**

Replace the `validate` body in `crates/master/src/config.rs`:

```rust
pub fn validate(cfg: &MasterConfig, path: &Path) -> Result<(), ConfigError> {
    let to_err = |msg: String| ConfigError::Validate(msg, path.to_path_buf());

    let master_fields = [
        ("bind_addr", &cfg.master.bind_addr),
        ("rabbitmq_url", &cfg.master.rabbitmq_url),
        ("database_url", &cfg.master.database_url),
        ("docker_registry", &cfg.master.docker_registry),
        ("nfs_export", &cfg.master.nfs_export),
    ];
    for (name, value) in master_fields {
        if value.trim().is_empty() {
            return Err(to_err(format!("master.{name} is empty")));
        }
    }

    let mut seen = std::collections::HashSet::<&str>::new();
    for (idx, w) in cfg.workers.iter().enumerate() {
        if w.id.trim().is_empty() {
            return Err(to_err(format!("workers[{idx}].id is empty")));
        }
        if w.host.trim().is_empty() {
            return Err(to_err(format!("workers[{idx}].host is empty")));
        }
        if w.ssh_user.trim().is_empty() {
            return Err(to_err(format!("workers[{idx}].ssh_user is empty")));
        }
        if !seen.insert(w.id.as_str()) {
            return Err(to_err(format!("duplicate worker id '{}'", w.id)));
        }
    }
    Ok(())
}
```

Note: the empty-id check runs **before** the duplicate-id insert, so a config with two empty-id workers surfaces as "workers[0].id is empty" rather than "duplicate worker id ''". That matches the test expectation.

- [ ] **Step 5: Run the full config test suite — expected PASS**

Run: `cargo test -p overmind config::tests`
Expected: every test passes (the duplicate-id and non-empty rules coexist).

- [ ] **Step 6: Commit the green**

```bash
git add crates/master/src/config.rs
git commit -m "Slice 3: validate() enforces non-empty master + worker string fields"
```

---

## Task 8: `validate()` — `max_lanes > 0` (TDD red → green)

**Files:**
- Modify: `crates/master/src/config.rs`

- [ ] **Step 1: Add failing test**

Inside `mod tests`, append:

```rust
    #[test]
    fn max_lanes_zero_rejected() {
        let body = r#"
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
    max_lanes: 0
    enabled: true
"#;
        let f = write_tmp_yaml(body);
        let err = load_from_path(f.path()).unwrap_err();
        match err {
            ConfigError::Validate(msg, _) => assert!(
                msg.contains("workers[0] 'worker-01' has max_lanes=0"),
                "got: {msg}"
            ),
            other => panic!("expected Validate, got {other:?}"),
        }
    }

    #[test]
    fn enabled_false_worker_passes_validation() {
        let body = r#"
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
    enabled: false
"#;
        let f = write_tmp_yaml(body);
        let cfg = load_from_path(f.path()).expect("disabled workers are valid");
        assert!(!cfg.workers[0].enabled);
    }
```

- [ ] **Step 2: Run them — expected one FAIL (max_lanes), one PASS (enabled-false already valid)**

Run: `cargo test -p overmind config::tests::max_lanes_zero_rejected`  and  `cargo test -p overmind config::tests::enabled_false_worker_passes_validation`
Expected: first fails (no max_lanes check yet); second passes.

- [ ] **Step 3: Commit the red**

```bash
git add crates/master/src/config.rs
git commit -m "Slice 3: failing test for max_lanes=0 rejection (TDD red)"
```

- [ ] **Step 4: Add the `max_lanes` rule to `validate`**

In `crates/master/src/config.rs`, inside the worker loop in `validate`, insert the new check after the `ssh_user` check and before the duplicate-id `seen.insert(...)`:

```rust
        if w.max_lanes == 0 {
            return Err(to_err(format!(
                "workers[{idx}] '{}' has max_lanes=0",
                w.id
            )));
        }
```

The final worker loop body should read:

```rust
    for (idx, w) in cfg.workers.iter().enumerate() {
        if w.id.trim().is_empty() {
            return Err(to_err(format!("workers[{idx}].id is empty")));
        }
        if w.host.trim().is_empty() {
            return Err(to_err(format!("workers[{idx}].host is empty")));
        }
        if w.ssh_user.trim().is_empty() {
            return Err(to_err(format!("workers[{idx}].ssh_user is empty")));
        }
        if w.max_lanes == 0 {
            return Err(to_err(format!(
                "workers[{idx}] '{}' has max_lanes=0",
                w.id
            )));
        }
        if !seen.insert(w.id.as_str()) {
            return Err(to_err(format!("duplicate worker id '{}'", w.id)));
        }
    }
```

- [ ] **Step 5: Run the full config tests — expected PASS**

Run: `cargo test -p overmind config::tests`
Expected: every test passes.

- [ ] **Step 6: Commit the green**

```bash
git add crates/master/src/config.rs
git commit -m "Slice 3: validate() rejects max_lanes=0"
```

---

## Task 9: `MasterConfig::find_worker` helper

**Files:**
- Modify: `crates/master/src/config.rs`

- [ ] **Step 1: Add failing tests for `find_worker`**

Inside `mod tests`, append:

```rust
    #[test]
    fn find_worker_returns_some_for_present_id() {
        let cfg: MasterConfig = serde_yml::from_str(MINIMAL_VALID).expect("parse");
        let w = cfg.find_worker("worker-01").expect("worker-01 present");
        assert_eq!(w.host, "localhost");
    }

    #[test]
    fn find_worker_returns_none_for_absent_id() {
        let cfg: MasterConfig = serde_yml::from_str(MINIMAL_VALID).expect("parse");
        assert!(cfg.find_worker("ghost").is_none());
    }
```

- [ ] **Step 2: Run them — expected compile FAIL**

Run: `cargo test -p overmind config::tests::find_worker_`
Expected: the test file fails to compile because `MasterConfig::find_worker` doesn't exist yet.

- [ ] **Step 3: Commit the red**

```bash
git add crates/master/src/config.rs
git commit -m "Slice 3: failing tests for find_worker helper (TDD red)"
```

- [ ] **Step 4: Implement `find_worker`**

In `crates/master/src/config.rs`, before `#[cfg(test)]`, add:

```rust
impl MasterConfig {
    pub fn find_worker(&self, id: &str) -> Option<&WorkerEntry> {
        self.workers.iter().find(|w| w.id == id)
    }
}
```

- [ ] **Step 5: Run the tests — expected PASS**

Run: `cargo test -p overmind config::tests::find_worker_`
Expected: both pass.

- [ ] **Step 6: Commit the green**

```bash
git add crates/master/src/config.rs
git commit -m "Slice 3: MasterConfig::find_worker helper"
```

---

## Task 10: Integration tests at `crates/master/tests/config.rs`

The unit tests inside `config.rs` give fast coverage of the API; the integration test file exercises the same API as an external consumer would, catching public-API regressions (e.g., accidentally making a type non-public). It's deliberately a thin echo of the unit tests for the AC-mandated cases.

**Files:**
- Create: `crates/master/tests/config.rs`

- [ ] **Step 1: Create the integration test file**

```rust
//! Integration tests for the public config API. Mirrors the AC-mandated
//! cases from spec §13.2 to catch public-API regressions.

use std::io::Write;

use overmind::config::{self, ConfigError, MasterConfig};
use tempfile::NamedTempFile;

const MINIMAL_VALID: &str = r#"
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
"#;

fn write_tmp_yaml(body: &str) -> NamedTempFile {
    let mut f = NamedTempFile::new().expect("tmp file");
    f.write_all(body.as_bytes()).expect("write");
    f
}

#[test]
fn minimal_valid_round_trips_through_public_api() {
    let f = write_tmp_yaml(MINIMAL_VALID);
    let cfg: MasterConfig = config::load_from_path(f.path()).expect("load");
    assert_eq!(cfg.workers.len(), 1);
}

#[test]
fn missing_required_field_surfaces_as_parse_error() {
    let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
workers: []
"#;
    let f = write_tmp_yaml(body);
    let err = config::load_from_path(f.path()).unwrap_err();
    assert!(matches!(err, ConfigError::Parse(_, _)));
}

#[test]
fn duplicate_worker_id_surfaces_as_validate_error() {
    let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
workers:
  - id: worker-01
    host: a
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
  - id: worker-01
    host: b
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
"#;
    let f = write_tmp_yaml(body);
    let err = config::load_from_path(f.path()).unwrap_err();
    match err {
        ConfigError::Validate(msg, _) => {
            assert!(msg.contains("duplicate worker id 'worker-01'"), "got: {msg}")
        }
        other => panic!("expected Validate, got {other:?}"),
    }
}

#[test]
fn unknown_top_level_field_surfaces_as_parse_error() {
    let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
workers: []
policies:
  grace_window_seconds: 120
"#;
    let f = write_tmp_yaml(body);
    let err = config::load_from_path(f.path()).unwrap_err();
    match err {
        ConfigError::Parse(inner, _) => {
            assert!(inner.to_string().contains("policies"), "got: {inner}")
        }
        other => panic!("expected Parse, got {other:?}"),
    }
}

#[test]
fn find_worker_round_trips_via_public_api() {
    let f = write_tmp_yaml(MINIMAL_VALID);
    let cfg = config::load_from_path(f.path()).expect("load");
    assert_eq!(cfg.find_worker("worker-01").map(|w| w.host.as_str()), Some("localhost"));
    assert!(cfg.find_worker("ghost").is_none());
}
```

- [ ] **Step 2: Run the integration tests — expected PASS**

Run: `cargo test -p overmind --test config`
Expected: five tests pass.

- [ ] **Step 3: Commit**

```bash
git add crates/master/tests/config.rs
git commit -m "Slice 3: integration tests for the public config API"
```

---

## Task 11: Migrate master CLI to clap (preserve Slice 2 behavior)

This task swaps the hand-rolled argv dispatch for a clap derive parser. It does **not** add `--config` or `status` yet — that's Task 12. The goal here is parity: every existing CLI test in `crates/master/tests/cli.rs` keeps passing (after two adjustments for clap's error wording).

**Files:**
- Modify: `crates/master/src/main.rs`
- Modify: `crates/master/tests/cli.rs`

- [ ] **Step 1: Rewrite `main.rs` with clap derive**

Replace the entire contents of `crates/master/src/main.rs`:

```rust
use std::io::{self, Write};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use clap::{CommandFactory, Parser, Subcommand};

const VERSION: &str = env!("CARGO_PKG_VERSION");

static STOP: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Parser)]
#[command(
    name = "overmind",
    version,
    about = "Overmind master CLI",
    long_about = None,
    disable_help_subcommand = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Run the master daemon (Slice 1 stub: idle until SIGTERM)
    Master,
    /// Publish a test job to the named worker and wait for the reply
    SubmitTestJob {
        /// Worker id, e.g. `worker-01`
        #[arg(value_name = "worker-id")]
        worker_id: String,
    },
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(e) => {
            // clap prints errors to stderr and version/help to stdout.
            // Its exit_code mirrors that distinction: 0 for --help/--version,
            // 2 for everything else.
            let code = if e.use_stderr() { 2 } else { 0 };
            e.print().ok();
            return ExitCode::from(code);
        }
    };

    match cli.command {
        None => {
            // Mirror Slice 1/2 behavior: no args → print help, exit 0.
            let mut cmd = Cli::command();
            cmd.print_help().ok();
            println!();
            ExitCode::SUCCESS
        }
        Some(Commands::Master) => run_master(),
        Some(Commands::SubmitTestJob { worker_id }) => run_submit_test_job(&worker_id),
    }
}

fn run_submit_test_job(worker_id: &str) -> ExitCode {
    init_tracing();
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    rt.block_on(overmind::submit::submit_test_job(worker_id))
}

fn init_tracing() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(io::stderr)
        .try_init();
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
        libc::signal(libc::SIGTERM, handle_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGINT, handle_signal as *const () as libc::sighandler_t);
    }
}
```

- [ ] **Step 2: Adjust two existing CLI tests for clap's error wording**

In `crates/master/tests/cli.rs`:

Replace the body of `unknown_subcommand_exits_two_with_error_on_stderr`:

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
    // clap derive emits "unrecognized subcommand 'bogus'".
    assert!(
        stderr.contains("unrecognized subcommand"),
        "stderr should mention 'unrecognized subcommand', got: {stderr:?}"
    );
    assert!(
        stderr.contains("bogus"),
        "stderr should mention the bad subcommand name, got: {stderr:?}"
    );
}
```

Replace the body of `submit_test_job_with_extra_arg_exits_two`:

```rust
#[test]
fn submit_test_job_with_extra_arg_exits_two() {
    let out = Command::new(bin())
        .args(["submit-test-job", "worker-01", "extra"])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "expected exit 2 when extra positional arg, got {:?}",
        out.status
    );
    let stderr = String::from_utf8(out.stderr).unwrap();
    // clap derive emits "unexpected argument 'extra' found".
    assert!(
        stderr.contains("unexpected argument") || stderr.contains("worker-id"),
        "stderr should mention extra-arg failure, got: {stderr:?}"
    );
}
```

The other tests (`version_flag_prints_version_and_exits_zero`, `short_version_flag_works`, `help_flag_exits_zero_with_nonempty_stdout`, `short_help_flag_works`, `no_args_prints_help_and_exits_zero`, `master_responds_to_sigterm_within_thirty_seconds`, `submit_test_job_without_worker_id_exits_two`, `help_mentions_submit_test_job`) need no change — they assert on stdout content / exit codes that clap preserves.

- [ ] **Step 3: Build and run the master tests**

Run: `cargo test -p overmind --test cli`
Expected: all CLI tests pass. The `master_responds_to_sigterm_within_thirty_seconds` test will spawn a child process — give it the full default timeout.

Run: `cargo test -p overmind`
Expected: every test (unit, integration, CLI) passes.

- [ ] **Step 4: Commit**

```bash
git add crates/master/src/main.rs crates/master/tests/cli.rs
git commit -m "Slice 3: migrate master CLI to clap derive (no behavior change yet)"
```

---

## Task 12: Add `--config` global flag and `status` subcommand

**Files:**
- Modify: `crates/master/src/main.rs`
- Modify: `crates/master/tests/cli.rs`

- [ ] **Step 1: Add failing integration tests for `status` (TDD red)**

In `crates/master/tests/cli.rs`, append at the bottom (and add a `tempfile` use if not already present):

```rust
use std::io::Write as _;
use tempfile::NamedTempFile;

fn write_tmp_config(body: &str) -> NamedTempFile {
    let mut f = NamedTempFile::new().expect("tmp file");
    f.write_all(body.as_bytes()).expect("write");
    f
}

const MINIMAL_CONFIG: &str = r#"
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
"#;

#[test]
fn status_prints_yaml_and_exits_0() {
    let f = write_tmp_config(MINIMAL_CONFIG);
    let out = Command::new(bin())
        .args(["--config", f.path().to_str().unwrap(), "status"])
        .output()
        .unwrap();
    assert!(out.status.success(), "expected exit 0, got {:?}; stderr={}", out.status,
        String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("worker-01"), "stdout did not contain worker-01: {stdout}");
    assert!(stdout.contains("rabbitmq_url"), "stdout did not look like YAML: {stdout}");
}

#[test]
fn status_missing_file_exits_2() {
    let path = "/tmp/overmind-status-missing-9b8c-1234.yaml";
    let out = Command::new(bin())
        .args(["--config", path, "status"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "expected exit 2, got {:?}", out.status);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains(path), "stderr should mention path, got: {stderr}");
    assert!(stderr.contains("failed to read") || stderr.contains("No such file"),
        "stderr should describe the io error, got: {stderr}");
}

#[test]
fn status_malformed_yaml_exits_2() {
    let f = write_tmp_config("not: valid: yaml::\n  - [oops");
    let out = Command::new(bin())
        .args(["--config", f.path().to_str().unwrap(), "status"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("failed to parse"), "stderr should describe parse error, got: {stderr}");
}

#[test]
fn help_mentions_config() {
    let out = Command::new(bin()).arg("--help").output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("--config"), "--help should list --config, got: {stdout}");
}
```

- [ ] **Step 2: Run the new tests — expected FAIL**

Run: `cargo test -p overmind --test cli status_`  and  `cargo test -p overmind --test cli help_mentions_config`
Expected: all four fail (clap rejects `--config` since the flag isn't declared yet, and there is no `status` subcommand).

- [ ] **Step 3: Commit the red**

```bash
git add crates/master/tests/cli.rs
git commit -m "Slice 3: failing CLI tests for status + --config (TDD red)"
```

- [ ] **Step 4: Add the `--config` global flag and `Status` variant**

Replace the `Cli` and `Commands` definitions in `crates/master/src/main.rs`:

```rust
#[derive(Debug, Parser)]
#[command(
    name = "overmind",
    version,
    about = "Overmind master CLI",
    long_about = None,
    disable_help_subcommand = true
)]
struct Cli {
    /// Path to the master config file
    #[arg(
        long,
        value_name = "PATH",
        default_value = overmind::config::DEFAULT_CONFIG_PATH,
        global = true,
    )]
    config: std::path::PathBuf,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Run the master daemon (Slice 1 stub: idle until SIGTERM)
    Master,
    /// Load and validate the config, then print it as YAML
    Status,
    /// Publish a test job to the named worker and wait for the reply
    SubmitTestJob {
        /// Worker id, must be present in the config's workers[]
        #[arg(value_name = "worker-id")]
        worker_id: String,
    },
}
```

Update the `match cli.command` arms in `main` to route `Status` and to pass `cli.config` into existing arms (it will be ignored by `Master` for now):

```rust
    match cli.command {
        None => {
            let mut cmd = Cli::command();
            cmd.print_help().ok();
            println!();
            ExitCode::SUCCESS
        }
        Some(Commands::Master) => run_master(),
        Some(Commands::Status) => run_status(&cli.config),
        Some(Commands::SubmitTestJob { worker_id }) => run_submit_test_job(&worker_id),
    }
```

Add the `run_status` function right after `run_master`:

```rust
fn run_status(path: &std::path::Path) -> ExitCode {
    let cfg = match overmind::config::load_from_path(path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    match serde_yml::to_string(&cfg) {
        Ok(s) => {
            print!("{s}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            let _ = writeln!(io::stderr(), "error: failed to serialize config: {e}");
            ExitCode::from(2)
        }
    }
}
```

- [ ] **Step 5: Run the CLI tests — expected PASS**

Run: `cargo test -p overmind --test cli`
Expected: every CLI test passes. The previously-failing `status_*` and `help_mentions_config` tests now pass; the original Slice 2 tests still pass because `--config` is global and has a default value.

- [ ] **Step 6: Commit the green**

```bash
git add crates/master/src/main.rs
git commit -m "Slice 3: global --config flag + status subcommand"
```

---

## Task 13: `submit-test-job` consumes the config; remove env-var override

**Files:**
- Modify: `crates/master/src/submit.rs`
- Modify: `crates/master/src/main.rs`
- Modify: `crates/master/tests/cli.rs`

This task implements spec §8 in full and addresses the Codex high-severity finding by removing `OVERMIND_RABBITMQ_URL` from the master path. **Refinement to spec §4 file-responsibilities row:** the new signature is `submit_test_job(cfg: &MasterConfig, worker_id: &str, config_path: &Path)`, three arguments rather than the two shown in the spec — the path threads through so the unknown/disabled error messages in §8 can name the file. Note this deviation in the PR description.

- [ ] **Step 1: Add failing CLI tests for the new behavior (TDD red)**

In `crates/master/tests/cli.rs`, append:

```rust
use std::time::Instant;

#[test]
fn submit_test_job_unknown_worker_id_exits_1_fast() {
    let f = write_tmp_config(MINIMAL_CONFIG);
    let start = Instant::now();
    let out = Command::new(bin())
        .args(["--config", f.path().to_str().unwrap(), "submit-test-job", "ghost"])
        .output()
        .unwrap();
    let elapsed = start.elapsed();
    assert_eq!(out.status.code(), Some(1), "expected exit 1, got {:?}; stderr={}",
        out.status, String::from_utf8_lossy(&out.stderr));
    assert!(elapsed.as_secs_f64() < 1.0,
        "expected fast-fail under 1s (no AMQP attempt), took {:?}", elapsed);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("unknown worker-id 'ghost'"),
        "stderr should name the missing worker, got: {stderr}");
    assert!(stderr.contains(f.path().to_str().unwrap()),
        "stderr should name the config path, got: {stderr}");
}

#[test]
fn submit_test_job_disabled_worker_exits_1_fast() {
    let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
workers:
  - id: ghost
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: false
"#;
    let f = write_tmp_config(body);
    let start = Instant::now();
    let out = Command::new(bin())
        .args(["--config", f.path().to_str().unwrap(), "submit-test-job", "ghost"])
        .output()
        .unwrap();
    let elapsed = start.elapsed();
    assert_eq!(out.status.code(), Some(1));
    assert!(elapsed.as_secs_f64() < 1.0,
        "expected fast-fail under 1s (no AMQP attempt), took {:?}", elapsed);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("worker 'ghost' is disabled"),
        "stderr should report the disabled worker, got: {stderr}");
}

#[test]
fn submit_test_job_ignores_rabbitmq_env_var() {
    // Regression test for the silent-divergence failure mode that drove
    // the env-override removal. The config points at a port nothing is
    // listening on; the env var points at a poison URL. The connect
    // attempt MUST target the config URL.
    let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://127.0.0.1:1"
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
"#;
    let f = write_tmp_config(body);
    let out = Command::new(bin())
        .env("OVERMIND_RABBITMQ_URL", "amqp://poison-broker-must-not-be-used:5672")
        .args(["--config", f.path().to_str().unwrap(), "submit-test-job", "worker-01"])
        .output()
        .unwrap();
    assert_ne!(out.status.code(), Some(0));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("127.0.0.1:1"),
        "stderr should reveal the config URL was used, got: {stderr}");
    assert!(!stderr.contains("poison-broker-must-not-be-used"),
        "stderr leaked the env var URL — env override is still active: {stderr}");
}
```

- [ ] **Step 2: Run the new tests — expected FAIL**

Run: `cargo test -p overmind --test cli submit_test_job_unknown_worker_id_exits_1_fast submit_test_job_disabled_worker_exits_1_fast submit_test_job_ignores_rabbitmq_env_var`
Expected: all three fail. The first two fail because `submit-test-job` still uses Slice 2's hardcoded path. The third may either succeed-by-accident (if Slice 2's env-or-default happens to favor `amqp://127.0.0.1:1` because there's no env set in the test — but we ARE setting it) or fail differently. Either way, the assertion that the poison URL doesn't appear in stderr will fail until the env path is removed.

- [ ] **Step 3: Commit the red**

```bash
git add crates/master/tests/cli.rs
git commit -m "Slice 3: failing CLI tests for config-driven submit + env-override regression (TDD red)"
```

- [ ] **Step 4: Update `submit.rs` to take `&MasterConfig` + `worker_id` + `config_path`**

In `crates/master/src/submit.rs`, modify the imports near the top (replace the existing `use crate::amqp::...` block):

```rust
use crate::amqp::{
    channel_has_unroutable_returns, declare_reply_queue, publish_job_mandatory, AmqpClient,
};
use crate::config::MasterConfig;
use crate::protocol::{Job, JobResult, JobStatus};
```

Note that the imports of `resolve_amqp_url` and `AMQP_URL_ENV` are gone — that's intentional.

Replace the public `submit_test_job` signature and body:

```rust
/// Master-side flow. Returns the ExitCode that `main()` should
/// propagate. `config_path` is included in unknown/disabled error
/// messages so stderr names the file at fault.
pub async fn submit_test_job(
    cfg: &MasterConfig,
    worker_id: &str,
    config_path: &std::path::Path,
) -> ExitCode {
    // Pre-AMQP fast-fail: unknown / disabled worker → exit 1 without any
    // broker connection. Spec §8 step 3.
    let worker = match cfg.find_worker(worker_id) {
        None => {
            tracing::error!(
                "unknown worker-id '{worker_id}' in {}",
                config_path.display()
            );
            return ExitCode::from(1);
        }
        Some(w) => w,
    };
    if !worker.enabled {
        tracing::error!(
            "worker '{worker_id}' is disabled in {}",
            config_path.display()
        );
        return ExitCode::from(1);
    }

    let amqp_url = cfg.master.rabbitmq_url.clone();
    match submit_test_job_inner(worker_id, &amqp_url).await {
        Ok(code) => code,
        Err(e) => {
            tracing::error!("submit failed: {e:#}");
            ExitCode::from(1)
        }
    }
}
```

Update `submit_test_job_inner` to take the resolved URL as a parameter instead of consulting the env var. Replace its signature and the first few lines:

```rust
async fn submit_test_job_inner(worker_id: &str, amqp_url: &str) -> Result<ExitCode> {
    let start = Instant::now();
    let job_id = Uuid::new_v4().to_string();

    let cmd = effective_cmd(std::env::var(TEST_CMD_ENV).ok().as_deref())
        .map_err(|e| anyhow::anyhow!(e))?;

    let client = AmqpClient::connect(amqp_url).await?;
```

The rest of `submit_test_job_inner` (publish, consume, reply handling) is unchanged.

- [ ] **Step 5: Update `main.rs` to load config and call the new signature**

In `crates/master/src/main.rs`, replace `run_submit_test_job`:

```rust
fn run_submit_test_job(config_path: &std::path::Path, worker_id: &str) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    init_tracing();
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    rt.block_on(overmind::submit::submit_test_job(&cfg, worker_id, config_path))
}
```

Update the dispatch arm in `main`:

```rust
        Some(Commands::SubmitTestJob { worker_id }) => {
            run_submit_test_job(&cli.config, &worker_id)
        }
```

- [ ] **Step 6: Run the targeted tests — expected PASS**

Run: `cargo test -p overmind --test cli submit_test_job_unknown_worker_id_exits_1_fast submit_test_job_disabled_worker_exits_1_fast submit_test_job_ignores_rabbitmq_env_var`
Expected: all three pass.

Then run the full master test suite to make sure nothing else regressed:

Run: `cargo test -p overmind`
Expected: every test passes. The `submit_test_job_without_worker_id_exits_two` and `submit_test_job_with_extra_arg_exits_two` tests still pass — clap rejects bad args before any config load.

- [ ] **Step 7: Commit the green**

```bash
git add crates/master/src/submit.rs crates/master/src/main.rs
git commit -m "Slice 3: submit-test-job loads config + drops master-side OVERMIND_RABBITMQ_URL"
```

---

## Task 14: Worker daemon — rename `--rabbitmq-url` to `--master-amqp`

**Files:**
- Modify: `crates/worker/src/main.rs`

- [ ] **Step 1: Rename the flag**

In `crates/worker/src/main.rs`, replace the `Cli` struct:

```rust
#[derive(Debug, Parser)]
#[command(
    name = "overmind-worker",
    version,
    about = "Overmind worker daemon (Slice 2)",
    disable_help_subcommand = true
)]
struct Cli {
    /// Stable worker id, e.g. `worker-01`. Determines the AMQP queue
    /// name the worker consumes from.
    #[arg(long, value_name = "ID")]
    id: String,

    /// Master broker URL (AMQP). Falls back to the
    /// `OVERMIND_RABBITMQ_URL` env var, then to `amqp://localhost:5672`.
    #[arg(long = "master-amqp", value_name = "URL")]
    master_amqp: Option<String>,
}
```

Update the body of `async_main` to read the renamed field:

```rust
async fn async_main(cli: Cli) -> ExitCode {
    let amqp_url = if let Some(u) = cli.master_amqp {
        u
    } else if let Ok(env_u) = std::env::var(overmind::amqp::AMQP_URL_ENV) {
        overmind::amqp::resolve_amqp_url(Some(&env_u))
    } else {
        overmind::amqp::DEFAULT_AMQP_URL.to_string()
    };

    match runtime::WorkerRuntime::run(&cli.id, &amqp_url).await {
        Ok(()) => ExitCode::from(0),
        Err(e) => {
            tracing::error!("worker exited with error: {e:#}");
            ExitCode::from(1)
        }
    }
}
```

- [ ] **Step 2: Build the worker**

Run: `cargo build -p overmind-worker`
Expected: compiles cleanly.

- [ ] **Step 3: Sanity-check `--help` shows the new flag**

Run: `cargo run -p overmind-worker -- --help 2>&1 | head -20`
Expected: help output mentions `--master-amqp` and no longer mentions `--rabbitmq-url`.

- [ ] **Step 4: Run the full workspace test suite**

Run: `cargo test --workspace`
Expected: every test passes.

- [ ] **Step 5: Commit**

```bash
git add crates/worker/src/main.rs
git commit -m "Slice 3: worker daemon — rename --rabbitmq-url to --master-amqp"
```

---

## Task 15: `docs/examples/config.minimal.yaml`

**Files:**
- Create: `docs/examples/config.minimal.yaml`

- [ ] **Step 1: Verify the parent directory exists or needs to be created**

Run: `ls docs/examples 2>/dev/null || mkdir -p docs/examples`
Expected: the directory now exists.

- [ ] **Step 2: Write the file**

Create `docs/examples/config.minimal.yaml` with contents matching spec §11 exactly:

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

- [ ] **Step 3: Confirm the example parses against the real loader**

Run: `cargo run -p overmind -- --config docs/examples/config.minimal.yaml status`
Expected: exit 0; stdout prints the YAML-serialized config.

- [ ] **Step 4: Commit**

```bash
git add docs/examples/config.minimal.yaml
git commit -m "Slice 3: docs/examples/config.minimal.yaml (Phase 1 minimum)"
```

---

## Task 16: Update `scripts/test/smoke.sh` to drive the live ping with a tmp config

**Files:**
- Modify: `scripts/test/smoke.sh`

The current `live_ping()` function picks a random `worker_id` and submits to it. Slice 3 requires that the worker-id be present in the config the master loads. Update `live_ping()` to write a temp config file naming the chosen worker_id, run `overmind status` against it as the new positive smoke step, and then run `submit-test-job` with the same `--config`.

- [ ] **Step 1: Edit `live_ping` to write a temp config and pass `--config` throughout**

In `scripts/test/smoke.sh`, replace the entire `live_ping()` function:

```bash
live_ping() {
  local worker_id worker_log stdout_file stderr_file config_file
  local worker_pid=""
  local exit_code=0
  worker_id="smoke-ping-$$-$(date +%s)"
  worker_log="$(mktemp -t overmind-smoke-worker.XXXXXX)"
  stdout_file="$(mktemp -t overmind-smoke-out.XXXXXX)"
  stderr_file="$(mktemp -t overmind-smoke-err.XXXXXX)"
  config_file="$(mktemp -t overmind-smoke-config.XXXXXX.yaml)"

  cat >"$config_file" <<EOF
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
workers:
  - id: ${worker_id}
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
EOF
  # The 'overmind' user has to read this file from its own process.
  chmod a+r "$config_file"

  # Positive smoke check: status loads + validates the temp config.
  if ! sudo -u overmind /usr/local/bin/overmind --config "$config_file" status >/dev/null 2>"$stderr_file"; then
    printf 'live_ping: status failed against tmp config\n--- stderr ---\n' >&2
    cat "$stderr_file" >&2
    rm -f "$worker_log" "$stdout_file" "$stderr_file" "$config_file"
    return 1
  fi

  # shellcheck disable=SC2024
  sudo -u overmind /usr/local/bin/overmind-worker --id "$worker_id" \
    >"$worker_log" 2>&1 &
  worker_pid=$!

  local end=$((SECONDS + 10))
  while (( SECONDS < end )); do
    if rabbitmqctl list_consumers 2>/dev/null \
        | awk '{print $1}' | grep -qx "test.jobs.${worker_id}"; then
      break
    fi
    sleep 0.2
  done

  if ! rabbitmqctl list_consumers 2>/dev/null \
      | awk '{print $1}' | grep -qx "test.jobs.${worker_id}"; then
    printf 'live_ping: worker never registered as consumer within 10s\n--- worker log ---\n' >&2
    cat "$worker_log" >&2
    exit_code=1
  else
    set +e
    # shellcheck disable=SC2024
    sudo -u overmind /usr/local/bin/overmind --config "$config_file" submit-test-job "$worker_id" \
      >"$stdout_file" 2>"$stderr_file"
    exit_code=$?
    set -e

    if (( exit_code != 0 )); then
      printf 'live_ping: submit-test-job exit=%d\n--- master stderr ---\n' "$exit_code" >&2
      cat "$stderr_file" >&2
      printf '\n--- worker log ---\n' >&2
      cat "$worker_log" >&2
    elif ! grep -Eq "done exit=0" "$stderr_file"; then
      printf 'live_ping: submit succeeded but master stderr missing "done exit=0"\n' >&2
      cat "$stderr_file" >&2
      exit_code=1
    fi
  fi

  if [[ -n "$worker_pid" ]] && kill -0 "$worker_pid" 2>/dev/null; then
    kill "$worker_pid" 2>/dev/null || true
    wait "$worker_pid" 2>/dev/null || true
  fi
  if command -v rabbitmqctl >/dev/null 2>&1; then
    rabbitmqctl delete_queue "test.jobs.${worker_id}" >/dev/null 2>&1 || true
  fi
  rm -f "$worker_log" "$stdout_file" "$stderr_file" "$config_file"

  return "$exit_code"
}
```

The single `check "live ping (overmind round-trip)" 'live_ping'` line at the bottom is unchanged.

- [ ] **Step 2: Shellcheck**

Run: `shellcheck scripts/test/smoke.sh`
Expected: no errors (warnings already suppressed inline in the file are fine).

- [ ] **Step 3: Commit**

```bash
git add scripts/test/smoke.sh
git commit -m "Slice 3: smoke.sh writes tmp config + drives live ping via --config"
```

Note: smoke.sh is operator-run on a real installed host (per spec §13.5); it isn't exercised by `cargo test`. A real-host run is recommended after install before merging.

---

## Task 17: Update `scripts/test/e2e_tracer.sh` — per-case configs + new Case 4

**Files:**
- Modify: `scripts/test/e2e_tracer.sh`

Each existing case needs to write its own temp config naming the chosen worker_id, and we append Case 4 for the unknown-worker fast-fail.

- [ ] **Step 1: Add a helper to write a temp config for a given worker-id**

In `scripts/test/e2e_tracer.sh`, in the `# ===== Helpers =====` block, append:

```bash
# Write a temp config naming a single worker, return its path.
write_case_config() {
  local worker_id=$1 path
  path="$WORK_DIR/$(basename "$worker_id").config.yaml"
  cat >"$path" <<EOF
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
workers:
  - id: ${worker_id}
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
EOF
  printf '%s' "$path"
}

# Write a temp config that contains a placeholder worker but NOT the
# given id — used by Case 4 to prove fast-fail when an id is absent.
write_case_config_without() {
  local missing_id=$1 path placeholder
  placeholder="present-${missing_id}"
  path="$WORK_DIR/no-${missing_id}.config.yaml"
  cat >"$path" <<EOF
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
workers:
  - id: ${placeholder}
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
EOF
  printf '%s' "$path"
}
```

- [ ] **Step 2: Update `run_submit` to forward extra args after a `--` shift, then wire each case's config**

The existing `run_submit` already forwards extra args via `"$@"`. We just need each case to add `--config <path>` either to the wrapper call or by exporting `OVERMIND_CONFIG`. Since spec §10 says we do NOT support `OVERMIND_CONFIG`, pass `--config` explicitly.

Modify `run_submit` to accept a config path as a leading arg:

Replace the existing `run_submit` with:

```bash
run_submit() {
  local config=$1 worker_id=$2 stdout_file=$3 stderr_file=$4
  shift 4
  "$overmind_bin" --config "$config" submit-test-job "$worker_id" "$@" >"$stdout_file" 2>"$stderr_file"
}
```

- [ ] **Step 3: Update Case 1 to use a written config**

Inside the `# ===== Case 1: happy path =====` block, after `case1_pid=$(start_worker "$case1_id" "$case1_worker_log")`, add the config write and update the `run_submit` call:

```bash
case1_config=$(write_case_config "$case1_id")
```

Change:

```bash
run_submit "$case1_id" "$case1_master_stdout" "$case1_master_stderr"
```

to:

```bash
run_submit "$case1_config" "$case1_id" "$case1_master_stdout" "$case1_master_stderr"
```

- [ ] **Step 4: Update Case 2 (unroutable) to use a written config**

The Slice 2 semantics — submit to a worker id with no live queue → master detects unroutable via `mandatory=true` → exit 1 within ~2s — must be preserved. The worker id MUST be in the config (otherwise the new fast-fail path triggers instead, which is Case 4's territory).

Inside the `# ===== Case 2: unroutable =====` block, add the config write before the submit and update the call:

```bash
case2_config=$(write_case_config "$case2_id")
```

Change:

```bash
run_submit "$case2_id" "$case2_stdout" "$case2_stderr"
```

to:

```bash
run_submit "$case2_config" "$case2_id" "$case2_stdout" "$case2_stderr"
```

The rest of Case 2 (the duration ≤ 3s check, the `grep -Eq "unroutable"` check) is unchanged — the broker-bounce path is still exercised.

- [ ] **Step 5: Update Case 3 (worker killed mid-job) to use a written config**

Inside the `# ===== Case 3: worker killed mid-job =====` block, after `case3_pid=$(start_worker "$case3_id" "$case3_worker_log")`, add:

```bash
case3_config=$(write_case_config "$case3_id")
```

Change:

```bash
OVERMIND_TEST_CMD='["sleep","10"]' run_submit "$case3_id" "$case3_master_stdout" "$case3_master_stderr" &
```

to:

```bash
OVERMIND_TEST_CMD='["sleep","10"]' run_submit "$case3_config" "$case3_id" "$case3_master_stdout" "$case3_master_stderr" &
```

- [ ] **Step 6: Append Case 4 — unknown-worker fast-fail**

After the existing `ok "case 3 passed ..."` line and before `log "all cases passed"`, insert:

```bash
# ===== Case 4: unknown worker-id fast-fails before AMQP =====
log "case 4: unknown worker-id fast-fail"
case4_missing_id="worker-e2e-ghost-${SUITE_RAND}"
case4_config=$(write_case_config_without "$case4_missing_id")
case4_stderr="$WORK_DIR/case4-master.stderr"
case4_stdout="$WORK_DIR/case4-master.stdout"
case4_start=$SECONDS
set +e
run_submit "$case4_config" "$case4_missing_id" "$case4_stdout" "$case4_stderr"
case4_exit=$?
set -e
case4_dur=$((SECONDS - case4_start))

[[ "$case4_exit" -eq 1 ]] || fail "case 4: expected exit 1, got ${case4_exit}"
# $SECONDS has 1-second resolution; the new code path completes in
# under a second wall-clock, so 0 or 1 here is correct.
(( case4_dur <= 2 )) || fail "case 4: took ${case4_dur}s (expected ≤ 2 s)"
grep -Eq "unknown worker-id" "$case4_stderr" \
  || fail "case 4: master stderr missing 'unknown worker-id'. got:
$(cat "$case4_stderr")"
ok "case 4 passed (${case4_dur}s, exit=${case4_exit})"
```

- [ ] **Step 7: Shellcheck**

Run: `shellcheck scripts/test/e2e_tracer.sh`
Expected: no errors.

- [ ] **Step 8: Commit**

```bash
git add scripts/test/e2e_tracer.sh
git commit -m "Slice 3: e2e_tracer.sh — per-case tmp configs + Case 4 unknown-worker fast-fail"
```

Note: e2e_tracer.sh is opt-in via `OVERMIND_E2E=1`; it isn't exercised in CI. A real-host run with `OVERMIND_E2E=1 scripts/test/e2e_tracer.sh` is recommended after install before merging.

---

## Task 18: Workspace verification, push, open PR

**Files:** none modified — verification and PR.

- [ ] **Step 1: Run the full workspace build**

Run: `cargo build --workspace`
Expected: clean build.

- [ ] **Step 2: Run the full workspace test suite**

Run: `cargo test --workspace`
Expected: every test passes (master unit + integration + worker, plus the new config and CLI tests added in this slice).

- [ ] **Step 3: Run cargo clippy if the repo uses it**

Run: `cargo clippy --workspace --all-targets -- -D warnings` if `.github/workflows/` references clippy; otherwise skip.

- [ ] **Step 4: Final review — read the diff against `main`**

Run: `git diff --stat main..HEAD`
Expected: changes confined to the file map at the top of this plan; no stray files.

- [ ] **Step 5: Push the branch**

Run: `git push -u origin slice-3/yaml-config`

- [ ] **Step 6: Open the PR**

Run:

```bash
gh pr create --title "Slice 3: YAML config loader (master + workers, PRD §15.1 subset)" --body "$(cat <<'EOF'
## Summary
- Adds `crates/master/src/config.rs` — typed `MasterConfig` loader for PRD §15.1's `master` + `workers` sections (strict `deny_unknown_fields`, post-deserialize validation, path-aware error display).
- Migrates the master CLI to clap v4 derive. New global `--config <path>` flag (default `/etc/overmind/config.yaml`) and new `overmind status` subcommand that loads + validates + prints the config.
- `overmind submit-test-job <worker-id>` resolves the worker from the config before any AMQP connection; unknown / disabled ids fast-fail with exit 1.
- Removes the master-side `OVERMIND_RABBITMQ_URL` env-var override (Codex high-severity finding — would let `status` and `submit-test-job` route to different brokers). Worker daemon retains the env fallback per spec D11.
- Worker daemon: `--rabbitmq-url` → `--master-amqp`.
- `docs/examples/config.minimal.yaml` covers Phase 1.
- `scripts/test/smoke.sh` and `scripts/test/e2e_tracer.sh` updated to drive the flow with hermetic per-case temp configs. New e2e Case 4 (unknown worker → fast-fail before AMQP).

Spec: `docs/superpowers/specs/2026-05-13-phase-1-slice-3-yaml-config.md`
Plan: `docs/superpowers/plans/2026-05-13-phase-1-slice-3-yaml-config.md`

Refinement to spec §4: `submit_test_job` takes three args (`cfg, worker_id, config_path`) rather than the two shown in the spec — the path threads through so the unknown/disabled error messages name the file.

Closes #3.

## Test plan
- [ ] `cargo build --workspace`
- [ ] `cargo test --workspace`
- [ ] Real-host smoke: install on a Slice-1 host, run `scripts/test/smoke.sh`
- [ ] Real-host e2e: `OVERMIND_E2E=1 scripts/test/e2e_tracer.sh`
- [ ] Manual: `overmind --config docs/examples/config.minimal.yaml status` round-trips the example

🤖 Generated with [Claude Code](https://claude.com/claude-code)
EOF
)"
```

- [ ] **Step 7: Return the PR URL**

Capture the URL `gh pr create` prints and share it with the reviewer.

---

## Out of scope for this slice (handoff notes)

- **Slice 4** — SSH bootstrap: will eliminate the manual `--master-amqp` / `OVERMIND_RABBITMQ_URL` mechanism on workers by pushing the master URL during onboarding.
- **Slice 6** — Master daemon will start consuming `--config` for its own state (currently `overmind master` accepts the flag and ignores it).
- **Slice 7** — `lane_resources`, `max_lanes` lifecycle. The schema currently rejects `lane_resources`; relax to `Option<LaneResources>` at that time.
- **Later phases** — `accounts`, `projects`, `policies`, `notifications` top-level sections; secrets.env loader; hot-reload (SIGHUP).
