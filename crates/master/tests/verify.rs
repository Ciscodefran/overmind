use overmind::verify::{
    AssertionOpts, AssertionReport, HeartbeatEvidence, NfsEvidence, RegistryEvidence,
};

fn empty_report() -> AssertionReport {
    AssertionReport {
        worker_id: "w".into(),
        round_trip_ms: 0,
        heartbeat: None,
        nfs: None,
        registry: None,
        submit_error: None,
    }
}

#[test]
fn assertion_opts_default_is_all_on() {
    let o = AssertionOpts::default();
    assert!(o.heartbeat && o.nfs && o.registry);
}

#[test]
fn assertion_opts_all_off_is_all_off() {
    let o = AssertionOpts::all_off();
    assert!(!o.heartbeat && !o.nfs && !o.registry);
}

#[test]
fn assertion_opts_job_assert_nfs_mirrors_nfs() {
    assert!(AssertionOpts { heartbeat: false, nfs: true, registry: false }.job_assert_nfs());
    assert!(!AssertionOpts { heartbeat: true, nfs: false, registry: true }.job_assert_nfs());
}

#[test]
fn passed_when_all_skipped() {
    assert!(empty_report().passed());
}

#[test]
fn passed_when_all_pass() {
    let r = AssertionReport {
        heartbeat: Some(Ok(HeartbeatEvidence { age_secs: 3, stale: false })),
        nfs: Some(Ok(NfsEvidence {
            marker_pre: "x".into(), marker_post: "x".into(), worker_stdout: "x".into(),
        })),
        registry: Some(Ok(RegistryEvidence {
            image_pulled: "r/i:t".into(), expected_prefix: "r/".into(),
        })),
        ..empty_report()
    };
    assert!(r.passed());
}

#[test]
fn passed_false_on_single_assertion_fail() {
    let r = AssertionReport {
        heartbeat: Some(Err("stale".into())),
        ..empty_report()
    };
    assert!(!r.passed());
}

#[test]
fn passed_false_on_submit_error_even_with_all_assertions_ok() {
    // D47: submit_error always fails the report, even if heartbeat
    // independently passed (the typical "broker reachable but worker
    // queue has no consumer" case).
    let r = AssertionReport {
        submit_error: Some("timeout".into()),
        heartbeat: Some(Ok(HeartbeatEvidence { age_secs: 1, stale: false })),
        nfs: Some(Err("submit failed; cannot evaluate".into())),
        registry: Some(Err("submit failed; cannot evaluate".into())),
        ..empty_report()
    };
    assert!(!r.passed());
}
