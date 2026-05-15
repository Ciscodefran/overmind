# Phase 1 / Slice 7 — Structured worker heartbeat + master state DB (SQLite), 30 s stale threshold

**Status:** Brainstorming (awaiting user approval)
**Issue:** [#7 — Phase 1 / Slice 7: Structured worker heartbeat + master state DB (SQLite), 30s stale threshold](https://github.com/Ciscodefran/overmind/issues/7)
**Parent:** PRD §16 Phase 1 (Cluster Foundation); 2-tier heartbeat `Brainstorming.md` §12.3; worker state machine §12.2; config schema §15.1
**Blocked by:** [#2](https://github.com/Ciscodefran/overmind/issues/2) (closed — Slice 2 tracer bullet AMQP path)
**Authors:** Cisco (jsktec@gmail.com), Claude (Opus 4.7)
**Date:** 2026-05-15

---

## 1. Goal

Turn the worker→master signal from "I just finished a job" into a continuous health channel. After this slice ships:

- Every running worker publishes a structured JSON heartbeat to AMQP topic `worker.{id}.state` every `heartbeat.interval_seconds` (default 10 s), regardless of job activity.
- The master daemon — until now a registry-sidecar idler — consumes the heartbeat stream into a SQLite database at `/var/lib/overmind/state.db`, marking rows `stale=true` when no payload has arrived in 30 s.
- A new `overmind status` command queries that database and prints the workers table (id, last_seen, stale, lanes summary, host metrics).
- The database survives `systemctl restart overmind`; the workers table is the master's first piece of persistent state.

This is the foundation for the Phase 2c lane state machine and recovery: once health is observable independent of job dispatch, the master can be given dispatch decisions in later slices without coupling them to job replies.

The Slice 1 install path, Slice 4 worker bootstrap, Slice 5 NFS path, and Slice 6 registry sidecar stay byte-identical at their seams. Slice 7 adds **one** new AMQP exchange + queue, **one** new worker background task, **two** new master background tasks (ingestor + reaper), **one** new module file per crate, and one new config sub-section. It does not rewrite any of those slices.

## 2. Non-goals (scope discipline)

- **No lane state machine.** Phase 1 lane state set is the minimal `{idle, setup, working}` from the issue text. Phase 2c ships the full set (`pending_user`, `crashed_silent`, `crashed_hard`, `stuck`, `done`, `failed`).
- **No recovery / failover.** Stale workers are *flagged*, not removed; no jobs are re-routed, no Telegram fires, no grace window starts. Brainstorming.md §12.5's "1차 Grace / 2차 Hard failover" matrix is deferred to Phase 2c.
- **No web UI or API.** `overmind status` is a CLI verb against the local SQLite file. The `master.bind_addr` HTTP server is still a stub.
- **No worker-side persistence.** Workers stay stateless: a daemon restart wipes any in-flight lane state and the next heartbeat re-establishes it. The DB is master-only.
- **No subscription to job-result events.** Slice 2's submit/reply path is unchanged. The DB only persists heartbeat-derived state in Phase 1; the workers table does not record jobs.
- **No multi-master / HA.** Single master writes the DB. Concurrent writers are out of scope; we still enable WAL because it's the right SQLite default and it makes future read-only consumers (e.g. a planned `overmind status --watch` from another shell) cheap.
- **No metrics push to external systems.** No Prometheus, no Grafana, no OpenTelemetry. CPU/mem/disk numbers live in the heartbeat payload and the SQLite row, nothing more.
- **No protocol changes for `Job` / `JobResult`.** Slice 2's wire schema is unchanged.
- **No worker config file.** Worker keeps its current `--id` + `--master-amqp` + env CLI surface. The heartbeat interval is configurable via env (`OVERMIND_HEARTBEAT_INTERVAL_SECS`) for tests; production uses the 10 s default.
- **No alerting on stale state.** A `stale=true` row is data, not an event. No notification fires; tests/operators must read `overmind status` to see it.
- **No removal of stale rows.** The workers table is append-only by `id` (INSERT OR REPLACE); once a worker has ever published, its row stays forever until manual DBA action. This matches Brainstorming.md §12.2 (`online` / `daemon_dead` / `host_unreachable` distinguish based on liveness signals other than table membership).
- **No reaper-driven webhook / RPC.** The reaper is a pure DB UPDATE.
- **No real-time push of state changes to a CLI client.** `overmind status` is one-shot; a `--watch` mode is explicitly deferred to a future slice.
- **No macOS worker support.** Phase 1 stays Linux-only (matches Brainstorming.md §5.2). `sysinfo` is cross-platform so future macOS work is unblocked at the data layer.
- **No tracing-subscriber refactor.** Existing tracing setup is preserved; new modules log via the global subscriber installed by `init_tracing`.

## 3. Architectural decisions

| #   | Question                                                | Decision                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
|-----|---------------------------------------------------------|------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| D1  | AMQP topology for `worker.*.state`?                     | Topic exchange `overmind.state` (type=topic, durable=true). Workers publish with routing key `worker.{id}.state` and `delivery_mode=1` (transient). Master declares a durable queue `master.heartbeats` bound to `worker.*.state`, with `x-message-ttl=30000` and `x-max-length=1000`. Both sides declare exchange + queue + binding idempotently on startup; whichever boots first wins. Direct exchange + wildcard routing keys are NOT supported in RabbitMQ — the topic exchange is the only fit for `worker.*.state` as written in the issue. |
| D2  | Heartbeat queue durability?                             | **Queue durable, messages transient.** Durable queue survives broker restart so the master never sees `NOT_FOUND` on its second boot; transient messages mean dropped heartbeats during master downtime simply expire instead of pinning broker disk. Combined with `x-message-ttl=30000` and `x-max-length=1000`, the worst-case storage when master is offline is 30 s × N_workers heartbeats (per worker, only ~3 of which survive at any moment). |
| D3  | SQLite driver?                                          | **`rusqlite` 0.31 (sync, bundled).** Sync API with `tokio::task::spawn_blocking` for every DB call. Heartbeat write rate (one per worker per 10 s) and reaper rate (one UPDATE per 5 s) are both well under the threshold where async DB libraries pay back their complexity. We bundle `rusqlite/bundled` so the install does not require `libsqlite3-dev`. `sqlx` was considered (matches the `sqlite://` URL natively, async-native) but its compile-time query macros add minutes to build times and we don't gain from them on a 1-table schema. |
| D4  | DB connection management?                               | **One process-wide `Arc<Mutex<rusqlite::Connection>>`.** Every read/write is wrapped in `spawn_blocking(move \|\| { let conn = pool.lock(); ... })`. WAL mode + `synchronous=NORMAL` + `busy_timeout=5000` are set at open. Single mutex is fine because SQLite serialises writes anyway; the reaper and ingestor never overlap meaningfully (5 s vs ~per-worker burst). Alternative (`r2d2` pool or `deadpool-sqlite`) was rejected: with one writer there's nothing to pool. |
| D5  | DB path?                                                | **`/var/lib/overmind/state.db`** — the path the Slice 6 `install.sh` default-config step renders into `database_url`. The issue text says `/var/overmind/state.db` but that directory is NOT created by the installer (the installer creates `/var/lib/overmind`), so it would fail at first write. This spec uses `/var/lib/overmind/state.db` throughout. The master parses `database_url` of the form `sqlite:///abs/path` (or `sqlite:relative/path`) — see D9. |
| D6  | Schema migrations?                                      | Tiny linear runner. A `schema_version (version INTEGER NOT NULL PRIMARY KEY)` table holds the highest applied version (single-row). On startup the daemon reads the current version, then applies migrations `1..=N` in order inside one transaction each. v1 creates `workers`. New migrations append `fn migrate_vN(&Connection) -> Result<()>` to the linear array; the runner is closed over an index. No external migration tool (sea-orm, refinery) — this is 40 lines of code. |
| D7  | `workers` table schema (v1)?                            | `id TEXT NOT NULL PRIMARY KEY, last_seen_at TEXT NOT NULL, last_payload TEXT NOT NULL, stale INTEGER NOT NULL DEFAULT 0` — RFC3339-stringified timestamps and the raw JSON payload as TEXT. Booleans are stored as 0/1 to match SQLite's storage class. Index on `stale` is NOT added in v1 (Phase 1 cluster size is single-digit workers; full-table scan is fine). |
| D8  | Stale flag semantics?                                   | `stale = 1` iff `last_seen_at < now - 30 s`. Maintained by a 5 s reaper tick that issues a single `UPDATE workers SET stale = CASE WHEN strftime('%s', last_seen_at) < strftime('%s', 'now', '-30 seconds') THEN 1 ELSE 0 END`. The ingestor writes `stale = 0` on every INSERT OR REPLACE — so the round-trip on a worker re-appearing is bounded by *one* heartbeat interval, not the reaper interval. |
| D9  | `database_url` parsing?                                 | Master accepts `sqlite://<absolute-path>` (e.g. `sqlite:///var/lib/overmind/state.db`) and `sqlite:<relative-or-absolute-path>` (anchor to CWD if relative). A new `master::state::resolve_sqlite_path(url: &str) -> Result<PathBuf>` does the parsing; rejects any scheme other than `sqlite`. Used by both the daemon and `overmind status`. |
| D10 | Heartbeat payload schema?                               | ```{ "lanes": [{ "id": u32, "state": "idle"|"setup"|"working", "job_id": Option<String> }], "host": { "cpu_pct": f64, "mem_used_gb": f64, "disk_free_gb": f64 }, "ts": "RFC3339" }``` — exactly as Issue #7 specifies. `cpu_pct` is 0.0–100.0 instantaneous (averaged across cores by `sysinfo`); `mem_used_gb` is RSS-equivalent (sysinfo's `used_memory()`); `disk_free_gb` is `sysinfo`'s `available_space` for the partition containing `/srv/overmind` (or `/` as fallback). |
| D11 | Worker host metrics source?                             | New workspace dep `sysinfo = "0.30"` (Linux + macOS first-class). At worker startup we construct a `System::new()` and refresh CPU/memory/disk inside the heartbeat tick (refresh is cheap; sysinfo caches process tables across refreshes). Why not parse `/proc/*` directly: sysinfo is small, cross-platform, and bypasses every "CPU on cgroup v2 vs v1" edge case we'd otherwise hand-write. |
| D12 | Disk metric — which mount?                              | The worker's NFS mount point `/mnt/overmind` (the path Slice 4/5 fstab-mount the master's `/srv/overmind` export to, and where `NFS_MARKER_HOST_PATH = "/mnt/overmind/test-marker.txt"` already lives in `worker/src/runtime.rs`). If the path is not a mountpoint or `sysinfo` cannot resolve it, fall back to `/`. The operator-meaningful number in Phase 1 is "do I have headroom on the worktree NFS mount", not the host root disk. The path is hard-coded in the worker — no new env var, no `worker.env` change (D27). |
| D13 | Worker lane model in Phase 1?                           | Per-worker `tokio::sync::watch<Vec<LaneState>>`, initialised to a single `LaneState { id: 0, state: Idle, job_id: None }` (matches `basic_qos=1`). Updated inside `handle_delivery` immediately before `run_with_assertions` (state→Working, job_id=Some) and immediately after, before publishing the reply (state→Idle, job_id=None). Phase 1 has at most one lane per worker; the `Vec` shape is forward-compatible with Phase 2c without re-wiring. |
| D14 | Setup state in Phase 1?                                 | Reserved in the enum but never emitted — Phase 1 has no separate container-setup phase visible to the heartbeat path. `serde` derives still serialize/deserialize all three variants so the wire format is stable across phases. Issue #7 explicitly mentions setup as part of the v1 set. |
| D15 | Worker heartbeat channel?                               | **Dedicated AMQP channel** (separate from the consumer channel) opened off the same `Connection`. Reasons: (a) lapin channels serialize publishes against in-flight basic_consume callbacks on the same channel; (b) publisher confirms on the consumer channel are wasteful; (c) closing the consumer channel on shutdown stops new deliveries cleanly while the heartbeat channel finishes its last publish. The heartbeat channel does NOT enable publisher confirms — heartbeats are best-effort transient. **Realized by a new `AmqpClient::open_channel_no_confirms()` method**, used by both the worker's `HeartbeatTask::new` and the master's `ingestor_channel`. `open_channel()` still defaults to confirms-on for the job-submit / reply paths that need them (spec §3 D3). The precedent for opting out is the existing `passive_consumer_count` helper in `amqp.rs` which already bypasses `open_channel()` for the same reason. |
| D16 | Worker heartbeat task lifecycle?                        | Spawned by `WorkerRuntime::run` *after* the consumer is set up and *before* entering the select loop. Receives the same `shutdown_rx` watch channel — on shutdown it publishes a final heartbeat with `lanes[0].state = Idle` and exits within 1 s. Failure to publish a heartbeat (broker disconnect, channel error) is logged at WARN and retried on the next tick — heartbeat misses are not fatal. After 6 consecutive failures (~1 min on default interval) the worker logs at ERROR but keeps running; reconnection is handled by lapin internally on the next publish attempt. |
| D17 | Heartbeat clock skew?                                   | `ts` is the worker's UTC `chrono::Utc::now()`. The master writes `last_seen_at = ts` (worker clock), NOT `now()` on the master. This matters because the reaper compares `last_seen_at` against `strftime('%s', 'now')` — so worker/master clock skew directly inflates or deflates apparent staleness. Acceptable risk in Phase 1: hosts are private network neighbours, both run NTP. The acceptance test for restart-after-stop tolerates ±5 s. A future slice may switch to "master clock at receipt time" — out of scope for Slice 7. |
| D18 | Master AMQP boot order?                                 | `run_master`: (a) Docker connect, (b) registry sidecar `ensure_running`, (c) open AMQP `Connection`, (d) declare exchange + queue + binding, (e) open SQLite + run migrations, (f) spawn ingestor task, (g) spawn reaper task, (h) idle on `STOP`. SIGTERM flips `STOP`; the idle loop drops; the master then awaits both tasks for up to 5 s, then closes AMQP, closes SQLite, and calls `registry::stop_and_remove`. The existing Slice 6 SIGTERM contract (clean stop within `TimeoutStopSec=30s`) holds: the new shutdown adds at most 5 s + Docker stop's 10 s = 15 s ≪ 30 s. |
| D19 | Reaper interval + threshold are config-tunable?         | Yes — `cfg.master.heartbeat.reaper_interval_seconds` (default 5) and `cfg.master.heartbeat.stale_threshold_seconds` (default 30). Both `serde(default)` so pre-Slice-7 configs continue to load unchanged. `cfg.master.heartbeat.interval_seconds` (default 10) is master-side metadata only — workers read their own interval from env/CLI (D26). |
| D20 | New `master.heartbeat` config subsection?               | Yes, optional. ```yaml\nmaster:\n  heartbeat:\n    interval_seconds: 10\n    stale_threshold_seconds: 30\n    reaper_interval_seconds: 5``` — entire subsection is `Option<HeartbeatConfig>` via `serde(default)`. Validation enforces `0 < interval ≤ stale_threshold` and `0 < reaper_interval ≤ stale_threshold`. The installer-rendered default `config.yaml` (Slice 6 step 10.5) does NOT include the subsection — it relies on defaults — keeping the on-disk diff zero for fresh installs. |
| D21 | `overmind status` conflict with existing command?       | The pre-Slice-7 `overmind status` prints the parsed config as YAML. This slice **rewrites** `status` to query the workers table and print the table. The pre-Slice-7 behaviour moves to a new `overmind config show` subcommand (identical YAML dump). All test fixtures using `status` for config-validation purposes update to `config show`. CLI surface: `overmind status [--json]`. |
| D22 | `overmind status` text format?                          | Fixed-width columns: `ID`, `LAST_SEEN`, `STALE`, `LANES`, `CPU%`, `MEM_GB`, `DISK_GB`. `LAST_SEEN` shows `Xs ago` for last <60 s, `Xm Ys ago` for under an hour, `RFC3339` otherwise. `LANES` is a compact summary like `0:working(job-abc)` or `0:idle`. Empty table emits a single line `(no workers have reported yet)`. `--json` emits `[{id, last_seen_at, stale, lanes, host}, ...]` matching the storage schema. |
| D23 | `overmind status` connection model?                     | Opens the SQLite file `?mode=ro` (read-only). Does NOT connect to the broker. Returns exit 0 if the DB exists and is queryable (regardless of whether the table is empty); exit 2 if the DB does not exist (config error class — daemon never ran); exit 1 on any other failure. |
| D24 | Worker daemon shutdown ordering?                        | `WorkerRuntime::run` already has `shutdown_rx`. We add heartbeat task between consumer setup and the select loop. On shutdown: (a) flip `shutdown_tx`, (b) consumer loop exits, (c) heartbeat task receives `changed()` and publishes a terminal heartbeat with `lanes[0].state = Idle`, (d) heartbeat task exits, (e) channels and connection drop. The worker is single-threaded in steady state; we award the heartbeat task at most 2 s after shutdown signal before forcing exit. |
| D25 | Heartbeat envelope traffic budget?                      | Empirical payload size: ~210 B serialized (1 lane + host metrics + ts). At 10 s interval that's ~21 B/sec/worker. AMQP framing (~80 B overhead per basic.publish + properties) brings the per-payload wire size to ~290 B → ~29 B/sec/worker. The 2 KB/sec issue AC has ~70× slack. Acceptance criterion remains an enforced sanity check (D34), not a hard SLA. |
| D26 | Worker heartbeat interval override?                     | `OVERMIND_HEARTBEAT_INTERVAL_SECS` env var, parsed by the worker on startup. CLI flag `--heartbeat-interval-secs` overrides the env. Default 10 s. Used in tests (`OVERMIND_HEARTBEAT_INTERVAL_SECS=1` to compress the e2e stale-flip into ~15 s instead of ~35 s). |
| D27 | Worker env file additions?                              | **None.** Slice 4's `render_env_file` writes a single line (`OVERMIND_MASTER_AMQP=...`); we do not extend it. The disk metric (D12) targets the hard-coded NFS mount `/mnt/overmind`, which Slice 4/5 already mount and which the worker runtime already references via `NFS_MARKER_HOST_PATH`. No new positional arg on `worker-bootstrap.sh`, no `worker.env` change. |
| D28 | Test gating for SQLite tests?                           | Pure SQLite unit tests run unconditionally (in-memory `:memory:` or tempdir-backed files). Integration tests that bring up a broker + master + worker triple stay gated on the existing `OVERMIND_DOCKER_TESTS=1` env (broker is in Docker on the test host). A new `tests/heartbeat_db.rs` covers the migration runner and reaper logic against a `tempfile::NamedTempFile`. |
| D29 | DB pragmas?                                             | At connection open: `PRAGMA journal_mode=WAL;`, `PRAGMA synchronous=NORMAL;`, `PRAGMA busy_timeout=5000;`, `PRAGMA foreign_keys=ON;` (the last is precautionary for future schema additions). WAL mode is required by the issue AC. `synchronous=NORMAL` is a deliberate Phase 1 trade: full `FULL` is overkill when the worst-case data loss on power cut is "last 5 s of heartbeats" and the workers will re-establish state within a heartbeat interval anyway. |
| D30 | Status CLI: where does it read the DB path from?        | `--config` flag (default `/etc/overmind/config.yaml` — same as every other master CLI verb). The CLI loads + validates the config, extracts `master.database_url`, resolves the path via `resolve_sqlite_path`, opens read-only. No `--db` override flag in Slice 7. |
| D31 | What does `master.state` module look like?              | `crates/master/src/state.rs` exposes: `pub struct StateStore { conn: Arc<Mutex<Connection>> }` with `open(url: &str) -> Result<Self>` (runs migrations), `upsert_worker(id: &str, payload: &Heartbeat) -> Result<()>`, `mark_stale(threshold_secs: u64) -> Result<()>`, `list_workers() -> Result<Vec<WorkerRow>>`. The struct is `Clone` (cheap — Arc clone) so the ingestor and reaper share one handle. |
| D32 | Heartbeat type lives in the `overmind` lib?             | Yes — `protocol.rs` already houses `Job` / `JobResult`. We add `Heartbeat`, `LaneState`, `LaneStatus` (enum), `HostMetrics` next to them. Worker depends on `overmind` via path already; this avoids a fourth crate. |
| D33 | Concurrent worker writes — corruption test?             | New test `tests/heartbeat_concurrent.rs` spawns 4 ingestor tasks against one StateStore writing 200 unique-id heartbeats each (no shared id). Asserts the table has exactly 800 rows, no errors, no `SQLITE_BUSY` propagated. This validates the WAL + busy_timeout combination. |
| D34 | 2 KB/sec sanity-check test?                             | A unit test in `protocol.rs` serializes 1000 sample heartbeats with varying lane states and asserts `mean(len) < 1024`. We do NOT measure wire traffic during integration tests — the issue AC says "sanity check; not a hard SLA". |
| D35 | install.sh / systemd unit changes?                      | **systemd/overmind.service gains `UMask=0027`.** install.sh and the dir layout are otherwise unchanged. The Slice 6 unit (`After=`, `Requires=`) and dirs already cover `/var/lib/overmind`. The default config rendered in step 10.5 already sets `database_url: "sqlite:///var/lib/overmind/state.db"`. The state DB is created lazily by the master daemon on first start, and the new `UMask=0027` is what makes rusqlite's `open()` produce `0640` for `state.db` *and* the `state.db-wal` / `state.db-shm` peer files SQLite spawns in WAL mode (see D38). |
| D36 | Bootstrap-worker changes?                               | None. `render_env_file` is unchanged (no new env var per D27). The worker's `--heartbeat-interval-secs` flag defaults to 10 s with no override; the unit's `ExecStart` therefore stays byte-identical. A future slice that introduces operator-tunable per-worker intervals can add the flag to ExecStart + worker.env in one focused change. |
| D37 | Worker-bootstrap.sh changes?                            | None. Script signature, positional surface, and `daemon.json` flow are all unchanged from Slice 6. The worker's mount of `/mnt/overmind` is established by Slice 4/5 already. |
| D38 | UID separation + file mode on `state.db`?               | Per `[[feedback_uid_separation]]`: ownership `overmind:overmind` (master-daemon runtime user, allocator-chosen UID). Workers never touch the DB. No UID 1000 hard-coding. **The `0640` mode is enforced by two belts:** (a) systemd `UMask=0027` on `overmind.service` (D35) — load-bearing, covers SQLite's `state.db-wal` / `state.db-shm` peer files automatically; (b) a defensive `std::fs::set_permissions(&path, PermissionsExt::from_mode(0o640))` call inside `StateStore::open` immediately after rusqlite opens the file — covers the dev-run path (cargo run) where systemd's umask is not in effect, and survives the case where an operator's earlier 0644 file already exists on disk. The WAL/SHM files are NOT chmod'd individually (they're recreated by SQLite on demand); systemd UMask is the contract that keeps them at 0640. |
| D39 | Provider-neutral language?                              | Per `[[feedback_provider_neutral_networking]]`: the heartbeat path moves over the broker, which is private-network reachable. Spec text never names Tailscale; the existing Brainstorming.md "Tailscale" references are pre-existing and not touched. |
| D40 | Test-script privilege boundary?                         | Per `[[feedback_test_scripts_use_overmind_user]]`: `slice7_e2e.sh` uses `sudo -u overmind` for every `overmind` and `overmind-worker` invocation, matching slices 4/5/6. The host user need not be in any group. |
| D41 | Exit codes for `overmind status`?                       | `0` table printed successfully (even when empty rows in a real DB); `2` config error OR `StoreError::Missing` (config missing/unparseable, invalid `database_url`, **or** the DB file does not exist — both are "operator hasn't completed setup" class errors that the CLI must distinguish from "daemon ran but no heartbeats yet"); `1` DB present but unreadable / corrupt (propagate rusqlite message). Matches the slice-3/4/5/6 policy. |
| D42 | Daemon-side error handling for ingestor?                | Ingestor task wraps every per-message body in a try-block that logs at WARN on JSON parse error, ERROR on SQLite write error, and continues. The task only exits when (a) the consumer stream returns `None` (broker disconnect — lapin auto-reconnects on next consume) or (b) the shutdown signal flips. The daemon's idle loop supervises the ingestor handle and exits 1 on premature termination; systemd's `Restart=on-failure` then restarts the whole master and re-runs the AMQP/state bootstrap. **Updated post-PR-22 adversarial review:** persistence errors (`store.upsert_worker` Err) now NACK without requeue, propagate Err out of `run_ingestor`, and the `run_master` supervisor exits the daemon with code 1 for systemd to restart. JSON-parse and routing-key-parse failures still ACK + continue. |
| D43 | Daemon-side error handling for reaper?                  | Reaper task uses `tokio::time::interval` (5 s). Each tick runs the `UPDATE` inside `spawn_blocking`; errors log at WARN and the loop continues. A pathological broken connection (e.g. file deleted on disk) keeps logging, but no automatic remediation — the master daemon assumes its filesystem is consistent. |
| D44 | Heartbeat compaction at master?                         | None. Every heartbeat overwrites the prior row (INSERT OR REPLACE keyed on id). No history table in Phase 1. A future slice may add a `worker_events` audit log; out of scope here. |
| D45 | Worker test for heartbeat publish?                      | New `crates/worker/tests/heartbeat_publisher.rs` runs against an in-process AMQP mock (no broker dep). Verifies: (a) interval cadence holds within ±50 ms over 5 ticks, (b) lane-state transitions during a synthetic job, (c) terminal heartbeat fires on shutdown_rx flip. The mock is a hand-rolled lapin trait, NOT a real broker (broker tests stay gated on `OVERMIND_DOCKER_TESTS`). |
| D46 | New `overmind config show` command?                     | Yes — straightforward 5-line subcommand identical to current `run_status`. Preserves the YAML-dump behaviour callers (tests, operators copy-pasting status output) currently rely on. |
| D47 | Migration of internal callers of `overmind status`?     | `crates/master/tests/cli.rs` and any docs that mention `overmind status` for config-purposes update to `overmind config show`. The grep blast radius is small (single test file). |
| D48 | `sysinfo` build cost?                                   | sysinfo 0.30 is ~25k LOC including system bindings, but compiles cleanly without C deps on Linux. Workspace build time goes up by ~3 s on a warm cache; cold-cache cost is comparable to `serde`. Acceptable. |
| D49 | Read-only DB path for `overmind status`?                | **`StateStore::open_read_only(url) -> Result<Self, StoreError>` is a distinct entry point from `open(url)`.** It opens the SQLite file with `OpenFlags::SQLITE_OPEN_READ_ONLY \| SQLITE_OPEN_URI \| SQLITE_OPEN_NO_MUTEX`, does NOT `create_dir_all`, does NOT issue `CREATE`/`PRAGMA` writes, and does NOT run the migration loop. Returns a typed `StoreError::Missing { path }` when the file does not exist (rather than reading into a freshly-fabricated empty DB). `run_status` maps `StoreError::Missing` to exit 2 with the message `error: state DB <path> does not exist — has 'overmind master' run yet?`, and any other open/read failure to exit 1. The daemon's `run_master` keeps using `open(url)` (which mkdir-p's, opens RW+CREATE, and migrates). Without this split, a `status` call against a typo'd `database_url` or a fresh machine would silently materialise an empty schema and print `(no workers have reported yet)` — masking both operator errors. |
| D50 | Disk-mount selection rule for the heartbeat host metric? | **Longest-matching mountpoint wins**, root only as last-resort fallback. The Slice 7 worker computes `disk_free_gb` by iterating `sysinfo::Disks`, filtering to mounts where `target.starts_with(mount.mount_point())`, then picking `max_by_key(|d| d.mount_point().as_os_str().len())`. `PathBuf::starts_with` is path-component-based — both `/` and `/mnt/overmind` "contain" the target `/mnt/overmind`, and only the longest match is operator-meaningful. If no mount matches, fall back to the `/` entry's `available_space`; if no `/` entry either, emit `disk_free_gb: 0.0` and log at WARN once. Without longest-match, hosts where sysinfo enumerates `/` before `/mnt/overmind` would report host-root free space, masking low NFS capacity. |
| D51 | Worker-id grammar?                                       | Restricted to `[A-Za-z0-9_-]` by `config::validate()`. AMQP topic separators (`.`, `#`, `*`) silently break the `worker.*.state` binding — a worker with id `rack.1` would publish on `worker.rack.1.state`, which has 4 segments and doesn't match the 3-segment wildcard. Alternative (escape IDs in the routing key, e.g. `worker.rack_DOT_1.state`) rejected because the on-broker name is now divorced from the operator's mental model of the worker id, and the only operator-meaningful character outside the safe grammar is `.` which is rare in practice. |

## 4. Repository layout (post-Slice-7)

```
overmind/
├── crates/
│   ├── master/
│   │   ├── src/
│   │   │   ├── config.rs          # heartbeat: Option<HeartbeatConfig>, validation
│   │   │   ├── main.rs            # run_master gains heartbeat ingestor + reaper;
│   │   │   │                       # status rewritten; config-show added
│   │   │   ├── state.rs           # NEW: SQLite StateStore, migrations, reaper SQL
│   │   │   ├── heartbeat.rs       # NEW: AMQP exchange/queue/binding + ingestor task
│   │   │   ├── protocol.rs        # Heartbeat, LaneState, LaneStatus, HostMetrics
│   │   │   ├── amqp.rs            # add declare_state_exchange + declare_master_heartbeat_queue
│   │   │   ├── registry.rs        # unchanged
│   │   │   ├── submit.rs          # unchanged
│   │   │   ├── tracer.rs          # unchanged
│   │   │   ├── nfs.rs             # unchanged
│   │   │   └── bootstrap.rs       # unchanged (no new env var; D27)
│   │   ├── tests/
│   │   │   ├── cli.rs             # `status` tests migrate to `config show`
│   │   │   ├── config.rs          # heartbeat subsection accept/reject
│   │   │   ├── heartbeat_db.rs    # NEW: migrations + ingest + reaper unit tests
│   │   │   ├── heartbeat_concurrent.rs # NEW: 4-task WAL stress test
│   │   │   ├── status_cli.rs      # NEW: status text + json renderers
│   │   │   ├── registry.rs        # unchanged
│   │   │   ├── tracer.rs          # unchanged
│   │   │   ├── bootstrap.rs       # unchanged
│   │   │   └── protocol.rs        # adds heartbeat size sanity test (D34)
│   │   └── Cargo.toml             # adds rusqlite (bundled) + sysinfo
│   └── worker/
│       ├── src/
│       │   ├── main.rs            # --heartbeat-interval-secs flag + env resolve
│       │   ├── runtime.rs         # spawns heartbeat task; lane state watch channel
│       │   ├── heartbeat.rs       # NEW: worker heartbeat publisher task + sysinfo
│       │   └── docker.rs          # unchanged
│       ├── tests/
│       │   └── heartbeat_publisher.rs # NEW: cadence + transitions + shutdown
│       └── Cargo.toml             # adds sysinfo (worker only)
├── scripts/
│   ├── install.sh                 # unchanged (state.db path already correct)
│   ├── worker-bootstrap.sh        # unchanged (positional surface holds at 7)
│   └── test/
│       ├── slice5_e2e.sh          # unchanged
│       ├── slice6_e2e.sh          # unchanged
│       └── slice7_e2e.sh          # NEW: opt-in OVERMIND_E2E=1, 4 cases
├── systemd/
│   ├── overmind.service           # CHANGED: + UMask=0027 (D35, D38)
│   └── overmind-worker.service    # unchanged (ExecStart already templated)
├── docs/superpowers/specs/
│   └── 2026-05-15-phase-1-slice-7-heartbeat-state-db.md   # this spec
└── Cargo.toml                     # workspace deps: rusqlite + sysinfo added
```

## 5. Detailed designs

### 5.1 AMQP topology (`crates/master/src/amqp.rs`, both sides)

A new pair of helpers, idempotent on both sides:

```rust
// crates/master/src/amqp.rs (new additions)

/// Topic exchange that carries worker → master heartbeat payloads.
/// Routing key on each message is `worker.{id}.state`.
pub const HEARTBEAT_EXCHANGE: &str = "overmind.state";

/// Master-side queue name. Bound to `worker.*.state` on `HEARTBEAT_EXCHANGE`.
pub const HEARTBEAT_QUEUE: &str = "master.heartbeats";

/// Per-message TTL on `HEARTBEAT_QUEUE`. Messages older than this are
/// dropped by the broker. Picked at 3× the default 10s heartbeat
/// interval so a transient (~20 s) master outage drops ≤3 messages per
/// worker on resume, instead of pinning broker disk indefinitely.
pub const HEARTBEAT_QUEUE_TTL_MS: u32 = 30_000;

/// Cap on queue length. With ≤3 messages per worker at TTL (D2) and
/// Phase 1 cluster size of single-digit workers, 1000 is ~30× headroom;
/// excess triggers `x-overflow=drop-head` (default), preferring fresh
/// state over stale.
pub const HEARTBEAT_QUEUE_MAX_LEN: u32 = 1000;

/// Idempotent. Declares the topic exchange. Safe to call from both
/// master and worker on every startup.
pub async fn declare_state_exchange(channel: &Channel) -> Result<()> {
    use lapin::options::ExchangeDeclareOptions;
    channel
        .exchange_declare(
            HEARTBEAT_EXCHANGE,
            lapin::ExchangeKind::Topic,
            ExchangeDeclareOptions {
                durable: true,
                ..Default::default()
            },
            FieldTable::default(),
        )
        .await
        .with_context(|| format!("declaring exchange {HEARTBEAT_EXCHANGE}"))?;
    Ok(())
}

/// Master-only: declare the heartbeat queue with TTL + max-length, then
/// bind it to `worker.*.state` on `HEARTBEAT_EXCHANGE`.
pub async fn declare_master_heartbeat_queue(channel: &Channel) -> Result<()> {
    let mut args = FieldTable::default();
    args.insert("x-message-ttl".into(),
                lapin::types::AMQPValue::LongUInt(HEARTBEAT_QUEUE_TTL_MS));
    args.insert("x-max-length".into(),
                lapin::types::AMQPValue::LongUInt(HEARTBEAT_QUEUE_MAX_LEN));
    channel
        .queue_declare(
            HEARTBEAT_QUEUE,
            lapin::options::QueueDeclareOptions {
                durable: true,
                ..Default::default()
            },
            args,
        )
        .await
        .with_context(|| format!("declaring queue {HEARTBEAT_QUEUE}"))?;
    channel
        .queue_bind(
            HEARTBEAT_QUEUE,
            HEARTBEAT_EXCHANGE,
            "worker.*.state",
            lapin::options::QueueBindOptions::default(),
            FieldTable::default(),
        )
        .await
        .with_context(|| {
            format!("binding {HEARTBEAT_QUEUE} to {HEARTBEAT_EXCHANGE} as worker.*.state")
        })?;
    Ok(())
}

/// Worker-side publish helper. Uses `delivery_mode=1` (transient),
/// content-type=`application/json`. No publisher confirms — heartbeats
/// are best-effort.
pub async fn publish_heartbeat(
    channel: &Channel,
    worker_id: &str,
    payload: &[u8],
) -> Result<()> {
    let routing_key = format!("worker.{worker_id}.state");
    let props = BasicProperties::default()
        .with_content_type("application/json".into())
        .with_delivery_mode(1);
    channel
        .basic_publish(
            HEARTBEAT_EXCHANGE,
            &routing_key,
            BasicPublishOptions::default(),
            payload,
            props,
        )
        .await
        .with_context(|| format!("publishing heartbeat to {routing_key}"))?;
    Ok(())
}
```

### 5.2 Worker heartbeat task (`crates/worker/src/heartbeat.rs`)

```rust
// crates/worker/src/heartbeat.rs

use anyhow::Result;
use overmind::amqp::{declare_state_exchange, publish_heartbeat};
use overmind::protocol::{Heartbeat, HostMetrics, LaneState, LaneStatus};
use std::time::Duration;
use sysinfo::{Disks, System};
use tokio::sync::watch;

pub struct HeartbeatTask {
    worker_id: String,
    channel: lapin::Channel,
    interval: Duration,
    lanes_rx: watch::Receiver<Vec<LaneState>>,
    shutdown_rx: watch::Receiver<bool>,
    disk_target: std::path::PathBuf,
}

impl HeartbeatTask {
    /// Worker-side NFS mount point. Matches `NFS_MARKER_HOST_PATH`'s
    /// parent in `worker/src/runtime.rs`. Hard-coded — no env override
    /// in Slice 7 (D27).
    const NFS_MOUNT: &str = "/mnt/overmind";

    pub async fn new(
        worker_id: &str,
        client: &overmind::amqp::AmqpClient,
        interval: Duration,
        lanes_rx: watch::Receiver<Vec<LaneState>>,
        shutdown_rx: watch::Receiver<bool>,
    ) -> Result<Self> {
        let channel = client.open_channel().await?;
        declare_state_exchange(&channel).await?;
        let disk_target = std::path::PathBuf::from(Self::NFS_MOUNT);
        Ok(Self { worker_id: worker_id.to_string(), channel, interval, lanes_rx, shutdown_rx, disk_target })
    }

    pub async fn run(mut self) {
        let mut sys = System::new();
        let mut disks = Disks::new_with_refreshed_list();
        let mut consecutive_failures: u32 = 0;
        let mut ticker = tokio::time::interval(self.interval);
        loop {
            tokio::select! {
                biased;
                changed = self.shutdown_rx.changed() => {
                    if changed.is_ok() && *self.shutdown_rx.borrow() {
                        // Terminal heartbeat: force lanes to idle. Best-effort.
                        let idle_lanes = vec![LaneState { id: 0, state: LaneStatus::Idle, job_id: None }];
                        let hb = self.build(&idle_lanes, &mut sys, &mut disks);
                        if let Ok(bytes) = serde_json::to_vec(&hb) {
                            let _ = publish_heartbeat(&self.channel, &self.worker_id, &bytes).await;
                        }
                        return;
                    }
                }
                _ = ticker.tick() => {
                    let lanes = self.lanes_rx.borrow().clone();
                    let hb = self.build(&lanes, &mut sys, &mut disks);
                    let payload = match serde_json::to_vec(&hb) {
                        Ok(p) => p,
                        Err(e) => { tracing::warn!("serializing heartbeat: {e}"); continue; }
                    };
                    match publish_heartbeat(&self.channel, &self.worker_id, &payload).await {
                        Ok(()) => { consecutive_failures = 0; }
                        Err(e) => {
                            consecutive_failures += 1;
                            if consecutive_failures < 6 {
                                tracing::warn!("heartbeat publish failed ({consecutive_failures}/6): {e:#}");
                            } else if consecutive_failures == 6 {
                                tracing::error!("heartbeat publish failing repeatedly; will keep retrying silently: {e:#}");
                            }
                        }
                    }
                }
            }
        }
    }

    fn build(&self, lanes: &[LaneState], sys: &mut System, disks: &mut Disks) -> Heartbeat {
        sys.refresh_cpu_usage();
        sys.refresh_memory();
        disks.refresh();
        let cpu_pct = sys.global_cpu_info().cpu_usage() as f64;
        let mem_used_gb = (sys.used_memory() as f64) / 1_073_741_824.0;
        // D50: longest-match wins. PathBuf::starts_with is component-
        // based, so /mnt/overmind also "starts with" /; without picking
        // the deepest match we'd report root free space on every host.
        let best = disks
            .iter()
            .filter(|d| self.disk_target.starts_with(d.mount_point()))
            .max_by_key(|d| d.mount_point().as_os_str().len());
        let disk_free_gb = match best {
            Some(d) => (d.available_space() as f64) / 1_073_741_824.0,
            None => disks
                .iter()
                .find(|d| d.mount_point() == std::path::Path::new("/"))
                .map(|d| (d.available_space() as f64) / 1_073_741_824.0)
                .unwrap_or(0.0),
        };
        Heartbeat {
            lanes: lanes.to_vec(),
            host: HostMetrics { cpu_pct, mem_used_gb, disk_free_gb },
            ts: overmind::protocol::now_rfc3339(),
        }
    }
}
```

### 5.3 Worker runtime wiring (`crates/worker/src/runtime.rs`)

Two surgical changes to `WorkerRuntime::run`:

1. After `declare_worker_queue(&channel, worker_id).await?`, create a `tokio::sync::watch::channel(Vec::from([LaneState { id: 0, state: Idle, job_id: None }]))` — call it `lanes_tx, lanes_rx`.
2. Before entering the `loop { tokio::select! { ... } }`, spawn:
   ```rust
   let hb = HeartbeatTask::new(worker_id, &client, heartbeat_interval, lanes_rx, shutdown_rx.clone()).await?;
   let hb_handle = tokio::spawn(hb.run());
   ```
3. `handle_delivery` gains an `lanes_tx: &watch::Sender<Vec<LaneState>>` parameter and emits two transitions per job (immediately before `run_with_assertions` and after, before `publish_and_ack`).
4. After the consumer loop exits and the consumer/channel/client are dropped, `tokio::time::timeout(Duration::from_secs(2), hb_handle).await` awaits the terminal heartbeat.

The watch channel's `Vec<LaneState>` shape (instead of a single `LaneState`) is forward-compatible with Phase 2c's multi-lane workers without revisiting `handle_delivery`'s signature.

### 5.4 Master state store (`crates/master/src/state.rs`)

```rust
// crates/master/src/state.rs

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OpenFlags};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Mutex;
use std::str::FromStr;

#[derive(Clone)]
pub struct StateStore {
    pool: Arc<Mutex<Connection>>,
    path: PathBuf,
}

pub struct WorkerRow {
    pub id: String,
    pub last_seen_at: String,
    pub last_payload: String,
    pub stale: bool,
}

// Hand-rolled (no `thiserror` dep — matches the project's existing
// `ConfigError` style in crates/master/src/config.rs).
#[derive(Debug)]
pub enum StoreError {
    Missing { path: PathBuf },
    Other(anyhow::Error),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::Missing { path } => write!(
                f,
                "state DB {} does not exist — has 'overmind master' run yet?",
                path.display()
            ),
            StoreError::Other(e) => write!(f, "{e:#}"),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            StoreError::Missing { .. } => None,
            StoreError::Other(e) => Some(e.as_ref()),
        }
    }
}

impl From<anyhow::Error> for StoreError {
    fn from(e: anyhow::Error) -> Self { StoreError::Other(e) }
}

const MIGRATIONS: &[(i64, &str)] = &[
    (1, "
        CREATE TABLE workers (
            id            TEXT NOT NULL PRIMARY KEY,
            last_seen_at  TEXT NOT NULL,
            last_payload  TEXT NOT NULL,
            stale         INTEGER NOT NULL DEFAULT 0
        );
    "),
];

impl StateStore {
    /// Daemon entry point. Creates the parent dir, opens RW+CREATE,
    /// runs migrations, and chmods the file to 0640 (D38 defence-in-
    /// depth alongside systemd UMask=0027).
    pub async fn open(database_url: &str) -> Result<Self> {
        let path = resolve_sqlite_path(database_url)?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("creating {}", dir.display()))?;
        }
        let path_clone = path.clone();
        let conn = tokio::task::spawn_blocking(move || -> Result<Connection> {
            let conn = Connection::open_with_flags(
                &path_clone,
                OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE
                    | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .with_context(|| format!("opening {}", path_clone.display()))?;
            conn.pragma_update(None, "journal_mode", "WAL")?;
            conn.pragma_update(None, "synchronous", "NORMAL")?;
            conn.pragma_update(None, "busy_timeout", 5000)?;
            conn.pragma_update(None, "foreign_keys", "ON")?;
            run_migrations(&conn)?;
            // Defence-in-depth (D38): even if systemd UMask isn't in
            // effect (cargo run, container without proper unit), force
            // 0640 on the main DB file. WAL/SHM peers rely on UMask.
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let perms = std::fs::Permissions::from_mode(0o640);
                if let Err(e) = std::fs::set_permissions(&path_clone, perms) {
                    tracing::warn!("setting 0640 on {}: {e}", path_clone.display());
                }
            }
            Ok(conn)
        }).await??;
        Ok(Self { pool: Arc::new(Mutex::new(conn)), path })
    }

    /// Read-only entry point for `overmind status` (D23, D49). Does
    /// NOT create directories, does NOT create the DB file, does NOT
    /// run migrations. Returns `StoreError::Missing` when the file
    /// does not exist so callers can produce a "has the daemon run
    /// yet?" diagnostic instead of silently presenting an empty table
    /// from a freshly-fabricated schema.
    pub async fn open_read_only(database_url: &str) -> Result<Self, StoreError> {
        let path = resolve_sqlite_path(database_url).map_err(StoreError::Other)?;
        if !path.exists() {
            return Err(StoreError::Missing { path });
        }
        let path_clone = path.clone();
        let conn = tokio::task::spawn_blocking(move || -> Result<Connection> {
            let conn = Connection::open_with_flags(
                &path_clone,
                OpenFlags::SQLITE_OPEN_READ_ONLY
                    | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .with_context(|| format!("opening {} read-only", path_clone.display()))?;
            // No PRAGMA writes; no migrations. `busy_timeout` is fine to
            // set on a read-only connection (it only affects local
            // waits) and avoids spurious SQLITE_BUSY if the daemon is
            // mid-WAL-checkpoint when status runs.
            conn.pragma_update(None, "busy_timeout", 5000)?;
            Ok(conn)
        })
        .await
        .map_err(|e| StoreError::Other(anyhow::anyhow!(e)))??;
        Ok(Self { pool: Arc::new(Mutex::new(conn)), path })
    }

    pub fn path(&self) -> &std::path::Path { &self.path }

    pub async fn upsert_worker(&self, id: &str, payload: &str, ts: &str) -> Result<()> {
        let pool = self.pool.clone();
        let id = id.to_string();
        let payload = payload.to_string();
        let ts = ts.to_string();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let conn = pool.blocking_lock();
            conn.execute(
                "INSERT INTO workers (id, last_seen_at, last_payload, stale)
                 VALUES (?1, ?2, ?3, 0)
                 ON CONFLICT(id) DO UPDATE SET
                   last_seen_at = excluded.last_seen_at,
                   last_payload = excluded.last_payload,
                   stale = 0",
                params![id, ts, payload],
            )?;
            Ok(())
        }).await?
    }

    pub async fn mark_stale(&self, threshold_secs: u64) -> Result<usize> {
        let pool = self.pool.clone();
        tokio::task::spawn_blocking(move || -> Result<usize> {
            let conn = pool.blocking_lock();
            let n = conn.execute(
                "UPDATE workers SET stale = CASE
                    WHEN strftime('%s', last_seen_at)
                       < strftime('%s', 'now', ?1)
                    THEN 1 ELSE 0 END",
                params![format!("-{threshold_secs} seconds")],
            )?;
            Ok(n)
        }).await?
    }

    pub async fn list_workers(&self) -> Result<Vec<WorkerRow>> {
        let pool = self.pool.clone();
        tokio::task::spawn_blocking(move || -> Result<Vec<WorkerRow>> {
            let conn = pool.blocking_lock();
            let mut stmt = conn.prepare(
                "SELECT id, last_seen_at, last_payload, stale FROM workers ORDER BY id ASC",
            )?;
            let rows = stmt
                .query_map([], |row| Ok(WorkerRow {
                    id: row.get(0)?,
                    last_seen_at: row.get(1)?,
                    last_payload: row.get(2)?,
                    stale: row.get::<_, i64>(3)? != 0,
                }))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        }).await?
    }
}

fn run_migrations(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_version (version INTEGER NOT NULL PRIMARY KEY);"
    )?;
    let current: i64 = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_version", [], |row| row.get(0),
    )?;
    for (v, sql) in MIGRATIONS {
        if *v > current {
            conn.execute_batch(&format!("BEGIN; {sql} INSERT INTO schema_version(version) VALUES ({v}); COMMIT;"))
                .with_context(|| format!("applying migration v{v}"))?;
        }
    }
    Ok(())
}

pub fn resolve_sqlite_path(url: &str) -> Result<PathBuf> {
    let stripped = url
        .strip_prefix("sqlite://")
        .or_else(|| url.strip_prefix("sqlite:"))
        .ok_or_else(|| anyhow::anyhow!("database_url must use sqlite:// or sqlite: scheme; got {url:?}"))?;
    if stripped.is_empty() {
        anyhow::bail!("database_url {url:?} has empty path");
    }
    Ok(PathBuf::from(stripped))
}
```

### 5.5 Master heartbeat ingestor (`crates/master/src/heartbeat.rs`)

```rust
// crates/master/src/heartbeat.rs

use anyhow::Result;
use crate::amqp::{declare_master_heartbeat_queue, declare_state_exchange, HEARTBEAT_QUEUE};
use crate::state::StateStore;
use crate::protocol::Heartbeat;
use futures_util::StreamExt;
use lapin::options::{BasicAckOptions, BasicConsumeOptions};
use tokio::sync::watch;

pub async fn run_ingestor(
    channel: lapin::Channel,
    store: StateStore,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<()> {
    declare_state_exchange(&channel).await?;
    declare_master_heartbeat_queue(&channel).await?;
    let mut consumer = channel
        .basic_consume(
            HEARTBEAT_QUEUE,
            "overmind-master-heartbeat",
            BasicConsumeOptions::default(),
            Default::default(),
        )
        .await?;
    loop {
        tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_ok() && *shutdown_rx.borrow() {
                    tracing::info!("heartbeat ingestor: shutdown signal");
                    break;
                }
            }
            maybe = consumer.next() => {
                match maybe {
                    Some(Ok(delivery)) => {
                        match serde_json::from_slice::<Heartbeat>(&delivery.data) {
                            Ok(hb) => {
                                // Extract worker_id from the routing key
                                let worker_id = parse_worker_id_from_routing_key(
                                    delivery.routing_key.as_str()
                                );
                                match worker_id {
                                    Some(id) => {
                                        let payload = String::from_utf8_lossy(&delivery.data).into_owned();
                                        if let Err(e) = store.upsert_worker(&id, &payload, &hb.ts).await {
                                            tracing::error!("upserting heartbeat for {id}: {e:#}");
                                        }
                                    }
                                    None => {
                                        tracing::warn!(
                                            "heartbeat with unparseable routing key {:?} — dropping",
                                            delivery.routing_key.as_str()
                                        );
                                    }
                                }
                            }
                            Err(e) => {
                                tracing::warn!("malformed heartbeat payload dropped: {e}");
                            }
                        }
                        let _ = delivery.ack(BasicAckOptions::default()).await;
                    }
                    Some(Err(e)) => {
                        tracing::error!("heartbeat consumer error: {e:#}");
                        break;
                    }
                    None => {
                        tracing::warn!("heartbeat consumer stream ended");
                        break;
                    }
                }
            }
        }
    }
    Ok(())
}

fn parse_worker_id_from_routing_key(rk: &str) -> Option<String> {
    // routing key shape: worker.{id}.state
    let parts: Vec<&str> = rk.split('.').collect();
    if parts.len() == 3 && parts[0] == "worker" && parts[2] == "state" {
        Some(parts[1].to_string())
    } else { None }
}
```

### 5.6 Master reaper task (`crates/master/src/heartbeat.rs`, same module)

```rust
pub async fn run_reaper(
    store: StateStore,
    interval: std::time::Duration,
    stale_threshold_secs: u64,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_ok() && *shutdown_rx.borrow() { return; }
            }
            _ = ticker.tick() => {
                if let Err(e) = store.mark_stale(stale_threshold_secs).await {
                    tracing::warn!("reaper UPDATE failed: {e:#}");
                }
            }
        }
    }
}
```

### 5.7 `run_master` orchestration changes (`crates/master/src/main.rs`)

`run_master` now owns: Docker → registry → AMQP connection → exchange/queue/binding → SQLite open + migrations → ingestor → reaper → idle → shutdown.

```rust
fn run_master() -> ExitCode {
    eprintln!("[overmind master] starting (version {VERSION})");
    init_tracing();
    install_signal_handlers();

    let cfg = match overmind::config::load_from_path(
        std::path::Path::new(overmind::config::DEFAULT_CONFIG_PATH)
    ) {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("loading config: {e}");
            return ExitCode::from(2);
        }
    };

    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all().build() { /* ... unchanged ... */ };

    rt.block_on(async {
        let docker = bollard::Docker::connect_with_unix_defaults()?;
        overmind::registry::ensure_running(&docker).await?;

        let client = overmind::amqp::AmqpClient::connect(&cfg.master.rabbitmq_url).await?;
        let ingestor_channel = client.open_channel().await?;
        let store = overmind::state::StateStore::open(&cfg.master.database_url).await?;

        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        spawn_shutdown_signal_bridge(shutdown_tx.clone());  // wires STOP atomic → watch

        let hb_cfg = cfg.master.heartbeat.clone().unwrap_or_default();
        let ingestor_handle = tokio::spawn(overmind::heartbeat::run_ingestor(
            ingestor_channel, store.clone(), shutdown_rx.clone()
        ));
        let reaper_handle = tokio::spawn(overmind::heartbeat::run_reaper(
            store.clone(),
            std::time::Duration::from_secs(hb_cfg.reaper_interval_seconds),
            hb_cfg.stale_threshold_seconds,
            shutdown_rx.clone(),
        ));

        eprintln!("[overmind master] heartbeat ingestor + reaper started; idling until SIGTERM");
        while !STOP.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(1000)).await;
        }
        let _ = shutdown_tx.send(true);

        let _ = tokio::time::timeout(Duration::from_secs(5), ingestor_handle).await;
        let _ = tokio::time::timeout(Duration::from_secs(5), reaper_handle).await;

        overmind::registry::stop_and_remove(&docker).await;
        eprintln!("[overmind master] clean exit");
        ExitCode::SUCCESS
    })
}
```

Note: the pre-Slice-7 `run_master` did NOT load the config (Slice 6 had no need). Slice 7 must, because `database_url`, `rabbitmq_url`, and `heartbeat.*` are required. Config-load failure now fails master startup with exit 2 — matching every other master CLI verb.

`spawn_shutdown_signal_bridge` is a one-shot helper added in this slice that watches the pre-existing `STOP: AtomicBool` (set by `handle_signal` on SIGTERM/SIGINT) and forwards it onto the `shutdown_tx: watch::Sender<bool>`. Implementation is a 5-line `tokio::spawn(async move { while !STOP.load(Ordering::Relaxed) { sleep(100ms).await } let _ = shutdown_tx.send(true); })`. The existing C-signal handler stays as-is so we don't change the SIGTERM contract.

### 5.8 `overmind status` CLI rewrite (`crates/master/src/main.rs`)

```rust
fn run_status(config_path: &std::path::Path, as_json: bool) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) { /* exit 2 */ };
    init_tracing();
    let rt = /* ... */;
    rt.block_on(async {
        // D49: read-only path. Distinguishes "file missing" (exit 2)
        // from "file present but unreadable / corrupt" (exit 1) so a
        // typo'd database_url or a fresh box surfaces an error
        // instead of silently materialising an empty schema.
        let store = match overmind::state::StateStore::open_read_only(
            &cfg.master.database_url,
        ).await {
            Ok(s) => s,
            Err(overmind::state::StoreError::Missing { path }) => {
                let _ = writeln!(io::stderr(),
                    "error: state DB {} does not exist — has `overmind master` run yet?",
                    path.display());
                return ExitCode::from(2);
            }
            Err(overmind::state::StoreError::Other(e)) => {
                let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        let rows = match store.list_workers().await {
            Ok(r) => r,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: reading state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        if as_json { print_json(&rows) } else { print_table(&rows) }
        ExitCode::SUCCESS
    })
}
```

Text format example:
```
ID         LAST_SEEN     STALE  LANES                  CPU%    MEM_GB   DISK_GB
worker-01  4s ago        false  0:working(job-abc123)  12.4    3.10     84.0
worker-02  41s ago       true   0:idle                 0.0     2.05     119.3
```

Empty DB: `(no workers have reported yet)`.

### 5.9 Worker CLI changes (`crates/worker/src/main.rs`)

```rust
#[arg(long = "heartbeat-interval-secs", value_name = "N", env = "OVERMIND_HEARTBEAT_INTERVAL_SECS")]
heartbeat_interval_secs: Option<u64>,
```

Defaults to 10 when neither flag nor env set. Threaded through `WorkerRuntime::run` as a `Duration`.

### 5.10 `protocol.rs` additions

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Heartbeat {
    pub lanes: Vec<LaneState>,
    pub host: HostMetrics,
    pub ts: String,        // RFC3339, worker-clock
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LaneState {
    pub id: u32,
    pub state: LaneStatus,
    pub job_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LaneStatus { Idle, Setup, Working }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostMetrics {
    pub cpu_pct: f64,
    pub mem_used_gb: f64,
    pub disk_free_gb: f64,
}
```

### 5.11 Config additions (`crates/master/src/config.rs`)

```rust
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MasterSection {
    /* ... existing fields ... */

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heartbeat: Option<HeartbeatConfig>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HeartbeatConfig {
    #[serde(default = "default_interval")]
    pub interval_seconds: u64,
    #[serde(default = "default_stale_threshold")]
    pub stale_threshold_seconds: u64,
    #[serde(default = "default_reaper_interval")]
    pub reaper_interval_seconds: u64,
}

impl Default for HeartbeatConfig {
    fn default() -> Self {
        Self {
            interval_seconds: default_interval(),
            stale_threshold_seconds: default_stale_threshold(),
            reaper_interval_seconds: default_reaper_interval(),
        }
    }
}

fn default_interval() -> u64 { 10 }
fn default_stale_threshold() -> u64 { 30 }
fn default_reaper_interval() -> u64 { 5 }
```

`validate()` adds, when `heartbeat` is `Some`:
- `interval_seconds > 0 && interval_seconds <= stale_threshold_seconds`
- `reaper_interval_seconds > 0 && reaper_interval_seconds <= stale_threshold_seconds`

## 6. Acceptance test plan

Mapped to the issue's acceptance criteria:

| AC | How verified |
|----|--------------|
| Master creates `/var/lib/overmind/state.db` if missing with v1 schema | `tests/heartbeat_db.rs::open_creates_db_with_v1_schema` — points `StateStore::open` at a tempfile, asserts `schema_version=1` row exists and `workers` table is empty. |
| `overmind status` shows `stale: false` within last 10 s | `slice7_e2e.sh` Case 1 — start master + 1 worker, wait 12 s, parse `overmind status --json`, assert `stale=false` and `(now - last_seen_at) < 10 s`. |
| Stopping worker → `stale: true` within 30–35 s | `slice7_e2e.sh` Case 2 — stop worker, poll `overmind status --json` once per second, assert `stale=true` observed within `(30, 35]` second window. With `OVERMIND_HEARTBEAT_INTERVAL_SECS=1` + a 3 s test stale_threshold the same test compresses to ~5 s in CI. |
| Restart worker → `stale: false` within one interval | `slice7_e2e.sh` Case 3 — re-start the worker, poll, assert `stale=false` within `heartbeat.interval_seconds + 1` s. |
| ≤2 KB/sec per worker (sanity) | `tests/protocol.rs::heartbeat_serialized_size_under_1kb` — D34. |
| DB durable across master restart | `slice7_e2e.sh` Case 4 — populate DB, `systemctl restart overmind`, run `overmind status`, assert row from Case 1 still present. |
| Concurrent updates do not corrupt the DB (WAL) | `tests/heartbeat_concurrent.rs` — D33. |

In addition:
- `tests/config.rs::heartbeat_subsection_accepts_defaults` — config without `heartbeat:` parses, validate accepts.
- `tests/config.rs::heartbeat_invalid_when_interval_exceeds_threshold` — validation rejects `interval_seconds > stale_threshold_seconds`.
- `tests/status_cli.rs::status_renders_empty_table_friendly` — `(no workers have reported yet)` literal *when the DB exists*.
- `tests/status_cli.rs::status_exits_2_when_db_missing` — D49: point `database_url` at a tempdir path that does not exist, run `overmind status`, assert exit code 2 and the "has 'overmind master' run yet?" stderr message, **and** assert no file was created at that path (read-only contract).
- `tests/status_cli.rs::status_json_round_trips` — JSON output is well-formed and matches the storage row shape.
- `tests/heartbeat_db.rs::mark_stale_flips_in_both_directions` — directly invoke `mark_stale` against fixture rows older/newer than threshold; assert resulting `stale` column matches.
- `tests/heartbeat_db.rs::open_sets_mode_0640` — D38: after `StateStore::open` against a tempfile, assert `metadata().permissions().mode() & 0o777 == 0o640`. Test is `#[cfg(unix)]` and runs under whatever umask cargo inherits — the explicit `set_permissions` call is what makes the assertion stable.
- `crates/worker/tests/heartbeat_publisher.rs` — D45 (cadence + transitions + shutdown).
- `crates/worker/tests/heartbeat_publisher.rs::disk_selects_deepest_mount` — D50: feed the host-metrics path a synthetic `Disks` iterator containing both `/` and `/mnt/overmind`, assert `disk_free_gb` matches the `/mnt/overmind` entry regardless of iteration order.

## 7. Risks / open questions

- **R1 — Lapin reconnect semantics.** `basic_consume` returns `None` on a broken connection; lapin does not auto-reconnect. The ingestor task exits in that case. **The master daemon supervises the ingestor handle in its idle loop**: if `ingestor_handle.is_finished()` flips while `STOP` is still false, the daemon logs at ERROR, sends shutdown to the reaper, tears down the registry, and exits with code 1. systemd's `Restart=on-failure` (already set in `overmind.service`) then restarts the whole master, which re-runs the AMQP/state bootstrap. The trade-off: a flapping broker will produce a flapping master rather than a silently-degraded one — operationally preferable, since `overmind status` showing "everything stale" is more visible than a green systemd unit publishing nothing. Phase 2 may revisit with an in-process reconnect loop.
- **R2 — Worker clock skew (D17).** If a worker's clock is 60 s ahead, the master's reaper will treat that row as fresh until the *real* time catches up. NTP on all hosts makes this a non-issue in practice; the spec calls it out so future "master-clock at receipt" decisions are anchored to a known prior.
- **R3 — SQLite write-during-restart.** A SIGKILL mid-INSERT can corrupt the WAL. Mitigation: WAL + `synchronous=NORMAL` makes the *committed* state durable; uncommitted INSERTs are rolled back on next open. Master crash during a heartbeat write loses at most that one heartbeat — re-sent within `interval_seconds`.
- **R4 — `--json` output stability.** The JSON envelope shape is fixed at Slice 7 (`{id, last_seen_at, stale, lanes, host}`). Future slices that add columns must add fields, not rename.
- **R5 — Open `master.heartbeat_interval_seconds` interpretation.** The config field is master-side metadata (telling operators what cadence to expect); workers read their own interval via env/flag (D26). A future slice may unify these via a broker-side announcement so the master pushes the cadence to workers — out of scope.

## 8. Migration / rollout

- **First boot after slice-7 binary install:** master daemon creates `/var/lib/overmind/state.db` on first start, runs migration v1, immediately begins consuming heartbeats. Operators run `overmind status` to confirm.
- **Worker upgrade:** Re-run `overmind bootstrap-worker` with the slice-7 worker binary. The systemd unit and `worker.env` render are byte-identical to slice-6 (D27, D36) — only the worker binary changes. Idempotent.
- **Test compression:** CI runs `slice7_e2e.sh` with `OVERMIND_HEARTBEAT_INTERVAL_SECS=1` and a 3 s stale threshold (passed via test-only `/etc/overmind/config.yaml.test`), keeping the staleness e2e under 10 s wall-clock.
- **Backout:** binary rollback to slice 6 works without DB damage — the slice-6 master simply ignores `state.db`. The DB file can be deleted to reset; slice 7 recreates it on next start.

## 9. Out-of-scope flag for Phase 2c

The Phase 2c lane state machine (`pending_user`, `crashed_silent`, etc.) and recovery matrix (Brainstorming.md §12.5) will extend this slice's foundation:

- The `LaneStatus` enum grows from 3 to ~9 variants. Worker `lanes_tx` becomes the canonical authority. Container-supervisor → worker-daemon heartbeats (Brainstorming.md §12.3 tier 1) will write into the same channel.
- A `worker_events` audit-log table joins `workers`. Migration v2.
- The reaper grows from "flip stale flag" to "if stale > grace, mark `recoverable_local`; if > grace + window, fire failover event". The event-emission machinery is brand-new.

Slice 7 stops at the foundation: payload schema, durable persistence, stale flag, observable via `overmind status`. Every Phase 2c addition is additive to the slice-7 surface.
