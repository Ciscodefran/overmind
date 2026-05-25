# Container Startup Measurement Harness (Issue #102)

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:subagent-driven-development.

**Goal:** Ship PRD §5 opt-in cold/warm container startup measurement: closed `StartupMeasurementRun` + `MeasurementSummary` records, pure aggregator + JSON renderer, a `StartupRunner` seam for tests, and a CLI subcommand `overmind measure-startup` gated by `OVERMIND_STARTUP_MEASURE=1`. The harness never alters lane dispatch.

**Architecture:** New `crates/master/src/startup_measurement.rs` owns the closed data shapes, the pure `compute_summary` + `render_human` + `to_json` helpers, a `StartupRunner` trait for "run one container and return wall-clock startup ms" (real impl shells out via bollard; fake impl returns scripted timings for tests), and the orchestrator `run_harness(config, runner) -> StartupMeasurementRun`. The CLI subcommand `measure-startup` is a thin wrapper in `crates/master/src/main.rs` that env-gates on `OVERMIND_STARTUP_MEASURE=1`, parses args (--samples, --image, --command, --evidence-path), and writes the JSON evidence + prints the human summary.

**Tech Stack:** Rust, serde, percentile aggregation (`(p * n).ceil()` index method), clap for the subcommand (consistent with existing CLI conventions).

---

## File Structure

**Create:**
- `crates/master/src/startup_measurement.rs` — types + pure helpers + orchestrator + tests
- `crates/master/tests/startup_measurement_integration.rs` — integration scenario through `FakeStartupRunner`

**Modify:**
- `crates/master/src/lib.rs` — `pub mod startup_measurement;`
- `crates/master/src/main.rs` — add `measure-startup` subcommand (gated by `OVERMIND_STARTUP_MEASURE=1`); on activation, run the harness with `BollardStartupRunner` (production impl) and print JSON to stdout + the human summary to stderr
- `crates/master/tests/docs.rs` — docs-guard pinning PRD §5 anchors to module symbols

**Locked names:**
- `MeasurementKind { Cold, Warm }` (closed; wire `cold`/`warm`)
- `StartupMeasurementRun { run_id, host, image, command, sample_count, cold_ms: Vec<u64>, warm_ms: Vec<u64>, summary: MeasurementSummary, evidence_path }`
- `MeasurementSummary { cold_p50_ms, cold_p95_ms, warm_p50_ms, warm_p95_ms, delta_p50_ms: i64 }`
- `StartupRunnerConfig { run_id, host, image, command, sample_count }`
- `trait StartupRunner { fn measure(&self, kind: MeasurementKind) -> u64; }` (returns ms)
- `compute_summary(cold_ms, warm_ms) -> MeasurementSummary` (pure)
- `run_harness(config, runner) -> StartupMeasurementRun` (deterministic; calls runner `2 * sample_count` times)
- `render_human(run) -> String` (PRD-compliant table-y summary)
- `STARTUP_MEASUREMENT_KIND: &str = "startup_measurement_run"`

---

### Task 1: Docs guard test pinning PRD §5 to module symbols

Append to `crates/master/tests/docs.rs`:

```rust
#[test]
fn phase_2d_prd_section_5_names_102_module_symbols() {
    let s = std::fs::read_to_string(
        "../../docs/superpowers/specs/2026-05-25-phase-2d-ubuntu-hardening.md",
    )
    .expect("PRD readable");
    let start = s
        .find("## §5 Container Startup Measurement")
        .expect("PRD §5 heading must exist");
    let rest = &s[start..];
    let end_offset = rest[1..]
        .find("\n## §")
        .map(|i| i + 1)
        .unwrap_or(rest.len());
    let section = &rest[..end_offset];
    for anchor in [
        "StartupMeasurementRun",
        "MeasurementSummary",
        "MeasurementKind",
        "Cold",
        "Warm",
        "sample_count",
        "cold_p50_ms",
        "warm_p50_ms",
        "delta_p50_ms",
        "OVERMIND_STARTUP_MEASURE",
    ] {
        assert!(
            section.contains(anchor),
            "PRD §5 must name {anchor:?}; section:\n{section}"
        );
    }
}
```

### Task 2: Module skeleton + closed types + Default impl on Summary

Create `crates/master/src/startup_measurement.rs` with the closed types + serde + `Default`.

### Task 3: Pure `compute_summary`

Algorithm:
- `p50_index(n) = ((50 * n).max(1) - 1) / 100` after sort ASC (so p50 of `[100]` is 100, p50 of `[100, 200]` is 100, p50 of `[100, 200, 300]` is 200).
- `p95_index(n) = ((95 * n).max(1) - 1) / 100`
- `delta_p50_ms = cold_p50 - warm_p50` (i64)
- Empty input: zeros (the caller is responsible for non-empty samples).

Unit tests cover small distributions (1, 2, 3, 5, 10 samples), zero-sample edge case, and delta with warm > cold.

### Task 4: `StartupRunner` trait + FakeStartupRunner

```rust
pub trait StartupRunner {
    fn measure(&self, kind: MeasurementKind) -> u64;
}

pub struct FakeStartupRunner {
    pub cold_values: std::cell::RefCell<Vec<u64>>,
    pub warm_values: std::cell::RefCell<Vec<u64>>,
}
```

Sequence-driven. Exposed publicly (not `#[cfg(test)]`) so downstream slice integration tests (`#104` acceptance smoke) can reuse.

### Task 5: `run_harness`

- Validates `sample_count >= 1` (panics-equivalent — returns a zero-sample run if zero).
- For `i in 0..sample_count`: `cold_ms.push(runner.measure(Cold))`.
- For `i in 0..sample_count`: `warm_ms.push(runner.measure(Warm))`.
- Calls `compute_summary`.
- Fills `host`, `image`, `command`, `sample_count`, `run_id` from config; leaves `evidence_path` empty (CLI fills it).

Unit tests verify: ordering of calls (cold before warm); summary populated; deterministic with fake runner.

### Task 6: `render_human` + JSON round-trip

`render_human` prints a fixed-shape multiline summary (host, image, command, samples, p50/p95 cold + warm, delta). Unit tests assert key labels + numeric values appear; JSON test asserts round-trip via serde.

### Task 7: CLI subcommand `measure-startup`

Add to `main.rs`:
- New `MeasureStartup { samples: u32, image: String, command: String, evidence_path: Option<PathBuf> }` clap subcommand.
- On invocation, check `OVERMIND_STARTUP_MEASURE` env: if not `"1"`, print error and exit with non-zero code.
- Otherwise: build `BollardStartupRunner` (calls bollard's container create + start + wait, times wall-clock), run harness, print JSON to stdout, write JSON to `evidence_path` if provided, print human summary to stderr.

`BollardStartupRunner` is a thin impl inside `startup_measurement.rs`; it uses `tokio::time::Instant` around `LaneContainer::run_in_ubuntu_with_limits(stage_id="measure", command, None)` — `None` limits to keep the harness OUT of #99's hardened path (otherwise the inspect+remove adds overhead).

Integration test for the CLI is opt-in (gated like the existing docker tests).

### Task 8: Integration test through `FakeStartupRunner`

`crates/master/tests/startup_measurement_integration.rs`:
- Build a `FakeStartupRunner` with 5 cold + 5 warm samples.
- Run `run_harness`.
- Assert `cold_ms.len() == 5`, `warm_ms.len() == 5`, `summary.delta_p50_ms > 0` (since cold > warm in the seeded data).
- Assert JSON round-trip + the `host` field is non-empty (`hostname` fallback).

### Task 9: Workspace + clippy + fmt + final review

---

## Self-Review

| AC | Coverage |
| --- | --- |
| AC1 cold + warm timings on Ubuntu | `run_harness` calls runner 2*N times; `MeasurementKind { Cold, Warm }` |
| AC2 human + JSON output | `render_human` + serde JSON via `to_json` (or `serde_json::to_string_pretty`) |
| AC3 context includes image / worker / command / sample_count / distribution | `StartupMeasurementRun` carries all of these |
| AC4 opt-in, no lane dispatch impact | CLI subcommand gated by `OVERMIND_STARTUP_MEASURE=1`; library APIs are pure |
| AC5 schema + measurement-flow tests without production infra | Task 1 docs guard + Tasks 3-6 unit tests + Task 8 integration via FakeStartupRunner |
