# Phase 1 / Slice 5 — NFS export + worker fstab mount + tracer reads NFS marker

**Status:** Brainstorming (awaiting user approval)
**Issue:** [#5 — Phase 1 / Slice 5: NFS export + worker fstab mount + tracer reads NFS marker](https://github.com/Ciscodefran/overmind/issues/5)
**Parent:** PRD §16 Phase 1 (Cluster Foundation); cluster topology + bootstrap `Brainstorming.md` §5.2; container model §6
**Blocked by:** [#4](https://github.com/Ciscodefran/overmind/issues/4) (closed — Slice 4 SSH worker bootstrap)
**Authors:** Cisco (jsktec@gmail.com), Claude (Opus 4.7)
**Date:** 2026-05-15

---

## 1. Goal

Wire NFS into the tracer-bullet flow so that the cluster proves end-to-end shared storage works between master and worker. By the time this slice exits:

- The master's `/srv/overmind/test-marker.txt` exists with content `overmind-master-<unix-ts>`, owned `1000:1000`, mode `0644`. `scripts/install.sh` writes it on first run; a new master CLI `overmind reset-nfs-marker` overwrites with a fresh timestamp on demand.
- Re-bootstrapping an Ubuntu worker via `overmind bootstrap-worker <id>` plants an idempotent `/etc/fstab` entry for `<master-nfs-host>:/srv/overmind /mnt/overmind nfs4 _netdev,nfsvers=4.2,hard,intr 0 0`, runs `mount -a`, and verifies that the marker file is reachable through the mount with owner UID 1000.
- A new `overmind submit-test-job --assert-nfs <worker-id>` flag has the worker spawn the tracer container with `-v /mnt/overmind:/mnt/overmind:ro`, run `cat /mnt/overmind/test-marker.txt`, and return the contents back through `test.results.<job_id>` alongside the exit code. The master compares the returned content against `/srv/overmind/test-marker.txt` it can read locally, and exits 1 on mismatch.
- Removing the marker before submitting a job fails the job with `marker missing: /mnt/overmind/test-marker.txt`, not a generic non-zero exit.
- Stopping the NFS server mid-job kills the worker's container within ~17 s and surfaces `NFS unreachable (in-flight)` in the worker's logs, well before the master's 30 s submit timeout fires.
- Re-running bootstrap on an already-correctly-mounted worker is a no-op for the fstab block (exactly one managed block, no duplicates) and does not unmount or remount.

The Slice 1 NFS-export config and Slice 4 worker bootstrap stay unchanged at the seams — Slice 5 adds steps and fields; it does not rewrite either.

## 2. Non-goals (scope discipline)

- **No master daemon.** PRD §16 Phase 1 deliverables do not include a long-running master daemon (only config loader, SSH bootstrap orchestrator, RabbitMQ + NFS server, Docker registry). The issue body's "Master daemon writes `/srv/overmind/test-marker.txt` on startup" intent is fulfilled by `install.sh` step + `overmind reset-nfs-marker` CLI. The future Phase 2 master daemon will move marker-on-startup into that daemon when it lands; the spec calls out that handoff explicitly so it is not lost.
- **No `--user 1000:1000` on the tracer container.** PRD §6 container UID/GID plumbing lands in a later slice. Slice 5 only verifies the *file* owner UID on the NFS mount (the AC), not the container user.
- **No protocol redesign.** `Job` and `JobResult` gain one additive field each; both are `#[serde(default)]` and `skip_serializing_if`-elided so old payloads parse cleanly and a new master speaking to an old worker degrades gracefully (worker ignores `assert_nfs`, returns no `tracer_stdout`, master diff fails with a clear mismatch). The wire-compat story is acceptable because Phase 1 has exactly one in-tree worker — there is no fleet of older workers to coordinate against.
- **No mount-option deviation from PRD.** `nfsvers=4.2,hard,intr` matches `Brainstorming.md` §5.2. The in-flight NFS-unreachable behaviour is provided by a worker-side watchdog, not by `soft,timeo=…` mount tuning.
- **No removal of the slice 4 `OVERMIND_RABBITMQ_URL` env fallback.** Out of scope for slice 5.
- **No macOS worker bootstrap.** Slice 4's Ubuntu-only constraint still applies; the macOS branch lands in Phase 2d.
- **No bulk worker fan-out (`overmind bootstrap-all`).** Still one worker per invocation.
- **No `submit-test-job` redesign.** `--assert-nfs` is a single additive flag.
- **No `nfs_host` host-syntax validation.** Operators may use IP, DNS name, or any other reachable string; the mount itself proves the host is right.

## 3. Architectural decisions

| #   | Question                                | Decision                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
|-----|-----------------------------------------|-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| D1  | Marker generator?                       | `scripts/install.sh` adds `step 06.7 "test-marker"` (between `06.5 docker-group` and `07 rust-toolchain` — chosen over renumbering 07-12 to keep this slice's diff small, matching the precedent set by step 06.5). Step writes `/srv/overmind/test-marker.txt` (content `overmind-master-<unix-ts>\n`, owner `1000:1000`, mode `0644`) when absent. New master CLI `overmind reset-nfs-marker` overwrites with a fresh timestamp every invocation. Rationale: a CLI gives operators a clean reset path for the AC's "removing the marker → 'marker missing' error" scenario.                                                                                                                                                                                       |
| D2  | New config field for NFS host?          | `MasterSection.nfs_host: Option<String>` with `#[serde(default)]`. **Schema-optional, command-required.** Pre-Slice-5 configs (no `nfs_host`) continue to load cleanly for commands that don't need it (`status`, plain `submit-test-job`, `reset-nfs-marker`). `bootstrap-worker` requires `Some(non_empty)` and fast-fails with `BootstrapError::MissingNfsHost` ("master.nfs_host must be set in {path} for bootstrap-worker") BEFORE any SSH/scp attempt. `validate()` still rejects `Some("")`/`Some("   ")` so a typoed empty value doesn't reach bootstrap. The example `config.minimal.yaml` includes `nfs_host: "localhost"` with a comment explaining the "optional but required-for-bootstrap" status. Earlier draft made it strictly required at the schema level (post-merge adversarial review flagged this as breaking `status`/`submit-test-job` for existing operators — see Codex r2 finding #2). Deriving from `rabbitmq_url` was rejected — parsing `amqp://user:pw@host:port/vhost` is fragile and conflates broker reachability with NFS reachability (which can legitimately differ).                                                                                                                                                                                                                                       |
| D3  | Fstab idempotency?                      | Managed-block markers `# >>> overmind nfs <<<` / `# >>> end overmind nfs <<<` in `/etc/fstab`. The new worker-bootstrap step (a) creates `/mnt/overmind` (mode 0755, root:root) idempotently, (b) compares the desired block text against the current block (extracted via `sed -n`), (c) ONLY when they differ: deletes the old block via `sed -i` and appends the desired block, (d) runs `mount -a` ONLY when the block changed OR the mountpoint is not yet live, (e) always runs the cheap verification (mountpoint + marker stat). A re-bootstrap of a correctly-mounted worker thus performs zero fstab writes and zero mount syscalls — only the two stat verifications. AC: "exactly one entry for `/mnt/overmind`" verified by grep. Alternate (line-level matching) was rejected because operators may legitimately have other lines mentioning `/mnt/overmind` for unrelated reasons. |
| D4  | Post-mount marker UID verification?     | After `mount -a` succeeds (verified by `mountpoint -q /mnt/overmind`), bootstrap runs `stat -c '%u' /mnt/overmind/test-marker.txt`. Required: file exists AND owner UID is `1000`. ENOENT → `[ERR] step_NN fstab-mount: marker missing at /mnt/overmind/test-marker.txt — master needs install.sh step 06.7 or 'overmind reset-nfs-marker'`. UID mismatch → `[ERR] ... marker owner UID=X, expected 1000`. This is the AC's "catches numeric UID mismatch early" requirement.                                                                                                                                                                                                                                                                                       |
| D5  | Worker-bootstrap.sh positional args?    | Positional count goes from 5 → 6. New arg `NFS_HOST` inserted at slot 6 (after `REMOTE_TMPDIR`). The master's `bootstrap.rs` reads `cfg.master.nfs_host` and passes it verbatim. The script's preflight validates `NFS_HOST` is non-empty (same pattern as the other positional args).                                                                                                                                                                                                                                                                                                                                                                                                                                                                             |
| D6  | `Job` protocol change?                  | `Job` gains `assert_nfs: bool` with `#[serde(default, skip_serializing_if = "std::ops::Not::not")]`. Defaults to `false`; old payloads parse cleanly; new master sending to old worker → worker ignores field, returns no `tracer_stdout`, master diff catches the mismatch. The wire is JSON over AMQP; no schema registry; additive change.                                                                                                                                                                                                                                                                                                                                                                                                                      |
| D7  | `JobResult` protocol change?            | `JobResult` gains `tracer_stdout: Option<String>` with `#[serde(default, skip_serializing_if = "Option::is_none")]`. Captures the container's stdout up to `MAX_STDOUT_BYTES = 4096`. Marker content is ~40 bytes, so the cap is comfortable — and bounded so an accidental large-output cmd cannot bloat AMQP messages. Truncation appends a literal `[truncated]` suffix so the master's diff can distinguish "match" from "truncated string that happens to share a prefix".                                                                                                                                                                                                                                                                                    |
| D8  | Bind-mount delivery to the container?   | When `Job.assert_nfs == true`, `DockerSpawner` runs the variant `run_with_assertions(image, cmd, on_started)` which (a) configures a single read-only bind `Mount { source: "/mnt/overmind", target: "/mnt/overmind", read_only: true, type: Bind, ..Default::default() }`, (b) captures stdout via `attach_container` (see D9), (c) drops `auto_remove=true` and instead `remove_container(id, force=true)` after wait. When `assert_nfs == false`, the existing single-line `run(...)` code path is preserved verbatim — no behavioural diff for non-assertion jobs.                                                                                                                                                                                              |
| D9  | Container stdout capture?               | bollard's `attach_container` with `AttachContainerOptions { stdout: Some(true), stream: Some(true), logs: Some(true), ..Default::default() }`. We subscribe to attach BEFORE `start_container` (mirroring the existing wait-before-start ordering for fast-exit safety), then drain the multiplexed stream into a `Vec<u8>` up to `MAX_STDOUT_BYTES`. Past the cap we keep draining (so the container is not blocked on stdout backpressure) but discard the bytes. Final string built via `String::from_utf8_lossy`. Stderr is discarded by attach (`stdout: Some(true)` only) — the container's exit code carries error signalling adequately for Slice 5.                                                                                                        |
| D10 | Worker preflight (assert_nfs=true)?     | Before any container call: `tokio::time::timeout(Duration::from_secs(2), tokio::fs::metadata("/mnt/overmind/test-marker.txt"))`. Outcomes: `Ok(Ok(_))` → continue; `Ok(Err(e)) if e.kind() == NotFound` → publish `JobResult { status: Failure, error: Some("marker missing: /mnt/overmind/test-marker.txt"), tracer_stdout: None, .. }`; `Ok(Err(e))` → `error: NFS unreachable: <kind>`; `Err(_) /* timeout */` → `error: NFS unreachable: metadata timeout after 2s`. No container is spawned in any failure case. Covers the AC's "marker missing" case outright.                                                                                                                                                                                                |
| D11 | In-flight watchdog?                     | When `assert_nfs == true`, the worker spawns a probe task alongside `wait_container`: every `NFS_PROBE_INTERVAL = 5s`, run `tokio::time::timeout(Duration::from_secs(2), tokio::fs::metadata("/mnt/overmind/test-marker.txt"))`. Track consecutive failures; at `NFS_PROBE_FAILS_BEFORE_KILL = 3` → `docker.kill_container(id, signal: Some("SIGKILL"))`, then drain the wait future and publish `error: "NFS unreachable (in-flight): probe failed 3× over ~15s, container killed"`. Math: worst case 3 × (5 s interval + 2 s timeout) ≈ 21 s, well below the master's 30 s submit deadline. Transient single-probe failures during a healthy NFS do not trip the kill. `hard,intr` mount options are preserved (data integrity); the watchdog is the deadline. **Scope note:** Slice 5's default assertion command (`cat /mnt/overmind/test-marker.txt`) returns in well under one probe interval on a healthy NFS, so the watchdog rarely fires in production. Its primary value is for the in-flight surface that grows in Phase 2 (long-running container reads against NFS). E2E Case 3 (§17.4) deliberately exercises the watchdog using a long-running test command injected via the existing `OVERMIND_TEST_CMD` env (defined in `crates/master/src/submit.rs`). |
| D12 | `reset-nfs-marker` CLI?                 | New `Commands::ResetNfsMarker` on the master CLI. Resolves the marker path from `cfg.master.nfs_export.join("test-marker.txt")` (typically `/srv/overmind/test-marker.txt`). Writes `format!("overmind-master-{}\n", now_unix_secs())`, then `chown` to `1000:1000` and `chmod 0644`. Permission check: requires euid 0 OR ownership of `nfs_export` — error `reset-nfs-marker requires root or ownership of <path>` otherwise. Exit codes: 0 success, 1 IO/permission error, 2 config error.                                                                                                                                                                                                                                                                       |
| D13 | UID separation policy?                  | Per `[[feedback_uid_separation]]`: the marker file is owned `1000:1000` (cluster runtime UID for NFS file ownership). Slice 1's master `overmind` system user retains its allocator-chosen UID; slice 5 does NOT change that. The marker's `1000:1000` ownership is set explicitly by `install.sh` step 06.7 and `reset-nfs-marker` via `chown`, regardless of who runs them, because the NFS permission contract requires owner=1000 on the wire (workers see numeric UIDs through NFSv4 without idmapd).                                                                                                                                                                                                                                                          |
| D14 | Provider-neutral language?              | Per `[[feedback_provider_neutral_networking]]`: spec, script, config docs say "the master's private-network-reachable host" — no Tailscale/Headscale/WireGuard bake-in. `master.nfs_host` is operator input.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| D15 | Test-script privilege boundary?         | Per `[[feedback_test_scripts_use_overmind_user]]`: any new docker/ssh/scp invocations in `slice5_e2e.sh` go through `sudo -u overmind`, matching slice 4's harness.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| D16 | CLI surface deltas?                     | (a) `submit-test-job --assert-nfs` — boolean flag, exits 1 on master-side diff mismatch (with a tracing::error showing both expected and got values). (b) `reset-nfs-marker` — new subcommand, no args, uses the global `--config <path>`. No `--dry-run` for either, per slice 4's precedent.                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| D17 | Exit codes?                             | `0` success; `1` runtime failure (mismatch, container failure, NFS unreachable, missing marker, permission error on reset); `2` usage / config error (clap parse, missing config, validate). Matches Slice 3/4 policy.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                             |
| D18 | E2E harness shape?                      | Extend `scripts/test/bootstrap_e2e.compose.yaml` with a `nfs-server` service (Ubuntu image, `nfs-kernel-server` exporting `/srv/overmind` to the compose network's worker IP). Add `slice5_e2e.sh` (opt-in via `OVERMIND_E2E=1`) that drives master install + worker bootstrap + 4 cases: happy path, marker removed, NFS server stopped before submit, re-bootstrap idempotency. Fresh-VM smoke remains the manual gold standard.                                                                                                                                                                                                                                                                                                                                  |

## 4. Repository layout (post-Slice-5)

```
overmind/
├── crates/
│   ├── master/
│   │   ├── src/
│   │   │   ├── lib.rs                  edited:  + pub mod nfs;
│   │   │   ├── config.rs               edited:  + MasterSection.nfs_host + validate
│   │   │   ├── protocol.rs             edited:  + Job.assert_nfs + JobResult.tracer_stdout
│   │   │   ├── submit.rs               edited:  + --assert-nfs flag + marker diff
│   │   │   ├── bootstrap.rs            edited:  + pass nfs_host as 6th positional arg
│   │   │   ├── nfs.rs                  NEW:     read_local_marker(), reset_marker(), marker_path()
│   │   │   └── main.rs                 edited:  + Commands::ResetNfsMarker { } + --assert-nfs
│   │   └── tests/
│   │       ├── protocol.rs             edited:  + assert_nfs / tracer_stdout round-trip + backwards-compat
│   │       ├── config.rs               edited:  + nfs_host empty/missing tests
│   │       ├── bootstrap.rs            edited:  + worker-bootstrap.sh receives 6th arg, script does not embed nfs_host
│   │       ├── nfs.rs                  NEW:     reset_marker writes 1000:1000 + ts content + permission errors
│   │       └── cli.rs                  edited:  + submit-test-job --assert-nfs + reset-nfs-marker tests
│   └── worker/
│       └── src/
│           ├── docker.rs               edited:  + run_with_assertions(...) variant
│           └── runtime.rs              edited:  + preflight + watchdog when assert_nfs=true
├── scripts/
│   ├── install.sh                      edited:  + step 06.7 test-marker (write if absent, fix ownership/mode every run)
│   └── worker-bootstrap.sh             edited:  + step NN fstab-mount + 6th positional arg
├── scripts/test/
│   ├── bootstrap_e2e.compose.yaml      edited:  + nfs-server service
│   ├── bootstrap_e2e.sh                edited:  + post-bootstrap mount + marker assertions
│   └── slice5_e2e.sh                   NEW:     opt-in (OVERMIND_E2E=1) — full flow incl. NFS down case
├── docs/
│   ├── examples/
│   │   └── config.minimal.yaml         edited:  + nfs_host: "localhost"
│   └── superpowers/
│       ├── plans/                      …existing + Slice 5 plan written next…
│       └── specs/
│           ├── 2026-05-09-master-self-install-design.md
│           ├── 2026-05-13-phase-1-slice-2-tracer-bullet.md
│           ├── 2026-05-13-phase-1-slice-3-yaml-config.md
│           ├── 2026-05-13-phase-1-slice-4-ssh-worker-bootstrap.md
│           ├── 2026-05-14-slice-4-followup-amqp-credential-leak.md
│           ├── 2026-05-14-slice-4-followup-worker-readiness-probe.md
│           └── 2026-05-15-phase-1-slice-5-nfs-tracer-marker.md   (this file)
```

## 5. Wire-protocol changes (additive)

`crates/master/src/protocol.rs`:

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    pub job_id: String,
    pub worker_id: String,
    pub image: String,
    pub cmd: Vec<String>,
    pub submitted_at: String,
    pub deadline_at: String,
    pub timeout_ms: u64,

    /// When true, the worker (a) bind-mounts /mnt/overmind:ro into the
    /// container, (b) captures its stdout into JobResult.tracer_stdout,
    /// (c) runs an NFS preflight and an in-flight watchdog. Default false
    /// preserves the Slice 2/3/4 tracer behaviour.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub assert_nfs: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobResult {
    pub job_id: String,
    pub worker_id: String,
    pub status: JobStatus,
    pub exit_code: Option<i64>,
    pub container_id: Option<String>,
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
    pub error: Option<String>,

    /// First MAX_STDOUT_BYTES (4096) of the container's stdout, captured
    /// only when Job.assert_nfs was true. None when assert_nfs was false
    /// or capture failed. Truncated outputs end with the literal
    /// "[truncated]" suffix so the master diff can distinguish prefix
    /// matches from real matches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracer_stdout: Option<String>,
}
```

Both fields are additive and default-friendly. `Job` and `JobResult` do NOT use `#[serde(deny_unknown_fields)]` (verified by reading the file), so the change does not break the "old payload → new type" direction either.

## 6. Master config change

`crates/master/src/config.rs` — `MasterSection`:

```rust
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MasterSection {
    pub bind_addr: String,
    pub rabbitmq_url: String,
    pub database_url: String,
    pub docker_registry: String,
    pub nfs_export: String,
    pub nfs_host: String, // NEW
}
```

`validate()` extends the existing master-fields loop:

```rust
let master_fields = [
    ("bind_addr", &cfg.master.bind_addr),
    ("rabbitmq_url", &cfg.master.rabbitmq_url),
    ("database_url", &cfg.master.database_url),
    ("docker_registry", &cfg.master.docker_registry),
    ("nfs_export", &cfg.master.nfs_export),
    ("nfs_host", &cfg.master.nfs_host), // NEW
];
```

No host-syntax validation. The mount itself is the proof.

`docs/examples/config.minimal.yaml`:

```yaml
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  # The master's NFS host as workers should mount it. "localhost" works
  # for single-box smoke; remote workers MUST set this to the master's
  # private-network-reachable name or address.
  nfs_host: "localhost"
```

## 7. `scripts/install.sh` — step 06.7 sketch

Inserted between `step 06.5 docker-group` and `step 07 rust-toolchain` (the 06.7 numbering matches the existing 06.5 precedent, keeping the slice diff small).

```bash
# ===== Step 06.7: NFS test-marker (Slice 5) =====
MARKER_PATH=/srv/overmind/test-marker.txt

is_done_06_7() {
  [[ -f "$MARKER_PATH" ]] || return 1
  local owner mode
  owner="$(stat -c '%u:%g' "$MARKER_PATH" 2>/dev/null || echo '')"
  mode="$(stat -c '%a' "$MARKER_PATH" 2>/dev/null || echo '')"
  [[ "$owner" == "1000:1000" ]] && [[ "$mode" == "644" ]]
}

step_06_7_test_marker() {
  if [[ ! -f "$MARKER_PATH" ]]; then
    printf 'overmind-master-%s\n' "$(date +%s)" > "$MARKER_PATH"
  fi
  chown 1000:1000 "$MARKER_PATH"
  chmod 0644 "$MARKER_PATH"
}
```

`is_done_06_7` is intentionally strict about ownership and mode — a pre-existing marker with the wrong owner re-runs the body so ownership is fixed without changing the content (preserves the operator's original timestamp). Operators who want a *fresh* timestamp use the CLI:

```bash
sudo overmind reset-nfs-marker
```

Step is appended to `main()`:

```bash
step 06.5 "docker-group"   step_06_5_docker_group   is_done_06_5
step 06.7 "test-marker"    step_06_7_test_marker    is_done_06_7   # NEW
step 07   "rust-toolchain" step_07_rust             is_done_07
```

## 8. `scripts/worker-bootstrap.sh` — new fstab step

Positional args grow from 5 to 6. New arg `NFS_HOST` is the 6th positional:

```bash
if [[ $# -ne 6 ]]; then
  printf '[ERR] usage: worker-bootstrap.sh <worker-id> <bin-sha> <unit-sha> <env-sha> <remote-tmpdir> <nfs-host> (got %d args)\n' "$#" >&2
  exit 2
fi
WORKER_ID="$1"
EXPECTED_BIN_SHA="$2"
EXPECTED_UNIT_SHA="$3"
EXPECTED_ENV_SHA="$4"
REMOTE_TMPDIR="$5"
NFS_HOST="$6"   # NEW
```

`step_00_preflight`'s existing "positional arg <name> is empty" loop is extended to include `NFS_HOST`.

New step `step_03_5_fstab_mount`, inserted between `step_03_docker_group` and `step_04_var_overmind_layout`. The `03.5` slot follows the `install.sh` `06.5` / `06.7` precedent: a fractional name keeps the slice diff small, and all existing 04-13 step names stay verbatim.

```bash
NFS_FSTAB_BEGIN="# >>> overmind nfs <<<"
NFS_FSTAB_END="# >>> end overmind nfs <<<"
NFS_MOUNTPOINT="/mnt/overmind"

step_03_5_fstab_mount() {
  CURRENT_STEP="03.5 fstab-mount"
  log_step 3 fstab-mount
  $SUDO install -d -m 0755 -o root -g root "$NFS_MOUNTPOINT"

  # Idempotency: only mutate /etc/fstab when the existing managed block
  # differs from the desired one. This honours the slice 5 no-op contract
  # (the AC's "exactly one entry" check is necessary but not sufficient —
  # we must also not rewrite when the content is already correct).
  local desired_block current_block
  desired_block=$(printf '%s\n%s:/srv/overmind %s nfs4 _netdev,nfsvers=4.2,hard,intr 0 0\n%s' \
    "$NFS_FSTAB_BEGIN" "$NFS_HOST" "$NFS_MOUNTPOINT" "$NFS_FSTAB_END")
  current_block=$(sed -n "\|$NFS_FSTAB_BEGIN|,\|$NFS_FSTAB_END|p" /etc/fstab)

  local fstab_changed=0
  if [[ "$current_block" != "$desired_block" ]]; then
    $SUDO sed -i "\|$NFS_FSTAB_BEGIN|,\|$NFS_FSTAB_END|d" /etc/fstab
    printf '%s\n' "$desired_block" | $SUDO tee -a /etc/fstab >/dev/null
    fstab_changed=1
    log_info 3 fstab-mount "fstab block updated"
  else
    log_skip 3 fstab-mount "fstab block unchanged"
  fi

  # Mount only when the block changed or /mnt/overmind is not yet a
  # mountpoint. A re-bootstrap of a correctly-mounted worker performs
  # zero mount syscalls; only the cheap mountpoint/stat verifications
  # below still run.
  if [[ "$fstab_changed" -eq 1 ]] || ! mountpoint -q "$NFS_MOUNTPOINT"; then
    if ! $SUDO mount -a; then
      log_err 3 fstab-mount "'mount -a' failed; check NFS server reachability at $NFS_HOST"
      exit 1
    fi
  fi
  if ! mountpoint -q "$NFS_MOUNTPOINT"; then
    log_err 3 fstab-mount "$NFS_MOUNTPOINT did not mount after 'mount -a'"
    exit 1
  fi

  # AC: marker present, owner UID is 1000.
  local marker="$NFS_MOUNTPOINT/test-marker.txt"
  if [[ ! -e "$marker" ]]; then
    log_err 3 fstab-mount "marker missing at $marker — master needs install.sh step 06.7 or 'overmind reset-nfs-marker'"
    exit 1
  fi
  local owner
  owner=$(stat -c '%u' "$marker")
  if [[ "$owner" != "1000" ]]; then
    log_err 3 fstab-mount "marker owner UID=$owner, expected 1000 (NFS UID contract broken)"
    exit 1
  fi
  log_info 3 fstab-mount "mounted $NFS_MOUNTPOINT, marker UID ok"
}
```

`main()` is extended in place — no existing step is renamed:

```bash
step_00_preflight
step_01_uid_check
step_02_apt_install
step_03_docker_group
step_03_5_fstab_mount        # NEW (slice 5)
step_04_var_overmind_layout  # unchanged
step_05_install_worker_binary
# … steps 06–13 unchanged …
```

## 9. Master bootstrap.rs change

`run_bootstrap` already passes 5 positional args. Slice 5 adds the 6th — `cfg.master.nfs_host` — read from the validated config and passed verbatim. The script-does-not-embed-systemd-unit drift test extends with `script_does_not_embed_nfs_host`: the script must NOT mention any specific hostname or IP (only `$NFS_HOST`).

```rust
// crates/master/src/bootstrap.rs (sketch)
let args = [
    worker_id,
    &bin_sha,
    &unit_sha,
    &env_sha,
    remote_tmpdir.as_str(),
    cfg.master.nfs_host.as_str(),  // NEW
];
ssh_exec_with_stdin(args, script_bytes).await?;
```

## 10. Master submit flow (`--assert-nfs`)

`crates/master/src/submit.rs` — new top-level logic:

```text
1. Parse --assert-nfs. If unset, behaviour is byte-for-byte identical to today.
2. If set:
   a. Read /srv/overmind/test-marker.txt LOCALLY on the master.
      Path resolved from cfg.master.nfs_export + "test-marker.txt".
   b. On missing/IO error → log error, exit 1 (no AMQP traffic).
3. Build Job { assert_nfs: true, cmd: ["cat", "/mnt/overmind/test-marker.txt"], image: "busybox:latest", ... }.
4. Publish + consume reply (unchanged).
5. Diff:
   - status == Success AND exit_code == Some(0) AND
     tracer_stdout.as_deref().map(str::trim) == Some(local_marker.trim())
     → exit 0.
   - Any other shape → exit 1 with tracing::error showing expected and got.
6. The reset-nfs-marker subcommand is independent of submit-test-job — but
   the spec documents the workflow: `sudo overmind reset-nfs-marker &&
   sudo overmind submit-test-job --assert-nfs worker-01`.
```

The "expected" and "got" values in the mismatch log are trimmed and length-bounded (`format_short` from slice 4 is reusable — already char-boundary-safe per `[[feedback]]` history) so a misbehaving worker that returns a 4 KiB blob still produces a readable error line.

## 11. Worker docker.rs change

`DockerSpawner` grows a second public method:

```rust
pub async fn run_with_assertions<F>(
    &self,
    image: &str,
    cmd: &[String],
    bind_mounts: &[Mount],
    on_started: F,
) -> Result<ContainerWithStdout>
where
    F: FnOnce(&str),
```

Returns:

```rust
pub struct ContainerWithStdout {
    pub container_id: String,
    pub exit_code: i64,
    pub stdout: String,           // capped at MAX_STDOUT_BYTES; "[truncated]" suffix if hit
    pub stdout_truncated: bool,
}
```

`run(...)` (the old method) stays for `assert_nfs=false` jobs — its `auto_remove: true` short path is faster and avoids the attach race that the assertion variant has to handle.

Internally `run_with_assertions`:

1. `ensure_image(image)` — same as before.
2. `create_container` with `HostConfig { mounts: Some(bind_mounts.to_vec()), auto_remove: Some(false), ..Default::default() }`.
3. Subscribe to `wait_container` BEFORE start.
4. `attach_container` with `{ stdout: Some(true), stream: Some(true), logs: Some(true), ..Default::default() }`. Spawn a task to drain the multiplexed stream into a `Vec<u8>` (cap at `MAX_STDOUT_BYTES`; past the cap, keep reading but discard).
5. `start_container`.
6. Fire `on_started(&id)`.
7. Await `wait_container`.
8. Join the attach drain task (it ends when the stream closes after exit).
9. `remove_container(id, force=true)`, log warn on error.
10. Return `ContainerWithStdout`.

## 12. Worker runtime.rs change

`handle_delivery` decision matrix:

```text
if job.assert_nfs == true:
    preflight()
        Ok                -> spawn container with bind mount + watchdog
        Err(missing)      -> publish JobResult { Failure, error: "marker missing: ..." }
        Err(timeout|io)   -> publish JobResult { Failure, error: "NFS unreachable: ..." }
else:
    existing path (DockerSpawner::run, no preflight, no watchdog)
```

Preflight:

```rust
const PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(2);
const NFS_PROBE_INTERVAL: Duration = Duration::from_secs(5);
const NFS_PROBE_FAILS_BEFORE_KILL: u32 = 3;
const MAX_STDOUT_BYTES: usize = 4096;
const NFS_MARKER_HOST_PATH: &str = "/mnt/overmind/test-marker.txt";

async fn preflight_nfs<F, Fut>(
    marker_display: &str,
    timeout: Duration,
    probe: F,
) -> Result<(), String>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = std::io::Result<()>>,
{
    match tokio::time::timeout(timeout, probe()).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound =>
            Err(format!("marker missing: {marker_display}")),
        Ok(Err(e)) =>
            Err(format!("NFS unreachable: {}", e.kind())),
        Err(_) =>
            Err(format!("NFS unreachable: metadata timeout after {}s", timeout.as_secs())),
    }
}

// Production callsite:
//   preflight_nfs(
//       NFS_MARKER_HOST_PATH,
//       PREFLIGHT_TIMEOUT,
//       || async { tokio::fs::metadata(NFS_MARKER_HOST_PATH).await.map(|_| ()) },
//   ).await
```

Watchdog (running alongside `wait_container` only when `assert_nfs == true`). The probe is taken as a closure for the same testability reason as preflight:

```rust
async fn watchdog<F, Fut>(
    docker: Docker,
    container_id: String,
    mut cancel: tokio::sync::watch::Receiver<bool>,
    mut probe: F,
) -> Option<String /* error message */>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = std::io::Result<()>>,
{
    let mut consecutive_fails: u32 = 0;
    loop {
        if *cancel.borrow() { return None; }
        tokio::time::sleep(NFS_PROBE_INTERVAL).await;
        let probe_result =
            tokio::time::timeout(Duration::from_secs(2), probe()).await;
        let ok = matches!(probe_result, Ok(Ok(())));
        if ok {
            consecutive_fails = 0;
        } else {
            consecutive_fails += 1;
            if consecutive_fails >= NFS_PROBE_FAILS_BEFORE_KILL {
                let _ = docker
                    .kill_container(&container_id, Some(KillContainerOptions { signal: "SIGKILL" }))
                    .await;
                return Some(format!(
                    "NFS unreachable (in-flight): probe failed {NFS_PROBE_FAILS_BEFORE_KILL}× over ~{}s, container killed",
                    NFS_PROBE_INTERVAL.as_secs() * NFS_PROBE_FAILS_BEFORE_KILL as u64,
                ));
            }
        }
    }
}
```

Production callsite passes `|| async { tokio::fs::metadata(NFS_MARKER_HOST_PATH).await.map(|_| ()) }`. The `cancel` channel is flipped to `true` once `wait_container` returns naturally so the watchdog doesn't keep probing on a healthy short-lived job (which is the typical Slice 5 outcome — see D11's scope note).

## 13. Master CLI: `reset-nfs-marker`

`crates/master/src/main.rs`:

```rust
#[derive(Subcommand)]
enum Commands {
    SubmitTestJob {
        worker_id: String,
        /// When set, the worker reads /mnt/overmind/test-marker.txt and the
        /// master compares its content against the local /srv/overmind copy.
        #[arg(long)]
        assert_nfs: bool,
    },
    BootstrapWorker { /* unchanged */ },
    ResetNfsMarker {},    // NEW
}
```

`crates/master/src/nfs.rs`:

```rust
pub fn marker_path(cfg: &MasterConfig) -> PathBuf { ... }
pub fn read_local_marker(cfg: &MasterConfig) -> Result<String> { ... }
pub fn reset_marker(cfg: &MasterConfig) -> Result<()> {
    let path = marker_path(cfg);
    let ts = now_unix_secs();
    let body = format!("overmind-master-{ts}\n");
    std::fs::write(&path, body)?;        // creates if absent; truncates if present
    // chown 1000:1000 ; chmod 0644 — wraps nix::unistd::chown + set_permissions
    set_marker_perms(&path)?;
    Ok(())
}
```

Permission errors carry the path: `error: reset-nfs-marker requires root or ownership of /srv/overmind/test-marker.txt`.

## 14. Error taxonomy (worker side, `assert_nfs=true`)

| Trigger                                                          | `JobResult.status` | `JobResult.error`                                                                              |
|------------------------------------------------------------------|--------------------|------------------------------------------------------------------------------------------------|
| `/mnt/overmind/test-marker.txt` does not exist at preflight      | `Failure`          | `marker missing: /mnt/overmind/test-marker.txt`                                                |
| Preflight `metadata()` exceeds 2 s deadline (NFS unreachable)    | `Failure`          | `NFS unreachable: metadata timeout after 2s`                                                   |
| Preflight `metadata()` other IO error                            | `Failure`          | `NFS unreachable: <io error kind>`                                                             |
| Watchdog: 3 consecutive probe failures during a job              | `Failure`          | `NFS unreachable (in-flight): probe failed 3× over ~15s, container killed`                     |
| Container exited non-zero (e.g. NFS read EIO inside container)   | `Success`          | `None` (worker reports the worker → container handoff succeeded; exit code carries detail)     |
| Stdout truncation hit                                            | `Success`          | `None`; `tracer_stdout` ends with `[truncated]`                                                |

## 15. Master-side error taxonomy (`--assert-nfs`)

| Trigger                                                | Master log                                                                                                                  | Exit |
|--------------------------------------------------------|-----------------------------------------------------------------------------------------------------------------------------|------|
| Local marker missing (master can't read `/srv/...`)    | `error: cannot read /srv/overmind/test-marker.txt: <io kind>; install.sh step 06.7 or 'overmind reset-nfs-marker' missing?` | 1    |
| Worker JobResult shape unexpected (status != Success)  | `job <id> NFS assertion failed: worker reported <error>`                                                                    | 1    |
| Worker exit_code != Some(0)                            | `job <id> NFS assertion failed: cat exited code=<n>`                                                                        | 1    |
| `tracer_stdout` is `None`                              | `job <id> NFS assertion failed: worker did not return tracer_stdout (old worker?)`                                          | 1    |
| Trimmed content mismatch                               | `job <id> NFS marker mismatch (expected=<short> got=<short>)` — both truncated via `format_short`                           | 1    |
| Match                                                  | `job <id> NFS marker matched (<short>)`                                                                                     | 0    |

## 16. Acceptance-criteria coverage

| Issue AC                                                                                                | Where it's covered                                                              |
|---------------------------------------------------------------------------------------------------------|---------------------------------------------------------------------------------|
| `/etc/exports` on master exports `/srv/overmind` over NFSv4 (already from slice 1)                      | Slice 1's `step_05_nfs` retained; spec §16 e2e re-asserts                       |
| After re-bootstrap, `/etc/fstab` has exactly one entry for `/mnt/overmind` (no duplicates)              | D3 managed-block markers; tested in §17 e2e Case 4                              |
| `mount \| grep overmind` shows NFS mount; `stat -c '%u' /mnt/overmind/test-marker.txt` returns 1000     | §8 D4; tested in §17 e2e Case 1                                                 |
| Tracer flow result includes marker file content; master verifies it matches what was written           | §5 protocol change + §10 master diff; §17 e2e Case 1                            |
| Stopping NFS server mid-job → clear "NFS unreachable" error in worker logs (within hard-timeout window) | D11 watchdog; §17 e2e Case 3                                                    |
| Removing the marker before submit → "marker missing" error, not generic exit code                      | D10 preflight; §17 e2e Case 2                                                   |

## 17. Testing strategy

### 17.1 Master unit (`crates/master`)

- `protocol::tests::job_serializes_assert_nfs_false_omits_field` — verify `skip_serializing_if = "std::ops::Not::not"` elides the field on the wire.
- `protocol::tests::job_round_trip_with_assert_nfs_true`.
- `protocol::tests::old_payload_without_assert_nfs_parses_to_false` — back-compat.
- `protocol::tests::job_result_round_trip_with_tracer_stdout`.
- `protocol::tests::old_job_result_without_tracer_stdout_parses_to_none`.
- `config::tests::nfs_host_missing_field_returns_parse_error`.
- `config::tests::empty_nfs_host_rejected_by_validate`.
- `config::tests::whitespace_only_nfs_host_rejected`.
- `nfs::tests::reset_marker_writes_ts_content_and_perms` — uses `tempdir`, asserts content matches `^overmind-master-[0-9]+\n$`, mode 0644, owner 1000:1000 (skipped under non-root with a clear message).
- `nfs::tests::reset_marker_overwrites_existing` — content changes; ts increases.
- `nfs::tests::read_local_marker_missing_returns_io_error`.

### 17.2 Master integration (`crates/master/tests`)

- `bootstrap.rs`: extend the existing `script_does_not_embed_systemd_unit` test family with `script_does_not_embed_nfs_host` (the bash payload must NOT contain any concrete host, only `$NFS_HOST`).
- `bootstrap.rs`: `worker_bootstrap_passes_nfs_host_as_sixth_arg` — using the same mock-ssh harness as slice 4's tests.
- `cli.rs`: `submit_test_job_assert_nfs_unknown_worker_exits_1_before_amqp` — fast-fail path.
- `cli.rs`: `submit_test_job_assert_nfs_missing_local_marker_exits_1_before_amqp` — preflight failure on master side.
- `cli.rs`: `reset_nfs_marker_writes_marker` — under a tempdir-overridden `nfs_export`.
- `cli.rs`: `reset_nfs_marker_permission_denied_exits_1` — non-root running against a root-owned path.

### 17.3 Worker unit (`crates/worker`)

- `docker::tests::run_with_assertions_captures_stdout` — busybox `echo` cmd, asserts stdout matches.
- `docker::tests::stdout_truncation_at_max_bytes` — busybox `dd if=/dev/zero` or `yes` cmd, asserts cap + `[truncated]` suffix. Gated behind the existing docker-available env guard.
- `runtime::tests::preflight_marker_missing_returns_failure_no_spawn` — pass a probe closure that resolves to `Err(io::Error::from(ErrorKind::NotFound))`; expect `"marker missing: <display>"`.
- `runtime::tests::preflight_other_io_returns_nfs_unreachable` — probe resolves to `Err(io::Error::from(ErrorKind::PermissionDenied))`; expect `"NFS unreachable: permission denied"`.
- `runtime::tests::preflight_timeout_returns_nfs_unreachable` — probe is `std::future::pending::<io::Result<()>>()`; `timeout = Duration::from_millis(50)`; expect `"NFS unreachable: metadata timeout after 0s"` (a 50 ms timeout is a real wall-clock wait — small enough for fast test suites, reliable in CI). The injected probe avoids fragile filesystem-based timing assumptions (a previous draft proposed using a FIFO, which is wrong because `stat` on a FIFO returns immediately with the FIFO file-type rather than blocking).
- `runtime::tests::watchdog_kills_after_threshold` — Docker client is wrapped in a small trait (`DockerKill`) implemented for `bollard::Docker` in production and for a test double that records the `kill_container` call. Probe closure returns alternating `Ok(())` then `Err(io::ErrorKind::Other)` to verify the consecutive-failure counter resets on recovery; then returns three consecutive errors and asserts the test double saw exactly one `kill_container("test-id", "SIGKILL")` call.
- `runtime::tests::watchdog_cancel_returns_none` — cancel signal flipped → watchdog returns `None` even if the probe is failing; ensures healthy short-lived jobs don't get spuriously killed when `wait_container` returns first.

### 17.4 E2E (opt-in via `OVERMIND_E2E=1`)

`scripts/test/slice5_e2e.sh` extends slice 4's harness:

- **Compose**: existing `worker` service + new `nfs-server` service (Ubuntu image running `nfs-kernel-server` exporting `/srv/overmind` to the compose network). `worker` gets `cap_add: [SYS_ADMIN]` (or `privileged: true` already in place) to allow `mount` from inside the container.
- **Setup**: `nfs-server` container starts with `/srv/overmind/test-marker.txt` pre-populated (mirrors `install.sh` step 06.7).
- **Case 1 — happy path**: `overmind bootstrap-worker worker-01` (re-uses the slice 4 master path with a config that points `nfs_host` at the compose-network address of `nfs-server`). Assert `mountpoint -q /mnt/overmind` + `stat -c '%u' /mnt/overmind/test-marker.txt == 1000` + `overmind submit-test-job --assert-nfs worker-01` exits 0.
- **Case 2 — marker missing**: remove `/srv/overmind/test-marker.txt` on `nfs-server`. Submit → exit 1, master log contains `marker missing`.
- **Case 3 — NFS server stopped mid-job**: this case must exercise the in-flight watchdog rather than the preflight, so the default fast `cat` command will not do — it would have exited before the first 5 s probe. The test sets `OVERMIND_TEST_CMD='["sh","-c","while sleep 1; do cat /mnt/overmind/test-marker.txt >/dev/null; done"]'` to force a long-running NFS-touching container; this also flips Case 3 out of the "diff matches" outcome — Case 3 only asserts the failure path, not the diff. The test launches `submit-test-job --assert-nfs worker-01` in the background, sleeps ~2 s (so the container starts and the first cat succeeds — preflight is past), then `docker stop nfs-server`. Asserts: (a) the master process exits 1 within ≤ 25 s; (b) the worker's journal contains `NFS unreachable (in-flight)`; (c) the worst-case bound (kill ≤ 21 s; master timeout 30 s) is upheld by the actual wall-clock duration measured in the test.
- **Case 4 — re-bootstrap idempotency**: run `bootstrap-worker` twice in a row. Assert (a) `grep -c '/mnt/overmind' /etc/fstab == 1`; (b) `grep -c '>>> overmind nfs <<<' /etc/fstab == 1`; (c) the second run's `step_03_5_fstab_mount` emits `[SKIP] 3 fstab-mount: fstab block unchanged` (proves no /etc/fstab write happened); (d) the second run's worker journal does NOT contain a fresh `mounting` log line near the second bootstrap timestamp (proves no `mount -a` ran on the no-op path).

Manual fresh-Ubuntu-VM smoke remains the gold standard for the install.sh side (an opt-in path documented in `scripts/test/smoke.sh`).

## 18. Risks and mitigations

| Risk                                                                                      | Mitigation                                                                                                                                  |
|-------------------------------------------------------------------------------------------|---------------------------------------------------------------------------------------------------------------------------------------------|
| `auto_remove=false` + manual `remove_container` race could leak containers on panic       | Spawn the remove call in a `tokio::spawn`; if it fails, log warn. Subsequent `bootstrap-worker` or operator-side `docker ps -a` reveals it. |
| `attach_container` stream subscribed too late misses fast-exit stdout                     | Mirrored the existing `wait_container`-before-`start_container` pattern; attach subscribed BEFORE start.                                    |
| In-container `cat` on NFS hangs forever despite the watchdog (kill-9 may be blocked too)  | Watchdog uses `SIGKILL` via Docker API, which uses `runc` to kill the container's init — not a syscall the container can block.             |
| Marker file mid-write torn read (read happening during install.sh's rewrite)              | install.sh writes via `>` truncate then `chown/chmod` — small file, single-write atomic on a local filesystem. NFSv4 read sees one version. |
| Operator forgets `nfs_host` in config                                                     | `validate()` rejects empty value with `master.nfs_host is empty`, message printed before any SSH attempt. Same UX as slice 3's other fields. |
| 4 KiB stdout cap is too small for a future, unrelated use case                            | The cap is a constant in `crates/worker/src/docker.rs`. Raise it when a real need appears.                                                  |
| Watchdog probes the marker file itself (not a separate health file) — confuses two checks | Acceptable for slice 5: the marker IS the health indicator. A separate `.health` file is YAGNI here.                                        |

## 19. Open questions

None blocking. The Phase 2 master daemon will own marker-on-startup; this spec documents that handoff explicitly so future work doesn't have to rediscover it.

## 20. References

- Issue: https://github.com/Ciscodefran/overmind/issues/5
- PRD: `Brainstorming.md` §5.1 (UID/GID contract), §5.2 (bootstrap), §6 (container model), §16 (Phase 1 roadmap)
- Slice 1 design: `docs/superpowers/specs/2026-05-09-master-self-install-design.md`
- Slice 2 design: `docs/superpowers/specs/2026-05-13-phase-1-slice-2-tracer-bullet.md`
- Slice 3 design: `docs/superpowers/specs/2026-05-13-phase-1-slice-3-yaml-config.md`
- Slice 4 design: `docs/superpowers/specs/2026-05-13-phase-1-slice-4-ssh-worker-bootstrap.md`
- Memory: `[[feedback_provider_neutral_networking]]`, `[[feedback_uid_separation]]`, `[[feedback_test_scripts_use_overmind_user]]`
