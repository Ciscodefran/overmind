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
        Self { heartbeat: true, nfs: true, registry: true }
    }
}

impl AssertionOpts {
    /// Slice-2 wire-parity preset: every assertion off. Used by tests
    /// that exercise the original tracer flow under the new CLI flags.
    pub fn all_off() -> Self {
        Self { heartbeat: false, nfs: false, registry: false }
    }

    /// True iff `Job.assert_nfs` should be set on the dispatched job.
    /// Drives the cmd selection in `submit::select_cmd` (slice 5).
    pub fn job_assert_nfs(&self) -> bool { self.nfs }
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
        if self.submit_error.is_some() { return false; }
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
    Ok(HeartbeatEvidence { age_secs: age, stale: false })
}
