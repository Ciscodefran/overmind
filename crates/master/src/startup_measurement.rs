//! Phase 2d (#102) container startup measurement harness.
//!
//! PRD: `docs/superpowers/specs/2026-05-25-phase-2d-ubuntu-hardening.md` §5
//! ADR: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md` D5
//!
//! Opt-in harness producing a closed `StartupMeasurementRun` record
//! that #103's HITL decision pass consumes to evaluate the warm-pool
//! feasibility criteria in ADR-0001 D6. The harness NEVER alters lane
//! dispatch — it is consumed only by the `measure-startup` CLI
//! subcommand (gated by `OVERMIND_STARTUP_MEASURE=1`) and the
//! integration tests below.

use serde::{Deserialize, Serialize};

/// Closed kind discriminator for one measured sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MeasurementKind {
    Cold,
    Warm,
}

pub const STARTUP_MEASUREMENT_KIND: &str = "startup_measurement_run";

/// Aggregated summary across the per-sample timings.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MeasurementSummary {
    pub cold_p50_ms: u64,
    pub cold_p95_ms: u64,
    pub warm_p50_ms: u64,
    pub warm_p95_ms: u64,
    /// `cold_p50_ms - warm_p50_ms` as `i64`; can be negative when the
    /// warm path is unexpectedly slower than the cold path.
    pub delta_p50_ms: i64,
}

/// Closed shape for one measurement run, persisted as the JSON
/// evidence under `.overmind/evidence/startup_measurement_run/<run_id>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartupMeasurementRun {
    /// Closed wire-string discriminator; always
    /// `"startup_measurement_run"` (see `STARTUP_MEASUREMENT_KIND`).
    /// `String` rather than `&'static str` so the record round-trips
    /// through serde's owned deserializer.
    pub kind: String,
    pub run_id: String,
    pub host: String,
    pub image: String,
    pub command: String,
    pub sample_count: u32,
    pub cold_ms: Vec<u64>,
    pub warm_ms: Vec<u64>,
    pub summary: MeasurementSummary,
    pub evidence_path: String,
}

/// Inputs for one harness invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupRunnerConfig {
    pub run_id: String,
    pub host: String,
    pub image: String,
    pub command: String,
    pub sample_count: u32,
}

/// Time-measurement seam. Production wires a `BollardStartupRunner`
/// that wall-clocks one `LaneContainer::run_in_ubuntu_with_limits(...,
/// None)` (the `None` opts out of #99's hardened path so the harness
/// measures the pre-#99 baseline). Tests use `FakeStartupRunner`.
pub trait StartupRunner {
    /// Measure one sample of `kind` and return wall-clock milliseconds.
    fn measure(&self, kind: MeasurementKind) -> u64;
}

/// Pure aggregator: percentile via the "ceil-index" method (PRD §5
/// doesn't pin a method; we use a documented index formula that gives
/// stable round numbers for small N).
///
/// For `samples` sorted ASC and `p ∈ [0, 100]`:
/// `idx = ((p * N + 99) / 100).saturating_sub(1).min(N-1)`
/// equivalent to `ceil(p * N / 100) - 1`, clamped to `[0, N-1]`.
///
/// Empty input returns 0 (caller responsibility to guard).
pub fn percentile(samples: &[u64], p: u32) -> u64 {
    if samples.is_empty() {
        return 0;
    }
    let mut sorted: Vec<u64> = samples.to_vec();
    sorted.sort_unstable();
    let n = sorted.len() as u64;
    // Clamp p to [0, 100] defensively; callers may pass any u32.
    let p = (p as u64).min(100);
    // ceil(p * n / 100) - 1, clamped.
    let raw = (p * n).div_ceil(100);
    let idx = raw.saturating_sub(1).min(n - 1) as usize;
    sorted[idx]
}

/// Pure: compute the `MeasurementSummary` from cold + warm samples.
pub fn compute_summary(cold_ms: &[u64], warm_ms: &[u64]) -> MeasurementSummary {
    let cold_p50 = percentile(cold_ms, 50);
    let cold_p95 = percentile(cold_ms, 95);
    let warm_p50 = percentile(warm_ms, 50);
    let warm_p95 = percentile(warm_ms, 95);
    // Saturating cast from u64 to i64 — container timings >> i64::MAX
    // is impossible in practice but the type bound is explicit.
    let cold_p50_i = i64::try_from(cold_p50).unwrap_or(i64::MAX);
    let warm_p50_i = i64::try_from(warm_p50).unwrap_or(i64::MAX);
    let delta_p50 = cold_p50_i.saturating_sub(warm_p50_i);
    MeasurementSummary {
        cold_p50_ms: cold_p50,
        cold_p95_ms: cold_p95,
        warm_p50_ms: warm_p50,
        warm_p95_ms: warm_p95,
        delta_p50_ms: delta_p50,
    }
}

/// Orchestrator: call the runner `2 * sample_count` times (cold then
/// warm), aggregate, and return the closed record. Caller fills
/// `evidence_path` after persisting the JSON.
pub fn run_harness(
    config: &StartupRunnerConfig,
    runner: &dyn StartupRunner,
) -> StartupMeasurementRun {
    // Promote 0 to 1 so the harness always returns at least one
    // sample per kind. The returned `sample_count` matches the
    // ACTUAL number of samples taken, not the (possibly zero) config
    // input — operators read this field to check distribution size.
    let n = config.sample_count.max(1) as usize;
    let mut cold_ms = Vec::with_capacity(n);
    for _ in 0..n {
        cold_ms.push(runner.measure(MeasurementKind::Cold));
    }
    let mut warm_ms = Vec::with_capacity(n);
    for _ in 0..n {
        warm_ms.push(runner.measure(MeasurementKind::Warm));
    }
    let summary = compute_summary(&cold_ms, &warm_ms);
    StartupMeasurementRun {
        kind: STARTUP_MEASUREMENT_KIND.to_string(),
        run_id: config.run_id.clone(),
        host: config.host.clone(),
        image: config.image.clone(),
        command: config.command.clone(),
        sample_count: n as u32,
        cold_ms,
        warm_ms,
        summary,
        evidence_path: String::new(),
    }
}

/// Multi-line human-readable summary (stderr-bound).
pub fn render_human(run: &StartupMeasurementRun) -> String {
    use std::fmt::Write as _;
    let mut s = String::new();
    let _ = writeln!(s, "Startup measurement run");
    let _ = writeln!(s, "  run_id: {}", run.run_id);
    let _ = writeln!(s, "  host:   {}", run.host);
    let _ = writeln!(s, "  image:  {}", run.image);
    let _ = writeln!(s, "  command: {}", run.command);
    let _ = writeln!(s, "  samples: {}", run.sample_count);
    let _ = writeln!(
        s,
        "  cold:    p50={}ms  p95={}ms",
        run.summary.cold_p50_ms, run.summary.cold_p95_ms
    );
    let _ = writeln!(
        s,
        "  warm:    p50={}ms  p95={}ms",
        run.summary.warm_p50_ms, run.summary.warm_p95_ms
    );
    let _ = writeln!(
        s,
        "  delta_p50: {}ms (cold_p50 - warm_p50)",
        run.summary.delta_p50_ms
    );
    s
}

/// Sequence-driven fake. Exposed publicly so #103's decision pass +
/// #104's acceptance smoke can reuse without re-defining.
pub mod fake {
    use super::*;
    use std::cell::RefCell;

    pub struct FakeStartupRunner {
        pub cold_values: RefCell<Vec<u64>>,
        pub warm_values: RefCell<Vec<u64>>,
    }

    impl FakeStartupRunner {
        pub fn new(cold: Vec<u64>, warm: Vec<u64>) -> Self {
            Self {
                cold_values: RefCell::new(cold),
                warm_values: RefCell::new(warm),
            }
        }
    }

    impl StartupRunner for FakeStartupRunner {
        fn measure(&self, kind: MeasurementKind) -> u64 {
            let cell = match kind {
                MeasurementKind::Cold => &self.cold_values,
                MeasurementKind::Warm => &self.warm_values,
            };
            let mut v = cell.borrow_mut();
            if v.is_empty() {
                0
            } else {
                v.remove(0)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::*;
    use super::*;

    #[test]
    fn percentile_single_sample_returns_sample() {
        assert_eq!(percentile(&[100], 50), 100);
        assert_eq!(percentile(&[100], 95), 100);
    }

    #[test]
    fn percentile_p50_of_three_samples_is_middle() {
        assert_eq!(percentile(&[100, 200, 300], 50), 200);
    }

    #[test]
    fn percentile_handles_unsorted_input() {
        assert_eq!(percentile(&[300, 100, 200], 50), 200);
    }

    #[test]
    fn percentile_empty_input_is_zero() {
        assert_eq!(percentile(&[], 50), 0);
    }

    #[test]
    fn percentile_p95_picks_top_of_distribution() {
        let s: Vec<u64> = (1..=100).collect();
        // ceil(95 * 100 / 100) - 1 = 94 → sorted[94] = 95.
        assert_eq!(percentile(&s, 95), 95);
    }

    #[test]
    fn compute_summary_delta_when_cold_slower() {
        let sum = compute_summary(&[60_000, 65_000, 70_000], &[30_000, 32_000, 34_000]);
        assert_eq!(sum.cold_p50_ms, 65_000);
        assert_eq!(sum.warm_p50_ms, 32_000);
        assert_eq!(sum.delta_p50_ms, 33_000);
    }

    #[test]
    fn compute_summary_delta_negative_when_warm_slower() {
        let sum = compute_summary(&[1_000], &[5_000]);
        assert_eq!(sum.delta_p50_ms, -4_000);
    }

    #[test]
    fn run_harness_orders_cold_then_warm() {
        let runner = FakeStartupRunner::new(vec![100, 200], vec![10, 20]);
        let config = StartupRunnerConfig {
            run_id: "r1".into(),
            host: "h".into(),
            image: "ubuntu:24.04".into(),
            command: "true".into(),
            sample_count: 2,
        };
        let run = run_harness(&config, &runner);
        assert_eq!(run.cold_ms, vec![100, 200]);
        assert_eq!(run.warm_ms, vec![10, 20]);
        assert_eq!(run.sample_count, 2);
        assert_eq!(run.kind, STARTUP_MEASUREMENT_KIND);
    }

    #[test]
    fn run_harness_zero_sample_count_uses_one() {
        let runner = FakeStartupRunner::new(vec![42], vec![7]);
        let config = StartupRunnerConfig {
            run_id: "r1".into(),
            host: "h".into(),
            image: "ubuntu:24.04".into(),
            command: "true".into(),
            sample_count: 0,
        };
        let run = run_harness(&config, &runner);
        assert_eq!(run.cold_ms.len(), 1);
        assert_eq!(run.warm_ms.len(), 1);
        // sample_count reflects the ACTUAL samples taken (gemini G3
        // disposition), so 0 promotes to 1 in the returned record.
        assert_eq!(run.sample_count, 1);
    }

    #[test]
    fn percentile_clamps_p_above_100() {
        // p > 100 must clamp to the top of the distribution rather
        // than panic or wrap (gemini G1 disposition).
        let s = vec![10, 20, 30];
        assert_eq!(percentile(&s, 200), 30);
        assert_eq!(percentile(&s, u32::MAX), 30);
    }

    #[test]
    fn render_human_includes_key_labels_and_numbers() {
        let runner = FakeStartupRunner::new(vec![100], vec![50]);
        let run = run_harness(
            &StartupRunnerConfig {
                run_id: "r1".into(),
                host: "host-a".into(),
                image: "ubuntu:24.04".into(),
                command: "true".into(),
                sample_count: 1,
            },
            &runner,
        );
        let s = render_human(&run);
        assert!(s.contains("host-a"));
        assert!(s.contains("ubuntu:24.04"));
        assert!(s.contains("cold:"));
        assert!(s.contains("warm:"));
        assert!(s.contains("delta_p50: 50ms"));
    }

    #[test]
    fn run_serializes_with_lowercase_kind() {
        let runner = FakeStartupRunner::new(vec![100], vec![50]);
        let run = run_harness(
            &StartupRunnerConfig {
                run_id: "r1".into(),
                host: "h".into(),
                image: "i".into(),
                command: "c".into(),
                sample_count: 1,
            },
            &runner,
        );
        let j = serde_json::to_value(&run).unwrap();
        assert_eq!(j["kind"], "startup_measurement_run");
        assert_eq!(j["sample_count"], 1);
        assert_eq!(j["summary"]["cold_p50_ms"], 100);
        assert_eq!(j["summary"]["warm_p50_ms"], 50);
        assert_eq!(j["summary"]["delta_p50_ms"], 50);
    }

    #[test]
    fn json_round_trips() {
        let runner = FakeStartupRunner::new(vec![100], vec![50]);
        let run = run_harness(
            &StartupRunnerConfig {
                run_id: "r1".into(),
                host: "h".into(),
                image: "i".into(),
                command: "c".into(),
                sample_count: 1,
            },
            &runner,
        );
        let s = serde_json::to_string(&run).unwrap();
        let back: StartupMeasurementRun = serde_json::from_str(&s).unwrap();
        assert_eq!(back, run);
    }

    #[test]
    fn measurement_kind_serializes_lowercase() {
        let j = serde_json::to_string(&MeasurementKind::Cold).unwrap();
        assert_eq!(j, "\"cold\"");
        let j = serde_json::to_string(&MeasurementKind::Warm).unwrap();
        assert_eq!(j, "\"warm\"");
    }
}
