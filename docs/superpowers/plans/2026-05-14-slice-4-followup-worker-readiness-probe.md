# Slice 4 follow-up — Worker Readiness Probe Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make `bootstrap-worker` block until the freshly-bootstrapped worker is consuming `test.jobs.<worker-id>` on the broker, with a 15s deadline and a 500ms poll interval.

**Architecture:** New master-side `wait_for_consumer(amqp_url, worker_id, deadline)` opens a fresh AMQP connection per iteration (reusing `crate::amqp::AmqpClient`), runs `queue_declare(passive=true)` on the per-worker queue, and returns `Ok(())` once `consumer_count >= 1`. Each `probe_once` is wrapped in `tokio::time::timeout(remaining_deadline, …)` so a black-holed TCP path cannot blow past the 15s budget. Wired into `run_bootstrap_inner` as the last step after `run_remote_script` succeeds.

**Tech Stack:** Rust 2021, tokio (`tokio::time::timeout`, `tokio::time::sleep`), lapin (already a workspace dep, used via `crate::amqp::AmqpClient`), tempfile, cargo test, bash + docker for e2e.

**Spec:** [`docs/superpowers/specs/2026-05-14-slice-4-followup-worker-readiness-probe.md`](../specs/2026-05-14-slice-4-followup-worker-readiness-probe.md)

**Issue:** [#15](https://github.com/Ciscodefran/overmind/issues/15)

---

## File map

| File | Why touched |
|---|---|
| `crates/master/src/bootstrap.rs` | Add `WorkerNotReady` variant + Display arm; add `format_short`, `READINESS_DEADLINE`, `READINESS_POLL_INTERVAL`, `wait_for_consumer`, `probe_once`; wire into `run_bootstrap_inner`; add unit tests for all of the above. |
| `crates/master/src/amqp.rs` | Add `passive_consumer_count(url, worker_id) -> Result<u32>`. Keeps `lapin::*` types out of `bootstrap.rs`, matching amqp.rs's stated boundary. |
| `scripts/test/bootstrap_e2e.sh` | + new Case 4c (probe timeout); − redundant `rabbitmqctl list_consumers` polling block in Case 7 (the bootstrap probe now performs the same check). |

No changes to: workspace `Cargo.toml`, `crates/master/Cargo.toml`, `scripts/worker-bootstrap.sh`, `systemd/overmind-worker.service`, `crates/worker/*`, or CLI surface.

---

## Task 1: Add `BootstrapError::WorkerNotReady` variant and Display

**Files:**
- Modify: `crates/master/src/bootstrap.rs`
- Test: `crates/master/src/bootstrap.rs#[cfg(test)] mod tests`

- [ ] **Step 1: Write the failing tests**

Append to the existing `mod tests` in `crates/master/src/bootstrap.rs` (alongside the existing `BootstrapError` Display tests):

```rust
    #[test]
    fn worker_not_ready_display_includes_deadline_and_last_error() {
        let e = BootstrapError::WorkerNotReady {
            worker_id: "wid-01".into(),
            deadline_secs: 15,
            last_error: Some("conn refused".into()),
        };
        let s = format!("{e}");
        assert!(s.contains("wid-01"), "{s}");
        assert!(s.contains("15s"), "{s}");
        assert!(s.contains("conn refused"), "{s}");
        assert!(s.contains("journalctl"), "{s}");
    }

    #[test]
    fn worker_not_ready_display_handles_none_last_error() {
        let e = BootstrapError::WorkerNotReady {
            worker_id: "wid-01".into(),
            deadline_secs: 15,
            last_error: None,
        };
        let s = format!("{e}");
        assert!(s.contains("wid-01"), "{s}");
        assert!(s.contains("15s"), "{s}");
        assert!(!s.contains("(last error:"), "must omit parenthetical when None: {s}");
        assert!(s.contains("journalctl"), "{s}");
    }
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p overmind --lib bootstrap::tests::worker_not_ready -- --nocapture`

Expected: compile error — `no variant or associated item named WorkerNotReady found for enum BootstrapError`.

- [ ] **Step 3: Add the variant to the enum**

In `crates/master/src/bootstrap.rs`, add a new arm to the `BootstrapError` enum (place it just before the existing `AmqpUrlInvalid` arm, keeping variants grouped by lifecycle stage — pre-SSH errors first, remote/post-remote errors after):

```rust
    RemoteStepFailure { worker_id: String, last_step: Option<String>, exit_code: Option<i32> },
    UnitTemplate(String),
    AmqpUrlInvalid { reason: String },
    WorkerNotReady {
        worker_id: String,
        deadline_secs: u64,
        last_error: Option<String>,
    },
    Io(std::io::Error),
```

- [ ] **Step 4: Add the Display arm**

In the `impl fmt::Display for BootstrapError` block in the same file, add the new arm just before the existing `Io(e)` arm. The match is exhaustive (no wildcard), so the compiler will refuse to build until this is added — that's the drift guard:

```rust
            BootstrapError::WorkerNotReady { worker_id, deadline_secs, last_error } => {
                match last_error {
                    Some(reason) => write!(
                        f,
                        "bootstrap reported active but worker '{worker_id}' did not register a consumer within {deadline_secs}s (last error: {reason}); see journalctl on the worker for details"
                    ),
                    None => write!(
                        f,
                        "bootstrap reported active but worker '{worker_id}' did not register a consumer within {deadline_secs}s; see journalctl on the worker for details"
                    ),
                }
            }
```

The existing `source()` impl already has `_ => None`, so the new variant flows through it without a code change. (Spec §7: this is deliberate; the variant carries no `dyn Error` to forward.)

- [ ] **Step 5: Run tests to verify they pass**

Run: `cargo test -p overmind --lib bootstrap::tests::worker_not_ready -- --nocapture`

Expected: 2 tests pass. Also run `cargo build -p overmind` to confirm the rest of the crate still compiles (it should — no other site reads or matches `BootstrapError` exhaustively in this codebase).

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/bootstrap.rs
git commit -m "$(cat <<'EOF'
Issue 15: BootstrapError::WorkerNotReady variant + Display

Carries worker_id, deadline_secs, and an optional last_error string.
Display omits the parenthetical when last_error is None.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 2: Add `format_short` helper + tests

**Files:**
- Modify: `crates/master/src/bootstrap.rs`

`format_short` is a private helper that squashes lapin / OS error chains into one operator-readable line, capped at 200 characters. Char-boundary safe so non-ASCII error text (IDN hostnames, locale-rendered messages) does not panic.

- [ ] **Step 1: Write the failing tests**

Append to `mod tests` in `crates/master/src/bootstrap.rs`:

```rust
    #[test]
    fn format_short_truncates_long_messages() {
        let s = "a".repeat(300);
        let out = format_short(s);
        assert_eq!(
            out.chars().count(),
            201,
            "expected 200 chars + ellipsis, got {} chars: {out:?}",
            out.chars().count()
        );
        assert!(out.ends_with('…'), "{out}");
    }

    #[test]
    fn format_short_passes_through_short_messages() {
        let s = "a".repeat(100);
        let out = format_short(&s);
        assert_eq!(out, s);
    }

    #[test]
    fn format_short_does_not_panic_on_multibyte_boundary() {
        // 250 multi-byte chars (heart character is 3 bytes in UTF-8). The naive
        // `&s[..200]` slice would land mid-codepoint and panic. char_indices /
        // chars().take avoid that.
        let s = "❤".repeat(250);
        let out = format_short(&s);
        assert_eq!(out.chars().count(), 201);
        assert!(out.ends_with('…'));
    }
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p overmind --lib bootstrap::tests::format_short -- --nocapture`

Expected: compile error — `cannot find function format_short in this scope`.

- [ ] **Step 3: Implement the helper**

In `crates/master/src/bootstrap.rs`, add (anywhere outside `mod tests`, e.g. just below the existing `find_overmind_marker` helper):

```rust
/// Maximum character count of a `last_error` string surfaced through
/// `BootstrapError::WorkerNotReady`. Characters, not bytes — see `format_short`.
const FORMAT_SHORT_MAX_CHARS: usize = 200;

/// Squash an error chain into a single short line for operator display.
///
/// Hand-rolled (no `truncate_to_chars` crate) and char-boundary safe:
/// lapin error text or locale-rendered OS messages can include non-ASCII
/// chars, and a byte-index slice `&s[..N]` would panic when N lands mid
/// codepoint. `chars().take(N)` rebuilds the prefix one codepoint at a
/// time, which is correct for any UTF-8 input.
fn format_short(e: impl std::fmt::Display) -> String {
    let s = e.to_string();
    if s.chars().count() > FORMAT_SHORT_MAX_CHARS {
        let head: String = s.chars().take(FORMAT_SHORT_MAX_CHARS).collect();
        format!("{head}…")
    } else {
        s
    }
}
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p overmind --lib bootstrap::tests::format_short -- --nocapture`

Expected: 3 tests pass.

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/bootstrap.rs
git commit -m "$(cat <<'EOF'
Issue 15: format_short helper — char-boundary-safe error truncation

Squashes lapin/OS error chains into a single operator-readable line,
capped at 200 chars via chars().take to avoid mid-codepoint panics.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 3: Add `passive_consumer_count` in `amqp.rs`

**Files:**
- Modify: `crates/master/src/amqp.rs`

Adds a thin lapin-side helper. Keeps `lapin::*` out of `bootstrap.rs`, matching the module's stated boundary ("if we swap AMQP libraries in a future slice, the change lives here only").

- [ ] **Step 1: Add the helper**

In `crates/master/src/amqp.rs`, append below `declare_worker_queue` (the function that does the active declare):

```rust
/// Probe the per-worker queue for its current consumer count. Opens a
/// one-shot connection + channel + passive declare. Returns the
/// `consumer_count` on success.
///
/// Treats every error (connect refused, channel error, NOT_FOUND on
/// a never-declared queue, broker rejection) the same: bubbles up an
/// `anyhow::Error`. The caller (`bootstrap::wait_for_consumer`)
/// retries on a fresh connection until its deadline.
///
/// One connection per call is deliberate: a channel-level NOT_FOUND on
/// `passive=true` closes the channel, and reusing the connection adds
/// state-tracking complexity we don't need at < 30 attempts per minute.
pub async fn passive_consumer_count(url: &str, worker_id: &str) -> Result<u32> {
    let client = AmqpClient::connect(url).await?;
    let channel = client.open_channel().await?;
    let name = worker_queue_name(worker_id);
    let queue = channel
        .queue_declare(
            &name,
            QueueDeclareOptions {
                passive: true,
                ..Default::default()
            },
            FieldTable::default(),
        )
        .await
        .with_context(|| format!("passive declare {name}"))?;
    Ok(queue.consumer_count())
}
```

(`AmqpClient`, `QueueDeclareOptions`, `FieldTable`, `worker_queue_name`, and `Result` are all already imported at the top of `amqp.rs` — no new `use` statements needed.)

- [ ] **Step 2: Verify the build compiles**

Run: `cargo build -p overmind`

Expected: clean build. (No new tests in this task — the function is exercised end-to-end by Task 4's `wait_for_consumer` tests pointing at an unreachable port, and by the e2e harness happy path. A unit test would require a real broker.)

- [ ] **Step 3: Commit**

```bash
git add crates/master/src/amqp.rs
git commit -m "$(cat <<'EOF'
Issue 15: amqp::passive_consumer_count — passive declare query

Thin lapin-side helper that opens a one-shot connection + channel,
runs queue_declare(passive=true), and returns consumer_count. Keeps
lapin types out of bootstrap.rs per amqp.rs's stated boundary.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 4: Implement `wait_for_consumer` + `probe_once`

**Files:**
- Modify: `crates/master/src/bootstrap.rs`

Public `wait_for_consumer(amqp_url, worker_id, deadline)`. Loop: per iteration, compute `remaining = deadline_at - now()`, wrap a `probe_once` in `tokio::time::timeout(remaining, …)`, sleep `min(500ms, remaining)`. Return `Ok(())` on first success, `WorkerNotReady` when `remaining` reaches zero.

- [ ] **Step 1: Add the time imports**

At the top of `crates/master/src/bootstrap.rs`, find the existing `use std::path::{Path, PathBuf};` line. Add directly below it:

```rust
use std::time::{Duration, Instant};
```

(`Duration` / `Instant` are not yet used in bootstrap.rs — the existing async helpers all use tokio types. Both are needed for the deadline arithmetic.)

- [ ] **Step 2: Write the failing test**

Append to `mod tests` in `crates/master/src/bootstrap.rs`:

```rust
    #[tokio::test(flavor = "current_thread")]
    async fn wait_for_consumer_times_out_against_unreachable_broker() {
        // Port 1 (TCPMUX, reserved) — connect should fail immediately
        // with ECONNREFUSED on Linux, so this test exercises the
        // "fast-fail per iteration, eventually deadline" path rather
        // than the "hung TCP" path (covered separately by an #[ignore]
        // test).
        let start = std::time::Instant::now();
        let err = wait_for_consumer(
            "amqp://127.0.0.1:1",
            "wid-test",
            std::time::Duration::from_secs(2),
        )
        .await
        .unwrap_err();
        let elapsed = start.elapsed();
        assert!(
            elapsed >= std::time::Duration::from_millis(1900),
            "should not return early; elapsed={elapsed:?}"
        );
        assert!(
            elapsed < std::time::Duration::from_secs(3),
            "should return shortly after deadline; elapsed={elapsed:?}"
        );
        match err {
            BootstrapError::WorkerNotReady { worker_id, deadline_secs, last_error } => {
                assert_eq!(worker_id, "wid-test");
                assert_eq!(deadline_secs, 2);
                assert!(last_error.is_some(), "last_error should be populated");
                assert!(!last_error.unwrap().is_empty());
            }
            other => panic!("expected WorkerNotReady, got {other:?}"),
        }
    }

    #[tokio::test(flavor = "current_thread")]
    #[ignore = "requires kernel-level TCP black-hole; run locally to confirm per-attempt timeout"]
    async fn wait_for_consumer_honors_deadline_when_connect_hangs() {
        // 10.255.255.1 is non-routable in most networks and triggers
        // slow Linux TCP-SYN retry (~60-180 s). The probe MUST still
        // return inside the 2 s budget thanks to per-attempt
        // tokio::time::timeout in wait_for_consumer's loop.
        let start = std::time::Instant::now();
        let err = wait_for_consumer(
            "amqp://10.255.255.1:5672",
            "wid-blackhole",
            std::time::Duration::from_secs(2),
        )
        .await
        .unwrap_err();
        let elapsed = start.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(3),
            "must respect 2s deadline even when connect hangs; elapsed={elapsed:?}"
        );
        assert!(matches!(err, BootstrapError::WorkerNotReady { .. }));
    }
```

- [ ] **Step 3: Run the test to verify it fails**

Run: `cargo test -p overmind --lib bootstrap::tests::wait_for_consumer_times_out -- --nocapture`

Expected: compile error — `cannot find function wait_for_consumer in this scope`.

- [ ] **Step 4: Implement `probe_once`, `wait_for_consumer`, and the constants**

In `crates/master/src/bootstrap.rs`, add (anywhere outside `mod tests`, e.g. just below `format_short`):

```rust
/// Wall-clock budget for `wait_for_consumer` when called from
/// `run_bootstrap_inner`. Tests pass an explicit `Duration` instead
/// of relying on this constant.
const READINESS_DEADLINE: Duration = Duration::from_secs(15);

/// Sleep between probe attempts. Fast enough that the happy idempotent
/// re-run path completes in a single round-trip (well under the AC's
/// 1-2 s wall-clock budget); slow enough that a 15 s deadline produces
/// at most ~30 broker connections.
const READINESS_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// One probe attempt. Returns Ok(()) iff the broker reports
/// `consumer_count >= 1` for the per-worker queue. Any failure
/// (connect refused, channel error, NOT_FOUND, consumer_count=0)
/// is bubbled as `Err`; the caller decides whether to retry.
async fn probe_once(amqp_url: &str, worker_id: &str) -> anyhow::Result<()> {
    let count = crate::amqp::passive_consumer_count(amqp_url, worker_id).await?;
    if count >= 1 {
        Ok(())
    } else {
        anyhow::bail!("consumer_count=0")
    }
}

/// Poll the broker until the per-worker consumer is registered or
/// `deadline` elapses. Each `probe_once` is bounded by the remaining
/// deadline via `tokio::time::timeout`, so a black-holed TCP path
/// (slow SYN retries, 60-180s on Linux) cannot extend the wall-clock
/// budget past `deadline`.
///
/// Returns `Err(BootstrapError::WorkerNotReady { .. })` on timeout,
/// carrying the most recent probe error in `last_error` for operator
/// diagnostics. See spec §4 D3 for the loop shape.
pub async fn wait_for_consumer(
    amqp_url: &str,
    worker_id: &str,
    deadline: Duration,
) -> Result<(), BootstrapError> {
    let deadline_at = Instant::now() + deadline;
    let mut last_err: Option<String> = None;

    loop {
        let remaining = deadline_at.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(BootstrapError::WorkerNotReady {
                worker_id: worker_id.to_string(),
                deadline_secs: deadline.as_secs(),
                last_error: last_err,
            });
        }

        match tokio::time::timeout(remaining, probe_once(amqp_url, worker_id)).await {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(e)) => last_err = Some(format_short(e)),
            Err(_elapsed) => {
                last_err = Some(format!(
                    "probe attempt exceeded remaining deadline ({}ms)",
                    remaining.as_millis()
                ));
            }
        }

        // Sleep, but never past the global deadline — otherwise a
        // 14.9 s sleep at iteration 30 would push us past the
        // operator-facing 15 s budget.
        let sleep_for = std::cmp::min(
            READINESS_POLL_INTERVAL,
            deadline_at.saturating_duration_since(Instant::now()),
        );
        if sleep_for.is_zero() {
            continue; // loop top will return WorkerNotReady on next iteration
        }
        tokio::time::sleep(sleep_for).await;
    }
}
```

- [ ] **Step 5: Run the test to verify it passes**

Run: `cargo test -p overmind --lib bootstrap::tests::wait_for_consumer_times_out -- --nocapture`

Expected: 1 test passes within ~2-3s. (`wait_for_consumer_honors_deadline_when_connect_hangs` is `#[ignore]`'d; do not un-ignore as part of this task — verify locally separately.)

Run the full bootstrap test set to confirm no regression:

```
cargo test -p overmind --lib bootstrap
```

Expected: all bootstrap tests pass (existing + new).

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/bootstrap.rs
git commit -m "$(cat <<'EOF'
Issue 15: wait_for_consumer + probe_once + deadline constants

15s wall-clock budget, 500ms poll interval. Each probe_once is bounded
by the remaining deadline via tokio::time::timeout so a blackholed
TCP path cannot blow past the operator-facing 15s contract. Sleep is
clamped to the remaining deadline.

Test: timeout against amqp://127.0.0.1:1 with 2s deadline returns
WorkerNotReady within 3s.  An #[ignore]'d sibling test exercises the
hung-connect (10.255.255.1) path; un-ignore locally to verify the
per-attempt timeout under TCP black-hole.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 5: Wire `wait_for_consumer` into `run_bootstrap_inner`

**Files:**
- Modify: `crates/master/src/bootstrap.rs` (`run_bootstrap_inner`)

This is a one-line insertion after `run_remote_script` returns Ok. The unit test for behavior is in Task 4; this task's correctness is verified by `cargo build`, the existing test suite still passing, and Task 6's e2e Case 1.

- [ ] **Step 1: Insert the probe call**

In `crates/master/src/bootstrap.rs`, find the end of `run_bootstrap_inner` — it currently looks like:

```rust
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

Replace those last three lines (`.await?;`, `Ok(exit)`, and the closing `}`) with:

```rust
    let exit = run_remote_script(
        &identity,
        &worker.ssh_user,
        &worker.host,
        script_text,
        &[worker_id, &bin_sha, &unit_sha, &env_sha, &remote_tmpdir],
    )
    .await?;

    // Slice 4 follow-up (Issue #15): block until the worker has
    // registered as a consumer of its per-worker queue, so a `bootstrap
    // OK` summary genuinely means "ready to accept jobs" rather than
    // "systemd unit is active". `run_remote_script` only returns Ok on
    // success, so reaching this line means scp + remote bash succeeded
    // — the probe is the last gate before exit 0.
    wait_for_consumer(&cfg.master.rabbitmq_url, worker_id, READINESS_DEADLINE).await?;

    Ok(exit)
}
```

- [ ] **Step 2: Build and run all bootstrap tests to confirm no regression**

```bash
cargo build -p overmind
cargo test -p overmind --lib bootstrap
cargo test -p overmind --test bootstrap
cargo test -p overmind --test cli bootstrap_worker
```

Expected: all green. The CLI integration tests for the master-side fast-fails (`bootstrap_worker_unknown_id_exits_1_fast`, `bootstrap_worker_disabled_exits_1_fast`, `bootstrap_worker_non_ubuntu_exits_1_fast`, `bootstrap_worker_missing_config_exits_2`) still pass because none of them reach `run_remote_script` — they fail-fast above the new call.

- [ ] **Step 3: Commit**

```bash
git add crates/master/src/bootstrap.rs
git commit -m "$(cat <<'EOF'
Issue 15: wire wait_for_consumer into run_bootstrap_inner

Block on consumer registration after worker-bootstrap.sh returns 0.
exit 0 from bootstrap-worker now means 'worker is consuming', not
just 'systemd unit is active'. Closes the three failure modes from
the issue (wrong URL, connect-but-no-consume, slow boot) for the
no-rogue-consumer case (§10.1 of spec).

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 6: E2E — add Case 4c (probe timeout) and simplify Case 7

**Files:**
- Modify: `scripts/test/bootstrap_e2e.sh`

Two changes in one task because they touch the same file and share verification:

1. **Insert Case 4c** between Case 4b and Case 5. Mutates the config to `amqp://127.0.0.1:1` (port 1 reserved, nothing listens), runs `bootstrap-worker`, asserts exit 1 with the timeout stderr line within 13–17 s wall clock.
2. **Remove Case 7's redundant `rabbitmqctl list_consumers` polling block.** With the probe wired in, the re-bootstrap call already blocks until the consumer is registered.

- [ ] **Step 1: Open the e2e script and locate Case 4b → Case 5 boundary**

Read `scripts/test/bootstrap_e2e.sh` once to verify the current state of Case 4b's last `ok "case 4b passed …"` line and the `# ===== Case 5: UID mismatch =====` header that follows.

```bash
grep -n '^ok "case 4b\|^# ===== Case 5' scripts/test/bootstrap_e2e.sh
```

Expected: two consecutive line numbers (Case 4b's `ok` line, then Case 5's header on the next non-blank line). Confirm before editing — if Case 4b has been refactored or another case has been inserted, adjust the insertion point accordingly.

- [ ] **Step 2: Insert Case 4c between Case 4b and Case 5**

Insert this block after Case 4b's `ok "case 4b passed (...)"` line and before the `# ===== Case 5:` header:

```bash

# ===== Case 4c: probe times out on bad rabbitmq_url =====
# Slice-4-followup (Issue #15): bootstrap-worker now waits up to 15 s
# for the worker to register as a consumer of test.jobs.<worker-id>.
# Pointing rabbitmq_url at an unreachable port (TCPMUX/1) causes
# probe_once to fail every iteration and wait_for_consumer to return
# WorkerNotReady. The bash script itself still succeeds (env file
# changed → systemd restart triggered → systemctl is-active true);
# the failure surface is the master-side probe.
log "case 4c: probe times out when rabbitmq_url is unreachable"
# Case 4b left the URL at amqp://127.0.0.1:5672. Bump it to port 1.
sed -i 's|rabbitmq_url: "amqp://127.0.0.1:5672"|rabbitmq_url: "amqp://127.0.0.1:1"|' "$CONFIG_FILE"
grep -q 'rabbitmq_url: "amqp://127.0.0.1:1"' "$CONFIG_FILE" \
  || fail "case 4c: sed did not mutate $CONFIG_FILE — Case 4b's URL may have changed"
case4c_stdout="$WORK_DIR/case4c.stdout"
case4c_stderr="$WORK_DIR/case4c.stderr"
case4c_start=$SECONDS
set +e
run_bootstrap_worker "$case4c_stdout" "$case4c_stderr"
case4c_exit=$?
set -e
case4c_dur=$((SECONDS - case4c_start))
[[ "$case4c_exit" -eq 1 ]] || fail "case 4c: expected exit 1, got $case4c_exit
--- stderr ---
$(cat "$case4c_stderr")"
(( case4c_dur >= 13 )) || fail "case 4c: probe returned too quickly (${case4c_dur}s); expected ≥ 13s for a 15s deadline"
(( case4c_dur <= 17 )) || fail "case 4c: probe took too long (${case4c_dur}s); expected ≤ 17s for a 15s deadline"
grep -Eq "did not register a consumer within 15s" "$case4c_stderr" \
  || fail "case 4c: stderr should mention probe timeout, got:
$(cat "$case4c_stderr")"
# Restore the working URL. Case 5/6 use their own configs but the worker
# in the existing container is now crash-looping with the bad URL — that
# is acceptable; Case 7 will re-bootstrap with a different (correct) URL
# via case7_config.
sed -i 's|rabbitmq_url: "amqp://127.0.0.1:1"|rabbitmq_url: "amqp://127.0.0.1:5672"|' "$CONFIG_FILE"
ok "case 4c passed (${case4c_dur}s)"
```

- [ ] **Step 3: Remove Case 7's redundant `rabbitmqctl list_consumers` polling block**

Locate the block in Case 7 — it's immediately after the `bootstrap-worker` re-bootstrap call (the one tagged `# Re-bootstrap with the updated URL ...`). The block looks like:

```bash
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
```

**Delete the entire block.** Replace it with a one-line comment:

```bash
# Bootstrap-worker now blocks on consumer registration internally
# (Issue #15), so the historical rabbitmqctl polling loop here is
# redundant — removed.
```

The downstream `submit-test-job` invocation immediately after this point is unaffected.

The `rabbitmqctl delete_queue "test.jobs.${WORKER_ID}"` at the very end of Case 7 is cleanup, not a probe — leave it intact.

- [ ] **Step 4: Run shellcheck**

```bash
shellcheck scripts/test/bootstrap_e2e.sh
```

Expected: no new warnings beyond the existing per-line `# shellcheck disable=...` directives. If a new warning surfaces inside Case 4c (most likely SC2317 — "command appears unreachable" — for code under `set +e`), copy the existing Case 4b's `# shellcheck disable=SC2317` discipline.

- [ ] **Step 5: Local sanity-check the script header parse**

```bash
bash -n scripts/test/bootstrap_e2e.sh
```

Expected: empty output, exit 0 (script parses cleanly even if not run).

- [ ] **Step 6: Commit**

```bash
git add scripts/test/bootstrap_e2e.sh
git commit -m "$(cat <<'EOF'
Issue 15: e2e — Case 4c (probe timeout) + Case 7 cleanup

Case 4c: mutate config to amqp://127.0.0.1:1, run bootstrap-worker,
assert exit 1 + 'did not register a consumer within 15s' stderr +
13s ≤ duration ≤ 17s wall-clock. Restores the working URL afterwards.

Case 7: drop the now-redundant rabbitmqctl list_consumers polling
loop — bootstrap-worker's own probe (wired in by Task 5) performs the
same check.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 7: Final verification

This task is for the operator (or the orchestrating agent) to run before declaring the slice done. No code changes; no commit.

- [ ] **Step 1: Full Rust test suite**

```bash
cargo test -p overmind
```

Expected: all tests green (unit + integration + CLI).

- [ ] **Step 2: Clippy**

```bash
cargo clippy -p overmind --all-targets -- -D warnings
```

Expected: clean. (No new clippy lints expected; if any surface, fix and amend the relevant task's commit before merging.)

- [ ] **Step 3: E2E in a VM**

Per the project's existing pattern (the e2e harness is opt-in, requires Docker, and is intended for a fresh VM):

```bash
sudo OVERMIND_BOOTSTRAP_E2E=1 scripts/test/bootstrap_e2e.sh
```

Expected: all 7 cases pass (1, 2, 4, 4b, **4c (new)**, 5, 6, 7). Case 4c should report `~15s`. Case 1's wall clock budget should now include the probe round-trip — typically adds < 1 s on a local broker.

- [ ] **Step 4: AC traceability check**

Re-read spec §4 D12 (AC mapping). Walk each row, confirm the corresponding test or e2e case demonstrably passed in steps 1-3.

| AC | Verification step |
|---|---|
| Wait up to 15 s; exit 0 once consumer visible | Step 3, Case 1 (clean install) and Case 2 (re-run no-op) |
| Bad `rabbitmq_url` → exit 1 with `WorkerNotReady` within 15 s | Step 3, Case 4c |
| Already-correct worker → exit 0 within 1–2 s | Step 3, Case 2 — verify duration in stdout / by manual timing |
| Bad `worker.host` → fails at scp | Existing Case 5 (UID mismatch fast-fail; same scp-failure shape — no regression) |
| CLI integration test for timeout path | Replaced by unit test, Step 1 (`wait_for_consumer_times_out_against_unreachable_broker`) |
| E2E Case 1 still passes | Step 3, Case 1 |

- [ ] **Step 5: Optional — exercise the hung-connect test locally**

If you are on a host whose network does not RST RFC-1918 attempts to 10.255.255.1, validate the per-attempt-timeout regression guard:

```bash
cargo test -p overmind --lib bootstrap::tests::wait_for_consumer_honors_deadline_when_connect_hangs -- --ignored --nocapture
```

Expected: passes within ~3s. If your CI / local network RSTs the probe instead of black-holing it, the test will see ECONNREFUSED on iteration 1 and pass via the fast-fail path — still a green outcome but doesn't exercise the timeout. Document the result in your shipping notes so the next reviewer knows whether the regression guard fired.
