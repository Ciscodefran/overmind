# Slice 4 follow-up — move `master.rabbitmq_url` out of `overmind-worker.service` `ExecStart=` Design

**Status:** Brainstorming (awaiting user approval)
**Issue:** [#14 — Slice 4 follow-up [HIGH]: move `master.rabbitmq_url` out of `overmind-worker.service` `ExecStart=` (credential exposure)](https://github.com/Ciscodefran/overmind/issues/14)
**Parent:** PRD §15.1 (`master.rabbitmq_url`), §15.2 (`/etc/overmind/secrets.env`); supersedes Slice 4 AMQP-URL plumbing decision (D14 in `docs/superpowers/specs/2026-05-13-phase-1-slice-4-ssh-worker-bootstrap.md`).
**Blocked by:** None. Independent of Slice 5/6/7. Should land before any operator points `master.rabbitmq_url` at a broker that requires authentication.
**Authors:** Cisco (jsktec@gmail.com), Claude (Opus 4.7)
**Date:** 2026-05-14

---

## 1. Goal

Eliminate the broker-credential leak surface introduced by Slice 4. After this slice, the AMQP URL `master.rabbitmq_url` (which may carry credentials of the form `amqp://user:pass@host:5672/vhost`) reaches the worker daemon **only** through a root-only systemd `EnvironmentFile=`. No world-readable file on the worker host contains the URL, and no process argv exposes it.

By the time this slice exits:

- The rendered `/etc/systemd/system/overmind-worker.service` (mode `0644`) contains no `amqp://` substring and no `--master-amqp` flag in `ExecStart=`. It carries a single `EnvironmentFile=/etc/overmind/worker.env` directive.
- A new file `/etc/overmind/worker.env` (mode `0600` root:root) holds `OVERMIND_MASTER_AMQP=<url>`. systemd reads it as root before forking the `User=overmind` worker process; no other local user can read it.
- `ps -ef | grep overmind-worker` and `/proc/<worker-pid>/cmdline` show only `--id <worker-id>` — no URL.
- The worker daemon's first AMQP startup log line redacts the URL userinfo: `connected to amqp://***@host:5672/<vhost>` (passes through unchanged when no userinfo).
- Re-running `bootstrap-worker` against an unchanged config is still a no-op (no service restart) even though the env file is now part of the artefact set.
- Changing only `master.rabbitmq_url` in the config triggers a restart on the next bootstrap, surfaced as `env_changed=1` in the script's summary line.

## 2. Threat model

The non-privileged local user on the worker host. Two concrete recovery paths exist in the Slice 4 design:

1. **World-readable unit file.** Slice 4's bash installs the rendered unit at `/etc/systemd/system/overmind-worker.service` with mode `0644`. `cat` on any local user account recovers whatever credentials are encoded in `master.rabbitmq_url`.
2. **World-readable process argv.** Slice 4's unit renders `ExecStart=… --master-amqp <url>`. Linux exposes process argv via `/proc/<pid>/cmdline` to any local user; `ps -ef` formats it.

The PRD example URL `amqp://localhost:5672` has no credentials, so the current `docs/examples/config.minimal.yaml` and the e2e harness do not actually trigger a leak. The risk surfaces the moment an operator points `master.rabbitmq_url` at an authenticating broker (which is the only realistic production deployment).

**Out of scope for this slice:** the broader `/etc/overmind/secrets.env` story (`TELEGRAM_BOT_TOKEN`, `GITHUB_TOKEN`), broker-side credential rotation, per-worker SASL mechanisms, AMQP-over-TLS. PRD §15.2 owns those; this slice addresses the AMQP URL only.

## 3. Non-goals (scope discipline)

- **`/etc/overmind/secrets.env` for other secrets.** Phase 2 deliverable. This slice creates `/etc/overmind/` as a side effect, but it places exactly one file there.
- **Broker-side credential management.** RabbitMQ user/vhost/permission lifecycle is operator-owned and unchanged.
- **AMQP-over-TLS.** The transport stays plain `amqp://`. TLS would change the URL scheme to `amqps://`, which both the redaction helper and the env-file plumbing accept transparently.
- **Master-side broker reachability check.** Master does not connect to the broker during `bootstrap-worker`. A bad URL surfaces as an AMQP connect error in the worker's journal post-bootstrap; this matches Slice 4's existing behaviour for any misconfigured URL.
- **`master` daemon changes.** The master daemon stub is untouched. The change is confined to the `bootstrap-worker` CLI flow and the worker daemon's env-var contract.
- **Backwards-compatible env var.** No `OVERMIND_RABBITMQ_URL` fallback in the worker. Project is pre-Phase-1; no external operators depend on the old name. Issue #14 explicitly says "rename / repurpose".
- **`--master-amqp` flag removal.** The flag stays on the worker daemon for manual / CI invocation. Only the **systemd unit** stops using it.

## 4. Key design decisions

| ID | Question | Decision |
|---|---|---|
| D1 | Where does the URL live on the worker host? | A root-only file: `/etc/overmind/worker.env`, mode `0600 root:root`. Systemd reads it before forking the `User=overmind` worker process, so the URL enters the worker's environ without ever being readable by other local users. |
| D2 | Env-var name on the worker? | `OVERMIND_MASTER_AMQP`. Renames the Slice 3 `OVERMIND_RABBITMQ_URL` constant. The new name describes the value (the master's broker URL) rather than the broker product, and matches Issue #14's wording. |
| D3 | Keep the `--master-amqp` CLI flag on the worker? | Yes. The systemd unit no longer uses it, but manual invocations (CI, debugging, `cargo run -p overmind-worker --`) benefit. Precedence stays: flag > env > default. |
| D4 | Drop `OVERMIND_RABBITMQ_URL` as a legacy fallback? | Drop. Pre-Phase-1, no external operators, repo policy is "no backwards-compatibility shims when you can just change the code". One canonical name. |
| D5 | Where does redaction happen? | A new pure helper `overmind::amqp::redact_userinfo(url) -> String`. Called by the worker's first AMQP-connect log line. Hand-rolled (find `://`, find next `@` before next `/`, replace slice with `***`) — avoids a `url` crate dependency just for one log line. Returns input unchanged when no `://` or no userinfo. Returns `<redacted>` when input contains a `\n` / `\r` / `\0` (defensive). |
| D6 | How does the master ship the env file? | Same pattern as the rendered unit: master writes a local `tempfile::NamedTempFile`, scps it into the `mktemp -d` 0700 directory on the worker, passes `<env_sha>` as a fifth positional argument to the bash script, and the script verifies the sha and installs with `install -m 0600 -o root -g root`. |
| D7 | Env-file rendering format? | Literal `OVERMIND_MASTER_AMQP=<url>\n`. Unquoted. systemd's `EnvironmentFile=` parser strips trailing whitespace from unquoted values and treats the rest as literal. Master-side validator (D8) rejects values that would break this. |
| D8 | URL value validation? | Master rejects `master.rabbitmq_url` containing `\n`, `\r`, `\0`, `"`, `'`, or `\` before rendering. These either break the env-file parser or open quote-injection. The validator runs in `run_bootstrap_inner` after the worker lookup and before any SSH attempt; failure surfaces as `BootstrapError::AmqpUrlInvalid` with exit `1`. |
| D9 | Where is `/etc/overmind` created? | A new bash step `06 etc-overmind-layout`, between binary install (renumbered to `05`) and unit install (renumbered to `07`). Uses `install -d -m 0755 -o root -g root /etc/overmind`. World-traversable so `ls /etc/overmind` works for the `overmind` user; `worker.env` itself stays `0600`. |
| D10 | New script step numbering? | Renumber. The old inventory was `00..11`. The new inventory is `00..13` with `06 etc-overmind-layout` and `08 install-env-file` inserted. Step-number greps in `scripts/test/bootstrap_e2e.sh` reference only `step 01` (UID check, unchanged), so renumbering is safe. Numbers stay purely numeric — no `06b` suffix. |
| D11 | Restart trigger? | `BIN_CHANGED || UNIT_CHANGED || ENV_CHANGED`. systemd reads `EnvironmentFile=` at unit-start time, so an env-file change only takes effect on restart. The bash summary line gains a third changed-flag: `bootstrap OK worker=<id> bin_changed=N unit_changed=N env_changed=N`. |
| D12 | Drift-guard surface? | `script_does_not_embed_systemd_unit` already forbids `__OVERMIND_MASTER_AMQP__` in the bash script — keep. Add a new guard: bash must not contain a literal `OVERMIND_MASTER_AMQP=` assignment, because the env file is master-rendered (bash never substitutes the value). Update the golden fixture `crates/master/tests/fixtures/overmind-worker.rendered` to contain no `amqp://` substring and an `EnvironmentFile=/etc/overmind/worker.env` line. |
| D13 | Cargo deps? | None added. Redaction is hand-rolled; sha2 / tempfile / tokio already present from Slice 4. |
| D14 | Out-of-the-box smoke compat? | `docs/examples/config.minimal.yaml` uses `amqp://localhost:5672` (no credentials). The Slice 3 smoke and Slice 4 e2e Case 1 keep passing because the only behavioural change for a credential-free URL is "URL travels via env file instead of argv" — functionally transparent. |
| D15 | Provider-neutral language? | Per [[feedback_provider_neutral_networking]]: this design talks about "the worker host" / "the AMQP broker" / "the master's private network address" — no mention of Tailscale / Headscale / WireGuard / OpenVPN. Unchanged from Slice 4. |

## 5. File-level change map

```
docs/
└── superpowers/
    └── specs/
        └── 2026-05-14-slice-4-followup-amqp-credential-leak.md  # NEW (this doc)

systemd/
└── overmind-worker.service                                       # CHANGED — see §6.1

crates/
└── master/
    ├── src/
    │   ├── amqp.rs                                               # CHANGED — env-var const rename + redact_userinfo
    │   ├── bootstrap.rs                                          # CHANGED — render_env_file, validator, scp wiring
    │   └── lib.rs                                                # CHANGED — re-export redact_userinfo for worker
    └── tests/
        ├── bootstrap.rs                                          # CHANGED — new drift guards
        ├── cli.rs                                                # CHANGED — env-poison test renames var
        └── fixtures/
            └── overmind-worker.rendered                          # CHANGED — regenerated

crates/
└── worker/
    ├── src/
    │   ├── main.rs                                               # CHANGED — env-var rename
    │   └── runtime.rs                                            # CHANGED — log line uses redact_userinfo
    └── tests/
        └── cli.rs                                                # UNCHANGED — flag retained

scripts/
├── worker-bootstrap.sh                                           # CHANGED — new steps + ENV_CHANGED + summary
└── test/
    └── bootstrap_e2e.sh                                          # CHANGED — Case 1 + Case 2 + new Case 4b
```

## 6. Concrete changes

### 6.1 `systemd/overmind-worker.service`

Old:

```
ExecStart=/usr/local/bin/overmind-worker --id __OVERMIND_WORKER_ID__ --master-amqp __OVERMIND_MASTER_AMQP__
```

New:

```
EnvironmentFile=/etc/overmind/worker.env
ExecStart=/usr/local/bin/overmind-worker --id __OVERMIND_WORKER_ID__
```

`EnvironmentFile=` lives in the `[Service]` block alongside `ExecStart=`. No leading `-` (the file is **required**; bootstrap fails earlier if it can't be written). `__OVERMIND_MASTER_AMQP__` marker is gone from the unit; remains forbidden in `worker-bootstrap.sh` by the existing drift guard.

### 6.2 `crates/master/src/amqp.rs`

Rename:

```rust
// before
pub const AMQP_URL_ENV: &str = "OVERMIND_RABBITMQ_URL";

// after
pub const AMQP_URL_ENV: &str = "OVERMIND_MASTER_AMQP";
```

Add:

```rust
/// Redact the userinfo component of an AMQP URL for log output.
/// Pure function; returns the input unchanged when no userinfo is
/// present, returns `<redacted>` for inputs containing `\n`, `\r`, or
/// `\0` (defensive — those should never appear in a validated URL).
pub fn redact_userinfo(url: &str) -> String { ... }
```

Implementation (no new deps):

1. If `url` contains any of `'\n'`, `'\r'`, `'\0'` → return `"<redacted>".to_string()`.
2. Find `"://"`; if absent, return `url.to_string()`.
3. From the byte after `"://"`, find `'@'`; if absent or it appears after the next `'/'`, return `url.to_string()`.
4. Replace the slice between `"://"` and `'@'` with `"***"`.

Unit tests:

- `amqp://user:pass@host:5672/vhost` → `amqp://***@host:5672/vhost`
- `amqps://u:p@h:5671` → `amqps://***@h:5671`
- `amqp://localhost:5672` → `amqp://localhost:5672`
- `amqp://localhost:5672/` → unchanged
- `not-a-url` → unchanged
- `amqp://u:p@a/b@c` → only the first `@` (before the first `/`) counts → `amqp://***@a/b@c`
- input with `\n` → `<redacted>`

### 6.3 `crates/master/src/bootstrap.rs`

Signature change:

```rust
// before
pub fn render_unit_template(worker_id: &str, master_amqp: &str) -> Result<String, BootstrapError>;

// after
pub fn render_unit_template(worker_id: &str) -> Result<String, BootstrapError>;
```

The percent-escape logic for `%2f` in vhost names goes away with the marker; URLs in env files don't need systemd specifier escaping.

New functions:

```rust
/// Render the contents of `/etc/overmind/worker.env`.
/// Output: `"OVERMIND_MASTER_AMQP=<url>\n"`.
pub fn render_env_file(master_amqp: &str) -> String;

/// Reject URLs containing characters that would break the systemd
/// `EnvironmentFile=` parser or enable quote-injection. Called from
/// `run_bootstrap_inner` before any SSH attempt.
pub fn validate_amqp_url_for_envfile(url: &str) -> Result<(), BootstrapError>;
```

Validator rejects any of `\n`, `\r`, `\0`, `"`, `'`, `\`. New error variant:

```rust
BootstrapError::AmqpUrlInvalid { reason: String }   // exit 1
```

`run_bootstrap_inner` flow becomes (changes in **bold**):

1. Lookup + enabled + Ubuntu checks (unchanged).
2. **Validate `cfg.master.rabbitmq_url` via `validate_amqp_url_for_envfile`.** Fail fast.
3. `resolve_ssh_identity` (unchanged).
4. Verify master worker binary exists (unchanged).
5. **Render unit** (now single-arg) → `unit_text`, `unit_sha`.
6. **Render env file** → `env_text` (= `"OVERMIND_MASTER_AMQP=<url>\n"`), `env_sha`.
7. sha256 the binary (unchanged) → `bin_sha`.
8. Write three local `NamedTempFile`s: binary copy, rendered unit, **rendered env file**.
9. `mktemp -d` a 0700 remote tmpdir (unchanged).
10. Three scp transfers: binary, unit, **env file**. Remote name for env file: `<remote_tmpdir>/worker.env`.
11. `ssh ... bash -s -- <worker_id> <bin_sha> <unit_sha> <env_sha> <remote_tmpdir>`.

Existing `render_unit_template_*` tests update:

- `render_unit_template_substitutes_placeholders`: assert no `__OVERMIND_WORKER_ID__` left, assert `--id worker-01` present, assert `EnvironmentFile=/etc/overmind/worker.env` present, assert **no** `--master-amqp` substring, assert **no** `amqp://` substring.
- `render_unit_template_rejects_unsubstituted_marker`: still relevant; keep.
- `render_unit_template_escapes_percent_in_amqp`, `render_unit_template_passes_through_amqp_without_percent_unchanged`: **delete**. The URL no longer enters the unit.
- `render_unit_template_matches_vendored_file`: keep, regenerate the fixture.

New tests:

- `render_env_file_emits_canonical_line(url) == "OVERMIND_MASTER_AMQP=<url>\n"`.
- `render_env_file_for_credential_url` round-trip a credential URL.
- `validate_amqp_url_for_envfile_accepts_typical_urls`.
- `validate_amqp_url_for_envfile_rejects_newline`, `…rejects_double_quote`, `…rejects_backslash`, `…rejects_single_quote`, `…rejects_null`.

### 6.4 `crates/master/tests/fixtures/overmind-worker.rendered`

Regenerate from the new template with `worker_id = "worker-test"` (no second arg). New contents:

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

### 6.5 `crates/master/tests/bootstrap.rs`

Update `script_does_not_embed_systemd_unit` to include a new forbidden marker:

```rust
let forbidden_markers = [
    "ExecStart=/usr/local/bin/overmind-worker",
    "__OVERMIND_WORKER_ID__",
    "__OVERMIND_MASTER_AMQP__",
    "OVERMIND_MASTER_AMQP=",   // env file is master-rendered, not bash-rendered
    "WantedBy=multi-user.target",
];
```

Add a new test:

```rust
#[test]
fn rendered_unit_contains_no_amqp_url() {
    let rendered = render_unit_template("worker-test").unwrap();
    assert!(!rendered.contains("amqp://"),
        "rendered unit must not contain any AMQP URL substring: {rendered}");
    assert!(rendered.contains("EnvironmentFile=/etc/overmind/worker.env"),
        "rendered unit must reference the env file: {rendered}");
    assert!(!rendered.contains("--master-amqp"),
        "rendered unit must not have --master-amqp on ExecStart=: {rendered}");
}
```

### 6.6 `crates/master/tests/cli.rs`

Line 304 (env-poison test) renames the var name:

```rust
.env("OVERMIND_MASTER_AMQP", "amqp://poison-broker-must-not-be-used:5672")
```

Semantic assertion is unchanged (master must not read the worker env var).

### 6.7 `crates/worker/src/main.rs`

Update the precedence comment and env-var pull. The clap flag and the function shape are unchanged:

```rust
/// Master broker URL (AMQP). Falls back to the
/// `OVERMIND_MASTER_AMQP` env var, then to `amqp://localhost:5672`.
#[arg(long = "master-amqp", value_name = "URL")]
master_amqp: Option<String>,
```

The env-var name is pulled from `overmind::amqp::AMQP_URL_ENV` (already the case), so the rename in §6.2 propagates with no other code change.

### 6.8 `crates/worker/src/runtime.rs`

The first AMQP connect log line is updated to redact userinfo. The exact line shape is the existing one with `master_amqp` swapped for `overmind::amqp::redact_userinfo(&master_amqp)`. Single call site; the redaction helper is a pure function so no async / error plumbing.

### 6.9 `scripts/worker-bootstrap.sh`

Positional args change from 4 to 5:

```bash
if [[ $# -ne 5 ]]; then
  printf '[ERR] usage: worker-bootstrap.sh <worker-id> <bin-sha> <unit-sha> <env-sha> <remote-tmpdir> (got %d args)\n' "$#" >&2
  exit 2
fi
WORKER_ID="$1"
EXPECTED_BIN_SHA="$2"
EXPECTED_UNIT_SHA="$3"
EXPECTED_ENV_SHA="$4"
REMOTE_TMPDIR="$5"
REMOTE_TMP_BIN="${REMOTE_TMPDIR}/overmind-worker"
REMOTE_TMP_UNIT="${REMOTE_TMPDIR}/overmind-worker.service"
REMOTE_TMP_ENV="${REMOTE_TMPDIR}/worker.env"
```

New global:

```bash
ENV_CHANGED=0
INSTALL_ENV=/etc/overmind/worker.env
```

New step inventory (numbers shown literally; `step_NN_<name>` function names follow):

```
00 preflight                  (unchanged)
01 uid-check                  (unchanged)
02 apt-install                (unchanged)
03 docker-group               (unchanged)
04 var-overmind-layout        (unchanged)
05 install-worker-binary      (unchanged content; was step 05)
06 etc-overmind-layout        (NEW)
07 install-systemd-unit       (was step 06)
08 install-env-file           (NEW)
09 daemon-reload              (was step 07; also reloads on ENV_CHANGED so the next start picks up env)
10 enable                     (was step 08)
11 start-or-restart           (was step 09; restarts on BIN_CHANGED || UNIT_CHANGED || ENV_CHANGED)
12 verify-active              (was step 10)
13 summary                    (was step 11; new env_changed=N in line)
```

`step_06_etc_overmind_layout`:

```bash
step_06_etc_overmind_layout() {
  CURRENT_STEP="06 etc-overmind-layout"
  log_step 6 etc-overmind-layout
  $SUDO install -d -m 0755 -o root -g root /etc/overmind
}
```

`step_08_install_env_file` (parallels `step_07_install_systemd_unit`):

```bash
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

`step_09_daemon_reload` reloads on `UNIT_CHANGED` only (env-file is not a systemd unit; `daemon-reload` is for unit-file changes. systemd re-reads `EnvironmentFile=` on every service start, so the restart in step 11 picks up env-file changes without a reload).

`step_11_start_or_restart`:

```bash
if [[ "$BIN_CHANGED" -eq 1 || "$UNIT_CHANGED" -eq 1 || "$ENV_CHANGED" -eq 1 ]]; then
  $SUDO systemctl restart overmind-worker.service
  log_info 11 start-or-restart "restarted (bin_changed=$BIN_CHANGED unit_changed=$UNIT_CHANGED env_changed=$ENV_CHANGED)"
elif ! $SUDO systemctl is-active --quiet overmind-worker.service; then
  $SUDO systemctl start overmind-worker.service
  log_info 11 start-or-restart "started cold"
else
  log_skip 11 start-or-restart "service already active and unchanged; not restarting"
fi
```

`step_13_summary`:

```bash
printf 'bootstrap OK worker=%s bin_changed=%d unit_changed=%d env_changed=%d\n' "$WORKER_ID" "$BIN_CHANGED" "$UNIT_CHANGED" "$ENV_CHANGED"
```

`main()` call list grows by two:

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

### 6.10 `scripts/test/bootstrap_e2e.sh`

Case 1 additional assertions:

```bash
# Unit installed mode + no credentials.
container_exec stat -c '%U:%G %a' /etc/systemd/system/overmind-worker.service \
  | grep -qx "root:root 644" \
  || fail "case 1: unit file wrong owner/mode"
if container_exec grep -q 'amqp://' /etc/systemd/system/overmind-worker.service; then
  fail "case 1: unit file leaks amqp:// URL"
fi

# Env file mode + content.
container_exec stat -c '%U:%G %a' /etc/overmind/worker.env \
  | grep -qx "root:root 600" \
  || fail "case 1: /etc/overmind/worker.env wrong owner/mode"
container_exec grep -qE '^OVERMIND_MASTER_AMQP=' /etc/overmind/worker.env \
  || fail "case 1: env file missing OVERMIND_MASTER_AMQP="

# Process argv hides the URL.
worker_pid=$(container_exec systemctl show -p MainPID --value overmind-worker.service | tr -d '\r')
if container_exec tr '\0' ' ' </proc/$worker_pid/cmdline 2>/dev/null | grep -q -- '--master-amqp'; then
  fail "case 1: worker process argv leaks --master-amqp"
fi
```

Case 2 substring assertion updated:

```bash
grep -Eq "bin_changed=0 unit_changed=0 env_changed=0" "$case2_stdout" \
  || fail "case 2: expected 'bin_changed=0 unit_changed=0 env_changed=0', stdout: ..."
```

New **Case 4b** (env-file change only):

```bash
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
[[ "$case4b_exit" -eq 0 ]] || fail "case 4b: exit=$case4b_exit ..."
grep -Eq "env_changed=1" "$case4b_stdout" \
  || fail "case 4b: expected 'env_changed=1', stdout: ..."
case4b_post_pid=$(container_main_pid)
[[ "$case4b_pre_pid" != "$case4b_post_pid" ]] \
  || fail "case 4b: MainPID unchanged after env file change"
container_exec systemctl is-active --quiet overmind-worker.service \
  || fail "case 4b: service not active after restart"
ok "case 4b passed (MainPID $case4b_pre_pid -> $case4b_post_pid)"
```

Case 4b runs after Case 4 and before Case 5; subsequent cases don't depend on the URL value.

## 7. Drift guards (compile / test-time)

| Guard | Location | Catches |
|---|---|---|
| `script_does_not_embed_systemd_unit` (existing) | `crates/master/tests/bootstrap.rs` | A future edit re-introduces unit body, `__OVERMIND_*__` markers, **or** an `OVERMIND_MASTER_AMQP=` assignment in bash. |
| `rendered_unit_contains_no_amqp_url` (new) | `crates/master/tests/bootstrap.rs` | The unit template re-acquires the URL or the `--master-amqp` flag, or the `EnvironmentFile=` line is removed. |
| Golden fixture `overmind-worker.rendered` (existing) | `crates/master/tests/bootstrap.rs::render_unit_template_matches_vendored_file` | Any drift between the in-tree template and the golden file. |
| `render_env_file_emits_canonical_line` (new) | `crates/master/src/bootstrap.rs` `#[cfg(test)]` | The env-file line format changes silently. |

## 8. Exit codes & errors

- New `BootstrapError::AmqpUrlInvalid { reason }` → exit `1`. Message: `master.rabbitmq_url contains characters unsafe for systemd EnvironmentFile: <reason>`. Surfaced before any SSH attempt.
- Existing variants and exit codes unchanged.

## 9. Migration

Single-step, no operator action required:

- Upgrade the master binary in place (Slice 1's `install.sh` handles this).
- Re-run `overmind --config <path> bootstrap-worker <id>` against each worker. The bootstrap is idempotent in everything except the env-file shape:
  - The new run detects an absent `/etc/overmind/worker.env`, installs it (`env_changed=1`), and restarts the service so it picks up the env-file path.
  - The old `ExecStart=` is replaced by the new one (`unit_changed=1`).
  - The summary line shows both flags set for the migration run; subsequent runs are no-ops.

There is no compat shim; an operator who upgrades only the master binary without re-running `bootstrap-worker` keeps the old (leaky) unit on the worker. This is acceptable — the worker is mutated only via `bootstrap-worker` by design.

## 10. Risks & mitigations

| Risk | Mitigation |
|---|---|
| Env-file value parsing surprise (special chars in URL). | Master-side validator rejects `\n` `\r` `\0` `"` `'` `\` before render. RFC 3986-compliant URLs are a subset of what's accepted. |
| Operator forgets to re-bootstrap workers after master upgrade. | The credential leak persists silently. Mitigated by issue-tracker visibility and the design's pre-Phase-1 scope (no production deployments yet). Future Slice 7 master-daemon could re-bootstrap on startup. |
| Env file readable mid-install (TOCTOU). | scp lands in a `mktemp -d` 0700 directory owned by the SSH user. `install -m 0600` atomic rename into `/etc/overmind/`. The window where a 0600 file exists in a 0700 dir owned by `overmind` is closed by step 08 itself. |
| Lapin / worker daemon caches the URL in a way that the redaction helper misses (debug log somewhere else). | Worker daemon has exactly one AMQP-connect log site post-Slice-3; the redaction lives there. A grep test could enforce no other `master_amqp` formatting — out of scope for now, add only if a second site appears. |
| systemd `EnvironmentFile=` precedence vs `Environment=`. | The unit uses only `EnvironmentFile=`. No `Environment=` directives elsewhere in the unit. |

## 11. Test plan

Cargo (offline):

- `cargo build --workspace`
- `cargo test --workspace`
- `cargo clippy --workspace -- -D warnings`

E2E (opt-in, requires Docker):

- `OVERMIND_BOOTSTRAP_E2E=1 scripts/test/bootstrap_e2e.sh` — passes Cases 1, 2, 3, 4, 4b, 5, 6, 7.

Manual smoke (single command):

- Configure a worker entry with `master.rabbitmq_url: "amqp://user:pass@<broker-host>:5672/%2fvhost"`. Run bootstrap. Verify the worker connects (broker log shows the auth) and `journalctl -u overmind-worker -n 20` shows `amqp://***@<broker-host>:5672/%2fvhost` — no plaintext password.

## 12. Open questions

None. The issue is well-specified and this design accepts it as written, with the small clarifications captured in §4.

## 13. References

- Issue #14 — Slice 4 follow-up [HIGH]: move `master.rabbitmq_url` out of `overmind-worker.service` `ExecStart=`.
- Slice 4 design: `docs/superpowers/specs/2026-05-13-phase-1-slice-4-ssh-worker-bootstrap.md` (D14 superseded).
- PRD §15.1 `master.rabbitmq_url`, §15.2 `/etc/overmind/secrets.env`.
- Codex adversarial review on PR #13 — finding [HIGH] 1.
