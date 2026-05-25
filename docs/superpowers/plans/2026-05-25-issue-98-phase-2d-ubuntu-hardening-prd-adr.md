# Phase 2d Ubuntu Hardening PRD + ADR (Issue #98)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Publish the Phase 2d Ubuntu hardening PRD + a first-ever ADR-0001 capturing the design decisions; extend `CONTEXT.md` with the new domain term; add docs-guard tests so future slices can't silently mutate the contract.

**Architecture:** Pure docs slice. No Rust runtime code changes. Three new artifacts: (1) `docs/superpowers/specs/2026-05-25-phase-2d-ubuntu-hardening.md` — the canonical PRD locked by the eight AC sections; (2) `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md` — the design-decision log this repo never had before; (3) `CONTEXT.md` gets a new `**Phase 2d Ubuntu Hardening**` term inserted before the merged `**Duplicate-Dispatch Guard**` tail anchor (mirroring the #86-#91 ordering pattern). Implementation slices (#99-#104) reference §§ of the PRD verbatim — the PRD locks the contract names (`LaneResourceLimits`, `BuildCacheCleanupReport`, `DiskPressureGuardEvidence`, `StartupMeasurementRun`) so the downstream issues have plan==code anchors.

**Tech Stack:** Markdown only. Existing `crates/master/tests/docs.rs` docs-guard convention (one test per CONTEXT term; reads from `../../CONTEXT.md`/`../../Brainstorming.md`); the new tests anchor the PRD path + ADR-0001 path + the new CONTEXT term ordering.

---

## File Structure

**Create:**
- `docs/superpowers/specs/2026-05-25-phase-2d-ubuntu-hardening.md` — Phase 2d PRD (eight AC-mapped sections)
- `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md` — Architecture Decision Record (D1..D7 closed decisions)
- `docs/adr/README.md` — ADR index + format note (this is the first ADR)

**Modify:**
- `CONTEXT.md` — insert `**Phase 2d Ubuntu Hardening**` term + a relationship bullet, before `**Duplicate-Dispatch Guard**`
- `Brainstorming.md` — replace the single-line "macOS 부트스트랩 분기" Phase 2d bullet with the corrected Ubuntu-only scope note that cross-references the new PRD path (the Brainstorming Phase 2d entry currently contradicts the parent issue #44 + #98 — macOS is explicitly out of scope)
- `crates/master/tests/docs.rs` — add four guard tests: (1) PRD file exists + AC headings, (2) ADR-0001 file exists + closed decisions present, (3) CONTEXT defines `Phase 2d Ubuntu Hardening` between `Follow-up + Merge Readiness Smoke` and `Duplicate-Dispatch Guard`, (4) Brainstorming Phase 2d bullet no longer claims macOS bootstrap

**Anchor strings the implementation slices (#99-#104) will grep for in the PRD:**
- `## §1 Platform Assumptions` (#98 AC1)
- `## §2 Lane Resource Isolation Baseline` (#98 AC2 → #99 anchor)
- `## §3 Disk and Build-Cache Cleanup Policy` (#98 AC3 → #100 anchor)
- `## §4 Disk Pressure Dispatch Guard` (#98 AC3+AC6 → #101 anchor)
- `## §5 Container Startup Measurement` (#98 AC4 → #102 anchor)
- `## §6 Warm Pool Feasibility Decision Criteria` (#98 AC5 → #103 anchor)
- `## §7 Operator-Visible Failure Modes and Evidence` (#98 AC6)
- `## §8 Out of Scope` (#98 AC1+AC7)

Closed contract names locked here (downstream slices use verbatim):
- `LaneResourceLimits { cpu_quota_us, cpu_period_us, memory_bytes, pids_max, tmpfs_size_bytes, tmpfs_mount }` — #99
- `ResourceLimitFailureEvidence { kind, limit_kind, observed, configured, container_id, evidence_path }` (closed `LimitKind` enum: `Cpu | Memory | Pids | Tmpfs`) — #99
- `BuildCacheCleanupReport { mode, candidates, deleted, preserved_protected, bytes_reclaimed, evidence_path }` (closed `CleanupMode { DryRun | Apply }`) — #100
- `DiskPressureGuardEvidence { threshold_bytes_free, observed_bytes_free, cleanup_outcome, dispatch_decision, evidence_path }` (closed `DispatchDecision { Allow | HoldAfterCleanup | HoldNoCleanup }`) — #101
- `StartupMeasurementRun { run_id, host, image, command, sample_count, cold_ms[], warm_ms[], summary, evidence_path }` (closed `MeasurementKind { Cold | Warm }`) — #102

These names are **not** code yet — they are the plan==code contract anchors implementation slices must use.

---

### Task 1: Create the ADR directory and index

**Files:**
- Create: `docs/adr/README.md`

- [ ] **Step 1: Create `docs/adr/README.md`**

Contents (paste verbatim):

```markdown
# Architecture Decision Records

This directory contains durable design-decision records (ADRs). They sit
alongside `docs/superpowers/specs/` (which holds slice/PRD specs) and
`CONTEXT.md` (the canonical domain glossary).

**When to add an ADR:** when a slice or PRD makes a decision that future
slices will need to reference and that does not fit cleanly inside the
slice's own implementation plan. Pure implementation choices that only
matter for one slice belong in that slice's plan; decisions that the
*next* slice has to honor belong here.

**Naming:** `ADR-NNNN-<kebab-case-title>.md`. NNNN is a zero-padded
monotonic counter; this is the first ADR.

**Format (Michael Nygard variant):**

```
# ADR-NNNN: <Title>

- Status: <Proposed | Accepted | Superseded by ADR-MMMM | Rejected>
- Date: YYYY-MM-DD
- Drivers: <issue refs, PRD refs>

## Context

<the problem and the forces shaping the decision>

## Decisions

- D1: <decision>
- D2: <decision>
...

## Consequences

- <positive>
- <negative>
- <neutral>

## Cross-references

- PRD: <path>
- CONTEXT term(s): <names>
```

## Index

- [ADR-0001 — Phase 2d Ubuntu Hardening](ADR-0001-phase-2d-ubuntu-hardening.md)
```

- [ ] **Step 2: Commit**

```bash
git add docs/adr/README.md
git commit -m "Issue 98: docs — establish docs/adr/ convention + ADR-0001 index entry"
```

---

### Task 2: Write the failing docs-guard test for ADR-0001 existence + closed decisions

**Files:**
- Modify: `crates/master/tests/docs.rs` — append the new test at end of file

- [ ] **Step 1: Append a failing docs-guard test**

Append at the END of `crates/master/tests/docs.rs`:

```rust
#[test]
fn adr_0001_phase_2d_ubuntu_hardening_exists_with_closed_decisions() {
    // (#98) ADR-0001 is the first ADR in the repo; it must exist at the
    // canonical path and carry the closed D1..D7 decision rows so that
    // implementation slices #99-#104 have a stable cross-reference.
    let s = std::fs::read_to_string("../../docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md")
        .expect("ADR-0001 must exist at docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md");
    // Status MUST be Accepted before downstream slices reference it.
    assert!(
        s.contains("Status: Accepted"),
        "ADR-0001 must carry `Status: Accepted` once #98 ships; body:\n{s}"
    );
    // Closed decision rows — implementation slices grep these.
    for anchor in [
        "## Context",
        "## Decisions",
        "## Consequences",
        "## Cross-references",
        "D1:",
        "D2:",
        "D3:",
        "D4:",
        "D5:",
        "D6:",
        "D7:",
        // macOS is explicitly out of scope here, not deferred-and-then-creeping.
        "macOS",
        // Warm pool decision must point at #103 for the final disposition.
        "#103",
        // The PRD cross-reference link.
        "2026-05-25-phase-2d-ubuntu-hardening.md",
    ] {
        assert!(
            s.contains(anchor),
            "ADR-0001 must contain {anchor:?}; body:\n{s}"
        );
    }
}
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test -p overmind --test docs adr_0001_phase_2d_ubuntu_hardening_exists_with_closed_decisions -- --nocapture`

Expected: FAIL — `ADR-0001 must exist at docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md` (file does not exist yet).

- [ ] **Step 3: Commit (failing test)**

```bash
git add crates/master/tests/docs.rs
git commit -m "Issue 98: docs — RED add ADR-0001 docs-guard test"
```

---

### Task 3: Make the ADR-0001 docs-guard test pass — write ADR-0001

**Files:**
- Create: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`

- [ ] **Step 1: Write `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`**

Paste verbatim:

```markdown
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
```

- [ ] **Step 2: Run the test to verify it passes**

Run: `cargo test -p overmind --test docs adr_0001_phase_2d_ubuntu_hardening_exists_with_closed_decisions -- --nocapture`

Expected: PASS.

- [ ] **Step 3: Commit**

```bash
git add docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md
git commit -m "Issue 98: ADR-0001 — Phase 2d Ubuntu hardening D1..D7"
```

---

### Task 4: Write the failing docs-guard test for the PRD existence + AC sections

**Files:**
- Modify: `crates/master/tests/docs.rs` — append the new test

- [ ] **Step 1: Append a failing PRD docs-guard test**

Append at the END of `crates/master/tests/docs.rs`:

```rust
#[test]
fn phase_2d_prd_exists_with_all_ac_sections() {
    // (#98) The Phase 2d PRD is the canonical contract implementation
    // slices #99-#104 reference. Each of the eight AC headings must
    // appear verbatim so slice grep-anchors stay stable.
    let s = std::fs::read_to_string(
        "../../docs/superpowers/specs/2026-05-25-phase-2d-ubuntu-hardening.md",
    )
    .expect(
        "Phase 2d PRD must exist at \
         docs/superpowers/specs/2026-05-25-phase-2d-ubuntu-hardening.md",
    );
    // Heading shape — implementation slices grep these.
    for heading in [
        "## §1 Platform Assumptions",
        "## §2 Lane Resource Isolation Baseline",
        "## §3 Disk and Build-Cache Cleanup Policy",
        "## §4 Disk Pressure Dispatch Guard",
        "## §5 Container Startup Measurement",
        "## §6 Warm Pool Feasibility Decision Criteria",
        "## §7 Operator-Visible Failure Modes and Evidence",
        "## §8 Out of Scope",
    ] {
        assert!(
            s.contains(heading),
            "Phase 2d PRD must contain heading {heading:?}; body excerpt:\n{}",
            &s[..s.len().min(800)]
        );
    }
    // Closed contract names locked by #98 for downstream slices.
    for name in [
        "LaneResourceLimits",
        "ResourceLimitFailureEvidence",
        "BuildCacheCleanupReport",
        "DiskPressureGuardEvidence",
        "StartupMeasurementRun",
        // macOS is deliberately out of scope; the PRD must say so.
        "macOS",
        // The warm pool deferral cross-reference to #103.
        "#103",
        // Phase 4 ops features stay deferred — name two anchors.
        "Prometheus",
        "Telegram",
    ] {
        assert!(
            s.contains(name),
            "Phase 2d PRD must contain locked-name anchor {name:?}",
        );
    }
}
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test -p overmind --test docs phase_2d_prd_exists_with_all_ac_sections -- --nocapture`

Expected: FAIL — PRD file does not exist yet.

- [ ] **Step 3: Commit (failing test)**

```bash
git add crates/master/tests/docs.rs
git commit -m "Issue 98: docs — RED add Phase 2d PRD docs-guard test"
```

---

### Task 5: Make the PRD docs-guard test pass — write the PRD

**Files:**
- Create: `docs/superpowers/specs/2026-05-25-phase-2d-ubuntu-hardening.md`

- [ ] **Step 1: Write the PRD**

Paste verbatim:

```markdown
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
  in the lane worktree (Workpad-visible)
- a Workpad bullet under the existing `## Overmind Evidence` section
  (additive — the eight-section PR Body shape from #88 is byte-frozen)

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
```

- [ ] **Step 2: Run the test to verify it passes**

Run: `cargo test -p overmind --test docs phase_2d_prd_exists_with_all_ac_sections -- --nocapture`

Expected: PASS.

- [ ] **Step 3: Commit**

```bash
git add docs/superpowers/specs/2026-05-25-phase-2d-ubuntu-hardening.md
git commit -m "Issue 98: Phase 2d Ubuntu hardening PRD — §§1..8 locked"
```

---

### Task 6: Write the failing docs-guard test for the CONTEXT term ordering

**Files:**
- Modify: `crates/master/tests/docs.rs` — append the new test

- [ ] **Step 1: Append a failing CONTEXT docs-guard test**

Append at the END of `crates/master/tests/docs.rs`:

```rust
#[test]
fn context_defines_phase_2d_ubuntu_hardening_after_follow_up_smoke() {
    // (#98) Position guard: the new "Phase 2d Ubuntu Hardening" term
    // must sit AFTER the (#91) "Follow-up + Merge Readiness Smoke"
    // term and BEFORE the merged "Duplicate-Dispatch Guard" tail
    // anchor in CONTEXT.md.
    let s = std::fs::read_to_string("../../CONTEXT.md").expect("CONTEXT.md must be readable");
    let new_term = s
        .find("**Phase 2d Ubuntu Hardening**:")
        .expect("CONTEXT.md must define 'Phase 2d Ubuntu Hardening'");
    let prior = s
        .find("**Follow-up + Merge Readiness Smoke**:")
        .expect("CONTEXT.md must define 'Follow-up + Merge Readiness Smoke'");
    let ddg = s
        .find("**Duplicate-Dispatch Guard**:")
        .expect("CONTEXT.md must define 'Duplicate-Dispatch Guard'");
    assert!(
        new_term > prior,
        "'Phase 2d Ubuntu Hardening' must appear AFTER \
         'Follow-up + Merge Readiness Smoke' (new={new_term} prior={prior})"
    );
    assert!(
        new_term < ddg,
        "'Phase 2d Ubuntu Hardening' must appear BEFORE \
         'Duplicate-Dispatch Guard' (new={new_term} ddg={ddg})"
    );
    let term_section = &s[new_term..];
    let avoid_offset = term_section
        .find("_Avoid_:")
        .expect("term must include an `_Avoid_:` clause in house style");
    assert!(
        avoid_offset < 3500,
        "_Avoid_: clause within 3500 chars (was {avoid_offset})"
    );
    let body = &term_section[..avoid_offset];
    // Anchor strings the implementation slices grep:
    for needle in [
        "Ubuntu 24.04",
        "LaneResourceLimits",
        "BuildCacheCleanupReport",
        "DiskPressureGuardEvidence",
        "StartupMeasurementRun",
        "ADR-0001",
        // Out-of-scope reminder so the term itself reinforces D1+D7.
        "macOS",
        // Cross-references to the slice issues.
        "#99",
        "#100",
        "#101",
        "#102",
        "#103",
        "#104",
    ] {
        assert!(
            body.contains(needle),
            "'Phase 2d Ubuntu Hardening' term must mention {needle:?}; body:\n{body}"
        );
    }
}
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test -p overmind --test docs context_defines_phase_2d_ubuntu_hardening_after_follow_up_smoke -- --nocapture`

Expected: FAIL — `CONTEXT.md must define 'Phase 2d Ubuntu Hardening'`.

- [ ] **Step 3: Commit (failing test)**

```bash
git add crates/master/tests/docs.rs
git commit -m "Issue 98: docs — RED add CONTEXT 'Phase 2d Ubuntu Hardening' ordering guard"
```

---

### Task 7: Make the CONTEXT docs-guard test pass — extend CONTEXT.md

**Files:**
- Modify: `CONTEXT.md` — insert the new term BEFORE `**Duplicate-Dispatch Guard**:`

- [ ] **Step 1: Locate the insertion point**

Run: `grep -n "Duplicate-Dispatch Guard" CONTEXT.md | head`

Note the line number of the first match (the term definition `**Duplicate-Dispatch Guard**:` in the Language section). The new term goes IMMEDIATELY BEFORE that line.

- [ ] **Step 2: Insert the new term**

Use Edit with `old_string` set to the full line containing `**Duplicate-Dispatch Guard**:` and `new_string` set to the new-term paragraph + a blank line + the original `**Duplicate-Dispatch Guard**:` line. Body of the new term (paste verbatim into the `new_string` BEFORE the original line):

```
**Phase 2d Ubuntu Hardening**:
The Ubuntu 24.04-only hardening + measurement contract locked by PRD `docs/superpowers/specs/2026-05-25-phase-2d-ubuntu-hardening.md` and ADR-0001. Phase 2d adds five closed contract shapes — `LaneResourceLimits` (the cpu/memory/pids/tmpfs baseline applied at `LaneContainer::run_in_ubuntu` create time, #99), `ResourceLimitFailureEvidence` (the closed `LimitKind` failure surface, #99), `BuildCacheCleanupReport` (the dry-run/apply cleanup policy with protected paths, #100), `DiskPressureGuardEvidence` (the pre-dispatch hold/allow decision with optional cleanup invocation, #101), and `StartupMeasurementRun` (the opt-in cold/warm timing harness, #102). #103 is a HITL decision pass that amends ADR-0001 with the measured numbers from #102 and chooses defer/reject/promote-to-Phase-4 for a productionized warm pool; #104 is the opt-in acceptance smoke that exercises the four implementation slices end-to-end. macOS support, Prometheus metrics, web dashboard/TUI, bidirectional Telegram commands, and a productionized warm pool stay deferred. The contract is strictly additive over the merged 2a/2b/2c contracts — no new **Workpad State**, no new **Reason Code**, no new **Dispatch Verdict** — and operator-visible failure is surfaced through the existing `## Overmind Evidence` Workpad section (the eight-section PR Body shape from #88 is byte-frozen).
_Avoid_: 2d slice, cleanup pass, dispatch reaper

```

(The trailing blank line is required so the existing `**Duplicate-Dispatch Guard**:` paragraph stays separated.)

- [ ] **Step 3: Run the test to verify it passes**

Run: `cargo test -p overmind --test docs context_defines_phase_2d_ubuntu_hardening_after_follow_up_smoke -- --nocapture`

Expected: PASS.

- [ ] **Step 4: Commit**

```bash
git add CONTEXT.md
git commit -m "Issue 98: CONTEXT.md — define 'Phase 2d Ubuntu Hardening' term"
```

---

### Task 8: Write the failing docs-guard test for the Brainstorming Phase 2d correction

**Files:**
- Modify: `crates/master/tests/docs.rs` — append the new test

- [ ] **Step 1: Append a failing Brainstorming docs-guard test**

Append at the END of `crates/master/tests/docs.rs`:

```rust
#[test]
fn brainstorming_phase_2d_drops_macos_bullet_and_links_prd() {
    // (#98) The original Brainstorming Phase 2d bullet listed
    // "macOS 부트스트랩 분기" — that contradicts the parent issue #44 and
    // the #98 ADR-0001 D1 decision. #98 corrects it.
    let s = std::fs::read_to_string("../../Brainstorming.md")
        .expect("Brainstorming.md must be readable");
    let start = s
        .find("**2d — Hardening + macOS (1주)**")
        .or_else(|| s.find("**2d — Hardening"))
        .expect("Phase 2d sub-heading must exist in Brainstorming.md");
    // The next "**" prefix or "###" heading terminates the section.
    let rest = &s[start..];
    let end_offset = rest[3..]
        .find("\n### ")
        .map(|i| i + 3)
        .or_else(|| rest[3..].find("\n**").map(|i| i + 3))
        .unwrap_or(rest.len());
    let section = &rest[..end_offset];
    // macOS bootstrap bullet must be GONE.
    assert!(
        !section.contains("macOS 부트스트랩"),
        "Brainstorming Phase 2d section must not mention macOS bootstrap \
         (D1 of ADR-0001 is Ubuntu-only); section:\n{section}"
    );
    // The PRD cross-reference must be PRESENT.
    assert!(
        section.contains("2026-05-25-phase-2d-ubuntu-hardening.md"),
        "Brainstorming Phase 2d section must link the new PRD; \
         section:\n{section}"
    );
    // ADR-0001 cross-reference must be PRESENT.
    assert!(
        section.contains("ADR-0001"),
        "Brainstorming Phase 2d section must link ADR-0001; section:\n{section}"
    );
}
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test -p overmind --test docs brainstorming_phase_2d_drops_macos_bullet_and_links_prd -- --nocapture`

Expected: FAIL — the macOS bullet is still present and the new cross-references are missing.

- [ ] **Step 3: Commit (failing test)**

```bash
git add crates/master/tests/docs.rs
git commit -m "Issue 98: docs — RED add Brainstorming Phase 2d correction guard"
```

---

### Task 9: Make the Brainstorming docs-guard test pass — correct Brainstorming.md

**Files:**
- Modify: `Brainstorming.md` lines 1045-1049 (the Phase 2d bullet block)

- [ ] **Step 1: Read the exact existing block**

Run: `awk 'NR>=1043 && NR<=1052' Brainstorming.md`

Expected output (verbatim — keep this for the Edit `old_string`):

```
**2d — Hardening + macOS (1주)**
- macOS 부트스트랩 분기
- 자원 격리 (cgroups, tmpfs, 디스크 quota)
- LRU 빌드 캐시 청소
- 컨테이너 시작 오버헤드 측정 및 pre-warmed container pool feasibility 검증
```

- [ ] **Step 2: Replace with the Ubuntu-only corrected block**

Use Edit:

`old_string`:
```
**2d — Hardening + macOS (1주)**
- macOS 부트스트랩 분기
- 자원 격리 (cgroups, tmpfs, 디스크 quota)
- LRU 빌드 캐시 청소
- 컨테이너 시작 오버헤드 측정 및 pre-warmed container pool feasibility 검증
```

`new_string`:
```
**2d — Ubuntu Hardening + Measurement (1주)**
- Phase 2d PRD: `docs/superpowers/specs/2026-05-25-phase-2d-ubuntu-hardening.md` (locks Ubuntu-only scope; macOS is OUT OF SCOPE per ADR-0001 D1)
- 자원 격리 (cgroupv2 cpu/memory/pids + tmpfs) — `LaneResourceLimits`, #99
- 빌드 캐시 + 디스크 청소 정책 (LRU + age+size, protected paths) — `BuildCacheCleanupReport`, #100
- Dispatch 디스크 압박 가드 (옵트인 cleanup 후 hold/allow) — `DiskPressureGuardEvidence`, #101
- 컨테이너 시작 오버헤드 측정 (opt-in harness, JSON evidence) — `StartupMeasurementRun`, #102
- Warm pool feasibility 결정 (ADR-0001 D6 기준 → defer/reject/promote-to-Phase-4) — #103
- Acceptance smoke (opt-in, Ubuntu prerequisites) — #104
```

- [ ] **Step 3: Run the test to verify it passes**

Run: `cargo test -p overmind --test docs brainstorming_phase_2d_drops_macos_bullet_and_links_prd -- --nocapture`

Expected: PASS.

- [ ] **Step 4: Commit**

```bash
git add Brainstorming.md
git commit -m "Issue 98: Brainstorming — Phase 2d Ubuntu-only correction + PRD/ADR links"
```

---

### Task 10: Run the full docs guard suite + workspace test to confirm no regressions

- [ ] **Step 1: Run the full docs guard suite**

Run: `cargo test -p overmind --test docs -- --nocapture 2>&1 | tail -50`

Expected: every test passes (existing #71-#91 tests + the four #98 tests).

- [ ] **Step 2: Run the workspace test suite to confirm no spillover**

Run: `cargo test --workspace --no-fail-fast 2>&1 | tail -40`

Expected: same baseline `948 passed; 0 failed; 1 ignored` from the #91 merge (unchanged — no production code touched). The reaper flake (`heartbeat_db::run_reaper_ticks_at_configured_interval`) may fire once; re-run if so.

- [ ] **Step 3: Verify no production crates were touched**

Run: `git diff --stat origin/main | grep -E '^\s*crates/' | grep -v tests`

Expected: empty (no `crates/*/src/**` files changed; only `crates/master/tests/docs.rs` for the docs-guard tests).

- [ ] **Step 4: Final commit (no-op if everything was committed task-by-task; safety net)**

Run: `git status` — expected clean.

---

## Self-Review

**1. Spec coverage:**

| #98 AC | Plan task                                                      |
| ------ | -------------------------------------------------------------- |
| AC1    | Task 5 §1 Platform Assumptions; ADR D1; Task 6 CONTEXT term     |
| AC2    | Task 5 §2 Lane Resource Isolation Baseline; ADR D2              |
| AC3    | Task 5 §3 Disk and Build-Cache Cleanup Policy; ADR D3           |
| AC4    | Task 5 §5 Container Startup Measurement; ADR D5                 |
| AC5    | Task 5 §6 Warm Pool Feasibility Decision Criteria; ADR D6       |
| AC6    | Task 5 §7 Operator-Visible Failure Modes and Evidence; §4 guard |
| AC7    | Task 5 §8 Out of Scope; ADR D7                                  |
| AC8    | Tasks 3+5+6+7 (ADR + PRD + CONTEXT term)                        |

All eight AC bullets are covered.

**2. Placeholder scan:** No TBDs, no "implement later", no "similar to". Every artifact's full text is in the plan body.

**3. Type consistency:** The five closed contract names (`LaneResourceLimits`, `ResourceLimitFailureEvidence`, `BuildCacheCleanupReport`, `DiskPressureGuardEvidence`, `StartupMeasurementRun`) appear identically in (a) the ADR D2..D5, (b) the PRD §§2..5, (c) the CONTEXT term body, (d) the PRD docs-guard test anchor list, (e) the CONTEXT docs-guard test anchor list. The closed enums (`LimitKind`, `CleanupMode`, `DispatchDecision`, `MeasurementKind`) match between ADR and PRD. The eight `## §N` PRD headings match the test anchors verbatim. The ADR D1..D7 anchors match the test anchor list.
