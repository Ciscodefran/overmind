# Phase 2d Ubuntu Hardening and Measurement PRD

- Parent issue: #44 (HITL PRD slice)
- Design pass: #98
- Date: 2026-05-25
- ADR: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md` (D1..D7 closed)
- Status: Locked. Implementation slices #99-#104 must reference §§ of this
  file verbatim; any required change to this PRD must ship in a follow-up
  HITL slice, not inside an implementation PR.

## Goal

Lock the minimum Ubuntu-only hardening + measurement contract that takes
the Phase 2a–2c pipeline from "boots once" to "survives sustained
operation". Phase 4 operations features (dashboard/TUI, Prometheus,
bidirectional Telegram commands, GPU opt-in, productionized warm pool)
remain explicitly out of scope.

## §1 Platform Assumptions

- D1: Ubuntu 24.04 is the only supported worker OS for Phase 2. macOS
  is OUT OF SCOPE and must not appear in any Phase 2d PR. This
  supersedes the original Phase 2d Brainstorming bullet that listed a
  macOS bootstrap fork.
- All hardening features assume cgroupv2 (Ubuntu 24.04 default), systemd
  (`/run/systemd/system` present), the local Docker daemon at
  `/var/run/docker.sock`, and a single workspace partition.
- The worker workspace partition is the partition that contains the
  worker's worktree root (the `JobRow.worktree_path` ancestor); the
  disk-pressure guard (§4) reads free space against THIS partition.
- Existing lane behavior MUST remain identical when hardening is
  disabled or unavailable by configuration; new config blocks are
  additive (`hardening = {}` is a valid configuration).

## §2 Lane Resource Isolation Baseline

Implementation slice: #99.

`LaneContainer::run_in_ubuntu` applies a closed set of resource limits
on every container it creates:

```text
LaneResourceLimits {
  cpu_quota_us:      i64,    // default 200_000
  cpu_period_us:     i64,    // default 100_000  → 2 CPUs
  memory_bytes:      u64,    // default 4 * 1024 * 1024 * 1024 (4 GiB)
  pids_max:          i64,    // default 1024
  tmpfs_size_bytes:  u64,    // default 512 * 1024 * 1024 (512 MiB)
  tmpfs_mount:       String, // default "/tmp"
}
```

These map to Docker `HostConfig` fields: `cpu_quota`, `cpu_period`,
`memory`, `pids_limit`, `tmpfs: { tmpfs_mount: "size=<tmpfs_size_bytes>"
}`. Applying the limits is a CREATE-TIME assertion: when
`HostConfig` is built, every one of the five fields must be set; a
panic-equivalent fail-closed (stderr `lane resource limits not applied`)
fires if any field is missing from the constructed config.

Failures CAUSED by these limits are recorded as:

```text
ResourceLimitFailureEvidence {
  kind:           "resource_limit_failure", // closed wire string
  limit_kind:     LimitKind,                // Cpu | Memory | Pids | Tmpfs
  observed:       String,                   // e.g. "OOMKilled", "ENOSPC"
  configured:     String,                   // serialized limit
  container_id:   String,
  evidence_path:  String,                   // .overmind/evidence/...
}
```

`LimitKind` is a closed enum (`Cpu | Memory | Pids | Tmpfs`); operator
output uses the four wire strings `cpu`, `memory`, `pids`, `tmpfs`.

When hardening is disabled (`hardening.lane_resource_limits = null`),
`LaneContainer::run_in_ubuntu` falls back to the byte-identical
pre-#99 `HostConfig` (auto_remove only) and emits a single
informational stderr line. Existing tests (`lane_tests`) continue to
pass; the failure-evidence path has its own unit + integration test.

## §3 Disk and Build-Cache Cleanup Policy

Implementation slice: #100.

The cleanup module identifies eligible deletion candidates using a
closed policy:

- **Eligible categories:** (a) per-lane scratch dirs older than
  `hardening.cleanup.scratch_max_age_secs` and not associated with any
  in-flight `JobRow`; (b) the cargo target dir under the worker
  workspace, bounded by `hardening.cleanup.cargo_target_max_bytes`
  (LRU within the dir); (c) Docker dangling images + build cache via
  `docker system prune` analogue calls, bounded by
  `hardening.cleanup.docker_max_bytes`.
- **Protected paths (NEVER deleted):** every directory containing any
  in-flight `JobRow.worktree_path`; the worker state DB directory
  (`worker.state_db.path` parent); the NFS share root
  (`nfs.share_root`); any path listed in
  `hardening.cleanup.protected_paths`; the running worker's own
  binary path.
- **Cleanup modes** (closed `CleanupMode`):
  - `DryRun` — report only; no filesystem mutation.
  - `Apply` — execute deletions; emit evidence.
- **Report shape:**

```text
BuildCacheCleanupReport {
  mode:               CleanupMode,
  candidates:         Vec<CleanupCandidate>,
  deleted:            Vec<CleanupCandidate>,
  preserved_protected:Vec<ProtectedHit>,
  bytes_reclaimed:    u64,
  evidence_path:      String,
}
```

- **Determinism:** the LRU + age+size selector is pure; #100 must ship
  a `FakeFilesystem` seam (mirroring Phase-2c reconciliation tests) so
  fake-filesystem unit tests can pin candidate order, protected-path
  hits, and the empty/no-op cleanup case without touching the host
  filesystem.

## §4 Disk Pressure Dispatch Guard

Implementation slice: #101.

Before each dispatch action of `Start` (the existing #62 verdict), the
guard checks free space on the worker workspace partition and emits:

```text
DiskPressureGuardEvidence {
  threshold_bytes_free: u64,
  observed_bytes_free:  u64,
  cleanup_outcome:      Option<BuildCacheCleanupReport>,
  dispatch_decision:    DispatchDecision,
  evidence_path:        String,
}
```

`DispatchDecision` is closed:

- `Allow` — observed ≥ threshold; lane starts.
- `HoldAfterCleanup` — observed < threshold; §3 cleanup ran and freed
  space but still below; lane is held with a Workpad evidence note.
- `HoldNoCleanup` — observed < threshold; cleanup was disabled or
  declined; lane is held with a Workpad evidence note.

Invariants:

- The guard NEVER kills an in-flight lane.
- The guard MAY invoke §3 cleanup at most once per dispatch round per
  worker.
- A held dispatch records the evidence on the parent issue's Workpad
  (additive bullet under the existing `## Overmind Evidence` section;
  the eight-section PR Body shape is byte-frozen).

Test cases mandated by #101:

- pass (observed ≥ threshold, no cleanup invoked)
- cleanup-then-pass (observed < threshold → cleanup → observed ≥
  threshold)
- block-after-cleanup (observed < threshold → cleanup → observed still
  < threshold → `HoldAfterCleanup`)

## §5 Container Startup Measurement

Implementation slice: #102.

The opt-in harness measures cold and warm container startup overhead
WITHOUT changing dispatch behavior. Output:

```text
StartupMeasurementRun {
  run_id:        String,            // ULID/timestamp
  host:          String,            // hostname
  image:         String,            // e.g. "ubuntu:24.04"
  command:       String,            // e.g. "true"
  sample_count:  u32,               // ≥ 5
  cold_ms:       Vec<u64>,
  warm_ms:       Vec<u64>,
  summary:       MeasurementSummary,
  evidence_path: String,
}

MeasurementSummary {
  cold_p50_ms: u64, cold_p95_ms: u64,
  warm_p50_ms: u64, warm_p95_ms: u64,
  delta_p50_ms: i64, // cold_p50 - warm_p50
}
```

Closed `MeasurementKind { Cold | Warm }`; the harness defines "cold"
as a pull of the image + run, and "warm" as a run against a locally
cached image. Output: a human-readable stderr summary AND a
machine-readable JSON file under `evidence_path`.

Opt-in flag: `OVERMIND_STARTUP_MEASURE=1` plus an explicit subcommand
(`overmind measure-startup --samples 5 --image ubuntu:24.04 --command
'true'`). Without the flag the harness binary is buildable but the
subcommand is gated.

## §6 Warm Pool Feasibility Decision Criteria

Implementation slice: #103.

#103 is a HITL decision pass; it does NOT implement a warm pool. It
amends ADR-0001 with the measured numbers from #102 and writes a final
disposition: `defer-to-phase-4`, `reject`, or `promote-to-phase-4`.

Decision criteria (verbatim from ADR-0001 D6):

- A warm pool is RECOMMENDED only if ALL three hold:
  - cold P50 ≥ 30_000 ms (the cold path is slow enough to feel)
  - cold_p50 − warm_p50 ≥ 15_000 ms (the warm path saves real time)
  - the pre-warmed container does not violate §2 resource isolation
- If any criterion fails, the disposition is `defer-to-phase-4` or
  `reject`. #103 must record the actual measured values + the chosen
  disposition.
- The ADR addendum MUST explicitly confirm no productionized warm-pool
  behavior is implemented in Phase 2d.

## §7 Operator-Visible Failure Modes and Evidence

Every hardening feature surfaces failure with:

- a closed kind string (`resource_limit_failure`, `cleanup_protected_hit`,
  `disk_pressure_hold`, `startup_measurement_run`)
- a JSON evidence file under `.overmind/evidence/<kind>/<run_id>.json`
  in the lane worktree (operator-visible via the Workpad's filesystem
  reference)
- an additive bullet on the **Overmind Workpad** body (Phase 2d adds
  NOTHING to the PR Body — the eight-section PR Body shape from #88
  stays byte-frozen; Phase 2d evidence rides on the Workpad surface
  that exists from claim-time onward, before any PR)

There are NO new Workpad States, NO new Reason Codes, NO new Dispatch
Verdicts; #99-#104 are strictly additive over the merged 2a/2b/2c
contracts.

## §8 Out of Scope

Phase 2d explicitly does NOT include:

- macOS support (worker bootstrap, build, or testing on Darwin)
- The web dashboard / lane TUI (Phase 4)
- Prometheus metrics export (Phase 4)
- Bidirectional Telegram commands (Phase 4 — Phase 2 keeps the
  outbound-only notifications shipped in earlier slices)
- GPU opt-in
- Master self-update automation
- A productionized warm pool (decision pass only; #103)
- Pre-warmed container pool implementation
