# Phase 1 / Slice 4 — SSH-based Idempotent Worker Bootstrap Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build `overmind bootstrap-worker <id>` — a master CLI subcommand that loads the Slice 3 config, looks up the named worker, and SSHes to an Ubuntu worker host to run an idempotent remote bootstrap (UID/GID check, apt, docker group, `/var/overmind/` layout, `overmind-worker` binary, systemd unit, daemon-reload / enable / start). Re-running on an already-correct host is a no-op that does not restart the worker service.

**Architecture:** A new `bootstrap` module in `crates/master` exposes `run_bootstrap`, `render_unit_template`, `resolve_ssh_identity`, and `BootstrapError`. The master CLI gains a `bootstrap-worker <worker-id>` subcommand with an `--ssh-identity <PATH>` flag. The systemd unit body lives in exactly one place — the vendored `systemd/overmind-worker.service` file — which the master `include_str!`s at compile time, renders (substitutes `__OVERMIND_WORKER_ID__` and `__OVERMIND_MASTER_AMQP__`, percent-escapes `%` → `%%` in the AMQP URL), and `scp`s to the worker. The vendored bash payload `scripts/worker-bootstrap.sh` is a step-based idempotent installer modeled on `install.sh`; it never re-renders the unit — only installs the pre-rendered file the master sent. A non-opt-in Rust integration test (`script_does_not_embed_systemd_unit`) keeps it that way.

**Tech Stack:** Rust 2021, tokio (current-thread runtime for the bootstrap path), clap v4 (derive), `serde_yml`, `sha2 = "0.10"` (new workspace dep), `tempfile = "3"` (promoted from dev-dep to runtime), system `ssh` and `scp` invoked via `tokio::process::Command`, bash for the remote payload, `docker compose` for the opt-in e2e harness.

**Spec:** `docs/superpowers/specs/2026-05-13-phase-1-slice-4-ssh-worker-bootstrap.md`

---

## Working assumptions for the implementer

- Branch: create a new branch off `main` named `slice-4/ssh-worker-bootstrap`. Each task ends in a commit on this branch.
- TDD style follows Slice 2/3: red commits compile but their tests fail at runtime. Red commit messages include `(TDD red)`; the matching green commit drops the tag.
- Wherever a step says `cargo test -p overmind <filter>`, restrict the test selection so the rest of the workspace's tests aren't re-run on each iteration. Run `cargo test --workspace` only at task boundaries.
- Wherever a step says `Run:` followed by a command, run it from the repo root unless otherwise specified.
- The implementation plan deliberately exercises **no real SSH** at the Rust unit/integration test layer (Tasks 5–12). The SSH/scp orchestration in Task 12 is verified by `cargo build` + `cargo clippy` + the opt-in e2e (Tasks 14–16). This is intentional and matches spec §13: hermetic Rust tests fast-fail before the SSH attempt, and the SSH-real path lives in `scripts/test/bootstrap_e2e.sh`.

---

## File map

**Create:**
- `systemd/overmind-worker.service` — vendored unit template (Task 2)
- `crates/master/src/bootstrap.rs` — module: types, helpers, orchestrator (Tasks 3–12)
- `crates/master/tests/bootstrap.rs` — integration tests for `resolve_ssh_identity` and the drift guard (Tasks 7–9)
- `crates/master/tests/fixtures/overmind-worker.rendered` — golden fixture for the unit-template round-trip test (Task 5)
- `scripts/worker-bootstrap.sh` — remote bash payload (Tasks 9, 13)
- `scripts/test/bootstrap_e2e.sh` — opt-in `OVERMIND_BOOTSTRAP_E2E=1` end-to-end harness (Tasks 14–16)
- `scripts/test/bootstrap_e2e.compose.yaml` — docker-compose for the disposable Ubuntu worker (Task 14)

**Modify:**
- `Cargo.toml` — workspace deps: add `sha2`, promote `tempfile` (Task 1)
- `crates/master/Cargo.toml` — runtime deps: add `sha2`, `tempfile`; remove `tempfile` from dev-deps (Task 1)
- `crates/master/src/lib.rs` — add `pub mod bootstrap;` (Task 3)
- `crates/master/src/main.rs` — add `Commands::BootstrapWorker { worker_id, ssh_identity }` and dispatch (Task 10)
- `crates/master/tests/cli.rs` — five new CLI integration tests for master-side fast-fail (Task 10)

---

## Task 1: Add workspace and crate dependencies

**Files:**
- Modify: `Cargo.toml`
- Modify: `crates/master/Cargo.toml`

- [ ] **Step 1: Add `sha2` to workspace dependencies and ensure `tempfile` lives there too**

In `Cargo.toml`, insert `sha2 = "0.10"` and `tempfile = "3"` into `[workspace.dependencies]` (alphabetical). The final block should be:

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
sha2 = "0.10"
tempfile = "3"
tokio = { version = "1", features = ["full"] }
tokio-executor-trait = "2"
tokio-reactor-trait = "1"
tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter", "fmt"] }
uuid = { version = "1", features = ["v4", "serde"] }
```

- [ ] **Step 2: Add `sha2` and `tempfile` to the master crate's runtime deps; remove `tempfile` from dev-deps**

In `crates/master/Cargo.toml`, the `[dependencies]` block becomes (alphabetical; only `sha2` and `tempfile` are new):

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
sha2.workspace = true
tempfile.workspace = true
tokio.workspace = true
tokio-executor-trait.workspace = true
tokio-reactor-trait.workspace = true
tracing.workspace = true
tracing-subscriber.workspace = true
uuid.workspace = true
```

Then delete the entire `[dev-dependencies]` block — `tempfile` was the only entry there, and it now lives in `[dependencies]` (still available to tests via the same import path). The file should end with `[dependencies]` followed by no further section.

- [ ] **Step 3: Build the workspace to confirm deps resolve**

Run: `cargo build --workspace`
Expected: builds cleanly, downloads/compiles `sha2`. Existing binaries still build. No code changes yet.

- [ ] **Step 4: Run the existing test suite to confirm no regression**

Run: `cargo test --workspace`
Expected: all Slice 1/2/3 tests pass.

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml Cargo.lock crates/master/Cargo.toml
git commit -m "Slice 4: add sha2 dep + promote tempfile to runtime deps"
```

---

## Task 2: Vendor `systemd/overmind-worker.service`

**Files:**
- Create: `systemd/overmind-worker.service`

- [ ] **Step 1: Create the unit template with both placeholders**

Write the following exact text to `systemd/overmind-worker.service`:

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

The file ends with a single trailing newline.

- [ ] **Step 2: Verify it parses as valid systemd (smoke check via systemd-analyze if available; otherwise skip)**

Run: `systemd-analyze verify systemd/overmind-worker.service 2>&1 || echo "skipped (systemd-analyze not available or strict-mode complaint about ExecStart placeholder)"`

Expected: either a clean run or one of: a "command not found" line, or a warning about the `__OVERMIND_WORKER_ID__` placeholder being a non-existent binary path. This step is informational only — the placeholder is intentional and will be substituted before write.

- [ ] **Step 3: Commit**

```bash
git add systemd/overmind-worker.service
git commit -m "Slice 4: vendor systemd/overmind-worker.service template"
```

---

## Task 3: Create the `bootstrap` module skeleton with `BootstrapError` enum

**Files:**
- Modify: `crates/master/src/lib.rs`
- Create: `crates/master/src/bootstrap.rs`

- [ ] **Step 1: Add the module declaration to lib.rs**

In `crates/master/src/lib.rs`, add a new line at the bottom (preserving any existing module order):

```rust
pub mod bootstrap;
```

The full `lib.rs` after this edit should be:

```rust
pub mod amqp;
pub mod bootstrap;
pub mod config;
pub mod protocol;
pub mod submit;
```

(Order is alphabetical; the existing file already lists the other modules — only insert `pub mod bootstrap;` if it's not already there.)

- [ ] **Step 2: Create `crates/master/src/bootstrap.rs` with the `BootstrapError` enum and a `Display` impl**

Write the following content to `crates/master/src/bootstrap.rs`:

```rust
//! Master-side SSH worker bootstrap — spec §3 D1-D16.
//!
//! See `docs/superpowers/specs/2026-05-13-phase-1-slice-4-ssh-worker-bootstrap.md`.

use crate::config::WorkerOs;
use std::fmt;
use std::path::PathBuf;

/// All errors `run_bootstrap` can yield. Each variant maps to a stderr line
/// and an exit code in §12 of the spec.
#[derive(Debug)]
pub enum BootstrapError {
    UnknownWorker { id: String, config_path: PathBuf },
    DisabledWorker { id: String, config_path: PathBuf },
    NonUbuntuConfig { id: String, os: WorkerOs, config_path: PathBuf },
    SshIdentityMissing { path: PathBuf },
    SshIdentityUnreadable { path: PathBuf, source: std::io::Error },
    SshIdentityResolutionFailed { reason: String },
    MasterWorkerBinaryMissing { path: PathBuf },
    ScpFailure { exit_code: Option<i32>, stderr: String },
    SshFailure { ssh_user: String, host: String, exit_code: Option<i32>, stderr: String },
    RemoteStepFailure { worker_id: String, last_step: Option<String>, exit_code: Option<i32> },
    UnitTemplate(String),
    Io(std::io::Error),
}

impl fmt::Display for BootstrapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BootstrapError::UnknownWorker { id, config_path } => {
                write!(f, "unknown worker-id '{id}' in {}", config_path.display())
            }
            BootstrapError::DisabledWorker { id, config_path } => {
                write!(f, "worker '{id}' is disabled in {}", config_path.display())
            }
            BootstrapError::NonUbuntuConfig { id, os, config_path } => {
                write!(
                    f,
                    "worker '{id}' os={os:?}; Slice 4 supports Ubuntu only ({})",
                    config_path.display()
                )
            }
            BootstrapError::SshIdentityMissing { path } => {
                write!(f, "ssh identity '{}' missing", path.display())
            }
            BootstrapError::SshIdentityUnreadable { path, source } => {
                write!(f, "ssh identity '{}' unreadable: {source}", path.display())
            }
            BootstrapError::SshIdentityResolutionFailed { reason } => {
                write!(f, "could not resolve ssh identity: {reason}")
            }
            BootstrapError::MasterWorkerBinaryMissing { path } => {
                write!(f, "master overmind-worker binary at {} is missing", path.display())
            }
            BootstrapError::ScpFailure { exit_code, stderr } => {
                write!(f, "scp failed (exit {exit_code:?}): {}", stderr.trim_end())
            }
            BootstrapError::SshFailure { ssh_user, host, exit_code, stderr } => {
                write!(
                    f,
                    "ssh to {ssh_user}@{host} failed (exit {exit_code:?}): {}",
                    stderr.trim_end()
                )
            }
            BootstrapError::RemoteStepFailure { worker_id, last_step, exit_code } => {
                write!(
                    f,
                    "bootstrap failed for worker '{worker_id}' at step '{}': remote exit {exit_code:?}",
                    last_step.as_deref().unwrap_or("<unknown>")
                )
            }
            BootstrapError::UnitTemplate(msg) => write!(f, "unit template error: {msg}"),
            BootstrapError::Io(e) => write!(f, "io error: {e}"),
        }
    }
}

impl std::error::Error for BootstrapError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            BootstrapError::SshIdentityUnreadable { source, .. } => Some(source),
            BootstrapError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for BootstrapError {
    fn from(e: std::io::Error) -> Self {
        BootstrapError::Io(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn unknown_worker_display_names_the_id_and_path() {
        let e = BootstrapError::UnknownWorker {
            id: "ghost".into(),
            config_path: PathBuf::from("/etc/overmind/config.yaml"),
        };
        let s = format!("{e}");
        assert!(s.contains("unknown worker-id 'ghost'"), "{s}");
        assert!(s.contains("/etc/overmind/config.yaml"), "{s}");
    }

    #[test]
    fn disabled_worker_display_names_the_id_and_path() {
        let e = BootstrapError::DisabledWorker {
            id: "ghost".into(),
            config_path: PathBuf::from("/etc/overmind/config.yaml"),
        };
        let s = format!("{e}");
        assert!(s.contains("worker 'ghost' is disabled"), "{s}");
        assert!(s.contains("/etc/overmind/config.yaml"), "{s}");
    }

    #[test]
    fn non_ubuntu_display_mentions_slice_4_scope() {
        let e = BootstrapError::NonUbuntuConfig {
            id: "mac-01".into(),
            os: WorkerOs::Macos,
            config_path: PathBuf::from("/tmp/cfg.yaml"),
        };
        let s = format!("{e}");
        assert!(s.contains("Slice 4 supports Ubuntu only"), "{s}");
        assert!(s.contains("mac-01"), "{s}");
    }
}
```

- [ ] **Step 3: Run the unit tests for the new module**

Run: `cargo test -p overmind bootstrap::tests`
Expected: 3 passing tests (`unknown_worker_display_*`, `disabled_worker_display_*`, `non_ubuntu_display_*`).

- [ ] **Step 4: Run the full master test suite to confirm no regression**

Run: `cargo test -p overmind`
Expected: all existing tests still pass.

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/lib.rs crates/master/src/bootstrap.rs
git commit -m "Slice 4: bootstrap module skeleton + BootstrapError enum"
```

---

## Task 4: `render_unit_template` — failing tests (TDD red)

**Files:**
- Modify: `crates/master/src/bootstrap.rs`
- Create: `crates/master/tests/fixtures/overmind-worker.rendered`

- [ ] **Step 1: Create the golden fixture used by the round-trip test**

The fixture is the result of rendering `systemd/overmind-worker.service` with `worker_id = "worker-test"` and `master_amqp = "amqp://broker:5672"` (no `%` so the percent-escape test stays decoupled).

Write the following exact text to `crates/master/tests/fixtures/overmind-worker.rendered`:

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
ExecStart=/usr/local/bin/overmind-worker --id worker-test --master-amqp amqp://broker:5672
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

The file ends with a single trailing newline (matches the vendored template).

- [ ] **Step 2: Add the failing tests inside `bootstrap.rs`'s `#[cfg(test)] mod tests`**

Replace the existing `#[cfg(test)] mod tests { ... }` block in `crates/master/src/bootstrap.rs` with:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn unknown_worker_display_names_the_id_and_path() {
        let e = BootstrapError::UnknownWorker {
            id: "ghost".into(),
            config_path: PathBuf::from("/etc/overmind/config.yaml"),
        };
        let s = format!("{e}");
        assert!(s.contains("unknown worker-id 'ghost'"), "{s}");
        assert!(s.contains("/etc/overmind/config.yaml"), "{s}");
    }

    #[test]
    fn disabled_worker_display_names_the_id_and_path() {
        let e = BootstrapError::DisabledWorker {
            id: "ghost".into(),
            config_path: PathBuf::from("/etc/overmind/config.yaml"),
        };
        let s = format!("{e}");
        assert!(s.contains("worker 'ghost' is disabled"), "{s}");
        assert!(s.contains("/etc/overmind/config.yaml"), "{s}");
    }

    #[test]
    fn non_ubuntu_display_mentions_slice_4_scope() {
        let e = BootstrapError::NonUbuntuConfig {
            id: "mac-01".into(),
            os: WorkerOs::Macos,
            config_path: PathBuf::from("/tmp/cfg.yaml"),
        };
        let s = format!("{e}");
        assert!(s.contains("Slice 4 supports Ubuntu only"), "{s}");
        assert!(s.contains("mac-01"), "{s}");
    }

    #[test]
    fn render_unit_template_substitutes_placeholders() {
        let out = render_unit_template("worker-01", "amqp://m:5672").unwrap();
        assert!(!out.contains("__OVERMIND_WORKER_ID__"), "marker leaked: {out}");
        assert!(!out.contains("__OVERMIND_MASTER_AMQP__"), "marker leaked: {out}");
        assert!(out.contains("--id worker-01"), "missing worker id substitution: {out}");
        assert!(out.contains("--master-amqp amqp://m:5672"), "missing amqp substitution: {out}");
    }

    #[test]
    fn render_unit_template_rejects_unsubstituted_marker() {
        // We can't easily plant a synthetic template (render_unit_template uses
        // the include_str! constant), so instead we feed a template snippet
        // through the inner pure helper that does the substitution +
        // sanity-check. The helper is `render_unit_template_from(template, ...)`.
        let template = "Foo=__OVERMIND_WORKER_ID__\nBar=__OVERMIND_LEFTOVER__\n";
        let err = render_unit_template_from(template, "wid", "url").unwrap_err();
        let s = format!("{err}");
        assert!(s.contains("__OVERMIND_LEFTOVER__"), "{s}");
    }

    #[test]
    fn render_unit_template_escapes_percent_in_amqp() {
        let out = render_unit_template("worker-01", "amqp://u:p@h:5672/%2f").unwrap();
        assert!(
            out.contains("--master-amqp amqp://u:p@h:5672/%%2f"),
            "expected %%2f (systemd-escaped), got: {out}"
        );
        // No single-% followed by an alpha character should remain in the
        // ExecStart= line (catches accidental over-escape that ate %%).
        let execstart = out.lines().find(|l| l.starts_with("ExecStart=")).unwrap();
        for w in execstart.as_bytes().windows(2) {
            if w[0] == b'%' && w[1].is_ascii_alphabetic() {
                panic!("unescaped systemd specifier '%{}' in: {execstart}", w[1] as char);
            }
        }
    }

    #[test]
    fn render_unit_template_passes_through_amqp_without_percent_unchanged() {
        let out = render_unit_template("worker-01", "amqp://localhost:5672").unwrap();
        assert!(
            out.contains("--master-amqp amqp://localhost:5672"),
            "expected literal pass-through, got: {out}"
        );
    }

    #[test]
    fn render_unit_template_matches_vendored_file() {
        let want = include_str!("../tests/fixtures/overmind-worker.rendered");
        let got = render_unit_template("worker-test", "amqp://broker:5672").unwrap();
        assert_eq!(got, want, "rendered output drifted from golden fixture");
    }
}
```

- [ ] **Step 3: Run the new tests and confirm they fail to compile (red)**

Run: `cargo test -p overmind bootstrap::tests`
Expected: compilation error — `render_unit_template` and `render_unit_template_from` are not defined. This is the TDD red state.

- [ ] **Step 4: Commit the failing tests + golden fixture**

```bash
git add crates/master/src/bootstrap.rs crates/master/tests/fixtures/overmind-worker.rendered
git commit -m "Slice 4: failing tests for render_unit_template (TDD red)"
```

---

## Task 5: `render_unit_template` — implementation (TDD green)

**Files:**
- Modify: `crates/master/src/bootstrap.rs`

- [ ] **Step 1: Add the unit-template constant and the two rendering functions**

Insert the following code into `crates/master/src/bootstrap.rs` immediately after the `impl From<std::io::Error> for BootstrapError` block and before the `#[cfg(test)] mod tests` block:

```rust
/// The vendored systemd unit template (single source of truth — spec §3 D6).
const UNIT_TEMPLATE: &str = include_str!("../../../systemd/overmind-worker.service");

/// Marker tokens the template uses for substitution.
const WORKER_ID_MARKER: &str = "__OVERMIND_WORKER_ID__";
const MASTER_AMQP_MARKER: &str = "__OVERMIND_MASTER_AMQP__";

/// Render the vendored unit template. Substitutes `__OVERMIND_WORKER_ID__`
/// and `__OVERMIND_MASTER_AMQP__`, percent-escapes the AMQP URL (`%` →
/// `%%`) so systemd does not interpret encoded URL components like
/// `/%2f` as unit specifiers. Returns Err if any `__OVERMIND_*__` token
/// remains in the output.
pub fn render_unit_template(worker_id: &str, master_amqp: &str) -> Result<String, BootstrapError> {
    render_unit_template_from(UNIT_TEMPLATE, worker_id, master_amqp)
}

/// Inner helper used by the rendering function and by tests that need to
/// feed a synthetic template (to exercise the leftover-token detector).
fn render_unit_template_from(
    template: &str,
    worker_id: &str,
    master_amqp: &str,
) -> Result<String, BootstrapError> {
    let escaped_amqp = master_amqp.replace('%', "%%");
    let rendered = template
        .replace(WORKER_ID_MARKER, worker_id)
        .replace(MASTER_AMQP_MARKER, &escaped_amqp);
    if let Some(remaining) = find_overmind_marker(&rendered) {
        return Err(BootstrapError::UnitTemplate(format!(
            "unsubstituted marker '{remaining}' in rendered unit"
        )));
    }
    Ok(rendered)
}

/// Scan `text` for any remaining `__OVERMIND_*__` token. Returns the token
/// surrounding string slice if found.
fn find_overmind_marker(text: &str) -> Option<String> {
    let needle = "__OVERMIND_";
    let start = text.find(needle)?;
    let tail = &text[start..];
    // A marker ends at the next `__` after the leading `__OVERMIND_`.
    let after_prefix = &tail["__OVERMIND_".len()..];
    let end = after_prefix.find("__")?;
    Some(tail[..("__OVERMIND_".len() + end + 2)].to_string())
}
```

- [ ] **Step 2: Run the new tests and confirm they pass (green)**

Run: `cargo test -p overmind bootstrap::tests`
Expected: 8 passing tests (3 from Task 3 + 5 new render_unit_template tests).

- [ ] **Step 3: Run the full master test suite to confirm no regression**

Run: `cargo test -p overmind`
Expected: all existing tests still pass.

- [ ] **Step 4: Commit**

```bash
git add crates/master/src/bootstrap.rs
git commit -m "Slice 4: render_unit_template with %-escape + leftover-token guard"
```

---

## Task 6: `resolve_ssh_identity` — failing tests (TDD red)

**Files:**
- Create: `crates/master/tests/bootstrap.rs`

- [ ] **Step 1: Write the integration test file**

Write the following content to `crates/master/tests/bootstrap.rs`:

```rust
//! Integration tests for `bootstrap` helpers that need real filesystem
//! state. The pure-function tests live in
//! `crates/master/src/bootstrap.rs#[cfg(test)] mod tests`.

use std::io::Write as _;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use overmind::bootstrap::{resolve_ssh_identity, BootstrapError};
use tempfile::NamedTempFile;

#[test]
fn resolve_ssh_identity_uses_flag_when_set() {
    let f = NamedTempFile::new().expect("tmp");
    let path = f.path().to_path_buf();
    let got = resolve_ssh_identity(Some(&path)).expect("should resolve");
    assert_eq!(got, path);
}

#[test]
fn resolve_ssh_identity_errors_when_flag_path_missing() {
    let bogus = PathBuf::from("/tmp/overmind-slice4-no-such-file");
    // Ensure it doesn't exist.
    let _ = std::fs::remove_file(&bogus);
    let err = resolve_ssh_identity(Some(&bogus)).unwrap_err();
    match err {
        BootstrapError::SshIdentityMissing { path } => assert_eq!(path, bogus),
        other => panic!("expected SshIdentityMissing, got {other:?}"),
    }
}

#[test]
fn resolve_ssh_identity_errors_when_flag_path_unreadable() {
    let mut f = NamedTempFile::new().expect("tmp");
    writeln!(f, "fake-key").expect("write");
    let path = f.path().to_path_buf();
    // chmod 000 — root will still be able to read, so skip the assertion in
    // that case (no-op for CI but keeps the test honest on dev machines).
    let mut perms = std::fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o000);
    std::fs::set_permissions(&path, perms).expect("chmod");
    let result = resolve_ssh_identity(Some(&path));
    // Restore so the temp file can be cleaned up.
    let mut perms = std::fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o600);
    std::fs::set_permissions(&path, perms).ok();
    match result {
        Err(BootstrapError::SshIdentityUnreadable { path: p, .. }) => assert_eq!(p, path),
        // Root or capability-elevated test runner sees `Ok`; that's a
        // skip-equivalent. The other two tests already prove the happy and
        // missing-path branches.
        Ok(_) => eprintln!("note: skipping unreadable assertion (caller can read 0o000 files)"),
        Err(other) => panic!("expected SshIdentityUnreadable or Ok, got {other:?}"),
    }
}
```

- [ ] **Step 2: Run the new tests and confirm they fail to compile**

Run: `cargo test -p overmind --test bootstrap`
Expected: compilation error — `resolve_ssh_identity` is not yet exported from `bootstrap`. This is the TDD red state.

- [ ] **Step 3: Commit the failing integration tests**

```bash
git add crates/master/tests/bootstrap.rs
git commit -m "Slice 4: failing tests for resolve_ssh_identity (TDD red)"
```

---

## Task 7: `resolve_ssh_identity` — implementation (TDD green)

**Files:**
- Modify: `crates/master/src/bootstrap.rs`

- [ ] **Step 1: Add the function to bootstrap.rs**

Insert the following code into `crates/master/src/bootstrap.rs` immediately after the `find_overmind_marker` function and before the `#[cfg(test)] mod tests` block:

```rust
use std::path::Path;

/// Resolve the SSH private key path. Precedence: explicit flag > the
/// `overmind` system user's `~/.ssh/id_ed25519` (located via `getent
/// passwd overmind`). Verifies the resolved path is readable by the
/// calling process.
pub fn resolve_ssh_identity(flag: Option<&Path>) -> Result<PathBuf, BootstrapError> {
    let candidate = match flag {
        Some(p) => p.to_path_buf(),
        None => default_ssh_identity()?,
    };
    if !candidate.exists() {
        return Err(BootstrapError::SshIdentityMissing { path: candidate });
    }
    match std::fs::File::open(&candidate) {
        Ok(_) => Ok(candidate),
        Err(source) => Err(BootstrapError::SshIdentityUnreadable { path: candidate, source }),
    }
}

/// Shell out to `getent passwd overmind` to locate the home directory of
/// the `overmind` system user, then return `<home>/.ssh/id_ed25519`.
fn default_ssh_identity() -> Result<PathBuf, BootstrapError> {
    let out = std::process::Command::new("getent")
        .args(["passwd", "overmind"])
        .output()
        .map_err(|e| BootstrapError::SshIdentityResolutionFailed {
            reason: format!("getent invocation failed: {e}"),
        })?;
    if !out.status.success() {
        return Err(BootstrapError::SshIdentityResolutionFailed {
            reason: format!(
                "getent passwd overmind exited with {:?}; stderr: {}",
                out.status.code(),
                String::from_utf8_lossy(&out.stderr).trim_end()
            ),
        });
    }
    // passwd format: name:passwd:uid:gid:gecos:home:shell
    let line = String::from_utf8_lossy(&out.stdout);
    let home = line
        .split(':')
        .nth(5)
        .ok_or_else(|| BootstrapError::SshIdentityResolutionFailed {
            reason: format!("malformed passwd line: {line:?}"),
        })?
        .trim()
        .to_string();
    if home.is_empty() {
        return Err(BootstrapError::SshIdentityResolutionFailed {
            reason: format!("overmind user has empty home dir: {line:?}"),
        });
    }
    Ok(PathBuf::from(home).join(".ssh").join("id_ed25519"))
}
```

- [ ] **Step 2: Run the integration tests and confirm they pass (green)**

Run: `cargo test -p overmind --test bootstrap`
Expected: 2–3 passing tests (the unreadable test may print a skip note when run as root but should not fail; the other two pass unconditionally).

- [ ] **Step 3: Run the full master test suite**

Run: `cargo test -p overmind`
Expected: all tests pass.

- [ ] **Step 4: Commit**

```bash
git add crates/master/src/bootstrap.rs
git commit -m "Slice 4: resolve_ssh_identity (flag override + getent fallback)"
```

---

## Task 8: Drift-guard test + empty `worker-bootstrap.sh` stub

**Files:**
- Create: `scripts/worker-bootstrap.sh`
- Modify: `crates/master/tests/bootstrap.rs`

- [ ] **Step 1: Create an empty bash script stub**

Write the following content to `scripts/worker-bootstrap.sh`:

```bash
#!/usr/bin/env bash
# scripts/worker-bootstrap.sh — Slice 4 remote bootstrap payload.
# This file is piped to the worker over `ssh ... bash -s -- <args>` from
# the master. The systemd unit body lives in
# systemd/overmind-worker.service and is rendered + scp'd by the master;
# this script must never re-render it. Drift guarded by the
# script_does_not_embed_systemd_unit test in crates/master/tests/bootstrap.rs.
# Full step inventory: spec §8.
set -Eeuo pipefail
shopt -s inherit_errexit
IFS=$'\n\t'

# (Step inventory implemented in Task 13.)
exit 0
```

Make it executable:

Run: `chmod +x scripts/worker-bootstrap.sh`

- [ ] **Step 2: Add the drift-guard test to `crates/master/tests/bootstrap.rs`**

Append the following at the end of `crates/master/tests/bootstrap.rs`:

```rust
#[test]
fn script_does_not_embed_systemd_unit() {
    // The bash script must NOT contain the unit body — the master renders
    // the vendored systemd/overmind-worker.service and scp's it. A future
    // edit re-introducing a heredoc would fail this test on every
    // `cargo test`, not just under opt-in E2E.
    let script = include_str!("../../../scripts/worker-bootstrap.sh");
    let forbidden_markers = [
        "ExecStart=/usr/local/bin/overmind-worker",
        "__OVERMIND_WORKER_ID__",
        "__OVERMIND_MASTER_AMQP__",
        "WantedBy=multi-user.target",
    ];
    for marker in forbidden_markers {
        assert!(
            !script.contains(marker),
            "worker-bootstrap.sh must not embed systemd unit text; found marker '{marker}'.\n\
             The unit lives in systemd/overmind-worker.service and is rendered by the master.\n\
             See spec §3 D6, §9, §13.4."
        );
    }
}

#[test]
fn script_does_not_redirect_into_a_local_unit_file() {
    // Lexical guard against the obvious "rewrite locally" anti-pattern.
    let script = include_str!("../../../scripts/worker-bootstrap.sh");
    // A bash heredoc/redirect that writes overmind-worker.service via cat:
    let bad_patterns = ["cat > /etc/systemd/system/overmind-worker.service", "cat >overmind-worker.service"];
    for pat in bad_patterns {
        assert!(
            !script.contains(pat),
            "worker-bootstrap.sh must not render overmind-worker.service locally; \
             found '{pat}'. The master renders and scp's it (spec §3 D6)."
        );
    }
}
```

- [ ] **Step 3: Run the drift-guard tests and confirm they pass**

Run: `cargo test -p overmind --test bootstrap script_does_not_`
Expected: 2 passing tests.

- [ ] **Step 4: Commit**

```bash
git add scripts/worker-bootstrap.sh crates/master/tests/bootstrap.rs
git commit -m "Slice 4: drift-guard test + empty worker-bootstrap.sh stub"
```

---

## Task 9: CLI integration tests for master-side fast-fail (TDD red)

**Files:**
- Modify: `crates/master/tests/cli.rs`

- [ ] **Step 1: Add the five new CLI integration tests at the end of `crates/master/tests/cli.rs`**

Append the following at the bottom of the file (the existing `bin()`, `write_tmp_config`, and `MINIMAL_CONFIG` helpers are reused):

```rust
#[test]
fn bootstrap_worker_unknown_id_exits_1_fast() {
    let f = write_tmp_config(MINIMAL_CONFIG);
    let start = Instant::now();
    let out = Command::new(bin())
        .args(["--config", f.path().to_str().unwrap(), "bootstrap-worker", "ghost"])
        .output()
        .unwrap();
    let elapsed = start.elapsed();
    assert_eq!(
        out.status.code(),
        Some(1),
        "expected exit 1, got {:?}; stderr={}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        elapsed.as_secs_f64() < 1.0,
        "expected fast-fail under 1s (no SSH attempt), took {:?}",
        elapsed
    );
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("unknown worker-id 'ghost'"),
        "stderr should name the missing worker, got: {stderr}"
    );
    assert!(
        stderr.contains(f.path().to_str().unwrap()),
        "stderr should name the config path, got: {stderr}"
    );
}

#[test]
fn bootstrap_worker_disabled_exits_1_fast() {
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
        .args(["--config", f.path().to_str().unwrap(), "bootstrap-worker", "ghost"])
        .output()
        .unwrap();
    let elapsed = start.elapsed();
    assert_eq!(out.status.code(), Some(1));
    assert!(elapsed.as_secs_f64() < 1.0, "took {:?}", elapsed);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("worker 'ghost' is disabled"),
        "stderr should mark worker disabled, got: {stderr}"
    );
}

#[test]
fn bootstrap_worker_non_ubuntu_exits_1_fast() {
    let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
workers:
  - id: mac-01
    host: localhost
    ssh_user: overmind
    os: macos
    max_lanes: 1
    enabled: true
"#;
    let f = write_tmp_config(body);
    let start = Instant::now();
    let out = Command::new(bin())
        .args(["--config", f.path().to_str().unwrap(), "bootstrap-worker", "mac-01"])
        .output()
        .unwrap();
    let elapsed = start.elapsed();
    assert_eq!(out.status.code(), Some(1));
    assert!(elapsed.as_secs_f64() < 1.0, "took {:?}", elapsed);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("Slice 4 supports Ubuntu only"),
        "stderr should mention Slice 4 Ubuntu-only scope, got: {stderr}"
    );
}

#[test]
fn bootstrap_worker_missing_config_exits_2() {
    let path = "/tmp/overmind-slice4-does-not-exist.yaml";
    let _ = std::fs::remove_file(path);
    let out = Command::new(bin())
        .args(["--config", path, "bootstrap-worker", "worker-01"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains(path), "stderr should name the missing path, got: {stderr}");
}

#[test]
fn bootstrap_worker_help_mentions_ssh_identity() {
    let out = Command::new(bin())
        .args(["bootstrap-worker", "--help"])
        .output()
        .unwrap();
    assert!(out.status.success(), "expected exit 0, got {:?}", out.status);
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.contains("--ssh-identity"),
        "bootstrap-worker --help should mention --ssh-identity, got: {stdout}"
    );
}
```

- [ ] **Step 2: Run the new tests and confirm they fail to compile**

Run: `cargo test -p overmind --test cli bootstrap_worker_`
Expected: compilation error / linker error — `bootstrap-worker` is not yet a known subcommand and the binary won't recognize it. This is TDD red.

Actually clap will print "unrecognized subcommand" with exit 2, not compile-error. The tests will run but fail at the `out.status.code()` assertion. Either way it's red.

- [ ] **Step 3: Commit the failing tests**

```bash
git add crates/master/tests/cli.rs
git commit -m "Slice 4: failing CLI tests for bootstrap-worker fast-fail (TDD red)"
```

---

## Task 10: `bootstrap-worker` CLI wiring + master-side fast-fail (TDD green)

**Files:**
- Modify: `crates/master/src/main.rs`
- Modify: `crates/master/src/bootstrap.rs`

- [ ] **Step 1: Add `run_bootstrap` to `bootstrap.rs` with master-side fast-fail logic**

Insert the following code into `crates/master/src/bootstrap.rs` immediately before the `#[cfg(test)] mod tests` block (after `default_ssh_identity`):

```rust
use crate::config::{MasterConfig, WorkerEntry};
use std::process::ExitCode;

/// Path to the master-side overmind-worker binary that we scp to the
/// worker. Hardcoded for Slice 4; a future slice can make it configurable.
pub const MASTER_WORKER_BIN: &str = "/usr/local/bin/overmind-worker";

/// Master-side entry point for `overmind bootstrap-worker <id>`. Returns
/// the `ExitCode` `main()` should propagate. Master-side fast-fail (no
/// SSH attempt) for unknown / disabled / non-Ubuntu / missing-identity /
/// missing-binary. The actual SSH/scp orchestration is wired in Task 12.
pub async fn run_bootstrap(
    cfg: &MasterConfig,
    worker_id: &str,
    config_path: &Path,
    ssh_identity: Option<&Path>,
) -> ExitCode {
    match run_bootstrap_inner(cfg, worker_id, config_path, ssh_identity).await {
        Ok(code) => code,
        Err(e) => {
            tracing::error!("{e}");
            ExitCode::from(1)
        }
    }
}

async fn run_bootstrap_inner(
    cfg: &MasterConfig,
    worker_id: &str,
    config_path: &Path,
    ssh_identity: Option<&Path>,
) -> Result<ExitCode, BootstrapError> {
    let worker = match cfg.find_worker(worker_id) {
        None => {
            return Err(BootstrapError::UnknownWorker {
                id: worker_id.to_string(),
                config_path: config_path.to_path_buf(),
            });
        }
        Some(w) => w,
    };
    if !worker.enabled {
        return Err(BootstrapError::DisabledWorker {
            id: worker_id.to_string(),
            config_path: config_path.to_path_buf(),
        });
    }
    if worker.os != crate::config::WorkerOs::Ubuntu {
        return Err(BootstrapError::NonUbuntuConfig {
            id: worker_id.to_string(),
            os: worker.os,
            config_path: config_path.to_path_buf(),
        });
    }
    let _identity = resolve_ssh_identity(ssh_identity)?;
    let bin_path = PathBuf::from(MASTER_WORKER_BIN);
    if !bin_path.exists() {
        return Err(BootstrapError::MasterWorkerBinaryMissing { path: bin_path });
    }
    // SSH/scp orchestration is wired in Task 12. For now, return success
    // for the path that reaches this point so the CLI compiles and the
    // fast-fail tests assert their exit codes correctly. Operators who
    // reach this branch will see a follow-up "not yet implemented" line.
    let _ = worker;
    tracing::error!("bootstrap-worker SSH/scp orchestration is wired in Task 12 of the Slice 4 plan; this build does not yet execute remote steps");
    Ok(ExitCode::from(1))
}
```

(The fixed `WorkerEntry` import in the use-line is harmless since the helper is `cfg.find_worker(worker_id)` which returns `Option<&WorkerEntry>`. If the unused import warning fires, drop `WorkerEntry` from the `use crate::config::*` line.)

Also add `use std::path::Path;` to the top of the existing `use` block if it isn't already there from Task 7 (Step 1 of Task 7 already added it; verify).

- [ ] **Step 2: Add the new clap subcommand and dispatcher to `main.rs`**

In `crates/master/src/main.rs`, add a new variant to the `Commands` enum (after `SubmitTestJob`):

```rust
    /// Bootstrap an Ubuntu worker over SSH (idempotent). Resolves the
    /// worker from --config, scps the worker binary and rendered systemd
    /// unit, and runs scripts/worker-bootstrap.sh remotely.
    BootstrapWorker {
        /// Worker id, must be present in the config's workers[]
        #[arg(value_name = "worker-id")]
        worker_id: String,
        /// Override the SSH private key path. Default: the `overmind`
        /// system user's ~/.ssh/id_ed25519 (resolved via `getent passwd`).
        #[arg(long = "ssh-identity", value_name = "PATH")]
        ssh_identity: Option<std::path::PathBuf>,
    },
```

Add the matching dispatch arm to the `match cli.command { ... }` block (after the `SubmitTestJob` arm):

```rust
        Some(Commands::BootstrapWorker { worker_id, ssh_identity }) => {
            run_bootstrap_worker(&cli.config, &worker_id, ssh_identity.as_deref())
        }
```

Add the new top-level function at the bottom of the file (after `run_submit_test_job`):

```rust
fn run_bootstrap_worker(
    config_path: &std::path::Path,
    worker_id: &str,
    ssh_identity: Option<&std::path::Path>,
) -> ExitCode {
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
    rt.block_on(overmind::bootstrap::run_bootstrap(
        &cfg,
        worker_id,
        config_path,
        ssh_identity,
    ))
}
```

- [ ] **Step 3: Run the new CLI tests and confirm they pass (green)**

Run: `cargo test -p overmind --test cli bootstrap_worker_`
Expected: 5 passing tests (`bootstrap_worker_unknown_id_exits_1_fast`, `..._disabled_..._fast`, `..._non_ubuntu_..._fast`, `..._missing_config_exits_2`, `..._help_mentions_ssh_identity`).

- [ ] **Step 4: Run the full workspace test suite**

Run: `cargo test --workspace`
Expected: all tests pass. Older clap tests for `--help` should still find their expected substrings (`bootstrap-worker` will appear in `--help` listing but doesn't break any existing assertion).

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/main.rs crates/master/src/bootstrap.rs
git commit -m "Slice 4: bootstrap-worker CLI wiring + master-side fast-fail"
```

---

## Task 11: Verify drift-guard still green after CLI wiring

**Files:**
- (verification only — no edits)

- [ ] **Step 1: Run the drift guard explicitly**

Run: `cargo test -p overmind --test bootstrap script_does_not_`
Expected: 2 passing tests (unchanged from Task 8). The script stub is still empty so no markers appear.

- [ ] **Step 2: Run shellcheck on the script stub**

Run: `shellcheck scripts/worker-bootstrap.sh`
Expected: clean run (no warnings or errors). The stub is small enough that no exclusions are needed yet.

If `shellcheck` is not installed on the dev box, run:
`sudo apt-get install -y shellcheck`

- [ ] **Step 3: No commit needed**

This task is a verification gate. If either check fails, fix before proceeding.

---

## Task 12: SSH/scp orchestration in `run_bootstrap`

**Files:**
- Modify: `crates/master/src/bootstrap.rs`

- [ ] **Step 1: Replace the Task-10 stub with the real orchestration**

In `crates/master/src/bootstrap.rs`, replace the `run_bootstrap_inner` function (from Task 10) with the following expanded version. Keep all the fast-fail checks at the top; add the SSH/scp logic where the placeholder `tracing::error!("bootstrap-worker SSH/scp orchestration is wired in Task 12 ...")` line was.

Replace the entire `run_bootstrap_inner` function with:

```rust
async fn run_bootstrap_inner(
    cfg: &MasterConfig,
    worker_id: &str,
    config_path: &Path,
    ssh_identity: Option<&Path>,
) -> Result<ExitCode, BootstrapError> {
    let worker = match cfg.find_worker(worker_id) {
        None => {
            return Err(BootstrapError::UnknownWorker {
                id: worker_id.to_string(),
                config_path: config_path.to_path_buf(),
            });
        }
        Some(w) => w,
    };
    if !worker.enabled {
        return Err(BootstrapError::DisabledWorker {
            id: worker_id.to_string(),
            config_path: config_path.to_path_buf(),
        });
    }
    if worker.os != crate::config::WorkerOs::Ubuntu {
        return Err(BootstrapError::NonUbuntuConfig {
            id: worker_id.to_string(),
            os: worker.os,
            config_path: config_path.to_path_buf(),
        });
    }
    let identity = resolve_ssh_identity(ssh_identity)?;
    let bin_path = PathBuf::from(MASTER_WORKER_BIN);
    if !bin_path.exists() {
        return Err(BootstrapError::MasterWorkerBinaryMissing { path: bin_path });
    }

    // 1. Render the unit in memory.
    let unit_text = render_unit_template(worker_id, &cfg.master.rabbitmq_url)?;
    let unit_sha = sha256_hex(unit_text.as_bytes());

    // 2. sha256 the binary.
    let bin_bytes = std::fs::read(&bin_path)?;
    let bin_sha = sha256_hex(&bin_bytes);

    // 3. Write the rendered unit to a local temp file so scp can transfer it.
    let mut unit_tmp = tempfile::NamedTempFile::new()?;
    use std::io::Write as _;
    unit_tmp.write_all(unit_text.as_bytes())?;
    unit_tmp.flush()?;

    // 4. Compute unique remote paths.
    let pid = std::process::id();
    let now_ns = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let remote_bin_path = format!("/tmp/overmind-worker.{pid}-{now_ns}");
    let remote_unit_path = format!("/tmp/overmind-worker.service.{pid}-{now_ns}");

    // 5. scp the binary.
    scp_file(&identity, &bin_path, &worker.ssh_user, &worker.host, &remote_bin_path).await?;
    // 6. scp the rendered unit.
    scp_file(&identity, unit_tmp.path(), &worker.ssh_user, &worker.host, &remote_unit_path).await?;

    // 7. ssh + pipe the bash script with positional args.
    let script_text = include_str!("../../../scripts/worker-bootstrap.sh");
    let exit = run_remote_script(
        &identity,
        &worker.ssh_user,
        &worker.host,
        script_text,
        &[worker_id, &bin_sha, &remote_bin_path, &unit_sha, &remote_unit_path],
    )
    .await?;
    Ok(exit)
}

/// Compute `sha256(bytes)` and return its lowercase hex encoding.
fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    let mut hasher = sha2::Sha256::new();
    hasher.update(bytes);
    let out = hasher.finalize();
    let mut hex = String::with_capacity(out.len() * 2);
    for b in out.iter() {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

async fn scp_file(
    identity: &Path,
    local: &Path,
    ssh_user: &str,
    host: &str,
    remote_path: &str,
) -> Result<(), BootstrapError> {
    let mut cmd = tokio::process::Command::new("scp");
    cmd.arg("-i").arg(identity)
        .arg("-o").arg("BatchMode=yes")
        .arg("-o").arg("StrictHostKeyChecking=accept-new")
        .arg("-o").arg("ConnectTimeout=10")
        .arg(local)
        .arg(format!("{ssh_user}@{host}:{remote_path}"));
    let out = cmd.output().await?;
    if !out.status.success() {
        return Err(BootstrapError::ScpFailure {
            exit_code: out.status.code(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        });
    }
    Ok(())
}

async fn run_remote_script(
    identity: &Path,
    ssh_user: &str,
    host: &str,
    script_text: &str,
    positional: &[&str],
) -> Result<ExitCode, BootstrapError> {
    use std::process::Stdio;
    use tokio::io::{AsyncWriteExt as _, BufReader, AsyncBufReadExt as _};

    let mut cmd = tokio::process::Command::new("ssh");
    cmd.arg("-i").arg(identity)
        .arg("-o").arg("BatchMode=yes")
        .arg("-o").arg("StrictHostKeyChecking=accept-new")
        .arg("-o").arg("ConnectTimeout=10")
        .arg("-o").arg("ServerAliveInterval=30")
        .arg(format!("{ssh_user}@{host}"))
        .arg("bash").arg("-s").arg("--");
    for arg in positional {
        cmd.arg(arg);
    }
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(BootstrapError::from)?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    stdin.write_all(script_text.as_bytes()).await?;
    drop(stdin);

    // Stream stderr line-by-line to our own stderr (preserves [STEP]/[ERR]
    // markers). Capture lines to memory so we can tail-grep for the last
    // [STEP] on failure.
    let stderr = child.stderr.take().expect("piped stderr");
    let stderr_reader = BufReader::new(stderr);
    let mut lines = stderr_reader.lines();
    let mut captured = Vec::<String>::new();
    while let Some(line) = lines.next_line().await? {
        eprintln!("{line}");
        captured.push(line);
    }

    let status = child.wait().await?;
    if status.success() {
        return Ok(ExitCode::from(0));
    }
    let last_step = captured
        .iter()
        .rev()
        .find(|l| l.starts_with("[STEP] "))
        .map(|l| l.trim_start_matches("[STEP] ").to_string());
    Err(BootstrapError::RemoteStepFailure {
        worker_id: positional.first().copied().unwrap_or("?").to_string(),
        last_step,
        exit_code: status.code(),
    })
}
```

- [ ] **Step 2: Drop the now-unused `WorkerEntry` import if rustc warns**

If `cargo build` warns `unused import: WorkerEntry`, change

```rust
use crate::config::{MasterConfig, WorkerEntry};
```

to

```rust
use crate::config::MasterConfig;
```

- [ ] **Step 3: Build and lint**

Run: `cargo build -p overmind && cargo clippy -p overmind -- -D warnings`
Expected: clean build, no clippy warnings.

- [ ] **Step 4: Run the full master test suite — fast-fail tests must still pass**

Run: `cargo test -p overmind`
Expected: all tests pass. The five fast-fail CLI tests from Task 9 still exit before any SSH attempt; the new orchestration code is only reached on the happy path (which is not unit-tested per spec §13).

- [ ] **Step 5: Run the drift guard explicitly to confirm `include_str!` of the script still works without smuggling markers**

Run: `cargo test -p overmind --test bootstrap script_does_not_`
Expected: 2 passing tests.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/bootstrap.rs
git commit -m "Slice 4: SSH/scp orchestration in run_bootstrap"
```

---

## Task 13: `scripts/worker-bootstrap.sh` — full step inventory

**Files:**
- Modify: `scripts/worker-bootstrap.sh`

- [ ] **Step 1: Replace the stub with the complete 11-step payload**

Overwrite `scripts/worker-bootstrap.sh` with the following content:

```bash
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
if [[ $# -ne 5 ]]; then
  printf '[ERR] usage: worker-bootstrap.sh <worker-id> <bin-sha> <bin-tmp> <unit-sha> <unit-tmp> (got %d args)\n' "$#" >&2
  exit 2
fi
WORKER_ID="$1"
EXPECTED_BIN_SHA="$2"
REMOTE_TMP_BIN="$3"
EXPECTED_UNIT_SHA="$4"
REMOTE_TMP_UNIT="$5"

# ===== Globals =====
SUDO=""
BIN_CHANGED=0
UNIT_CHANGED=0
CURRENT_STEP="(init)"
INSTALL_BIN=/usr/local/bin/overmind-worker
INSTALL_UNIT=/etc/systemd/system/overmind-worker.service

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
  for arg_name in WORKER_ID EXPECTED_BIN_SHA REMOTE_TMP_BIN EXPECTED_UNIT_SHA REMOTE_TMP_UNIT; do
    local v="${!arg_name}"
    if [[ -z "$v" ]]; then
      log_err 0 preflight "positional arg $arg_name is empty"
      exit 1
    fi
  done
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

# ===== Step 06: install systemd unit =====
step_06_install_systemd_unit() {
  CURRENT_STEP="06 install-systemd-unit"
  log_step 6 install-systemd-unit
  if [[ ! -f "$REMOTE_TMP_UNIT" ]]; then
    log_err 6 install-systemd-unit "scp'd unit missing at $REMOTE_TMP_UNIT"
    exit 1
  fi
  local candidate_sha installed_sha
  candidate_sha=$(sha256_of "$REMOTE_TMP_UNIT")
  if [[ "$candidate_sha" != "$EXPECTED_UNIT_SHA" ]]; then
    log_err 6 install-systemd-unit "scp'd unit sha mismatch (expected=$EXPECTED_UNIT_SHA got=$candidate_sha)"
    exit 1
  fi
  installed_sha=$(sha256_or_empty "$INSTALL_UNIT")
  if [[ "$candidate_sha" == "$installed_sha" ]]; then
    log_skip 6 install-systemd-unit "unit unchanged ($installed_sha)"
  else
    $SUDO install -m 0644 -o root -g root "$REMOTE_TMP_UNIT" "$INSTALL_UNIT"
    UNIT_CHANGED=1
    log_info 6 install-systemd-unit "installed $INSTALL_UNIT"
  fi
  rm -f "$REMOTE_TMP_UNIT"
}

# ===== Step 07: daemon-reload =====
step_07_daemon_reload() {
  CURRENT_STEP="07 daemon-reload"
  log_step 7 daemon-reload
  if [[ "$UNIT_CHANGED" -eq 1 ]]; then
    $SUDO systemctl daemon-reload
    log_info 7 daemon-reload "reloaded"
  else
    log_skip 7 daemon-reload "unit unchanged"
  fi
}

# ===== Step 08: enable =====
step_08_enable() {
  CURRENT_STEP="08 enable"
  log_step 8 enable
  if $SUDO systemctl is-enabled --quiet overmind-worker.service; then
    log_skip 8 enable "already enabled"
  else
    $SUDO systemctl enable overmind-worker.service
  fi
}

# ===== Step 09: start-or-restart =====
step_09_start_or_restart() {
  CURRENT_STEP="09 start-or-restart"
  log_step 9 start-or-restart
  if [[ "$BIN_CHANGED" -eq 1 || "$UNIT_CHANGED" -eq 1 ]]; then
    $SUDO systemctl restart overmind-worker.service
    log_info 9 start-or-restart "restarted (bin_changed=$BIN_CHANGED unit_changed=$UNIT_CHANGED)"
  elif ! $SUDO systemctl is-active --quiet overmind-worker.service; then
    $SUDO systemctl start overmind-worker.service
    log_info 9 start-or-restart "started cold"
  else
    log_skip 9 start-or-restart "service already active and unchanged; not restarting"
  fi
}

# ===== Step 10: verify-active =====
step_10_verify_active() {
  CURRENT_STEP="10 verify-active"
  log_step 10 verify-active
  if ! $SUDO systemctl is-active --quiet overmind-worker.service; then
    log_err 10 verify-active "service is not active; recent journal:"
    $SUDO journalctl -u overmind-worker.service -n 20 --no-pager >&2 || true
    exit 1
  fi
}

# ===== Step 11: summary =====
step_11_summary() {
  CURRENT_STEP="11 summary"
  log_step 11 summary
  printf 'bootstrap OK worker=%s bin_changed=%d unit_changed=%d\n' "$WORKER_ID" "$BIN_CHANGED" "$UNIT_CHANGED"
}

# ===== Main =====
main() {
  step_00_preflight
  step_01_uid_check
  step_02_apt_install
  step_03_docker_group
  step_04_var_overmind_layout
  step_05_install_worker_binary
  step_06_install_systemd_unit
  step_07_daemon_reload
  step_08_enable
  step_09_start_or_restart
  step_10_verify_active
  step_11_summary
}

main "$@"
```

- [ ] **Step 2: Re-assert executability**

Run: `chmod +x scripts/worker-bootstrap.sh`

- [ ] **Step 3: Run shellcheck**

Run: `shellcheck scripts/worker-bootstrap.sh`
Expected: clean run. If it complains about `${!arg_name}` indirect expansion (SC2086 or similar), add a per-line `# shellcheck disable=SC2086` immediately above the offending line. The file-level `# shellcheck disable=SC2317` already covers unused-function false positives common in step-dispatcher style.

- [ ] **Step 4: Run the drift-guard test — it MUST still pass**

Run: `cargo test -p overmind --test bootstrap script_does_not_`
Expected: 2 passing tests. If either fails, the script has accidentally re-introduced unit markers — re-check Step 1.

- [ ] **Step 5: Run the full workspace test suite**

Run: `cargo test --workspace`
Expected: all tests pass. The drift-guard is the most likely to catch a regression here.

- [ ] **Step 6: Commit**

```bash
git add scripts/worker-bootstrap.sh
git commit -m "Slice 4: worker-bootstrap.sh — full step inventory"
```

---

## Task 14: `bootstrap_e2e.compose.yaml` + `bootstrap_e2e.sh` skeleton + Case 1

**Files:**
- Create: `scripts/test/bootstrap_e2e.compose.yaml`
- Create: `scripts/test/bootstrap_e2e.sh`

- [ ] **Step 1: Write the compose file**

Write the following content to `scripts/test/bootstrap_e2e.compose.yaml`:

```yaml
# Slice 4 e2e — disposable Ubuntu worker.
# The container runs sshd with the `overmind` user at UID/GID 1000:1000,
# sudoers NOPASSWD, and the master's public key authorized. Docker is
# shared from the host (DinD is out of scope for Phase 1).
services:
  worker:
    image: ubuntu:22.04
    container_name: overmind-slice4-worker
    privileged: false
    init: true
    networks:
      - overmind-slice4
    ports:
      - "127.0.0.1:2222:22"
    volumes:
      - /var/run/docker.sock:/var/run/docker.sock
      - ${OVERMIND_E2E_PUBKEY:-/home/overmind/.ssh/id_ed25519.pub}:/seed/id_ed25519.pub:ro
    command:
      - /bin/bash
      - -c
      - |
        set -e
        export DEBIAN_FRONTEND=noninteractive
        apt-get update -qq
        apt-get install -y -qq --no-install-recommends \
          openssh-server sudo systemd systemd-sysv ca-certificates curl
        # Create the overmind user at fixed UID/GID 1000:1000.
        groupadd -g 1000 overmind || true
        useradd -m -u 1000 -g 1000 -s /bin/bash overmind || true
        usermod -aG sudo overmind
        echo 'overmind ALL=(ALL) NOPASSWD: ALL' >/etc/sudoers.d/overmind
        chmod 0440 /etc/sudoers.d/overmind
        # Install authorized_keys for the master.
        install -d -m 0700 -o overmind -g overmind /home/overmind/.ssh
        cp /seed/id_ed25519.pub /home/overmind/.ssh/authorized_keys
        chown overmind:overmind /home/overmind/.ssh/authorized_keys
        chmod 0600 /home/overmind/.ssh/authorized_keys
        # Start sshd in foreground.
        mkdir -p /run/sshd
        ssh-keygen -A
        exec /usr/sbin/sshd -D -e

networks:
  overmind-slice4:
    name: overmind-slice4
```

- [ ] **Step 2: Write the e2e harness skeleton with Case 1**

Write the following content to `scripts/test/bootstrap_e2e.sh`:

```bash
#!/usr/bin/env bash
# scripts/test/bootstrap_e2e.sh — opt-in Slice 4 end-to-end smoke for
# `overmind bootstrap-worker`. Skipped silently unless
# OVERMIND_BOOTSTRAP_E2E=1. See spec §13.5.
# shellcheck disable=SC2317
set -Eeuo pipefail
shopt -s inherit_errexit
IFS=$'\n\t'

# ===== Globals =====
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
COMPOSE_FILE="$SCRIPT_DIR/bootstrap_e2e.compose.yaml"
WORKER_ID="worker-slice4-e2e"
WORKER_HOST="127.0.0.1"
WORKER_SSH_USER="overmind"
WORKER_SSH_PORT="2222"
WORK_DIR="$(mktemp -d -t overmind-slice4.XXXXXX)"
CONFIG_FILE="$WORK_DIR/config.yaml"
trap cleanup EXIT

log()  { printf '[e2e] %s\n' "$*" >&2; }
fail() { printf '[e2e] FAIL %s\n' "$*" >&2; exit 1; }
ok()   { printf '[e2e] OK   %s\n' "$*" >&2; }

cleanup() {
  if [[ "${KEEP_E2E:-0}" -ne 1 ]]; then
    sudo -u overmind docker compose -f "$COMPOSE_FILE" down -v >/dev/null 2>&1 || true
  fi
  rm -rf "$WORK_DIR"
}

# ===== Opt-in gate =====
if [[ "${OVERMIND_BOOTSTRAP_E2E:-}" != "1" ]]; then
  log "skipped — set OVERMIND_BOOTSTRAP_E2E=1 to run"
  exit 0
fi

# ===== Preflight =====
log "preflight: checking prerequisites"
overmind_bin="$(command -v overmind || true)"
[[ -x "$overmind_bin" ]] || fail "preflight: 'overmind' binary not on PATH"
[[ -f /usr/local/bin/overmind-worker ]] || fail "preflight: /usr/local/bin/overmind-worker missing"
command -v docker >/dev/null 2>&1 || fail "preflight: docker not on PATH"
sudo -u overmind docker compose version >/dev/null 2>&1 || fail "preflight: 'docker compose' unavailable to overmind user"
sudo -u overmind docker info >/dev/null 2>&1 || fail "preflight: 'docker info' failed for overmind user"
[[ -f /home/overmind/.ssh/id_ed25519.pub ]] || fail "preflight: master pubkey at /home/overmind/.ssh/id_ed25519.pub missing"
ok "preflight passed"

# ===== Write tmp config =====
cat >"$CONFIG_FILE" <<EOF
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
workers:
  - id: ${WORKER_ID}
    host: ${WORKER_HOST}
    ssh_user: ${WORKER_SSH_USER}
    os: ubuntu
    max_lanes: 1
    enabled: true
EOF
chmod a+r "$CONFIG_FILE"

# ===== Compose up =====
log "compose: bringing up disposable worker"
OVERMIND_E2E_PUBKEY="/home/overmind/.ssh/id_ed25519.pub" \
  sudo -u overmind docker compose -f "$COMPOSE_FILE" up -d >/dev/null
# Wait for sshd.
end=$((SECONDS + 60))
while (( SECONDS < end )); do
  if sudo -u overmind ssh \
      -i /home/overmind/.ssh/id_ed25519 \
      -o BatchMode=yes \
      -o StrictHostKeyChecking=accept-new \
      -o ConnectTimeout=2 \
      -p "$WORKER_SSH_PORT" \
      "${WORKER_SSH_USER}@${WORKER_HOST}" \
      true 2>/dev/null; then
    break
  fi
  sleep 1
done
sudo -u overmind ssh \
    -i /home/overmind/.ssh/id_ed25519 \
    -o BatchMode=yes \
    -o StrictHostKeyChecking=accept-new \
    -p "$WORKER_SSH_PORT" \
    "${WORKER_SSH_USER}@${WORKER_HOST}" true \
  || fail "compose: sshd did not come up within 60 s"
ok "compose: sshd reachable"

# ===== Helper: run bootstrap-worker, capture stdout/stderr/exit =====
run_bootstrap_worker() {
  local stdout_file=$1 stderr_file=$2
  sudo -u overmind "$overmind_bin" \
    --config "$CONFIG_FILE" \
    bootstrap-worker "$WORKER_ID" \
    --ssh-identity /home/overmind/.ssh/id_ed25519 \
    >"$stdout_file" 2>"$stderr_file"
}

# NOTE: bootstrap-worker connects to port 22 by default; the compose maps
# host 2222 → container 22. This harness uses ssh -p 2222 manually for its
# own probes, but the overmind binary itself doesn't yet have a --ssh-port
# flag. The simplest fix is to add a per-user SSH config entry on the
# master test box so `Host 127.0.0.1` uses `Port 2222`. The first invocation
# below sets that up if missing.
ensure_ssh_port_alias() {
  local cfg=/home/overmind/.ssh/config
  if ! sudo -u overmind grep -qE '^Host 127\.0\.0\.1$' "$cfg" 2>/dev/null; then
    sudo -u overmind tee -a "$cfg" >/dev/null <<EOF
Host 127.0.0.1
  Port ${WORKER_SSH_PORT}
EOF
    sudo -u overmind chmod 0600 "$cfg"
  fi
}
ensure_ssh_port_alias

# ===== Case 1: fresh bootstrap =====
log "case 1: fresh bootstrap"
case1_stdout="$WORK_DIR/case1.stdout"
case1_stderr="$WORK_DIR/case1.stderr"
set +e
run_bootstrap_worker "$case1_stdout" "$case1_stderr"
case1_exit=$?
set -e
[[ "$case1_exit" -eq 0 ]] || fail "case 1: exit=$case1_exit
--- stdout ---
$(cat "$case1_stdout")
--- stderr ---
$(cat "$case1_stderr")"
grep -Eq "bootstrap OK worker=${WORKER_ID}" "$case1_stdout" \
  || fail "case 1: missing 'bootstrap OK' summary in stdout"

# Container assertions.
container_exec() {
  sudo -u overmind docker exec overmind-slice4-worker "$@"
}
container_exec systemctl is-active --quiet overmind-worker.service \
  || fail "case 1: overmind-worker.service not active in container"
for d in build-cache lanes state worktrees-meta; do
  container_exec stat -c '%U:%G %a' "/var/overmind/$d" \
    | grep -qx "overmind:overmind 750" \
    || fail "case 1: /var/overmind/$d wrong owner/mode"
done
master_sha=$(sha256sum /usr/local/bin/overmind-worker | awk '{print $1}')
container_sha=$(container_exec sha256sum /usr/local/bin/overmind-worker | awk '{print $1}')
[[ "$master_sha" == "$container_sha" ]] \
  || fail "case 1: installed binary sha mismatch (master=$master_sha worker=$container_sha)"
ok "case 1 passed"

log "case 1 complete; further cases land in Task 15 (re-run, bin-changed, unit-changed)"
exit 0
```

- [ ] **Step 3: Make the harness executable**

Run: `chmod +x scripts/test/bootstrap_e2e.sh`

- [ ] **Step 4: shellcheck both new bash files**

Run: `shellcheck scripts/test/bootstrap_e2e.sh`
Expected: clean run.

(The compose YAML is YAML, not bash — no shellcheck needed.)

- [ ] **Step 5: Manual e2e dry run on a master host (operator-only)**

This step is intended for the operator running against a Slice-1-installed host with `/usr/local/bin/overmind-worker` already in place (from the just-built workspace; copy with `sudo install -m 0755 target/release/overmind-worker /usr/local/bin/`). If not on such a host, skip and rely on the spec's manual VM gate.

Run: `OVERMIND_BOOTSTRAP_E2E=1 scripts/test/bootstrap_e2e.sh`
Expected: `[e2e] OK   case 1 passed`. If the run fails on `case 1`, debug with `KEEP_E2E=1` to keep the container around for `docker exec` poking.

- [ ] **Step 6: Commit**

```bash
git add scripts/test/bootstrap_e2e.compose.yaml scripts/test/bootstrap_e2e.sh
git commit -m "Slice 4: e2e harness skeleton + Case 1 (fresh bootstrap)"
```

---

## Task 15: e2e Cases 2/3/4 (re-run, bin-changed, unit-changed)

**Files:**
- Modify: `scripts/test/bootstrap_e2e.sh`

- [ ] **Step 1: Replace the trailing `log "case 1 complete; ..."` + `exit 0` with Cases 2/3/4**

In `scripts/test/bootstrap_e2e.sh`, replace the last two lines:

```bash
log "case 1 complete; further cases land in Task 15 (re-run, bin-changed, unit-changed)"
exit 0
```

with:

```bash
# ===== Helper: capture MainPID from systemctl show =====
container_main_pid() {
  container_exec systemctl show -p MainPID --value overmind-worker.service | tr -d '\r'
}

# ===== Case 2: re-run no-op =====
log "case 2: re-run no-op"
case1_main_pid=$(container_main_pid)
case2_stdout="$WORK_DIR/case2.stdout"
case2_stderr="$WORK_DIR/case2.stderr"
set +e
run_bootstrap_worker "$case2_stdout" "$case2_stderr"
case2_exit=$?
set -e
[[ "$case2_exit" -eq 0 ]] || fail "case 2: exit=$case2_exit
--- stderr ---
$(cat "$case2_stderr")"
grep -Eq "bin_changed=0 unit_changed=0" "$case2_stdout" \
  || fail "case 2: expected 'bin_changed=0 unit_changed=0', stdout:
$(cat "$case2_stdout")"
case2_main_pid=$(container_main_pid)
[[ "$case1_main_pid" == "$case2_main_pid" ]] \
  || fail "case 2: MainPID changed ($case1_main_pid -> $case2_main_pid); service was restarted unexpectedly"
ok "case 2 passed (MainPID unchanged: $case2_main_pid)"

# ===== Case 3: binary changed =====
log "case 3: binary changed → service restarts"
real_bin=/usr/local/bin/overmind-worker
backup_bin="$WORK_DIR/overmind-worker.real"
fake_bin="$WORK_DIR/overmind-worker.fake"
sudo cp "$real_bin" "$backup_bin"
# Build a bytewise-different binary that still execs cleanly: append a
# harmless byte. Modern Linux ELF loaders ignore appended bytes outside
# the program headers, so the resulting file boots the same code path
# but has a different sha256.
cp "$backup_bin" "$fake_bin"
printf 'X' >>"$fake_bin"
sudo install -m 0755 "$fake_bin" "$real_bin"
case3_stdout="$WORK_DIR/case3.stdout"
case3_stderr="$WORK_DIR/case3.stderr"
set +e
run_bootstrap_worker "$case3_stdout" "$case3_stderr"
case3_exit=$?
set -e
# Restore the real binary regardless of test outcome.
sudo install -m 0755 "$backup_bin" "$real_bin"
[[ "$case3_exit" -eq 0 ]] || fail "case 3: exit=$case3_exit
--- stderr ---
$(cat "$case3_stderr")"
grep -Eq "bin_changed=1" "$case3_stdout" \
  || fail "case 3: expected 'bin_changed=1', stdout:
$(cat "$case3_stdout")"
case3_main_pid=$(container_main_pid)
[[ "$case2_main_pid" != "$case3_main_pid" ]] \
  || fail "case 3: MainPID unchanged ($case2_main_pid); restart did not happen"
ok "case 3 passed (MainPID $case2_main_pid -> $case3_main_pid)"

# Bring the container's installed binary back into sync with the
# now-restored master binary so subsequent cases compare against the
# real binary.
log "case 3: re-bootstrap to re-sync container binary"
case3b_stdout="$WORK_DIR/case3b.stdout"
case3b_stderr="$WORK_DIR/case3b.stderr"
set +e
run_bootstrap_worker "$case3b_stdout" "$case3b_stderr"
case3b_exit=$?
set -e
[[ "$case3b_exit" -eq 0 ]] || fail "case 3b: resync exit=$case3b_exit
$(cat "$case3b_stderr")"

# ===== Case 4: unit changed =====
log "case 4: unit changed → service restarts"
container_exec rm -f /etc/systemd/system/overmind-worker.service
case4_stdout="$WORK_DIR/case4.stdout"
case4_stderr="$WORK_DIR/case4.stderr"
case4_pre_pid=$(container_main_pid)
set +e
run_bootstrap_worker "$case4_stdout" "$case4_stderr"
case4_exit=$?
set -e
[[ "$case4_exit" -eq 0 ]] || fail "case 4: exit=$case4_exit
--- stderr ---
$(cat "$case4_stderr")"
grep -Eq "unit_changed=1" "$case4_stdout" \
  || fail "case 4: expected 'unit_changed=1', stdout:
$(cat "$case4_stdout")"
case4_post_pid=$(container_main_pid)
[[ "$case4_pre_pid" != "$case4_post_pid" ]] \
  || fail "case 4: MainPID unchanged after unit replace"
container_exec systemctl is-active --quiet overmind-worker.service \
  || fail "case 4: service not active after restart"
ok "case 4 passed (MainPID $case4_pre_pid -> $case4_post_pid)"

log "cases 1-4 complete; cases 5/6/7 land in Task 16"
exit 0
```

- [ ] **Step 2: shellcheck**

Run: `shellcheck scripts/test/bootstrap_e2e.sh`
Expected: clean.

- [ ] **Step 3: Manual e2e run (operator-only)**

Run: `OVERMIND_BOOTSTRAP_E2E=1 scripts/test/bootstrap_e2e.sh`
Expected: `[e2e] OK   case 4 passed (...)`.

- [ ] **Step 4: Commit**

```bash
git add scripts/test/bootstrap_e2e.sh
git commit -m "Slice 4: e2e Cases 2/3/4 (re-run no-op, bin-changed, unit-changed)"
```

---

## Task 16: e2e Cases 5/6/7 (UID mismatch, non-Ubuntu, submit-test-job)

**Files:**
- Modify: `scripts/test/bootstrap_e2e.sh`

- [ ] **Step 1: Replace the trailing `log "cases 1-4 complete; ..."` + `exit 0` with Cases 5/6/7**

In `scripts/test/bootstrap_e2e.sh`, replace the last two lines:

```bash
log "cases 1-4 complete; cases 5/6/7 land in Task 16"
exit 0
```

with:

```bash
# ===== Case 5: UID mismatch =====
# We can't trivially mutate UID 1000 inside the existing container
# (changing the active user's uid mid-flight is hostile). Instead, spin
# up a sibling Ubuntu container with overmind at UID 1010 and point a
# second config at it. The first container stays running for Case 7.
log "case 5: UID mismatch"
case5_config="$WORK_DIR/case5.config.yaml"
case5_worker_id="worker-slice4-uid-mismatch"
case5_container="overmind-slice4-uid-mismatch"
case5_port=2223
cat >"$case5_config" <<EOF
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
workers:
  - id: ${case5_worker_id}
    host: 127.0.0.1
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
EOF
chmod a+r "$case5_config"

sudo -u overmind docker run -d --rm \
  --name "$case5_container" \
  -p "127.0.0.1:${case5_port}:22" \
  -v "/home/overmind/.ssh/id_ed25519.pub:/seed/id_ed25519.pub:ro" \
  ubuntu:22.04 \
  bash -c '
    set -e
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
    apt-get install -y -qq --no-install-recommends openssh-server sudo ca-certificates
    # UID 1010 (NOT 1000)
    groupadd -g 1010 overmind
    useradd -m -u 1010 -g 1010 -s /bin/bash overmind
    usermod -aG sudo overmind
    echo "overmind ALL=(ALL) NOPASSWD: ALL" >/etc/sudoers.d/overmind
    chmod 0440 /etc/sudoers.d/overmind
    install -d -m 0700 -o overmind -g overmind /home/overmind/.ssh
    cp /seed/id_ed25519.pub /home/overmind/.ssh/authorized_keys
    chown overmind:overmind /home/overmind/.ssh/authorized_keys
    chmod 0600 /home/overmind/.ssh/authorized_keys
    mkdir -p /run/sshd && ssh-keygen -A
    exec /usr/sbin/sshd -D -e
  ' >/dev/null

# Add port alias for 127.0.0.1:2223 — temporary override file.
case5_ssh_alias="$WORK_DIR/ssh-alias-case5"
cat >"$case5_ssh_alias" <<EOF
Host 127.0.0.1
  Port ${case5_port}
EOF
sudo -u overmind cp /home/overmind/.ssh/config "$WORK_DIR/ssh-config.bak"
sudo -u overmind tee /home/overmind/.ssh/config >/dev/null <"$case5_ssh_alias"

# Wait for sshd.
end=$((SECONDS + 60))
while (( SECONDS < end )); do
  if sudo -u overmind ssh -i /home/overmind/.ssh/id_ed25519 \
      -o BatchMode=yes -o StrictHostKeyChecking=accept-new -o ConnectTimeout=2 \
      -p "$case5_port" "overmind@127.0.0.1" true 2>/dev/null; then
    break
  fi
  sleep 1
done

case5_stdout="$WORK_DIR/case5.stdout"
case5_stderr="$WORK_DIR/case5.stderr"
set +e
sudo -u overmind "$overmind_bin" \
  --config "$case5_config" \
  bootstrap-worker "$case5_worker_id" \
  --ssh-identity /home/overmind/.ssh/id_ed25519 \
  >"$case5_stdout" 2>"$case5_stderr"
case5_exit=$?
set -e

# Restore the alias for subsequent cases.
sudo -u overmind cp "$WORK_DIR/ssh-config.bak" /home/overmind/.ssh/config
sudo -u overmind docker rm -f "$case5_container" >/dev/null 2>&1 || true

[[ "$case5_exit" -eq 1 ]] || fail "case 5: expected exit 1, got $case5_exit
--- stderr ---
$(cat "$case5_stderr")"
grep -Eq "step 01" "$case5_stderr" \
  || fail "case 5: stderr should mention step 01 uid-check, got:
$(cat "$case5_stderr")"
grep -Eq "UID/GID 1000:1000" "$case5_stderr" \
  || fail "case 5: stderr should mention the 1000:1000 contract, got:
$(cat "$case5_stderr")"
ok "case 5 passed (UID mismatch fast-fail before any mutation)"

# ===== Case 6: non-Ubuntu =====
# Master-side fast-fail (config says os: macos). The script never runs.
log "case 6: non-Ubuntu (master-side fast-fail)"
case6_config="$WORK_DIR/case6.config.yaml"
cat >"$case6_config" <<EOF
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
workers:
  - id: mac-fake
    host: 127.0.0.1
    ssh_user: overmind
    os: macos
    max_lanes: 1
    enabled: true
EOF
chmod a+r "$case6_config"
case6_start=$SECONDS
set +e
sudo -u overmind "$overmind_bin" \
  --config "$case6_config" bootstrap-worker mac-fake \
  >"$WORK_DIR/case6.stdout" 2>"$WORK_DIR/case6.stderr"
case6_exit=$?
set -e
case6_dur=$((SECONDS - case6_start))
[[ "$case6_exit" -eq 1 ]] || fail "case 6: expected exit 1, got $case6_exit"
(( case6_dur <= 2 )) || fail "case 6: took ${case6_dur}s; expected fast-fail (≤2s)"
grep -Eq "Slice 4 supports Ubuntu only" "$WORK_DIR/case6.stderr" \
  || fail "case 6: stderr should mention 'Slice 4 supports Ubuntu only', got:
$(cat "$WORK_DIR/case6.stderr")"
ok "case 6 passed (${case6_dur}s)"

# ===== Case 7: submit-test-job round-trip against the bootstrapped worker =====
# The container from Case 1 is still running; the worker daemon is
# active. Verifying that the Slice 2/3 tracer flow still works against a
# bootstrap-installed worker is AC #10.
#
# The container needs to reach the master's rabbitmq-server. Since
# rabbitmq listens on 0.0.0.0:5672 and the compose network maps
# back to the host, the URL inside the container should be
# `amqp://host.docker.internal:5672`. We rewrite the config for Case 7
# accordingly.
log "case 7: submit-test-job after bootstrap"
case7_config="$WORK_DIR/case7.config.yaml"
host_gateway=$(sudo -u overmind docker exec overmind-slice4-worker getent hosts host.docker.internal | awk '{print $1}' || true)
if [[ -z "$host_gateway" ]]; then
  # On Linux, host.docker.internal isn't always set; fall back to the
  # docker0 gateway visible from inside the container.
  host_gateway=$(sudo -u overmind docker exec overmind-slice4-worker bash -c "ip route | awk '/default/ {print \$3}'")
fi
[[ -n "$host_gateway" ]] || fail "case 7: could not resolve host gateway from within container"
log "case 7: using host gateway $host_gateway for amqp URL"
cat >"$case7_config" <<EOF
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://${host_gateway}:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
workers:
  - id: ${WORKER_ID}
    host: ${WORKER_HOST}
    ssh_user: ${WORKER_SSH_USER}
    os: ubuntu
    max_lanes: 1
    enabled: true
EOF
chmod a+r "$case7_config"
# Re-bootstrap with the updated URL so the unit's --master-amqp matches.
sudo -u overmind "$overmind_bin" --config "$case7_config" \
  bootstrap-worker "$WORKER_ID" \
  --ssh-identity /home/overmind/.ssh/id_ed25519 \
  >"$WORK_DIR/case7-bootstrap.stdout" 2>"$WORK_DIR/case7-bootstrap.stderr" \
  || fail "case 7: re-bootstrap with updated AMQP URL failed
$(cat "$WORK_DIR/case7-bootstrap.stderr")"

# Wait for worker consumer registration.
end=$((SECONDS + 30))
while (( SECONDS < end )); do
  if rabbitmqctl list_consumers 2>/dev/null | awk '{print $1}' | grep -qx "test.jobs.${WORKER_ID}"; then
    break
  fi
  sleep 1
done
rabbitmqctl list_consumers 2>/dev/null | awk '{print $1}' | grep -qx "test.jobs.${WORKER_ID}" \
  || fail "case 7: worker did not register as consumer within 30 s"

case7_stdout="$WORK_DIR/case7.stdout"
case7_stderr="$WORK_DIR/case7.stderr"
case7_start=$SECONDS
set +e
sudo -u overmind "$overmind_bin" \
  --config "$case7_config" submit-test-job "$WORKER_ID" \
  >"$case7_stdout" 2>"$case7_stderr"
case7_exit=$?
set -e
case7_dur=$((SECONDS - case7_start))
[[ "$case7_exit" -eq 0 ]] || fail "case 7: submit-test-job exit=$case7_exit (${case7_dur}s)
--- master stderr ---
$(cat "$case7_stderr")"
(( case7_dur <= 30 )) || fail "case 7: took ${case7_dur}s; expected ≤ 30 s"
grep -Eq "done exit=0" "$case7_stderr" \
  || fail "case 7: master stderr missing 'done exit=0', got:
$(cat "$case7_stderr")"
ok "case 7 passed (${case7_dur}s)"

# Clean up the consumer queue.
rabbitmqctl delete_queue "test.jobs.${WORKER_ID}" >/dev/null 2>&1 || true

log "all cases passed"
exit 0
```

- [ ] **Step 2: shellcheck**

Run: `shellcheck scripts/test/bootstrap_e2e.sh`
Expected: clean (or whatever exclusions match `install.sh`/`e2e_tracer.sh` style — add per-line `# shellcheck disable=...` if specific warnings fire on the sub-shell `sudo -u overmind docker run` heredoc).

- [ ] **Step 3: Manual e2e run (operator-only)**

Run: `OVERMIND_BOOTSTRAP_E2E=1 scripts/test/bootstrap_e2e.sh`
Expected: `[e2e] OK   case 7 passed (...)` and `[e2e] all cases passed`.

- [ ] **Step 4: Commit**

```bash
git add scripts/test/bootstrap_e2e.sh
git commit -m "Slice 4: e2e Cases 5/6/7 (UID mismatch, non-Ubuntu, submit-test-job)"
```

---

## Final verification + branch wrap-up

- [ ] **Run the full workspace test suite one last time**

Run: `cargo test --workspace`
Expected: every test passes (Slice 1, 2, 3, and the new Slice 4 unit + integration tests including drift guards).

- [ ] **Confirm clippy is clean**

Run: `cargo clippy --workspace -- -D warnings`
Expected: zero warnings.

- [ ] **Confirm shellcheck is clean across all new and modified scripts**

Run: `shellcheck scripts/worker-bootstrap.sh scripts/test/bootstrap_e2e.sh`
Expected: clean.

- [ ] **Push the branch and open a PR**

```bash
git push -u origin slice-4/ssh-worker-bootstrap
gh pr create --title "Slice 4: SSH-based idempotent worker bootstrap (Ubuntu)" --body "$(cat <<'EOF'
## Summary

Implements [#4 — Phase 1 / Slice 4: SSH-based idempotent worker bootstrap (Ubuntu)](https://github.com/Ciscodefran/overmind/issues/4).

Adds `overmind bootstrap-worker <worker-id>` — a master CLI subcommand that loads the Slice 3 config, looks up the named worker, and SSHes to an Ubuntu worker host to run an idempotent remote bootstrap. Single-source-of-truth systemd unit at `systemd/overmind-worker.service` (drift-guarded by a mandatory Rust test). Opt-in `scripts/test/bootstrap_e2e.sh` covers fresh / re-run / bin-changed / unit-changed / UID mismatch / non-Ubuntu / post-bootstrap tracer flow.

Spec: `docs/superpowers/specs/2026-05-13-phase-1-slice-4-ssh-worker-bootstrap.md`

## Test plan

- [ ] `cargo test --workspace` — green
- [ ] `cargo clippy --workspace -- -D warnings` — clean
- [ ] `shellcheck scripts/worker-bootstrap.sh scripts/test/bootstrap_e2e.sh` — clean
- [ ] On a Slice-1-installed master: `OVERMIND_BOOTSTRAP_E2E=1 scripts/test/bootstrap_e2e.sh` — all 7 cases pass
- [ ] Manual: bootstrap a fresh Ubuntu 22.04 VM with the master pubkey authorized and the overmind user at UID/GID 1000:1000; verify `bootstrap OK`, `systemctl is-active overmind-worker.service`, and `submit-test-job <id>` exits 0

🤖 Generated with [Claude Code](https://claude.com/claude-code)
EOF
)"
```

---

## Self-review notes (informational for the implementer)

This plan was self-reviewed against the spec before publishing. The spec's §15 acceptance-criteria table maps to tasks as follows:

| AC | Task |
|---|---|
| `overmind bootstrap-worker worker-01` succeeds on fresh Ubuntu 22.04 with UID/GID 1000:1000 | Tasks 10, 12, 13, 14 (e2e Case 1) + manual VM gate |
| Unknown / disabled workers fail before SSH attempt with non-zero exit | Tasks 9, 10 (CLI fast-fail) |
| Non-Ubuntu hosts fail with clear OS error, exit 1 | Tasks 9, 10 (master-side) + 13, 16 (remote step 00 / e2e Case 6) |
| Ubuntu hosts without overmind UID/GID 1000:1000 fail before package/service mutation | Task 13 (step 01) + Task 16 (e2e Case 5) |
| `/var/overmind/{build-cache,lanes,state,worktrees-meta}` owned 1000:1000 | Task 13 (step 04) + Task 14 (e2e Case 1 assertions) |
| Re-running bootstrap does not remove existing contents | Task 13 (`install -d` only) + Task 15 (e2e Case 2) |
| Re-running on already-correct worker exits 0 with "no changes" summary | Task 13 (step 11 summary) + Task 15 (e2e Case 2) |
| Re-running with unchanged binary/unit does not restart service | Task 13 (step 09) + Task 15 (e2e Case 2 MainPID assertion) |
| Changed binary or unit → update only changed artifact, restart as needed | Task 13 (steps 05, 06, 09) + Task 15 (e2e Cases 3, 4) |
| `systemctl is-active overmind-worker.service` reports active | Task 13 (step 10 verify) + Task 14 (e2e Case 1) |
| Tracer flow runs against bootstrapped worker | Task 16 (e2e Case 7) |
| SSH interruption / remote step failure reports failing step | Task 12 (master-side tail-grep of `[STEP]` lines) + manual VM gate |
| Automated coverage of config lookup/error paths and script idempotency | Tasks 9, 10 (Rust CLI tests) + Task 8 (drift guard) + Tasks 14–16 (e2e re-run / changed assertions) |

No placeholders remain. Type and method names used across tasks are consistent: `run_bootstrap`, `render_unit_template`, `render_unit_template_from`, `resolve_ssh_identity`, `find_overmind_marker`, `scp_file`, `run_remote_script`, `sha256_hex`, `BootstrapError` variants, `MASTER_WORKER_BIN`, `UNIT_TEMPLATE`, `WORKER_ID_MARKER`, `MASTER_AMQP_MARKER`.
