//! Phase 2d (#102) integration scenario for the measurement harness.
//! Exercises the orchestrator + summary + JSON serialization through
//! the FakeStartupRunner without touching Docker.

use overmind::startup_measurement::fake::FakeStartupRunner;
use overmind::startup_measurement::{
    compute_summary, percentile, run_harness, MeasurementKind, StartupRunnerConfig,
    STARTUP_MEASUREMENT_KIND,
};

#[test]
fn harness_yields_full_run_with_summary() {
    let cold = vec![60_000, 65_000, 70_000, 75_000, 80_000];
    let warm = vec![28_000, 30_000, 32_000, 35_000, 38_000];
    let runner = FakeStartupRunner::new(cold.clone(), warm.clone());
    let config = StartupRunnerConfig {
        run_id: "run-1".into(),
        host: "worker-01".into(),
        image: "ubuntu:24.04".into(),
        command: "true".into(),
        sample_count: 5,
    };
    let run = run_harness(&config, &runner);
    assert_eq!(run.kind, STARTUP_MEASUREMENT_KIND);
    assert_eq!(run.sample_count, 5);
    assert_eq!(run.cold_ms.len(), 5);
    assert_eq!(run.warm_ms.len(), 5);
    assert_eq!(run.cold_ms, cold);
    assert_eq!(run.warm_ms, warm);
    assert_eq!(run.summary.cold_p50_ms, percentile(&cold, 50));
    assert_eq!(run.summary.warm_p50_ms, percentile(&warm, 50));
    assert!(run.summary.delta_p50_ms > 0);
    assert_eq!(run.host, "worker-01");
    assert_eq!(run.image, "ubuntu:24.04");
}

#[test]
fn summary_matches_independent_percentile_call() {
    let cold = vec![100, 200, 300];
    let warm = vec![50, 75, 100];
    let summary = compute_summary(&cold, &warm);
    assert_eq!(summary.cold_p50_ms, percentile(&cold, 50));
    assert_eq!(summary.cold_p95_ms, percentile(&cold, 95));
    assert_eq!(summary.warm_p50_ms, percentile(&warm, 50));
    assert_eq!(summary.warm_p95_ms, percentile(&warm, 95));
    assert_eq!(
        summary.delta_p50_ms,
        (summary.cold_p50_ms as i64) - (summary.warm_p50_ms as i64)
    );
}

#[test]
fn json_evidence_is_round_trip_safe() {
    let runner = FakeStartupRunner::new(vec![100, 200], vec![50, 60]);
    let run = run_harness(
        &StartupRunnerConfig {
            run_id: "r1".into(),
            host: "h".into(),
            image: "ubuntu:24.04".into(),
            command: "true".into(),
            sample_count: 2,
        },
        &runner,
    );
    let s = serde_json::to_string_pretty(&run).expect("serialize");
    let back: overmind::startup_measurement::StartupMeasurementRun =
        serde_json::from_str(&s).expect("deserialize");
    assert_eq!(back, run);
    // Verify the JSON includes the discriminator (so #104 can pin it).
    assert!(s.contains("\"kind\": \"startup_measurement_run\""));
    assert!(s.contains("\"sample_count\": 2"));
}

#[test]
fn measurement_kind_serializes_lowercase() {
    let j = serde_json::to_string(&MeasurementKind::Cold).unwrap();
    assert_eq!(j, "\"cold\"");
}
