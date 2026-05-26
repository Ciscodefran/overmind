//! Slice 7: SQLite-backed master state DB.
//!
//! The master daemon persists each incoming worker heartbeat into a
//! single `workers` table. `StateStore::open` (Task 6) is the daemon
//! entry point (RW + CREATE + migrate); `StateStore::open_read_only`
//! (Task 7) is the `overmind status` entry point (RO, no side effects,
//! typed `StoreError::Missing` for "DB file absent").
//!
//! WAL mode + `synchronous=NORMAL` + `busy_timeout=5000` are set on
//! every RW open. The mode of the DB file is forced to 0640 on open
//! (defence-in-depth alongside systemd `UMask=0027` — see spec D38).

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// Typed error for `StateStore::open_read_only`. The daemon-side
/// `StateStore::open` returns `anyhow::Result<...>` (errors are not
/// typed) because it's allowed to create the file; this enum exists
/// solely to let `overmind status` distinguish "DB file does not
/// exist" (exit 2 with a friendly diagnostic) from "DB present but
/// unreadable / corrupt" (exit 1).
///
/// Hand-rolled `Display` / `Error` / `From` to match the project's
/// existing `ConfigError` style — no `thiserror` dep.
#[derive(Debug)]
pub enum StoreError {
    Missing { path: PathBuf },
    Other(anyhow::Error),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::Missing { path } => write!(
                f,
                "state DB {} does not exist — has 'overmind master' run yet?",
                path.display()
            ),
            StoreError::Other(e) => write!(f, "{e:#}"),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            StoreError::Missing { .. } => None,
            StoreError::Other(e) => Some(e.as_ref()),
        }
    }
}

impl From<anyhow::Error> for StoreError {
    fn from(e: anyhow::Error) -> Self {
        StoreError::Other(e)
    }
}

/// Parse a `database_url` of the form `sqlite:///abs/path` or
/// `sqlite:relative-or-absolute/path`. Rejects schemes other than
/// `sqlite`. Used by both the daemon and `overmind status`.
pub fn resolve_sqlite_path(url: &str) -> Result<PathBuf> {
    let stripped = url
        .strip_prefix("sqlite://")
        .or_else(|| url.strip_prefix("sqlite:"))
        .ok_or_else(|| {
            anyhow::anyhow!("database_url must use sqlite:// or sqlite: scheme; got {url:?}")
        })?;
    if stripped.is_empty() {
        anyhow::bail!("database_url {url:?} has empty path");
    }
    Ok(PathBuf::from(stripped))
}

use rusqlite::OpenFlags;

#[derive(Clone)]
pub struct StateStore {
    pool: Arc<Mutex<Connection>>,
    path: PathBuf,
}

impl std::fmt::Debug for StateStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StateStore")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone)]
pub struct WorkerRow {
    pub id: String,
    pub last_seen_at: String,
    pub last_payload: String,
    pub stale: bool,
}

/// One Lane Claim row (jobs table, migration v2) plus the runtime durable
/// fields (migration v3, Issue #47). The seven runtime fields are `NULL` at
/// claim time and set by the lane via `set_job_runtime`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRow {
    pub job_id: String,
    pub attempt_id: String,
    pub issue_number: i64,
    pub state: String,
    pub workflow_ref: String,
    pub workflow_hash: String,
    pub account: String,
    pub lane: String,
    pub stage: String,
    pub workpad_comment_id: String,
    pub created_at: String,
    pub updated_at: String,
    pub worktree_path: Option<String>,
    pub container_id: Option<String>,
    pub stage_output_path: Option<String>,
    pub branch_name: Option<String>,
    pub pr_number: Option<String>,
    pub pr_url: Option<String>,
    pub last_heartbeat_at: Option<String>,
}

/// The seven runtime durable fields the lane sets after creating the
/// worktree/branch (and #50 sets pr_number/pr_url). A focused payload
/// for `set_job_runtime` so `set_job_state`'s signature is untouched.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuntimeFields {
    pub worktree_path: Option<String>,
    pub container_id: Option<String>,
    pub stage_output_path: Option<String>,
    pub branch_name: Option<String>,
    pub pr_number: Option<String>,
    pub pr_url: Option<String>,
    pub last_heartbeat_at: Option<String>,
}

/// The mutable `accounts` columns read back during `sync_accounts`
/// upsert comparison (alias, group, provider, credential_ref, enabled,
/// weight, max_concurrent_leases, tombstoned).
type ExistingAccountCols = (String, String, String, String, i64, i64, i64, i64);

/// A persisted `accounts` snapshot row (#59 Phase 2b). Read-only view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountSnapshot {
    pub account_id: String,
    pub alias: String,
    pub group: String,
    pub provider: String,
    pub credential_ref: String,
    pub enabled: bool,
    pub weight: u32,
    pub max_concurrent_leases: u32,
    pub tombstoned: bool,
    pub created_at: String,
    pub updated_at: String,
    pub last_selected_at: Option<String>,
}

/// A persisted `account_cooldowns` row (read view, Task-7 assertions).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CooldownRow {
    pub cooldown_id: String,
    pub account_id: String,
    pub account_alias: String,
    pub account_group: String,
    pub provider: String,
    pub classifier_reason: String,
    pub confidence: String,
    pub source: String,
    pub scope: String,
    pub stage_attempt_id: Option<String>,
    pub cooldown_started_at: String,
    pub cooldown_until: String,
    pub cleared_at: Option<String>,
    pub cleared_by: Option<String>,
    pub clear_reason: Option<String>,
    pub raw_evidence_ref: Option<String>,
    pub created_at: String,
}

/// Result of [`StateStore::set_account_enabled`] (closed, idempotent).
/// LOCAL to `state.rs` — NOT added to the FROZEN `accounts.rs`/
/// `token_classifier.rs` (HARD invariant 2: a new closed enum may live
/// in a new #64 surface). Constructed ONLY by `set_account_enabled`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountEnableOutcome {
    /// The `enabled` flag flipped and an `AccountUpdated` audit was written.
    Changed,
    /// The account already had the requested `enabled` value (no flip,
    /// no audit — idempotent).
    Unchanged,
    /// No `accounts` row for `account_id` (no flip, no audit).
    NotFound,
}

/// A persisted `account_selections` row (read view, Issue 61 Task-6
/// assertions). The per-account rank/exclusion detail is NEVER stored in
/// a column — `detail_ref` is the restricted 0600 filename only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionRow {
    pub selection_id: String,
    pub job_id: String,
    pub attempt_id: String,
    pub stage: String,
    pub policy_name: String,
    pub eligible_count: i64,
    pub excluded_count: i64,
    pub selected_account_id: Option<String>,
    pub selected_alias: Option<String>,
    pub selected_group: Option<String>,
    pub selected_rank: Option<i64>,
    pub diversity_outcome: String,
    pub outcome_kind: String,
    pub no_selection_reason: Option<String>,
    pub detail_ref: Option<String>,
    pub created_at: String,
}

/// A persisted `account_audit_events` row (read view, AC6 assertions).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountAuditEventRow {
    pub event_id: String,
    pub event_kind: String,
    pub actor_kind: String,
    pub account_id: Option<String>,
    pub account_alias: Option<String>,
    pub account_group: Option<String>,
    pub lease_id: Option<String>,
    pub stage_attempt_id: Option<String>,
    pub job_id: Option<String>,
    pub detail: Option<String>,
    pub created_at: String,
}

/// A persisted `account_leases` row (read view, AC6-union assertions).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountLeaseRow {
    pub lease_id: String,
    pub account_id: String,
    pub job_id: String,
    pub attempt_id: String,
    pub stage: String,
    pub stage_attempt_id: String,
    pub account_alias: String,
    pub account_group: String,
    pub acquired_at: String,
    pub expires_at: String,
    pub heartbeat_at: Option<String>,
    pub released_at: Option<String>,
    pub release_reason: Option<String>,
}

/// The single unreleased `account_leases` row for a job (#74 / D2 —
/// AC3 expiry awareness). A PURE additive read view; mirrors the EXACT
/// existing lease-row SELECT/column idiom (`get_account_lease_for_job_latest`).
/// `released_at IS NULL` is the unreleased predicate (verbatim from
/// `job_has_active_lease` / the acquire tx). The orchestrator compares
/// `expires_at` against `now` to derive `LeaseEvidence`; #74 NEVER
/// reuses/mutates the lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveLeaseRow {
    pub lease_id: String,
    pub account_id: String,
    pub acquired_at: String,
    pub expires_at: String,
    pub heartbeat_at: Option<String>,
}

/// A persisted `handoff_events` row (read view, #63 AC5/AC6 assertions).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffEventRow {
    pub handoff_id: String,
    pub job_id: String,
    pub issue_number: i64,
    pub stage: String,
    pub from_stage_attempt_id: String,
    pub to_stage_attempt_id: Option<String>,
    pub handoff_safety: String,
    pub decision: String,
    pub manifest_path: Option<String>,
    pub restricted_evidence_ref: Option<String>,
    pub detail: Option<String>,
    pub created_at: String,
}

/// A persisted `reconciliation_state` row (#71 Phase 2c / Slice 1).
/// One row per job (job_id PK; INSERT-OR-REPLACE). All AC5 reference
/// fields are nullable — `reconciled_at` IS the AC1 last-reconciled
/// timestamp. Enums are stored via their `.as_str()` and parsed back
/// via `FromStr` (an unparseable stored token is a loud read error).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconciliationStateRow {
    pub job_id: String,
    pub attempt_id: String,
    pub issue_number: i64,
    pub claim_state: crate::reconciliation::JobClaimState,
    pub lane_state: crate::reconciliation::LaneState,
    pub decision: crate::reconciliation::ReconciliationDecision,
    pub recovery_action: crate::reconciliation::RecoveryAction,
    pub stage: String,
    pub stage_attempt_id: Option<String>,
    pub lease_id: Option<String>,
    pub cooldown_id: Option<String>,
    pub workpad_comment_id: Option<String>,
    pub branch_name: Option<String>,
    pub pr_number: Option<String>,
    pub pr_url: Option<String>,
    pub worktree_path: Option<String>,
    pub container_id: Option<String>,
    pub session_id: Option<String>,
    pub reconciled_at: String,
    pub created_at: String,
    pub updated_at: String,
}

/// Input to [`StateStore::record_reconciliation_decision`] — one
/// append-only `reconciliation_decisions` transition-log row. `decision_id`
/// and `created_at` are assigned by the store. `rationale` is
/// operator-safe text ONLY (Phase 2c invariant): never raw account ids,
/// credentials, provider errors, emails, billing/quota, or logs. The
/// store does NOT transform it — the caller owns sanitization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconciliationDecisionInput {
    pub job_id: String,
    pub attempt_id: String,
    pub issue_number: i64,
    pub from_claim_state: Option<crate::reconciliation::JobClaimState>,
    pub to_claim_state: crate::reconciliation::JobClaimState,
    pub from_lane_state: Option<crate::reconciliation::LaneState>,
    pub to_lane_state: crate::reconciliation::LaneState,
    pub decision: crate::reconciliation::ReconciliationDecision,
    pub recovery_action: crate::reconciliation::RecoveryAction,
    pub stage: String,
    pub stage_attempt_id: Option<String>,
    pub rationale: String,
}

/// A persisted `reconciliation_decisions` row (read view, #71 AC1/AC6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconciliationDecisionRow {
    pub decision_id: String,
    pub job_id: String,
    pub attempt_id: String,
    pub issue_number: i64,
    pub from_claim_state: Option<crate::reconciliation::JobClaimState>,
    pub to_claim_state: crate::reconciliation::JobClaimState,
    pub from_lane_state: Option<crate::reconciliation::LaneState>,
    pub to_lane_state: crate::reconciliation::LaneState,
    pub decision: crate::reconciliation::ReconciliationDecision,
    pub recovery_action: crate::reconciliation::RecoveryAction,
    pub stage: String,
    pub stage_attempt_id: Option<String>,
    pub rationale: String,
    pub created_at: String,
}

impl StateStore {
    /// Daemon entry point. Creates the parent dir, opens RW+CREATE,
    /// runs migrations, and chmods the file to 0640.
    pub async fn open(database_url: &str) -> Result<Self> {
        let path = resolve_sqlite_path(database_url)?;
        if let Some(dir) = path.parent() {
            if !dir.as_os_str().is_empty() {
                std::fs::create_dir_all(dir)
                    .with_context(|| format!("creating {}", dir.display()))?;
            }
        }
        let path_clone = path.clone();
        let conn = tokio::task::spawn_blocking(move || -> Result<Connection> {
            let mut conn = Connection::open_with_flags(
                &path_clone,
                OpenFlags::SQLITE_OPEN_READ_WRITE
                    | OpenFlags::SQLITE_OPEN_CREATE
                    | OpenFlags::SQLITE_OPEN_URI
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .with_context(|| format!("opening {}", path_clone.display()))?;
            // PRAGMAs — see spec D29.
            conn.pragma_update(None, "journal_mode", "WAL")
                .context("setting journal_mode=WAL")?;
            conn.pragma_update(None, "synchronous", "NORMAL")
                .context("setting synchronous=NORMAL")?;
            conn.pragma_update(None, "busy_timeout", 5000)
                .context("setting busy_timeout=5000")?;
            conn.pragma_update(None, "foreign_keys", "ON")
                .context("setting foreign_keys=ON")?;
            run_migrations(&mut conn)?;
            // Defence-in-depth (D38): force 0640 even outside systemd.
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let perms = std::fs::Permissions::from_mode(0o640);
                if let Err(e) = std::fs::set_permissions(&path_clone, perms) {
                    tracing::warn!("setting 0640 on {}: {e}", path_clone.display());
                }
            }
            Ok(conn)
        })
        .await
        .context("spawn_blocking open")??;
        Ok(Self {
            pool: Arc::new(Mutex::new(conn)),
            path,
        })
    }

    /// Read-only entry point for `overmind status`. Returns
    /// `StoreError::Missing` when the file is absent so callers can
    /// produce a "has the daemon run yet?" diagnostic instead of
    /// silently materialising an empty schema.
    pub async fn open_read_only(database_url: &str) -> Result<Self, StoreError> {
        let path = resolve_sqlite_path(database_url).map_err(StoreError::Other)?;
        if !path.exists() {
            return Err(StoreError::Missing { path });
        }
        let path_clone = path.clone();
        let conn = tokio::task::spawn_blocking(move || -> Result<Connection> {
            let conn = Connection::open_with_flags(
                &path_clone,
                OpenFlags::SQLITE_OPEN_READ_ONLY
                    | OpenFlags::SQLITE_OPEN_URI
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .with_context(|| format!("opening {} read-only", path_clone.display()))?;
            // Safe to set on a RO connection — `busy_timeout` only
            // affects local waits, never disk writes.
            conn.pragma_update(None, "busy_timeout", 5000)
                .context("setting busy_timeout on RO connection")?;
            Ok(conn)
        })
        .await
        .map_err(|e| StoreError::Other(anyhow::anyhow!(e)))??;
        Ok(Self {
            pool: Arc::new(Mutex::new(conn)),
            path,
        })
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// Test-only PRAGMA read so the unit suite can confirm WAL is on
    /// without having to know rusqlite's pragma API. Returns the
    /// current `journal_mode` value (e.g. "wal").
    #[doc(hidden)]
    pub async fn journal_mode_for_test(&self) -> Result<String> {
        let pool = self.pool.clone();
        tokio::task::spawn_blocking(move || -> Result<String> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let mode: String = conn
                .query_row("PRAGMA journal_mode;", [], |row| row.get(0))
                .context("PRAGMA journal_mode")?;
            Ok(mode)
        })
        .await
        .context("spawn_blocking pragma")?
    }

    pub async fn upsert_worker(
        &self,
        id: &str,
        payload_json: &str,
        ts_rfc3339: &str,
    ) -> Result<()> {
        use rusqlite::params;
        let pool = self.pool.clone();
        let id = id.to_string();
        let payload = payload_json.to_string();
        let ts = ts_rfc3339.to_string();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let conn = pool.lock().expect("state store mutex poisoned");
            conn.execute(
                "INSERT INTO workers (id, last_seen_at, last_payload, stale)
                 VALUES (?1, ?2, ?3, 0)
                 ON CONFLICT(id) DO UPDATE SET
                   last_seen_at = excluded.last_seen_at,
                   last_payload = excluded.last_payload,
                   stale        = 0",
                params![id, ts, payload],
            )
            .with_context(|| format!("upserting worker {id}"))?;
            Ok(())
        })
        .await
        .context("spawn_blocking upsert")?
    }

    /// Single-statement reaper: set `stale=1` where `last_seen_at` is
    /// older than `threshold_secs` ago, `stale=0` otherwise. Returns
    /// the row count touched (the same for every call once rows exist).
    ///
    /// SQL: relies on SQLite's `strftime('%s', ts)` semantics, which
    /// parse RFC3339 strings produced by `chrono::DateTime::to_rfc3339_opts`.
    pub async fn mark_stale(&self, threshold_secs: u64) -> Result<usize> {
        use rusqlite::params;
        let pool = self.pool.clone();
        let modifier = format!("-{threshold_secs} seconds");
        tokio::task::spawn_blocking(move || -> Result<usize> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let n = conn
                .execute(
                    "UPDATE workers SET stale = CASE
                        WHEN strftime('%s', last_seen_at)
                           < strftime('%s', 'now', ?1)
                        THEN 1 ELSE 0 END",
                    params![modifier],
                )
                .with_context(|| format!("mark_stale (threshold {threshold_secs}s)"))?;
            Ok(n)
        })
        .await
        .context("spawn_blocking mark_stale")?
    }

    pub async fn list_workers(&self) -> Result<Vec<WorkerRow>> {
        let pool = self.pool.clone();
        tokio::task::spawn_blocking(move || -> Result<Vec<WorkerRow>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let mut stmt = conn
                .prepare(
                    "SELECT id, last_seen_at, last_payload, stale
                     FROM workers ORDER BY id ASC",
                )
                .context("preparing list_workers query")?;
            let rows = stmt
                .query_map([], |row| {
                    Ok(WorkerRow {
                        id: row.get(0)?,
                        last_seen_at: row.get(1)?,
                        last_payload: row.get(2)?,
                        stale: row.get::<_, i64>(3)? != 0,
                    })
                })
                .context("running list_workers")?
                .collect::<rusqlite::Result<Vec<_>>>()
                .context("collecting list_workers")?;
            Ok(rows)
        })
        .await
        .context("spawn_blocking list_workers")?
    }

    /// Slice 8: single-row lookup by worker id. Returns `Ok(None)` when
    /// the row does not exist. Used by `verify::check_heartbeat`.
    pub async fn find_worker(&self, id: &str) -> Result<Option<WorkerRow>> {
        let pool = self.pool.clone();
        let id = id.to_string();
        tokio::task::spawn_blocking(move || -> Result<Option<WorkerRow>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let mut stmt = conn
                .prepare(
                    "SELECT id, last_seen_at, last_payload, stale
                     FROM workers WHERE id = ?1",
                )
                .context("preparing find_worker query")?;
            let mut rows = stmt
                .query_map([&id], |row| {
                    Ok(WorkerRow {
                        id: row.get(0)?,
                        last_seen_at: row.get(1)?,
                        last_payload: row.get(2)?,
                        stale: row.get::<_, i64>(3)? != 0,
                    })
                })
                .context("running find_worker")?;
            match rows.next() {
                Some(r) => Ok(Some(r.context("decoding find_worker row")?)),
                None => Ok(None),
            }
        })
        .await
        .context("spawn_blocking find_worker")?
    }

    /// Persist a Lane Claim. `job_id` is the primary key, so a second
    /// claim of the same job_id fails — the duplicate-claim guard.
    pub async fn claim_job(&self, row: &JobRow) -> Result<()> {
        use rusqlite::params;
        let pool = self.pool.clone();
        let r = row.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let conn = pool.lock().expect("state store mutex poisoned");
            conn.execute(
                "INSERT INTO jobs
                   (job_id, attempt_id, issue_number, state, workflow_ref,
                    workflow_hash, account, lane, stage, workpad_comment_id,
                    created_at, updated_at,
                    worktree_path, container_id, stage_output_path,
                    branch_name, pr_number, pr_url, last_heartbeat_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,
                         ?13,?14,?15,?16,?17,?18,?19)",
                params![
                    r.job_id,
                    r.attempt_id,
                    r.issue_number,
                    r.state,
                    r.workflow_ref,
                    r.workflow_hash,
                    r.account,
                    r.lane,
                    r.stage,
                    r.workpad_comment_id,
                    r.created_at,
                    r.updated_at,
                    r.worktree_path,
                    r.container_id,
                    r.stage_output_path,
                    r.branch_name,
                    r.pr_number,
                    r.pr_url,
                    r.last_heartbeat_at
                ],
            )
            .with_context(|| format!("claiming job {}", r.job_id))?;
            Ok(())
        })
        .await
        .context("spawn_blocking claim_job")?
    }

    /// Most-recent Lane Claim for an issue (the duplicate-dispatch seed
    /// for #51 and the reconciliation seed for #42). `Ok(None)` when the
    /// issue has never been claimed.
    pub async fn find_job_by_issue(&self, issue_number: i64) -> Result<Option<JobRow>> {
        let pool = self.pool.clone();
        tokio::task::spawn_blocking(move || -> Result<Option<JobRow>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let mut stmt = conn
                .prepare(
                    "SELECT job_id, attempt_id, issue_number, state, workflow_ref,
                            workflow_hash, account, lane, stage, workpad_comment_id,
                            created_at, updated_at,
                            worktree_path, container_id, stage_output_path,
                            branch_name, pr_number, pr_url, last_heartbeat_at
                     FROM jobs WHERE issue_number = ?1
                     ORDER BY created_at DESC, rowid DESC LIMIT 1",
                )
                .context("preparing find_job_by_issue")?;
            let mut rows = stmt
                .query_map([issue_number], |row| {
                    Ok(JobRow {
                        job_id: row.get(0)?,
                        attempt_id: row.get(1)?,
                        issue_number: row.get(2)?,
                        state: row.get(3)?,
                        workflow_ref: row.get(4)?,
                        workflow_hash: row.get(5)?,
                        account: row.get(6)?,
                        lane: row.get(7)?,
                        stage: row.get(8)?,
                        workpad_comment_id: row.get(9)?,
                        created_at: row.get(10)?,
                        updated_at: row.get(11)?,
                        worktree_path: row.get::<_, Option<String>>(12)?,
                        container_id: row.get::<_, Option<String>>(13)?,
                        stage_output_path: row.get::<_, Option<String>>(14)?,
                        branch_name: row.get::<_, Option<String>>(15)?,
                        pr_number: row.get::<_, Option<String>>(16)?,
                        pr_url: row.get::<_, Option<String>>(17)?,
                        last_heartbeat_at: row.get::<_, Option<String>>(18)?,
                    })
                })
                .context("running find_job_by_issue")?;
            match rows.next() {
                Some(r) => Ok(Some(r.context("decoding job row")?)),
                None => Ok(None),
            }
        })
        .await
        .context("spawn_blocking find_job_by_issue")?
    }

    /// All non-terminal jobs (Phase 2c / Slice 3, #73). Terminal =
    /// `done`/`failed`; everything else (incl. `pending`/`claimed`/
    /// `planning`/`executing`/`verifying`/`reviewable`/`pr_opened`/
    /// `blocked`) is non-terminal and recovery-relevant. A PURE read —
    /// no write, no schema/migration change. Reuses the EXACT
    /// `find_job_by_issue` SELECT list + row->JobRow mapping (one mapping
    /// idiom in state.rs). Ordered by `issue_number ASC` for a
    /// deterministic restart-recovery pass.
    pub async fn list_non_terminal_jobs(&self) -> Result<Vec<JobRow>> {
        let pool = self.pool.clone();
        tokio::task::spawn_blocking(move || -> Result<Vec<JobRow>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let mut stmt = conn
                .prepare(
                    "SELECT job_id, attempt_id, issue_number, state, workflow_ref,
                            workflow_hash, account, lane, stage, workpad_comment_id,
                            created_at, updated_at,
                            worktree_path, container_id, stage_output_path,
                            branch_name, pr_number, pr_url, last_heartbeat_at
                     FROM jobs
                     WHERE state NOT IN ('done','failed')
                     ORDER BY issue_number ASC",
                )
                .context("preparing list_non_terminal_jobs")?;
            let rows = stmt
                .query_map([], |row| {
                    Ok(JobRow {
                        job_id: row.get(0)?,
                        attempt_id: row.get(1)?,
                        issue_number: row.get(2)?,
                        state: row.get(3)?,
                        workflow_ref: row.get(4)?,
                        workflow_hash: row.get(5)?,
                        account: row.get(6)?,
                        lane: row.get(7)?,
                        stage: row.get(8)?,
                        workpad_comment_id: row.get(9)?,
                        created_at: row.get(10)?,
                        updated_at: row.get(11)?,
                        worktree_path: row.get::<_, Option<String>>(12)?,
                        container_id: row.get::<_, Option<String>>(13)?,
                        stage_output_path: row.get::<_, Option<String>>(14)?,
                        branch_name: row.get::<_, Option<String>>(15)?,
                        pr_number: row.get::<_, Option<String>>(16)?,
                        pr_url: row.get::<_, Option<String>>(17)?,
                        last_heartbeat_at: row.get::<_, Option<String>>(18)?,
                    })
                })
                .context("running list_non_terminal_jobs")?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r.context("decoding non-terminal job row")?);
            }
            Ok(out)
        })
        .await
        .context("spawn_blocking list_non_terminal_jobs")?
    }

    /// Advance a claimed job's `state`/`stage`/`updated_at`.
    pub async fn set_job_state(
        &self,
        job_id: &str,
        state: &str,
        stage: &str,
        updated_at: &str,
    ) -> Result<()> {
        use rusqlite::params;
        let pool = self.pool.clone();
        let (job_id, state, stage, updated_at) = (
            job_id.to_string(),
            state.to_string(),
            stage.to_string(),
            updated_at.to_string(),
        );
        tokio::task::spawn_blocking(move || -> Result<()> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let n = conn
                .execute(
                    "UPDATE jobs SET state=?2, stage=?3, updated_at=?4 WHERE job_id=?1",
                    params![job_id, state, stage, updated_at],
                )
                .with_context(|| format!("set_job_state {job_id}"))?;
            anyhow::ensure!(n == 1, "set_job_state: job {job_id} not found");
            Ok(())
        })
        .await
        .context("spawn_blocking set_job_state")?
    }

    /// Persist the seven runtime durable fields for a job. The job must
    /// already exist (claimed via `claim_job`); returns `Err` if the
    /// `job_id` is not found. Does NOT touch `state`, `stage`, or
    /// `updated_at` — use `set_job_state` for those.
    pub async fn set_job_runtime(&self, job_id: &str, rt: &RuntimeFields) -> Result<()> {
        use rusqlite::params;
        let pool = self.pool.clone();
        let job_id = job_id.to_string();
        let rt = rt.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let n = conn
                .execute(
                    "UPDATE jobs SET
                       worktree_path=?2,
                       container_id=?3,
                       stage_output_path=?4,
                       branch_name=?5,
                       pr_number=?6,
                       pr_url=?7,
                       last_heartbeat_at=?8
                     WHERE job_id=?1",
                    params![
                        job_id,
                        rt.worktree_path,
                        rt.container_id,
                        rt.stage_output_path,
                        rt.branch_name,
                        rt.pr_number,
                        rt.pr_url,
                        rt.last_heartbeat_at
                    ],
                )
                .with_context(|| format!("set_job_runtime {job_id}"))?;
            anyhow::ensure!(n == 1, "set_job_runtime: job {job_id} not found");
            Ok(())
        })
        .await
        .context("spawn_blocking set_job_runtime")?
    }

    /// Sync the operator-owned account inventory (desired state) into
    /// the durable `accounts` snapshot (#59 AC3). One atomic
    /// transaction: create/update present accounts, tombstone (NEVER
    /// delete) config-absent accounts, append an audit event per change.
    /// Re-validates every input (defense in depth) — a partial/invalid
    /// sync is rolled back whole.
    pub async fn sync_accounts(
        &self,
        inputs: &[crate::accounts::AccountSnapshotInput],
        actor: crate::accounts::AuditActorKind,
        now: &str,
    ) -> Result<crate::accounts::SyncOutcome> {
        use crate::accounts::{self, AuditEventKind};
        // Defence in depth: re-validate before opening the tx.
        for i in inputs {
            accounts::validate_account_id(&i.account_id).map_err(|e| anyhow::anyhow!(e))?;
            accounts::validate_alias(&i.alias).map_err(|e| anyhow::anyhow!(e))?;
            accounts::validate_group(&i.group).map_err(|e| anyhow::anyhow!(e))?;
            accounts::validate_credential_ref(&i.credential_ref).map_err(|e| anyhow::anyhow!(e))?;
            accounts::validate_weight(i.weight).map_err(|e| anyhow::anyhow!(e))?;
            accounts::validate_max_concurrent_leases(i.max_concurrent_leases)
                .map_err(|e| anyhow::anyhow!(e))?;
        }
        let pool = self.pool.clone();
        let inputs = inputs.to_vec();
        let now = now.to_string();
        let actor_s = actor.as_str().to_string();
        tokio::task::spawn_blocking(move || -> Result<accounts::SyncOutcome> {
            let mut conn = pool.lock().expect("state store mutex poisoned");
            let tx = conn.transaction().context("begin sync_accounts tx")?;
            let mut out = accounts::SyncOutcome::default();
            let append_event = |tx: &rusqlite::Transaction,
                                kind: AuditEventKind,
                                acct: &accounts::AccountSnapshotInput|
             -> Result<()> {
                tx.execute(
                    "INSERT INTO account_audit_events
                       (event_id, event_kind, actor_kind, actor_id,
                        account_id, account_alias, account_group,
                        lease_id, stage_attempt_id, job_id, detail, created_at)
                     VALUES (?1,?2,?3,NULL,?4,?5,?6,NULL,NULL,NULL,NULL,?7)",
                    rusqlite::params![
                        uuid::Uuid::new_v4().to_string(),
                        kind.as_str(),
                        actor_s,
                        acct.account_id,
                        acct.alias,
                        acct.group,
                        now,
                    ],
                )
                .context("append account audit event")?;
                Ok(())
            };
            let config_ids: std::collections::HashSet<String> =
                inputs.iter().map(|i| i.account_id.clone()).collect();
            for i in &inputs {
                let existing: Option<ExistingAccountCols> = tx
                    .query_row(
                        "SELECT alias, account_group, provider, credential_ref,
                                enabled, weight, max_concurrent_leases, tombstoned
                         FROM accounts WHERE account_id=?1",
                        [&i.account_id],
                        |r| {
                            Ok((
                                r.get(0)?,
                                r.get(1)?,
                                r.get(2)?,
                                r.get(3)?,
                                r.get(4)?,
                                r.get(5)?,
                                r.get(6)?,
                                r.get(7)?,
                            ))
                        },
                    )
                    .optional()
                    .context("select existing account")?;
                match existing {
                    None => {
                        tx.execute(
                            "INSERT INTO accounts
                               (account_id, alias, account_group, provider,
                                credential_ref, enabled, weight,
                                max_concurrent_leases, tombstoned,
                                created_at, updated_at)
                             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,0,?9,?9)",
                            rusqlite::params![
                                i.account_id,
                                i.alias,
                                i.group,
                                i.provider,
                                i.credential_ref,
                                i.enabled as i64,
                                i.weight as i64,
                                i.max_concurrent_leases as i64,
                                now,
                            ],
                        )
                        .context("insert account")?;
                        append_event(&tx, AuditEventKind::AccountCreated, i)?;
                        out.created += 1;
                    }
                    Some((alias, group, provider, cref, en, w, mcl, tomb)) => {
                        let was_tombstoned = tomb != 0;
                        let differs = alias != i.alias
                            || group != i.group
                            || provider != i.provider
                            || cref != i.credential_ref
                            || (en != 0) != i.enabled
                            || w != i.weight as i64
                            || mcl != i.max_concurrent_leases as i64;
                        if was_tombstoned || differs {
                            tx.execute(
                                "UPDATE accounts SET alias=?2, account_group=?3,
                                   provider=?4, credential_ref=?5, enabled=?6,
                                   weight=?7, max_concurrent_leases=?8,
                                   tombstoned=0, updated_at=?9
                                 WHERE account_id=?1",
                                rusqlite::params![
                                    i.account_id,
                                    i.alias,
                                    i.group,
                                    i.provider,
                                    i.credential_ref,
                                    i.enabled as i64,
                                    i.weight as i64,
                                    i.max_concurrent_leases as i64,
                                    now,
                                ],
                            )
                            .context("update account")?;
                            if was_tombstoned {
                                append_event(&tx, AuditEventKind::AccountUntombstoned, i)?;
                                out.untombstoned += 1;
                            } else {
                                append_event(&tx, AuditEventKind::AccountUpdated, i)?;
                                out.updated += 1;
                            }
                        } else {
                            out.unchanged += 1;
                        }
                    }
                }
            }
            // Tombstone config-absent, not-already-tombstoned accounts.
            let mut stmt = tx
                .prepare(
                    "SELECT account_id, alias, account_group FROM accounts
                     WHERE tombstoned=0",
                )
                .context("select live accounts")?;
            let live: Vec<(String, String, String)> = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .context("scan live accounts")?
                .collect::<std::result::Result<_, _>>()
                .context("collect live accounts")?;
            drop(stmt);
            for (id, alias, group) in live {
                if !config_ids.contains(&id) {
                    tx.execute(
                        "UPDATE accounts SET tombstoned=1, updated_at=?2
                         WHERE account_id=?1",
                        rusqlite::params![id, now],
                    )
                    .context("tombstone account")?;
                    let synthetic = accounts::AccountSnapshotInput {
                        account_id: id,
                        alias,
                        group,
                        provider: String::new(),
                        credential_ref: String::new(),
                        enabled: false,
                        weight: 1,
                        max_concurrent_leases: 1,
                    };
                    append_event(&tx, AuditEventKind::AccountTombstoned, &synthetic)?;
                    out.tombstoned += 1;
                }
            }
            tx.commit().context("commit sync_accounts")?;
            Ok(out)
        })
        .await
        .context("spawn_blocking sync_accounts")?
    }

    /// Read a single account snapshot (`None` if absent).
    pub async fn get_account_snapshot(&self, account_id: &str) -> Result<Option<AccountSnapshot>> {
        let pool = self.pool.clone();
        let id = account_id.to_string();
        tokio::task::spawn_blocking(move || -> Result<Option<AccountSnapshot>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let row = conn
                .query_row(
                    "SELECT account_id, alias, account_group, provider,
                            credential_ref, enabled, weight,
                            max_concurrent_leases, tombstoned,
                            created_at, updated_at, last_selected_at
                     FROM accounts WHERE account_id=?1",
                    [&id],
                    |r| {
                        Ok(AccountSnapshot {
                            account_id: r.get(0)?,
                            alias: r.get(1)?,
                            group: r.get(2)?,
                            provider: r.get(3)?,
                            credential_ref: r.get(4)?,
                            enabled: r.get::<_, i64>(5)? != 0,
                            weight: r.get::<_, i64>(6)? as u32,
                            max_concurrent_leases: r.get::<_, i64>(7)? as u32,
                            tombstoned: r.get::<_, i64>(8)? != 0,
                            created_at: r.get(9)?,
                            updated_at: r.get(10)?,
                            last_selected_at: r.get::<_, Option<String>>(11)?,
                        })
                    },
                )
                .optional()
                .context("get_account_snapshot")?;
            Ok(row)
        })
        .await
        .context("spawn_blocking get_account_snapshot")?
    }

    /// Count audit events for an account (audit-history-preserved check).
    pub async fn count_account_audit_events(&self, account_id: &str) -> Result<i64> {
        let pool = self.pool.clone();
        let id = account_id.to_string();
        tokio::task::spawn_blocking(move || -> Result<i64> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let n: i64 = conn
                .query_row(
                    "SELECT count(*) FROM account_audit_events WHERE account_id=?1",
                    [&id],
                    |r| r.get(0),
                )
                .context("count_account_audit_events")?;
            Ok(n)
        })
        .await
        .context("spawn_blocking count_account_audit_events")?
    }

    /// Acquire one stage-attempt lease for a job on an account, ATOMICALLY
    /// (#59 AC5): one transaction selects capacity + asserts the job has
    /// no other active lease + creates the stage_attempt + the active
    /// lease + a LeaseAcquired audit row. `max_concurrent_leases` (default
    /// 1, >1 honoured) is read from the account row.
    pub async fn acquire_stage_attempt_lease(
        &self,
        req: &crate::accounts::LeaseRequest,
        now: &str,
        expires_at: &str,
    ) -> Result<crate::accounts::LeaseAcquireOutcome> {
        use crate::accounts::{
            AccountUnavailableReason as AUR, AcquiredLease, AuditEventKind,
            LeaseAcquireOutcome as Out,
        };
        let pool = self.pool.clone();
        let req = req.clone();
        let now = now.to_string();
        let expires_at = expires_at.to_string();
        tokio::task::spawn_blocking(move || -> Result<Out> {
            let mut conn = pool.lock().expect("state store mutex poisoned");
            let tx = conn.transaction().context("begin acquire tx")?;
            // (1) account must exist, be enabled, not tombstoned.
            let acct: Option<(String, String, i64, i64, i64)> = tx
                .query_row(
                    "SELECT alias, account_group, enabled, tombstoned,
                            max_concurrent_leases
                     FROM accounts WHERE account_id=?1",
                    [&req.account_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .optional()
                .context("select account for acquire")?;
            let (alias, group, enabled, tombstoned, max_leases) = match acct {
                None => {
                    return Ok(Out::AccountUnavailable {
                        account_id: req.account_id,
                        reason: AUR::Unknown,
                    })
                }
                Some(a) => a,
            };
            if tombstoned != 0 {
                return Ok(Out::AccountUnavailable {
                    account_id: req.account_id,
                    reason: AUR::Tombstoned,
                });
            }
            if enabled == 0 {
                return Ok(Out::AccountUnavailable {
                    account_id: req.account_id,
                    reason: AUR::Disabled,
                });
            }
            // (2) the job must have NO active lease.
            let existing: Option<String> = tx
                .query_row(
                    "SELECT lease_id FROM account_leases
                     WHERE job_id=?1 AND released_at IS NULL LIMIT 1",
                    [&req.job_id],
                    |r| r.get(0),
                )
                .optional()
                .context("check job active lease")?;
            if let Some(existing_lease_id) = existing {
                return Ok(Out::JobAlreadyLeased { existing_lease_id });
            }
            // (3) account capacity.
            let active: i64 = tx
                .query_row(
                    "SELECT count(*) FROM account_leases
                     WHERE account_id=?1 AND released_at IS NULL",
                    [&req.account_id],
                    |r| r.get(0),
                )
                .context("count active account leases")?;
            if active >= max_leases {
                return Ok(Out::AccountAtCapacity {
                    account_id: req.account_id,
                    max: max_leases as u32,
                });
            }
            // (4) stage_attempt + (5) active lease + (6) audit.
            let stage_attempt_id = uuid::Uuid::new_v4().to_string();
            let lease_id = uuid::Uuid::new_v4().to_string();
            tx.execute(
                "INSERT INTO stage_attempts
                   (stage_attempt_id, job_id, attempt_id, issue_number,
                    stage, account_id, created_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7)",
                rusqlite::params![
                    stage_attempt_id,
                    req.job_id,
                    req.attempt_id,
                    req.issue_number,
                    req.stage,
                    req.account_id,
                    now,
                ],
            )
            .context("insert stage_attempt")?;
            tx.execute(
                "INSERT INTO account_leases
                   (lease_id, account_id, job_id, attempt_id, stage,
                    stage_attempt_id, account_alias, account_group,
                    acquired_at, expires_at, heartbeat_at,
                    released_at, release_reason)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?9,NULL,NULL)",
                rusqlite::params![
                    lease_id,
                    req.account_id,
                    req.job_id,
                    req.attempt_id,
                    req.stage,
                    stage_attempt_id,
                    alias,
                    group,
                    now,
                    expires_at,
                ],
            )
            .context("insert account_lease")?;
            // Short human one-liner only — attempt_id/stage/expires_at/
            // heartbeat_at live as COLUMNS on account_leases/stage_attempts
            // (AC6 across rows, MAJOR-1). Keep this free of '=' and of a
            // long-entropy blob so the corrected sanitize_detail keeps it.
            let detail = crate::accounts::sanitize_detail(Some(&format!(
                "lease acquired for stage {}",
                req.stage
            )));
            tx.execute(
                "INSERT INTO account_audit_events
                   (event_id, event_kind, actor_kind, actor_id,
                    account_id, account_alias, account_group,
                    lease_id, stage_attempt_id, job_id, detail, created_at)
                 VALUES (?1,?2,?3,NULL,?4,?5,?6,?7,?8,?9,?10,?11)",
                rusqlite::params![
                    uuid::Uuid::new_v4().to_string(),
                    AuditEventKind::LeaseAcquired.as_str(),
                    crate::accounts::AuditActorKind::Master.as_str(),
                    req.account_id,
                    alias,
                    group,
                    lease_id,
                    stage_attempt_id,
                    req.job_id,
                    detail,
                    now,
                ],
            )
            .context("append lease_acquired audit")?;
            tx.commit().context("commit acquire")?;
            Ok(Out::Acquired(AcquiredLease {
                lease_id,
                stage_attempt_id,
                account_id: req.account_id,
                account_alias: alias,
                account_group: group,
                acquired_at: now,
                expires_at,
            }))
        })
        .await
        .context("spawn_blocking acquire_stage_attempt_lease")?
    }

    /// Release a lease (idempotent). Appends a LeaseReleased audit row
    /// with the closed ReleaseReason + sanitized detail.
    pub async fn release_lease(
        &self,
        lease_id: &str,
        reason: crate::accounts::ReleaseReason,
        now: &str,
        detail: Option<&str>,
    ) -> Result<crate::accounts::ReleaseOutcome> {
        use crate::accounts::{AuditEventKind, ReleaseOutcome as Out};
        let pool = self.pool.clone();
        let lease_id = lease_id.to_string();
        let now = now.to_string();
        let detail = crate::accounts::sanitize_detail(detail);
        tokio::task::spawn_blocking(move || -> Result<Out> {
            let mut conn = pool.lock().expect("state store mutex poisoned");
            let tx = conn.transaction().context("begin release tx")?;
            let cur: Option<(Option<String>, String, String, String, String, String)> = tx
                .query_row(
                    "SELECT released_at, account_id, account_alias, account_group, stage_attempt_id, job_id
                     FROM account_leases WHERE lease_id=?1",
                    [&lease_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
                )
                .optional()
                .context("select lease for release")?;
            let (released_at, account_id, alias, group, stage_attempt_id, job_id) = match cur {
                None => return Ok(Out::UnknownLease),
                Some(c) => c,
            };
            if released_at.is_some() {
                return Ok(Out::AlreadyReleased);
            }
            tx.execute(
                "UPDATE account_leases SET released_at=?2, release_reason=?3
                 WHERE lease_id=?1",
                rusqlite::params![lease_id, now, reason.as_str()],
            )
            .context("mark lease released")?;
            tx.execute(
                "INSERT INTO account_audit_events
                   (event_id, event_kind, actor_kind, actor_id,
                    account_id, account_alias, account_group,
                    lease_id, stage_attempt_id, job_id, detail, created_at)
                 VALUES (?1,?2,?3,NULL,?4,?5,?6,?7,?8,?9,?10,?11)",
                rusqlite::params![
                    uuid::Uuid::new_v4().to_string(),
                    AuditEventKind::LeaseReleased.as_str(),
                    crate::accounts::AuditActorKind::Master.as_str(),
                    account_id, alias, group, lease_id, stage_attempt_id, job_id,
                    detail.map(|d| format!("{}: {}", reason.as_str(), d))
                        .or_else(|| Some(reason.as_str().to_string())),
                    now,
                ],
            )
            .context("append lease_released audit")?;
            tx.commit().context("commit release")?;
            Ok(Out::Released)
        })
        .await
        .context("spawn_blocking release_lease")?
    }

    /// Bump an active lease's heartbeat (#59 AC6 heartbeat field). The
    /// stale-lease reaper that consumes this is Phase 2c (OUT of #59).
    pub async fn heartbeat_lease(
        &self,
        lease_id: &str,
        now: &str,
    ) -> Result<crate::accounts::HeartbeatOutcome> {
        use crate::accounts::HeartbeatOutcome as Out;
        let pool = self.pool.clone();
        let lease_id = lease_id.to_string();
        let now = now.to_string();
        tokio::task::spawn_blocking(move || -> Result<Out> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let released: Option<Option<String>> = conn
                .query_row(
                    "SELECT released_at FROM account_leases WHERE lease_id=?1",
                    [&lease_id],
                    |r| r.get(0),
                )
                .optional()
                .context("select lease for heartbeat")?;
            match released {
                None => Ok(Out::UnknownLease),
                Some(Some(_)) => Ok(Out::AlreadyReleased),
                Some(None) => {
                    conn.execute(
                        "UPDATE account_leases SET heartbeat_at=?2
                         WHERE lease_id=?1 AND released_at IS NULL",
                        rusqlite::params![lease_id, now],
                    )
                    .context("update heartbeat")?;
                    Ok(Out::Beat)
                }
            }
        })
        .await
        .context("spawn_blocking heartbeat_lease")?
    }

    /// Most-recent audit event for a lease (AC6 assertions / e2e).
    pub async fn latest_lease_audit_event(
        &self,
        lease_id: &str,
    ) -> Result<Option<AccountAuditEventRow>> {
        let pool = self.pool.clone();
        let lease_id = lease_id.to_string();
        tokio::task::spawn_blocking(move || -> Result<Option<AccountAuditEventRow>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let row = conn
                .query_row(
                    "SELECT event_id, event_kind, actor_kind, account_id,
                            account_alias, account_group, lease_id,
                            stage_attempt_id, job_id, detail, created_at
                     FROM account_audit_events WHERE lease_id=?1
                     ORDER BY created_at DESC, rowid DESC LIMIT 1",
                    [&lease_id],
                    |r| {
                        Ok(AccountAuditEventRow {
                            event_id: r.get(0)?,
                            event_kind: r.get(1)?,
                            actor_kind: r.get(2)?,
                            account_id: r.get(3)?,
                            account_alias: r.get(4)?,
                            account_group: r.get(5)?,
                            lease_id: r.get(6)?,
                            stage_attempt_id: r.get(7)?,
                            job_id: r.get(8)?,
                            detail: r.get(9)?,
                            created_at: r.get(10)?,
                        })
                    },
                )
                .optional()
                .context("latest_lease_audit_event")?;
            Ok(row)
        })
        .await
        .context("spawn_blocking latest_lease_audit_event")?
    }

    /// Most-recent `detail` from `account_audit_events` for a given account.
    /// Mirrors `latest_lease_audit_event` but queries by `account_id` instead
    /// of `lease_id`; used in tests to verify audit detail is credential-free.
    pub async fn latest_audit_detail_for_account(
        &self,
        account_id: &str,
    ) -> Result<Option<String>> {
        let pool = self.pool.clone();
        let account_id = account_id.to_string();
        tokio::task::spawn_blocking(move || -> Result<Option<String>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let detail = conn
                .query_row(
                    "SELECT detail FROM account_audit_events
                     WHERE account_id=?1
                     ORDER BY created_at DESC, rowid DESC LIMIT 1",
                    [&account_id],
                    |r| r.get::<_, Option<String>>(0),
                )
                .optional()
                .context("latest_audit_detail_for_account")?
                .flatten();
            Ok(detail)
        })
        .await
        .context("spawn_blocking latest_audit_detail_for_account")?
    }

    // -----------------------------------------------------------------------
    // Phase 2b / Slice 2 (#60): cooldown ops
    // -----------------------------------------------------------------------

    /// Record a cooldown for an account. Resolves the restricted dir,
    /// optionally writes `cooldown-<uuid>.txt` (0600) if `raw_evidence` is
    /// `Some`, INSERTs the `account_cooldowns` row (alias/group snapshot
    /// copied from the `accounts` row), appends a `cooldown_started`
    /// `account_audit_events` row, and returns `cooldown_id`.
    ///
    /// Raw evidence is NEVER written into any DB column — only the restricted
    /// file; the row stores only `raw_evidence_ref`.
    ///
    /// Callers MUST pass Millis-format RFC3339 timestamps (e.g. from
    /// `overmind::protocol::now_rfc3339()`) for `cooldown_started_at`,
    /// `cooldown_until`, and `now` so the lexical `cooldown_until > ?now`
    /// compare in `active_cooldown_for` is byte-correct (D7 contract).
    pub async fn record_cooldown(
        &self,
        rec: &crate::token_classifier::CooldownRecordInput,
        raw_evidence: Option<&str>,
        now: &str,
    ) -> Result<String> {
        use crate::accounts::AuditEventKind;
        // Pure path math (non-blocking): compute the restricted dir path from
        // self.path without touching the filesystem. The actual create_dir_all /
        // set_permissions / fs::write calls happen inside spawn_blocking below.
        let restricted_dir: std::path::PathBuf = self
            .path
            .parent()
            .ok_or_else(|| anyhow::anyhow!("state DB path has no parent"))?
            .join("restricted");

        let cooldown_id = uuid::Uuid::new_v4().to_string();
        let raw_evidence_owned: Option<String> = raw_evidence.map(|s| s.to_string());

        let pool = self.pool.clone();
        let rec = rec.clone();
        let now = now.to_string();
        let cooldown_id_clone = cooldown_id.clone();

        tokio::task::spawn_blocking(move || -> Result<()> {
            // M-4 Orphan-safe: inside spawn_blocking the evidence file is written
            // BEFORE the DB tx; a tx rollback leaves the file unreferenced —
            // never a dangling raw_evidence_ref.
            let raw_evidence_ref: Option<String> = if let Some(ref evidence) = raw_evidence_owned {
                let filename = format!("cooldown-{cooldown_id_clone}.txt");
                std::fs::create_dir_all(&restricted_dir).with_context(|| {
                    format!("creating restricted dir {}", restricted_dir.display())
                })?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let perms = std::fs::Permissions::from_mode(0o700);
                    if let Err(e) = std::fs::set_permissions(&restricted_dir, perms) {
                        tracing::warn!("setting 0700 on {}: {e}", restricted_dir.display());
                    }
                }
                let file_path = restricted_dir.join(&filename);
                std::fs::write(&file_path, evidence).with_context(|| {
                    format!("writing restricted evidence {}", file_path.display())
                })?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let perms = std::fs::Permissions::from_mode(0o600);
                    if let Err(e) = std::fs::set_permissions(&file_path, perms) {
                        tracing::warn!("setting 0600 on {}: {e}", file_path.display());
                    }
                }
                Some(filename)
            } else {
                None
            };

            let mut conn = pool.lock().expect("state store mutex poisoned");
            let tx = conn.transaction().context("begin record_cooldown tx")?;

            // Read alias + group snapshot from the accounts row.
            let account_snap: Option<(String, String)> = tx
                .query_row(
                    "SELECT alias, account_group FROM accounts WHERE account_id=?1",
                    [&rec.account_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .context("select account for cooldown")?;
            let (alias, group) = account_snap.unwrap_or_else(|| {
                // Graceful fallback: account may have been tombstoned — keep
                // the cooldown record anchored to the account_id.
                ("[unknown]".to_string(), "[unknown]".to_string())
            });

            tx.execute(
                "INSERT INTO account_cooldowns
                   (cooldown_id, account_id, account_alias, account_group,
                    provider, classifier_reason, confidence, source, scope,
                    stage_attempt_id, cooldown_started_at, cooldown_until,
                    cleared_at, cleared_by, clear_reason, raw_evidence_ref,
                    created_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,'account_wide',
                         ?9,?10,?11,NULL,NULL,NULL,?12,?13)",
                rusqlite::params![
                    cooldown_id_clone,
                    rec.account_id,
                    alias,
                    group,
                    rec.provider,
                    rec.classifier_reason,
                    rec.confidence,
                    rec.source,
                    rec.stage_attempt_id,
                    rec.cooldown_started_at,
                    rec.cooldown_until,
                    raw_evidence_ref,
                    now,
                ],
            )
            .context("insert account_cooldowns row")?;

            // Master-authored audit detail: use bounded_master_detail (NOT
            // sanitize_detail) because this string is entirely master-composed
            // — closed-enum as_str() values + the master-composed clamp
            // evidence from resolve_cooldown_until. sanitize_detail's ≥32-char
            // entropy-blob rule would falsely redact realistic clamp sentences
            // (e.g. "cooldown started; provider hint retry_after 5s (5s)
            // clamped to 60s by min 60 max 86400") to "[redacted]", destroying
            // AC5's audit evidence (I-1 / MAJOR-1 root cause at the sink).
            // Raw provider evidence never reaches this path (D8/D9).
            let detail_str = match &rec.clamp_evidence {
                Some(ce) => format!("cooldown started; {}", ce),
                None => format!(
                    "cooldown started; {} {}",
                    rec.classifier_reason, rec.confidence
                ),
            };
            let detail = crate::token_classifier::bounded_master_detail(&detail_str);

            tx.execute(
                "INSERT INTO account_audit_events
                   (event_id, event_kind, actor_kind, actor_id,
                    account_id, account_alias, account_group,
                    lease_id, stage_attempt_id, job_id, detail, created_at)
                 VALUES (?1,?2,?3,NULL,?4,?5,?6,NULL,?7,NULL,?8,?9)",
                rusqlite::params![
                    uuid::Uuid::new_v4().to_string(),
                    AuditEventKind::CooldownStarted.as_str(),
                    crate::accounts::AuditActorKind::Master.as_str(),
                    rec.account_id,
                    alias,
                    group,
                    rec.stage_attempt_id,
                    detail,
                    now,
                ],
            )
            .context("append cooldown_started audit")?;

            tx.commit().context("commit record_cooldown")?;
            Ok(())
        })
        .await
        .context("spawn_blocking record_cooldown")??;

        Ok(cooldown_id)
    }

    // -----------------------------------------------------------------------
    // Phase 2b / Slice 3 (#61): selection-audit ops
    // -----------------------------------------------------------------------

    /// List every persisted `accounts` snapshot (ordered by `account_id`).
    /// Read-only — no transaction. Uses the SAME column projection as
    /// `get_account_snapshot` (including the additive `last_selected_at`).
    pub async fn list_account_snapshots(&self) -> Result<Vec<AccountSnapshot>> {
        let pool = self.pool.clone();
        tokio::task::spawn_blocking(move || -> Result<Vec<AccountSnapshot>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let mut stmt = conn
                .prepare(
                    "SELECT account_id, alias, account_group, provider,
                            credential_ref, enabled, weight,
                            max_concurrent_leases, tombstoned,
                            created_at, updated_at, last_selected_at
                     FROM accounts ORDER BY account_id",
                )
                .context("prepare list_account_snapshots")?;
            let rows = stmt
                .query_map([], |r| {
                    Ok(AccountSnapshot {
                        account_id: r.get(0)?,
                        alias: r.get(1)?,
                        group: r.get(2)?,
                        provider: r.get(3)?,
                        credential_ref: r.get(4)?,
                        enabled: r.get::<_, i64>(5)? != 0,
                        weight: r.get::<_, i64>(6)? as u32,
                        max_concurrent_leases: r.get::<_, i64>(7)? as u32,
                        tombstoned: r.get::<_, i64>(8)? != 0,
                        created_at: r.get(9)?,
                        updated_at: r.get(10)?,
                        last_selected_at: r.get::<_, Option<String>>(11)?,
                    })
                })
                .context("query_map list_account_snapshots")?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.context("decode account snapshot row")?);
            }
            Ok(out)
        })
        .await
        .context("spawn_blocking list_account_snapshots")?
    }

    /// Count active (not-yet-released) leases for `account_id`. Uses the
    /// exact predicate the acquire capacity check uses.
    pub async fn count_active_leases(&self, account_id: &str) -> Result<i64> {
        let pool = self.pool.clone();
        let id = account_id.to_string();
        tokio::task::spawn_blocking(move || -> Result<i64> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let n: i64 = conn
                .query_row(
                    "SELECT count(*) FROM account_leases
                     WHERE account_id=?1 AND released_at IS NULL",
                    [&id],
                    |r| r.get(0),
                )
                .context("count_active_leases")?;
            Ok(n)
        })
        .await
        .context("spawn_blocking count_active_leases")?
    }

    /// #62 (Slice 4): does `job_id` currently hold an active (unreleased)
    /// account lease? Read-only; the exact predicate the acquire tx's
    /// "job has no other active lease" check uses.
    pub async fn job_has_active_lease(&self, job_id: &str) -> Result<bool> {
        let pool = self.pool.clone();
        let job_id = job_id.to_string();
        tokio::task::spawn_blocking(move || -> Result<bool> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let found: Option<String> = conn
                .query_row(
                    "SELECT lease_id FROM account_leases WHERE job_id=?1 AND released_at IS NULL LIMIT 1",
                    [&job_id],
                    |r| r.get(0),
                )
                .optional()
                .context("job_has_active_lease query")?;
            Ok(found.is_some())
        })
        .await
        .context("spawn_blocking job_has_active_lease")?
    }

    /// Stamp `accounts.last_selected_at` for `account_id` (the LRU input
    /// the pure selector reads). Strictly additive: ONLY `last_selected_at`
    /// is written — `updated_at` is intentionally left untouched so the
    /// #59 `updated_at` mutation contract is not perturbed.
    pub async fn touch_last_selected(&self, account_id: &str, now: &str) -> Result<()> {
        use rusqlite::params;
        let pool = self.pool.clone();
        let id = account_id.to_string();
        let now = now.to_string();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let mut conn = pool.lock().expect("state store mutex poisoned");
            let tx = conn.transaction().context("begin touch_last_selected tx")?;
            tx.execute(
                "UPDATE accounts SET last_selected_at=?2 WHERE account_id=?1",
                params![id, now],
            )
            .context("update accounts.last_selected_at")?;
            tx.commit().context("commit touch_last_selected")?;
            Ok(())
        })
        .await
        .context("spawn_blocking touch_last_selected")?
    }

    /// Record a durable selection-audit row. Resolves the restricted dir,
    /// writes `selection-<uuid>.txt` (0600) with the MASTER-authored
    /// per-account detail FIRST (orphan-safe: a tx rollback leaves an
    /// unreferenced file, never a dangling `detail_ref`), INSERTs the
    /// `account_selections` row storing ONLY the filename in `detail_ref`,
    /// and returns `selection_id`.
    ///
    /// The per-account detail body is NEVER written into any DB column —
    /// only the restricted file (the #60 orphan-safe template).
    pub async fn record_selection(
        &self,
        rec: &crate::account_selector::SelectionRecordInput,
        per_account_detail: &str,
        now: &str,
    ) -> Result<String> {
        use rusqlite::params;
        // Pure path math (non-blocking): compute the restricted dir path
        // from self.path without touching the filesystem. The actual
        // create_dir_all / set_permissions / fs::write happen inside
        // spawn_blocking below.
        let restricted_dir: std::path::PathBuf = self
            .path
            .parent()
            .ok_or_else(|| anyhow::anyhow!("state DB path has no parent"))?
            .join("restricted");

        let selection_id = uuid::Uuid::new_v4().to_string();
        let detail_owned = per_account_detail.to_string();

        let pool = self.pool.clone();
        let rec = rec.clone();
        let now = now.to_string();
        let selection_id_clone = selection_id.clone();

        tokio::task::spawn_blocking(move || -> Result<()> {
            // Orphan-safe: inside spawn_blocking the detail file is written
            // BEFORE the DB tx; a tx rollback leaves the file unreferenced —
            // never a dangling detail_ref. The stored column value is the
            // FILENAME only, never the detail body.
            let filename = format!("selection-{selection_id_clone}.txt");
            std::fs::create_dir_all(&restricted_dir)
                .with_context(|| format!("creating restricted dir {}", restricted_dir.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let perms = std::fs::Permissions::from_mode(0o700);
                if let Err(e) = std::fs::set_permissions(&restricted_dir, perms) {
                    tracing::warn!("setting 0700 on {}: {e}", restricted_dir.display());
                }
            }
            let file_path = restricted_dir.join(&filename);
            std::fs::write(&file_path, &detail_owned)
                .with_context(|| format!("writing restricted detail {}", file_path.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let perms = std::fs::Permissions::from_mode(0o600);
                if let Err(e) = std::fs::set_permissions(&file_path, perms) {
                    tracing::warn!("setting 0600 on {}: {e}", file_path.display());
                }
            }
            let detail_ref: Option<String> = Some(filename);

            let mut conn = pool.lock().expect("state store mutex poisoned");
            let tx = conn.transaction().context("begin record_selection tx")?;

            tx.execute(
                "INSERT INTO account_selections
                   (selection_id, job_id, attempt_id, stage, policy_name,
                    eligible_count, excluded_count, selected_account_id,
                    selected_alias, selected_group, selected_rank,
                    diversity_outcome, outcome_kind, no_selection_reason,
                    detail_ref, created_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)",
                params![
                    selection_id_clone,
                    rec.job_id,
                    rec.attempt_id,
                    rec.stage,
                    rec.policy_name,
                    rec.eligible_count as i64,
                    rec.excluded_count as i64,
                    rec.selected_account_id,
                    rec.selected_alias,
                    rec.selected_group,
                    rec.selected_rank.map(|r| r as i64),
                    rec.diversity_outcome,
                    rec.outcome_kind,
                    rec.no_selection_reason,
                    detail_ref,
                    now,
                ],
            )
            .context("insert account_selections row")?;

            tx.commit().context("commit record_selection")?;
            Ok(())
        })
        .await
        .context("spawn_blocking record_selection")??;

        Ok(selection_id)
    }

    /// Read a single `account_selections` row (`None` if absent).
    pub async fn get_selection(&self, selection_id: &str) -> Result<Option<SelectionRow>> {
        let pool = self.pool.clone();
        let id = selection_id.to_string();
        tokio::task::spawn_blocking(move || -> Result<Option<SelectionRow>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let row = conn
                .query_row(
                    "SELECT selection_id, job_id, attempt_id, stage,
                            policy_name, eligible_count, excluded_count,
                            selected_account_id, selected_alias,
                            selected_group, selected_rank, diversity_outcome,
                            outcome_kind, no_selection_reason, detail_ref,
                            created_at
                     FROM account_selections WHERE selection_id=?1",
                    [&id],
                    |r| {
                        Ok(SelectionRow {
                            selection_id: r.get(0)?,
                            job_id: r.get(1)?,
                            attempt_id: r.get(2)?,
                            stage: r.get(3)?,
                            policy_name: r.get(4)?,
                            eligible_count: r.get(5)?,
                            excluded_count: r.get(6)?,
                            selected_account_id: r.get::<_, Option<String>>(7)?,
                            selected_alias: r.get::<_, Option<String>>(8)?,
                            selected_group: r.get::<_, Option<String>>(9)?,
                            selected_rank: r.get::<_, Option<i64>>(10)?,
                            diversity_outcome: r.get(11)?,
                            outcome_kind: r.get(12)?,
                            no_selection_reason: r.get::<_, Option<String>>(13)?,
                            detail_ref: r.get::<_, Option<String>>(14)?,
                            created_at: r.get(15)?,
                        })
                    },
                )
                .optional()
                .context("get_selection")?;
            Ok(row)
        })
        .await
        .context("spawn_blocking get_selection")?
    }

    /// #62 (Slice 4): the most-recent `account_selections` row for `job_id`
    /// (read-only). `None` when the job has no recorded selection.
    pub async fn latest_selection_for_job(&self, job_id: &str) -> Result<Option<SelectionRow>> {
        let pool = self.pool.clone();
        let job_id = job_id.to_string();
        tokio::task::spawn_blocking(move || -> Result<Option<SelectionRow>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let row = conn
                .query_row(
                    "SELECT selection_id, job_id, attempt_id, stage,
                            policy_name, eligible_count, excluded_count,
                            selected_account_id, selected_alias,
                            selected_group, selected_rank, diversity_outcome,
                            outcome_kind, no_selection_reason, detail_ref,
                            created_at
                     FROM account_selections WHERE job_id=?1
                     ORDER BY created_at DESC, rowid DESC LIMIT 1",
                    [&job_id],
                    |r| {
                        Ok(SelectionRow {
                            selection_id: r.get(0)?,
                            job_id: r.get(1)?,
                            attempt_id: r.get(2)?,
                            stage: r.get(3)?,
                            policy_name: r.get(4)?,
                            eligible_count: r.get(5)?,
                            excluded_count: r.get(6)?,
                            selected_account_id: r.get::<_, Option<String>>(7)?,
                            selected_alias: r.get::<_, Option<String>>(8)?,
                            selected_group: r.get::<_, Option<String>>(9)?,
                            selected_rank: r.get::<_, Option<i64>>(10)?,
                            diversity_outcome: r.get(11)?,
                            outcome_kind: r.get(12)?,
                            no_selection_reason: r.get::<_, Option<String>>(13)?,
                            detail_ref: r.get::<_, Option<String>>(14)?,
                            created_at: r.get(15)?,
                        })
                    },
                )
                .optional()
                .context("latest_selection_for_job")?;
            Ok(row)
        })
        .await
        .context("spawn_blocking latest_selection_for_job")?
    }

    /// Lazy eligibility query (D7): the most-recent non-cleared cooldown row
    /// for `account_id` where `cooldown_until > now`. Returns `None` when
    /// the account has no active cooldown (expired or cleared or absent).
    ///
    /// Callers MUST pass a Millis-format RFC3339 `now` string (e.g. from
    /// `overmind::protocol::now_rfc3339()`) so the lexical
    /// `cooldown_until > ?now` compare is byte-correct (D7 contract).
    pub async fn active_cooldown_for(
        &self,
        account_id: &str,
        now: &str,
    ) -> Result<Option<crate::token_classifier::ActiveCooldown>> {
        use crate::token_classifier::ActiveCooldown;
        let pool = self.pool.clone();
        let account_id = account_id.to_string();
        let now = now.to_string();
        tokio::task::spawn_blocking(move || -> Result<Option<ActiveCooldown>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let row = conn
                .query_row(
                    "SELECT cooldown_id, account_id, account_alias, account_group,
                            provider, classifier_reason, confidence, cooldown_until,
                            raw_evidence_ref
                     FROM account_cooldowns
                     WHERE account_id=?1
                       AND cleared_at IS NULL
                       AND cooldown_until > ?2
                     ORDER BY cooldown_started_at DESC, rowid DESC
                     LIMIT 1",
                    rusqlite::params![account_id, now],
                    |r| {
                        Ok(ActiveCooldown {
                            cooldown_id: r.get(0)?,
                            account_id: r.get(1)?,
                            account_alias: r.get(2)?,
                            account_group: r.get(3)?,
                            provider: r.get(4)?,
                            classifier_reason: r.get(5)?,
                            confidence: r.get(6)?,
                            cooldown_until: r.get(7)?,
                            raw_evidence_ref: r.get::<_, Option<String>>(8)?,
                        })
                    },
                )
                .optional()
                .context("active_cooldown_for")?;
            Ok(row)
        })
        .await
        .context("spawn_blocking active_cooldown_for")?
    }
}

impl StateStore {
    /// All currently-active cooldowns (AC1/D5): rows where
    /// `cleared_at IS NULL AND cooldown_until > now`, decoded into the
    /// FROZEN [`crate::token_classifier::ActiveCooldown`] read view
    /// (mirrors `active_cooldown_for`'s decoder exactly). Ordered by
    /// `cooldown_until` ascending so the Workpad lists soonest-first.
    ///
    /// Callers MUST pass a Millis-format RFC3339 `now` (e.g.
    /// `overmind::protocol::now_rfc3339()`) so the lexical
    /// `cooldown_until > ?now` compare is byte-correct (the D7 contract).
    pub async fn list_active_cooldowns(
        &self,
        now: &str,
    ) -> Result<Vec<crate::token_classifier::ActiveCooldown>> {
        use crate::token_classifier::ActiveCooldown;
        let pool = self.pool.clone();
        let now = now.to_string();
        tokio::task::spawn_blocking(move || -> Result<Vec<ActiveCooldown>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let mut stmt = conn
                .prepare(
                    "SELECT cooldown_id, account_id, account_alias, account_group,
                            provider, classifier_reason, confidence, cooldown_until,
                            raw_evidence_ref
                     FROM account_cooldowns
                     WHERE cleared_at IS NULL
                       AND cooldown_until > ?1
                     ORDER BY cooldown_until ASC, rowid ASC",
                )
                .context("prepare list_active_cooldowns")?;
            let rows = stmt
                .query_map(rusqlite::params![now], |r| {
                    Ok(ActiveCooldown {
                        cooldown_id: r.get(0)?,
                        account_id: r.get(1)?,
                        account_alias: r.get(2)?,
                        account_group: r.get(3)?,
                        provider: r.get(4)?,
                        classifier_reason: r.get(5)?,
                        confidence: r.get(6)?,
                        cooldown_until: r.get(7)?,
                        raw_evidence_ref: r.get::<_, Option<String>>(8)?,
                    })
                })
                .context("query_map list_active_cooldowns")?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.context("decode active cooldown row")?);
            }
            Ok(out)
        })
        .await
        .context("spawn_blocking list_active_cooldowns")?
    }

    /// `next_retry_at` (AC1/AC2/D5): the earliest `cooldown_until` over
    /// all currently-active cooldowns, or `None` when none is active.
    /// The earliest moment a cooldown-only-excluded account can become
    /// usable again. Same Millis-format `now` contract as
    /// `list_active_cooldowns`.
    pub async fn earliest_active_cooldown_until(&self, now: &str) -> Result<Option<String>> {
        let pool = self.pool.clone();
        let now = now.to_string();
        tokio::task::spawn_blocking(move || -> Result<Option<String>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let v: Option<String> = conn
                .query_row(
                    "SELECT MIN(cooldown_until)
                     FROM account_cooldowns
                     WHERE cleared_at IS NULL
                       AND cooldown_until > ?1",
                    rusqlite::params![now],
                    |r| r.get::<_, Option<String>>(0),
                )
                .optional()
                .context("earliest_active_cooldown_until")?
                .flatten();
            Ok(v)
        })
        .await
        .context("spawn_blocking earliest_active_cooldown_until")?
    }

    /// AC1/D6: count of accounts that are a HARD exclusion because they
    /// are operator-disabled (and not tombstoned). An aggregate count
    /// only — NEVER a per-account id (HARD invariant 1).
    pub async fn list_disabled_snapshot_count(&self) -> Result<i64> {
        let pool = self.pool.clone();
        tokio::task::spawn_blocking(move || -> Result<i64> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let n: i64 = conn
                .query_row(
                    "SELECT count(*) FROM accounts
                     WHERE enabled=0 AND tombstoned=0",
                    [],
                    |r| r.get(0),
                )
                .context("list_disabled_snapshot_count")?;
            Ok(n)
        })
        .await
        .context("spawn_blocking list_disabled_snapshot_count")?
    }

    /// AC4: minimal manual account op — set `accounts.enabled` and append
    /// an `AccountUpdated` audit row with the closed actor kind, optional
    /// actor id (NULL — operator CLIs pass none, mirroring
    /// `clear_cooldown`), timestamp, the old->new state, and the
    /// sanitized reason. Idempotent: a no-op flip writes NO audit and
    /// returns `Unchanged`; an unknown account returns `NotFound`.
    ///
    /// `reason` is UNTRUSTED free text → the audit `detail` goes through
    /// the FROZEN `accounts::sanitize_detail` chokepoint (HARD invariant
    /// 1). Pure `UPDATE accounts.enabled` — NO migration, NO ALTER (D1).
    pub async fn set_account_enabled(
        &self,
        account_id: &str,
        enabled: bool,
        actor: crate::accounts::AuditActorKind,
        now: &str,
        reason: Option<&str>,
    ) -> Result<AccountEnableOutcome> {
        use crate::accounts::AuditEventKind;
        let pool = self.pool.clone();
        let account_id = account_id.to_string();
        let now = now.to_string();
        let actor_s = actor.as_str().to_string();
        let reason_owned: Option<String> = reason.map(|s| s.to_string());
        tokio::task::spawn_blocking(move || -> Result<AccountEnableOutcome> {
            let mut conn = pool.lock().expect("state store mutex poisoned");
            let tx = conn.transaction().context("begin set_account_enabled tx")?;
            // Current state (also resolves alias/group for the audit row).
            let cur: Option<(i64, String, String)> = tx
                .query_row(
                    "SELECT enabled, alias, account_group
                     FROM accounts WHERE account_id=?1",
                    [&account_id],
                    |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                        ))
                    },
                )
                .optional()
                .context("select account for set_account_enabled")?;
            let (cur_enabled, alias, group) = match cur {
                None => return Ok(AccountEnableOutcome::NotFound),
                Some(v) => v,
            };
            let old_enabled = cur_enabled != 0;
            if old_enabled == enabled {
                return Ok(AccountEnableOutcome::Unchanged);
            }
            tx.execute(
                "UPDATE accounts SET enabled=?2, updated_at=?3 WHERE account_id=?1",
                rusqlite::params![account_id, enabled as i64, now],
            )
            .context("update accounts.enabled")?;
            // AC4 audit detail: master-composed phrase + old/new state +
            // the sanitized untrusted reason. No '=' / whitespace-blob /
            // '..' so sanitize_detail returns it verbatim (D8).
            let reason_suffix = match reason_owned.as_deref() {
                Some(r) if !r.trim().is_empty() => format!(" reason: {}", r.trim()),
                _ => String::new(),
            };
            let composed = format!("operator set enabled {old_enabled}->{enabled}{reason_suffix}");
            let detail = crate::accounts::sanitize_detail(Some(&composed));
            tx.execute(
                "INSERT INTO account_audit_events
                   (event_id, event_kind, actor_kind, actor_id,
                    account_id, account_alias, account_group,
                    lease_id, stage_attempt_id, job_id, detail, created_at)
                 VALUES (?1,?2,?3,NULL,?4,?5,?6,NULL,NULL,NULL,?7,?8)",
                rusqlite::params![
                    uuid::Uuid::new_v4().to_string(),
                    AuditEventKind::AccountUpdated.as_str(),
                    actor_s,
                    account_id,
                    alias,
                    group,
                    detail,
                    now,
                ],
            )
            .context("append account_updated audit")?;
            tx.commit().context("commit set_account_enabled")?;
            Ok(AccountEnableOutcome::Changed)
        })
        .await
        .context("spawn_blocking set_account_enabled")?
    }
}

impl StateStore {
    /// Clear the most-recent active cooldown for an account (idempotent).
    /// If an active row exists (`cleared_at IS NULL AND cooldown_until > now`),
    /// sets `cleared_at`/`cleared_by`/`clear_reason` and appends a
    /// `cooldown_cleared` audit event → `Cleared`.
    /// If no active cooldown → `NoActiveCooldown` (no dup audit).
    pub async fn clear_cooldown(
        &self,
        account_id: &str,
        cleared_by: crate::accounts::AuditActorKind,
        now: &str,
        reason: Option<&str>,
    ) -> Result<crate::token_classifier::CooldownClearOutcome> {
        use crate::accounts::AuditEventKind;
        use crate::token_classifier::CooldownClearOutcome as Out;
        let pool = self.pool.clone();
        let account_id = account_id.to_string();
        let now = now.to_string();
        let cleared_by_s = cleared_by.as_str().to_string();
        let clear_reason = crate::accounts::sanitize_detail(reason);
        // Capture original reason for the audit-detail sink (M-2: one sanitize per sink).
        let reason_owned: Option<String> = reason.map(|s| s.to_string());

        tokio::task::spawn_blocking(move || -> Result<Out> {
            let mut conn = pool.lock().expect("state store mutex poisoned");
            let tx = conn.transaction().context("begin clear_cooldown tx")?;

            // Find the active cooldown row.
            let active: Option<(String, String, String)> = tx
                .query_row(
                    "SELECT cooldown_id, account_alias, account_group
                     FROM account_cooldowns
                     WHERE account_id=?1
                       AND cleared_at IS NULL
                       AND cooldown_until > ?2
                     ORDER BY cooldown_started_at DESC, rowid DESC
                     LIMIT 1",
                    rusqlite::params![account_id, now],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                        ))
                    },
                )
                .optional()
                .context("select active cooldown for clear")?;

            let (cooldown_id, alias, group) = match active {
                None => return Ok(Out::NoActiveCooldown),
                Some(a) => a,
            };

            tx.execute(
                "UPDATE account_cooldowns
                 SET cleared_at=?2, cleared_by=?3, clear_reason=?4
                 WHERE cooldown_id=?1",
                rusqlite::params![cooldown_id, now, cleared_by_s, clear_reason],
            )
            .context("update cleared_at on cooldown")?;

            // M-2: audit detail is sanitized directly from the original reason (not from the
            // already-sanitized clear_reason), ensuring exactly one sanitize_detail per sink.
            let detail =
                crate::accounts::sanitize_detail(reason_owned.as_deref().or(Some("manual clear")));

            tx.execute(
                "INSERT INTO account_audit_events
                   (event_id, event_kind, actor_kind, actor_id,
                    account_id, account_alias, account_group,
                    lease_id, stage_attempt_id, job_id, detail, created_at)
                 VALUES (?1,?2,?3,NULL,?4,?5,?6,NULL,NULL,NULL,?7,?8)",
                rusqlite::params![
                    uuid::Uuid::new_v4().to_string(),
                    AuditEventKind::CooldownCleared.as_str(),
                    cleared_by_s,
                    account_id,
                    alias,
                    group,
                    detail,
                    now,
                ],
            )
            .context("append cooldown_cleared audit")?;

            tx.commit().context("commit clear_cooldown")?;
            Ok(Out::Cleared)
        })
        .await
        .context("spawn_blocking clear_cooldown")?
    }

    /// Read a single `account_cooldowns` row (assertions / e2e).
    pub async fn get_cooldown(&self, cooldown_id: &str) -> Result<Option<CooldownRow>> {
        let pool = self.pool.clone();
        let cooldown_id = cooldown_id.to_string();
        tokio::task::spawn_blocking(move || -> Result<Option<CooldownRow>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let row = conn
                .query_row(
                    "SELECT cooldown_id, account_id, account_alias, account_group,
                            provider, classifier_reason, confidence, source, scope,
                            stage_attempt_id, cooldown_started_at, cooldown_until,
                            cleared_at, cleared_by, clear_reason, raw_evidence_ref,
                            created_at
                     FROM account_cooldowns WHERE cooldown_id=?1",
                    [&cooldown_id],
                    |r| {
                        Ok(CooldownRow {
                            cooldown_id: r.get(0)?,
                            account_id: r.get(1)?,
                            account_alias: r.get(2)?,
                            account_group: r.get(3)?,
                            provider: r.get(4)?,
                            classifier_reason: r.get(5)?,
                            confidence: r.get(6)?,
                            source: r.get(7)?,
                            scope: r.get(8)?,
                            stage_attempt_id: r.get::<_, Option<String>>(9)?,
                            cooldown_started_at: r.get(10)?,
                            cooldown_until: r.get(11)?,
                            cleared_at: r.get::<_, Option<String>>(12)?,
                            cleared_by: r.get::<_, Option<String>>(13)?,
                            clear_reason: r.get::<_, Option<String>>(14)?,
                            raw_evidence_ref: r.get::<_, Option<String>>(15)?,
                            created_at: r.get(16)?,
                        })
                    },
                )
                .optional()
                .context("get_cooldown")?;
            Ok(row)
        })
        .await
        .context("spawn_blocking get_cooldown")?
    }

    /// Read a single `account_leases` row (AC6-union assertions / e2e).
    pub async fn get_account_lease(&self, lease_id: &str) -> Result<Option<AccountLeaseRow>> {
        let pool = self.pool.clone();
        let lease_id = lease_id.to_string();
        tokio::task::spawn_blocking(move || -> Result<Option<AccountLeaseRow>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let row = conn
                .query_row(
                    "SELECT lease_id, account_id, job_id, attempt_id, stage,
                            stage_attempt_id, account_alias, account_group,
                            acquired_at, expires_at, heartbeat_at,
                            released_at, release_reason
                     FROM account_leases WHERE lease_id=?1",
                    [&lease_id],
                    |r| {
                        Ok(AccountLeaseRow {
                            lease_id: r.get(0)?,
                            account_id: r.get(1)?,
                            job_id: r.get(2)?,
                            attempt_id: r.get(3)?,
                            stage: r.get(4)?,
                            stage_attempt_id: r.get(5)?,
                            account_alias: r.get(6)?,
                            account_group: r.get(7)?,
                            acquired_at: r.get(8)?,
                            expires_at: r.get(9)?,
                            heartbeat_at: r.get::<_, Option<String>>(10)?,
                            released_at: r.get::<_, Option<String>>(11)?,
                            release_reason: r.get::<_, Option<String>>(12)?,
                        })
                    },
                )
                .optional()
                .context("get_account_lease")?;
            Ok(row)
        })
        .await
        .context("spawn_blocking get_account_lease")?
    }

    /// #63: the most-recent account_lease row for a job (read-only;
    /// the FAILED execute attempt's lease — release + stage_attempt
    /// source). `None` when the job never leased.
    pub async fn get_account_lease_for_job_latest(
        &self,
        job_id: &str,
    ) -> Result<Option<AccountLeaseRow>> {
        let pool = self.pool.clone();
        let job_id = job_id.to_string();
        tokio::task::spawn_blocking(move || -> Result<Option<AccountLeaseRow>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let row = conn
                .query_row(
                    "SELECT lease_id, account_id, job_id, attempt_id, stage,
                            stage_attempt_id, account_alias, account_group,
                            acquired_at, expires_at, heartbeat_at,
                            released_at, release_reason
                     FROM account_leases WHERE job_id=?1
                     ORDER BY acquired_at DESC, rowid DESC LIMIT 1",
                    [&job_id],
                    |r| {
                        Ok(AccountLeaseRow {
                            lease_id: r.get(0)?,
                            account_id: r.get(1)?,
                            job_id: r.get(2)?,
                            attempt_id: r.get(3)?,
                            stage: r.get(4)?,
                            stage_attempt_id: r.get(5)?,
                            account_alias: r.get(6)?,
                            account_group: r.get(7)?,
                            acquired_at: r.get(8)?,
                            expires_at: r.get(9)?,
                            heartbeat_at: r.get::<_, Option<String>>(10)?,
                            released_at: r.get::<_, Option<String>>(11)?,
                            release_reason: r.get::<_, Option<String>>(12)?,
                        })
                    },
                )
                .optional()
                .context("get_account_lease_for_job_latest")?;
            Ok(row)
        })
        .await
        .context("spawn_blocking get_account_lease_for_job_latest")?
    }

    /// #74 (Phase 2c / Slice 4, D2): the single UNRELEASED
    /// (`released_at IS NULL`) `account_leases` row for a job, or `None`.
    /// PURE additive read — NO schema/migration/JobRow/claim/ALTER
    /// change, NO change to lease acquisition. Mirrors the EXACT existing
    /// lease-row SELECT/column idiom (`get_account_lease_for_job_latest`)
    /// but projects only the five AC3-relevant columns and filters to
    /// the one unreleased lease (the same predicate
    /// `job_has_active_lease` / the acquire tx use). #74 reads this for
    /// expiry-aware `LeaseEvidence`; it NEVER reuses/mutates the lease.
    pub async fn active_lease_for_job(&self, job_id: &str) -> Result<Option<ActiveLeaseRow>> {
        let pool = self.pool.clone();
        let job_id = job_id.to_string();
        tokio::task::spawn_blocking(move || -> Result<Option<ActiveLeaseRow>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let row = conn
                .query_row(
                    "SELECT lease_id, account_id, acquired_at, expires_at,
                            heartbeat_at
                     FROM account_leases
                     WHERE job_id=?1 AND released_at IS NULL
                     ORDER BY acquired_at DESC, rowid DESC LIMIT 1",
                    [&job_id],
                    |r| {
                        Ok(ActiveLeaseRow {
                            lease_id: r.get(0)?,
                            account_id: r.get(1)?,
                            acquired_at: r.get(2)?,
                            expires_at: r.get(3)?,
                            heartbeat_at: r.get::<_, Option<String>>(4)?,
                        })
                    },
                )
                .optional()
                .context("active_lease_for_job")?;
            Ok(row)
        })
        .await
        .context("spawn_blocking active_lease_for_job")?
    }

    /// #63 AC5: link a just-acquired stage_attempt as a retry of a
    /// previous one. Additive UPDATE on the two v7 nullable columns;
    /// the FROZEN acquire path is untouched. Idempotent-safe (a 2nd
    /// call simply re-sets the same values). `attempt_kind` is an
    /// `execute_handoff::AttemptKind::as_str()` value.
    pub async fn link_retry_attempt(
        &self,
        stage_attempt_id: &str,
        retry_of_stage_attempt_id: &str,
        attempt_kind: &str,
    ) -> Result<()> {
        use rusqlite::params;
        let pool = self.pool.clone();
        let (sa, prev, kind) = (
            stage_attempt_id.to_string(),
            retry_of_stage_attempt_id.to_string(),
            attempt_kind.to_string(),
        );
        tokio::task::spawn_blocking(move || -> Result<()> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let n = conn
                .execute(
                    "UPDATE stage_attempts
                     SET retry_of_stage_attempt_id=?2, attempt_kind=?3
                     WHERE stage_attempt_id=?1",
                    params![sa, prev, kind],
                )
                .with_context(|| format!("link_retry_attempt {sa}"))?;
            anyhow::ensure!(n == 1, "link_retry_attempt: stage_attempt {sa} not found");
            Ok(())
        })
        .await
        .context("spawn_blocking link_retry_attempt")?
    }

    /// #63 AC6: count stage attempts already recorded for a job+stage
    /// (the per-STAGE retry-cap input). Read-only.
    pub async fn count_stage_attempts(&self, job_id: &str, stage: &str) -> Result<i64> {
        let pool = self.pool.clone();
        let (job_id, stage) = (job_id.to_string(), stage.to_string());
        tokio::task::spawn_blocking(move || -> Result<i64> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let n: i64 = conn
                .query_row(
                    "SELECT count(*) FROM stage_attempts WHERE job_id=?1 AND stage=?2",
                    rusqlite::params![job_id, stage],
                    |r| r.get(0),
                )
                .context("count_stage_attempts")?;
            Ok(n)
        })
        .await
        .context("spawn_blocking count_stage_attempts")?
    }

    /// #63 AC6 (MAJOR-2): count ALL stage attempts for a job across
    /// EVERY stage (the GENUINELY INDEPENDENT per-JOB retry-cap input
    /// — NOT an alias of `count_stage_attempts`; no `stage` filter).
    /// Read-only.
    pub async fn count_job_attempts(&self, job_id: &str) -> Result<i64> {
        let pool = self.pool.clone();
        let job_id = job_id.to_string();
        tokio::task::spawn_blocking(move || -> Result<i64> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let n: i64 = conn
                .query_row(
                    "SELECT count(*) FROM stage_attempts WHERE job_id=?1",
                    rusqlite::params![job_id],
                    |r| r.get(0),
                )
                .context("count_job_attempts")?;
            Ok(n)
        })
        .await
        .context("spawn_blocking count_job_attempts")?
    }

    /// #63 AC1/AC4/AC6: record a handoff decision (append-only). If
    /// `raw_evidence` is `Some`, the raw classifier evidence is written
    /// to a restricted 0600 `handoff-<handoff_id>.txt` BEFORE the DB tx
    /// (orphan-safe — a rollback leaves an unreferenced file, never a
    /// dangling ref; the #60/#61 template). The row stores only the
    /// filename in `restricted_evidence_ref`, never the body. Returns
    /// `handoff_id`.
    #[allow(clippy::too_many_arguments)]
    pub async fn record_handoff_event(
        &self,
        job_id: &str,
        issue_number: i64,
        stage: &str,
        from_stage_attempt_id: &str,
        to_stage_attempt_id: Option<&str>,
        handoff_safety: &str,
        decision: &str,
        manifest_path: Option<&str>,
        raw_evidence: Option<&str>,
        detail: Option<&str>,
        now: &str,
    ) -> Result<String> {
        let restricted_dir: std::path::PathBuf = self
            .path
            .parent()
            .ok_or_else(|| anyhow::anyhow!("state DB path has no parent"))?
            .join("restricted");
        let handoff_id = uuid::Uuid::new_v4().to_string();
        let raw_owned: Option<String> = raw_evidence.map(|s| s.to_string());
        // Master-composed detail -> bounded (NOT sanitize_detail: the
        // #60 lesson — the >=32-char entropy rule would [redacted] long
        // master-authored sentences; raw provider text never reaches
        // this column, only the 0600 file).
        let detail_bounded: Option<String> =
            detail.map(crate::token_classifier::bounded_master_detail);
        let pool = self.pool.clone();
        let (job_id, stage, from_sa) = (
            job_id.to_string(),
            stage.to_string(),
            from_stage_attempt_id.to_string(),
        );
        let to_sa = to_stage_attempt_id.map(|s| s.to_string());
        let safety = handoff_safety.to_string();
        let decision = decision.to_string();
        let manifest_path = manifest_path.map(|s| s.to_string());
        let now = now.to_string();
        let hid = handoff_id.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let restricted_ref: Option<String> = if let Some(ref ev) = raw_owned {
                let filename = format!("handoff-{hid}.txt");
                std::fs::create_dir_all(&restricted_dir).with_context(|| {
                    format!("creating restricted dir {}", restricted_dir.display())
                })?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let perms = std::fs::Permissions::from_mode(0o700);
                    if let Err(e) = std::fs::set_permissions(&restricted_dir, perms) {
                        tracing::warn!("setting 0700 on {}: {e}", restricted_dir.display());
                    }
                }
                let file_path = restricted_dir.join(&filename);
                std::fs::write(&file_path, ev).with_context(|| {
                    format!(
                        "writing restricted handoff evidence {}",
                        file_path.display()
                    )
                })?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let perms = std::fs::Permissions::from_mode(0o600);
                    if let Err(e) = std::fs::set_permissions(&file_path, perms) {
                        tracing::warn!("setting 0600 on {}: {e}", file_path.display());
                    }
                }
                Some(filename)
            } else {
                None
            };
            let conn = pool.lock().expect("state store mutex poisoned");
            conn.execute(
                "INSERT INTO handoff_events
                   (handoff_id, job_id, issue_number, stage,
                    from_stage_attempt_id, to_stage_attempt_id,
                    handoff_safety, decision, manifest_path,
                    restricted_evidence_ref, detail, created_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
                rusqlite::params![
                    hid,
                    job_id,
                    issue_number,
                    stage,
                    from_sa,
                    to_sa,
                    safety,
                    decision,
                    manifest_path,
                    restricted_ref,
                    detail_bounded,
                    now,
                ],
            )
            .context("insert handoff_events row")?;
            Ok(())
        })
        .await
        .context("spawn_blocking record_handoff_event")??;
        Ok(handoff_id)
    }

    /// Read a single `handoff_events` row (#63 assertions / e2e).
    pub async fn get_handoff_event(&self, handoff_id: &str) -> Result<Option<HandoffEventRow>> {
        let pool = self.pool.clone();
        let id = handoff_id.to_string();
        tokio::task::spawn_blocking(move || -> Result<Option<HandoffEventRow>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let row = conn
                .query_row(
                    "SELECT handoff_id, job_id, issue_number, stage,
                            from_stage_attempt_id, to_stage_attempt_id,
                            handoff_safety, decision, manifest_path,
                            restricted_evidence_ref, detail, created_at
                     FROM handoff_events WHERE handoff_id=?1",
                    [&id],
                    |r| {
                        Ok(HandoffEventRow {
                            handoff_id: r.get(0)?,
                            job_id: r.get(1)?,
                            issue_number: r.get(2)?,
                            stage: r.get(3)?,
                            from_stage_attempt_id: r.get(4)?,
                            to_stage_attempt_id: r.get::<_, Option<String>>(5)?,
                            handoff_safety: r.get(6)?,
                            decision: r.get(7)?,
                            manifest_path: r.get::<_, Option<String>>(8)?,
                            restricted_evidence_ref: r.get::<_, Option<String>>(9)?,
                            detail: r.get::<_, Option<String>>(10)?,
                            created_at: r.get(11)?,
                        })
                    },
                )
                .optional()
                .context("get_handoff_event")?;
            Ok(row)
        })
        .await
        .context("spawn_blocking get_handoff_event")?
    }

    /// #63 (MINOR-1, idempotency): is `stage_attempt_id` the
    /// `to_stage_attempt_id` (the REROUTE TARGET) of an existing
    /// `handoff_events` row? Distinguishes a spurious re-invocation
    /// (the latest attempt is the healthy *target* of a completed
    /// reroute — Case 2) from a genuine subsequent failure of that
    /// attempt (Case 3). The caller pairs this with the latest lease's
    /// release state to tell the two apart. Read-only.
    pub async fn handoff_event_exists_for_to(&self, to_stage_attempt_id: &str) -> Result<bool> {
        let pool = self.pool.clone();
        let to_sa = to_stage_attempt_id.to_string();
        tokio::task::spawn_blocking(move || -> Result<bool> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let n: i64 = conn
                .query_row(
                    "SELECT count(*) FROM handoff_events
                     WHERE to_stage_attempt_id=?1",
                    rusqlite::params![to_sa],
                    |r| r.get(0),
                )
                .context("handoff_event_exists_for_to")?;
            Ok(n > 0)
        })
        .await
        .context("spawn_blocking handoff_event_exists_for_to")?
    }

    /// #63 (MINOR-1): does a terminal `handoff_events` row already
    /// exist for this FAILED `from_stage_attempt_id`? Used as the
    /// single-shot idempotency guard so a re-invocation of
    /// `reroute_or_pend` over the SAME failed attempt is a no-op (no
    /// double manifest/cooldown/acquire). Read-only.
    pub async fn handoff_event_exists_for_from(&self, from_stage_attempt_id: &str) -> Result<bool> {
        let pool = self.pool.clone();
        let from_sa = from_stage_attempt_id.to_string();
        tokio::task::spawn_blocking(move || -> Result<bool> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let n: i64 = conn
                .query_row(
                    "SELECT count(*) FROM handoff_events
                     WHERE from_stage_attempt_id=?1",
                    rusqlite::params![from_sa],
                    |r| r.get(0),
                )
                .context("handoff_event_exists_for_from")?;
            Ok(n > 0)
        })
        .await
        .context("spawn_blocking handoff_event_exists_for_from")?
    }
}

impl StateStore {
    /// #71 (Phase 2c / Slice 1): upsert the single reconciliation-state
    /// row for a job. Enums are stored via `.as_str()`. `reconciled_at` IS
    /// the AC1 last-reconciled timestamp (no `jobs` column needed). Strictly
    /// additive — touches only the v8 `reconciliation_state` table.
    ///
    /// Uses `INSERT … ON CONFLICT(job_id) DO UPDATE` to preserve the
    /// original `created_at` on every subsequent upsert (consistent with
    /// the repo idiom in `upsert_worker` / `sync_accounts`).
    pub async fn upsert_reconciliation_state(&self, r: &ReconciliationStateRow) -> Result<()> {
        use rusqlite::params;
        let pool = self.pool.clone();
        let r = r.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let mut conn = pool.lock().expect("state store mutex poisoned");
            let tx = conn
                .transaction()
                .context("begin upsert_reconciliation_state tx")?;
            tx.execute(
                "INSERT INTO reconciliation_state
                   (job_id, attempt_id, issue_number, claim_state,
                    lane_state, decision, recovery_action, stage,
                    stage_attempt_id, lease_id, cooldown_id,
                    workpad_comment_id, branch_name, pr_number, pr_url,
                    worktree_path, container_id, session_id,
                    reconciled_at, created_at, updated_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,
                         ?15,?16,?17,?18,?19,?20,?21)
                 ON CONFLICT(job_id) DO UPDATE SET
                   attempt_id=excluded.attempt_id,
                   issue_number=excluded.issue_number,
                   claim_state=excluded.claim_state,
                   lane_state=excluded.lane_state,
                   decision=excluded.decision,
                   recovery_action=excluded.recovery_action,
                   stage=excluded.stage,
                   stage_attempt_id=excluded.stage_attempt_id,
                   lease_id=excluded.lease_id,
                   cooldown_id=excluded.cooldown_id,
                   workpad_comment_id=excluded.workpad_comment_id,
                   branch_name=excluded.branch_name,
                   pr_number=excluded.pr_number,
                   pr_url=excluded.pr_url,
                   worktree_path=excluded.worktree_path,
                   container_id=excluded.container_id,
                   session_id=excluded.session_id,
                   reconciled_at=excluded.reconciled_at,
                   updated_at=excluded.updated_at",
                params![
                    r.job_id,
                    r.attempt_id,
                    r.issue_number,
                    r.claim_state.as_str(),
                    r.lane_state.as_str(),
                    r.decision.as_str(),
                    r.recovery_action.as_str(),
                    r.stage,
                    r.stage_attempt_id,
                    r.lease_id,
                    r.cooldown_id,
                    r.workpad_comment_id,
                    r.branch_name,
                    r.pr_number,
                    r.pr_url,
                    r.worktree_path,
                    r.container_id,
                    r.session_id,
                    r.reconciled_at,
                    r.created_at,
                    r.updated_at,
                ],
            )
            .context("insert reconciliation_state row")?;
            tx.commit().context("commit upsert_reconciliation_state")?;
            Ok(())
        })
        .await
        .context("spawn_blocking upsert_reconciliation_state")?
    }

    /// #71: read the single reconciliation-state row for `job_id`
    /// (`None` if absent). Stored enum strings are parsed back via
    /// `FromStr`; an unparseable stored token is a LOUD `Err` (never a
    /// silent default).
    pub async fn get_reconciliation_state(
        &self,
        job_id: &str,
    ) -> Result<Option<ReconciliationStateRow>> {
        use crate::reconciliation::{
            JobClaimState, LaneState, ReconciliationDecision, RecoveryAction,
        };
        use std::str::FromStr;
        let pool = self.pool.clone();
        let id = job_id.to_string();
        tokio::task::spawn_blocking(move || -> Result<Option<ReconciliationStateRow>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            // Decode the raw string columns first, then parse the four
            // enum tokens with `?`-propagated, contextual errors.
            type Raw = (
                String,
                String,
                i64,
                String,
                String,
                String,
                String,
                String,
                Option<String>,
                Option<String>,
                Option<String>,
                Option<String>,
                Option<String>,
                Option<String>,
                Option<String>,
                Option<String>,
                Option<String>,
                Option<String>,
                String,
                String,
                String,
            );
            let raw: Option<Raw> = conn
                .query_row(
                    "SELECT job_id, attempt_id, issue_number, claim_state,
                            lane_state, decision, recovery_action, stage,
                            stage_attempt_id, lease_id, cooldown_id,
                            workpad_comment_id, branch_name, pr_number,
                            pr_url, worktree_path, container_id, session_id,
                            reconciled_at, created_at, updated_at
                     FROM reconciliation_state WHERE job_id=?1",
                    [&id],
                    |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                            r.get(6)?,
                            r.get(7)?,
                            r.get::<_, Option<String>>(8)?,
                            r.get::<_, Option<String>>(9)?,
                            r.get::<_, Option<String>>(10)?,
                            r.get::<_, Option<String>>(11)?,
                            r.get::<_, Option<String>>(12)?,
                            r.get::<_, Option<String>>(13)?,
                            r.get::<_, Option<String>>(14)?,
                            r.get::<_, Option<String>>(15)?,
                            r.get::<_, Option<String>>(16)?,
                            r.get::<_, Option<String>>(17)?,
                            r.get(18)?,
                            r.get(19)?,
                            r.get(20)?,
                        ))
                    },
                )
                .optional()
                .context("get_reconciliation_state")?;
            let Some(t) = raw else {
                return Ok(None);
            };
            let claim_state = JobClaimState::from_str(&t.3)
                .map_err(|e| anyhow::anyhow!("decoding reconciliation_state.claim_state: {e}"))?;
            let lane_state = LaneState::from_str(&t.4)
                .map_err(|e| anyhow::anyhow!("decoding reconciliation_state.lane_state: {e}"))?;
            let decision = ReconciliationDecision::from_str(&t.5)
                .map_err(|e| anyhow::anyhow!("decoding reconciliation_state.decision: {e}"))?;
            let recovery_action = RecoveryAction::from_str(&t.6).map_err(|e| {
                anyhow::anyhow!("decoding reconciliation_state.recovery_action: {e}")
            })?;
            Ok(Some(ReconciliationStateRow {
                job_id: t.0,
                attempt_id: t.1,
                issue_number: t.2,
                claim_state,
                lane_state,
                decision,
                recovery_action,
                stage: t.7,
                stage_attempt_id: t.8,
                lease_id: t.9,
                cooldown_id: t.10,
                workpad_comment_id: t.11,
                branch_name: t.12,
                pr_number: t.13,
                pr_url: t.14,
                worktree_path: t.15,
                container_id: t.16,
                session_id: t.17,
                reconciled_at: t.18,
                created_at: t.19,
                updated_at: t.20,
            }))
        })
        .await
        .context("spawn_blocking get_reconciliation_state")?
    }

    /// #71: append one `reconciliation_decisions` transition-log row
    /// (generate a v4 uuid `decision_id`, return it). Append-only — the
    /// log is never mutated. `rationale` is stored VERBATIM (operator-safe
    /// contract is the caller's; the store does not transform it).
    pub async fn record_reconciliation_decision(
        &self,
        d: &ReconciliationDecisionInput,
        now: &str,
    ) -> Result<String> {
        use rusqlite::params;
        let decision_id = uuid::Uuid::new_v4().to_string();
        let pool = self.pool.clone();
        let d = d.clone();
        let now = now.to_string();
        let decision_id_clone = decision_id.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let mut conn = pool.lock().expect("state store mutex poisoned");
            let tx = conn
                .transaction()
                .context("begin record_reconciliation_decision tx")?;
            tx.execute(
                "INSERT INTO reconciliation_decisions
                   (decision_id, job_id, attempt_id, issue_number,
                    from_claim_state, to_claim_state, from_lane_state,
                    to_lane_state, decision, recovery_action, stage,
                    stage_attempt_id, rationale, created_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
                params![
                    decision_id_clone,
                    d.job_id,
                    d.attempt_id,
                    d.issue_number,
                    d.from_claim_state.map(|s| s.as_str()),
                    d.to_claim_state.as_str(),
                    d.from_lane_state.map(|s| s.as_str()),
                    d.to_lane_state.as_str(),
                    d.decision.as_str(),
                    d.recovery_action.as_str(),
                    d.stage,
                    d.stage_attempt_id,
                    d.rationale,
                    now,
                ],
            )
            .context("insert reconciliation_decisions row")?;
            tx.commit()
                .context("commit record_reconciliation_decision")?;
            Ok(())
        })
        .await
        .context("spawn_blocking record_reconciliation_decision")??;
        Ok(decision_id)
    }

    /// #71: all `reconciliation_decisions` rows for `job_id`, ordered
    /// `created_at ASC, rowid ASC` (the append order). Stored enum
    /// tokens are parsed via `FromStr`; an unparseable token is a loud
    /// `Err`.
    pub async fn list_reconciliation_decisions(
        &self,
        job_id: &str,
    ) -> Result<Vec<ReconciliationDecisionRow>> {
        use crate::reconciliation::{
            JobClaimState, LaneState, ReconciliationDecision, RecoveryAction,
        };
        use std::str::FromStr;
        let pool = self.pool.clone();
        let id = job_id.to_string();
        tokio::task::spawn_blocking(move || -> Result<Vec<ReconciliationDecisionRow>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let mut stmt = conn
                .prepare(
                    "SELECT decision_id, job_id, attempt_id, issue_number,
                            from_claim_state, to_claim_state, from_lane_state,
                            to_lane_state, decision, recovery_action, stage,
                            stage_attempt_id, rationale, created_at
                     FROM reconciliation_decisions WHERE job_id=?1
                     ORDER BY created_at ASC, rowid ASC",
                )
                .context("prepare list_reconciliation_decisions")?;
            type Raw = (
                String,
                String,
                String,
                i64,
                Option<String>,
                String,
                Option<String>,
                String,
                String,
                String,
                String,
                Option<String>,
                String,
                String,
            );
            let rows = stmt
                .query_map([&id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, Option<String>>(6)?,
                        r.get::<_, String>(7)?,
                        r.get::<_, String>(8)?,
                        r.get::<_, String>(9)?,
                        r.get::<_, String>(10)?,
                        r.get::<_, Option<String>>(11)?,
                        r.get::<_, String>(12)?,
                        r.get::<_, String>(13)?,
                    ))
                })
                .context("query_map list_reconciliation_decisions")?;
            let mut out = Vec::new();
            for row in rows {
                let t: Raw = row.context("decode reconciliation_decisions row")?;
                let from_claim_state = match t.4 {
                    None => None,
                    Some(s) => Some(JobClaimState::from_str(&s).map_err(|e| {
                        anyhow::anyhow!("decoding reconciliation_decisions.from_claim_state: {e}")
                    })?),
                };
                let to_claim_state = JobClaimState::from_str(&t.5).map_err(|e| {
                    anyhow::anyhow!("decoding reconciliation_decisions.to_claim_state: {e}")
                })?;
                let from_lane_state = match t.6 {
                    None => None,
                    Some(s) => Some(LaneState::from_str(&s).map_err(|e| {
                        anyhow::anyhow!("decoding reconciliation_decisions.from_lane_state: {e}")
                    })?),
                };
                let to_lane_state = LaneState::from_str(&t.7).map_err(|e| {
                    anyhow::anyhow!("decoding reconciliation_decisions.to_lane_state: {e}")
                })?;
                let decision = ReconciliationDecision::from_str(&t.8).map_err(|e| {
                    anyhow::anyhow!("decoding reconciliation_decisions.decision: {e}")
                })?;
                let recovery_action = RecoveryAction::from_str(&t.9).map_err(|e| {
                    anyhow::anyhow!("decoding reconciliation_decisions.recovery_action: {e}")
                })?;
                out.push(ReconciliationDecisionRow {
                    decision_id: t.0,
                    job_id: t.1,
                    attempt_id: t.2,
                    issue_number: t.3,
                    from_claim_state,
                    to_claim_state,
                    from_lane_state,
                    to_lane_state,
                    decision,
                    recovery_action,
                    stage: t.10,
                    stage_attempt_id: t.11,
                    rationale: t.12,
                    created_at: t.13,
                });
            }
            Ok(out)
        })
        .await
        .context("spawn_blocking list_reconciliation_decisions")?
    }

    /// Issue #118 (Phase 2e Slice 1.3): persist (INSERT OR REPLACE) the
    /// claim-time Cluster Skill Bundle pin for `pin.job_id`. The bundle
    /// hash is the durable authority; `manifest_*` columns are audit-only
    /// identity (no publish path is persisted). The PK on `job_id`
    /// enforces 1:1 with a job — ordinary implementation jobs simply have
    /// no row, and `load_bundle_pin` returns `Ok(None)` for them.
    pub async fn persist_bundle_pin(
        &self,
        pin: &crate::cluster_skill_bundle_pin::BundlePinRecord,
    ) -> Result<()> {
        use rusqlite::params;
        let pool = self.pool.clone();
        let pin = pin.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let families_json = serde_json::to_string(&pin.required_output_families)
                .context("serializing required_output_families")?;
            let contract_wire = serde_json::to_string(&pin.manifest_contract_version)
                .context("serializing manifest_contract_version")?;
            // Strip JSON-quoted "v1" → v1 for human-readable column value.
            let contract = contract_wire.trim_matches('"').to_string();
            let conn = pool.lock().expect("state store mutex poisoned");
            conn.execute(
                "INSERT OR REPLACE INTO cluster_skill_bundle_pins (
                     job_id, bundle_hash, manifest_bundle_name, manifest_version,
                     manifest_contract_version, pinned_entrypoint,
                     required_output_families, pinned_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    pin.job_id,
                    pin.bundle_hash.as_wire_str(),
                    pin.manifest_bundle_name,
                    pin.manifest_version,
                    contract,
                    pin.pinned_entrypoint,
                    families_json,
                    pin.pinned_at,
                ],
            )
            .context("inserting cluster_skill_bundle_pins row")?;
            Ok(())
        })
        .await
        .context("spawn_blocking persist_bundle_pin")?
    }

    /// Issue #118: load the claim-time pin for `job_id`. Returns
    /// `Ok(None)` for ordinary implementation jobs that have no pin row.
    pub async fn load_bundle_pin(
        &self,
        job_id: &str,
    ) -> Result<Option<crate::cluster_skill_bundle_pin::BundlePinRecord>> {
        use crate::cluster_skill_bundle::{BundleHash, OutputFamily, SkillContractVersion};
        use crate::cluster_skill_bundle_pin::BundlePinRecord;
        let pool = self.pool.clone();
        let id = job_id.to_string();
        tokio::task::spawn_blocking(move || -> Result<Option<BundlePinRecord>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let mut stmt = conn
                .prepare(
                    "SELECT bundle_hash, manifest_bundle_name, manifest_version,
                            manifest_contract_version, pinned_entrypoint,
                            required_output_families, pinned_at
                     FROM cluster_skill_bundle_pins WHERE job_id = ?1",
                )
                .context("preparing load_bundle_pin")?;
            let row = stmt
                .query_row(rusqlite::params![id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                    ))
                })
                .optional()
                .context("querying cluster_skill_bundle_pins")?;
            let Some((
                bundle_hash_wire,
                bundle_name,
                version,
                contract,
                entrypoint,
                families_json,
                pinned_at,
            )) = row
            else {
                return Ok(None);
            };
            let hex = bundle_hash_wire
                .strip_prefix("sha256:")
                .ok_or_else(|| anyhow::anyhow!("bundle_hash missing sha256: prefix"))?
                .to_string();
            let contract_version: SkillContractVersion =
                serde_json::from_value(serde_json::Value::String(contract))
                    .context("parsing manifest_contract_version")?;
            let families: Vec<OutputFamily> = serde_json::from_str(&families_json)
                .context("parsing required_output_families")?;
            Ok(Some(BundlePinRecord {
                job_id: id,
                bundle_hash: BundleHash::from_sha256_hex(hex),
                manifest_bundle_name: bundle_name,
                manifest_version: version,
                manifest_contract_version: contract_version,
                pinned_entrypoint: entrypoint,
                required_output_families: families,
                pinned_at,
            }))
        })
        .await
        .context("spawn_blocking load_bundle_pin")?
    }
}

/// Linear migration set. Each tuple is `(target_version, SQL)`. The
/// runner applies migrations whose `target_version > current`,
/// in array order, each in its own transaction together with the
/// `INSERT INTO schema_version` row that marks it applied.
///
/// v1: workers table only. Future slices append new entries; do not
/// renumber.
const MIGRATIONS: &[(i64, &str)] = &[
    (
        1,
        "CREATE TABLE workers (
             id            TEXT NOT NULL PRIMARY KEY,
             last_seen_at  TEXT NOT NULL,
             last_payload  TEXT NOT NULL,
             stale         INTEGER NOT NULL DEFAULT 0
         );",
    ),
    (
        2,
        "CREATE TABLE jobs (
             job_id             TEXT NOT NULL PRIMARY KEY,
             attempt_id         TEXT NOT NULL,
             issue_number       INTEGER NOT NULL,
             state              TEXT NOT NULL,
             workflow_ref       TEXT NOT NULL,
             workflow_hash      TEXT NOT NULL,
             account            TEXT NOT NULL,
             lane               TEXT NOT NULL,
             stage              TEXT NOT NULL,
             workpad_comment_id TEXT NOT NULL,
             created_at         TEXT NOT NULL,
             updated_at         TEXT NOT NULL
         );
         CREATE INDEX jobs_issue_idx ON jobs(issue_number);",
    ),
    (
        3,
        // Issue #47: runtime durable columns. All TEXT NULL so existing
        // rows are unaffected (NULL at claim time; set by the lane via
        // set_job_runtime once the worktree/branch/container exist).
        "ALTER TABLE jobs ADD COLUMN worktree_path TEXT;
         ALTER TABLE jobs ADD COLUMN container_id TEXT;
         ALTER TABLE jobs ADD COLUMN stage_output_path TEXT;
         ALTER TABLE jobs ADD COLUMN branch_name TEXT;
         ALTER TABLE jobs ADD COLUMN pr_number TEXT;
         ALTER TABLE jobs ADD COLUMN pr_url TEXT;
         ALTER TABLE jobs ADD COLUMN last_heartbeat_at TEXT;",
    ),
    (
        4,
        // Issue #59 (Phase 2b/Slice 1): account inventory + stage-attempt
        // leases + append-only audit. ADDITIVE ONLY — no ALTER of `jobs`.
        // No FK constraints: the audit must survive job cleanup
        // (tombstone-not-delete); the one-active-lease-per-job and
        // per-account capacity invariants are enforced in the acquire
        // transaction, not by a DB constraint (the predicate is "active"
        // = released_at IS NULL).
        "CREATE TABLE accounts (
             account_id            TEXT NOT NULL PRIMARY KEY,
             alias                 TEXT NOT NULL,
             account_group         TEXT NOT NULL,
             provider              TEXT NOT NULL,
             credential_ref        TEXT NOT NULL,
             enabled               INTEGER NOT NULL,
             weight                INTEGER NOT NULL,
             max_concurrent_leases INTEGER NOT NULL,
             tombstoned            INTEGER NOT NULL DEFAULT 0,
             created_at            TEXT NOT NULL,
             updated_at            TEXT NOT NULL
         );
         CREATE TABLE stage_attempts (
             stage_attempt_id TEXT NOT NULL PRIMARY KEY,
             job_id           TEXT NOT NULL,
             attempt_id       TEXT NOT NULL,
             issue_number     INTEGER NOT NULL,
             stage            TEXT NOT NULL,
             account_id       TEXT NOT NULL,
             created_at       TEXT NOT NULL
         );
         CREATE INDEX stage_attempts_job_idx ON stage_attempts(job_id);
         CREATE TABLE account_leases (
             lease_id         TEXT NOT NULL PRIMARY KEY,
             account_id       TEXT NOT NULL,
             job_id           TEXT NOT NULL,
             attempt_id       TEXT NOT NULL,
             stage            TEXT NOT NULL,
             stage_attempt_id TEXT NOT NULL,
             account_alias    TEXT NOT NULL,
             account_group    TEXT NOT NULL,
             acquired_at      TEXT NOT NULL,
             expires_at       TEXT NOT NULL,
             heartbeat_at     TEXT,
             released_at      TEXT,
             release_reason   TEXT
         );
         CREATE INDEX account_leases_account_active_idx ON account_leases(account_id, released_at);
         CREATE INDEX account_leases_job_active_idx ON account_leases(job_id, released_at);
         CREATE TABLE account_audit_events (
             event_id         TEXT NOT NULL PRIMARY KEY,
             event_kind       TEXT NOT NULL,
             actor_kind       TEXT NOT NULL,
             actor_id         TEXT,
             account_id       TEXT,
             account_alias    TEXT,
             account_group    TEXT,
             lease_id         TEXT,
             stage_attempt_id TEXT,
             job_id           TEXT,
             detail           TEXT,
             created_at       TEXT NOT NULL
         );
         CREATE INDEX account_audit_events_account_idx ON account_audit_events(account_id);",
    ),
    (
        5,
        // Issue #60 (Phase 2b/Slice 2): token-exhaustion cooldown history.
        // ADDITIVE ONLY — no ALTER of prior tables. No FK: append-preserving
        // audit must survive account/job cleanup (the #59 D4 precedent).
        "CREATE TABLE account_cooldowns (
             cooldown_id         TEXT NOT NULL PRIMARY KEY,
             account_id          TEXT NOT NULL,
             account_alias       TEXT NOT NULL,
             account_group       TEXT NOT NULL,
             provider            TEXT NOT NULL,
             classifier_reason   TEXT NOT NULL,
             confidence          TEXT NOT NULL,
             source              TEXT NOT NULL,
             scope               TEXT NOT NULL,
             stage_attempt_id    TEXT,
             cooldown_started_at TEXT NOT NULL,
             cooldown_until      TEXT NOT NULL,
             cleared_at          TEXT,
             cleared_by          TEXT,
             clear_reason        TEXT,
             raw_evidence_ref    TEXT,
             created_at          TEXT NOT NULL
         );
         CREATE INDEX account_cooldowns_account_active_idx ON account_cooldowns(account_id, cleared_at, cooldown_until);",
    ),
    (
        6,
        // Issue #61 (Phase 2b/Slice 3): account selection policy + sanitized
        // selection audit. ADDITIVE ONLY — one nullable column on `accounts`
        // (the #47-v3 additive-column precedent; existing rows unaffected,
        // sync_accounts INSERT/UPDATE column lists byte-unchanged) + one new
        // table. No FK: append-preserving audit must survive job/account
        // cleanup (the #59 D4 / #60 D6 precedent).
        "ALTER TABLE accounts ADD COLUMN last_selected_at TEXT;
         CREATE TABLE account_selections (
             selection_id        TEXT NOT NULL PRIMARY KEY,
             job_id              TEXT NOT NULL,
             attempt_id          TEXT NOT NULL,
             stage               TEXT NOT NULL,
             policy_name         TEXT NOT NULL,
             eligible_count      INTEGER NOT NULL,
             excluded_count      INTEGER NOT NULL,
             selected_account_id TEXT,
             selected_alias      TEXT,
             selected_group      TEXT,
             selected_rank       INTEGER,
             diversity_outcome   TEXT NOT NULL,
             outcome_kind        TEXT NOT NULL,
             no_selection_reason TEXT,
             detail_ref          TEXT,
             created_at          TEXT NOT NULL
         );
         CREATE INDEX account_selections_job_idx ON account_selections(job_id);",
    ),
    (
        7,
        // Issue #63 (Phase 2b/Slice 5): Execute handoff + account reroute.
        // ADDITIVE ONLY. Two nullable columns on `stage_attempts` for the
        // AC5 retry-of linkage (the #47-v3 / #61-v6 additive-column
        // precedent — existing rows unaffected AND the FROZEN
        // acquire_stage_attempt_lease INSERT column list stays
        // byte-unchanged because it simply omits the new nullable
        // columns) + one new append-only table for the AC1/AC4/AC6
        // handoff decisions. No FK: the audit must survive job/account
        // cleanup (the #59 D4 / #60 D6 / #61 v6 precedent).
        "ALTER TABLE stage_attempts ADD COLUMN retry_of_stage_attempt_id TEXT;
         ALTER TABLE stage_attempts ADD COLUMN attempt_kind TEXT;
         CREATE TABLE handoff_events (
             handoff_id           TEXT NOT NULL PRIMARY KEY,
             job_id               TEXT NOT NULL,
             issue_number         INTEGER NOT NULL,
             stage                TEXT NOT NULL,
             from_stage_attempt_id TEXT NOT NULL,
             to_stage_attempt_id  TEXT,
             handoff_safety       TEXT NOT NULL,
             decision             TEXT NOT NULL,
             manifest_path        TEXT,
             restricted_evidence_ref TEXT,
             detail               TEXT,
             created_at           TEXT NOT NULL
         );
         CREATE INDEX handoff_events_job_idx ON handoff_events(job_id);",
    ),
    (
        8,
        // Issue #71 (Phase 2c/Slice 1): durable reconciliation state model.
        // ADDITIVE ONLY — NO ALTER of `jobs` or any prior table (the
        // #59 D4 / #60 D6 / #61 v6 / #63 v7 precedent). Two new tables:
        // `reconciliation_state` (one row per job, INSERT-OR-REPLACE on the
        // job_id PK — `reconciled_at` IS the AC1 last-reconciled timestamp,
        // so NO jobs column is needed) and the append-only
        // `reconciliation_decisions` transition log. No FK: the decision
        // log must survive job cleanup (tombstone-not-delete). `rationale`
        // is operator-safe text only (Phase 2c invariant) — the caller
        // owns sanitization; persistence stores it verbatim.
        "CREATE TABLE reconciliation_state (
             job_id              TEXT NOT NULL PRIMARY KEY,
             attempt_id          TEXT NOT NULL,
             issue_number        INTEGER NOT NULL,
             claim_state         TEXT NOT NULL,
             lane_state          TEXT NOT NULL,
             decision            TEXT NOT NULL,
             recovery_action     TEXT NOT NULL,
             stage               TEXT NOT NULL,
             stage_attempt_id    TEXT,
             lease_id            TEXT,
             cooldown_id         TEXT,
             workpad_comment_id  TEXT,
             branch_name         TEXT,
             pr_number           TEXT,
             pr_url              TEXT,
             worktree_path       TEXT,
             container_id        TEXT,
             session_id          TEXT,
             reconciled_at       TEXT NOT NULL,
             created_at          TEXT NOT NULL,
             updated_at          TEXT NOT NULL
         );
         CREATE INDEX reconciliation_state_issue_idx ON reconciliation_state(issue_number);
         CREATE TABLE reconciliation_decisions (
             decision_id         TEXT NOT NULL PRIMARY KEY,
             job_id              TEXT NOT NULL,
             attempt_id          TEXT NOT NULL,
             issue_number        INTEGER NOT NULL,
             from_claim_state    TEXT,
             to_claim_state      TEXT NOT NULL,
             from_lane_state     TEXT,
             to_lane_state       TEXT NOT NULL,
             decision            TEXT NOT NULL,
             recovery_action     TEXT NOT NULL,
             stage               TEXT NOT NULL,
             stage_attempt_id    TEXT,
             rationale           TEXT NOT NULL,
             created_at          TEXT NOT NULL
         );
         CREATE INDEX reconciliation_decisions_job_idx ON reconciliation_decisions(job_id);",
    ),
    (
        9,
        // Issue #118 (Phase 2e Slice 1.3): claim-time Cluster Skill Bundle
        // pin durability. ADDITIVE ONLY — no ALTER of `jobs` or any prior
        // table (the #59 D4 / #60 D6 / #61 v6 / #63 v7 / #71 v8 precedent).
        // The PK on `job_id` enforces 1:1 with a job; ordinary
        // implementation jobs have no row (load_bundle_pin returns
        // Ok(None)) and stay free of bundle state. The bundle hash IS
        // authority — `manifest_*` columns are audit-only identity, and
        // no publish path is persisted (mutable paths must never be the
        // authority — see ADR Phase 2e Slice 1 #116 Addendum).
        "CREATE TABLE cluster_skill_bundle_pins (
             job_id                      TEXT NOT NULL PRIMARY KEY,
             bundle_hash                 TEXT NOT NULL,
             manifest_bundle_name        TEXT NOT NULL,
             manifest_version            TEXT NOT NULL,
             manifest_contract_version   TEXT NOT NULL,
             pinned_entrypoint           TEXT NOT NULL,
             required_output_families    TEXT NOT NULL,
             pinned_at                   TEXT NOT NULL
         );
         CREATE INDEX cluster_skill_bundle_pins_bundle_hash_idx
           ON cluster_skill_bundle_pins(bundle_hash);",
    ),
    (
        10,
        // Phase 2e Slice 2 (#132) dependency resolution cache. One row per
        // master-validated GitHub issue. The cache is audit-only and is
        // ALWAYS refreshed from GitHub via `is_cache_row_stale` before
        // dispatch eligibility is trusted (PRD #114 — "the resolution cache
        // is audit/cache, not the source of truth"). Ordinary issues that
        // never enter the dependency-aware pipeline have NO row.
        "CREATE TABLE dependency_resolution_cache (
             issue_number              INTEGER NOT NULL PRIMARY KEY,
             repo                      TEXT    NOT NULL,
             body_hash                 TEXT    NOT NULL,
             parse_status              TEXT    NOT NULL,
             parse_reason              TEXT,
             blockers_json             TEXT    NOT NULL,
             classification            TEXT    NOT NULL,
             classification_reason     TEXT,
             upstream_states_json      TEXT    NOT NULL,
             label_decision            TEXT    NOT NULL,
             label_decision_reason     TEXT,
             last_label_ops_json       TEXT    NOT NULL,
             check_time                TEXT    NOT NULL
         );
         CREATE INDEX dependency_resolution_cache_repo_idx
           ON dependency_resolution_cache(repo);",
    ),
];

/// Apply any pending migrations against `conn`. Creates the
/// `schema_version` book-keeping table on first run. Idempotent:
/// subsequent runs are no-ops once `MAX(version)` matches the highest
/// entry in `MIGRATIONS`.
pub fn run_migrations(conn: &mut Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_version (
             version INTEGER NOT NULL PRIMARY KEY
         );",
    )
    .context("creating schema_version table")?;
    let current: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_version",
            [],
            |row| row.get(0),
        )
        .context("reading current schema version")?;
    for (v, sql) in MIGRATIONS {
        if *v > current {
            let tx = conn
                .transaction()
                .with_context(|| format!("begin tx for migration v{v}"))?;
            tx.execute_batch(sql)
                .with_context(|| format!("applying migration v{v}"))?;
            tx.execute("INSERT INTO schema_version(version) VALUES (?1)", [v])
                .with_context(|| format!("recording migration v{v}"))?;
            tx.commit()
                .with_context(|| format!("commit migration v{v}"))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod v3_tests {
    use super::*;

    fn row(issue: i64, job: &str) -> JobRow {
        JobRow {
            job_id: job.to_string(),
            attempt_id: format!("{job}-att-1"),
            issue_number: issue,
            state: "claimed".to_string(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".to_string(),
            workflow_hash: "deadbeef".to_string(),
            account: "acct-1".to_string(),
            lane: "lane-0".to_string(),
            stage: "plan".to_string(),
            workpad_comment_id: "1001".to_string(),
            created_at: "2026-05-17T00:00:00Z".to_string(),
            updated_at: "2026-05-17T00:00:00Z".to_string(),
            worktree_path: None,
            container_id: None,
            stage_output_path: None,
            branch_name: None,
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: None,
        }
    }

    #[test]
    fn fresh_db_runs_v1_v2_v3_and_jobs_has_runtime_columns() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        run_migrations(&mut conn).unwrap();
        let version: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(version), 0) FROM schema_version",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(version, 10, "fresh DB ends at v10");
        let mut cols = conn
            .prepare("SELECT name FROM pragma_table_info('jobs') ORDER BY cid")
            .unwrap();
        let names: Vec<String> = cols
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        for c in [
            "worktree_path",
            "container_id",
            "stage_output_path",
            "branch_name",
            "pr_number",
            "pr_url",
            "last_heartbeat_at",
        ] {
            assert!(
                names.contains(&c.to_string()),
                "jobs has column {c}: {names:?}"
            );
        }
    }

    #[test]
    fn v3_is_idempotent_across_reruns() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        run_migrations(&mut conn).unwrap();
        run_migrations(&mut conn).unwrap();
        run_migrations(&mut conn).unwrap();
        let version: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(version), 0) FROM schema_version",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(version, 10, "re-running migrations stays at v10");
    }

    #[test]
    fn v2_db_upgrades_to_v3_preserving_rows() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE schema_version (version INTEGER NOT NULL PRIMARY KEY);")
            .unwrap();
        for (v, sql) in &MIGRATIONS[..2] {
            conn.execute_batch(sql).unwrap();
            conn.execute("INSERT INTO schema_version(version) VALUES (?1)", [v])
                .unwrap();
        }
        conn.execute(
            "INSERT INTO jobs (job_id, attempt_id, issue_number, state,
               workflow_ref, workflow_hash, account, lane, stage,
               workpad_comment_id, created_at, updated_at)
             VALUES ('j','j-1',47,'claimed','w@h','hash','a','0','plan',
               '1001','t','t')",
            [],
        )
        .unwrap();
        run_migrations(&mut conn).unwrap();
        let version: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(version), 0) FROM schema_version",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(version, 10);
        let (state, worktree): (String, Option<String>) = conn
            .query_row(
                "SELECT state, worktree_path FROM jobs WHERE job_id='j'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(state, "claimed", "pre-v3 row survived");
        assert_eq!(worktree, None, "new column is NULL for old rows");
    }

    #[tokio::test]
    async fn set_job_runtime_persists_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        store.claim_job(&row(47, "job-a")).await.unwrap();
        let before = store.find_job_by_issue(47).await.unwrap().unwrap();
        assert_eq!(before.worktree_path, None);
        assert_eq!(before.branch_name, None);
        let rt = RuntimeFields {
            worktree_path: Some("/tmp/wt/issue-47".into()),
            container_id: Some("ctr-abc".into()),
            stage_output_path: Some(".overmind/stages".into()),
            branch_name: Some("overmind/issue-47".into()),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: Some("2026-05-17T01:00:00Z".into()),
        };
        store.set_job_runtime("job-a", &rt).await.unwrap();
        let after = store.find_job_by_issue(47).await.unwrap().unwrap();
        assert_eq!(after.worktree_path.as_deref(), Some("/tmp/wt/issue-47"));
        assert_eq!(after.container_id.as_deref(), Some("ctr-abc"));
        assert_eq!(after.stage_output_path.as_deref(), Some(".overmind/stages"));
        assert_eq!(after.branch_name.as_deref(), Some("overmind/issue-47"));
        assert_eq!(after.pr_number, None);
        assert_eq!(after.pr_url, None);
        assert_eq!(
            after.last_heartbeat_at.as_deref(),
            Some("2026-05-17T01:00:00Z")
        );
        assert_eq!(after.state, "claimed");
        assert_eq!(after.stage, "plan");
    }

    #[tokio::test]
    async fn set_job_runtime_is_a_full_overwrite_clearing_prior_values() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        store.claim_job(&row(47, "job-a")).await.unwrap();
        // First call sets worktree_path/branch_name; pr_number stays NULL.
        let first = RuntimeFields {
            worktree_path: Some("/tmp/wt/issue-47".into()),
            container_id: Some("ctr-1".into()),
            stage_output_path: Some(".overmind/stages".into()),
            branch_name: Some("overmind/issue-47".into()),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: Some("2026-05-17T01:00:00Z".into()),
        };
        store.set_job_runtime("job-a", &first).await.unwrap();
        // Second call (the #50-style partial mistake): only pr_number/pr_url
        // set, the rest left None. The documented contract is a FULL
        // overwrite, so the previously-set fields MUST be cleared to NULL.
        let second = RuntimeFields {
            worktree_path: None,
            container_id: None,
            stage_output_path: None,
            branch_name: None,
            pr_number: Some("123".into()),
            pr_url: Some("https://github.com/x/y/pull/123".into()),
            last_heartbeat_at: None,
        };
        store.set_job_runtime("job-a", &second).await.unwrap();
        let after = store.find_job_by_issue(47).await.unwrap().unwrap();
        // Prior values cleared (full-overwrite contract, documented on
        // set_job_runtime) — pins the #50 partial-update footgun.
        assert_eq!(after.worktree_path, None, "prior worktree_path cleared");
        assert_eq!(after.container_id, None);
        assert_eq!(after.branch_name, None);
        assert_eq!(after.last_heartbeat_at, None);
        // The fields set in the second call persisted.
        assert_eq!(after.pr_number.as_deref(), Some("123"));
        assert_eq!(
            after.pr_url.as_deref(),
            Some("https://github.com/x/y/pull/123")
        );
        // State columns still untouched by set_job_runtime.
        assert_eq!(after.state, "claimed");
        assert_eq!(after.stage, "plan");
    }

    #[tokio::test]
    async fn set_job_runtime_on_missing_job_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        let rt = RuntimeFields {
            worktree_path: Some("/tmp/x".into()),
            container_id: None,
            stage_output_path: None,
            branch_name: None,
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: None,
        };
        let err = store.set_job_runtime("nope", &rt).await;
        assert!(err.is_err(), "updating a non-existent job must fail loudly");
    }

    #[tokio::test]
    async fn cluster_skill_bundle_pin_round_trips() {
        use crate::cluster_skill_bundle::{BundleHash, OutputFamily, SkillContractVersion};
        use crate::cluster_skill_bundle_pin::BundlePinRecord;
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        assert_eq!(store.load_bundle_pin("job-X").await.expect("load"), None);
        let pin = BundlePinRecord {
            job_id: "job-X".into(),
            bundle_hash: BundleHash::from_sha256_hex("a".repeat(64)),
            manifest_bundle_name: "cluster-skills".into(),
            manifest_version: "0.1.0".into(),
            manifest_contract_version: SkillContractVersion::V1,
            pinned_entrypoint: "to-issues".into(),
            required_output_families: vec![OutputFamily::IssueDependencyGraphV1],
            pinned_at: "2026-05-26T07:00:00.000Z".into(),
        };
        store.persist_bundle_pin(&pin).await.expect("persist");
        let back = store
            .load_bundle_pin("job-X")
            .await
            .expect("load")
            .expect("present");
        assert_eq!(back, pin);
    }

    #[tokio::test]
    async fn cluster_skill_bundle_pin_publishing_newer_hash_does_not_mutate_claim_time_pin() {
        use crate::cluster_skill_bundle::{BundleHash, OutputFamily, SkillContractVersion};
        use crate::cluster_skill_bundle_pin::BundlePinRecord;
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        let pin = BundlePinRecord {
            job_id: "job-Y".into(),
            bundle_hash: BundleHash::from_sha256_hex("a".repeat(64)),
            manifest_bundle_name: "cluster-skills".into(),
            manifest_version: "0.1.0".into(),
            manifest_contract_version: SkillContractVersion::V1,
            pinned_entrypoint: "to-issues".into(),
            required_output_families: vec![OutputFamily::IssueDependencyGraphV1],
            pinned_at: "2026-05-26T07:00:00.000Z".into(),
        };
        store.persist_bundle_pin(&pin).await.expect("persist");
        // Simulate publishing a newer bundle hash for a *different* job —
        // this MUST NOT mutate job-Y's claim-time pin row.
        let pin2 = BundlePinRecord {
            job_id: "job-Z".into(),
            bundle_hash: BundleHash::from_sha256_hex("b".repeat(64)),
            manifest_bundle_name: "cluster-skills".into(),
            manifest_version: "0.2.0".into(),
            manifest_contract_version: SkillContractVersion::V1,
            pinned_entrypoint: "to-issues".into(),
            required_output_families: vec![OutputFamily::IssueDependencyGraphV1],
            pinned_at: "2026-05-26T08:00:00.000Z".into(),
        };
        store.persist_bundle_pin(&pin2).await.expect("persist 2");
        let back_y = store
            .load_bundle_pin("job-Y")
            .await
            .expect("load")
            .expect("Y present");
        assert_eq!(
            back_y, pin,
            "job-Y pin must be byte-identical after job-Z publish"
        );
    }

    #[test]
    fn migration_v4_creates_phase2b_tables() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        super::run_migrations(&mut conn).unwrap();
        let version: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(version), 0) FROM schema_version",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            version, 10,
            "fresh DB ends at v10 (Phase 2e Slice 2 dependency_resolution_cache)"
        );
        for t in [
            "accounts",
            "stage_attempts",
            "account_leases",
            "account_audit_events",
        ] {
            let n: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    [t],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(n, 1, "table {t} exists after v4");
        }
        // jobs table is byte-unchanged (no ALTER in v4).
        let jobs_cols: i64 = conn
            .query_row("SELECT count(*) FROM pragma_table_info('jobs')", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(jobs_cols, 19, "jobs still has its 19 v1+v3 columns");
    }

    #[test]
    fn migration_v5_creates_cooldown_table() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        super::run_migrations(&mut conn).unwrap();
        let v: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(version),0) FROM schema_version",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(v, 10, "fresh DB ends at v10 (Phase 2e Slice 2 dependency_resolution_cache)");
        let n: i64 = conn.query_row("SELECT count(*) FROM sqlite_master WHERE type='table' AND name='account_cooldowns'", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
        // v4 tables still present (additive).
        for t in [
            "accounts",
            "stage_attempts",
            "account_leases",
            "account_audit_events",
        ] {
            let m: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    [t],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(m, 1, "table {t} still present");
        }
    }

    #[test]
    fn migration_v6_creates_selection_schema() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        super::run_migrations(&mut conn).unwrap();
        let v: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(version),0) FROM schema_version",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(v, 10, "fresh DB ends at v10 (Phase 2e Slice 2 dependency_resolution_cache)");
        let sel: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='account_selections'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(sel, 1, "account_selections table exists after v6");
        let col: i64 = conn
            .query_row(
                "SELECT count(*) FROM pragma_table_info('accounts') WHERE name='last_selected_at'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(col, 1, "accounts.last_selected_at column exists after v6");
        // v1–v5 tables still present (strictly additive).
        for t in [
            "accounts",
            "stage_attempts",
            "account_leases",
            "account_audit_events",
            "account_cooldowns",
        ] {
            let m: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    [t],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(m, 1, "table {t} still present after v6");
        }
    }

    #[test]
    fn migration_v7_creates_handoff_schema_additively() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        super::run_migrations(&mut conn).unwrap();
        let v: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(version),0) FROM schema_version",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(v, 10, "fresh DB ends at v10 (Phase 2e Slice 2 dependency_resolution_cache)");
        // new table present
        let h: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='handoff_events'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(h, 1, "handoff_events table exists after v7");
        // two new nullable columns on stage_attempts
        for c in ["retry_of_stage_attempt_id", "attempt_kind"] {
            let n: i64 = conn
                .query_row(
                    "SELECT count(*) FROM pragma_table_info('stage_attempts') WHERE name=?1",
                    [c],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(n, 1, "stage_attempts has column {c} after v7");
        }
        // v4-v6 tables still present (additive).
        for t in [
            "accounts",
            "stage_attempts",
            "account_leases",
            "account_audit_events",
            "account_cooldowns",
            "account_selections",
        ] {
            let m: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    [t],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(m, 1, "table {t} still present after v7");
        }
    }

    #[test]
    fn migration_v8_creates_reconciliation_schema_additively() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        run_migrations(&mut conn).unwrap();
        let v: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(version),0) FROM schema_version",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(v, 10, "fresh DB ends at v10 (Phase 2e Slice 2 dependency_resolution_cache)");
        // both new tables present and empty
        for t in ["reconciliation_state", "reconciliation_decisions"] {
            let n: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    [t],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(n, 1, "table {t} exists after v8");
            let rows: i64 = conn
                .query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(rows, 0, "table {t} is empty on a fresh DB");
        }
        // both new indexes present
        for ix in [
            "reconciliation_state_issue_idx",
            "reconciliation_decisions_job_idx",
        ] {
            let n: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='index' AND name=?1",
                    [ix],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(n, 1, "index {ix} exists after v8");
        }
        // jobs table is BYTE-UNCHANGED: still its 19 v1+v3 columns (no ALTER in v8).
        let jobs_cols: i64 = conn
            .query_row("SELECT count(*) FROM pragma_table_info('jobs')", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(
            jobs_cols, 19,
            "jobs still has its 19 v1+v3 columns (no v8 ALTER)"
        );
        // v1-v7 tables still present (strictly additive).
        for t in [
            "workers",
            "jobs",
            "accounts",
            "stage_attempts",
            "account_leases",
            "account_audit_events",
            "account_cooldowns",
            "account_selections",
            "handoff_events",
        ] {
            let m: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    [t],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(m, 1, "table {t} still present after v8");
        }
    }

    #[test]
    fn migration_v8_is_idempotent_across_three_reruns() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        run_migrations(&mut conn).unwrap();
        run_migrations(&mut conn).unwrap();
        run_migrations(&mut conn).unwrap();
        let v: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(version),0) FROM schema_version",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(v, 10, "re-running migrations stays at v10");
    }

    #[test]
    fn run_migrations_creates_dependency_resolution_cache_v10() {
        let mut conn = Connection::open_in_memory().unwrap();
        run_migrations(&mut conn).unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type='table' AND name='dependency_resolution_cache'",
            )
            .unwrap();
        let mut rows = stmt.query([]).unwrap();
        assert!(rows.next().unwrap().is_some(), "v10 must create dependency_resolution_cache");
        let v: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(version),0) FROM schema_version",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(v >= 10, "expected schema_version >= 10 after migrations, got {v}");
    }

    #[test]
    fn v7_db_with_phase2_rows_upgrades_to_v8_preserving_all_rows() {
        // Hand-build a v7 DB (apply MIGRATIONS[..7]), seed Phase-2/2a/2b
        // rows, then run_migrations to v8 and assert every old row is
        // still readable AND the new tables exist (AC7).
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE schema_version (version INTEGER NOT NULL PRIMARY KEY);")
            .unwrap();
        for (v, sql) in &MIGRATIONS[..7] {
            conn.execute_batch(sql).unwrap();
            conn.execute("INSERT INTO schema_version(version) VALUES (?1)", [v])
                .unwrap();
        }
        // Seed a jobs row (v2 shape).
        conn.execute(
            "INSERT INTO jobs (job_id, attempt_id, issue_number, state,
               workflow_ref, workflow_hash, account, lane, stage,
               workpad_comment_id, created_at, updated_at)
             VALUES ('j71','j71-att-1',71,'executing','w@h','hash','acct-1',
               'lane-0','plan','9001','t0','t0')",
            [],
        )
        .unwrap();
        // Seed an accounts row (v4 shape).
        conn.execute(
            "INSERT INTO accounts (account_id, alias, account_group, provider,
               credential_ref, enabled, weight, max_concurrent_leases,
               tombstoned, created_at, updated_at)
             VALUES ('acct-1','alias-a','group-a','prov','env:TOK',1,1,1,0,'t0','t0')",
            [],
        )
        .unwrap();
        // Seed a stage_attempts row (v4 shape).
        conn.execute(
            "INSERT INTO stage_attempts (stage_attempt_id, job_id, attempt_id,
               issue_number, stage, account_id, created_at)
             VALUES ('sa-1','j71','j71-att-1',71,'plan','acct-1','t0')",
            [],
        )
        .unwrap();
        // Seed an account_leases row (v4 shape).
        conn.execute(
            "INSERT INTO account_leases (lease_id, account_id, job_id,
               attempt_id, stage, stage_attempt_id, account_alias,
               account_group, acquired_at, expires_at)
             VALUES ('le-1','acct-1','j71','j71-att-1','plan','sa-1',
               'alias-a','group-a','t0','t9')",
            [],
        )
        .unwrap();
        // Upgrade to v8.
        run_migrations(&mut conn).unwrap();
        let v: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(version),0) FROM schema_version",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(v, 10, "v7 DB upgraded to v10");
        // Every seeded old row still readable.
        let (jstate, jstage): (String, String) = conn
            .query_row(
                "SELECT state, stage FROM jobs WHERE job_id='j71'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(jstate, "executing", "pre-v8 jobs row survived");
        assert_eq!(jstage, "plan");
        let alias: String = conn
            .query_row(
                "SELECT alias FROM accounts WHERE account_id='acct-1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(alias, "alias-a", "pre-v8 accounts row survived");
        let sa: String = conn
            .query_row(
                "SELECT stage FROM stage_attempts WHERE stage_attempt_id='sa-1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(sa, "plan", "pre-v8 stage_attempts row survived");
        let le: String = conn
            .query_row(
                "SELECT account_alias FROM account_leases WHERE lease_id='le-1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(le, "alias-a", "pre-v8 account_leases row survived");
        // New tables present and empty.
        for t in ["reconciliation_state", "reconciliation_decisions"] {
            let m: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    [t],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(m, 1, "new table {t} present after v7->v8 upgrade");
            let rows: i64 = conn
                .query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(rows, 0, "new table {t} empty after upgrade");
        }
    }

    // ── #62 (Slice 4) ──────────────────────────────────────────────────────

    #[tokio::test]
    async fn job_has_active_lease_true_after_acquire_false_after_release() {
        use crate::accounts::AccountSnapshotInput;
        use crate::accounts::{AuditActorKind, LeaseAcquireOutcome, LeaseRequest, ReleaseReason};

        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();

        // Sync one account.
        store
            .sync_accounts(
                &[AccountSnapshotInput {
                    account_id: "acct-62a".to_string(),
                    alias: "Alpha62".to_string(),
                    group: "team-alpha".to_string(),
                    provider: "claude".to_string(),
                    credential_ref: "env:ACCT".to_string(),
                    enabled: true,
                    weight: 1,
                    max_concurrent_leases: 2,
                }],
                AuditActorKind::Master,
                "2026-05-19T00:00:00Z",
            )
            .await
            .unwrap();

        // Claim the job.
        store.claim_job(&row(700, "job-700")).await.unwrap();

        // Before acquire: no active lease.
        assert!(!store.job_has_active_lease("job-700").await.unwrap());

        // Acquire a lease.
        let outcome = store
            .acquire_stage_attempt_lease(
                &LeaseRequest {
                    job_id: "job-700".to_string(),
                    attempt_id: "job-700-att-1".to_string(),
                    issue_number: 700,
                    stage: "plan".to_string(),
                    account_id: "acct-62a".to_string(),
                },
                "2026-05-19T00:01:00Z",
                "2026-05-19T02:01:00Z",
            )
            .await
            .unwrap();
        let lease_id = match outcome {
            LeaseAcquireOutcome::Acquired(a) => {
                assert_eq!(a.account_id, "acct-62a");
                a.lease_id
            }
            other => panic!("expected Acquired, got {other:?}"),
        };

        // After acquire: has active lease.
        assert!(store.job_has_active_lease("job-700").await.unwrap());

        // Unknown job: always false.
        assert!(!store.job_has_active_lease("nope").await.unwrap());

        // Release the lease.
        store
            .release_lease(
                &lease_id,
                ReleaseReason::Completed,
                "2026-05-19T01:00:00Z",
                None,
            )
            .await
            .unwrap();

        // After release: no active lease.
        assert!(!store.job_has_active_lease("job-700").await.unwrap());
    }

    #[tokio::test]
    async fn latest_selection_for_job_returns_most_recent() {
        use crate::account_selector::SelectionRecordInput;
        use crate::accounts::{AccountSnapshotInput, AuditActorKind};

        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();

        // Sync one account and claim the job.
        store
            .sync_accounts(
                &[AccountSnapshotInput {
                    account_id: "acct-62b".to_string(),
                    alias: "Beta62".to_string(),
                    group: "team-beta".to_string(),
                    provider: "claude".to_string(),
                    credential_ref: "env:ACCT".to_string(),
                    enabled: true,
                    weight: 1,
                    max_concurrent_leases: 2,
                }],
                AuditActorKind::Master,
                "2026-05-19T00:00:00Z",
            )
            .await
            .unwrap();
        store.claim_job(&row(701, "job-701")).await.unwrap();

        // Record first selection (earlier, all_cooldown).
        store
            .record_selection(
                &SelectionRecordInput {
                    job_id: "job-701".to_string(),
                    attempt_id: "job-701-att-1".to_string(),
                    stage: "plan".to_string(),
                    policy_name: "p-default".to_string(),
                    eligible_count: 0,
                    excluded_count: 1,
                    selected_account_id: None,
                    selected_alias: None,
                    selected_group: None,
                    selected_rank: None,
                    diversity_outcome: "not_applicable".to_string(),
                    outcome_kind: "all_cooldown".to_string(),
                    no_selection_reason: Some("all_cooldown".to_string()),
                },
                "per-account-detail-early",
                "2026-05-19T00:02:00Z",
            )
            .await
            .unwrap();

        // Record second selection (later, selected).
        store
            .record_selection(
                &SelectionRecordInput {
                    job_id: "job-701".to_string(),
                    attempt_id: "job-701-att-1".to_string(),
                    stage: "plan".to_string(),
                    policy_name: "p-default".to_string(),
                    eligible_count: 1,
                    excluded_count: 0,
                    selected_account_id: Some("acct-62b".to_string()),
                    selected_alias: Some("Beta62".to_string()),
                    selected_group: Some("team-beta".to_string()),
                    selected_rank: Some(1),
                    diversity_outcome: "not_applicable".to_string(),
                    outcome_kind: "selected".to_string(),
                    no_selection_reason: None,
                },
                "per-account-detail-late",
                "2026-05-19T00:03:00Z",
            )
            .await
            .unwrap();

        // latest_selection_for_job returns the LATER row.
        let latest = store
            .latest_selection_for_job("job-701")
            .await
            .unwrap()
            .expect("must have a row");
        assert_eq!(latest.outcome_kind, "selected", "must return the later row");

        // Unknown job: None.
        assert!(store
            .latest_selection_for_job("nope")
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn list_active_cooldowns_and_earliest_until() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        store
            .sync_accounts(
                &[
                    crate::accounts::AccountSnapshotInput {
                        account_id: "acct-a".to_string(),
                        alias: "Alpha".to_string(),
                        group: "team-a".to_string(),
                        provider: "claude".to_string(),
                        credential_ref: "env:A".to_string(),
                        enabled: true,
                        weight: 1,
                        max_concurrent_leases: 2,
                    },
                    crate::accounts::AccountSnapshotInput {
                        account_id: "acct-b".to_string(),
                        alias: "Bravo".to_string(),
                        group: "team-b".to_string(),
                        provider: "claude".to_string(),
                        credential_ref: "env:B".to_string(),
                        enabled: true,
                        weight: 1,
                        max_concurrent_leases: 2,
                    },
                ],
                crate::accounts::AuditActorKind::Master,
                "2026-05-19T00:00:00.000Z",
            )
            .await
            .unwrap();
        // acct-a expires earlier than acct-b; an already-cleared row is excluded.
        store
            .record_cooldown(
                &crate::token_classifier::CooldownRecordInput {
                    account_id: "acct-a".to_string(),
                    provider: "claude".to_string(),
                    classifier_reason: "rate_limited".to_string(),
                    confidence: "high".to_string(),
                    source: "http_status".to_string(),
                    stage_attempt_id: None,
                    cooldown_started_at: "2026-05-19T00:00:00.000Z".to_string(),
                    cooldown_until: "2099-01-01T00:00:00.000Z".to_string(),
                    clamp_evidence: None,
                },
                None,
                "2026-05-19T00:00:00.000Z",
            )
            .await
            .unwrap();
        store
            .record_cooldown(
                &crate::token_classifier::CooldownRecordInput {
                    account_id: "acct-b".to_string(),
                    provider: "claude".to_string(),
                    classifier_reason: "quota_exhausted".to_string(),
                    confidence: "high".to_string(),
                    source: "fallback_pattern".to_string(),
                    stage_attempt_id: None,
                    cooldown_started_at: "2026-05-19T00:00:00.000Z".to_string(),
                    cooldown_until: "2099-06-01T00:00:00.000Z".to_string(),
                    clamp_evidence: None,
                },
                None,
                "2026-05-19T00:00:00.000Z",
            )
            .await
            .unwrap();
        let active = store
            .list_active_cooldowns("2026-05-19T00:00:00.000Z")
            .await
            .unwrap();
        assert_eq!(active.len(), 2, "both cooldowns active");
        let earliest = store
            .earliest_active_cooldown_until("2026-05-19T00:00:00.000Z")
            .await
            .unwrap();
        assert_eq!(
            earliest.as_deref(),
            Some("2099-01-01T00:00:00.000Z"),
            "next_retry_at = MIN(cooldown_until)"
        );
        // After both expire (now in the far future) nothing is active.
        let none_active = store
            .list_active_cooldowns("2099-12-31T00:00:00.000Z")
            .await
            .unwrap();
        assert!(none_active.is_empty(), "all expired -> none active");
        assert_eq!(
            store
                .earliest_active_cooldown_until("2099-12-31T00:00:00.000Z")
                .await
                .unwrap(),
            None,
            "no active cooldown -> None"
        );
    }

    #[tokio::test]
    async fn list_disabled_snapshot_count_excludes_enabled_and_tombstoned() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        store
            .sync_accounts(
                &[crate::accounts::AccountSnapshotInput {
                    account_id: "acct-a".to_string(),
                    alias: "Alpha".to_string(),
                    group: "team-a".to_string(),
                    provider: "claude".to_string(),
                    credential_ref: "env:A".to_string(),
                    enabled: false,
                    weight: 1,
                    max_concurrent_leases: 2,
                }],
                crate::accounts::AuditActorKind::Master,
                "2026-05-19T00:00:00.000Z",
            )
            .await
            .unwrap();
        assert_eq!(
            store.list_disabled_snapshot_count().await.unwrap(),
            1,
            "one disabled, not tombstoned -> count 1"
        );
    }

    #[tokio::test]
    async fn set_account_enabled_flips_state_and_appends_audit() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        store
            .sync_accounts(
                &[crate::accounts::AccountSnapshotInput {
                    account_id: "acct-a".to_string(),
                    alias: "Alpha".to_string(),
                    group: "team-a".to_string(),
                    provider: "claude".to_string(),
                    credential_ref: "env:A".to_string(),
                    enabled: true,
                    weight: 1,
                    max_concurrent_leases: 2,
                }],
                crate::accounts::AuditActorKind::Master,
                "2026-05-19T00:00:00.000Z",
            )
            .await
            .unwrap();
        // disable: true -> false, audit appended
        let out = store
            .set_account_enabled(
                "acct-a",
                false,
                crate::accounts::AuditActorKind::Operator,
                "2026-05-19T00:00:01.000Z",
                None,
            )
            .await
            .unwrap();
        assert_eq!(out, AccountEnableOutcome::Changed);
        let snap = store.get_account_snapshot("acct-a").await.unwrap().unwrap();
        assert!(!snap.enabled, "account disabled");
        let detail = store
            .latest_audit_detail_for_account("acct-a")
            .await
            .unwrap()
            .expect("an audit detail");
        assert!(
            detail.contains("enabled true->false"),
            "old/new state in detail: {detail:?}"
        );
        assert_ne!(
            detail, "[redacted]",
            "operator-composed detail not redacted"
        );
        // re-disable is idempotent -> Unchanged, no flip
        let out2 = store
            .set_account_enabled(
                "acct-a",
                false,
                crate::accounts::AuditActorKind::Operator,
                "2026-05-19T00:00:02.000Z",
                None,
            )
            .await
            .unwrap();
        assert_eq!(out2, AccountEnableOutcome::Unchanged);
        // enable again: false -> true
        let out3 = store
            .set_account_enabled(
                "acct-a",
                true,
                crate::accounts::AuditActorKind::Operator,
                "2026-05-19T00:00:03.000Z",
                None,
            )
            .await
            .unwrap();
        assert_eq!(out3, AccountEnableOutcome::Changed);
        assert!(
            store
                .get_account_snapshot("acct-a")
                .await
                .unwrap()
                .unwrap()
                .enabled,
            "account re-enabled"
        );
        // unknown account -> NotFound (no panic, no audit)
        let out4 = store
            .set_account_enabled(
                "nope",
                true,
                crate::accounts::AuditActorKind::Operator,
                "2026-05-19T00:00:04.000Z",
                None,
            )
            .await
            .unwrap();
        assert_eq!(out4, AccountEnableOutcome::NotFound);
    }
}

#[cfg(test)]
mod recon_tests {
    use super::*;
    use crate::reconciliation::{JobClaimState, LaneState, ReconciliationDecision, RecoveryAction};

    fn full_row(job: &str) -> ReconciliationStateRow {
        ReconciliationStateRow {
            job_id: job.to_string(),
            attempt_id: format!("{job}-att-1"),
            issue_number: 71,
            claim_state: JobClaimState::Active,
            lane_state: LaneState::Running,
            decision: ReconciliationDecision::Proceed,
            recovery_action: RecoveryAction::None,
            stage: "plan".to_string(),
            stage_attempt_id: Some("sa-1".to_string()),
            lease_id: Some("le-1".to_string()),
            cooldown_id: Some("cd-1".to_string()),
            workpad_comment_id: Some("9001".to_string()),
            branch_name: Some("overmind/issue-71".to_string()),
            pr_number: Some("123".to_string()),
            pr_url: Some("https://github.com/x/y/pull/123".to_string()),
            worktree_path: Some("/tmp/wt/issue-71".to_string()),
            container_id: Some("ctr-abc".to_string()),
            session_id: Some("sess-xyz".to_string()),
            reconciled_at: "2026-05-19T00:00:00.000Z".to_string(),
            created_at: "2026-05-19T00:00:00.000Z".to_string(),
            updated_at: "2026-05-19T00:00:00.000Z".to_string(),
        }
    }

    #[tokio::test]
    async fn upsert_then_get_round_trips_all_ac5_reference_fields() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        let r = full_row("job-a");
        store.upsert_reconciliation_state(&r).await.unwrap();
        let got = store
            .get_reconciliation_state("job-a")
            .await
            .unwrap()
            .expect("row present");
        assert_eq!(got.job_id, "job-a");
        assert_eq!(got.attempt_id, "job-a-att-1");
        assert_eq!(got.issue_number, 71);
        assert_eq!(got.claim_state, JobClaimState::Active);
        assert_eq!(got.lane_state, LaneState::Running);
        assert_eq!(got.decision, ReconciliationDecision::Proceed);
        assert_eq!(got.recovery_action, RecoveryAction::None);
        assert_eq!(got.stage, "plan");
        assert_eq!(got.stage_attempt_id.as_deref(), Some("sa-1"));
        assert_eq!(got.lease_id.as_deref(), Some("le-1"));
        assert_eq!(got.cooldown_id.as_deref(), Some("cd-1"));
        assert_eq!(got.workpad_comment_id.as_deref(), Some("9001"));
        assert_eq!(got.branch_name.as_deref(), Some("overmind/issue-71"));
        assert_eq!(got.pr_number.as_deref(), Some("123"));
        assert_eq!(
            got.pr_url.as_deref(),
            Some("https://github.com/x/y/pull/123")
        );
        assert_eq!(got.worktree_path.as_deref(), Some("/tmp/wt/issue-71"));
        assert_eq!(got.container_id.as_deref(), Some("ctr-abc"));
        assert_eq!(got.session_id.as_deref(), Some("sess-xyz"));
        assert_eq!(got.reconciled_at, "2026-05-19T00:00:00.000Z");
    }

    #[tokio::test]
    async fn upsert_then_get_round_trips_with_all_optional_fields_none() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        let mut r = full_row("job-b");
        r.stage_attempt_id = None;
        r.lease_id = None;
        r.cooldown_id = None;
        r.workpad_comment_id = None;
        r.branch_name = None;
        r.pr_number = None;
        r.pr_url = None;
        r.worktree_path = None;
        r.container_id = None;
        r.session_id = None;
        r.claim_state = JobClaimState::RecoveryNeeded;
        r.lane_state = LaneState::AttachNeeded;
        r.decision = ReconciliationDecision::PendingAttach;
        r.recovery_action = RecoveryAction::AttachManually;
        store.upsert_reconciliation_state(&r).await.unwrap();
        let got = store
            .get_reconciliation_state("job-b")
            .await
            .unwrap()
            .expect("row present");
        assert_eq!(got.claim_state, JobClaimState::RecoveryNeeded);
        assert_eq!(got.lane_state, LaneState::AttachNeeded);
        assert_eq!(got.decision, ReconciliationDecision::PendingAttach);
        assert_eq!(got.recovery_action, RecoveryAction::AttachManually);
        assert_eq!(got.stage_attempt_id, None);
        assert_eq!(got.lease_id, None);
        assert_eq!(got.cooldown_id, None);
        assert_eq!(got.workpad_comment_id, None);
        assert_eq!(got.branch_name, None);
        assert_eq!(got.pr_number, None);
        assert_eq!(got.pr_url, None);
        assert_eq!(got.worktree_path, None);
        assert_eq!(got.container_id, None);
        assert_eq!(got.session_id, None);
    }

    #[tokio::test]
    async fn upsert_reconciliation_state_is_idempotent_preserving_created_at() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        // First upsert — establishes the original created_at (t0).
        let mut r1 = full_row("job-c");
        r1.created_at = "2026-05-19T00:00:00.000Z".to_string();
        r1.updated_at = "2026-05-19T00:00:00.000Z".to_string();
        store.upsert_reconciliation_state(&r1).await.unwrap();
        // Second upsert — same job_id, mutated fields, DIFFERENT created_at input
        // (a later timestamp). The store must keep the ORIGINAL created_at, not
        // overwrite it with this newer value.
        let mut r2 = full_row("job-c");
        r2.claim_state = JobClaimState::Stale;
        r2.lane_state = LaneState::Crashed;
        r2.decision = ReconciliationDecision::Requeue;
        r2.reconciled_at = "2026-05-19T01:00:00.000Z".to_string();
        r2.created_at = "2026-05-19T99:00:00.000Z".to_string(); // intentionally "later"
        r2.updated_at = "2026-05-19T01:00:00.000Z".to_string();
        store.upsert_reconciliation_state(&r2).await.unwrap();
        let got = store
            .get_reconciliation_state("job-c")
            .await
            .unwrap()
            .unwrap();
        // Mutable fields come from the 2nd call.
        assert_eq!(
            got.claim_state,
            JobClaimState::Stale,
            "upsert, not duplicate"
        );
        assert_eq!(got.lane_state, LaneState::Crashed);
        assert_eq!(got.decision, ReconciliationDecision::Requeue);
        assert_eq!(got.reconciled_at, "2026-05-19T01:00:00.000Z");
        assert_eq!(got.updated_at, "2026-05-19T01:00:00.000Z");
        // created_at is PRESERVED from the first upsert, not overwritten.
        assert_eq!(
            got.created_at, "2026-05-19T00:00:00.000Z",
            "created_at must be preserved from the first upsert, not reset to the 2nd call's value"
        );
        // The state upsert never appends to the decisions table.
        let n = store
            .list_reconciliation_decisions("job-c")
            .await
            .unwrap()
            .len();
        assert_eq!(n, 0, "upsert never writes a decision row");
    }

    #[tokio::test]
    async fn get_missing_job_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        assert!(store
            .get_reconciliation_state("nope")
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn record_then_list_decisions_in_created_then_rowid_order() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        let mk = |to_claim: JobClaimState, to_lane: LaneState| ReconciliationDecisionInput {
            job_id: "job-d".to_string(),
            attempt_id: "job-d-att-1".to_string(),
            issue_number: 71,
            from_claim_state: Some(JobClaimState::Active),
            to_claim_state: to_claim,
            from_lane_state: Some(LaneState::Running),
            to_lane_state: to_lane,
            decision: ReconciliationDecision::Proceed,
            recovery_action: RecoveryAction::None,
            stage: "plan".to_string(),
            stage_attempt_id: Some("sa-1".to_string()),
            // Operator-safe rationale ONLY (Phase 2c invariant): no raw
            // account id, no credential, no provider error, no email,
            // no billing/quota, no logs.
            rationale: "lane heartbeat fresh; proceeding".to_string(),
        };
        // Same `now` so ordering must fall back to rowid ASC.
        let now = "2026-05-19T00:00:00.000Z";
        let id1 = store
            .record_reconciliation_decision(&mk(JobClaimState::Stale, LaneState::Stuck), now)
            .await
            .unwrap();
        let id2 = store
            .record_reconciliation_decision(
                &mk(JobClaimState::RecoveryNeeded, LaneState::Retryable),
                now,
            )
            .await
            .unwrap();
        assert_ne!(id1, id2, "each decision gets a fresh uuid");
        let rows = store.list_reconciliation_decisions("job-d").await.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].decision_id, id1, "created_at ASC, rowid ASC");
        assert_eq!(rows[1].decision_id, id2);
        assert_eq!(rows[0].to_claim_state, JobClaimState::Stale);
        assert_eq!(rows[0].to_lane_state, LaneState::Stuck);
        assert_eq!(rows[0].from_claim_state, Some(JobClaimState::Active));
        assert_eq!(rows[0].from_lane_state, Some(LaneState::Running));
        assert_eq!(rows[0].decision, ReconciliationDecision::Proceed);
        assert_eq!(rows[0].recovery_action, RecoveryAction::None);
        assert_eq!(rows[0].stage, "plan");
        assert_eq!(rows[0].stage_attempt_id.as_deref(), Some("sa-1"));
        // Operator-safe rationale is stored VERBATIM (no silent
        // transform / redaction — the caller owns sanitization).
        assert_eq!(rows[0].rationale, "lane heartbeat fresh; proceeding");
        assert_eq!(rows[0].created_at, now);
        assert_eq!(rows[1].to_claim_state, JobClaimState::RecoveryNeeded);
        assert_eq!(rows[1].to_lane_state, LaneState::Retryable);
        // None from-states round-trip too.
        let mut none_from = mk(JobClaimState::Failed, LaneState::Failed);
        none_from.from_claim_state = None;
        none_from.from_lane_state = None;
        store
            .record_reconciliation_decision(&none_from, "2026-05-19T02:00:00.000Z")
            .await
            .unwrap();
        let rows2 = store.list_reconciliation_decisions("job-d").await.unwrap();
        assert_eq!(rows2.len(), 3);
        assert_eq!(rows2[2].from_claim_state, None);
        assert_eq!(rows2[2].from_lane_state, None);
    }

    #[tokio::test]
    async fn get_with_unparseable_stored_enum_is_a_loud_err_not_a_silent_default() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        let r = full_row("job-e");
        store.upsert_reconciliation_state(&r).await.unwrap();
        // Corrupt the stored claim_state to an out-of-set token using a
        // separate raw connection on the same DB file.
        {
            let conn = rusqlite::Connection::open(dir.path().join("state.db")).unwrap();
            conn.execute(
                "UPDATE reconciliation_state SET claim_state='not_a_state' WHERE job_id='job-e'",
                [],
            )
            .unwrap();
        }
        let err = store.get_reconciliation_state("job-e").await;
        assert!(
            err.is_err(),
            "an unparseable stored enum must be a loud Err, never a silent default"
        );
    }

    #[tokio::test]
    async fn ac7_phase2_seeded_rows_coexist_with_reconciliation_rows() {
        // A v8 DB (StateStore::open runs all migrations) with a Phase-2
        // jobs row AND a reconciliation_state row for the SAME job — both
        // readable, neither corrupts the other (AC7).
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        let jr = JobRow {
            job_id: "job-f".to_string(),
            attempt_id: "job-f-att-1".to_string(),
            issue_number: 71,
            state: "executing".to_string(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".to_string(),
            workflow_hash: "deadbeef".to_string(),
            account: "acct-1".to_string(),
            lane: "lane-0".to_string(),
            stage: "plan".to_string(),
            workpad_comment_id: "9001".to_string(),
            created_at: "2026-05-19T00:00:00Z".to_string(),
            updated_at: "2026-05-19T00:00:00Z".to_string(),
            worktree_path: None,
            container_id: None,
            stage_output_path: None,
            branch_name: None,
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: None,
        };
        store.claim_job(&jr).await.unwrap();
        store
            .upsert_reconciliation_state(&full_row("job-f"))
            .await
            .unwrap();
        // The Phase-2 jobs row is unchanged and still readable.
        let back = store.find_job_by_issue(71).await.unwrap().unwrap();
        assert_eq!(back.job_id, "job-f");
        assert_eq!(back.state, "executing");
        assert_eq!(back.stage, "plan");
        // The reconciliation row is independently readable.
        let rec = store
            .get_reconciliation_state("job-f")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rec.job_id, "job-f");
        assert_eq!(rec.claim_state, JobClaimState::Active);
    }

    fn nonterm_job(issue: i64, job: &str, state: &str, stage: &str) -> JobRow {
        JobRow {
            job_id: job.to_string(),
            attempt_id: format!("{job}-1"),
            issue_number: issue,
            state: state.to_string(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".to_string(),
            workflow_hash: "deadbeef".to_string(),
            account: "acct-seed".to_string(),
            lane: "lane-0".to_string(),
            stage: stage.to_string(),
            workpad_comment_id: format!("100{issue}"),
            created_at: "2026-05-19T00:00:00.000Z".to_string(),
            updated_at: "2026-05-19T00:00:00.000Z".to_string(),
            worktree_path: None,
            container_id: None,
            stage_output_path: None,
            branch_name: Some(format!("overmind/issue-{issue}")),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: None,
        }
    }

    #[tokio::test]
    async fn list_non_terminal_jobs_excludes_done_and_failed_orders_by_issue() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        store
            .claim_job(&nonterm_job(30, "job-30", "claimed", "plan"))
            .await
            .unwrap();
        store
            .claim_job(&nonterm_job(10, "job-10", "pending", "plan"))
            .await
            .unwrap();
        store
            .claim_job(&nonterm_job(20, "job-20", "pr_opened", "verify"))
            .await
            .unwrap();
        store
            .claim_job(&nonterm_job(40, "job-40", "done", "verify"))
            .await
            .unwrap();
        store
            .claim_job(&nonterm_job(50, "job-50", "failed", "execute"))
            .await
            .unwrap();
        store
            .claim_job(&nonterm_job(15, "job-15", "blocked", "plan"))
            .await
            .unwrap();

        let rows = store.list_non_terminal_jobs().await.unwrap();
        let issues: Vec<i64> = rows.iter().map(|r| r.issue_number).collect();
        assert_eq!(issues, vec![10, 15, 20, 30]);
        let j20 = rows.iter().find(|r| r.issue_number == 20).unwrap();
        assert_eq!(j20.job_id, "job-20");
        assert_eq!(j20.state, "pr_opened");
        assert_eq!(j20.stage, "verify");
        assert_eq!(j20.branch_name.as_deref(), Some("overmind/issue-20"));
    }

    #[tokio::test]
    async fn list_non_terminal_jobs_empty_when_all_terminal_or_none() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        assert!(store.list_non_terminal_jobs().await.unwrap().is_empty());
        store
            .claim_job(&nonterm_job(1, "job-1", "done", "verify"))
            .await
            .unwrap();
        store
            .claim_job(&nonterm_job(2, "job-2", "failed", "execute"))
            .await
            .unwrap();
        assert!(
            store.list_non_terminal_jobs().await.unwrap().is_empty(),
            "all-terminal => empty"
        );
    }

    fn alr_job(issue: i64, job: &str, state: &str, stage: &str) -> JobRow {
        JobRow {
            job_id: job.to_string(),
            attempt_id: format!("{job}-1"),
            issue_number: issue,
            state: state.to_string(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".to_string(),
            workflow_hash: "deadbeef".to_string(),
            account: "acct-seed".to_string(),
            lane: "lane-0".to_string(),
            stage: stage.to_string(),
            workpad_comment_id: format!("100{issue}"),
            created_at: "2026-05-19T00:00:00.000Z".to_string(),
            updated_at: "2026-05-19T00:00:00.000Z".to_string(),
            worktree_path: None,
            container_id: None,
            stage_output_path: None,
            branch_name: Some(format!("overmind/issue-{issue}")),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: None,
        }
    }

    async fn seed_acct(store: &StateStore, now: &str) {
        use crate::accounts::{AccountSnapshotInput, AuditActorKind};
        store
            .sync_accounts(
                &[AccountSnapshotInput {
                    account_id: "acct-seed".into(),
                    alias: "acct-seed-alias".into(),
                    group: "team-alpha".into(),
                    provider: "claude".into(),
                    credential_ref: "env:CLAUDE_TOKEN".into(),
                    enabled: true,
                    weight: 1,
                    max_concurrent_leases: 4,
                }],
                AuditActorKind::Master,
                now,
            )
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn active_lease_for_job_returns_the_single_unreleased_lease() {
        use crate::accounts::{LeaseAcquireOutcome, LeaseRequest};
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        let now = "2026-05-19T00:00:00.000Z";
        seed_acct(&store, now).await;
        store
            .claim_job(&alr_job(80, "job-80", "executing", "execute"))
            .await
            .unwrap();
        let acq = store
            .acquire_stage_attempt_lease(
                &LeaseRequest {
                    job_id: "job-80".into(),
                    attempt_id: "job-80-1".into(),
                    issue_number: 80,
                    stage: "execute".into(),
                    account_id: "acct-seed".into(),
                },
                now,
                "2026-05-19T01:00:00.000Z",
            )
            .await
            .unwrap();
        assert!(matches!(acq, LeaseAcquireOutcome::Acquired(_)));

        let row = store
            .active_lease_for_job("job-80")
            .await
            .unwrap()
            .expect("an unreleased lease must be found");
        assert_eq!(row.account_id, "acct-seed");
        assert_eq!(row.acquired_at, now);
        assert_eq!(row.expires_at, "2026-05-19T01:00:00.000Z");
        assert!(!row.lease_id.is_empty());
        // heartbeat_at == acquired_at == now right after acquire (the
        // lease INSERT writes heartbeat_at = now, not NULL).
        assert_eq!(row.heartbeat_at.as_deref(), Some(now));
    }

    #[tokio::test]
    async fn active_lease_for_job_none_when_no_lease_or_all_released() {
        use crate::accounts::{LeaseAcquireOutcome, LeaseRequest};
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        let now = "2026-05-19T00:00:00.000Z";
        // No lease at all.
        assert!(store
            .active_lease_for_job("job-nope")
            .await
            .unwrap()
            .is_none());
        // Acquire then release => no unreleased lease remains.
        seed_acct(&store, now).await;
        store
            .claim_job(&alr_job(81, "job-81", "executing", "execute"))
            .await
            .unwrap();
        let acq = store
            .acquire_stage_attempt_lease(
                &LeaseRequest {
                    job_id: "job-81".into(),
                    attempt_id: "job-81-1".into(),
                    issue_number: 81,
                    stage: "execute".into(),
                    account_id: "acct-seed".into(),
                },
                now,
                "2026-05-19T01:00:00.000Z",
            )
            .await
            .unwrap();
        let lease_id = match acq {
            LeaseAcquireOutcome::Acquired(a) => a.lease_id,
            other => panic!("expected Acquired, got {other:?}"),
        };
        store
            .release_lease(
                &lease_id,
                crate::accounts::ReleaseReason::Completed,
                "2026-05-19T00:30:00.000Z",
                None,
            )
            .await
            .unwrap();
        assert!(
            store
                .active_lease_for_job("job-81")
                .await
                .unwrap()
                .is_none(),
            "a released lease must NOT be returned (released_at IS NULL predicate)"
        );
    }
}
