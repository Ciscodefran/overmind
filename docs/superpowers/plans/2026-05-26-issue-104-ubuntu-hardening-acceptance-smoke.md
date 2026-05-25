# Ubuntu Hardening Acceptance Smoke (Issue #104)

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:subagent-driven-development.

**Goal:** Acceptance smoke proving the four Phase 2d implementation slices (#99 resource isolation, #100 cleanup policy, #101 disk pressure guard, #102 startup measurement) compose end-to-end. Same shape as Phase-2/Slice-4.6 (#91): an `OVERMIND_E2E`-gated bash script `scripts/test/slice104_e2e.sh` that wraps the cargo workspace + a cargo integration test `crates/master/tests/phase_2d_hardening_acceptance.rs` carrying the six per-AC checks. The smoke is opt-in for shell-level invocation, but the cargo integration test runs by default (so every PR exercises it). Production code stays byte-frozen — purely test/script/docs-additive, matching #91's precedent.

**Architecture:** No new Rust modules — the smoke composes existing `lane_resource_isolation`, `disk_build_cache_cleanup`, `disk_pressure_guard`, and `startup_measurement` modules through their public `Fake*` seams. The composite test simulates a one-round operator session: a cluster needs a lane, but disk is low; cleanup runs, frees space; the guard now allows the lane; the lane container ships with PRD §2 limits; an opt-in measurement run captures cold/warm timings. CONTEXT.md gets a `**Phase 2d Ubuntu Hardening Acceptance Smoke**` term so future slices see the smoke as the umbrella for the four #99-#102 slices.

**Tech Stack:** Rust integration tests (rust 1.x stable) + bash shell smoke (chained to #51's slice51_e2e + #91's slice91_e2e per the lesson-7 supersession discipline).

---

## File Structure

**Create:**
- `crates/master/tests/phase_2d_hardening_acceptance.rs` — 6 AC tests + 1 composite end-to-end
- `scripts/test/slice104_e2e.sh` — `OVERMIND_E2E`-gated bash wrapper; chains slice51_e2e + slice91_e2e + runs `cargo test --workspace`

**Modify:**
- `CONTEXT.md` — append `**Phase 2d Ubuntu Hardening Acceptance Smoke**` term between `**Phase 2d Ubuntu Hardening**` and `**Duplicate-Dispatch Guard**`
- `crates/master/tests/docs.rs` — append docs-guard for the new CONTEXT term + a meta-test verifying the four out-of-scope reminders (macOS, Prometheus, dashboard/TUI, bidirectional Telegram, productionized warm pool) appear in the PRD §8 + ADR D7
- `Brainstorming.md` — extend the Phase 2d block with the slice104 acceptance smoke bullet (cross-references #104 and the new shell path)

**Locked anchors:**
- `phase_2d_hardening_acceptance.rs::ac1_lane_resource_isolation_baseline_is_applied`
- `phase_2d_hardening_acceptance.rs::ac2_cleanup_and_disk_pressure_guard_record_evidence`
- `phase_2d_hardening_acceptance.rs::ac3_startup_measurement_harness_emits_expected_evidence`
- `phase_2d_hardening_acceptance.rs::ac4_modules_remain_opt_in_no_dispatch_side_effects`
- `phase_2d_hardening_acceptance.rs::ac5_out_of_scope_reminders_are_documented`
- `phase_2d_hardening_acceptance.rs::ac6_composite_end_to_end_pressure_then_allow`
- `scripts/test/slice104_e2e.sh` — `OVERMIND_E2E` gate; `set -euo pipefail`
- `CONTEXT.md` term `**Phase 2d Ubuntu Hardening Acceptance Smoke**`

---

### Task 1: Integration test — six AC tests + one composite

Create `crates/master/tests/phase_2d_hardening_acceptance.rs` with:

- `ac1_lane_resource_isolation_baseline_is_applied`: `build_host_config(Some(default()))` yields cpu_quota=200000 + cpu_period=100000 + memory=4 GiB + pids_limit=1024 + tmpfs `/tmp` with size=512 MiB; classifier produces `LimitKind::Memory` evidence on OOMKilled; `None`-arm preserves byte-identical pre-#99 (`auto_remove=Some(true)` only).
- `ac2_cleanup_and_disk_pressure_guard_record_evidence`: build a `FakeFilesystem` with one old scratch dir + a `FakeDocker` with one dangling image + a `FakeDiskFreeSpace` sequence; `evaluate(guard_policy, ctx, fs, dk, disk)` returns `Allow` with a `cleanup_outcome` populated; the report has `deleted.len() >= 1` and `bytes_reclaimed > 0`.
- `ac3_startup_measurement_harness_emits_expected_evidence`: feed `FakeStartupRunner::new([10_000, 12_000, 14_000], [3_000, 4_000, 5_000])` through `run_harness`; assert `summary.delta_p50_ms == 8_000`; serialize + parse JSON.
- `ac4_modules_remain_opt_in_no_dispatch_side_effects`: assert that `evaluate`, `apply_cleanup`, `run_harness` and `build_host_config` are all pure functions that do NOT mutate any global state (the test invokes them sequentially + asserts no panics/side-effects). Belt-and-braces: the test also asserts `LaneContainerOutcome.resource_limit_failure` is `None` when limits are `None`.
- `ac5_out_of_scope_reminders_are_documented`: read PRD §8 + ADR D7 + Brainstorming Phase 2d; assert all five out-of-scope anchors (`macOS`, `Prometheus`, `dashboard`, `Telegram`, `warm pool`) appear in at least one of the three sources.
- `ac6_composite_end_to_end_pressure_then_allow`: full chain — disk below threshold, run cleanup (frees space), guard returns `Allow`, build a hardened HostConfig, classify a synthetic OOM exit, run a 5-sample measurement. Compose all four modules via their public seams.

### Task 2: Opt-in `OVERMIND_E2E` shell script

Create `scripts/test/slice104_e2e.sh`:

```bash
#!/usr/bin/env bash
# Phase 2d / Slice 5.6 (#104) acceptance smoke — chains the merged
# Phase-2 substrates and the four Phase-2d implementation slices.
#
# Gate: OVERMIND_E2E=1 (otherwise a fast no-op).
set -euo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice104_e2e: skipped (set OVERMIND_E2E=1 to run)" >&2
  exit 0
fi

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$REPO_ROOT"

echo "==> slice104_e2e: chaining slice51_e2e (lesson-7 supersession)"
bash scripts/test/slice51_e2e.sh

echo "==> slice104_e2e: chaining slice91_e2e (#91 follow-up + merge readiness)"
bash scripts/test/slice91_e2e.sh

echo "==> slice104_e2e: cargo test --workspace (carries the six AC tests)"
cargo test --workspace --no-fail-fast

echo "==> slice104_e2e: PASS"
```

Make executable (`chmod +x`).

### Task 3: CONTEXT.md term

Append BEFORE `**Duplicate-Dispatch Guard**:`:

```
**Phase 2d Ubuntu Hardening Acceptance Smoke**:
The Phase-2/Slice-5.6 (#104) acceptance smoke (`crates/master/tests/phase_2d_hardening_acceptance.rs` + opt-in `scripts/test/slice104_e2e.sh`, run via `OVERMIND_E2E=1 bash scripts/test/slice104_e2e.sh`) proves the four Phase 2d implementation slices compose end-to-end: #99 `LaneResourceLimits` + `build_host_config` + `classify_resource_limit_failure`; #100 `BuildCacheCleanupReport` + `plan_cleanup`/`apply_cleanup`; #101 `DiskPressureGuardEvidence` + `evaluate` + `apply_guard_to_plan`; #102 `StartupMeasurementRun` + `run_harness`. Six AC tests + one composite "pressure-then-allow" scenario exercise the public seams via `FakeFilesystem` / `FakeDocker` / `FakeDiskFreeSpace` / `FakeStartupRunner`. The shell script is opt-in (operator-facing) and chains ONLY `slice51_e2e.sh` and `slice91_e2e.sh` per the lesson-7 supersession discipline. The cargo integration test IS run by `cargo test --workspace` (so every PR exercises it). Out-of-scope reminders (macOS, Prometheus, dashboard/TUI, bidirectional Telegram, productionized warm pool) are asserted against PRD §8 + ADR-0001 D7 + Brainstorming Phase 2d. Production code stays byte-frozen.
_Avoid_: hardening test, 2d smoke, phase-2d e2e
```

### Task 4: Docs guards

Append to `crates/master/tests/docs.rs`:

```rust
#[test]
fn context_defines_phase_2d_hardening_acceptance_smoke_after_phase_2d_term() {
    let s = std::fs::read_to_string("../../CONTEXT.md").expect("CONTEXT.md readable");
    let prior = s
        .find("**Phase 2d Ubuntu Hardening**:")
        .expect("Phase 2d Ubuntu Hardening term must exist");
    let new_term = s
        .find("**Phase 2d Ubuntu Hardening Acceptance Smoke**:")
        .expect("Phase 2d Hardening Acceptance Smoke term must exist");
    let ddg = s
        .find("**Duplicate-Dispatch Guard**:")
        .expect("Duplicate-Dispatch Guard term must exist");
    assert!(
        prior < new_term && new_term < ddg,
        "ordering: prior={prior} new={new_term} ddg={ddg}"
    );
    let section = &s[new_term..];
    let avoid = section.find("_Avoid_:").expect("term carries _Avoid_:");
    assert!(avoid < 3500, "_Avoid_: clause within 3500 chars (was {avoid})");
    let body = &section[..avoid];
    for needle in [
        "phase_2d_hardening_acceptance",
        "slice104_e2e.sh",
        "OVERMIND_E2E",
        "#99",
        "#100",
        "#101",
        "#102",
        "FakeFilesystem",
        "FakeDocker",
        "FakeDiskFreeSpace",
        "FakeStartupRunner",
        // out-of-scope cross-references.
        "macOS",
        "Prometheus",
        "Telegram",
    ] {
        assert!(
            body.contains(needle),
            "term must mention {needle:?}; body:\n{body}"
        );
    }
}

#[test]
fn phase_2d_out_of_scope_reminders_appear_in_prd_adr_brainstorming() {
    let prd = std::fs::read_to_string(
        "../../docs/superpowers/specs/2026-05-25-phase-2d-ubuntu-hardening.md",
    )
    .expect("PRD readable");
    let adr = std::fs::read_to_string("../../docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md")
        .expect("ADR readable");
    let brainstorming =
        std::fs::read_to_string("../../Brainstorming.md").expect("Brainstorming readable");
    for needle in ["macOS", "Prometheus", "dashboard", "Telegram", "warm pool"] {
        let hits = prd.contains(needle) || adr.contains(needle) || brainstorming.contains(needle);
        assert!(
            hits,
            "out-of-scope reminder {needle:?} must appear in PRD §8, ADR D7, or Brainstorming Phase 2d"
        );
    }
}
```

### Task 5: Brainstorming bullet

Append a single bullet to the Phase 2d block in `Brainstorming.md` (after the `#103` line):

```
- Acceptance smoke (opt-in, `scripts/test/slice104_e2e.sh`, `OVERMIND_E2E=1`) — exercises #99-#102 via fakes — #104
```

### Task 6: Workspace + clippy + fmt + shellcheck

Run `cargo test --workspace`, `cargo clippy -p overmind --all-targets -- -D warnings`, `cargo fmt --all -- --check`, `shellcheck scripts/test/slice104_e2e.sh`.

---

## Self-Review

| AC | Coverage |
| --- | --- |
| AC1 Lane resource isolation observable | Task 1 `ac1_*` |
| AC2 Cleanup + disk pressure evidence | Task 1 `ac2_*` |
| AC3 Startup measurement evidence | Task 1 `ac3_*` |
| AC4 Opt-in, Ubuntu prerequisites documented | Task 1 `ac4_*` + Task 2 shell gate |
| AC5 Out-of-scope guards | Task 1 `ac5_*` + Task 4 docs guard |
| AC6 Existing workspace tests pass | Task 6 verification |
