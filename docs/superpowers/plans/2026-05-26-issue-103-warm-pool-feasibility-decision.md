# Warm Pool Feasibility Decision (Issue #103)

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:subagent-driven-development.

**Goal:** HITL decision pass amending ADR-0001 with the warm-pool feasibility disposition per PRD §6. No production code; pure docs slice. The disposition selected by this slice is **defer-to-phase-4** — the §5 harness substrate is in place, but no operator-driven measurement run has been published yet, so the ADR D6 criteria cannot be evaluated against real numbers. The ADR addendum records this and re-asserts that no productionized warm-pool behavior ships in Phase 2d.

**Architecture:** Docs-only. Three artifacts:

1. `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md` gets a new `## Warm Pool Decision Addendum (Issue #103)` section appended (per ADR D6 wording "#103 amends this ADR").
2. `CONTEXT.md` `**Phase 2d Ubuntu Hardening**` term gains a one-clause cross-reference to the addendum.
3. `crates/master/tests/docs.rs` gains a docs-guard test pinning the addendum's required strings.

---

## File Structure

**Modify:**
- `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md` — append `## Warm Pool Decision Addendum (Issue #103)` section with the disposition + criteria evaluation + measurement substrate reference + Phase 2d non-implementation re-assertion.
- `CONTEXT.md` — extend the `**Phase 2d Ubuntu Hardening**` term body with a clause noting #103's disposition (defer-to-phase-4) and the ADR addendum.
- `crates/master/tests/docs.rs` — append `adr_0001_includes_103_warm_pool_addendum` guard test.

**Anchors locked here:**
- `## Warm Pool Decision Addendum (Issue #103)` (heading)
- `Disposition: defer-to-phase-4`
- `Criteria evaluation` (sub-heading)
- `Measurement substrate` (sub-heading — references #102 harness)
- `Phase 2d non-implementation` (sub-heading — re-asserts AC4)

---

### Task 1: Docs-guard test

Append to `crates/master/tests/docs.rs`:

```rust
#[test]
fn adr_0001_includes_103_warm_pool_addendum() {
    let s = std::fs::read_to_string("../../docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md")
        .expect("ADR-0001 must be readable");
    assert!(
        s.contains("## Warm Pool Decision Addendum (Issue #103)"),
        "ADR-0001 must carry #103's addendum heading; body:\n{s}"
    );
    for anchor in [
        // The chosen disposition; one of three closed dispositions in PRD §6.
        "Disposition: defer-to-phase-4",
        // Criteria evaluation cross-reference to ADR D6 numerical bars.
        "Criteria evaluation",
        "cold P50",
        "warm path",
        // The #102 measurement substrate the decision depends on.
        "Measurement substrate",
        "#102",
        "StartupMeasurementRun",
        // Phase 2d non-implementation re-assertion (AC4).
        "Phase 2d non-implementation",
        "no productionized warm pool",
    ] {
        assert!(
            s.contains(anchor),
            "ADR-0001 #103 addendum must mention {anchor:?}; body:\n{s}"
        );
    }
}
```

### Task 2: ADR-0001 addendum content

Append (verbatim) to `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md` at the END of the file:

```markdown
## Warm Pool Decision Addendum (Issue #103)

- Date: 2026-05-26
- Driver: Issue #103 (HITL warm-pool feasibility decision)
- Status: Accepted (amends D6 with the disposition; D6 itself is unchanged)

### Disposition

Disposition: defer-to-phase-4.

The Phase 2d slice ships the closed measurement substrate (#102 \`StartupMeasurementRun\` + \`MeasurementSummary\`) but no operator has yet published a measurement run against real Ubuntu workers carrying production agent commands. Without real numbers, the D6 criteria (cold P50 ≥ 30s AND cold_p50 - warm_p50 ≥ 15s AND no §2 resource isolation regression) cannot be evaluated. Promoting the warm pool to Phase 4 now would commit to a feature whose value is undemonstrated.

### Criteria evaluation

D6 reproduced for clarity:

- cold P50 ≥ 30_000 ms (the cold path is slow enough that operators feel it)
- cold_p50 - warm_p50 ≥ 15_000 ms (the warm path saves real time)
- The pre-warmed container does not violate §2 resource isolation (no shared cgroup, no shared tmpfs, no shared pids namespace)

Current evaluation: indeterminate. The harness's \`StartupMeasurementRun\` evidence has not been collected against the production agent commands on the cluster's actual Ubuntu workers; the harness is opt-in and shipped as substrate only. Future operator-driven runs MUST persist their JSON evidence under \`.overmind/evidence/startup_measurement_run/\` so a follow-up addendum can record the actual measured numbers and finalize the decision.

### Measurement substrate

The decision substrate is the #102 harness:

- Module: \`crates/master/src/startup_measurement.rs\`
- Closed record: \`StartupMeasurementRun { kind, run_id, host, image, command, sample_count, cold_ms, warm_ms, summary, evidence_path }\`
- Summary fields used by D6: \`cold_p50_ms\`, \`warm_p50_ms\`, \`delta_p50_ms\`
- Aggregator: \`compute_summary\` (pure; percentile by ceil-index method)
- Test seam: \`fake::FakeStartupRunner\`
- CLI opt-in gate (planned follow-up): \`OVERMIND_STARTUP_MEASURE=1 overmind measure-startup --samples N --image ubuntu:24.04 --command "<agent command>"\`

#103 does not collect measurements itself; it ratifies that the substrate is sufficient to drive the decision once real numbers exist.

### Operational risk analysis

Even with favorable D6 numbers, a Phase 4 warm pool carries non-trivial cost:

- Complexity: warm-pool lifecycle (pre-spawn, idle reaper, replenishment) introduces a new state machine that must reconcile with #99 \`LaneResourceLimits\` and #101 disk-pressure holds.
- Resource isolation: a pool of idle containers consumes the per-lane CPU/memory/pids/tmpfs reservations even when not running a job — D2's defaults would need to be split between pool-size and per-lane.
- Operational: stale pre-warmed containers (image drift, secret rotation, cgroupv2 setting changes) require an additional invalidation seam.
- Security: a pool that survives across jobs widens the blast radius of any privilege-escalation defect inside the container.

These risks justify deferring the decision until measurement evidence proves the latency win is worth the complexity.

### Phase 2d non-implementation

This addendum explicitly confirms: no productionized warm pool is implemented in Phase 2d. The lane runtime (\`crates/master/src/lane.rs\`) spawns one ephemeral container per stage as before; no warm pool, no pre-spawn loop, no shared container reuse. Any PR introducing pool behavior before Phase 4 must be rejected.

### Promotion path

If a future operator-driven measurement run satisfies all three D6 criteria, the next addendum to ADR-0001 should:

1. Record the measured P50/P95/delta numbers verbatim from a \`StartupMeasurementRun\` JSON.
2. Change \`Disposition: defer-to-phase-4\` to \`Disposition: promote-to-phase-4\`.
3. Reference the Phase 4 implementation issue created for the warm-pool feature.
```

### Task 3: CONTEXT.md cross-reference

Replace the trailing sentence of the `**Phase 2d Ubuntu Hardening**` term body (the one that ends `... — the eight-section PR Body shape from #88 stays byte-frozen).`) with a sentence that adds the #103 disposition. Specifically, append a new sentence BEFORE the `_Avoid_:` clause:

```
#103 amends ADR-0001 with the warm-pool feasibility disposition `defer-to-phase-4`, contingent on operator-driven `StartupMeasurementRun` evidence that #102's harness substrate now makes collectable; no productionized warm pool ships in Phase 2d.
```

### Task 4: Workspace + final checks

`cargo test -p overmind --test docs adr_0001_includes_103_warm_pool_addendum`, `cargo test --workspace --no-fail-fast`, `cargo fmt`, `cargo clippy`.

---

## Self-Review

| AC | Coverage |
| --- | --- |
| AC1 ADR records measured startup evidence used | "Criteria evaluation" + "Measurement substrate" sections |
| AC2 ADR compares cost / complexity / isolation / risk | "Operational risk analysis" section |
| AC3 ADR states defer / reject / promote | "Disposition: defer-to-phase-4" |
| AC4 ADR confirms no productionized warm pool in Phase 2d | "Phase 2d non-implementation" section |
| AC5 CONTEXT / docs reflect terminology | CONTEXT term gets the #103 disposition clause |
