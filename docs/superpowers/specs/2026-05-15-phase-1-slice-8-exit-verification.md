# Phase 1 / Slice 8 — Phase 1 exit verification (`submit-test-job --assert-*` + `verify-phase-1`)

**Status:** Brainstorming (awaiting user approval)
**Issue:** [#8 — Phase 1 / Slice 8: Phase 1 exit verification — submit-test-job with --assert flags](https://github.com/Ciscodefran/overmind/issues/8)
**Parent:** PRD §16 Phase 1 (Cluster Foundation) — formal exit criterion
**Blocked by:** [#5](https://github.com/Ciscodefran/overmind/issues/5) (closed — NFS marker), [#6](https://github.com/Ciscodefran/overmind/issues/6) (closed — Master registry), [#7](https://github.com/Ciscodefran/overmind/issues/7) (closed — Heartbeat state DB)
**Authors:** Cisco (jsktec@gmail.com), Claude (Opus 4.7)
**Date:** 2026-05-15

---

## 1. Goal

Make "Phase 1 done" mean exactly one thing: `overmind verify-phase-1` exits 0. After this slice ships:

- `overmind submit-test-job <worker>` gains three default-on assertion flags that exercise every Phase 1 invariant in a single round trip: that the worker is heartbeating into the state DB (Slice 7), that its NFS read-path is healthy (Slice 5), and that the spawned container was pulled from the master's local registry (Slice 6).
- A new `overmind verify-phase-1 [<worker-ids>...]` aggregator runs `submit-test-job` (with all assertions on) against each enabled worker and prints a one-line readiness verdict.
- PRD §16 — `Brainstorming.md` Phase 1 §검증 — gets a single new bullet naming `overmind verify-phase-1` as the formal exit criterion.

Why this slice exists: until now, "Phase 1 healthy" was a tribal-knowledge composite of "Slice 5 e2e passes" + "Slice 6 e2e passes" + "Slice 7 e2e passes" + "tracer still works". After Slice 8, a fresh operator on a freshly bootstrapped cluster runs one command, reads one exit code, and knows.

The slices it composes (5/6/7) stay byte-stable at every public seam. The only protocol delta is a new optional field on `JobResult` (`image_pulled`); existing readers ignore it.

## 2. Non-goals (scope discipline)

- **No new daemon background tasks.** `verify-phase-1` is a one-shot CLI verb that returns and exits. No long-poll, no watcher, no scheduler.
- **No assertion retries / backoff.** Single attempt per assertion per worker. If a transient broker glitch causes one failure, operators re-run. Auto-retry would mask the failure modes the AC exists to surface.
- **No persistent verification log.** Output is stdout; nothing written to disk, nothing recorded in the state DB.
- **No worker config changes.** No new env vars, no `worker.env` additions, no `worker-bootstrap.sh` arg changes. The new `image_pulled` field is filled from data the worker already has in memory (`Job.image`, which it just pulled).
- **No registry-content verification.** The `--assert-registry` check is a prefix match on the *image name* the worker echoes back. We do not crack the manifest, hash the layers, or query the registry HTTP API. The contract is "the worker pulled from `<docker_registry>/...`, not from Docker Hub" — Slice 6's primary regression risk.
- **No parallel worker verification.** `verify-phase-1` walks workers sequentially. Phase 1 clusters are 1–3 workers; parallelism saves <30 s of wall time at the cost of interleaved logs. Phase 2 can revisit when the worker count grows.
- **No `--assert-*` flags on `submit-test-job` for arbitrary user-supplied images.** The flags are wired to the tracer flow's defaults (image = `<registry>/overmind/tracer:latest`, cmd = `cat /mnt/overmind/test-marker.txt` when `--assert-nfs`). A future "submit-job" verb that accepts a user image will need its own assertion surface; Slice 8 does not pre-design it.
- **No JSON output for `verify-phase-1` in Slice 8.** Phase 1 is operator-driven (terminal output); a `--json` flag joins the verify aggregator when an automated consumer materialises (probably during Phase 2c recovery work).
- **No effect on the slice-2 tracer flow when assertions are turned off.** `--no-assert-heartbeat --no-assert-nfs --no-assert-registry` MUST produce byte-identical wire behaviour to today's slice-2 tracer (echo hello, no marker capture, no DB lookup). This is an explicit AC; D8 documents the mechanism.
- **No master-side change to `Job` schema.** The Job message that travels worker-bound is unchanged. Only the reply (`JobResult`) gains `image_pulled`.
- **No assertion against worker state machine variants.** Phase 1 lane states are `{idle, setup, working}` (Slice 7 D14). `--assert-heartbeat` only checks `stale=false` + freshness, not lane content.
- **No alerting / notification on verification failure.** Exit code is the signal. CI surfaces it; humans read it.
- **No re-evaluation of `--assert-nfs`'s slice-5 happy path semantics.** Slice 5 already implements pre-dispatch read + worker stdout compare. Slice 8 *adds* the post-completion re-read (D6) — it does not rewrite the existing comparison.

## 3. Architectural decisions

| #   | Question                                                  | Decision                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
|-----|-----------------------------------------------------------|---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| D1  | Where do the three assertions live in the code?           | New module `crates/master/src/verify.rs`. Exposes `submit_with_assertions(cfg, worker_id, opts, config_path) -> AssertionReport` and `verify_phase_1(cfg, worker_ids, config_path) -> ExitCode`. `submit.rs` keeps its AMQP-focused boundary; verify composes on top, calling the existing `submit_test_job_inner` (lifted to `pub(crate)` so verify can collect its outputs without re-implementing the AMQP dance). Alternative (inline in `submit.rs`) rejected: assertion logic + DB access + multi-worker aggregation would push `submit.rs` past 700 lines.  |
| D2  | Wire protocol delta for `--assert-registry`?              | Add `JobResult.image_pulled: Option<String>` next to the existing `tracer_stdout`. Worker fills it on the success path with the same value it passed to `bollard::create_container` (which is the `Job.image` it received, post-pull). `#[serde(default, skip_serializing_if = "Option::is_none")]` preserves wire-stability for slice-5/6/7 readers. Alternative (have master verify against `Job.image` it sent) rejected: that proves the master's config, not what the worker actually did — and the issue explicitly says "Master verifies via the response message including the image name pulled". |
| D3  | `--assert-registry` comparison rule?                      | `image_pulled.starts_with(&format!("{}/", cfg.master.docker_registry))`. The trailing slash is load-bearing: without it, a registry `master.tailnet:5000` would silently match an image pulled from `master.tailnet:5000abc` (in theory) or from a hypothetical future registry `master.tailnet:50001`. `cfg.master.docker_registry` is the source of truth — same value used by `submit::default_image`. Missing `image_pulled` field (None) → FAIL with "worker did not return image_pulled (old worker?)". |
| D4  | `--assert-heartbeat` query semantics?                     | Open the state DB read-only (`StateStore::open_read_only`) — same entry point `overmind status` uses (Slice 7 D49). Look up `workers.id = <worker>`. PASS iff (a) row exists, (b) `stale = false`, (c) `now() - last_seen_at < heartbeat.stale_threshold_seconds` (config default 30 s — re-use the same value the reaper uses, not a separately-tunable verify threshold). The reaper has 5 s granularity; if the worker died mid-job, the reaper has had at most ~5 s + 30 s = 35 s to flip `stale=true`. Worst case the freshness check carries the verdict before the reaper does. |
| D5  | When to query the DB for `--assert-heartbeat`?            | Immediately after the worker reply arrives, no wait. Reasoning: the worker just published a `JobResult`, which means it was alive at the moment of reply — but that's not what the assertion checks. The assertion checks the heartbeat channel. If the heartbeat channel is broken (e.g. worker is consuming jobs but its heartbeat task crashed), `last_seen_at` will be > 30 s and we want to FAIL. A wait-loop would mask that exact bug. Alternative ("wait one heartbeat interval, then re-check") rejected: doubles verify wall-time and only papers over a real failure mode. |
| D6  | `--assert-nfs` mid-run detection?                         | Slice 5's pre-dispatch read is preserved unchanged. Slice 8 adds a **post-completion re-read**: after the reply arrives, master re-reads `<nfs_export>/test-marker.txt` and requires `marker_pre == worker_stdout == marker_post`. Any divergence FAILs with a labeled diff. This makes the "edit marker between dispatch and completion" AC deterministic regardless of NFS cache behaviour — if the marker was edited mid-flight, `marker_pre != marker_post` flips the verdict even if the worker happened to read the cached old value. Without this, the AC is non-deterministic (worker cache state controls the result). |
| D7  | CLI flag style for the three opt-outs?                    | `clap::ArgAction::SetFalse` on three independent `--no-assert-*` flags, each storing into a `bool` defaulting to `true`. Final flag surface: `--no-assert-heartbeat`, `--no-assert-nfs`, `--no-assert-registry`. Pros: standard clap idiom, no custom parser, default-true matches the issue's "Phase 1 default-on" requirement. Alternative (`--assert-X=true\|false`) rejected: clunky in shell scripts and breaks the "opt out selectively" mental model. Alternative (drop the prefix and use `--skip-X`) rejected: future phases that flip the default will want `--assert-X` flags to come back on the same names.  |
| D8  | `--no-assert-*` MUST reproduce slice-2 wire behaviour.    | When all three opts-out are set, the master takes the *exact* slice-2 path: `Job.assert_nfs = false`, no DB lookup, no post-completion marker re-read, no registry check, no `image_pulled` field is *read* by the master (the worker may still populate it — but the master ignores it). The implementation guarantees this by gating each assertion behind its own bool *before* any new side-effect. Test: `slice8_e2e.sh` Case 5 asserts wire-level parity (broker queue contents identical) against the slice-2 tracer payload. |
| D9  | `verify-phase-1` execution model?                         | Sequential. Iterate `cfg.workers[]` filtering `enabled=true`; for each, call `submit_with_assertions(... all on ...)`; print one OK/FAIL line per worker as it returns; accumulate into a final summary. Total wall time = sum of per-worker round-trips. With 1–3 Phase 1 workers and ~1 s per round trip, this is ≤ 3 s typical, ≤ 30 s pessimistic (one worker times out). |
| D10 | `verify-phase-1` worker selection?                        | No positional args → all enabled workers in `cfg.workers[]`. Positional args → only those IDs. Unknown ID or disabled worker named explicitly → exit 2 with the same `"unknown worker-id '<id>'"` / `"worker '<id>' is disabled"` error messages `submit-test-job` already produces. Disabled workers in the "all enabled" sweep are silently skipped (matches the existing `find_worker` discipline). |
| D11 | Aggregate exit code on partial failure?                   | Exit 1 if any single worker fails. The summary line names the failures: `Phase 1 readiness: 1/2 workers OK; failed: worker-02 (heartbeat, registry)`. Exit 0 iff every probed worker passes every enabled assertion. Exit 2 reserved for CLI/config errors (unknown worker, missing config). |
| D12 | Per-worker success line format?                           | One line, fixed key=value pairs: `OK worker=<id> round_trip=<N>ms heartbeat_age=<N>s nfs_marker=match registry=<host>`. Skipped assertions render as `heartbeat=skip` / `nfs_marker=skip` / `registry=skip`. Round-trip is always present (it's the submit-test-job latency, independent of the assertions). |
| D13 | Per-worker failure line format?                           | Lead line names the worker, followed by one indented line per failing channel. Order: `submit` (if `submit_error.is_some()`), then `--assert-heartbeat`, `--assert-nfs`, `--assert-registry` (each only if present and `Some(Err)`). Example for a stopped worker (submit timed out AND heartbeat is stale): `FAIL worker=worker-01` / `  submit: timed out after 30s waiting for worker-worker-01` / `  --assert-heartbeat: last_seen_at = 47s ago, > 30s threshold` / `  --assert-nfs: submit failed; cannot evaluate` / `  --assert-registry: submit failed; cannot evaluate`. The `cannot evaluate` lines are deliberately verbose — they tell the operator the assertion couldn't run, distinguishing it from a silently skipped assertion (which is rendered as `<channel>=skip` on the success path per D12). Indentation makes the structure scannable in CI logs. |
| D14 | `submit-test-job` exit-code contract under assertions?    | Existing exit-0 / exit-1 / exit-2 buckets are preserved. Exit 0 ⇔ AMQP round-trip succeeded AND every enabled assertion passed. Exit 1 ⇔ AMQP round-trip failed OR any enabled assertion failed. Exit 2 ⇔ CLI/config error (unknown worker, disabled worker, missing config, unparseable config). **This contract is enforced at the CLI wrapper, not inside `submit_with_assertions`.** `run_submit_test_job` (and `verify_phase_1`) call `cfg.find_worker(id)` BEFORE entering the async assertion path; unknown/disabled returns exit 2 immediately with stderr matching slice-5/6/7 phrasing. `submit_with_assertions` trusts its input is a valid enabled worker — its returned `AssertionReport` collapses cleanly to exit-0/exit-1 via `report.passed()`. Without this split, the `AssertionReport.submit_error` channel would conflate "operator typo" with "runtime AMQP failure" and the CLI could only return exit 1 for both (the original Codex adversarial finding). |
| D15 | Worker change for `image_pulled`?                         | One field. In `worker/src/runtime.rs`'s success path (where `JobResult { status: Success, ... }` is constructed), add `image_pulled: Some(job.image.clone())`. Failure / Expired paths leave it `None`. This is ~3 lines of code; no logic change. |
| D16 | Heartbeat-age computation?                                | `chrono::Utc::now().signed_duration_since(DateTime::parse_from_rfc3339(&row.last_seen_at)?.with_timezone(&Utc))`. Negative values (worker clock ahead of master clock) clamp to 0 for display purposes but still count as fresh. Same parsing path as Slice 7's `humanize_last_seen` in `main.rs`. |
| D17 | DB-access timing inside `submit_with_assertions`?         | Open the DB *once* per call, after the AMQP reply arrives, by awaiting `StateStore::open_read_only(&url).await` from the already-async `submit_with_assertions`. Slice 7's `StateStore` methods already wrap their `rusqlite` blocking work in `spawn_blocking` internally (Slice 7 D4); the verify path adds no second layer. `verify-phase-1` opens it once *per worker* — yes that's N opens for N workers, but each open is sub-millisecond and the alternative (one shared handle across the aggregator) leaks Slice 7's "one process-wide handle" pattern out of the daemon scope, which is undesirable for a one-shot CLI verb. The master CLI uses a current-thread tokio runtime (`Builder::new_current_thread`); the assertion helpers must therefore be plain `async fn` — `tokio::task::block_in_place` panics in that runtime and is forbidden in this path. |
| D18 | Where does `cfg.master.heartbeat.stale_threshold_seconds` come from when assertions run?  | Reused verbatim from Slice 7 (D19). If the operator tuned it (uncommon — defaults are 10 s interval / 30 s threshold / 5 s reaper), the verify command honours the tuned value. Default rendering is `30s threshold` in failure output. Slice 8 introduces NO new tunable. |
| D19 | Mid-run NFS marker reads — racy with `reset-nfs-marker`?  | The post-completion re-read happens after the worker's `cat` returned, so we're reading the same file the worker just observed. If an operator runs `overmind reset-nfs-marker` between dispatch and completion (or another `submit-test-job --assert-nfs` runs concurrently), the marker WILL differ pre/post and the assertion will FAIL — that's the desired signal. `--assert-nfs` is not safe to run concurrently against the same master; the AC text accepts this. Documented in §7 R1. |
| D20 | What is the canonical "image to be pulled" for verify?    | `submit::default_image(cfg)` — i.e. `<docker_registry>/overmind/tracer:latest`. Same image the slice-5/6/7 e2e use; built by `overmind build-tracer` once per cluster. Verify does not introduce a new image. |
| D21 | What if `image_pulled` is missing from a worker reply?    | Treated as `FAIL --assert-registry: worker did not return image_pulled (worker binary predates slice 8)`. Distinct error message so the operator's first move is "rebuild + redeploy worker binary", not "check my registry config". |
| D22 | New `cargo` dependencies?                                 | None. Verify uses `rusqlite` (already pulled in by Slice 7 via the `overmind` lib), `chrono` (already in workspace), `clap` (already in `master`). No new crates. |
| D23 | `Brainstorming.md` PRD §16 edit?                          | Single new bullet under "Phase 1 — Cluster Foundation §검증" preceding the existing `submit-test-job` bullets: `- **Phase 1 종료 기준**: \`overmind verify-phase-1\` 가 모든 워커에 대해 exit 0 ⇔ Phase 1 done.` The existing bullets stay — they document the primitives that compose the verify command. |
| D24 | Worker-id grammar (D51 of Slice 7) and verify?            | `verify-phase-1 <worker-id...>` validates each positional ID through the same `cfg.find_worker(id)` path used by `submit-test-job` (which enforces D51's grammar at config-load time). No new grammar rules; no new failure modes. |
| D25 | Test-script privilege boundary?                           | Per `[[feedback_test_scripts_use_overmind_user]]`: `slice8_e2e.sh` uses `sudo -u overmind` for every `overmind` invocation that touches the AMQP broker, state DB, or NFS export. Matches slices 4/5/6/7. Marker-edit and busybox-pull steps in Cases 3 and 4 use the host root user (they need to write `/srv/overmind/test-marker.txt` and run `docker pull docker.io/library/busybox`) — annotated inline in the script. |
| D26 | UID separation (D38 of Slice 7) and verify?               | None. The verify command opens state.db read-only via `open_read_only` (no chmod, no chown, no migration). Per `[[feedback_uid_separation]]`, this respects the master-runtime user (`overmind:overmind`); workers are not involved in DB access. |
| D27 | Provider-neutral language?                                | Per `[[feedback_provider_neutral_networking]]`: spec text says "private network reachable" / "configured registry host", never "Tailscale". The default registry value `master.tailnet:5000` in the spec text is the operator-renderable string from Slice 6's installer; the verify code refers to it through `cfg.master.docker_registry` and does not interpret the hostname. |
| D28 | Test gating for verify integration tests?                 | Existing `OVERMIND_DOCKER_TESTS=1` env still gates broker-using paths (matches slices 5/6/7). Pure unit tests in `verify.rs` (assertion-helper logic against in-memory fixtures) run unconditionally. `slice8_e2e.sh` requires `OVERMIND_E2E=1` (opt-in, like slice7_e2e.sh). |
| D29 | Where does the `--config` flag come from on verify-phase-1? | Inherits the existing global `--config` flag on the `Cli` struct (Slice 7 `main.rs` already declares `#[arg(global = true)]`). No new arg on the subcommand. |
| D30 | Verify command output destination?                        | stdout for OK/FAIL lines and the aggregate summary. stderr for tracing logs (existing `init_tracing` path). This matches Slice 7's `overmind status`, which prints the table to stdout and tracing to stderr. CI/scripts can `2>/dev/null` to suppress tracing noise. |
| D31 | What if `verify-phase-1` is run while the master daemon is down? | The DB lookup in `--assert-heartbeat` will succeed (the DB file exists), but every row's `last_seen_at` will be older than 30 s (no fresh writes since daemon stop) → every worker FAILs with `--assert-heartbeat` evidence pointing at last_seen_at age. The submit also fails earlier — the AMQP connect attempt errors out and the per-worker round trip returns exit 1 *before* the assertion phase. Net: verify exits 1 with a clear "broker connect" trace per worker. Documented in §7 R2. |
| D32 | What if `state.db` doesn't exist at all?                  | Slice 7's `StateStore::open_read_only` returns `StoreError::Missing { path }`. Verify maps this to the same `error: state DB <path> does not exist — has 'overmind master' run yet?` message + exit 2 that `overmind status` uses. Exit 2 because it's the "operator hasn't completed setup" class, distinct from "setup done but a worker is broken". |
| D33 | What does the `verify-phase-1` aggregate summary look like? | Two lines, scaled to the result. On all-pass: `Phase 1 readiness: <N>/<N> workers OK`. On any-fail: `Phase 1 readiness: <pass>/<N> workers OK; failed: <id>(<reasons>)[,<id>(<reasons>)]...`. The `<reasons>` is a comma-joined subset of `{heartbeat,nfs,registry,submit}` (where `submit` covers the case where the AMQP round trip itself failed before any assertion ran). Empty cluster (no enabled workers): exit 2, `error: no enabled workers in <config-path>`. |
| D34 | Tracer-stdout truncation interaction with `--assert-nfs`? | Slice 5 truncates worker stdout to `MAX_STDOUT_BYTES = 4096` with a literal `[truncated]` suffix. If the marker file is somehow >4096 bytes (operator wrote a giant marker manually), the existing comparison already FAILs because `worker_stdout != marker_pre`. The post-completion re-read inherits the same trim-and-compare semantics. No change. |
| D35 | What does the `image_pulled` field look like over the wire? | Plain string. `Job.image` is a fully-qualified Docker image reference (`<host>/<repo>:<tag>`). Worker echoes it verbatim into `JobResult.image_pulled` after the container is created. No normalisation (don't strip tag, don't add `@sha256:`). The assertion is a string-prefix check; over-engineering the field shape would only invite future drift. |
| D36 | What does `cargo fmt` / `cargo clippy --workspace -- -D warnings` look like? | The full clippy+fmt gate is enforced in CI before merge (`scripts/ci/lint.sh`). Slice 8 introduces ~250 lines of Rust across one new module plus small edits to `protocol.rs`, `main.rs`, `runtime.rs`. Clippy lints stay green; no `#[allow(...)]` is added. |
| D37 | What does `--help` text look like on `submit-test-job`?   | clap auto-renders the three new flags. Each gets a one-line doc-comment: `--no-assert-heartbeat` / `Skip the --assert-heartbeat check (default: assert on)`, etc. `--help` for `verify-phase-1`: `Run submit-test-job with all assertions against each enabled worker; exits 0 iff every worker passes.` Positional args described as `[<worker-ids>...] : Workers to verify. Default: all enabled workers in --config.` |
| D38 | What about the slice-5 `--assert-nfs` flag — does it move? | No. `--assert-nfs` on `submit-test-job` is now default-true (was default-false in slice 5). The slice-5 spec keeps using `--assert-nfs` to mean "the optional bind-mount + marker-cat behaviour"; in Slice 8 that's always on unless `--no-assert-nfs`. Tests that currently pass `--assert-nfs` keep working (clap accepts both flag names when both are declared — but D7 says we use `SetFalse` *only*, so we drop the explicit `--assert-nfs` flag). Migration impact: `slice5_e2e.sh` currently invokes `submit-test-job worker-01 --assert-nfs`; it needs to drop the flag (or pass `--no-assert-heartbeat --no-assert-registry --assert-nfs` to keep slice-5-only semantics). Concrete edit listed in §5.7. |
| D39 | What changes about clap's bool argument handling between slice 5 and slice 8? | In slice 5, `assert_nfs: bool` was a presence flag (`#[arg(long)]`, default false, set to true when `--assert-nfs` appears). In slice 8 we replace it with three independent `assert_* : bool` fields, each default-true and flipped to false by `#[arg(long = "no-assert-X", action = ArgAction::SetFalse)]`. The slice-5 `--assert-nfs` flag NAME is removed from the CLI surface — its semantics now live in the default-true `assert_nfs` field. This is the only operator-visible behavioural change; called out explicitly in §8 migration. |
| D40 | Forward-compat with the future `--json` output?           | The structured `AssertionReport` is the data; `verify.rs::render_text(&report)` is the printer. A future `verify-phase-1 --json` flag adds a second `render_json` printer over the same data. Keep `AssertionReport` `#[derive(Serialize)]` from day 1 so the JSON shape doesn't need to be reverse-engineered later. Not exposed via CLI in Slice 8. |
| D41 | Verify behaviour when `cfg.workers[]` is empty?           | Exit 2 with `error: no enabled workers in <config-path>` (matches D33 phrasing for the no-positional-args case). |
| D42 | Verify with explicit positional args matching no workers? | Each unknown ID → exit 2 immediately (`unknown worker-id '<id>' in <config-path>`) — same as `submit-test-job`. Verify never silently skips a typo'd argument. |
| D43 | What if `Job.image` changes mid-cluster (a worker has an outdated cache)?  | `image_pulled` echoes what the worker *passed to docker create*, which is `Job.image` — i.e. what the master sent in this round trip. There's no race: the master sent X, the worker pulled and ran X, the worker echoes X back. If two clusters share a broker (which is unsupported in Phase 1), one master's submit + the *other* master's reply consumption would produce mismatches earlier (correlation_id check) — assertion path never reached. |
| D44 | What's the verify command's effect on the state DB?       | None. Verify opens `state.db` *read-only* (`OpenFlags::SQLITE_OPEN_READ_ONLY`); zero rows are written. The `submit` step *does* trigger a fresh heartbeat (next worker tick within ≤ `interval_seconds`) which the daemon writes to the DB, but that's the daemon's normal path — not verify's. |
| D45 | Interaction with `overmind status`?                       | None. Verify and `status` both read the same DB through the same `open_read_only` entry point. Operators can run `overmind status` immediately after `overmind verify-phase-1` to see updated rows (the heartbeats triggered by the verify submits will have landed). No coordination needed. |
| D46 | Test-only image override?                                 | `OVERMIND_TEST_IMAGE` env var. When set and non-empty, `submit_with_assertions` uses its value as `Job.image` instead of `submit::default_image(cfg)`. cfg.master.docker_registry is NOT touched — the master's `check_registry` assertion still computes the expected prefix from cfg, so an override to `docker.io/library/busybox:latest` against a cfg with `docker_registry: master.tailnet:5000` produces a true registry-prefix mismatch. This is the only sane way to drive Case 4 (the stopped-worker registry regression test): rewriting cfg.master.docker_registry would also rewrite `default_image` AND the expected prefix in `check_registry`, leaving nothing to mismatch against — the original Codex adversarial finding. Parallel to slice 5's `OVERMIND_TEST_CMD` / `OVERMIND_ASSERT_NFS_TEST_CMD` escape hatches; not advertised in `--help`; documented only in this spec. Empty / whitespace-only values fall through to `default_image(cfg)` (so `OVERMIND_TEST_IMAGE=""` is identical to unset). |
| D47 | Heartbeat assertion independence from submit outcome?     | The heartbeat assertion is a *pure DB read* with no dependency on the AMQP round trip — it MUST run regardless of whether `submit_test_job_inner_raw` succeeded, failed, or timed out. If submit fails (worker stopped → queue exists, no consumer → 30 s message TTL → master times out waiting for reply), the `AssertionReport` is built with `submit_error: Some(...)` AND `heartbeat: Some(Err("last_seen_at = Ns ago, > 30s threshold"))` AND `nfs: Some(Err("submit failed; cannot evaluate"))` AND `registry: Some(Err("submit failed; cannot evaluate"))`. The renderer prints BOTH the submit error and the heartbeat failure, so the operator sees the full picture. Without this independence, the formal Phase 1 stopped-worker AC (`FAIL --assert-heartbeat: last_seen_at = ...`) would never fire — the original Codex adversarial finding. NFS and registry remain submit-dependent because they require fields from `JobResult`; their failure when submit failed is reported as "cannot evaluate" rather than left as `None` (silent skip), so operators can distinguish "assertion off" from "assertion couldn't run". |

## 4. Repository layout (post-Slice-8)

```
overmind/
├── crates/
│   ├── master/
│   │   ├── src/
│   │   │   ├── verify.rs          # NEW: AssertionReport, submit_with_assertions, verify_phase_1
│   │   │   ├── submit.rs          # `submit_test_job_inner` becomes pub(crate); accepts AssertionOpts
│   │   │   ├── main.rs            # SubmitTestJob gains three --no-assert-* flags;
│   │   │   │                      # VerifyPhase1 { worker_ids: Vec<String> } subcommand added
│   │   │   ├── protocol.rs        # JobResult gains image_pulled: Option<String>
│   │   │   ├── state.rs           # unchanged
│   │   │   ├── heartbeat.rs       # unchanged
│   │   │   ├── nfs.rs             # unchanged
│   │   │   ├── registry.rs        # unchanged
│   │   │   ├── tracer.rs          # unchanged
│   │   │   ├── bootstrap.rs       # unchanged
│   │   │   ├── amqp.rs            # unchanged
│   │   │   └── config.rs          # unchanged (no new fields)
│   │   ├── tests/
│   │   │   ├── verify.rs          # NEW: assertion-helper unit tests + AssertionReport rendering
│   │   │   ├── cli.rs             # verify-phase-1 help text + unknown-worker exit codes
│   │   │   ├── protocol.rs        # adds image_pulled round-trip test
│   │   │   ├── config.rs          # unchanged
│   │   │   ├── heartbeat_db.rs    # unchanged
│   │   │   ├── heartbeat_concurrent.rs # unchanged
│   │   │   └── status_cli.rs      # unchanged
│   │   └── Cargo.toml             # unchanged (no new deps)
│   └── worker/
│       ├── src/
│       │   ├── runtime.rs         # JobResult { ..., image_pulled: Some(job.image.clone()) } on success
│       │   ├── main.rs            # unchanged
│       │   ├── heartbeat.rs       # unchanged
│       │   └── docker.rs          # unchanged
│       └── tests/
│           └── heartbeat_publisher.rs  # unchanged
├── scripts/
│   ├── install.sh                 # unchanged
│   ├── worker-bootstrap.sh        # unchanged
│   └── test/
│       ├── slice5_e2e.sh          # update: drop `--assert-nfs` (now default-on); pass `--no-assert-heartbeat --no-assert-registry` to preserve slice-5-only semantics (D38)
│       ├── slice6_e2e.sh          # unchanged
│       ├── slice7_e2e.sh          # unchanged
│       └── slice8_e2e.sh          # NEW: opt-in OVERMIND_E2E=1, 5 cases (§6)
├── systemd/                       # unchanged
├── docs/superpowers/specs/
│   └── 2026-05-15-phase-1-slice-8-exit-verification.md  # this spec
├── Brainstorming.md               # § 16 Phase 1 §검증 gains one new bullet (D23)
└── Cargo.toml                     # unchanged
```

## 5. Detailed designs

### 5.1 `JobResult.image_pulled` field (`crates/master/src/protocol.rs`)

```rust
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

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracer_stdout: Option<String>,

    /// Slice 8: image reference passed to `docker create` by the worker.
    /// Set on the success path; None on Failure/Expired (no container
    /// was created). Master compares against
    /// `cfg.master.docker_registry` for the `--assert-registry` check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_pulled: Option<String>,
}
```

Default `None`, skipped when None; pre-Slice-8 master readers parse Slice-8 payloads cleanly, and pre-Slice-8 workers (none exist in production yet, but for symmetry) produce payloads Slice-8 master parses cleanly — only the assertion would FAIL with "old worker?" evidence per D21.

### 5.2 Worker change (`crates/worker/src/runtime.rs`)

Single edit on the success path:

```rust
// In the branch that builds JobResult { status: JobStatus::Success, ... }:
JobResult {
    job_id: job.job_id.clone(),
    worker_id: job.worker_id.clone(),
    status: JobStatus::Success,
    exit_code: Some(exit_code),
    container_id: Some(container_id),
    started_at: Some(started_at),
    ended_at: Some(ended_at),
    error: None,
    tracer_stdout,                          // unchanged
    image_pulled: Some(job.image.clone()),  // NEW (D15)
}
```

Failure / Expired branches leave `image_pulled: None`. No new error-handling path; no new logging.

### 5.3 Assertion opts and report (`crates/master/src/verify.rs`)

```rust
use serde::Serialize;
use std::time::Duration;

/// Operator-controlled toggles for the three Phase 1 assertions.
/// Default: all on (Phase 1 exit criterion).
#[derive(Debug, Clone, Copy)]
pub struct AssertionOpts {
    pub heartbeat: bool,
    pub nfs: bool,
    pub registry: bool,
}

impl Default for AssertionOpts {
    fn default() -> Self {
        Self { heartbeat: true, nfs: true, registry: true }
    }
}

impl AssertionOpts {
    /// Slice-2 wire parity: every assertion off. Used by callers that
    /// want to reproduce the original tracer behaviour (D8).
    pub fn all_off() -> Self {
        Self { heartbeat: false, nfs: false, registry: false }
    }

    /// True iff `Job.assert_nfs` should be set on the dispatched job.
    /// Drives the cmd selection in `submit::select_cmd` (slice 5).
    pub fn job_assert_nfs(&self) -> bool { self.nfs }
}

#[derive(Debug, Clone, Serialize)]
pub struct AssertionReport {
    pub worker_id: String,
    pub round_trip_ms: u128,
    /// Each Option is None when the assertion was skipped, Some(Ok(_))
    /// when it passed, Some(Err(_)) when it failed.
    pub heartbeat: Option<Result<HeartbeatEvidence, String>>,
    pub nfs: Option<Result<NfsEvidence, String>>,
    pub registry: Option<Result<RegistryEvidence, String>>,
    /// Distinct from any assertion result: this captures the case where
    /// the AMQP submit itself never completed (timeout, unroutable,
    /// reply parse error). When Some, no assertion is run and all three
    /// fields above are None.
    pub submit_error: Option<String>,
}

impl AssertionReport {
    pub fn passed(&self) -> bool {
        if self.submit_error.is_some() { return false; }
        let ok = |r: &Option<Result<_, _>>| matches!(r, None | Some(Ok(_)));
        ok(&self.heartbeat) && ok(&self.nfs) && ok(&self.registry)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct HeartbeatEvidence {
    pub age_secs: i64,
    pub stale: bool,
}
#[derive(Debug, Clone, Serialize)]
pub struct NfsEvidence {
    pub marker_pre: String,
    pub marker_post: String,
    pub worker_stdout: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct RegistryEvidence {
    pub image_pulled: String,
    pub expected_prefix: String,
}
```

`AssertionReport` is `Serialize` from day one (D40); the JSON renderer arrives in a future slice.

### 5.4 `submit_with_assertions` entry point

```rust
/// Test-only image override. D46.
const TEST_IMAGE_ENV: &str = "OVERMIND_TEST_IMAGE";

/// Pre-validated invariant: `worker_id` exists in `cfg.workers[]` AND is
/// enabled. The CLI wrappers (`run_submit_test_job`, `verify_phase_1`)
/// MUST check this before calling — see D14. Violations cause a panic
/// in debug builds (`debug_assert!`) and produce a generic submit_error
/// in release.
pub async fn submit_with_assertions(
    cfg: &MasterConfig,
    worker_id: &str,
    opts: AssertionOpts,
) -> AssertionReport {
    debug_assert!(
        cfg.find_worker(worker_id).map(|w| w.enabled).unwrap_or(false),
        "submit_with_assertions called with unvalidated worker_id '{worker_id}' — \
         CLI wrappers must call cfg.find_worker first (D14)"
    );

    let threshold_secs = cfg.master.heartbeat.as_ref()
        .map(|h| h.stale_threshold_seconds).unwrap_or(30);

    // 1. Pre-dispatch marker read (if --assert-nfs is enabled).
    //    Failure to read the local marker is a master-side NFS export
    //    problem, not a runtime AMQP problem. We still want the
    //    heartbeat assertion to fire (broker and DB are unrelated to
    //    the NFS path) — so collect it first, then short-circuit with a
    //    populated report.
    let marker_pre = if opts.nfs {
        match crate::nfs::read_local_marker(cfg) {
            Ok(s) => Some(s),
            Err(e) => {
                let heartbeat = if opts.heartbeat {
                    Some(check_heartbeat(cfg, worker_id, threshold_secs).await)
                } else { None };
                return AssertionReport {
                    worker_id: worker_id.to_string(),
                    round_trip_ms: 0,
                    heartbeat,
                    nfs: Some(Err(format!("pre-dispatch marker read failed: {e}"))),
                    registry: Some(Err("submit not attempted (NFS pre-dispatch failed)".into())),
                    submit_error: Some(format!("aborted before submit: {e}")),
                };
            }
        }
    } else { None };

    // 2. Image resolution: env override (D46) or the cfg-derived default.
    let image = std::env::var(TEST_IMAGE_ENV)
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| crate::submit::default_image(cfg));

    // 3. Dispatch the AMQP round trip via the lifted inner.
    //    `submit_test_job_inner_raw` is the existing `submit_test_job_inner`
    //    refactored to return `Result<JobResult>` instead of `Result<ExitCode>`.
    //    The original ExitCode-returning `submit_test_job` is preserved as
    //    a thin wrapper for legacy callers.
    let start = std::time::Instant::now();
    let raw = crate::submit::submit_test_job_inner_raw(
        worker_id,
        &cfg.master.rabbitmq_url,
        &image,
        opts.job_assert_nfs(),
    ).await;
    let round_trip_ms = start.elapsed().as_millis();

    // 4. Heartbeat assertion — runs UNCONDITIONALLY when opts.heartbeat
    //    is on, regardless of submit outcome (D47). Pure DB read; cheap.
    let heartbeat = if opts.heartbeat {
        Some(check_heartbeat(cfg, worker_id, threshold_secs).await)
    } else { None };

    // 5. Branch on submit result. NFS and registry need a JobResult.
    let (result, submit_error) = match raw {
        Ok(r) => (Some(r), None),
        Err(e) => (None, Some(format!("{e:#}"))),
    };

    // 6. NFS assertion (compare pre, post, worker_stdout). Surfaces a
    //    "cannot evaluate" Err when submit failed — never a silent None.
    let nfs = match (opts.nfs, &result) {
        (true, Some(r)) => Some(check_nfs(cfg, marker_pre.expect("opts.nfs ⇒ marker_pre is Some"), r)),
        (true, None) => Some(Err("submit failed; cannot evaluate".into())),
        (false, _) => None,
    };

    // 7. Registry assertion (prefix match). Same shape.
    let registry = match (opts.registry, &result) {
        (true, Some(r)) => Some(check_registry(&cfg.master.docker_registry, r)),
        (true, None) => Some(Err("submit failed; cannot evaluate".into())),
        (false, _) => None,
    };

    AssertionReport {
        worker_id: worker_id.to_string(),
        round_trip_ms,
        heartbeat,
        nfs,
        registry,
        submit_error,
    }
}
```

### 5.5 Assertion helpers

```rust
async fn check_heartbeat(
    cfg: &MasterConfig,
    worker_id: &str,
    threshold_secs: u64,
) -> Result<HeartbeatEvidence, String> {
    let store = match crate::state::StateStore::open_read_only(&cfg.master.database_url).await {
        Ok(s) => s,
        Err(crate::state::StoreError::Missing { path }) =>
            return Err(format!("state DB {} does not exist — has 'overmind master' run yet?", path.display())),
        Err(crate::state::StoreError::Other(e)) =>
            return Err(format!("opening state DB: {e:#}")),
    };
    let row = match store.find_worker(worker_id).await {
        Ok(Some(r)) => r,
        Ok(None) => return Err(format!("no row for worker '{worker_id}' in state.db")),
        Err(e) => return Err(format!("reading state DB: {e:#}")),
    };
    let parsed = chrono::DateTime::parse_from_rfc3339(&row.last_seen_at)
        .map_err(|e| format!("parsing last_seen_at: {e}"))?
        .with_timezone(&chrono::Utc);
    let age = chrono::Utc::now().signed_duration_since(parsed).num_seconds();
    let age = age.max(0); // clamp negative skew per D16
    if row.stale {
        return Err(format!("last_seen_at = {age}s ago, stale flag set"));
    }
    if age > threshold_secs as i64 {
        return Err(format!("last_seen_at = {age}s ago, > {threshold_secs}s threshold"));
    }
    Ok(HeartbeatEvidence { age_secs: age, stale: false })
}

fn check_nfs(
    cfg: &MasterConfig,
    marker_pre: String,
    result: &JobResult,
) -> Result<NfsEvidence, String> {
    let marker_post = crate::nfs::read_local_marker(cfg)
        .map_err(|e| format!("reading post-completion marker: {e}"))?;
    let worker_stdout = result.tracer_stdout.clone()
        .ok_or_else(|| "worker did not return tracer_stdout".to_string())?;

    let pre = marker_pre.trim();
    let post = marker_post.trim();
    let got = worker_stdout.trim();

    if pre != got {
        return Err(format!("worker stdout mismatch (pre={} worker={})", short(pre), short(got)));
    }
    if pre != post {
        return Err(format!("marker changed mid-flight (pre={} post={})", short(pre), short(post)));
    }
    Ok(NfsEvidence {
        marker_pre: pre.to_string(),
        marker_post: post.to_string(),
        worker_stdout: got.to_string(),
    })
}

fn check_registry(
    docker_registry: &str,
    result: &JobResult,
) -> Result<RegistryEvidence, String> {
    let image_pulled = result.image_pulled.clone()
        .ok_or_else(|| "worker did not return image_pulled (worker binary predates slice 8)".to_string())?;
    let expected_prefix = format!("{docker_registry}/");
    if !image_pulled.starts_with(&expected_prefix) {
        return Err(format!("image_pulled = {image_pulled}, expected prefix {expected_prefix}"));
    }
    Ok(RegistryEvidence { image_pulled, expected_prefix })
}
```

`StateStore::find_worker(id) -> Result<Option<WorkerRow>>` is a new ~5-line method on the existing slice-7 `StateStore`, parallel to `list_workers`. No schema change.

### 5.6 `verify_phase_1` aggregator

`verify_phase_1` is the exit-2 gate (D14): every worker_id that reaches `submit_with_assertions` has already been confirmed present + enabled. Unknown / disabled IDs short-circuit the whole call to exit 2.

```rust
pub async fn verify_phase_1(
    cfg: &MasterConfig,
    requested: &[String],
    config_path: &std::path::Path,
) -> std::process::ExitCode {
    // CLI-layer validation per D14 — exit 2 for any usage/config error.
    let ids: Vec<String> = if requested.is_empty() {
        let xs: Vec<String> = cfg.workers.iter().filter(|w| w.enabled).map(|w| w.id.clone()).collect();
        if xs.is_empty() {
            eprintln!("error: no enabled workers in {}", config_path.display());
            return std::process::ExitCode::from(2);
        }
        xs
    } else {
        for r in requested {
            match cfg.find_worker(r) {
                None => { eprintln!("error: unknown worker-id '{r}' in {}", config_path.display()); return std::process::ExitCode::from(2); }
                Some(w) if !w.enabled => { eprintln!("error: worker '{r}' is disabled in {}", config_path.display()); return std::process::ExitCode::from(2); }
                Some(_) => {}
            }
        }
        requested.to_vec()
    };

    let mut reports = Vec::with_capacity(ids.len());
    for id in &ids {
        let r = submit_with_assertions(cfg, id, AssertionOpts::default()).await;
        render_one(&r);
        reports.push(r);
    }
    render_aggregate(&reports);

    if reports.iter().all(|r| r.passed()) {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::from(1)
    }
}
```

`render_one` and `render_aggregate` are plain stdout-prints — formats are documented in D12 / D13 / D33.

### 5.7 `slice5_e2e.sh` migration

Slice 5's e2e currently invokes:
```bash
overmind submit-test-job worker-01 --assert-nfs
```
After Slice 8, `--assert-nfs` is gone (default-on). The slice-5-only semantics (just NFS, no heartbeat/registry) become:
```bash
overmind submit-test-job worker-01 --no-assert-heartbeat --no-assert-registry
```
This is the *only* mechanical change to slice5_e2e.sh. No semantic change; the script still verifies the marker round-trip.

### 5.8 CLI changes (`crates/master/src/main.rs`)

```rust
#[derive(Debug, Subcommand)]
enum Commands {
    // ... existing variants ...

    SubmitTestJob {
        #[arg(value_name = "worker-id")]
        worker_id: String,

        /// Skip the heartbeat freshness check against the state DB.
        #[arg(long = "no-assert-heartbeat", action = clap::ArgAction::SetFalse, default_value_t = true)]
        assert_heartbeat: bool,

        /// Skip the NFS marker round-trip check.
        #[arg(long = "no-assert-nfs", action = clap::ArgAction::SetFalse, default_value_t = true)]
        assert_nfs: bool,

        /// Skip the docker-registry prefix check on the pulled image.
        #[arg(long = "no-assert-registry", action = clap::ArgAction::SetFalse, default_value_t = true)]
        assert_registry: bool,
    },

    /// Run submit-test-job with all assertions against each enabled
    /// worker; exit 0 iff every worker passes. Phase 1 exit criterion.
    VerifyPhase1 {
        /// Workers to verify. Default: all enabled workers in --config.
        #[arg(value_name = "worker-id")]
        worker_ids: Vec<String>,
    },
}
```

`run_submit_test_job` (a) loads + validates config (exit 2 on parse error — existing behaviour), (b) **calls `cfg.find_worker(worker_id)` and exits 2 with `"unknown worker-id ..."` / `"worker '<id>' is disabled ..."` stderr if the lookup fails or the worker is disabled (D14)**, (c) builds an `AssertionOpts` from the three CLI bools, (d) calls `verify::submit_with_assertions`, (e) renders via `verify::render_one`, (f) returns `ExitCode::SUCCESS` iff `report.passed()`, else `ExitCode::from(1)`. The pre-validation in step (b) is what guarantees the exit-2 contract — without it, the `AssertionReport.submit_error` channel would collapse operator typos into exit 1.

```rust
fn run_submit_test_job(
    config_path: &std::path::Path,
    worker_id: &str,
    opts: verify::AssertionOpts,
) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => { let _ = writeln!(io::stderr(), "{e}"); return ExitCode::from(2); }
    };
    // D14: CLI-layer exit-2 gate. Must run BEFORE submit_with_assertions.
    match cfg.find_worker(worker_id) {
        None => {
            let _ = writeln!(io::stderr(), "error: unknown worker-id '{worker_id}' in {}", config_path.display());
            return ExitCode::from(2);
        }
        Some(w) if !w.enabled => {
            let _ = writeln!(io::stderr(), "error: worker '{worker_id}' is disabled in {}", config_path.display());
            return ExitCode::from(2);
        }
        Some(_) => {}
    }
    init_tracing();
    let rt = /* tokio current-thread runtime, as today */;
    rt.block_on(async move {
        let report = overmind::verify::submit_with_assertions(&cfg, worker_id, opts).await;
        overmind::verify::render_one(&report);
        if report.passed() { ExitCode::SUCCESS } else { ExitCode::from(1) }
    })
}
```

`run_verify_phase_1` is a thin wrapper that loads config (exit 2 on parse error), initialises tracing + tokio, and calls `verify::verify_phase_1` (which internally enforces the same exit-2 gate per §5.6).

### 5.9 `Brainstorming.md` PRD §16 edit (D23)

Single-line addition to the Phase 1 §검증 bullet list (Korean text — matches existing PRD voice):

```diff
   **검증**:
+  - **Phase 1 종료 기준**: `overmind verify-phase-1` 가 모든 워커에 대해 exit 0 ⇔ Phase 1 done.
   - `overmind submit-test-job --worker local` → 로컬 워커가 hello-world 컨테이너 실행 → exit/status/heartbeat 흐름 확인
   - `overmind submit-test-job --worker ssh://worker-01` → SSH 워커에 동일 작업 실행
   - CI/로컬 smoke 에서는 docker compose 로 disposable SSH worker 2대를 띄워 실제 SSH transport 를 검증
```

The existing bullets stay — they document the primitives the new exit criterion composes.

## 6. Acceptance test plan

Mapped to the issue's acceptance criteria:

| AC | How verified |
|----|--------------|
| Healthy cluster → `overmind verify-phase-1` exits 0; per-worker `OK` lines | `slice8_e2e.sh` Case 1 — boot master + 1 worker, wait for first heartbeat (≤ 12 s), run `verify-phase-1`, assert exit 0, stdout contains `OK worker=` and `Phase 1 readiness: 1/1 workers OK`. |
| Stop worker → `FAIL --assert-heartbeat`, exit 1 | `slice8_e2e.sh` Case 2 — `sudo systemctl stop overmind-worker`, wait `stale_threshold_seconds + reaper_interval_seconds + 2s` (defaults: 37 s; CI-compressed cfg makes it ~5 s), run `verify-phase-1`. Assert exit 1 AND stdout MUST contain ALL of: (a) `FAIL worker=`, (b) `--assert-heartbeat: last_seen_at = ` and `> 30s threshold` (or whatever the configured threshold is), AND (c) a `submit:` line reflecting the AMQP timeout (worker queue exists but has no consumer; messages sit until the 30 s per-message TTL expires). The combined assertion is what makes the AC deterministic: per D47 the heartbeat assertion runs independently of submit outcome, so both failure channels surface in one verify run. Without D47, the submit failure would mask the heartbeat failure and this AC would be unverifiable from `verify-phase-1` output. |
| Edit `/srv/overmind/test-marker.txt` mid-flight → `FAIL --assert-nfs`, exit 1 | `slice8_e2e.sh` Case 3 — set `OVERMIND_ASSERT_NFS_TEST_CMD=["sh","-c","sleep 5; cat /mnt/overmind/test-marker.txt"]` (slice-5 escape hatch — D38), launch `verify-phase-1 worker-01 &`, sleep 1, root-`echo "tampered" > /srv/overmind/test-marker.txt`, wait. Assert exit 1 and stdout `--assert-nfs: marker changed mid-flight`. After the test, `overmind reset-nfs-marker` restores the file. |
| Worker pulls `docker.io/library/busybox:latest` → `FAIL --assert-registry`, exit 1 | `slice8_e2e.sh` Case 4 — leave `cfg.master.docker_registry` untouched (so the master's expected prefix stays at the configured private-registry host, e.g. `master.tailnet:5000`). Drive a real mismatch via the D46 escape hatch: `sudo -u overmind OVERMIND_TEST_IMAGE=docker.io/library/busybox:latest overmind verify-phase-1 worker-01`. The master publishes `Job.image = docker.io/library/busybox:latest`; the worker pulls it from Docker Hub (workers can reach the public internet in the test environment — this is the regression case the AC exists to catch), runs the slice-5 `cat /mnt/overmind/test-marker.txt` cmd (busybox has `cat`), and echoes `image_pulled = docker.io/library/busybox:latest` back. Master's `check_registry` compares against the unchanged `cfg.master.docker_registry`, producing FAIL with `--assert-registry: image_pulled = docker.io/library/busybox:latest, expected prefix <configured-host>/`. Assert exit 1 and stdout substring `--assert-registry: image_pulled = docker.io/library/busybox:latest, expected prefix ` (asserting on the *prefix* of the expected-prefix message avoids coupling the test to the operator's actual registry host). The two other assertions (`--assert-heartbeat`, `--assert-nfs`) pass in this case — the worker is healthy and busybox can read the marker file. The `nfs_marker=match` substring in the OK section of the per-worker line confirms the registry-only nature of the failure. **Pre-condition for the test environment**: the worker's `daemon.json` must allow pulls from Docker Hub (default behaviour; not modified by slice-6 installer). |
| `--no-assert-*` reproduces slice-2 tracer behavior exactly | `slice8_e2e.sh` Case 5 — capture the broker-side `worker.<id>` queue body via a transient eavesdropper consumer; run `overmind submit-test-job worker-01 --no-assert-heartbeat --no-assert-nfs --no-assert-registry` and a control `overmind submit-test-job worker-01` against a slice-2-pinned binary (or against the same binary with an env that disables slice-8 paths); assert byte-equal payloads. |
| `Brainstorming.md` PRD §16 mentions `overmind verify-phase-1` | `tests/docs.rs::brainstorming_phase_1_references_verify` — opens `Brainstorming.md`, finds the "Phase 1 — Cluster Foundation" section, asserts the regex `overmind\s+verify-phase-1` appears between that heading and the next `### ` heading. Catches accidental regressions if a future slice rewrites that section. |

Unit tests in `crates/master/tests/verify.rs`:

- `submit_error_short_circuits_assertions` — given a synthetic `AssertionReport { submit_error: Some(...), ... }`, `passed()` returns false even if all assertion Options are None.
- `passed_when_all_skipped` — `AssertionReport { heartbeat: None, nfs: None, registry: None, submit_error: None, ... }` returns `passed() == true`. Used by Slice-2 wire-parity Case 5.
- `passed_when_all_pass` — three `Some(Ok(_))` evidences → `passed() == true`.
- `passed_false_on_single_fail` — one `Some(Err(_))` → `passed() == false`.
- `passed_false_when_submit_error_and_heartbeat_ok` — D47 invariant: `submit_error: Some(...)` + `heartbeat: Some(Ok(_))` + `nfs: Some(Err("cannot evaluate"))` + `registry: Some(Err("cannot evaluate"))` → `passed() == false`, but the report carries fresh-heartbeat evidence. The renderer test below asserts both channels appear in stdout.
- `submit_error_does_not_suppress_heartbeat_field` — call `submit_with_assertions` against a worker_id whose AMQP submit will fail (mock the inner to return `Err`), with `opts.heartbeat = true` and a fixture DB row that is fresh. Assert `report.submit_error.is_some()` AND `report.heartbeat == Some(Ok(_))`. This is the D47 + Codex-finding regression guard at the integration level (still no real broker — the test mocks `submit_test_job_inner_raw`).
- `submit_error_and_stale_heartbeat_both_surface` — same as above but DB row is older than threshold. Assert `report.submit_error.is_some()` AND `report.heartbeat == Some(Err(_))` matching `> Ns threshold`. This is the exact slice8_e2e Case 2 invariant at the unit-test layer.
- `render_one_prints_submit_then_heartbeat` — feed `render_one` an `AssertionReport` with both submit_error and a heartbeat Err; capture stdout; assert both `submit:` and `--assert-heartbeat:` lines appear, in that order (D13).
- `render_one_prints_cannot_evaluate_for_nfs_and_registry_when_submit_failed` — feed a report with `submit_error: Some(...)` + `nfs: Some(Err("submit failed; cannot evaluate"))` + `registry: Some(Err("submit failed; cannot evaluate"))`. Assert both lines render with the `cannot evaluate` literal (D13 wording is operator-facing and tested).
- `test_image_env_overrides_default_image` — set `OVERMIND_TEST_IMAGE=foo/bar:latest` in the test's env, mock `submit_test_job_inner_raw` to capture its `image` arg, call `submit_with_assertions`. Assert the captured image is `foo/bar:latest`, not `<registry>/overmind/tracer:latest`. D46.
- `test_image_env_empty_falls_through` — set `OVERMIND_TEST_IMAGE=` (empty) and `OVERMIND_TEST_IMAGE="   "` (whitespace); assert the captured image is the cfg-derived default in both cases.
- `nfs_pre_dispatch_failure_short_circuits_submit_but_runs_heartbeat` — point cfg.master.nfs_export at a tempdir that does NOT contain the marker file; opts.nfs = true, opts.heartbeat = true with a fresh DB row. Assert `report.submit_error.is_some()`, `report.nfs == Some(Err(...))` with `pre-dispatch marker read failed` substring, `report.heartbeat == Some(Ok(_))`, AND the mock for `submit_test_job_inner_raw` was NOT called (no AMQP attempt when the master can't even read its own marker).
- `check_heartbeat_fresh_passes` — write a fixture row with `last_seen_at = now`, `stale = 0`; assert PASS.
- `check_heartbeat_stale_flag_fails` — fixture with `stale = 1`; assert FAIL with `stale flag set` substring.
- `check_heartbeat_age_threshold_fails` — fixture with `last_seen_at = now - 60s`, `stale = 0`; assert FAIL with `> 30s threshold` substring.
- `check_heartbeat_clamps_negative_skew` — fixture with `last_seen_at = now + 5s` (worker clock ahead); assert PASS with `age_secs = 0`.
- `check_nfs_match_passes` — pre=post=worker; assert PASS.
- `check_nfs_worker_mismatch_fails` — pre=post, worker different; assert FAIL with `worker stdout mismatch`.
- `check_nfs_mid_flight_edit_fails` — pre != post, worker = pre OR worker = post; assert FAIL with `marker changed mid-flight` in both directions.
- `check_nfs_missing_tracer_stdout_fails` — `JobResult.tracer_stdout = None`; assert FAIL with `worker did not return tracer_stdout`.
- `check_registry_match_passes` — registry `r.io:5000`, image `r.io:5000/foo/bar:latest`; assert PASS.
- `check_registry_prefix_match_only` — registry `r.io:5000`, image `r.io:5000abc/foo/bar`; assert FAIL (trailing-slash rule, D3).
- `check_registry_missing_field_fails` — `image_pulled = None`; assert FAIL with `worker binary predates slice 8` substring.

`crates/master/tests/protocol.rs`:

- `job_result_image_pulled_round_trip` — encode then decode a `JobResult { image_pulled: Some("r/i:t".into()), ... }`; assert equality.
- `job_result_legacy_payload_parses` — decode a JSON blob without `image_pulled`; assert `image_pulled == None`.

`crates/master/tests/cli.rs`:

- `verify_phase_1_help_text` — `cargo run -- verify-phase-1 --help` exits 0, stdout contains "Phase 1 exit criterion".
- `verify_phase_1_unknown_worker_exits_2` — `verify-phase-1 nonexistent-worker` with a known-good config exits 2 and stderr contains `unknown worker-id`.
- `verify_phase_1_disabled_worker_exits_2` — `verify-phase-1 worker-01` against a config where `worker-01.enabled = false` exits 2 and stderr contains `is disabled`. D14 regression guard: confirms the gate runs at the CLI wrapper, not inside `submit_with_assertions`.
- `verify_phase_1_empty_cluster_exits_2` — config with `workers: []`, `verify-phase-1` exits 2 with `no enabled workers` stderr.
- `submit_test_job_unknown_worker_exits_2` — `submit-test-job nonexistent-worker` exits 2 (NOT 1). Confirms the wrapper's pre-validation per D14; without it, the call would reach `submit_with_assertions`, fail in submit, and exit 1.
- `submit_test_job_disabled_worker_exits_2` — same shape against a disabled worker. Same D14 regression guard.
- `submit_test_job_no_assertions_matches_slice2` — invoking with all three `--no-assert-*` performs no DB lookup and no post-completion marker re-read (asserted by the absence of those traces in stderr; tracing target probes are stable across slices).

## 7. Risks / open questions

- **R1 — `--assert-nfs` is not safe to run concurrently against the same master.** Two `submit-test-job --assert-nfs` calls in flight at the same wall-clock time will each read marker_pre, race against each other's marker_post re-read, and may FAIL each other deterministically. This is acceptable in Phase 1 (no operator runs verify concurrently) and matches Slice 5's existing implicit assumption. A future "lockfile around marker read/write" can fix it if it ever becomes a problem; out of scope here.
- **R2 — Master daemon down during verify.** The AMQP submit step times out at 30 s per worker; `verify-phase-1` against N workers with the daemon down takes ~30N seconds before exiting 1. Operator-friendly behaviour would be a fast-fail on the first connection error (subsequent workers can't possibly succeed if the broker is unreachable). Deliberately deferred to keep Slice 8's logic simple — every worker round-trip is independent. **Note**: the slice-8 D47 invariant (heartbeat assertion runs independently of submit outcome) means that even with the daemon down, every worker gets a heartbeat verdict — the worst-case 30 s/worker wait IS work, not just dead time, because the operator gets `--assert-heartbeat` evidence for free at the end of each timeout.
- **R3 — Marker mid-flight detection requires the test to keep the container running long enough for the operator-edit race.** Slice 5 already shipped `OVERMIND_ASSERT_NFS_TEST_CMD` for this exact purpose (long-running `cat` with sleep). The Case 3 e2e reuses that escape hatch.
- **R4 — `image_pulled` is whatever the worker passed to `docker create`, not what registry actually served.** A misconfigured worker running a local mirror could lie about the image source. Phase 1 trusts the worker; Phase 2 may add image-digest verification against the registry's HTTP API, out of scope.
- **R5 — clap's `ArgAction::SetFalse` interaction with `default_value_t = true`.** Verified locally that clap 4 accepts this pattern (flag appearance flips to false; absence keeps default true). The tests/cli.rs `verify_phase_1_help_text` plus a presence/absence test in tests/cli.rs codifies the behaviour.
- **R6 — Existing slice-5 e2e callers passing `--assert-nfs`.** §5.7 lists the single edit to `slice5_e2e.sh`. A grep across the repo found no other callers; if any external operator runbook references `--assert-nfs`, they'll see a clap "unrecognised argument" error on next upgrade. Acceptable: the slice-5 spec lives in `docs/superpowers/specs/` and is the only documented surface.

## 8. Migration / rollout

- **Slice 8 binary install on a Phase 1 cluster:** binary swap + `systemctl restart overmind` + `overmind bootstrap-worker <id>` for each worker (to push the new worker binary). State DB unchanged; existing rows continue to flow.
- **One-line CLI surface change for operators:** `submit-test-job --assert-nfs` is gone; the assertion is default-on, opt out with `--no-assert-nfs`. Phase 1 acceptance test goes from "run 3 slices' e2e scripts" to "run one command".
- **`verify-phase-1` on a brand-new install:** Fresh `install.sh` + `overmind master &` + `overmind bootstrap-worker worker-01` + `overmind build-tracer` + `overmind verify-phase-1` should exit 0. Documented in slice-1 / slice-7 install docs (no doc rewrites required in Slice 8 — the new command is self-discoverable via `overmind --help`).
- **Test compression:** `slice8_e2e.sh` Case 2 uses `OVERMIND_HEARTBEAT_INTERVAL_SECS=1` + an env-tuned `stale_threshold_seconds=3` (passed via test-only `/etc/overmind/config.yaml.test`) to compress the stale-flip wait to ~5 s wall-clock, matching `slice7_e2e.sh`'s pattern.
- **Backout:** binary rollback to slice 7 works; the new `image_pulled` field is `#[serde(default)]`, so a slice-7 master parses slice-8 worker replies cleanly and ignores the field. A slice-7 master loses access to `--no-assert-*` and `verify-phase-1`, but `overmind submit-test-job --assert-nfs` (slice-5 syntax) still works. No DB rollback needed.

## 9. Out-of-scope flag for Phase 2

- **JSON output for verify-phase-1.** When automation consumes verify-phase-1 (likely in Phase 2 CI gating), add `--json` rendering on top of the already-`Serialize` `AssertionReport`. No schema change required.
- **Per-assertion threshold tuning.** Phase 2 may want `--assert-heartbeat-threshold=10s` to tighten the freshness check below the daemon's reaper threshold. The slice-8 implementation always reads `cfg.master.heartbeat.stale_threshold_seconds`; a future override is a flag-plumbing change.
- **Parallel worker verification.** Slice 8 ships sequential; when Phase 2 grows clusters past ~5 workers, swap the `for id in &ids { ... }` loop for `futures::stream::iter(ids).map(|id| ...).buffer_unordered(N)` and add a flag for `N`.
- **Image-digest verification.** Phase 2 can hash the manifest the registry served and compare against the worker's `image_pulled` SHA-pinned reference. Requires a registry HTTP client; out of scope for Slice 8.
- **Cluster-level assertions.** `--assert-broker` (queue depth healthy), `--assert-disk` (NFS export not 95% full), `--assert-stale-workers` (no row is stale across the entire DB) — Phase 2 candidates. Slice 8 sticks to the three the issue names.

Slice 8 ends Phase 1. The next merged PR after this one is the Phase 2a PRD or the first Phase 2a slice — not another Phase 1 enhancement.
