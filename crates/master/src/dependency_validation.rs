//! Phase 2e Slice 2 (#132) Persisted Dependency Validation + Cache.
//!
//! PRD parent: #114. Slice plan:
//! `docs/superpowers/plans/2026-05-26-issue-132-persisted-dependency-validation-and-cache.md`
//!
//! Composes #130's parser/graph + #131's label decision engine on top of
//! #132's `IssueSource` seam. The entrypoint `validate_persisted_dependency_graph`
//! re-reads every issue body via the source seam, computes a body hash,
//! parses dependencies, classifies the in-memory graph, derives closure
//! state for every blocker from the persisted upstream, computes the
//! label decision, and writes one durable row per issue into the
//! migration-v10 `dependency_resolution_cache` table.
//!
//! The cache is AUDIT, not source of truth — `is_cache_row_stale` lets
//! the dispatch preflight (#134) demand a fresh re-read before promotion.

use crate::dependency_label_decision::BlockerClosureState;
use crate::dependency_source::{
    IssueFetchError, IssueLifecycleState, IssueStateReason, PersistedIssue,
};
use anyhow::{Context, Result};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Hex-lowercase sha256 of the persisted issue body. The cache stores
/// this value to detect drift between agent-drafted body and the body
/// GitHub actually persisted.
pub fn compute_body_hash(body: &str) -> String {
    let mut h = Sha256::new();
    h.update(body.as_bytes());
    let out = h.finalize();
    let mut s = String::with_capacity(64);
    for b in out.iter() {
        use std::fmt::Write as _;
        write!(&mut s, "{b:02x}").unwrap();
    }
    s
}

/// Map a persisted-issue fetch result + lifecycle state to a
/// `BlockerClosureState` per PRD #114.
///
/// `None` means the upstream was not even seen in the input map; this
/// surfaces as `MissingRef`. `Err(NotFound)` / `Err(Unauthorized)` /
/// `Err(Other)` are all conservative fail-closed: 404 ⇒ `MissingRef`,
/// 403/other ⇒ `UnreadableRef`. Closed-duplicate without a known target
/// is `ClosedDuplicateAmbiguous`.
pub fn derive_blocker_closure_state(
    fetched: Option<&std::result::Result<PersistedIssue, IssueFetchError>>,
    duplicate_target: Option<&PersistedIssue>,
) -> BlockerClosureState {
    let Some(result) = fetched else {
        return BlockerClosureState::MissingRef;
    };
    let issue = match result {
        Ok(i) => i,
        Err(IssueFetchError::NotFound) => return BlockerClosureState::MissingRef,
        Err(IssueFetchError::Unauthorized) | Err(IssueFetchError::Other(_)) => {
            return BlockerClosureState::UnreadableRef;
        }
    };
    match (issue.state, issue.state_reason) {
        (IssueLifecycleState::Open, _) => BlockerClosureState::Open,
        (IssueLifecycleState::Closed, Some(IssueStateReason::Completed))
        | (IssueLifecycleState::Closed, None) => BlockerClosureState::ClosedCompleted,
        (IssueLifecycleState::Closed, Some(IssueStateReason::NotPlanned)) => {
            BlockerClosureState::ClosedNotPlanned
        }
        (IssueLifecycleState::Closed, Some(IssueStateReason::Duplicate)) => match duplicate_target {
            None => BlockerClosureState::ClosedDuplicateAmbiguous,
            Some(t) => match (t.state, t.state_reason) {
                (IssueLifecycleState::Open, _) => BlockerClosureState::ClosedDuplicateStillOpen,
                (IssueLifecycleState::Closed, Some(IssueStateReason::Completed))
                | (IssueLifecycleState::Closed, None) => {
                    BlockerClosureState::ClosedDuplicateResolved
                }
                _ => BlockerClosureState::ClosedDuplicateAmbiguous,
            },
        },
    }
}

/// One durable row in the migration-v10 cache.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DependencyResolutionCacheRow {
    pub issue_number: u64,
    pub repo: String,
    pub body_hash: String,
    pub parse_status: String,
    pub parse_reason: Option<String>,
    /// JSON serialization of `Vec<DependencyRef>` (or `[]`).
    pub blockers_json: String,
    pub classification: String,
    pub classification_reason: Option<String>,
    /// JSON object: each blocker's `DependencyRef` (as JSON) -> closure-state wire.
    pub upstream_states_json: String,
    pub label_decision: String,
    pub label_decision_reason: Option<String>,
    /// JSON array of `{op,label}` records.
    pub last_label_ops_json: String,
    pub check_time: String,
}

/// Upsert a single cache row. Uses `INSERT OR REPLACE` semantics; the
/// primary key is `issue_number`. Same-issue subsequent calls overwrite.
pub fn upsert_dependency_resolution_cache_row(
    conn: &Connection,
    row: &DependencyResolutionCacheRow,
) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO dependency_resolution_cache (
            issue_number, repo, body_hash, parse_status, parse_reason,
            blockers_json, classification, classification_reason,
            upstream_states_json, label_decision, label_decision_reason,
            last_label_ops_json, check_time
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        rusqlite::params![
            row.issue_number as i64,
            row.repo,
            row.body_hash,
            row.parse_status,
            row.parse_reason,
            row.blockers_json,
            row.classification,
            row.classification_reason,
            row.upstream_states_json,
            row.label_decision,
            row.label_decision_reason,
            row.last_label_ops_json,
            row.check_time,
        ],
    )
    .context("upserting dependency_resolution_cache row")?;
    Ok(())
}

/// Load the cache row for `issue_number`, or `None` if no row exists.
pub fn load_dependency_resolution_cache_row(
    conn: &Connection,
    issue_number: u64,
) -> Result<Option<DependencyResolutionCacheRow>> {
    let mut stmt = conn
        .prepare(
            "SELECT issue_number, repo, body_hash, parse_status, parse_reason,
                    blockers_json, classification, classification_reason,
                    upstream_states_json, label_decision, label_decision_reason,
                    last_label_ops_json, check_time
             FROM dependency_resolution_cache
             WHERE issue_number = ?1",
        )
        .context("preparing load_dependency_resolution_cache_row")?;
    let mut rows = stmt
        .query(rusqlite::params![issue_number as i64])
        .context("querying load_dependency_resolution_cache_row")?;
    let Some(r) = rows.next().context("stepping cache row")? else {
        return Ok(None);
    };
    let row = DependencyResolutionCacheRow {
        issue_number: r.get::<_, i64>(0)? as u64,
        repo: r.get(1)?,
        body_hash: r.get(2)?,
        parse_status: r.get(3)?,
        parse_reason: r.get(4)?,
        blockers_json: r.get(5)?,
        classification: r.get(6)?,
        classification_reason: r.get(7)?,
        upstream_states_json: r.get(8)?,
        label_decision: r.get(9)?,
        label_decision_reason: r.get(10)?,
        last_label_ops_json: r.get(11)?,
        check_time: r.get(12)?,
    };
    Ok(Some(row))
}

/// `true` when the cache row should be refreshed from GitHub before
/// trusting it for dispatch eligibility. An unparseable `check_time` is
/// conservatively stale (fail-closed).
pub fn is_cache_row_stale(
    row: &DependencyResolutionCacheRow,
    now: chrono::DateTime<chrono::Utc>,
    max_age: chrono::Duration,
) -> bool {
    let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(&row.check_time) else {
        return true;
    };
    let parsed = parsed.with_timezone(&chrono::Utc);
    now.signed_duration_since(parsed) > max_age
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn body_hash_is_deterministic_and_64_hex_chars() {
        let h1 = compute_body_hash("## Blocked by\n\n- #42\n");
        let h2 = compute_body_hash("## Blocked by\n\n- #42\n");
        assert_eq!(h1, h2);
        assert_eq!(h1.len(), 64);
        assert!(h1.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn body_hash_differs_when_body_differs() {
        let h1 = compute_body_hash("## Blocked by\n\n- #42\n");
        let h2 = compute_body_hash("## Blocked by\n\n- #43\n");
        assert_ne!(h1, h2);
    }

    fn open_issue() -> PersistedIssue {
        PersistedIssue {
            repo: "Ciscodefran/overmind".into(),
            issue_number: 1,
            body: "x".into(),
            labels: HashSet::new(),
            state: IssueLifecycleState::Open,
            state_reason: None,
            duplicate_of: None,
        }
    }

    fn closed_with(reason: Option<IssueStateReason>) -> PersistedIssue {
        let mut p = open_issue();
        p.state = IssueLifecycleState::Closed;
        p.state_reason = reason;
        p
    }

    #[test]
    fn closure_open_maps_to_open() {
        let r = Ok(open_issue());
        let s = derive_blocker_closure_state(Some(&r), None);
        assert_eq!(s, BlockerClosureState::Open);
    }

    #[test]
    fn closure_closed_completed_maps_to_completed() {
        let r = Ok(closed_with(Some(IssueStateReason::Completed)));
        let s = derive_blocker_closure_state(Some(&r), None);
        assert_eq!(s, BlockerClosureState::ClosedCompleted);
    }

    #[test]
    fn closure_closed_no_reason_treated_as_completed() {
        let r = Ok(closed_with(None));
        let s = derive_blocker_closure_state(Some(&r), None);
        assert_eq!(s, BlockerClosureState::ClosedCompleted);
    }

    #[test]
    fn closure_closed_not_planned() {
        let r = Ok(closed_with(Some(IssueStateReason::NotPlanned)));
        let s = derive_blocker_closure_state(Some(&r), None);
        assert_eq!(s, BlockerClosureState::ClosedNotPlanned);
    }

    #[test]
    fn closure_closed_duplicate_no_target_is_ambiguous() {
        let r = Ok(closed_with(Some(IssueStateReason::Duplicate)));
        let s = derive_blocker_closure_state(Some(&r), None);
        assert_eq!(s, BlockerClosureState::ClosedDuplicateAmbiguous);
    }

    #[test]
    fn closure_closed_duplicate_target_open_is_still_open() {
        let r = Ok(closed_with(Some(IssueStateReason::Duplicate)));
        let target = open_issue();
        let s = derive_blocker_closure_state(Some(&r), Some(&target));
        assert_eq!(s, BlockerClosureState::ClosedDuplicateStillOpen);
    }

    #[test]
    fn closure_closed_duplicate_target_completed_is_resolved() {
        let r = Ok(closed_with(Some(IssueStateReason::Duplicate)));
        let target = closed_with(Some(IssueStateReason::Completed));
        let s = derive_blocker_closure_state(Some(&r), Some(&target));
        assert_eq!(s, BlockerClosureState::ClosedDuplicateResolved);
    }

    #[test]
    fn closure_closed_duplicate_target_not_planned_is_ambiguous() {
        let r = Ok(closed_with(Some(IssueStateReason::Duplicate)));
        let target = closed_with(Some(IssueStateReason::NotPlanned));
        let s = derive_blocker_closure_state(Some(&r), Some(&target));
        assert_eq!(s, BlockerClosureState::ClosedDuplicateAmbiguous);
    }

    #[test]
    fn closure_not_found_is_missing_ref() {
        let r = Err(IssueFetchError::NotFound);
        let s = derive_blocker_closure_state(Some(&r), None);
        assert_eq!(s, BlockerClosureState::MissingRef);
    }

    #[test]
    fn closure_unauthorized_is_unreadable_ref() {
        let r = Err(IssueFetchError::Unauthorized);
        let s = derive_blocker_closure_state(Some(&r), None);
        assert_eq!(s, BlockerClosureState::UnreadableRef);
    }

    #[test]
    fn closure_other_is_unreadable_ref_fail_closed() {
        let r = Err(IssueFetchError::Other("transient".into()));
        let s = derive_blocker_closure_state(Some(&r), None);
        assert_eq!(s, BlockerClosureState::UnreadableRef);
    }

    #[test]
    fn closure_unfetched_is_missing_ref() {
        let s = derive_blocker_closure_state(None, None);
        assert_eq!(s, BlockerClosureState::MissingRef);
    }

    fn sample_row(n: u64) -> DependencyResolutionCacheRow {
        DependencyResolutionCacheRow {
            issue_number: n,
            repo: "Ciscodefran/overmind".into(),
            body_hash: compute_body_hash("body"),
            parse_status: "root".into(),
            parse_reason: None,
            blockers_json: "[]".into(),
            classification: "root".into(),
            classification_reason: None,
            upstream_states_json: "{}".into(),
            label_decision: "ready".into(),
            label_decision_reason: None,
            last_label_ops_json: "[]".into(),
            check_time: "2026-05-26T13:00:00Z".into(),
        }
    }

    fn fresh_conn() -> Connection {
        let mut c = Connection::open_in_memory().unwrap();
        crate::state::run_migrations(&mut c).unwrap();
        c
    }

    #[test]
    fn cache_row_round_trips_via_upsert_and_load() {
        let conn = fresh_conn();
        let row = sample_row(130);
        upsert_dependency_resolution_cache_row(&conn, &row).unwrap();
        let loaded = load_dependency_resolution_cache_row(&conn, 130).unwrap();
        assert_eq!(loaded.as_ref(), Some(&row));
    }

    #[test]
    fn cache_row_upsert_overwrites_existing() {
        let conn = fresh_conn();
        let row_v1 = sample_row(130);
        upsert_dependency_resolution_cache_row(&conn, &row_v1).unwrap();
        let mut row_v2 = row_v1.clone();
        row_v2.body_hash = "new".repeat(8);
        upsert_dependency_resolution_cache_row(&conn, &row_v2).unwrap();
        let loaded = load_dependency_resolution_cache_row(&conn, 130).unwrap().unwrap();
        assert_eq!(loaded.body_hash, row_v2.body_hash);
    }

    #[test]
    fn cache_row_load_missing_returns_none() {
        let conn = fresh_conn();
        let loaded = load_dependency_resolution_cache_row(&conn, 9999).unwrap();
        assert_eq!(loaded, None);
    }

    #[test]
    fn is_cache_row_stale_within_max_age_is_false() {
        let row = sample_row(130);
        // check_time is 2026-05-26T13:00:00Z; now is 30s later, max 60s.
        let now = chrono::DateTime::parse_from_rfc3339("2026-05-26T13:00:30Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        assert!(!is_cache_row_stale(&row, now, chrono::Duration::seconds(60)));
    }

    #[test]
    fn is_cache_row_stale_past_max_age_is_true() {
        let row = sample_row(130);
        let now = chrono::DateTime::parse_from_rfc3339("2026-05-26T13:01:01Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        assert!(is_cache_row_stale(&row, now, chrono::Duration::seconds(60)));
    }

    #[test]
    fn is_cache_row_stale_unparseable_check_time_is_true_fail_closed() {
        let mut row = sample_row(130);
        row.check_time = "not a date".into();
        let now = chrono::Utc::now();
        assert!(is_cache_row_stale(&row, now, chrono::Duration::seconds(60)));
    }
}
