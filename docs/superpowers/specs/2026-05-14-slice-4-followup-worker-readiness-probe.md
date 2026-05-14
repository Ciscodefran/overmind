# Slice 4 follow-up — `bootstrap-worker` readiness probe

**Issue:** [#15](https://github.com/Ciscodefran/overmind/issues/15) — `bootstrap-worker` readiness probe (consumer registration, not just `systemctl is-active`).

**Parent:** PRD §5.2 (auto-bootstrap step 8), PRD §16 Phase 1 verification.

**Date:** 2026-05-14

**Status:** approved (brainstorming → writing-plans)

---

## 1. Goal

After `worker-bootstrap.sh` exits 0 on the worker, the master must prove that the worker is **actually consuming** the `test.jobs.<worker-id>` queue on the broker before reporting success. Today the master accepts `systemctl is-active --quiet overmind-worker.service` as proof; that signal misses three real failure modes and lets the symptom surface only at the next `submit-test-job`.

## 2. Failure modes the existing check misses

1. **Wrong / unreachable `master.rabbitmq_url`.** The worker process starts (so `is-active` is true momentarily), fails to connect, and systemd's `Restart=on-failure` flips it to failed seconds later — but `bootstrap-worker` already captured the active reading and exited 0.
2. **Connect-but-no-consume.** Worker reaches the broker but a downstream error (permission denied on the per-worker queue declare, e.g.) prevents consumer registration. Systemd still sees the unit as active.
3. **Slow boot under load.** Hot machine; `is-active` is true but the worker hasn't reached the consume loop yet. Subsequent `submit-test-job` fails with `unroutable: no queue for worker-XX`.

## 3. Non-goals

- Worker-side health endpoint / `/healthz`.
- Heartbeat-based readiness (Issue [#7](https://github.com/Ciscodefran/overmind/issues/7) — Slice 7, structured worker heartbeat). When #7 lands, the probe described here can be replaced by waiting for the first heartbeat.
- Restart-loop detection ("worker has restarted 5 times in 30s").
- Master daemon auto-bootstrap retry policy.
- Making the deadline operator-configurable (env var or CLI flag). `READINESS_DEADLINE = 15 s` is a hardcoded constant; tests pass an explicit `Duration` to `wait_for_consumer` instead.

---

## 4. Design decisions

### D1. Probe via AMQP, not `rabbitmqctl`

The master opens an AMQP connection to the same `master.rabbitmq_url` it already uses for `submit-test-job` and calls `queue_declare(passive=true)` for `test.jobs.<worker-id>`. The reply carries `consumer_count`; `>=1` means the worker is consuming.

**Rejected:** the issue's Option A (`rabbitmqctl list_consumers`). Reasons:

- `rabbitmqctl` runs against the broker's local Erlang node — needs `rabbitmq` group / sudo / co-location with the broker. The e2e harness runs rabbitmq in a Docker container; using `rabbitmqctl` from the master implies `docker exec rabbitmq rabbitmqctl …`, which couples bootstrap to the runtime layout.
- Adds a new external dependency the master has never invoked.
- AMQP-based probe uses the same network path the worker uses, so reachability is consistent for both sides — a probe success genuinely proves the worker can reach the broker.

`lapin` is already a workspace dependency.

### D2. One probe variant, three behaviors

A single helper:

```rust
pub async fn wait_for_consumer(
    amqp_url: &str,
    worker_id: &str,
    deadline: Duration,
) -> Result<(), BootstrapError>
```

handles all three failure modes from §2:

| Mode | Probe sees |
|---|---|
| Wrong URL | Repeated connection errors → `WorkerNotReady` after deadline. `last_error` includes the connect error. |
| Connect-but-no-consume | Connect succeeds; queue may exist or not; `consumer_count` stays 0 → retry → `WorkerNotReady` after deadline. |
| Slow boot | First few iterations see `NOT_FOUND` / `consumer_count = 0`; eventually `>= 1` → `Ok(())`. |

### D3. Poll loop shape

```text
deadline_at = Instant::now() + READINESS_DEADLINE
last_err = None
loop:
    remaining = deadline_at.saturating_duration_since(Instant::now())
    if remaining.is_zero():
        return Err(WorkerNotReady { worker_id, deadline_secs: 15, last_error: last_err })

    // Bound the probe by what's left of the global deadline. Without
    // this, lapin::Connection::connect against a blackholed host can
    // block well past the 15 s budget — TCP retries on Linux can run
    // for 60-180 s before giving up. We never let any single probe
    // exceed the operator's wall-clock contract.
    match tokio::time::timeout(remaining, probe_once(amqp_url, worker_id)).await:
        Ok(Ok(()))    => return Ok(())
        Ok(Err(e))    => last_err = Some(format_short(e))
        Err(_elapsed) => last_err = Some(format!("probe attempt exceeded remaining deadline ({}ms)", remaining.as_millis()))

    // Sleep, but never past the global deadline.
    let sleep_for = std::cmp::min(
        READINESS_POLL_INTERVAL,
        deadline_at.saturating_duration_since(Instant::now()),
    );
    if sleep_for.is_zero() { continue; }   // loop top will return WorkerNotReady
    tokio::time::sleep(sleep_for).await
```

`probe_once`:

1. Open a fresh `lapin::Connection`. The previous iteration's connection (if any) is dropped — channel errors on `passive=true` for a non-existent queue close the channel and we'd need a new one anyway; opening a new connection is the simpler invariant.
2. Open a channel.
3. `channel.queue_declare(name, QueueDeclareOptions { passive: true, .. }, FieldTable::default()).await`.
4. Read `info.consumer_count()`. Return `Ok(())` iff `>= 1`; otherwise `Err(NotReadyYet { reason: "consumer_count=0" })`.

Any `Err` from steps 1–3 is captured into `last_err` and the loop continues. The `tokio::time::timeout` wrapper turns a hung connect/declare into a `last_err` and lets the next loop iteration check the global deadline.

### D4. Constants

```rust
const READINESS_DEADLINE: Duration = Duration::from_secs(15);
const READINESS_POLL_INTERVAL: Duration = Duration::from_millis(500);
```

15 s comes from the issue; 500 ms is fast enough that the happy idempotent re-run path completes in 1 round-trip (well under the AC's 1–2 s wall clock budget) and slow enough not to hammer the broker.

### D5. Error variant

```rust
pub enum BootstrapError {
    // ...existing variants...
    WorkerNotReady {
        worker_id: String,
        deadline_secs: u64,
        last_error: Option<String>,
    },
}
```

`Display`:

```text
bootstrap reported active but worker '<id>' did not register a consumer within <N>s (last error: <reason>); see journalctl on the worker for details
```

`last_error: None` is omitted from the display: `…within Ns; see journalctl on the worker for details`. (Unreachable in practice — the probe always runs ≥1 iteration before deadline check — but cheap defense.)

`source()` returns `None` (no `dyn Error` is preserved; lapin's error chain is squashed into the `last_error` string at the boundary).

### D6. Wiring point

`run_bootstrap_inner` (in `crates/master/src/bootstrap.rs`), after `run_remote_script` returns `Ok`, before returning `ExitCode::from(0)`:

```rust
let exit = run_remote_script(&identity, &worker.ssh_user, &worker.host,
                             script_text, &[worker_id, &bin_sha, &unit_sha, &env_sha, &remote_tmpdir]).await?;
// exit is ExitCode::SUCCESS at this point (run_remote_script only returns Ok on success).
wait_for_consumer(&cfg.master.rabbitmq_url, worker_id, READINESS_DEADLINE).await?;
Ok(exit)
```

The probe is the **last** step in `run_bootstrap_inner`. If it fails, the bootstrap has effectively succeeded on the worker (binary + unit installed, service active) but the operator-facing exit is still 1 — the issue's contract.

### D7. Worker-side: no changes

`scripts/worker-bootstrap.sh` is unchanged. The worker's job still ends at step 11 (`systemctl is-active`); the probe is purely master-side.

### D8. Error squashing format

`last_error` is one short line (≤ 200 chars), produced via:

```rust
const FORMAT_SHORT_MAX_CHARS: usize = 200;

fn format_short(e: impl std::fmt::Display) -> String {
    let s = e.to_string();
    // Char-count, NOT byte-len: lapin / OS errors can carry non-ASCII
    // hostnames (IDN) or i18n locale-rendered messages, and slicing on
    // a byte index could land mid-codepoint and panic.
    if s.chars().count() > FORMAT_SHORT_MAX_CHARS {
        let head: String = s.chars().take(FORMAT_SHORT_MAX_CHARS).collect();
        format!("{head}…")
    } else {
        s
    }
}
```

Reason: lapin's anyhow context chain can be deep; the operator-facing stderr line should fit in one terminal row. Using `chars().count() / chars().take(n)` (rather than `s.len() / &s[..n]`) keeps truncation panic-free on arbitrary error text.

### D9. Probe runs on success path only

If `run_remote_script` returns `Err`, we never reach the probe. Existing failure paths (scp failure, ssh failure, remote step failure, master-side fast-fails) are unchanged.

### D10. AmqpClient reuse

Use `crate::amqp::AmqpClient::connect` (same constructor as `submit-test-job`). Do not introduce a parallel connection path. This guarantees the probe's connection semantics (TLS, vhost, etc.) match production traffic.

### D11. Single-flight connection per iteration

The probe opens **one connection per iteration**, not a long-lived connection. Reasons:

- A channel-level NOT_FOUND on `passive=true` closes the channel; a fresh channel on the same connection works, but it's simpler reasoning to open a new connection too.
- The probe's wall-clock budget is bounded; connection overhead at 500 ms intervals (30 attempts max) is ~30 connect handshakes, well within the broker's capacity.
- Avoids stale-connection edge cases under network blips.

### D12. AC mapping

| AC | Coverage |
|---|---|
| Wait up to 15 s; exit 0 once consumer visible | `wait_for_consumer` loop, D3. |
| Bad `rabbitmq_url` (`amqp://127.0.0.1:1`) → exit 1 with `WorkerNotReady` within 15 s | Probe fails to connect every iteration → after deadline, `WorkerNotReady { last_error: "<connect error>" }`. The 15 s wall-clock cap holds even when the bad URL is a TCP black-hole (slow SYN retries) because each `probe_once` is wrapped in `tokio::time::timeout(remaining_deadline, …)` per D3. |
| Already-correct worker → exit 0 within 1–2 s wall clock | First iteration succeeds immediately (consumer already registered from prior run). |
| Bad `worker.host` → fails at scp, not at probe | `scp_file` returns Err → `run_remote_script` never runs → probe never runs. Unchanged. |
| CLI integration test for timeout path | **Replaced** by unit test on `wait_for_consumer` (no SSH stub exists in the codebase; adding one is bigger than this issue). See §6 below. |
| E2E Case 1 still passes | Probe completes within deadline; Case 1 still asserts the `bootstrap OK` summary, etc. |

---

## 5. File-level change map

| File | Change |
|---|---|
| `crates/master/src/bootstrap.rs` | + `BootstrapError::WorkerNotReady` variant. + `READINESS_DEADLINE`, `READINESS_POLL_INTERVAL` consts. + `pub async fn wait_for_consumer(...)`. + private `async fn probe_once(...)`. + private `fn format_short(...)`. Wire into `run_bootstrap_inner` after `run_remote_script` success. Add unit tests for: display of `WorkerNotReady`, `wait_for_consumer` timeout against unreachable port, `format_short` truncation. |
| `crates/master/Cargo.toml` | No change (lapin already a dep). |
| `scripts/test/bootstrap_e2e.sh` | + new **Case 4c** (between 4b and 5) covering the probe timeout path. Restructure **Case 7** to remove its existing `rabbitmqctl list_consumers` poll loop — that loop becomes redundant because bootstrap's own probe now performs the same check. |
| `docs/superpowers/specs/2026-05-14-slice-4-followup-worker-readiness-probe.md` | This file (committed). |

No changes to `scripts/worker-bootstrap.sh`, the systemd unit template, `crates/worker/*`, or CLI surface.

---

## 6. Test plan

### 6.1 Unit tests (`crates/master/src/bootstrap.rs::tests`)

1. **`worker_not_ready_display_includes_deadline_and_last_error`** — constructs `WorkerNotReady { worker_id: "wid", deadline_secs: 15, last_error: Some("conn refused") }` and asserts the rendered string contains `wid`, `15s`, `conn refused`, and `journalctl`.
2. **`worker_not_ready_display_handles_none_last_error`** — same with `last_error: None`; asserts the parenthetical clause is omitted but the rest of the message is intact.
3. **`format_short_truncates_long_messages`** — input string of 300 ASCII chars → output is exactly 201 chars (200 + `…`), ends with `…`.
4. **`format_short_passes_through_short_messages`** — input of 100 chars unchanged.
5. **`format_short_does_not_panic_on_multibyte_boundary`** — input where char #200 is a multi-byte codepoint (e.g., a string of 199 ASCII chars followed by `'❤'` repeated, or a kanji-heavy string ≥ 250 chars). Asserts no panic, output ends with `…`, output's `chars().count() == 201`. Regression guard against the byte-slice bug ruled out in D8.
6. **`wait_for_consumer_times_out_against_unreachable_broker`** — calls `wait_for_consumer("amqp://127.0.0.1:1", "wid", Duration::from_secs(2))` and asserts:
    - Returns `Err(WorkerNotReady { .. })` within 3 s (wall clock check via `Instant::now()` before/after).
    - `last_error` is `Some(_)` and non-empty.
    - Uses a `#[tokio::test]` async test. Note: the deadline override (2 s) is in service of test runtime — the public `wait_for_consumer` takes the deadline as a parameter, so the test passes it directly without modifying the constant.
7. **`wait_for_consumer_honors_deadline_when_connect_hangs`** — points `wait_for_consumer` at a TCP black-hole (e.g., `amqp://10.255.255.1:5672` — a non-routable RFC 5737 / RFC 3330 address that triggers Linux's slow TCP-SYN retry, typically 60-180 s before kernel gives up). Calls with `Duration::from_secs(2)`. Asserts the function returns within 3 s wall clock with `WorkerNotReady`. This is the per-attempt-timeout regression guard for D3. Marked `#[ignore]` if CI envs without raw-socket egress consistently RST instead of black-holing — verify once locally and in CI before un-ignoring.

### 6.2 E2E (`scripts/test/bootstrap_e2e.sh`)

**Existing Case 1** (clean install): no test changes needed; should still pass because the worker registers a consumer well under 15 s. The probe is now part of the wall clock budget — if Case 1's bootstrap time was previously < 5 s, it should now be < 6 s (one extra round trip on the happy path).

**Existing Case 2 / 4 / 4b** (re-runs): probe runs on each, first iteration succeeds immediately. No assertion changes.

**New Case 4c — probe times out on bad URL.** After Case 4b restores the service to active:

1. Mutate the config: replace `rabbitmq_url` with `amqp://127.0.0.1:1` (port 1 is reserved + nothing listens).
2. Run `bootstrap-worker`; capture stdout, stderr, exit code, wall-clock duration.
3. Assert exit code = 1.
4. Assert duration ≥ 13 s and ≤ 17 s (gives the 15 s deadline some elasticity).
5. Assert stderr matches `did not register a consumer within 15s`.
6. **Restore** the config back to the original URL before Case 5, so Case 7's "submit-test-job round-trip" still works.

(No `MainPID` assertion: with the bad URL, the worker can't connect either and crash-loops under `Restart=on-failure`. The operator-facing failure that matters is `bootstrap-worker`'s exit code and stderr — the worker-side outcome is downstream.)

**Case 7 cleanup.** Today, Case 7 contains a manual `rabbitmqctl list_consumers` polling loop (30 s budget) after the re-bootstrap, waiting for the consumer to register. With the probe wired in, this loop is redundant — the re-bootstrap itself blocks until the consumer is registered. **Remove** that polling loop. Case 7's existing submit-test-job assertion stays unchanged.

### 6.3 Tests deliberately not added

- **SSH-stub integration test** (Issue's AC item). The codebase has no SSH stubbing seam — adding one (e.g., a trait-abstracted SshTransport) is bigger than this issue. The unit test for `wait_for_consumer` covers the new error-path logic; the wiring into `run_bootstrap_inner` is straight-line code (`?`-propagation after `run_remote_script`); the e2e Case 4c covers the full end-to-end timeout path with a real ssh + real bash + real network. Combined coverage is sufficient.

---

## 7. Drift guards

- **`Display` exhaustiveness:** the existing `BootstrapError` match in `Display` is exhaustive (no wildcard arm). Adding the new variant forces the compiler to flag the missing arm. (`source()` has a `_ => None` wildcard, so it accepts the new variant silently — that's deliberate; the new variant carries no `dyn Error` to forward.)
- **No new external commands:** keeps the master single-binary; install footprint unchanged.
- **Probe constants are crate-private:** `READINESS_DEADLINE` / `READINESS_POLL_INTERVAL` are not `pub`; callers (only `run_bootstrap_inner`) reach them via `wait_for_consumer`'s signature.
- **No env-var override for the deadline.** Issue scope is fixed 15 s; an env-override would invite test flakiness and operator surprise.

---

## 8. Risks

| Risk | Mitigation |
|---|---|
| Probe adds 1 round-trip to every successful bootstrap | Negligible — < 100 ms on local broker, < 500 ms over WAN. Within Case 1's existing wall-clock budget. |
| Broker rate-limits 30 connect attempts at 500 ms intervals | 30 connects in 15 s is well below RabbitMQ's defaults (no rate limit by default; `connection_max` is unbounded unless configured). |
| Connection close warnings in master logs on each timeout iteration | `tracing::warn!`-level lapin messages are not emitted at the `info` default; if they appear, downgrade by adding `RUST_LOG=info,lapin=error` in operator docs (out of scope for this slice). |
| Probe success on a flapping worker (consumer registers, then disconnects) | Acceptable — the probe is a one-shot readiness signal. Sustained readiness is Issue #7's territory. |
| Test flake on slow CI: probe takes > 1 s on the happy path | Case 1's wall-clock check (if any) needs ≥ 5 s budget after this change. Concretely, no existing wall-clock assertion on Case 1 today — only on Case 6 (fast-fail, ≤ 2 s) — so no flake risk. |

---

## 9. Migration story

None. Pure addition. No config schema change, no on-disk artifact change, no protocol change. Existing successful bootstraps continue to succeed (with a small added wall-clock cost); existing failure paths are unchanged. A worker bootstrapped by an old master continues to work — the probe is a master-side gate only.

---

## 10. Known limitations

### 10.1 The probe proves "a consumer exists", not "the freshly-bootstrapped consumer exists"

`queue_declare(passive=true).consumer_count >= 1` reports that *some* AMQP client is consuming `test.jobs.<worker-id>`. It does **not** carry identity — no client host, PID, connection name, or bootstrap generation. Three sub-cases follow.

| Sub-case | Behavior | Comment |
|---|---|---|
| No-op path (`bin_changed=0 unit_changed=0 env_changed=0`) | Probe sees the consumer registered by the **prior** successful bootstrap. | Acceptable: the prior bootstrap validated that identity. Identity is inherited from history. |
| Restart path (any of `bin/unit/env` changed) | `worker-bootstrap.sh` stops + starts the unit; the old consumer's TCP connection is torn down before the new process execs; only the **new** process can be the consumer the probe sees. | Acceptable: stop-start sequencing gives implicit identity. |
| Rogue same-`worker-id` consumer outside the bootstrap path (e.g. a dev `cargo run -- worker` against the production broker, an orphaned `nohup` worker, a duplicate host not in config) | Probe sees the rogue, returns `Ok`; the freshly-bootstrapped worker may be crash-looping silently; next `submit-test-job` may be absorbed by the rogue. | **Not caught by this probe.** |

The third sub-case is the open gap. It requires the Phase 1 invariant (`bootstrap-worker` is the only mechanism that wires up `test.jobs.<worker-id>`) to be violated by external hygiene failure.

### 10.2 Why not close the gap in this slice

- Closing it requires an identity-bearing signal from the worker (e.g. a per-boot nonce on a state queue, or a heartbeat with `worker_id + generation`). That signal IS the **Slice 7 structured heartbeat protocol** — Issue [#7](https://github.com/Ciscodefran/overmind/issues/7).
- Two partial mitigations were considered and rejected:
    1. *Force a restart on every bootstrap.* Lets the probe rely on the drop-to-0-then-rise transition for identity. Breaks the idempotent no-op contract (e2e Case 2).
    2. *Set a per-bootstrap consumer-tag and query consumer tags.* Querying consumer tags requires either the HTTP management plugin or `rabbitmqctl`, both of which we explicitly rejected in D1.

### 10.3 Migration path

When Issue #7 lands, `wait_for_consumer` is replaced by waiting for the first heartbeat carrying the expected `worker_id` and a `generation` matching the current bootstrap attempt (e.g., the `env_sha` already passed to `worker-bootstrap.sh` as positional arg 4). At that point, sub-case 3 is closed: a rogue consumer cannot fabricate the master's chosen generation token.

### 10.4 Operational guidance for this slice

Until Issue #7 lands, operators are expected to maintain the Phase 1 invariant by deployment hygiene:

- Worker-id values in `config.yaml` are unique (the loader already enforces this).
- No worker process for a given `worker-id` runs outside `bootstrap-worker` (e.g., no dev `cargo run -- worker --id worker-XX` against the production broker).
- Duplicate hosts running the same worker-id are out of scope; Slice 4 is single-host-per-id.

These are the same hygiene constraints today's `is-active`-only check already depends on. The probe does not weaken them; it just doesn't strengthen them either.
