# Slice 4 follow-up — AMQP URL via root-only EnvironmentFile Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Eliminate the AMQP-URL credential leak surface introduced by Slice 4: route `master.rabbitmq_url` through a root-only systemd `EnvironmentFile=/etc/overmind/worker.env` instead of `ExecStart=`, redact userinfo in the worker's startup log, and rename the worker env var to `OVERMIND_MASTER_AMQP`.

**Architecture:** The master CLI's `bootstrap-worker` flow gains a third artefact (an env file) which it scps to the worker alongside the binary and the rendered unit. The vendored systemd unit drops the `--master-amqp` flag and gains `EnvironmentFile=/etc/overmind/worker.env`. The bash bootstrap script grows two new steps (`etc-overmind-layout`, `install-env-file`) and a new sha-based change flag (`ENV_CHANGED`) that participates in the restart trigger. The worker daemon switches its env-var name and redacts userinfo before logging the broker URL. All test surfaces (drift guards, golden fixture, e2e cases) update accordingly.

**Tech Stack:** Rust 2021, tokio, lapin, sha2, tempfile (already in workspace; no new deps). Bash for the remote payload. The vendored systemd unit is a plain text file with `__OVERMIND_*__` markers.

**Spec:** `docs/superpowers/specs/2026-05-14-slice-4-followup-amqp-credential-leak.md`

---

## File Structure

| File | Action | Responsibility |
|---|---|---|
| `crates/master/src/amqp.rs` | modify | Holds the canonical worker env-var name constant and the `redact_userinfo` pure helper (re-exported via `lib.rs`'s existing `pub mod amqp`). |
| `crates/master/src/bootstrap.rs` | modify | Adds `render_env_file`, `validate_amqp_url_for_envfile`, `BootstrapError::AmqpUrlInvalid`. Changes `render_unit_template` to single-arg. Adds the third scp transfer + fifth positional arg in `run_bootstrap_inner`. |
| `crates/master/tests/bootstrap.rs` | modify | Adds drift guards: rendered unit has no `amqp://`, bash has no `OVERMIND_MASTER_AMQP=` literal. |
| `crates/master/tests/cli.rs` | modify | Renames the env-poison test variable. |
| `crates/master/tests/fixtures/overmind-worker.rendered` | regenerate | New golden file with `EnvironmentFile=` and no AMQP URL. |
| `crates/worker/src/runtime.rs` | modify | Wraps the AMQP URL through `redact_userinfo` in the startup log line. |
| `systemd/overmind-worker.service` | modify | Drops `--master-amqp` from `ExecStart=`; adds `EnvironmentFile=/etc/overmind/worker.env`. |
| `scripts/worker-bootstrap.sh` | modify | Accepts a 5th positional `<env-sha>`; new steps `06 etc-overmind-layout` and `08 install-env-file`; renumbers later steps; `ENV_CHANGED` flag participates in restart + summary. |
| `scripts/test/bootstrap_e2e.sh` | modify | Case 1 + Case 2 assertions, new Case 4b. |

The `crates/master/src/lib.rs` already re-exports `amqp` and `bootstrap` as public modules — no change needed.

---

## Task 1: Worker env-var rename + `redact_userinfo` helper

**Files:**
- Modify: `crates/master/src/amqp.rs`
- Modify: `crates/worker/src/runtime.rs:18`
- Modify: `crates/master/tests/cli.rs:304`

This task lands the lib-side primitive (`redact_userinfo`) and renames the env-var constant, so subsequent tasks can reference both freely. The worker's `main.rs` already pulls the env-var name from `overmind::amqp::AMQP_URL_ENV` so the rename propagates with no code change in `main.rs`.

- [ ] **Step 1.1: Write the failing tests for `redact_userinfo`**

Append to `crates/master/src/amqp.rs` at the bottom of the file (no `#[cfg(test)] mod tests` block exists yet — create one):

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_userinfo_strips_password_from_credential_url() {
        assert_eq!(
            redact_userinfo("amqp://user:pass@host:5672/vhost"),
            "amqp://***@host:5672/vhost"
        );
    }

    #[test]
    fn redact_userinfo_handles_amqps_scheme() {
        assert_eq!(
            redact_userinfo("amqps://u:p@h:5671"),
            "amqps://***@h:5671"
        );
    }

    #[test]
    fn redact_userinfo_passes_through_credentialless_url() {
        assert_eq!(
            redact_userinfo("amqp://localhost:5672"),
            "amqp://localhost:5672"
        );
    }

    #[test]
    fn redact_userinfo_passes_through_credentialless_url_with_path() {
        assert_eq!(
            redact_userinfo("amqp://localhost:5672/"),
            "amqp://localhost:5672/"
        );
    }

    #[test]
    fn redact_userinfo_passes_through_non_url_input() {
        assert_eq!(redact_userinfo("not-a-url"), "not-a-url");
    }

    #[test]
    fn redact_userinfo_only_redacts_userinfo_at_authority() {
        // The `@` after the first `/` is part of the path, not userinfo.
        assert_eq!(
            redact_userinfo("amqp://u:p@a/b@c"),
            "amqp://***@a/b@c"
        );
    }

    #[test]
    fn redact_userinfo_returns_redacted_for_input_with_newline() {
        assert_eq!(redact_userinfo("amqp://u:p@h\n"), "<redacted>");
    }

    #[test]
    fn redact_userinfo_returns_redacted_for_input_with_carriage_return() {
        assert_eq!(redact_userinfo("amqp://u:p@h\r"), "<redacted>");
    }

    #[test]
    fn redact_userinfo_returns_redacted_for_input_with_null() {
        assert_eq!(redact_userinfo("amqp://u:p@h\0"), "<redacted>");
    }
}
```

- [ ] **Step 1.2: Run tests to verify they fail**

Run: `cargo test -p overmind --lib amqp::tests::redact_userinfo`
Expected: compile error — `redact_userinfo` not found in scope.

- [ ] **Step 1.3: Implement `redact_userinfo`**

Add to `crates/master/src/amqp.rs`, immediately after the `resolve_amqp_url` function (around line 33):

```rust
/// Redact the userinfo component of an AMQP URL for log output.
///
/// Returns the input unchanged when no userinfo is present. Returns
/// `<redacted>` for inputs containing `\n`, `\r`, or `\0` (defensive —
/// those should never appear in a validated URL).
///
/// Hand-rolled (no `url` crate) because the only call site is the
/// worker's startup log line.
pub fn redact_userinfo(url: &str) -> String {
    if url.contains('\n') || url.contains('\r') || url.contains('\0') {
        return "<redacted>".to_string();
    }
    let scheme_sep = match url.find("://") {
        Some(i) => i + 3,
        None => return url.to_string(),
    };
    let after_scheme = &url[scheme_sep..];
    // Bound the userinfo search to the authority (before the next '/').
    let authority_end = after_scheme.find('/').unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    let at_in_authority = match authority.find('@') {
        Some(i) => i,
        None => return url.to_string(),
    };
    let mut out = String::with_capacity(url.len());
    out.push_str(&url[..scheme_sep]);
    out.push_str("***");
    out.push_str(&after_scheme[at_in_authority..]);
    out
}
```

- [ ] **Step 1.4: Rename `AMQP_URL_ENV` constant**

Edit `crates/master/src/amqp.rs`. Replace line 20 and update the surrounding doc comment:

```rust
/// Worker-side env override for `--master-amqp`. The master path
/// deliberately does not honor this (Slice 3 §10): config is the single
/// source of truth on the master side. The worker reads this env var
/// from its systemd `EnvironmentFile=/etc/overmind/worker.env` (Issue
/// #14) — a root-only file the master writes during `bootstrap-worker`.
/// The same env var name also works for manual / CI invocations.
pub const AMQP_URL_ENV: &str = "OVERMIND_MASTER_AMQP";
```

- [ ] **Step 1.5: Run the new redaction tests to verify they pass**

Run: `cargo test -p overmind --lib amqp::tests::redact_userinfo`
Expected: 9 tests pass.

- [ ] **Step 1.6: Update the worker CLI doc-comment to the new env var name**

Edit `crates/worker/src/main.rs`. The `--master-amqp` clap arg's doc comment still mentions the old env var name. Replace:

```rust
    /// Master broker URL (AMQP). Falls back to the
    /// `OVERMIND_RABBITMQ_URL` env var, then to `amqp://localhost:5672`.
    #[arg(long = "master-amqp", value_name = "URL")]
    master_amqp: Option<String>,
```

with:

```rust
    /// Master broker URL (AMQP). Falls back to the
    /// `OVERMIND_MASTER_AMQP` env var, then to `amqp://localhost:5672`.
    #[arg(long = "master-amqp", value_name = "URL")]
    master_amqp: Option<String>,
```

(The `std::env::var(overmind::amqp::AMQP_URL_ENV)` call below already pulls the new name via the renamed constant — only the doc comment is stale.)

- [ ] **Step 1.7: Wire `redact_userinfo` into the worker startup log**

Edit `crates/worker/src/runtime.rs:18`. Replace:

```rust
tracing::info!("overmind-worker starting (id={worker_id}, amqp={amqp_url})");
```

with:

```rust
tracing::info!(
    "overmind-worker starting (id={worker_id}, amqp={})",
    overmind::amqp::redact_userinfo(amqp_url)
);
```

- [ ] **Step 1.8: Update the master env-poison test to use the new env var name**

Edit `crates/master/tests/cli.rs:304`. Replace:

```rust
        .env("OVERMIND_RABBITMQ_URL", "amqp://poison-broker-must-not-be-used:5672")
```

with:

```rust
        .env("OVERMIND_MASTER_AMQP", "amqp://poison-broker-must-not-be-used:5672")
```

- [ ] **Step 1.9: Run the full test suite to verify nothing else regressed**

Run: `cargo test --workspace`
Expected: all tests pass. (The Slice 4 bootstrap unit-template tests still pass at this point — `render_unit_template` is unchanged in this task.)

- [ ] **Step 1.10: Run clippy**

Run: `cargo clippy --workspace -- -D warnings`
Expected: no warnings.

- [ ] **Step 1.11: Commit**

```bash
git add crates/master/src/amqp.rs \
        crates/worker/src/main.rs \
        crates/worker/src/runtime.rs \
        crates/master/tests/cli.rs
git commit -m "$(cat <<'EOF'
Issue 14: rename worker env var + add redact_userinfo helper

Renames OVERMIND_RABBITMQ_URL to OVERMIND_MASTER_AMQP (no fallback;
project is pre-Phase-1). Adds overmind::amqp::redact_userinfo, a pure
helper that masks credentials in AMQP URLs for log output. Wires it
into the worker daemon's startup log line and updates the
--master-amqp clap doc comment.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 2: Master `render_env_file` + `validate_amqp_url_for_envfile`

**Files:**
- Modify: `crates/master/src/bootstrap.rs`

This task adds the two new pure helpers and the new `BootstrapError::AmqpUrlInvalid` variant. Wiring them into `run_bootstrap_inner` happens in Task 4.

- [ ] **Step 2.1: Write the failing tests for `render_env_file`**

Add inside the existing `#[cfg(test)] mod tests { ... }` block in `crates/master/src/bootstrap.rs` (the block already exists, around line 460):

```rust
    #[test]
    fn render_env_file_emits_canonical_line() {
        assert_eq!(
            render_env_file("amqp://localhost:5672"),
            "OVERMIND_MASTER_AMQP=amqp://localhost:5672\n"
        );
    }

    #[test]
    fn render_env_file_emits_canonical_line_for_credential_url() {
        assert_eq!(
            render_env_file("amqp://user:pass@host:5672/vhost"),
            "OVERMIND_MASTER_AMQP=amqp://user:pass@host:5672/vhost\n"
        );
    }
```

- [ ] **Step 2.2: Write the failing tests for `validate_amqp_url_for_envfile`**

Append to the same `mod tests` block:

```rust
    #[test]
    fn validate_amqp_url_for_envfile_accepts_typical_url() {
        assert!(validate_amqp_url_for_envfile("amqp://localhost:5672").is_ok());
    }

    #[test]
    fn validate_amqp_url_for_envfile_accepts_credential_url() {
        assert!(validate_amqp_url_for_envfile("amqp://u:p@host:5672/%2fvhost").is_ok());
    }

    #[test]
    fn validate_amqp_url_for_envfile_rejects_newline() {
        let err = validate_amqp_url_for_envfile("amqp://h\n").unwrap_err();
        match err {
            BootstrapError::AmqpUrlInvalid { reason } => {
                assert!(reason.contains("newline") || reason.contains("0x0a"), "{reason}");
            }
            other => panic!("expected AmqpUrlInvalid, got {other:?}"),
        }
    }

    #[test]
    fn validate_amqp_url_for_envfile_rejects_carriage_return() {
        assert!(matches!(
            validate_amqp_url_for_envfile("amqp://h\r"),
            Err(BootstrapError::AmqpUrlInvalid { .. })
        ));
    }

    #[test]
    fn validate_amqp_url_for_envfile_rejects_null() {
        assert!(matches!(
            validate_amqp_url_for_envfile("amqp://h\0"),
            Err(BootstrapError::AmqpUrlInvalid { .. })
        ));
    }

    #[test]
    fn validate_amqp_url_for_envfile_rejects_double_quote() {
        assert!(matches!(
            validate_amqp_url_for_envfile("amqp://h\""),
            Err(BootstrapError::AmqpUrlInvalid { .. })
        ));
    }

    #[test]
    fn validate_amqp_url_for_envfile_rejects_single_quote() {
        assert!(matches!(
            validate_amqp_url_for_envfile("amqp://h'"),
            Err(BootstrapError::AmqpUrlInvalid { .. })
        ));
    }

    #[test]
    fn validate_amqp_url_for_envfile_rejects_backslash() {
        assert!(matches!(
            validate_amqp_url_for_envfile("amqp://h\\"),
            Err(BootstrapError::AmqpUrlInvalid { .. })
        ));
    }
```

- [ ] **Step 2.3: Run the tests to verify they fail**

Run: `cargo test -p overmind --lib bootstrap::tests::render_env_file bootstrap::tests::validate_amqp_url_for_envfile`
Expected: compile error — `render_env_file` / `validate_amqp_url_for_envfile` / `BootstrapError::AmqpUrlInvalid` not found.

- [ ] **Step 2.4: Add the new `BootstrapError::AmqpUrlInvalid` variant**

In `crates/master/src/bootstrap.rs`, add a variant to the `BootstrapError` enum. The current enum is around lines 13-25; insert the new variant after `UnitTemplate(String)`:

```rust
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
    AmqpUrlInvalid { reason: String },
    Io(std::io::Error),
}
```

- [ ] **Step 2.5: Add the `Display` arm for `AmqpUrlInvalid`**

In the `impl fmt::Display for BootstrapError` block, add the arm immediately before `BootstrapError::UnitTemplate(msg) => …` (so the arms remain in the same order as the enum):

```rust
            BootstrapError::AmqpUrlInvalid { reason } => {
                write!(f, "master.rabbitmq_url contains characters unsafe for systemd EnvironmentFile: {reason}")
            }
```

- [ ] **Step 2.6: Implement `render_env_file` and `validate_amqp_url_for_envfile`**

Add to `crates/master/src/bootstrap.rs`, immediately after `find_overmind_marker` (around line 140):

```rust
/// Render the contents of `/etc/overmind/worker.env` for a given AMQP
/// URL. Output: `"OVERMIND_MASTER_AMQP=<url>\n"` (trailing newline so
/// systemd's `EnvironmentFile=` parser sees a complete line).
///
/// The caller is expected to have validated `master_amqp` via
/// `validate_amqp_url_for_envfile` first; this function performs no
/// escaping.
pub fn render_env_file(master_amqp: &str) -> String {
    format!("OVERMIND_MASTER_AMQP={master_amqp}\n")
}

/// Reject URLs containing characters that would break systemd's
/// `EnvironmentFile=` parser or open quote-injection in the rendered
/// env file.
///
/// Forbidden: `\n`, `\r`, `\0`, `"`, `'`, `\`. RFC 3986-compliant
/// AMQP URLs do not contain any of these, so this is a tight,
/// defensive check rather than a parser.
pub fn validate_amqp_url_for_envfile(url: &str) -> Result<(), BootstrapError> {
    for (idx, ch) in url.char_indices() {
        let reason = match ch {
            '\n' => Some(format!("newline (0x0a) at byte offset {idx}")),
            '\r' => Some(format!("carriage return (0x0d) at byte offset {idx}")),
            '\0' => Some(format!("null byte (0x00) at byte offset {idx}")),
            '"'  => Some(format!("double-quote at byte offset {idx}")),
            '\'' => Some(format!("single-quote at byte offset {idx}")),
            '\\' => Some(format!("backslash at byte offset {idx}")),
            _ => None,
        };
        if let Some(r) = reason {
            return Err(BootstrapError::AmqpUrlInvalid { reason: r });
        }
    }
    Ok(())
}
```

- [ ] **Step 2.7: Run the new tests to verify they pass**

Run: `cargo test -p overmind --lib bootstrap::tests::render_env_file bootstrap::tests::validate_amqp_url_for_envfile`
Expected: 10 tests pass.

- [ ] **Step 2.8: Run the full workspace tests + clippy**

Run: `cargo test --workspace && cargo clippy --workspace -- -D warnings`
Expected: all green.

- [ ] **Step 2.9: Commit**

```bash
git add crates/master/src/bootstrap.rs
git commit -m "$(cat <<'EOF'
Issue 14: render_env_file + validate_amqp_url_for_envfile

Adds the two pure helpers that the bootstrap-worker flow will use to
render and validate the contents of /etc/overmind/worker.env. New
BootstrapError::AmqpUrlInvalid variant for master-side fast-fail on
URLs containing characters unsafe for systemd's EnvironmentFile=
parser. Not yet wired into run_bootstrap_inner — that lands in a
later commit.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 3: Update unit template + `render_unit_template` signature + golden fixture

**Files:**
- Modify: `systemd/overmind-worker.service`
- Modify: `crates/master/src/bootstrap.rs`
- Modify: `crates/master/tests/fixtures/overmind-worker.rendered`
- Modify: `crates/master/tests/bootstrap.rs`

This task makes `render_unit_template` single-arg, drops the URL from the unit, and updates all tests + the golden fixture to match. The `run_bootstrap_inner` caller still passes the URL (gets a compile error after this task) — Task 4 fixes that.

- [ ] **Step 3.1: Update the existing `render_unit_template` tests to the new shape**

Edit `crates/master/src/bootstrap.rs`. In the `mod tests` block:

**Replace** `render_unit_template_substitutes_placeholders` with:

```rust
    #[test]
    fn render_unit_template_substitutes_worker_id_and_keeps_no_amqp_url() {
        let out = render_unit_template("worker-01").unwrap();
        assert!(!out.contains("__OVERMIND_WORKER_ID__"), "marker leaked: {out}");
        assert!(out.contains("--id worker-01"), "missing worker id substitution: {out}");
        assert!(!out.contains("--master-amqp"), "ExecStart= must not have --master-amqp: {out}");
        assert!(!out.contains("amqp://"), "rendered unit must not embed any amqp URL: {out}");
        assert!(
            out.contains("EnvironmentFile=/etc/overmind/worker.env"),
            "rendered unit must reference the env file: {out}"
        );
    }
```

**Delete** `render_unit_template_escapes_percent_in_amqp` and `render_unit_template_passes_through_amqp_without_percent_unchanged` entirely (the URL no longer enters the unit, so percent-escaping is irrelevant).

**Update** `render_unit_template_rejects_unsubstituted_marker` — the helper signature changes from `(template, worker_id, master_amqp)` to `(template, worker_id)`:

```rust
    #[test]
    fn render_unit_template_rejects_unsubstituted_marker() {
        let template = "Foo=__OVERMIND_WORKER_ID__\nBar=__OVERMIND_LEFTOVER__\n";
        let err = render_unit_template_from(template, "wid").unwrap_err();
        let s = format!("{err}");
        assert!(s.contains("__OVERMIND_LEFTOVER__"), "{s}");
    }
```

**Update** `render_unit_template_matches_vendored_file` — single-arg call:

```rust
    #[test]
    fn render_unit_template_matches_vendored_file() {
        let want = include_str!("../tests/fixtures/overmind-worker.rendered");
        let got = render_unit_template("worker-test").unwrap();
        assert_eq!(got, want, "rendered output drifted from golden fixture");
    }
```

- [ ] **Step 3.2: Run tests to verify they fail at compile time**

Run: `cargo test -p overmind --lib bootstrap::tests::render_unit_template 2>&1 | head -40`
Expected: compile errors — `render_unit_template` still takes 2 args; `render_unit_template_from` takes 3.

- [ ] **Step 3.3: Update the systemd unit template**

Edit `systemd/overmind-worker.service`. Replace the `[Service]` block's `ExecStart=` line with the new two-line form (existing block shown; only `ExecStart=` and the new `EnvironmentFile=` line change):

```
[Service]
Type=simple
User=overmind
Group=overmind
EnvironmentFile=/etc/overmind/worker.env
ExecStart=/usr/local/bin/overmind-worker --id __OVERMIND_WORKER_ID__
Restart=on-failure
```

(The full file should now have `EnvironmentFile=` on its own line directly above `ExecStart=`. No `__OVERMIND_MASTER_AMQP__` marker remains anywhere in the file.)

- [ ] **Step 3.4: Update `render_unit_template` signature and `render_unit_template_from`**

Edit `crates/master/src/bootstrap.rs`. Replace the existing `render_unit_template`, `render_unit_template_from`, and the `MASTER_AMQP_MARKER` constant with:

```rust
/// Marker token the template uses for substitution.
const WORKER_ID_MARKER: &str = "__OVERMIND_WORKER_ID__";

/// Render the vendored unit template. Substitutes
/// `__OVERMIND_WORKER_ID__`. Returns Err if any `__OVERMIND_*__` token
/// remains in the output. The AMQP URL no longer enters the unit
/// (Issue #14); it lives in `/etc/overmind/worker.env` instead.
pub fn render_unit_template(worker_id: &str) -> Result<String, BootstrapError> {
    render_unit_template_from(UNIT_TEMPLATE, worker_id)
}

/// Inner helper used by the rendering function and by tests that need to
/// feed a synthetic template (to exercise the leftover-token detector).
fn render_unit_template_from(
    template: &str,
    worker_id: &str,
) -> Result<String, BootstrapError> {
    let rendered = template.replace(WORKER_ID_MARKER, worker_id);
    if let Some(remaining) = find_overmind_marker(&rendered) {
        return Err(BootstrapError::UnitTemplate(format!(
            "unsubstituted marker '{remaining}' in rendered unit"
        )));
    }
    Ok(rendered)
}
```

(The `MASTER_AMQP_MARKER` constant and the `escaped_amqp` percent-escaping logic are deleted.)

- [ ] **Step 3.5: Regenerate the golden fixture**

Replace the entire contents of `crates/master/tests/fixtures/overmind-worker.rendered` with:

```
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
EnvironmentFile=/etc/overmind/worker.env
ExecStart=/usr/local/bin/overmind-worker --id worker-test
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

- [ ] **Step 3.6: Run the unit-template tests to verify they pass**

Run: `cargo test -p overmind --lib bootstrap::tests::render_unit_template`
Expected: 3 tests pass (the substitution test, the leftover-marker test, the golden-fixture test).

- [ ] **Step 3.7: Verify the workspace doesn't compile yet (because of Task 4's caller)**

Run: `cargo build --workspace 2>&1 | head -30`
Expected: compile error in `bootstrap.rs::run_bootstrap_inner` — `render_unit_template` is called with 2 args (`worker_id` and `&cfg.master.rabbitmq_url`).

This is expected. Task 4 fixes the caller; we land Task 3 here so the surface area of each commit stays focused. Do **not** commit while red — fix the caller first via Task 4.

---

## Task 4: Wire `run_bootstrap_inner` to scp the env file + drift guards

**Files:**
- Modify: `crates/master/src/bootstrap.rs`
- Modify: `crates/master/tests/bootstrap.rs`

- [ ] **Step 4.1: Update `run_bootstrap_inner` to render + validate + scp the env file**

Edit `crates/master/src/bootstrap.rs::run_bootstrap_inner`. The function currently has two scp transfers; replace its body so it has three.

Replace the full body of `run_bootstrap_inner` (everything after the `let identity = …; let bin_path = …; if !bin_path.exists() { … }` block) with:

```rust
    // Validate the AMQP URL before any SSH attempt — fast-fail on
    // characters unsafe for systemd's EnvironmentFile= parser.
    validate_amqp_url_for_envfile(&cfg.master.rabbitmq_url)?;

    // 1. Render the unit in memory (worker-id only — Issue #14).
    let unit_text = render_unit_template(worker_id)?;
    let unit_sha = sha256_hex(unit_text.as_bytes());

    // 2. Render the env file in memory.
    let env_text = render_env_file(&cfg.master.rabbitmq_url);
    let env_sha = sha256_hex(env_text.as_bytes());

    // 3. sha256 the binary. Async read avoids blocking the tokio
    // current-thread executor; the binary is small (~10 MB) but the
    // principle still holds.
    let bin_bytes = tokio::fs::read(&bin_path).await?;
    let bin_sha = sha256_hex(&bin_bytes);

    // 4. Write the rendered unit and env file to local temp files so
    // scp can transfer them. NamedTempFile defaults to mode 0600.
    use std::io::Write as _;
    let mut unit_tmp = tempfile::NamedTempFile::new()?;
    unit_tmp.write_all(unit_text.as_bytes())?;
    unit_tmp.flush()?;
    let mut env_tmp = tempfile::NamedTempFile::new()?;
    env_tmp.write_all(env_text.as_bytes())?;
    env_tmp.flush()?;

    // 5. Make a private remote tmpdir via `mktemp -d` on the worker.
    let remote_tmpdir = make_remote_tmpdir(&identity, &worker.ssh_user, &worker.host).await?;
    let remote_bin_path = format!("{remote_tmpdir}/overmind-worker");
    let remote_unit_path = format!("{remote_tmpdir}/overmind-worker.service");
    let remote_env_path = format!("{remote_tmpdir}/worker.env");

    // 6. Three scp transfers.
    scp_file(&identity, &bin_path, &worker.ssh_user, &worker.host, &remote_bin_path).await?;
    scp_file(&identity, unit_tmp.path(), &worker.ssh_user, &worker.host, &remote_unit_path).await?;
    scp_file(&identity, env_tmp.path(), &worker.ssh_user, &worker.host, &remote_env_path).await?;

    // 7. ssh + pipe the bash script. Five positional args now (added
    // env-sha at position 4).
    let script_text = include_str!("../../../scripts/worker-bootstrap.sh");
    let exit = run_remote_script(
        &identity,
        &worker.ssh_user,
        &worker.host,
        script_text,
        &[worker_id, &bin_sha, &unit_sha, &env_sha, &remote_tmpdir],
    )
    .await?;
    Ok(exit)
}
```

- [ ] **Step 4.2: Run cargo build to verify the workspace compiles**

Run: `cargo build --workspace`
Expected: clean build.

- [ ] **Step 4.3: Run the workspace tests**

Run: `cargo test --workspace`
Expected: all tests pass. Note the e2e bash drift-guard tests still pass — the bash script doesn't yet handle 5 args, but the drift-guard tests are pure-text checks against the script source, not invocations.

- [ ] **Step 4.4: Add a drift-guard for the rendered unit's contents**

Add to `crates/master/tests/bootstrap.rs` (append at the bottom of the file):

```rust
#[test]
fn rendered_unit_contains_no_amqp_url() {
    let rendered = overmind::bootstrap::render_unit_template("worker-test").unwrap();
    assert!(!rendered.contains("amqp://"),
        "rendered unit must not contain any AMQP URL substring: {rendered}");
    assert!(rendered.contains("EnvironmentFile=/etc/overmind/worker.env"),
        "rendered unit must reference the env file: {rendered}");
    assert!(!rendered.contains("--master-amqp"),
        "rendered unit must not have --master-amqp on ExecStart=: {rendered}");
}
```

- [ ] **Step 4.5: Run the drift-guard test to verify it passes**

Run: `cargo test -p overmind --test bootstrap rendered_unit_contains_no_amqp_url`
Expected: pass.

- [ ] **Step 4.6: Commit Tasks 3 + 4 together**

```bash
git add systemd/overmind-worker.service \
        crates/master/src/bootstrap.rs \
        crates/master/tests/fixtures/overmind-worker.rendered \
        crates/master/tests/bootstrap.rs
git commit -m "$(cat <<'EOF'
Issue 14: drop AMQP URL from systemd unit; render + scp env file

Unit template loses --master-amqp flag and gains
EnvironmentFile=/etc/overmind/worker.env. render_unit_template becomes
single-arg (worker-id only). Master renders the env file, validates
the URL, and scp's the file alongside the binary and the unit. Bash
script gains a fifth positional <env-sha> in the next commit.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 5: Bash script — new steps, ENV_CHANGED, summary, renumbered steps

**Files:**
- Modify: `scripts/worker-bootstrap.sh`
- Modify: `crates/master/tests/bootstrap.rs`

After this task, master + bash are back in sync (5 positional args, env file installed).

- [ ] **Step 5.1: Update the drift-guard's forbidden-marker list**

Edit `crates/master/tests/bootstrap.rs`. In `script_does_not_embed_systemd_unit`, replace the `forbidden_markers` array with:

```rust
    let forbidden_markers = [
        "ExecStart=/usr/local/bin/overmind-worker",
        "__OVERMIND_WORKER_ID__",
        "__OVERMIND_MASTER_AMQP__",
        "OVERMIND_MASTER_AMQP=",
        "WantedBy=multi-user.target",
    ];
```

- [ ] **Step 5.2: Run the drift-guard test to verify it passes**

The bash script does not yet contain `OVERMIND_MASTER_AMQP=`, so the test should still pass.

Run: `cargo test -p overmind --test bootstrap script_does_not_embed_systemd_unit`
Expected: pass.

- [ ] **Step 5.3: Update the bash script — positional args + globals**

Edit `scripts/worker-bootstrap.sh`. Replace the positional-args block (currently lines ~13-26) with:

```bash
# ===== Positional args =====
if [[ $# -ne 5 ]]; then
  printf '[ERR] usage: worker-bootstrap.sh <worker-id> <bin-sha> <unit-sha> <env-sha> <remote-tmpdir> (got %d args)\n' "$#" >&2
  exit 2
fi
WORKER_ID="$1"
EXPECTED_BIN_SHA="$2"
EXPECTED_UNIT_SHA="$3"
EXPECTED_ENV_SHA="$4"
REMOTE_TMPDIR="$5"
# The master `mktemp -d`'s this directory (mode 0700, owned by ssh_user)
# before scp'ing the binary, rendered unit, and env file into it. Files
# derived from REMOTE_TMPDIR are kept on names the master also knows so
# the two sides stay in sync without an extra round-trip.
REMOTE_TMP_BIN="${REMOTE_TMPDIR}/overmind-worker"
REMOTE_TMP_UNIT="${REMOTE_TMPDIR}/overmind-worker.service"
REMOTE_TMP_ENV="${REMOTE_TMPDIR}/worker.env"
```

Replace the `# ===== Globals =====` block to add `ENV_CHANGED` and `INSTALL_ENV`:

```bash
# ===== Globals =====
SUDO=""
BIN_CHANGED=0
UNIT_CHANGED=0
ENV_CHANGED=0
CURRENT_STEP="(init)"
INSTALL_BIN=/usr/local/bin/overmind-worker
INSTALL_UNIT=/etc/systemd/system/overmind-worker.service
INSTALL_ENV=/etc/overmind/worker.env
```

- [ ] **Step 5.4: Update the preflight loop variable list**

In `step_00_preflight`, the `for arg_name in WORKER_ID EXPECTED_BIN_SHA EXPECTED_UNIT_SHA REMOTE_TMPDIR; do` loop now needs `EXPECTED_ENV_SHA` too. Replace:

```bash
  for arg_name in WORKER_ID EXPECTED_BIN_SHA EXPECTED_UNIT_SHA REMOTE_TMPDIR; do
```

with:

```bash
  for arg_name in WORKER_ID EXPECTED_BIN_SHA EXPECTED_UNIT_SHA EXPECTED_ENV_SHA REMOTE_TMPDIR; do
```

- [ ] **Step 5.5: Insert the new `step_06_etc_overmind_layout`**

In `scripts/worker-bootstrap.sh`, immediately after `step_05_install_worker_binary`, insert:

```bash
# ===== Step 06: /etc/overmind layout =====
step_06_etc_overmind_layout() {
  CURRENT_STEP="06 etc-overmind-layout"
  log_step 6 etc-overmind-layout
  $SUDO install -d -m 0755 -o root -g root /etc/overmind
}
```

- [ ] **Step 5.6: Renumber `step_06_install_systemd_unit` → `step_07_install_systemd_unit`**

Rename the function and update its `CURRENT_STEP` / `log_step` / `log_skip` / `log_err` / `log_info` / `rm -f` lines from `6` to `7`. The body otherwise stays the same. Result:

```bash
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
```

- [ ] **Step 5.7: Insert the new `step_08_install_env_file`**

Immediately after the renumbered `step_07_install_systemd_unit`, insert:

```bash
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
```

- [ ] **Step 5.8: Renumber `step_07_daemon_reload` → `step_09_daemon_reload`**

Rename and update the `CURRENT_STEP` / log calls from `7` to `9`. Body unchanged (still triggers on `UNIT_CHANGED` only — env-file changes don't require daemon-reload):

```bash
# ===== Step 09: daemon-reload =====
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
```

- [ ] **Step 5.9: Renumber `step_08_enable` → `step_10_enable`**

```bash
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
```

- [ ] **Step 5.10: Renumber `step_09_start_or_restart` → `step_11_start_or_restart` and add `ENV_CHANGED` to the trigger**

```bash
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
```

- [ ] **Step 5.11: Renumber `step_10_verify_active` → `step_12_verify_active`**

```bash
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
```

- [ ] **Step 5.12: Renumber `step_11_summary` → `step_13_summary` and append `env_changed`**

```bash
# ===== Step 13: summary =====
step_13_summary() {
  CURRENT_STEP="13 summary"
  log_step 13 summary
  printf 'bootstrap OK worker=%s bin_changed=%d unit_changed=%d env_changed=%d\n' "$WORKER_ID" "$BIN_CHANGED" "$UNIT_CHANGED" "$ENV_CHANGED"
}
```

- [ ] **Step 5.13: Update the `main()` call list**

```bash
main() {
  step_00_preflight
  step_01_uid_check
  step_02_apt_install
  step_03_docker_group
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
```

- [ ] **Step 5.14: Lint the bash script**

Run: `shellcheck scripts/worker-bootstrap.sh`
Expected: no warnings beyond the existing top-of-file `# shellcheck disable=SC2317` (covering function-level dead-code false positives).

If `shellcheck` is not installed locally, skip this step — CI will catch it.

- [ ] **Step 5.15: Run the workspace tests**

Run: `cargo test --workspace`
Expected: all green. The drift-guard test passes (the new `OVERMIND_MASTER_AMQP=` literal is forbidden in bash, and the bash script doesn't contain it — the env-file content is master-rendered).

- [ ] **Step 5.16: Commit**

```bash
git add scripts/worker-bootstrap.sh crates/master/tests/bootstrap.rs
git commit -m "$(cat <<'EOF'
Issue 14: bash script — env-file step + ENV_CHANGED + renumbered steps

Bash script grows to 5 positional args (4th is <env-sha>), 14 numbered
steps (00-13), and a third change-flag ENV_CHANGED that participates
in step 11's restart trigger and step 13's summary line. New steps:
06 etc-overmind-layout (creates /etc/overmind 0755 root:root) and 08
install-env-file (sha-verified install of /etc/overmind/worker.env at
0600 root:root). Drift guard now also forbids OVERMIND_MASTER_AMQP=
literals in the script (env file is master-rendered).

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 6: E2E harness — Case 1 + Case 2 + new Case 4b

**Files:**
- Modify: `scripts/test/bootstrap_e2e.sh`

These changes do not run during `cargo test`; they're opt-in via `OVERMIND_BOOTSTRAP_E2E=1`. We commit the harness changes but only run the harness if the user has Docker available.

- [ ] **Step 6.1: Strengthen Case 1 assertions**

In `scripts/test/bootstrap_e2e.sh`, after the existing Case 1 assertion block (the `for d in build-cache lanes state worktrees-meta; do … done` loop and the `master_sha` / `container_sha` comparison), insert the new assertions before the `ok "case 1 passed"` line:

```bash
# Issue #14: unit installed mode + no credentials.
container_exec stat -c '%U:%G %a' /etc/systemd/system/overmind-worker.service \
  | grep -qx "root:root 644" \
  || fail "case 1: unit file wrong owner/mode"
if container_exec grep -q 'amqp://' /etc/systemd/system/overmind-worker.service; then
  fail "case 1: unit file leaks amqp:// URL"
fi

# Issue #14: env file mode + content.
container_exec stat -c '%U:%G %a' /etc/overmind/worker.env \
  | grep -qx "root:root 600" \
  || fail "case 1: /etc/overmind/worker.env wrong owner/mode"
container_exec grep -qE '^OVERMIND_MASTER_AMQP=' /etc/overmind/worker.env \
  || fail "case 1: env file missing OVERMIND_MASTER_AMQP="

# Issue #14: process argv hides the URL.
worker_pid=$(container_exec systemctl show -p MainPID --value overmind-worker.service | tr -d '\r')
if container_exec sh -c "tr '\\0' ' ' </proc/$worker_pid/cmdline" 2>/dev/null \
    | grep -q -- '--master-amqp'; then
  fail "case 1: worker process argv leaks --master-amqp"
fi
```

- [ ] **Step 6.2: Update Case 2's no-op assertion to include env-file**

In `scripts/test/bootstrap_e2e.sh`, find the Case 2 assertion line:

```bash
grep -Eq "bin_changed=0 unit_changed=0" "$case2_stdout" \
```

Replace it with:

```bash
grep -Eq "bin_changed=0 unit_changed=0 env_changed=0" "$case2_stdout" \
```

(The companion `fail` line stays unchanged; just the `grep -Eq` argument changes.)

- [ ] **Step 6.3: Insert Case 4b — env-file change triggers restart**

After the existing Case 4 block (which ends with `ok "case 4 passed (MainPID $case4_pre_pid -> $case4_post_pid)"`) and before the Case 5 block (the comment `# ===== Case 5: UID mismatch =====`), insert:

```bash
# ===== Case 4b: env file changed → service restarts =====
log "case 4b: env file changed → service restarts"
# Bump the URL in the tmp config to a different (but still credential-free) URL.
sed -i 's|rabbitmq_url: "amqp://localhost:5672"|rabbitmq_url: "amqp://127.0.0.1:5672"|' "$CONFIG_FILE"
case4b_pre_pid=$(container_main_pid)
case4b_stdout="$WORK_DIR/case4b.stdout"
case4b_stderr="$WORK_DIR/case4b.stderr"
set +e
run_bootstrap_worker "$case4b_stdout" "$case4b_stderr"
case4b_exit=$?
set -e
[[ "$case4b_exit" -eq 0 ]] || fail "case 4b: exit=$case4b_exit
--- stderr ---
$(cat "$case4b_stderr")"
grep -Eq "env_changed=1" "$case4b_stdout" \
  || fail "case 4b: expected 'env_changed=1', stdout:
$(cat "$case4b_stdout")"
case4b_post_pid=$(container_main_pid)
[[ "$case4b_pre_pid" != "$case4b_post_pid" ]] \
  || fail "case 4b: MainPID unchanged after env file change ($case4b_pre_pid)"
container_exec systemctl is-active --quiet overmind-worker.service \
  || fail "case 4b: service not active after restart"
ok "case 4b passed (MainPID $case4b_pre_pid -> $case4b_post_pid)"
```

- [ ] **Step 6.4: Run cargo tests one more time to confirm nothing broke**

Run: `cargo test --workspace && cargo clippy --workspace -- -D warnings`
Expected: all green.

- [ ] **Step 6.5: Run the e2e harness if Docker is available**

This step is conditional. If the user has Docker + the `overmind` test rig set up (per the Slice 4 spec §13.5), they should run:

```bash
OVERMIND_BOOTSTRAP_E2E=1 scripts/test/bootstrap_e2e.sh
```

Expected: all 8 cases pass (1, 2, 3, 4, 4b, 5, 6, 7). Output ends with `ok case 7 passed`.

If Docker is unavailable in the user's environment, skip this step and document it in the PR description so reviewers know to run it themselves.

- [ ] **Step 6.6: Commit**

```bash
git add scripts/test/bootstrap_e2e.sh
git commit -m "$(cat <<'EOF'
Issue 14: e2e harness — Case 1 + Case 2 + new Case 4b

Case 1 gains assertions: unit file mode is 0644 root:root and contains
no amqp:// URL; /etc/overmind/worker.env is 0600 root:root and starts
with OVERMIND_MASTER_AMQP=; worker process argv has no --master-amqp.
Case 2 asserts the new env_changed=0 in the no-op summary. New Case
4b mutates only master.rabbitmq_url and asserts env_changed=1 + a
MainPID change.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Wrap-up

After Task 6's commit, the issue's acceptance criteria are satisfied:

- [x] Rendered `/etc/systemd/system/overmind-worker.service` contains no AMQP URL (drift guard `rendered_unit_contains_no_amqp_url` + e2e Case 1).
- [x] `/etc/overmind/worker.env` exists with mode `0600 root:root` and contains `OVERMIND_MASTER_AMQP=<url>` (e2e Case 1).
- [x] `ps -ef | grep overmind-worker` shows only `--id <worker-id>` (e2e Case 1).
- [x] Worker daemon journald log redacts the password component (`redact_userinfo` unit tests + manual smoke per spec §11).
- [x] Re-running `bootstrap-worker` against an unchanged config is a no-op (e2e Case 2 with `env_changed=0`).
- [x] Changing only `master.rabbitmq_url` triggers a restart (e2e Case 4b).
- [x] E2E Case 1's Slice-4 assertions (binary sha match, dirs created, service active) still pass.
- [x] Drift guard updated to forbid `OVERMIND_MASTER_AMQP=` in the bash script (Task 5.1).

Open the PR with the title `Issue #14: AMQP URL via root-only EnvironmentFile` and link the spec + this plan in the body.
