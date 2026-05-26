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

use crate::dependency_graph::{
    classify_dependency_graph, parse_dependency_block, DependencyBlockParseOutcome, DependencyRef,
    DependencyReasonCode, IssueDependencyClassification,
};
use crate::dependency_label_decision::{
    decide_issue_labels, BlockerClosureState, IssueLabelDecision, IssueLabelDecisionInput,
    LabelOperation,
};
use crate::dependency_source::{
    IssueFetchError, IssueLifecycleState, IssueSource, IssueStateReason, PersistedIssue,
};
use anyhow::{Context, Result};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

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
    /// JSON array of two-element `[ref_json, state_wire]` arrays. The
    /// first element is itself a canonical JSON-encoded `DependencyRef`
    /// (so consumers must `serde_json::from_str` it to recover the ref).
    /// We avoid a JSON object keyed by ref because `DependencyRef` is a
    /// struct, not a string, and JSON-object keys must be strings.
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

/// Validate every issue in `issues` against persisted GitHub state and
/// write the result to the migration-v10 cache.
///
/// For each input issue we re-read the body via `source.fetch`, parse it
/// with #130, classify the same-repo graph, derive closure state for
/// every blocker by ALSO fetching the upstream issue via the same source,
/// run #131's `decide_issue_labels`, and upsert one cache row.
///
/// Failure semantics:
/// * Per-issue fetch errors (404 / 403 / other) DO NOT propagate as
///   anyhow errors — they translate to `MissingRef` / `UnreadableRef`
///   via `derive_blocker_closure_state` and surface through the cache.
/// * Anyhow errors (DB failure, gh infra crash) DO propagate; the cache
///   may be partially written. The PRD explicitly forbids rolling back
///   already-created issues, so we do NOT wrap upserts in a single
///   transaction.
///
/// Returns the in-memory map for the caller's use (the cache row IS the
/// canonical durable record but the in-memory copy is convenient for
/// chaining into #133's reconciliation).
pub async fn validate_persisted_dependency_graph(
    repo: &str,
    issues: &[u64],
    source: &dyn IssueSource,
    conn: &Connection,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<HashMap<u64, DependencyResolutionCacheRow>> {
    // Step 1: re-read every input issue body + labels + state via the source.
    // Cache the fetch results so blockers that ALSO appear in `issues` reuse
    // the same persisted body (one fetch per issue per call).
    let mut fetched: HashMap<(String, u64), std::result::Result<PersistedIssue, IssueFetchError>> =
        HashMap::new();
    for &n in issues {
        let res = source.fetch(repo, n).await?;
        fetched.insert((repo.to_string(), n), res);
    }

    // Step 2: parse + classify the in-memory same-repo graph.
    let mut parse_outcomes: HashMap<u64, DependencyBlockParseOutcome> = HashMap::new();
    let mut bodies: HashMap<u64, String> = HashMap::new();
    let mut labels: HashMap<u64, HashSet<String>> = HashMap::new();
    // Track input-issue fetch failures so the cache row can record
    // `parse_status = "unreadable"` (distinguishing fetch failure from a
    // body that we read but failed to parse).
    let mut unreadable_self: HashMap<u64, IssueFetchError> = HashMap::new();
    for &n in issues {
        match fetched.get(&(repo.to_string(), n)) {
            Some(Ok(p)) => {
                let outcome = parse_dependency_block(&p.body);
                bodies.insert(n, p.body.clone());
                labels.insert(n, p.labels.clone());
                parse_outcomes.insert(n, outcome);
            }
            Some(Err(e)) => {
                unreadable_self.insert(n, e.clone());
                parse_outcomes.insert(
                    n,
                    DependencyBlockParseOutcome::Malformed {
                        reason: DependencyReasonCode::MalformedDependencyBlock,
                        detail: "input issue could not be fetched from source".into(),
                    },
                );
                bodies.insert(n, String::new());
                labels.insert(n, HashSet::new());
            }
            None => {
                // Should not happen — step 1 inserted every input issue.
                parse_outcomes.insert(
                    n,
                    DependencyBlockParseOutcome::Malformed {
                        reason: DependencyReasonCode::MalformedDependencyBlock,
                        detail: "input issue could not be fetched from source".into(),
                    },
                );
                bodies.insert(n, String::new());
                labels.insert(n, HashSet::new());
            }
        }
    }
    let classifications: HashMap<u64, IssueDependencyClassification> =
        classify_dependency_graph(parse_outcomes.clone());

    // Step 3: fetch upstream blockers that are NOT in the input set (so we
    // can derive their closure state). Same-source, same `repo` for same-repo
    // refs; cross-repo refs use the embedded owner/repo.
    let mut needed_upstream_fetches: HashSet<(String, u64)> = HashSet::new();
    for outcome in parse_outcomes.values() {
        if let DependencyBlockParseOutcome::Blockers { refs } = outcome {
            for r in refs {
                let key = match r {
                    DependencyRef::SameRepo { issue_number } => (repo.to_string(), *issue_number),
                    DependencyRef::CrossRepo { owner, repo: rname, issue_number } => {
                        (format!("{owner}/{rname}"), *issue_number)
                    }
                };
                if !fetched.contains_key(&key) {
                    needed_upstream_fetches.insert(key);
                }
            }
        }
    }
    for (r, n) in needed_upstream_fetches {
        let res = source.fetch(&r, n).await?;
        fetched.insert((r, n), res);
    }

    // Step 3b: any blocker we just fetched that turned out to be a closed-
    // duplicate with `duplicate_of = Some(target_ref)` needs the TARGET
    // persisted as well — otherwise `derive_blocker_closure_state` cannot
    // distinguish `ClosedDuplicateResolved` / `ClosedDuplicateStillOpen` /
    // `ClosedDuplicateAmbiguous` for that blocker.
    let mut needed_duplicate_target_fetches: HashSet<(String, u64)> = HashSet::new();
    for ((_r, _n), result) in fetched.iter() {
        if let Ok(p) = result {
            if let Some(target_ref) = &p.duplicate_of {
                let key = match target_ref {
                    DependencyRef::SameRepo { issue_number } => (repo.to_string(), *issue_number),
                    DependencyRef::CrossRepo { owner, repo: rname, issue_number } => {
                        (format!("{owner}/{rname}"), *issue_number)
                    }
                };
                if !fetched.contains_key(&key) {
                    needed_duplicate_target_fetches.insert(key);
                }
            }
        }
    }
    for (r, n) in needed_duplicate_target_fetches {
        let res = source.fetch(&r, n).await?;
        fetched.insert((r, n), res);
    }

    // Step 4: for each issue, derive per-blocker closure state, run #131,
    // build the cache row, upsert.
    let mut out: HashMap<u64, DependencyResolutionCacheRow> = HashMap::new();
    let check_time = now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    for &n in issues {
        let classification = classifications.get(&n).cloned().unwrap_or(
            IssueDependencyClassification::InvalidLocal {
                reason: DependencyReasonCode::MalformedDependencyBlock,
                detail: "missing classification (should not happen)".into(),
            },
        );
        // If the SELF issue body could not be fetched, surface
        // `parse_status = "unreadable"` with the IssueFetchError wire as
        // the reason. The classification still goes through as
        // `InvalidLocal { MalformedDependencyBlock }` (we can't parse what
        // we couldn't read), but the operator can distinguish the cause.
        let (parse_status, parse_reason): (String, Option<String>) =
            if let Some(e) = unreadable_self.get(&n) {
                ("unreadable".to_string(), Some(e.as_str().to_string()))
            } else {
                let status = match parse_outcomes.get(&n) {
                    Some(DependencyBlockParseOutcome::Root) => "root",
                    Some(DependencyBlockParseOutcome::Blockers { .. }) => "blockers",
                    Some(DependencyBlockParseOutcome::Malformed { .. }) => "malformed",
                    None => "malformed",
                }
                .to_string();
                let reason: Option<String> = match parse_outcomes.get(&n) {
                    Some(DependencyBlockParseOutcome::Malformed { reason, .. }) => {
                        Some(reason.as_str().to_string())
                    }
                    _ => None,
                };
                (status, reason)
            };
        let blockers_vec: Vec<DependencyRef> = match parse_outcomes.get(&n) {
            Some(DependencyBlockParseOutcome::Blockers { refs }) => refs.clone(),
            _ => Vec::new(),
        };
        let blockers_json = serde_json::to_string(&blockers_vec).context("serialize blockers")?;

        // Derive closure state for every blocker.
        let mut upstream_states: Vec<(DependencyRef, BlockerClosureState)> = Vec::new();
        let mut upstream_states_json_pairs: Vec<(String, String)> = Vec::new();
        for r in &blockers_vec {
            let key = match r {
                DependencyRef::SameRepo { issue_number } => (repo.to_string(), *issue_number),
                DependencyRef::CrossRepo { owner, repo: rname, issue_number } => {
                    (format!("{owner}/{rname}"), *issue_number)
                }
            };
            let fetched_for = fetched.get(&key);
            // If this blocker is itself a closed-duplicate with a known
            // target ref, look the target up in `fetched` and pass it
            // through so `derive_blocker_closure_state` can resolve the
            // `ClosedDuplicateResolved` / `ClosedDuplicateStillOpen` branch.
            let duplicate_target: Option<&PersistedIssue> = match fetched_for {
                Some(Ok(p)) => match &p.duplicate_of {
                    Some(target_ref) => {
                        let target_key = match target_ref {
                            DependencyRef::SameRepo { issue_number } => {
                                (repo.to_string(), *issue_number)
                            }
                            DependencyRef::CrossRepo { owner, repo: rname, issue_number } => {
                                (format!("{owner}/{rname}"), *issue_number)
                            }
                        };
                        match fetched.get(&target_key) {
                            Some(Ok(t)) => Some(t),
                            _ => None,
                        }
                    }
                    None => None,
                },
                _ => None,
            };
            let state = derive_blocker_closure_state(fetched_for, duplicate_target);
            upstream_states.push((r.clone(), state));
            let ref_json = serde_json::to_string(r).context("serialize ref")?;
            upstream_states_json_pairs.push((ref_json, state.as_str().to_string()));
        }
        let upstream_states_json = serde_json::to_string(&upstream_states_json_pairs)
            .context("serialize upstream states")?;

        // Determine afk_slice + existing labels.
        let issue_labels = labels.get(&n).cloned().unwrap_or_default();
        let afk_slice = issue_labels.contains("afk-slice");

        // Run #131.
        let (decision, ops) = decide_issue_labels(&IssueLabelDecisionInput {
            issue_number: n,
            afk_slice,
            classification: classification.clone(),
            blocker_states: upstream_states,
            existing_labels: &issue_labels,
        });
        let label_decision = match decision {
            IssueLabelDecision::Ready => "ready",
            IssueLabelDecision::Blocked => "blocked",
            IssueLabelDecision::Attention { .. } => "attention",
            IssueLabelDecision::IgnoredNonAfk => "ignored_non_afk",
        }
        .to_string();
        let label_decision_reason: Option<String> = match decision {
            IssueLabelDecision::Attention { reason } => Some(reason.as_str().to_string()),
            _ => None,
        };
        let classification_str = match &classification {
            IssueDependencyClassification::Root => "root",
            IssueDependencyClassification::HasBlockers { .. } => "has_blockers",
            IssueDependencyClassification::InvalidLocal { .. } => "invalid_local",
            IssueDependencyClassification::UntrustedUpstream { .. } => "untrusted_upstream",
        }
        .to_string();
        let classification_reason: Option<String> = match &classification {
            IssueDependencyClassification::InvalidLocal { reason, .. } => {
                Some(reason.as_str().to_string())
            }
            IssueDependencyClassification::UntrustedUpstream { offending_upstream } => {
                Some(format!(
                    "{wire}: offending_upstream=#{offending_upstream}",
                    wire = DependencyReasonCode::UntrustedUpstreamGraph.as_str(),
                ))
            }
            _ => None,
        };
        let last_label_ops_json = serde_json::to_string(
            &ops.iter()
                .map(|op| match op {
                    LabelOperation::Add(l) => ("add", l.as_str().to_string()),
                    LabelOperation::Remove(l) => ("remove", l.as_str().to_string()),
                })
                .collect::<Vec<_>>(),
        )
        .context("serialize label ops")?;

        let row = DependencyResolutionCacheRow {
            issue_number: n,
            repo: repo.to_string(),
            body_hash: compute_body_hash(bodies.get(&n).map(|s| s.as_str()).unwrap_or("")),
            parse_status,
            parse_reason,
            blockers_json,
            classification: classification_str,
            classification_reason,
            upstream_states_json,
            label_decision,
            label_decision_reason,
            last_label_ops_json,
            check_time: check_time.clone(),
        };

        upsert_dependency_resolution_cache_row(conn, &row)?;
        out.insert(n, row);
        // `ops` discarded here; #133 will read the cache row and replay them.
    }
    Ok(out)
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

    use crate::dependency_source::FakeIssueSource;

    fn now_utc() -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::parse_from_rfc3339("2026-05-26T13:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc)
    }

    fn pissue(repo: &str, n: u64, body: &str, labels: &[&str], state: IssueLifecycleState, reason: Option<IssueStateReason>) -> PersistedIssue {
        PersistedIssue {
            repo: repo.into(),
            issue_number: n,
            body: body.into(),
            labels: labels.iter().map(|s| (*s).to_string()).collect(),
            state,
            state_reason: reason,
            duplicate_of: None,
        }
    }

    #[tokio::test]
    async fn validate_root_afk_issue_writes_ready_cache_row() {
        let conn = fresh_conn();
        let source = FakeIssueSource::new();
        let repo = "Ciscodefran/overmind";
        source.insert_ok(pissue(repo, 130, "## Parent\n\n#114\n", &["afk-slice"], IssueLifecycleState::Open, None));
        let rows = validate_persisted_dependency_graph(repo, &[130], &source, &conn, now_utc()).await.unwrap();
        let row = rows.get(&130).unwrap();
        assert_eq!(row.classification, "root");
        assert_eq!(row.label_decision, "ready");
        assert_eq!(row.repo, repo);
        // Persisted via the cache.
        let loaded = load_dependency_resolution_cache_row(&conn, 130).unwrap().unwrap();
        assert_eq!(loaded.label_decision, "ready");
    }

    #[tokio::test]
    async fn validate_blocked_by_open_upstream_writes_blocked_cache_row() {
        let conn = fresh_conn();
        let source = FakeIssueSource::new();
        let repo = "Ciscodefran/overmind";
        source.insert_ok(pissue(repo, 130, "x", &["afk-slice"], IssueLifecycleState::Open, None));
        source.insert_ok(pissue(repo, 131, "## Blocked by\n\n- #130\n", &["afk-slice"], IssueLifecycleState::Open, None));
        let rows = validate_persisted_dependency_graph(repo, &[130, 131], &source, &conn, now_utc()).await.unwrap();
        assert_eq!(rows.get(&131).unwrap().label_decision, "blocked");
        assert_eq!(rows.get(&130).unwrap().label_decision, "ready");
    }

    #[tokio::test]
    async fn validate_blocked_by_completed_upstream_writes_ready_cache_row() {
        let conn = fresh_conn();
        let source = FakeIssueSource::new();
        let repo = "Ciscodefran/overmind";
        source.insert_ok(pissue(repo, 130, "x", &["afk-slice"], IssueLifecycleState::Closed, Some(IssueStateReason::Completed)));
        source.insert_ok(pissue(repo, 131, "## Blocked by\n\n- #130\n", &["afk-slice"], IssueLifecycleState::Open, None));
        let rows = validate_persisted_dependency_graph(repo, &[131], &source, &conn, now_utc()).await.unwrap();
        assert_eq!(rows.get(&131).unwrap().label_decision, "ready");
    }

    #[tokio::test]
    async fn validate_unreadable_upstream_writes_attention_unreadable() {
        let conn = fresh_conn();
        let source = FakeIssueSource::new();
        let repo = "Ciscodefran/overmind";
        source.insert_ok(pissue(repo, 131, "## Blocked by\n\n- other/repo#7\n", &["afk-slice"], IssueLifecycleState::Open, None));
        source.insert_err("other/repo", 7, IssueFetchError::Unauthorized);
        let rows = validate_persisted_dependency_graph(repo, &[131], &source, &conn, now_utc()).await.unwrap();
        let row = rows.get(&131).unwrap();
        assert_eq!(row.label_decision, "attention");
        assert_eq!(
            row.label_decision_reason.as_deref(),
            Some("unreadable_dependency_ref")
        );
    }

    #[tokio::test]
    async fn validate_non_afk_issue_is_ignored_non_afk() {
        let conn = fresh_conn();
        let source = FakeIssueSource::new();
        let repo = "Ciscodefran/overmind";
        source.insert_ok(pissue(repo, 130, "x", &["enhancement"], IssueLifecycleState::Open, None));
        let rows = validate_persisted_dependency_graph(repo, &[130], &source, &conn, now_utc()).await.unwrap();
        assert_eq!(rows.get(&130).unwrap().label_decision, "ignored_non_afk");
    }

    #[tokio::test]
    async fn validate_self_dependency_writes_attention_self_dependency() {
        let conn = fresh_conn();
        let source = FakeIssueSource::new();
        let repo = "Ciscodefran/overmind";
        source.insert_ok(pissue(repo, 130, "## Blocked by\n\n- #130\n", &["afk-slice"], IssueLifecycleState::Open, None));
        let rows = validate_persisted_dependency_graph(repo, &[130], &source, &conn, now_utc()).await.unwrap();
        let row = rows.get(&130).unwrap();
        assert_eq!(row.label_decision, "attention");
        assert_eq!(row.label_decision_reason.as_deref(), Some("self_dependency"));
    }

    #[tokio::test]
    async fn validate_body_hash_recorded_on_cache_row() {
        let conn = fresh_conn();
        let source = FakeIssueSource::new();
        let repo = "Ciscodefran/overmind";
        let body = "## Parent\n\n#114\n";
        source.insert_ok(pissue(repo, 130, body, &["afk-slice"], IssueLifecycleState::Open, None));
        let rows = validate_persisted_dependency_graph(repo, &[130], &source, &conn, now_utc()).await.unwrap();
        assert_eq!(rows.get(&130).unwrap().body_hash, compute_body_hash(body));
    }

    #[tokio::test]
    async fn validate_records_persisted_hash_even_when_caller_expected_differs() {
        // The caller's "draft" was `agent body`; GitHub actually persisted
        // `real body`. The cache must record the hash of the persisted body
        // (what we just re-read), NOT of the draft. Since the entrypoint
        // does not accept a "draft" parameter at all, the discipline is
        // enforced by construction — we assert the hash matches the
        // persisted body via the public surface.
        let conn = fresh_conn();
        let source = FakeIssueSource::new();
        let repo = "Ciscodefran/overmind";
        let persisted_body = "## Blocked by\n\n- #99\n";
        source.insert_ok(pissue(repo, 130, persisted_body, &["afk-slice"], IssueLifecycleState::Open, None));
        source.insert_ok(pissue(repo, 99, "x", &["afk-slice"], IssueLifecycleState::Open, None));
        let rows = validate_persisted_dependency_graph(repo, &[130], &source, &conn, now_utc()).await.unwrap();
        assert_eq!(rows.get(&130).unwrap().body_hash, compute_body_hash(persisted_body));
        // The wrong (draft) hash MUST NOT appear.
        assert_ne!(rows.get(&130).unwrap().body_hash, compute_body_hash("agent body"));
    }

    #[tokio::test]
    async fn validate_does_not_roll_back_when_one_issue_unreadable() {
        let conn = fresh_conn();
        let source = FakeIssueSource::new();
        let repo = "Ciscodefran/overmind";
        // 130 readable, 131 unreadable. The PRD requires that 130's row
        // survives in the cache even though 131 failed.
        source.insert_ok(pissue(repo, 130, "## Parent\n\n#114\n", &["afk-slice"], IssueLifecycleState::Open, None));
        source.insert_err(repo, 131, IssueFetchError::Unauthorized);
        let rows = validate_persisted_dependency_graph(repo, &[130, 131], &source, &conn, now_utc()).await.unwrap();
        assert!(load_dependency_resolution_cache_row(&conn, 130).unwrap().is_some(), "row 130 must persist even though 131 failed");
        assert!(load_dependency_resolution_cache_row(&conn, 131).unwrap().is_some(), "row 131 must also be persisted with unreadable parse_status");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows.get(&131).unwrap().parse_status, "unreadable");
    }

    #[tokio::test]
    async fn validate_closed_duplicate_with_completed_target_resolves_to_ready() {
        let conn = fresh_conn();
        let source = FakeIssueSource::new();
        let repo = "Ciscodefran/overmind";

        // Target of the duplicate: completed.
        source.insert_ok(pissue(repo, 100, "x", &["afk-slice"], IssueLifecycleState::Closed, Some(IssueStateReason::Completed)));

        // Duplicate blocker: closed with reason Duplicate, points at #100.
        let mut dup_blocker = pissue(repo, 130, "x", &["afk-slice"], IssueLifecycleState::Closed, Some(IssueStateReason::Duplicate));
        dup_blocker.duplicate_of = Some(DependencyRef::SameRepo { issue_number: 100 });
        source.insert_ok(dup_blocker);

        // Downstream blocks on #130.
        source.insert_ok(pissue(repo, 131, "## Blocked by\n\n- #130\n", &["afk-slice"], IssueLifecycleState::Open, None));

        let rows = validate_persisted_dependency_graph(repo, &[131], &source, &conn, now_utc()).await.unwrap();
        assert_eq!(rows.get(&131).unwrap().label_decision, "ready");
    }

    #[tokio::test]
    async fn validate_closed_duplicate_with_open_target_keeps_blocked() {
        let conn = fresh_conn();
        let source = FakeIssueSource::new();
        let repo = "Ciscodefran/overmind";
        source.insert_ok(pissue(repo, 100, "x", &["afk-slice"], IssueLifecycleState::Open, None));
        let mut dup_blocker = pissue(repo, 130, "x", &["afk-slice"], IssueLifecycleState::Closed, Some(IssueStateReason::Duplicate));
        dup_blocker.duplicate_of = Some(DependencyRef::SameRepo { issue_number: 100 });
        source.insert_ok(dup_blocker);
        source.insert_ok(pissue(repo, 131, "## Blocked by\n\n- #130\n", &["afk-slice"], IssueLifecycleState::Open, None));
        let rows = validate_persisted_dependency_graph(repo, &[131], &source, &conn, now_utc()).await.unwrap();
        assert_eq!(rows.get(&131).unwrap().label_decision, "blocked");
    }

    #[tokio::test]
    async fn validate_unfetchable_self_issue_records_unreadable_parse_status() {
        let conn = fresh_conn();
        let source = FakeIssueSource::new();
        let repo = "Ciscodefran/overmind";
        source.insert_err(repo, 130, IssueFetchError::Unauthorized);
        let rows = validate_persisted_dependency_graph(repo, &[130], &source, &conn, now_utc()).await.unwrap();
        let row = rows.get(&130).unwrap();
        assert_eq!(row.parse_status, "unreadable");
        assert_eq!(row.parse_reason.as_deref(), Some("unauthorized"));
    }

    #[tokio::test]
    async fn validate_untrusted_upstream_records_offender_in_classification_reason() {
        let conn = fresh_conn();
        let source = FakeIssueSource::new();
        let repo = "Ciscodefran/overmind";
        // Cycle: 130 <-> 131. Downstream 132 depends on 131.
        source.insert_ok(pissue(repo, 130, "## Blocked by\n\n- #131\n", &["afk-slice"], IssueLifecycleState::Open, None));
        source.insert_ok(pissue(repo, 131, "## Blocked by\n\n- #130\n", &["afk-slice"], IssueLifecycleState::Open, None));
        source.insert_ok(pissue(repo, 132, "## Blocked by\n\n- #131\n", &["afk-slice"], IssueLifecycleState::Open, None));
        let rows = validate_persisted_dependency_graph(repo, &[130, 131, 132], &source, &conn, now_utc()).await.unwrap();
        let row132 = rows.get(&132).unwrap();
        assert_eq!(row132.classification, "untrusted_upstream");
        let reason = row132.classification_reason.as_deref().unwrap();
        assert!(reason.starts_with("untrusted_upstream_graph: offending_upstream=#"), "got {reason:?}");
        // Offender should be 131 (the cycle member 132 depends on directly).
        assert!(reason.contains("#131"), "expected '#131' in {reason:?}");
    }
}
