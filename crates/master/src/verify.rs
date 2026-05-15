//! Phase 1 exit verification — see
//! `docs/superpowers/specs/2026-05-15-phase-1-slice-8-exit-verification.md`.
//!
//! `submit_with_assertions` wraps the slice-2/5 AMQP round trip with
//! three default-on Phase 1 assertions (heartbeat freshness, NFS
//! marker triple-compare, docker_registry prefix). `verify_phase_1`
//! aggregates the per-worker results into the formal "Phase 1 done"
//! exit code.

use serde::Serialize;

use crate::config::MasterConfig;
use crate::state::{StateStore, StoreError};

/// Operator-controlled toggles for the three Phase 1 assertions.
/// Default: all on (Phase 1 exit criterion).
#[derive(Debug, Clone, Copy)]
pub struct AssertionOpts {
    pub heartbeat: bool,
    pub nfs: bool,
    pub registry: bool,
}

impl Default for AssertionOpts {
    fn default() -> Self {
        Self {
            heartbeat: true,
            nfs: true,
            registry: true,
        }
    }
}

impl AssertionOpts {
    /// Slice-2 wire-parity preset: every assertion off. Used by tests
    /// that exercise the original tracer flow under the new CLI flags.
    pub fn all_off() -> Self {
        Self {
            heartbeat: false,
            nfs: false,
            registry: false,
        }
    }

    /// True iff `Job.assert_nfs` should be set on the dispatched job.
    /// Drives the cmd selection in `submit::select_cmd` (slice 5).
    pub fn job_assert_nfs(&self) -> bool {
        self.nfs
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AssertionReport {
    pub worker_id: String,
    pub round_trip_ms: u128,
    /// Each Option is None when the assertion was skipped, Some(Ok(_))
    /// when it passed, Some(Err(_)) when it failed.
    pub heartbeat: Option<Result<HeartbeatEvidence, String>>,
    pub nfs: Option<Result<NfsEvidence, String>>,
    pub registry: Option<Result<RegistryEvidence, String>>,
    /// Captures the case where the AMQP submit itself never completed
    /// (timeout, unroutable, reply parse error). When Some, NFS and
    /// registry are populated as Err("submit failed; cannot evaluate")
    /// per D47; heartbeat still runs (it's an independent DB read).
    pub submit_error: Option<String>,
}

impl AssertionReport {
    pub fn passed(&self) -> bool {
        if self.submit_error.is_some() {
            return false;
        }
        fn ok<T>(r: &Option<Result<T, String>>) -> bool {
            matches!(r, None | Some(Ok(_)))
        }
        ok(&self.heartbeat) && ok(&self.nfs) && ok(&self.registry)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct HeartbeatEvidence {
    pub age_secs: i64,
    pub stale: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct NfsEvidence {
    pub marker_pre: String,
    pub marker_post: String,
    pub worker_stdout: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RegistryEvidence {
    pub image_pulled: String,
    pub expected_prefix: String,
}

/// D14: validate that `worker_id` is present in `cfg.workers[]` AND
/// enabled. On failure, prints the operator-facing error to stderr and
/// returns the ExitCode the CLI must propagate (always exit 2 — usage/
/// config error class, distinct from runtime/assertion failures).
///
/// Both `main.rs::run_submit_test_job` (single worker) and `verify_phase_1`
/// (per-id loop) call this — single source of truth for the
/// unknown/disabled stderr wording.
pub fn validate_worker_enabled(
    cfg: &MasterConfig,
    worker_id: &str,
    config_path: &std::path::Path,
) -> Result<(), std::process::ExitCode> {
    match cfg.find_worker(worker_id) {
        None => {
            eprintln!(
                "error: unknown worker-id '{worker_id}' in {}",
                config_path.display()
            );
            Err(std::process::ExitCode::from(2))
        }
        Some(w) if !w.enabled => {
            eprintln!(
                "error: worker '{worker_id}' is disabled in {}",
                config_path.display()
            );
            Err(std::process::ExitCode::from(2))
        }
        Some(_) => Ok(()),
    }
}

/// Open the state DB read-only, look up the row for `worker_id`, and
/// classify it as fresh / aged / stale-flagged / missing. The
/// "missing DB" case is reported as a distinct operator-setup error
/// (separate from the runtime-health classes) so the verifier can
/// nudge the operator to start the master daemon first.
///
/// Clock skew: the master's `chrono::Utc::now()` may be behind the
/// worker that wrote `last_seen_at`. We clamp negative ages to 0 so
/// a clock-skewed worker never trips a false-positive failure.
pub async fn check_heartbeat(
    cfg: &MasterConfig,
    worker_id: &str,
    threshold_secs: u64,
) -> Result<HeartbeatEvidence, String> {
    let store = match StateStore::open_read_only(&cfg.master.database_url).await {
        Ok(s) => s,
        Err(StoreError::Missing { path }) => {
            return Err(format!(
                "state DB {} does not exist — has 'overmind master' run yet?",
                path.display()
            ));
        }
        Err(StoreError::Other(e)) => return Err(format!("opening state DB: {e:#}")),
    };
    let row = match store.find_worker(worker_id).await {
        Ok(Some(r)) => r,
        Ok(None) => return Err(format!("no row for worker '{worker_id}' in state.db")),
        Err(e) => return Err(format!("reading state DB: {e:#}")),
    };
    let parsed = chrono::DateTime::parse_from_rfc3339(&row.last_seen_at)
        .map_err(|e| format!("parsing last_seen_at: {e}"))?
        .with_timezone(&chrono::Utc);
    let age = chrono::Utc::now()
        .signed_duration_since(parsed)
        .num_seconds()
        .max(0);
    if row.stale {
        return Err(format!("last_seen_at = {age}s ago, stale flag set"));
    }
    if age > threshold_secs as i64 {
        return Err(format!(
            "last_seen_at = {age}s ago, > {threshold_secs}s threshold"
        ));
    }
    Ok(HeartbeatEvidence {
        age_secs: age,
        stale: false,
    })
}

use crate::protocol::JobResult;

/// Short, char-boundary-safe truncation for error messages. 60 chars is
/// plenty for the typical marker shape "overmind-master-<unix-ts>".
fn short(s: &str) -> String {
    const N: usize = 60;
    if s.chars().count() <= N {
        return s.to_string();
    }
    let cut: String = s.chars().take(N).collect();
    format!("{cut}…")
}

/// Slice 8 NFS triple-compare: verify the marker the master saw
/// pre-dispatch equals the worker's stdout AND equals the marker the
/// master sees post-completion. Catches mid-flight marker edits
/// deterministically regardless of NFS cache state on the worker.
pub fn check_nfs(
    cfg: &MasterConfig,
    marker_pre: String,
    result: &JobResult,
) -> Result<NfsEvidence, String> {
    let marker_post = crate::nfs::read_local_marker(cfg)
        .map_err(|e| format!("reading post-completion marker: {e}"))?;
    let worker_stdout = result
        .tracer_stdout
        .clone()
        .ok_or_else(|| "worker did not return tracer_stdout".to_string())?;

    let pre = marker_pre.trim();
    let post = marker_post.trim();
    let got = worker_stdout.trim();

    if pre != got {
        return Err(format!(
            "worker stdout mismatch (pre={} worker={})",
            short(pre),
            short(got)
        ));
    }
    if pre != post {
        return Err(format!(
            "marker changed mid-flight (pre={} post={})",
            short(pre),
            short(post)
        ));
    }
    Ok(NfsEvidence {
        marker_pre: pre.to_string(),
        marker_post: post.to_string(),
        worker_stdout: got.to_string(),
    })
}

/// Slice 8 registry assertion: confirm the image the worker echoed back
/// is from the master's configured private registry. Compares
/// `result.image_pulled` against `format!("{docker_registry}/")` (with
/// trailing slash — D3, prevents `r:5000` from prefix-matching
/// `r:5000abc/...`).
pub fn check_registry(
    docker_registry: &str,
    result: &JobResult,
) -> Result<RegistryEvidence, String> {
    let image_pulled = result.image_pulled.clone().ok_or_else(|| {
        "worker did not return image_pulled (worker binary predates slice 8)".to_string()
    })?;
    let expected_prefix = format!("{docker_registry}/");
    if !image_pulled.starts_with(&expected_prefix) {
        return Err(format!(
            "image_pulled = {image_pulled}, expected prefix {expected_prefix}"
        ));
    }
    Ok(RegistryEvidence {
        image_pulled,
        expected_prefix,
    })
}

/// D8 slice-2 wire parity: translate a worker-returned `JobResult` into
/// either Ok(()) (the job ran cleanly: status=Success, exit_code=Some(0))
/// or Err(<operator-facing reason>) for any other outcome (non-zero exit,
/// status=Failure with an error message, status=Expired, missing
/// exit_code on Success).
///
/// `submit_with_assertions` calls this AFTER receiving the JobResult and
/// folds Err into `submit_error` so the report fails even when every
/// assertion was opted out — restoring the slice-2 contract that a
/// non-zero worker exit produces a non-zero CLI exit.
pub fn interpret_job_result(result: &crate::protocol::JobResult) -> Result<(), String> {
    use crate::protocol::JobStatus;
    match result.status {
        JobStatus::Success => match result.exit_code {
            Some(0) => Ok(()),
            Some(n) => Err(format!("worker exit code {n}")),
            None => Err("worker success reply missing exit_code".into()),
        },
        JobStatus::Failure => Err(format!(
            "worker reported failure: {}",
            result.error.as_deref().unwrap_or("<no error>")
        )),
        JobStatus::Expired => Err("worker reported job expired".into()),
    }
}

/// Test-only image override (D46). When set + non-empty, overrides
/// `Job.image` for the assertion-aware submit path. cfg.master.docker_registry
/// is NOT touched, so the registry assertion still computes its expected
/// prefix from cfg — making mismatch tests deterministic.
const TEST_IMAGE_ENV: &str = "OVERMIND_TEST_IMAGE";

/// Run the AMQP round trip plus the three Phase 1 assertions for a single
/// worker. Caller is responsible for validating that `worker_id` exists in
/// `cfg.workers[]` and is enabled — see D14 + the wrappers in `main.rs`
/// / `verify_phase_1`.
///
/// Per D47 the heartbeat assertion runs regardless of the submit outcome
/// (it's an independent DB read). NFS and registry assertions require a
/// JobResult and surface "cannot evaluate" Err when submit failed.
pub async fn submit_with_assertions(
    cfg: &MasterConfig,
    worker_id: &str,
    opts: AssertionOpts,
) -> AssertionReport {
    debug_assert!(
        cfg.find_worker(worker_id)
            .map(|w| w.enabled)
            .unwrap_or(false),
        "submit_with_assertions called with unvalidated worker_id '{worker_id}' — \
         CLI wrappers must call cfg.find_worker first (D14)"
    );

    let threshold_secs = cfg
        .master
        .heartbeat
        .as_ref()
        .map(|h| h.stale_threshold_seconds)
        .unwrap_or(30);

    // 1. Pre-dispatch marker read.
    let marker_pre = if opts.nfs {
        match crate::nfs::read_local_marker(cfg) {
            Ok(s) => Some(s),
            Err(e) => {
                // NFS-side problem on the master — abort submit, but
                // still report heartbeat (independent invariant).
                let heartbeat = if opts.heartbeat {
                    Some(check_heartbeat(cfg, worker_id, threshold_secs).await)
                } else {
                    None
                };
                return AssertionReport {
                    worker_id: worker_id.to_string(),
                    round_trip_ms: 0,
                    heartbeat,
                    nfs: Some(Err(format!("pre-dispatch marker read failed: {e}"))),
                    registry: Some(Err("submit not attempted (NFS pre-dispatch failed)".into())),
                    submit_error: Some(format!("aborted before submit: {e}")),
                };
            }
        }
    } else {
        None
    };

    // 2. Image resolution (D46).
    let image = std::env::var(TEST_IMAGE_ENV)
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| crate::submit::default_image(cfg));

    // 3. AMQP round trip.
    let start = std::time::Instant::now();
    let raw = crate::submit::submit_test_job_inner_raw(
        worker_id,
        &cfg.master.rabbitmq_url,
        &image,
        opts.job_assert_nfs(),
    )
    .await;
    let round_trip_ms = start.elapsed().as_millis();

    // 4. Heartbeat — runs unconditionally regardless of submit (D47).
    let heartbeat = if opts.heartbeat {
        Some(check_heartbeat(cfg, worker_id, threshold_secs).await)
    } else {
        None
    };

    // 5. Branch on submit outcome. D8: a parseable JobResult that
    // reports status=Failure / Expired / non-zero exit_code is still a
    // failed submit from the operator's perspective — fold the
    // interpretation into submit_error so the report fails even when
    // every assertion is opted out (slice-2 wire parity).
    let (result, submit_error) = match raw {
        Ok(r) => {
            let job_err = interpret_job_result(&r).err();
            (Some(r), job_err)
        }
        Err(e) => (None, Some(format!("{e:#}"))),
    };

    // 6. NFS assertion.
    let nfs = match (opts.nfs, &result) {
        (true, Some(r)) => Some(check_nfs(
            cfg,
            marker_pre.expect("opts.nfs ⇒ marker_pre is Some"),
            r,
        )),
        (true, None) => Some(Err("submit failed; cannot evaluate".into())),
        (false, _) => None,
    };

    // 7. Registry assertion.
    let registry = match (opts.registry, &result) {
        (true, Some(r)) => Some(check_registry(&cfg.master.docker_registry, r)),
        (true, None) => Some(Err("submit failed; cannot evaluate".into())),
        (false, _) => None,
    };

    AssertionReport {
        worker_id: worker_id.to_string(),
        round_trip_ms,
        heartbeat,
        nfs,
        registry,
        submit_error,
    }
}

use std::fmt::Write as _;

/// Render a single `AssertionReport` to a multi-line String.
///
/// On success: a single-line `OK worker=<id> round_trip=<N>ms` followed by
/// one space-prefixed `<channel>=<value>` pair per assertion (skipped
/// assertions render as `<channel>=skip`). The registry value trims the
/// trailing `/` from `expected_prefix` (D12).
///
/// On failure: a `FAIL worker=<id>\n` lead followed by one indented
/// `  <channel>: <evidence>` line per failing channel. Order is submit,
/// heartbeat, nfs, registry (D13).
pub fn render_one_to_string(r: &AssertionReport) -> String {
    let mut out = String::new();
    if r.passed() {
        let _ = write!(
            out,
            "OK worker={} round_trip={}ms",
            r.worker_id, r.round_trip_ms
        );
        let hb = match &r.heartbeat {
            Some(Ok(e)) => format!(" heartbeat_age={}s", e.age_secs),
            Some(Err(_)) => unreachable!("passed() implies no Err"),
            None => " heartbeat=skip".to_string(),
        };
        let nfs = match &r.nfs {
            Some(Ok(_)) => " nfs_marker=match".to_string(),
            Some(Err(_)) => unreachable!("passed() implies no Err"),
            None => " nfs_marker=skip".to_string(),
        };
        let reg = match &r.registry {
            Some(Ok(e)) => format!(" registry={}", e.expected_prefix.trim_end_matches('/')),
            Some(Err(_)) => unreachable!("passed() implies no Err"),
            None => " registry=skip".to_string(),
        };
        out.push_str(&hb);
        out.push_str(&nfs);
        out.push_str(&reg);
    } else {
        let _ = writeln!(out, "FAIL worker={}", r.worker_id);
        if let Some(e) = &r.submit_error {
            let _ = writeln!(out, "  submit: {e}");
        }
        if let Some(Err(e)) = &r.heartbeat {
            let _ = writeln!(out, "  --assert-heartbeat: {e}");
        }
        if let Some(Err(e)) = &r.nfs {
            let _ = writeln!(out, "  --assert-nfs: {e}");
        }
        if let Some(Err(e)) = &r.registry {
            let _ = writeln!(out, "  --assert-registry: {e}");
        }
    }
    out
}

/// Print `render_one_to_string(r)` to stdout.
pub fn render_one(r: &AssertionReport) {
    println!("{}", render_one_to_string(r));
}

/// Render the aggregate readiness line for a slice of `AssertionReport`s.
///
/// All pass: `Phase 1 readiness: <P>/<N> workers OK`.
/// Partial fail: `Phase 1 readiness: <P>/<N> workers OK; failed: <id>(<reasons>)[,...]`
/// where `<reasons>` is a comma-joined subset of `{submit, heartbeat, nfs,
/// registry}` in that order (D33).
pub fn render_aggregate_to_string(reports: &[AssertionReport]) -> String {
    let total = reports.len();
    let passed = reports.iter().filter(|r| r.passed()).count();
    if passed == total {
        return format!("Phase 1 readiness: {passed}/{total} workers OK");
    }
    let mut failed_summary = String::new();
    for r in reports.iter().filter(|r| !r.passed()) {
        let mut reasons: Vec<&str> = Vec::new();
        if r.submit_error.is_some() {
            reasons.push("submit");
        }
        if matches!(r.heartbeat, Some(Err(_))) {
            reasons.push("heartbeat");
        }
        if matches!(r.nfs, Some(Err(_))) {
            reasons.push("nfs");
        }
        if matches!(r.registry, Some(Err(_))) {
            reasons.push("registry");
        }
        if !failed_summary.is_empty() {
            failed_summary.push(',');
        }
        let _ = write!(failed_summary, "{}({})", r.worker_id, reasons.join(","));
    }
    format!("Phase 1 readiness: {passed}/{total} workers OK; failed: {failed_summary}")
}

/// Print `render_aggregate_to_string(reports)` to stdout.
pub fn render_aggregate(reports: &[AssertionReport]) {
    println!("{}", render_aggregate_to_string(reports));
}

/// Run `submit_with_assertions` against each enabled (or each requested)
/// worker sequentially, printing per-worker `render_one` lines as we go,
/// then the aggregate `render_aggregate` line, then return the Phase 1
/// exit code.
///
/// Exit codes (D11, D14):
/// - `ExitCode::SUCCESS` (0) iff every report `passed()`.
/// - `ExitCode::from(1)` if any worker's report failed.
/// - `ExitCode::from(2)` for usage/config errors (unknown worker_id,
///   disabled worker, empty enabled-worker list). These print
///   `error: ...` to stderr and short-circuit before any AMQP work.
///
/// The exit-2 gate is enforced HERE rather than inside
/// `submit_with_assertions` so the assertion path can trust its inputs
/// (T9's `debug_assert!`).
pub async fn verify_phase_1(
    cfg: &MasterConfig,
    requested: &[String],
    config_path: &std::path::Path,
) -> std::process::ExitCode {
    let ids: Vec<String> = if requested.is_empty() {
        let xs: Vec<String> = cfg
            .workers
            .iter()
            .filter(|w| w.enabled)
            .map(|w| w.id.clone())
            .collect();
        if xs.is_empty() {
            eprintln!("error: no enabled workers in {}", config_path.display());
            return std::process::ExitCode::from(2);
        }
        xs
    } else {
        for r in requested {
            if let Err(code) = validate_worker_enabled(cfg, r, config_path) {
                return code;
            }
        }
        requested.to_vec()
    };

    let mut reports = Vec::with_capacity(ids.len());
    for id in &ids {
        let r = submit_with_assertions(cfg, id, AssertionOpts::default()).await;
        render_one(&r);
        reports.push(r);
    }
    render_aggregate(&reports);

    if reports.iter().all(|r| r.passed()) {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::from(1)
    }
}
