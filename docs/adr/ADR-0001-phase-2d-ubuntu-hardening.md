# ADR-0001: Phase 2d Ubuntu Hardening

- Status: Accepted
- Date: 2026-05-25
- Drivers: Issue #44 (parent PRD), Issue #98 (this design pass), Phase 2 roadmap (`Brainstorming.md` §Phase 2d)

## Context

Phase 2a–2c shipped the single-account → multi-account → recovery/pending
pipeline. The Phase 2d slice is the LAST pre-Phase-3 hardening pass and
must lock the Ubuntu-only minimum that keeps the cluster usable under
sustained operation without expanding the platform surface.

Three forces shape this decision:

1. **Platform expansion is the biggest scope-creep risk in Phase 2.** The
   Brainstorming roadmap originally listed "macOS bootstrap fork" as a 2d
   deliverable; the parent issue #44 and #98 explicitly remove macOS from
   Phase 2 scope. This ADR ratifies that change.
2. **Resource isolation is currently empty.** `crates/master/src/lane.rs`
   `LaneContainer::run_in_ubuntu` ships with `HostConfig { auto_remove:
   Some(true), .. Default::default() }` — no CPU, memory, pids, or tmpfs
   limits. A noisy lane today can starve every other lane on the worker.
3. **Disk pressure is the only operator-visible failure we cannot
   measure today.** Workers accumulate worktree state + Docker build
   layers + cargo target dirs; without a documented cleanup policy and
   a dispatch guard, lanes will silently fail after long runs.

## Decisions

- **D1: Ubuntu 24.04 is the only supported worker OS for Phase 2.**
  macOS support is not deferred-with-a-flag; it is OUT OF SCOPE and any
  PR introducing a macOS code path before Phase 4 must be rejected.
  Rationale: every Phase 2 worker invariant (`bollard`, cgroupv2 paths,
  `df --output=avail`, `findmnt`, `/sys/fs/cgroup`) targets Linux; a
  parallel Darwin branch doubles the test matrix for zero MVP value.
- **D2: Lane containers run with a minimum closed set of resource
  limits.** Operators MAY raise the defaults via config (a later slice);
  Phase 2d only ships the closed shape + the defaults. Defaults (per
  `LaneResourceLimits`): `cpu_quota_us = 200_000`, `cpu_period_us =
  100_000` (=2 CPUs), `memory_bytes = 4 * 1024 * 1024 * 1024` (=4 GiB),
  `pids_max = 1024`, `tmpfs_size_bytes = 512 * 1024 * 1024` (=512 MiB
  mounted at `/tmp`). Failure to APPLY these limits is fail-closed
  (lane never starts; loud stderr `lane resource limits not applied`);
  failure CAUSED BY a limit (OOMKilled / pids-exhausted / tmpfs ENOSPC)
  is surfaced via the closed `ResourceLimitFailureEvidence` record.
- **D3: Disk + build-cache cleanup is governed by a closed policy with
  must-not-delete protected paths.** Eligible: per-lane scratch dirs
  older than the configured age, the cargo target dir under the worker
  workspace, Docker dangling images/build cache. Protected (NEVER
  deleted): every path containing an in-flight `JobRow.worktree_path`,
  the worker state DB directory, the NFS share root, and any path
  listed in the worker config's `protected_paths`. LRU + age+size
  policy is deterministic in tests (a `FakeFilesystem` seam mirrors the
  Phase-2c reconciliation-test substrate).
- **D4: Dispatch consults a disk-pressure guard before starting a new
  lane.** The guard reads free space on the worker workspace partition;
  if below the configured threshold it MAY invoke the D3 cleanup once;
  if still below threshold the dispatch action becomes
  `HoldNoCleanup`/`HoldAfterCleanup` with `DiskPressureGuardEvidence`
  recorded on the Workpad. In-flight lanes are NEVER killed by this
  guard. The guard is a READ + optional-cleanup gate, not a reaper.
- **D5: Container startup overhead is measured by an opt-in harness; no
  production warm-pool behavior is implemented in Phase 2d.** The
  harness writes `StartupMeasurementRun` JSON evidence under a
  dedicated path so #103's ADR addendum can decide whether a warm pool
  is worth a Phase 4 implementation issue. The harness MUST be opt-in
  and never alter dispatch.
- **D6: Warm pool feasibility is a HITL decision pass (#103) that
  consumes #102's evidence.** This ADR commits to the *criteria*: a
  warm pool is recommended only if the harness shows ≥30s P50 cold
  startup AND the warm path saves ≥15s on the same image AND the
  pre-warmed container does not violate D2's resource isolation. If
  any criterion fails, the recommendation is "defer to Phase 4 or
  reject". #103 amends this ADR with the measured numbers.
- **D7: Phase 4 operations features remain explicitly out of scope.**
  Web dashboard, lane TUI/peek/reply/attach, Prometheus metrics,
  bidirectional Telegram commands, GPU opt-in, master self-update, and
  the productionized warm pool itself stay deferred. Any PR adding
  these in Phase 2d must be rejected.

## Consequences

- (+) Implementation slices #99-#104 have stable contract names
  (`LaneResourceLimits`, `BuildCacheCleanupReport`,
  `DiskPressureGuardEvidence`, `StartupMeasurementRun`) and explicit
  AC × decision mapping; no slice needs to re-litigate scope.
- (+) The cluster has a real failure-mode contract for resource limits
  and disk pressure — operators get evidence on the Workpad rather
  than a silent stall.
- (-) Worker config grows by one block (`hardening.*`). The Phase 2a
  config substrate (`crates/master/src/config.rs`) absorbs this as an
  additive section; existing configs must continue to load.
- (-) The first ADR establishes a new repo convention; future PRDs
  will need to remember to publish ADRs for cross-slice decisions.
- (n) Implementation choice of cgroupv2 vs cgroupv1 is settled by D1
  (Ubuntu 24.04 ⇒ cgroupv2 only).

## Cross-references

- PRD: `docs/superpowers/specs/2026-05-25-phase-2d-ubuntu-hardening.md`
- CONTEXT term(s): `Phase 2d Ubuntu Hardening`
- Implementation slices: #99 (resource isolation), #100 (cleanup
  policy), #101 (disk pressure guard), #102 (startup measurement),
  #103 (warm pool feasibility decision), #104 (acceptance smoke)
- Brainstorming: `Brainstorming.md` §Phase 2d (corrected by #98 to
  remove the macOS bootstrap bullet)
