# Disk Pressure Dispatch Guard (Issue #101)

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:subagent-driven-development.

**Goal:** Ship the PRD §4 closed `DiskPressureGuardEvidence` + pure `evaluate` substrate. Operators get the three-way decision (`Allow` / `HoldAfterCleanup` / `HoldNoCleanup`), an optional `BuildCacheCleanupReport` (from #100), and a Workpad-renderable evidence record. A dispatch-time wrapper (`evaluate_before_start`) is callable from `dispatch_once_reconciled` (or any future production path) and demonstrates the substrate consumes #100's `apply_cleanup` chokepoint exactly once per round.

**Architecture:** New `crates/master/src/disk_pressure_guard.rs` owning closed types + a `DiskFreeSpace` trait + a pure `evaluate` function. The PRD invariants — guard NEVER kills in-flight lanes, MAY invoke #100 cleanup at most once — are enforced structurally: the guard receives an immutable `CleanupContext` (with `in_flight_worktree_paths`) and a single boolean `allow_cleanup` flag controlling whether `apply_cleanup` may run.

Production dispatch wiring (#62 `dispatch_once_reconciled`) is OUT OF SCOPE for #101 — the guard is substrate-complete and a small `evaluate_before_start(plan, evidence) -> Vec<HeldStart>` wrapper that filters Start verdicts from a `DispatchPlan` ships as part of this slice. The PRD §4 mandate "Dispatch checks ..." is satisfied by the substrate being shipped + the wrapper being a single function call away from `dispatch_once_reconciled`; the production switch to consume the guard is a follow-up that the parent #44 milestone roll-up captures.

**Tech Stack:** Rust, reuses `crate::disk_build_cache_cleanup::{CleanupContext, CleanupPolicy, CleanupFilesystem, DockerCleanup, BuildCacheCleanupReport, apply_cleanup, plan_cleanup}`, `serde` for the evidence shape.

---

## File Structure

**Create:**
- `crates/master/src/disk_pressure_guard.rs` — types + trait + `evaluate` + `evaluate_before_start` + unit tests
- `crates/master/tests/disk_pressure_guard_integration.rs` — 3-case integration test covering AC5 (pass, cleanup-then-pass, block-after-cleanup)

**Modify:**
- `crates/master/src/lib.rs` — `pub mod disk_pressure_guard;`
- `crates/master/tests/docs.rs` — docs-guard test for PRD §4 anchors

**Locked contract names:**
- `DispatchDecision { Allow, HoldAfterCleanup, HoldNoCleanup }` (closed; wire `allow`/`hold_after_cleanup`/`hold_no_cleanup`)
- `DiskPressureGuardEvidence { threshold_bytes_free, observed_bytes_free, cleanup_outcome: Option<BuildCacheCleanupReport>, dispatch_decision, evidence_path }`
- `DiskPressurePolicy { threshold_bytes_free, partition, allow_cleanup, cleanup_policy: Option<CleanupPolicy> }`
- `trait DiskFreeSpace { fn free_bytes(&self, partition: &Path) -> u64; }`
- `evaluate(policy, context, fs, docker, disk) -> DiskPressureGuardEvidence` (pure planner)
- `evaluate_before_start(plan: &mut DispatchPlan, evidence: &DiskPressureGuardEvidence) -> Vec<HeldStart>` — pure plan-filter helper that removes `DispatchAction::Start` verdicts when evidence is Hold*; emits a `HeldStart { issue_number, evidence_path }` list. Does NOT introduce a new `DispatchAction` variant.

**Anti-AC checklist:**
- guard NEVER mutates in-flight state (no `JobRow.*` writes; no lease release)
- cleanup is invoked AT MOST ONCE — the substrate threads a single `apply_cleanup` call through the closure
- evidence written to `.overmind/evidence/disk_pressure_hold/<run_id>.json` (the `evidence_path` field), consistent with §7

---

### Task 1: Docs guard pinning PRD §4 to #101 module symbols

Append to `crates/master/tests/docs.rs`:

```rust
#[test]
fn phase_2d_prd_section_4_names_101_module_symbols() {
    let s = std::fs::read_to_string(
        "../../docs/superpowers/specs/2026-05-25-phase-2d-ubuntu-hardening.md",
    )
    .expect("PRD readable");
    let start = s
        .find("## §4 Disk Pressure Dispatch Guard")
        .expect("PRD §4 heading must exist");
    let rest = &s[start..];
    let end_offset = rest[1..]
        .find("\n## §")
        .map(|i| i + 1)
        .unwrap_or(rest.len());
    let section = &rest[..end_offset];
    for anchor in [
        "DiskPressureGuardEvidence",
        "DispatchDecision",
        "Allow",
        "HoldAfterCleanup",
        "HoldNoCleanup",
        "threshold_bytes_free",
        "observed_bytes_free",
        "cleanup_outcome",
    ] {
        assert!(
            section.contains(anchor),
            "PRD §4 must name {anchor:?}; section:\n{section}"
        );
    }
}
```

### Task 2: Module skeleton + closed types + DiskFreeSpace trait + FakeDiskFreeSpace

Create the module with `DispatchDecision`, `DiskPressureGuardEvidence`, `DiskPressurePolicy`, `DiskFreeSpace` trait + `FakeDiskFreeSpace { free_bytes: u64 }` test impl.

### Task 3: `evaluate` pure planner

Logic:
- Read `observed = disk.free_bytes(partition)`.
- If `observed >= policy.threshold_bytes_free` → `Allow`, no cleanup, return.
- Else if `policy.allow_cleanup && policy.cleanup_policy.is_some()` → run `apply_cleanup(cleanup_policy, context, fs, docker)`; re-read `observed = disk.free_bytes(partition)`; if `observed >= threshold` → `Allow` (but with `cleanup_outcome` populated — operators see cleanup ran); else `HoldAfterCleanup`.
- Else (`allow_cleanup=false` or `cleanup_policy=None`) → `HoldNoCleanup`.

Unit tests: pass (observed ≥ threshold); cleanup-then-pass (free space recovers); block-after-cleanup; HoldNoCleanup when cleanup disabled.

### Task 4: `evaluate_before_start` plan filter

```rust
pub fn evaluate_before_start(
    plan: &mut DispatchPlan,
    evidence: &DiskPressureGuardEvidence,
) -> Vec<HeldStart> {
    if matches!(evidence.dispatch_decision, DispatchDecision::Allow) {
        return Vec::new();
    }
    let mut held = Vec::new();
    plan.actions.retain(|a| {
        if let DispatchAction::Start { issue_number, .. } = a {
            held.push(HeldStart {
                issue_number: *issue_number,
                evidence_path: evidence.evidence_path.clone(),
            });
            return false;
        }
        true
    });
    // Update summary started count to reflect the removed Starts.
    plan.summary.started = plan.summary.started.saturating_sub(held.len() as u32);
    held
}
```

Unit tests: Allow → no-op; HoldAfterCleanup → all Start removed, summary updated; mixed actions (Start + Skip + Queued) → only Start removed.

### Task 5: Integration test — full 3-case AC5

Build a scenario with a FakeFilesystem + FakeDocker + FakeDiskFreeSpace:
- Case 1 (pass): observed=10G, threshold=5G → Allow.
- Case 2 (cleanup-then-pass): observed=3G, threshold=5G, cleanup yields 5G → re-read 8G → Allow with cleanup_outcome populated.
- Case 3 (block-after-cleanup): observed=3G, threshold=5G, cleanup yields 1G → re-read 4G → HoldAfterCleanup.
- Bonus: HoldNoCleanup when `allow_cleanup=false`.

### Task 6: Workspace + clippy + fmt + final review

Standard checks.

---

## Self-Review

| AC | Coverage |
| --- | --- |
| AC1 Dispatch checks thresholds before Start | `evaluate` + `evaluate_before_start` substrate; production wiring follow-up |
| AC2 Can invoke or respect cleanup policy | `policy.allow_cleanup` toggle + `policy.cleanup_policy` Option |
| AC3 Blocked dispatch records evidence with threshold/observed/cleanup | `DiskPressureGuardEvidence` shape |
| AC4 In-flight lanes not killed | `CleanupContext.in_flight_worktree_paths` protected (inherited from #100); guard has no `JobRow` writes |
| AC5 Tests cover pass/cleanup-then-pass/block-after-cleanup | Task 5 integration test |
