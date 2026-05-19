//! Issue #75 (Phase 2c / Slice 5) — stage output trust & stale detection.
//!
//! Decides whether a job's structured stage-output artifact is TRUSTED
//! ground truth (advance recovery to the next fixed stage / final PR
//! state WITHOUT rerunning completed work) or must FAIL CLOSED
//! (`stale`/`contradictory`/`invalid`/`missing`/`attach_needed`/
//! `ignored`). It is the stage-output-trust analogue of #74's
//! `worker_recovery` lane-liveness pass.
//!
//! Structure mirrors #74 EXACTLY: a PURE total deterministic fail-closed
//! [`classify_stage_output_trust`] core over a pre-read
//! [`StageOutputTrustEvidence`] (NO I/O, NO time, NO randomness;
//! exhaustively unit-tested) plus a thin async [`verify_stage_outputs`]
//! orchestrator that does ALL I/O (the read-only stage-output artifact
//! read via `JobRow.stage_output_path`, `get_reconciliation_state`,
//! `get_account_lease_for_job_latest`) + the timestamp-freshness time
//! math, reduces it to [`StageOutputTrustEvidence`], calls the pure
//! core, then RECORDS via #71's EXISTING persistence
//! (`record_reconciliation_decision` + `upsert_reconciliation_state`),
//! degrading an #71-impossible `LaneState::try_transition` PER-JOB
//! (lesson 8b — never whole-pass abort on one job's #71-illegal
//! transition).
//!
//! D4 — sentinel subordination: precedence is structured-output-FIRST.
//! When the artifact parses, the structured output is canonical and the
//! natural-language sentinel signal (`nl_sentinel_only`) is irrelevant
//! and can NEVER yield `Trusted`. The FROZEN `plan_gate::SENTINELS`
//! constant is NOT re-imported; `nl_sentinel_only` is derived purely
//! from the parse-failure shape (a compatibility-only fallback flag).
//!
//! D6 — attempt identity uses ONLY EXISTING reads
//! (`get_account_lease_for_job_latest` + `get_reconciliation_state`);
//! the stage-output JSON carries no stage_attempt_id. `state.rs` is
//! BYTE-FROZEN for #75 (NO new read). Attempt identity — NOT the
//! artifact mtime vs the heartbeat-scale freshness boundary — is the
//! AUTHORITATIVE staleness signal: AC4 ("stale output from a previous
//! attempt cannot advance") is enforced PRIMARILY by
//! `AttemptIdentity::Mismatch ⇒ Stale`. A positive
//! `AttemptIdentity::Match` is authoritative current-attempt evidence
//! that permits `Trusted` REGARDLESS of the artifact mtime age (a
//! valid current-attempt artifact is written once and then persists
//! unmodified through every later stage, so an old mtime is EXPECTED);
//! a `Stale` timestamp only fails closed when attempt is NOT a
//! positive `Match`. The mtime check is corroborating, never the
//! primary authority.
//!
//! D7 — #75 DECIDES + RECORDS ONLY. It NEVER mutates
//! `JobRow.stage`/`jobs.state`, NEVER creates a PR/lease/worker, NEVER
//! touches git/docker, NEVER writes the GitHub Workpad (Workpad
//! rendering of pending/attach guidance is #76 / the #42-family).
//! `Trusted` is RECORDED via #71 so the merged #72/#73/#74 passes (which
//! read `get_reconciliation_state`) do not re-run completed work — that
//! is how AC6 "advance without rerunning" is satisfied WITHOUT #75
//! moving the stage itself.
//!
//! D8 — read boundary: #75 reads ONLY the structured artifact
//! (`<JobRow.stage_output_path>/<stage>.json`, read-only — the
//! `plan_gate::read_artifact` precedent). "Referenced evidence paths"
//! (AC2) is validated SYNTACTICALLY/PURELY (well-formed, non-empty when
//! status=success) — full artifact-existence is OUT (a worker-side /
//! future concern), exactly as #74 documented its AC4 deferral.

use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// The CLOSED stage-output trust outcome (AC1 — exactly seven variants,
/// none collapsed). Mirrors #71's closed-enum idiom in
/// `reconciliation.rs` EXACTLY: snake_case serde, `as_str` ->
/// &'static str, `FromStr` with `Err = String`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageOutputTrust {
    Trusted,
    Stale,
    Ignored,
    Contradictory,
    Invalid,
    Missing,
    AttachNeeded,
}

impl StageOutputTrust {
    /// The snake_case wire string (same as the serde representation).
    pub fn as_str(&self) -> &'static str {
        match self {
            StageOutputTrust::Trusted => "trusted",
            StageOutputTrust::Stale => "stale",
            StageOutputTrust::Ignored => "ignored",
            StageOutputTrust::Contradictory => "contradictory",
            StageOutputTrust::Invalid => "invalid",
            StageOutputTrust::Missing => "missing",
            StageOutputTrust::AttachNeeded => "attach_needed",
        }
    }
}

impl FromStr for StageOutputTrust {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "trusted" => Ok(StageOutputTrust::Trusted),
            "stale" => Ok(StageOutputTrust::Stale),
            "ignored" => Ok(StageOutputTrust::Ignored),
            "contradictory" => Ok(StageOutputTrust::Contradictory),
            "invalid" => Ok(StageOutputTrust::Invalid),
            "missing" => Ok(StageOutputTrust::Missing),
            "attach_needed" => Ok(StageOutputTrust::AttachNeeded),
            other => Err(format!("unknown StageOutputTrust: {other:?}")),
        }
    }
}

/// Parse-result evidence (D3) — reduced by the orchestrator from the
/// read-only stage-output artifact read. The PURE core never reads a
/// file. `Parsed` carries the wire-string `claimed_stage`
/// (`plan`/`execute`/`verify`) and `status`
/// (`success`/`pending`/`blocked`/`failed`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseEvidence {
    Parsed {
        claimed_stage: String,
        status: String,
    },
    MalformedSchema,
    FileMissing,
}

/// Attempt-identity evidence (D6) — reduced by the orchestrator from
/// `get_account_lease_for_job_latest` vs `get_reconciliation_state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttemptIdentity {
    /// A current lease exists whose stage == the claimed stage AND (no
    /// prior reconcile row OR prior stage_attempt_id == the current
    /// lease's stage_attempt_id).
    Match,
    /// The prior reconcile row's stage_attempt_id differs from the
    /// current lease's for the same stage (a superseded attempt — AC4).
    Mismatch,
    /// Fail-closed: neither provable.
    Unknown,
}

/// Lease/account-metadata consistency evidence (D3) — `NotApplicable`
/// when the Phase-2b lease is absent ("where 2b is enabled").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseConsistency {
    Consistent,
    Inconsistent,
    NotApplicable,
}

/// Timestamp-freshness evidence (D3) — the orchestrator does the time
/// math; fail-closed `Unknown` on an unparseable timestamp (mirror #74
/// `stale_boundary`). The PURE core never compares times.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Timeliness {
    Fresh,
    Stale,
    Unknown,
}

/// The pre-read durable evidence for ONE job (D3). Built entirely by the
/// orchestrator; the PURE [`classify_stage_output_trust`] core consumes
/// only this — NO I/O, NO time, NO randomness. Derives mirror #74
/// `LaneEvidence`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageOutputTrustEvidence {
    pub parse: ParseEvidence,
    /// The fixed runtime stage the job is on (`plan`/`execute`/`verify`).
    pub job_stage: String,
    /// The free-form durable `jobs.state` string.
    pub job_state: String,
    pub attempt: AttemptIdentity,
    pub lease: LeaseConsistency,
    pub timeliness: Timeliness,
    /// SYNTACTIC only (D8): well-formed + non-empty when status=success.
    pub evidence_paths_wellformed: bool,
    /// The parsed output contradicts durable Workpad/DB/PR state (AC5).
    pub db_pr_contradiction: bool,
    /// The parsed output is internally contradictory (e.g.
    /// status==success while a typed `error` is present) (AC5).
    pub internally_contradictory: bool,
    /// D4 compatibility-only fallback: a natural-language sentinel was
    /// the ONLY signal (parse failed/file missing). NEVER overrides a
    /// parsed canonical output.
    pub nl_sentinel_only: bool,
}

/// The PURE classification result for one job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageOutputTrustOutcome {
    pub trust: StageOutputTrust,
    /// Operator-safe (D7): ONLY job/issue/state/stage/trust tokens +
    /// booleans — NEVER a raw account_id/provider/credential.
    pub rationale: String,
}

/// One per-job line in the verify report (D8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedStageOutput {
    pub issue_number: i64,
    pub job_id: String,
    pub trust: StageOutputTrust,
    pub decision: crate::reconciliation::ReconciliationDecision,
    pub recovery: crate::reconciliation::RecoveryAction,
    pub from_lane_state: Option<crate::reconciliation::LaneState>,
    pub to_lane_state: crate::reconciliation::LaneState,
    pub rationale: String,
}

/// The typed verify report (D8) with aggregate counts. Mirrors #74's
/// `WorkerRecoveryReport` shape. The per-trust counters
/// (`trusted`/`stale`/`ignored`/…/`attach_needed`) reflect the PURE
/// classification outcome, while `needs_attention` reflects
/// operator-action-required — INCLUDING per-job lesson-8b degrades — so
/// a job whose `Trusted`/`Ignored` classification is degraded by an
/// #71-impossible `LaneState::try_transition` is counted in BOTH its
/// pure-classification trust bucket AND `needs_attention` (the counters
/// are deliberately not mutually exclusive).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StageOutputTrustReport {
    pub jobs: Vec<VerifiedStageOutput>,
    pub total: usize,
    pub trusted: usize,
    pub stale: usize,
    pub ignored: usize,
    pub contradictory: usize,
    pub invalid: usize,
    pub missing: usize,
    pub attach_needed: usize,
    /// Jobs that need operator attention — the CLI exit-2 trigger: any
    /// `Contradictory`/`Invalid`/`Missing`/`AttachNeeded` outcome OR a
    /// job whose recovery `LaneState::try_transition` from a prior
    /// reconcile row's lane_state was #71-impossible (degraded PER-JOB
    /// — durable lane_state LEFT UNCHANGED, the pass CONTINUES;
    /// lesson 8b).
    pub needs_attention: usize,
}

/// The PURE, total, deterministic, fail-closed stage-output trust
/// classifier (D3/D5). NO I/O, NO time, NO randomness — the orchestrator
/// pre-reduces all evidence (the read-only artifact parse, the
/// attempt-identity derivation, the lease/account consistency, the
/// timestamp-freshness time math, the syntactic evidence-path check)
/// into [`StageOutputTrustEvidence`]. Precedence is structured-output-
/// FIRST (D4): the parse shape is examined before anything else, so a
/// natural-language sentinel can NEVER override a parsed canonical
/// output. `Trusted` is NARROW (D5): produced ONLY when the output
/// parsed, the claimed stage is same-or-#71-legal-forward vs the job
/// stage, status is the advancing `success`, attempt is `Match`,
/// lease/account is `Consistent` or `NotApplicable`, there is no DB/PR
/// or internal contradiction, the evidence paths are syntactically
/// well-formed, and the timestamp is not `Stale` UNLESS attempt is a
/// positive `Match`. Attempt identity — NOT the artifact mtime vs the
/// heartbeat-scale freshness boundary — is the AUTHORITATIVE staleness
/// signal: AC4 is enforced PRIMARILY by `AttemptIdentity::Mismatch ⇒
/// Stale`; a positive `Match` is authoritative current-attempt
/// evidence that permits `Trusted` REGARDLESS of mtime age (a valid
/// current-attempt artifact is written once and persists unmodified
/// through every later stage, so an old mtime is EXPECTED); a `Stale`
/// timestamp only fails closed when attempt is NOT a positive `Match`
/// (corroborating, never the primary authority). Everything else fails
/// closed into the locked closed buckets; anything not provably one of
/// them is the fail-closed default `AttachNeeded` (the #74 "no magical
/// recovery from unknown state" analog). The `rationale` is operator-
/// safe (D7): only job/issue/state/stage/trust tokens + booleans —
/// NEVER a raw account_id/provider/credential.
pub fn classify_stage_output_trust(e: &StageOutputTrustEvidence) -> StageOutputTrustOutcome {
    let mk = |trust: StageOutputTrust, why: &str| -> StageOutputTrustOutcome {
        StageOutputTrustOutcome {
            trust,
            rationale: format!(
                "stage output trust: trust={} job_stage={:?} job_state={:?} \
                 attempt={:?} lease={:?} timeliness={:?} paths_ok={} \
                 db_pr_contradiction={} internally_contradictory={} \
                 nl_sentinel_only={} — {}",
                trust.as_str(),
                e.job_stage,
                e.job_state,
                e.attempt,
                e.lease,
                e.timeliness,
                e.evidence_paths_wellformed,
                e.db_pr_contradiction,
                e.internally_contradictory,
                e.nl_sentinel_only,
                why,
            ),
        }
    };

    // --- D4: structured-output-FIRST. Examine the parse shape before
    // anything else; the natural-language sentinel is NEVER consulted to
    // upgrade trust and can never override a parsed canonical output. ---
    let (claimed_stage, status) = match &e.parse {
        ParseEvidence::FileMissing => {
            return mk(
                StageOutputTrust::Missing,
                "no readable stage-output artifact (fail-closed: cannot advance)",
            );
        }
        ParseEvidence::MalformedSchema => {
            return mk(
                StageOutputTrust::Invalid,
                "stage-output artifact present but schema-invalid (fail-closed)",
            );
        }
        ParseEvidence::Parsed {
            claimed_stage,
            status,
        } => (claimed_stage.as_str(), status.as_str()),
    };

    // The parsed canonical output exists. From here the sentinel is
    // structurally irrelevant (D4) — it is never read again.

    // AC5: a parsed-but-internally-contradictory or DB/PR-contradictory
    // output records a reconciliation decision and fails closed. A
    // BACKWARD claimed stage vs the job stage is the canonical
    // contradiction (it would reorder the FIXED plan->execute->verify).
    let backward = match crate::reconciliation::assert_forward_stage(&e.job_stage, claimed_stage) {
        Ok(()) => false,
        Err(it) => it.kind == "stage_backward",
    };
    let stage_unknown = crate::reconciliation::stage_rank(&e.job_stage).is_none()
        || crate::reconciliation::stage_rank(claimed_stage).is_none();
    if backward || e.db_pr_contradiction || e.internally_contradictory {
        return mk(
            StageOutputTrust::Contradictory,
            "parsed output contradicts Workpad/DB/PR or itself, or claims a \
             backward stage (record reconciliation decision; fail closed)",
        );
    }

    // AC4: output from a prior/superseded attempt cannot advance the
    // current job.
    if e.attempt == AttemptIdentity::Mismatch {
        return mk(
            StageOutputTrust::Stale,
            "output is from a superseded prior stage attempt (must not advance)",
        );
    }

    // A stale timestamp corroborates AC4 ONLY when attempt identity is
    // not a positive Match. A valid CURRENT-attempt artifact (Match)
    // legitimately persists unmodified for the whole duration of every
    // later stage, so its mtime is expected to be far older than a
    // heartbeat-scale freshness boundary; treating that as Stale would
    // requeue completed work and break AC6. Attempt-identity Mismatch
    // (handled just above) is the authoritative previous-attempt signal;
    // a Stale timestamp only fails closed when attempt is NOT a Match
    // (Unknown / no corroborating current-attempt evidence).
    if e.timeliness == Timeliness::Stale && e.attempt != AttemptIdentity::Match {
        return mk(
            StageOutputTrust::Stale,
            "stage-output timestamp older than the freshness boundary and \
             attempt identity is not a positive current-attempt match \
             (must not advance)",
        );
    }

    // --- D5: the NARROW Trusted predicate. ---
    let lease_ok = matches!(
        e.lease,
        LeaseConsistency::Consistent | LeaseConsistency::NotApplicable
    );
    let status_advances = status == "success";
    let stage_consistent = !stage_unknown
        && (claimed_stage.eq_ignore_ascii_case(&e.job_stage)
            || crate::reconciliation::assert_forward_stage(&e.job_stage, claimed_stage).is_ok());
    if status_advances
        && stage_consistent
        && e.attempt == AttemptIdentity::Match
        && lease_ok
        && !e.db_pr_contradiction
        && !e.internally_contradictory
        // No timeliness conjunct here BY DESIGN (I1). This gate already
        // requires `e.attempt == AttemptIdentity::Match` (above), and the
        // `timeliness == Stale && attempt != Match => Stale` early return
        // (above) already fails closed for the ONLY dangerous (non-Match)
        // direction. Given attempt is Match here, a positive current-
        // attempt artifact is trusted REGARDLESS of mtime age (it is
        // written once and persists unmodified through every later stage,
        // so an old mtime is EXPECTED — requeuing it would break AC6). A
        // `timeliness` disjunct here would be a tautology given the
        // required Match conjunct (clippy `overly_complex_bool_expr`,
        // deny-by-default): the I1 invariant is enforced by the early
        // return + the Match conjunct, never a redundant gate clause.
        && e.evidence_paths_wellformed
    // D4/AC3: `nl_sentinel_only` is NOT a Trusted-gate conjunct. When
    // the artifact PARSED, the structured output is canonical and the
    // sentinel is structurally irrelevant — it can never *yield*
    // Trusted (it is only ever set in the parse-failure shape, which
    // returned early as Missing/Invalid above), and it must never
    // *block*/downgrade a parsed-canonical Trusted either (that would
    // be the sentinel OVERRIDING canonical structured output, exactly
    // what AC3 forbids). So a parsed canonical output's trust is
    // determined solely by the structured evidence; the sentinel flag
    // has no effect once the output parsed.
    {
        return mk(
            StageOutputTrust::Trusted,
            "parsed canonical output is consistent, current-attempt, fresh, \
             and forward-legal — trusted ground truth (advance without rerun)",
        );
    }

    // A structurally valid output that is simply not relevant/superseded
    // but NOT contradictory (non-advancing status, or attempt Unknown
    // with no contradiction, or a same-stage output that does not
    // advance completed work) => Ignored, PROVIDED the remaining
    // evidence is otherwise self-consistent (paths well-formed, lease
    // not Inconsistent). Otherwise it falls to the fail-closed default.
    if e.evidence_paths_wellformed && e.lease != LeaseConsistency::Inconsistent && !stage_unknown {
        return mk(
            StageOutputTrust::Ignored,
            "structurally valid output that does not advance completed work \
             and is not contradictory (superseded/not-relevant; no rerun, no advance)",
        );
    }

    // Anything not provably one of the above — fail closed.
    mk(
        StageOutputTrust::AttachNeeded,
        "fail-closed: unprovable/ inconsistent stage-output evidence — \
         no magical recovery from unknown state",
    )
}

/// Subtract `stale_threshold_seconds` from a `now` RFC3339 string,
/// yielding the oldest still-Fresh boundary. Fail-closed: an
/// unparseable `now` yields `None` (mirror #74 `stale_boundary`).
fn stale_boundary(now: &str, stale_threshold_seconds: u64) -> Option<String> {
    use chrono::{DateTime, Utc};
    let now_dt: DateTime<Utc> = now.parse().ok()?;
    let boundary = now_dt - chrono::Duration::seconds(stale_threshold_seconds as i64);
    Some(
        boundary
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
            .to_string(),
    )
}

/// RFC3339 lexical compare `a > b` (fixed-millis UTC `Z` sorts
/// chronologically — mirror #74 `rfc3339_gt`).
fn rfc3339_gt(a: &str, b: &str) -> bool {
    a > b
}

/// SYNTACTIC-only (D8) evidence-path well-formedness — NO FS stat/glob/
/// open (full artifact-existence is OUT, a worker-side / future
/// concern). A `success` must cite ≥1 non-empty, non-escaping evidence
/// ref.
fn evidence_paths_wellformed(evidence: &[String], status: &str) -> bool {
    if status == "success" && evidence.is_empty() {
        return false;
    }
    evidence
        .iter()
        .all(|p| !p.trim().is_empty() && !p.starts_with("..") && !p.contains("/../"))
}

/// The thin async stage-output-trust orchestrator (D6/D7/D8). See the
/// module doc; mirrors #74 `recover_workers` EXACTLY.
pub async fn verify_stage_outputs(
    state: &crate::state::StateStore,
    stale_threshold_seconds: u64,
    now: &str,
) -> anyhow::Result<StageOutputTrustReport> {
    use crate::reconciliation::{LaneState, ReconciliationDecision, RecoveryAction};
    use crate::state::{ReconciliationDecisionInput, ReconciliationStateRow};
    use anyhow::Context as _;

    let jobs = state
        .list_non_terminal_jobs()
        .await
        .context("stage-output trust: enumerating non-terminal jobs")?;
    let boundary = stale_boundary(now, stale_threshold_seconds);
    let mut report = StageOutputTrustReport::default();

    for job in jobs {
        // --- D8: read-only structured artifact (the
        // plan_gate::read_artifact precedent — NO worktree/git/docker,
        // NO arbitrary evidence[] open). paths_ok / internal_contra are
        // derived here and carried on the evidence struct. ---
        let mut paths_ok = false;
        let mut internal_contra = false;
        let mut output_ts: Option<String> = None;
        let parse = match &job.stage_output_path {
            None => ParseEvidence::FileMissing,
            Some(dir) => {
                let artifact = std::path::Path::new(dir).join(format!("{}.json", job.stage));
                match std::fs::read_to_string(&artifact) {
                    Err(_) => ParseEvidence::FileMissing,
                    Ok(text) => match crate::stage::parse_stage_output(&text) {
                        Err(_) => ParseEvidence::MalformedSchema,
                        Ok(o) => {
                            let claimed_stage = serde_json::to_value(o.stage)
                                .ok()
                                .and_then(|v| v.as_str().map(str::to_string))
                                .unwrap_or_default();
                            let status = serde_json::to_value(o.status)
                                .ok()
                                .and_then(|v| v.as_str().map(str::to_string))
                                .unwrap_or_default();
                            paths_ok = evidence_paths_wellformed(&o.evidence, &status);
                            internal_contra = status == "success" && o.error.is_some();
                            // The artifact carries no timestamp field; we
                            // use the file mtime as a CORROBORATING
                            // freshness signal (read-only metadata, NOT a
                            // content open of arbitrary evidence paths).
                            // The PURE core treats this as corroborating
                            // only — attempt identity, NOT mtime, is the
                            // authoritative staleness signal (a Match
                            // artifact's old mtime is expected and stays
                            // Trusted; see classify_stage_output_trust).
                            output_ts = std::fs::metadata(&artifact)
                                .and_then(|m| m.modified())
                                .ok()
                                .map(|t| {
                                    let dt: chrono::DateTime<chrono::Utc> = t.into();
                                    dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
                                });
                            ParseEvidence::Parsed {
                                claimed_stage,
                                status,
                            }
                        }
                    },
                }
            }
        };

        // --- D6: attempt identity from EXISTING reads (state.rs
        // BYTE-FROZEN). The latest lease row + the prior reconcile row. ---
        let lease = state
            .get_account_lease_for_job_latest(&job.job_id)
            .await
            .with_context(|| {
                format!(
                    "stage-output trust: get_account_lease_for_job_latest {}",
                    job.job_id
                )
            })?;
        let prior = state
            .get_reconciliation_state(&job.job_id)
            .await
            .with_context(|| {
                format!(
                    "stage-output trust: get_reconciliation_state {}",
                    job.job_id
                )
            })?;

        let attempt = match &lease {
            None => AttemptIdentity::Unknown,
            Some(l) => {
                if !l.stage.eq_ignore_ascii_case(&job.stage) {
                    AttemptIdentity::Unknown
                } else {
                    match prior
                        .as_ref()
                        .filter(|r| r.stage.eq_ignore_ascii_case(&job.stage))
                        .and_then(|r| r.stage_attempt_id.as_deref())
                    {
                        None => AttemptIdentity::Match,
                        Some(prev) if prev == l.stage_attempt_id => AttemptIdentity::Match,
                        Some(_) => AttemptIdentity::Mismatch,
                    }
                }
            }
        };

        // Lease/account-metadata consistency (D3) — NotApplicable when
        // the Phase-2b lease is absent ("where 2b is enabled").
        let lease_consistency = match &lease {
            None => LeaseConsistency::NotApplicable,
            Some(l) => {
                if l.account_id == job.account || job.account.is_empty() {
                    LeaseConsistency::Consistent
                } else {
                    LeaseConsistency::Inconsistent
                }
            }
        };

        // Timestamp freshness (D3) — orchestrator time math; fail-closed
        // Unknown on an unparseable/absent timestamp.
        let timeliness = match (&output_ts, &boundary) {
            (Some(ts), Some(b)) => {
                if rfc3339_gt(ts, b) || ts == b {
                    Timeliness::Fresh
                } else {
                    Timeliness::Stale
                }
            }
            _ => Timeliness::Unknown,
        };

        // DB/PR contradiction (AC5): the parsed output asserts an
        // advance while the durable job already opened a PR / is past
        // the claimed stage in the FIXED runtime, or a prior reconcile
        // row already recorded a terminal/contradictory decision.
        let db_pr_contradiction = match &parse {
            ParseEvidence::Parsed { claimed_stage, .. } => {
                let pr_open = job.pr_number.is_some() || job.state == "pr_opened";
                let claim_rank = crate::reconciliation::stage_rank(claimed_stage);
                let job_rank = crate::reconciliation::stage_rank(&job.stage);
                // PR already open but the output claims an earlier stage
                // success => the structured output contradicts PR state.
                pr_open && matches!((claim_rank, job_rank), (Some(c), Some(j)) if c < j)
            }
            _ => false,
        };

        // D4: a compatibility-only fallback flag — true ONLY when there
        // is no valid structured output (parse failed/file missing). The
        // PURE classifier already proves this can never override a
        // parsed canonical output; computed BEFORE `parse` is moved into
        // the evidence struct.
        let nl_only = !matches!(parse, ParseEvidence::Parsed { .. });

        let evidence = StageOutputTrustEvidence {
            parse,
            job_stage: job.stage.clone(),
            job_state: job.state.clone(),
            attempt,
            lease: lease_consistency,
            timeliness,
            evidence_paths_wellformed: paths_ok,
            db_pr_contradiction,
            internally_contradictory: internal_contra,
            nl_sentinel_only: nl_only,
        };

        let outcome = classify_stage_output_trust(&evidence);

        // --- D7: map StageOutputTrust -> (#71 decision/recovery/lane). ---
        let (decision, recovery, want_lane) = match outcome.trust {
            StageOutputTrust::Trusted => (
                ReconciliationDecision::Proceed,
                RecoveryAction::None,
                LaneState::Running,
            ),
            StageOutputTrust::Ignored => (
                ReconciliationDecision::Proceed,
                RecoveryAction::None,
                LaneState::Running,
            ),
            StageOutputTrust::Stale => (
                ReconciliationDecision::Requeue,
                RecoveryAction::Requeue,
                LaneState::Retryable,
            ),
            StageOutputTrust::Contradictory
            | StageOutputTrust::Invalid
            | StageOutputTrust::Missing
            | StageOutputTrust::AttachNeeded => (
                ReconciliationDecision::PendingAttach,
                RecoveryAction::AttachManually,
                LaneState::AttachNeeded,
            ),
        };

        let from_lane = prior.as_ref().map(|r| r.lane_state);

        // AC4 legal-nearest-requeue-target remap (NARROW — `Stale` ONLY,
        // applied BEFORE the try_transition gate; the #75 analog of #74's
        // I4 remap). A `Stale` output MUST be requeued (AC4: a superseded
        // prior attempt cannot advance — decision/recovery stay
        // `Requeue`). But the default requeue lane `Retryable` is
        // #71-illegal from several plausible prior lanes (e.g. the FROZEN
        // `Running` allowed set `[Running, Stuck, Crashed, Done, Failed,
        // AttachNeeded]` excludes `Retryable`), which would make the
        // generic per-job degrade below WRONGLY suppress the AC4 requeue
        // into operator-attention. So when `trust == Stale` and a prior
        // reconcile-row lane exists from which the default `Retryable` is
        // #71-illegal, remap `want_lane` to the FIRST #71-legal
        // requeue-class lane for that prior (`Crashed` then `Pending`),
        // keeping decision/recovery == `Requeue`. Only when NO
        // requeue-class lane is #71-legal from the prior (e.g.
        // `AttachNeeded`/terminal) does the generic degrade below
        // correctly take over (fail-closed). NOT a broad silent remap: it
        // fires ONLY for `trust == Stale` with an otherwise-#71-illegal
        // `Retryable` target.
        let mut want_lane = want_lane;
        if outcome.trust == StageOutputTrust::Stale {
            if let Some(prior_lane) = from_lane {
                if prior_lane.try_transition(want_lane).is_err() {
                    for cand in [LaneState::Crashed, LaneState::Pending] {
                        if prior_lane.can_transition_to(cand) {
                            want_lane = cand;
                            break;
                        }
                    }
                }
            }
        }

        // Validate the durable LaneState transition from the prior
        // reconcile row (if any) via #71 try_transition. Per-job degrade
        // on an #71-impossible transition (lesson 8b): hold lane_state,
        // surface needs_attention, CONTINUE the pass.
        let mut to_lane = want_lane;
        let mut decision = decision;
        let mut recovery = recovery;
        let mut rationale = outcome.rationale.clone();
        let mut impossible = false;
        if let Some(from) = from_lane {
            if let Err(err) = from.try_transition(want_lane) {
                impossible = true;
                to_lane = from; // unchanged
                decision = ReconciliationDecision::PendingAttach;
                recovery = RecoveryAction::AttachManually;
                rationale = format!(
                    "operator attention required (manual reconcile): \
                     impossible lane transition {}->{} ({}); durable \
                     lane_state left unchanged at '{}'; trust outcome was \
                     {} — {}",
                    err.from,
                    err.to,
                    err.kind,
                    from.as_str(),
                    outcome.trust.as_str(),
                    outcome.rationale,
                );
            }
        }

        // Record the sanitized decision (#71 persistence — AC6). The
        // claim_state is the pure #71 classifier over the durable
        // jobs.state; #75 NEVER moves the stage (records job.stage).
        let claim_state = crate::reconciliation::classify_job(&job.state, job.pr_number.is_some());

        state
            .record_reconciliation_decision(
                &ReconciliationDecisionInput {
                    job_id: job.job_id.clone(),
                    attempt_id: job.attempt_id.clone(),
                    issue_number: job.issue_number,
                    from_claim_state: prior.as_ref().map(|r| r.claim_state),
                    to_claim_state: claim_state,
                    from_lane_state: from_lane,
                    to_lane_state: to_lane,
                    decision,
                    recovery_action: recovery,
                    stage: job.stage.clone(),
                    stage_attempt_id: lease.as_ref().map(|l| l.stage_attempt_id.clone()),
                    rationale: rationale.clone(),
                },
                now,
            )
            .await
            .with_context(|| {
                format!(
                    "stage-output trust: record_reconciliation_decision {}",
                    job.job_id
                )
            })?;

        state
            .upsert_reconciliation_state(&ReconciliationStateRow {
                job_id: job.job_id.clone(),
                attempt_id: job.attempt_id.clone(),
                issue_number: job.issue_number,
                claim_state,
                lane_state: to_lane,
                decision,
                recovery_action: recovery,
                stage: job.stage.clone(),
                stage_attempt_id: lease.as_ref().map(|l| l.stage_attempt_id.clone()),
                lease_id: lease.as_ref().map(|l| l.lease_id.clone()),
                cooldown_id: None,
                workpad_comment_id: Some(job.workpad_comment_id.clone()),
                branch_name: job.branch_name.clone(),
                pr_number: job.pr_number.clone(),
                pr_url: job.pr_url.clone(),
                worktree_path: job.worktree_path.clone(),
                container_id: job.container_id.clone(),
                session_id: prior.as_ref().and_then(|r| r.session_id.clone()),
                reconciled_at: now.to_string(),
                created_at: prior
                    .as_ref()
                    .map(|r| r.created_at.clone())
                    .unwrap_or_else(|| now.to_string()),
                updated_at: now.to_string(),
            })
            .await
            .with_context(|| {
                format!(
                    "stage-output trust: upsert_reconciliation_state {}",
                    job.job_id
                )
            })?;

        match outcome.trust {
            StageOutputTrust::Trusted => report.trusted += 1,
            StageOutputTrust::Stale => report.stale += 1,
            StageOutputTrust::Ignored => report.ignored += 1,
            StageOutputTrust::Contradictory => {
                report.contradictory += 1;
                report.needs_attention += 1;
            }
            StageOutputTrust::Invalid => {
                report.invalid += 1;
                report.needs_attention += 1;
            }
            StageOutputTrust::Missing => {
                report.missing += 1;
                report.needs_attention += 1;
            }
            StageOutputTrust::AttachNeeded => {
                report.attach_needed += 1;
                report.needs_attention += 1;
            }
        }
        if impossible {
            report.needs_attention += 1;
        }

        report.jobs.push(VerifiedStageOutput {
            issue_number: job.issue_number,
            job_id: job.job_id.clone(),
            trust: outcome.trust,
            decision,
            recovery,
            from_lane_state: from_lane,
            to_lane_state: to_lane,
            rationale,
        });
        report.total += 1;
    }
    Ok(report)
}

#[cfg(test)]
mod type_tests {
    use super::*;

    #[test]
    fn stage_output_trust_round_trips_as_snake_case() {
        let all = [
            (StageOutputTrust::Trusted, "trusted"),
            (StageOutputTrust::Stale, "stale"),
            (StageOutputTrust::Ignored, "ignored"),
            (StageOutputTrust::Contradictory, "contradictory"),
            (StageOutputTrust::Invalid, "invalid"),
            (StageOutputTrust::Missing, "missing"),
            (StageOutputTrust::AttachNeeded, "attach_needed"),
        ];
        for (v, s) in all {
            assert_eq!(v.as_str(), s, "as_str for {v:?}");
            assert_eq!(StageOutputTrust::from_str(s).unwrap(), v, "FromStr {s}");
            let json = serde_json::to_string(&v).unwrap();
            assert_eq!(json, format!("\"{s}\""), "serde wire for {v:?}");
            let back: StageOutputTrust = serde_json::from_str(&json).unwrap();
            assert_eq!(back, v, "serde round-trip {v:?}");
        }
        assert!(StageOutputTrust::from_str("nope").is_err());
        assert!(StageOutputTrust::from_str("").is_err());
        assert!(
            StageOutputTrust::from_str("Trusted").is_err(),
            "case-sensitive closed set"
        );
    }
}

#[cfg(test)]
mod classify_tests {
    use super::*;

    #[allow(clippy::too_many_arguments)]
    fn ev(
        parse: ParseEvidence,
        job_stage: &str,
        job_state: &str,
        attempt: AttemptIdentity,
        lease: LeaseConsistency,
        timeliness: Timeliness,
        paths_ok: bool,
        db_pr_contra: bool,
        internal_contra: bool,
        sentinel_only: bool,
    ) -> StageOutputTrustEvidence {
        StageOutputTrustEvidence {
            parse,
            job_stage: job_stage.to_string(),
            job_state: job_state.to_string(),
            attempt,
            lease,
            timeliness,
            evidence_paths_wellformed: paths_ok,
            db_pr_contradiction: db_pr_contra,
            internally_contradictory: internal_contra,
            nl_sentinel_only: sentinel_only,
        }
    }

    fn parsed(stage: &str, status: &str) -> ParseEvidence {
        ParseEvidence::Parsed {
            claimed_stage: stage.to_string(),
            status: status.to_string(),
        }
    }

    // --- D5: the narrow Trusted predicate (Plan/Execute/Verify). ---

    #[test]
    fn trusted_when_all_consistent_plan() {
        let o = classify_stage_output_trust(&ev(
            parsed("plan", "success"),
            "plan",
            "planning",
            AttemptIdentity::Match,
            LeaseConsistency::Consistent,
            Timeliness::Fresh,
            true,
            false,
            false,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::Trusted);
    }

    #[test]
    fn trusted_when_lease_not_applicable_execute() {
        // "where 2b is enabled": no lease => NotApplicable is still trusted.
        let o = classify_stage_output_trust(&ev(
            parsed("execute", "success"),
            "execute",
            "executing",
            AttemptIdentity::Match,
            LeaseConsistency::NotApplicable,
            Timeliness::Fresh,
            true,
            false,
            false,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::Trusted);
    }

    #[test]
    fn trusted_legal_forward_stage_verify() {
        // job on execute, output claims verify (a #71-legal forward) =>
        // trusted (advance to the next fixed stage without rerunning).
        let o = classify_stage_output_trust(&ev(
            parsed("verify", "success"),
            "execute",
            "executing",
            AttemptIdentity::Match,
            LeaseConsistency::Consistent,
            Timeliness::Unknown,
            true,
            false,
            false,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::Trusted);
    }

    // --- D5: closed buckets. ---

    #[test]
    fn file_missing_is_missing() {
        let o = classify_stage_output_trust(&ev(
            ParseEvidence::FileMissing,
            "plan",
            "planning",
            AttemptIdentity::Unknown,
            LeaseConsistency::NotApplicable,
            Timeliness::Unknown,
            false,
            false,
            false,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::Missing);
    }

    #[test]
    fn malformed_schema_is_invalid() {
        let o = classify_stage_output_trust(&ev(
            ParseEvidence::MalformedSchema,
            "execute",
            "executing",
            AttemptIdentity::Unknown,
            LeaseConsistency::NotApplicable,
            Timeliness::Unknown,
            false,
            false,
            false,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::Invalid);
    }

    #[test]
    fn mismatched_attempt_is_stale_ac4() {
        // AC4: output from a prior/superseded attempt must NOT advance.
        let o = classify_stage_output_trust(&ev(
            parsed("execute", "success"),
            "execute",
            "executing",
            AttemptIdentity::Mismatch,
            LeaseConsistency::Consistent,
            Timeliness::Fresh,
            true,
            false,
            false,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::Stale);
    }

    #[test]
    fn stale_timestamp_without_match_is_stale() {
        // A Stale timestamp fails closed ONLY when attempt identity is
        // NOT a positive current-attempt Match (here: Unknown — no
        // corroborating current-attempt evidence). A Match artifact's
        // old mtime is expected (see `trusted_when_match_even_if_timestamp_stale`).
        let o = classify_stage_output_trust(&ev(
            parsed("plan", "success"),
            "plan",
            "planning",
            AttemptIdentity::Unknown,
            LeaseConsistency::Consistent,
            Timeliness::Stale,
            true,
            false,
            false,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::Stale);
    }

    #[test]
    fn trusted_when_match_even_if_timestamp_stale() {
        // AC6 production case: a legitimately-completed CURRENT-attempt
        // (Match) artifact persists unmodified through every later
        // stage, so its mtime is far older than a heartbeat-scale
        // freshness boundary. A positive AttemptIdentity::Match is the
        // authoritative current-attempt evidence — the artifact is
        // Trusted regardless of the stale mtime; requeuing it here would
        // be a denial-of-recovery (break AC6).
        let o = classify_stage_output_trust(&ev(
            parsed("plan", "success"),
            "plan",
            "planning",
            AttemptIdentity::Match,
            LeaseConsistency::Consistent,
            Timeliness::Stale,
            true,
            false,
            false,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::Trusted);
    }

    #[test]
    fn backward_claimed_stage_is_contradictory_ac5() {
        // AC5: job on verify, output claims plan (a BACKWARD move) =>
        // Contradictory (record + fail closed).
        let o = classify_stage_output_trust(&ev(
            parsed("plan", "success"),
            "verify",
            "verifying",
            AttemptIdentity::Match,
            LeaseConsistency::Consistent,
            Timeliness::Fresh,
            true,
            false,
            false,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::Contradictory);
    }

    #[test]
    fn db_pr_contradiction_is_contradictory_ac5() {
        let o = classify_stage_output_trust(&ev(
            parsed("verify", "success"),
            "verify",
            "verifying",
            AttemptIdentity::Match,
            LeaseConsistency::Consistent,
            Timeliness::Fresh,
            true,
            true,
            false,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::Contradictory);
    }

    #[test]
    fn internally_contradictory_is_contradictory_ac5() {
        // status==success while a typed error is present.
        let o = classify_stage_output_trust(&ev(
            parsed("execute", "success"),
            "execute",
            "executing",
            AttemptIdentity::Match,
            LeaseConsistency::Consistent,
            Timeliness::Fresh,
            true,
            false,
            true,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::Contradictory);
    }

    #[test]
    fn valid_but_non_advancing_status_is_ignored() {
        // Structurally valid, same stage, but status=pending => does not
        // advance completed work and is not contradictory => Ignored.
        let o = classify_stage_output_trust(&ev(
            parsed("plan", "pending"),
            "plan",
            "planning",
            AttemptIdentity::Match,
            LeaseConsistency::Consistent,
            Timeliness::Fresh,
            true,
            false,
            false,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::Ignored);
    }

    #[test]
    fn valid_unknown_attempt_no_contradiction_is_ignored() {
        // Parsed, consistent stage/status, but attempt Unknown and no
        // contradiction => not provably Trusted, not contradictory,
        // not stale => Ignored (superseded/not-relevant, fail-soft).
        let o = classify_stage_output_trust(&ev(
            parsed("execute", "success"),
            "execute",
            "executing",
            AttemptIdentity::Unknown,
            LeaseConsistency::Consistent,
            Timeliness::Fresh,
            true,
            false,
            false,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::Ignored);
    }

    #[test]
    fn inconsistent_lease_is_attach_needed() {
        // Parsed + Match + Fresh but lease metadata Inconsistent and not
        // a contradiction/stale => fail-closed AttachNeeded.
        let o = classify_stage_output_trust(&ev(
            parsed("execute", "success"),
            "execute",
            "executing",
            AttemptIdentity::Match,
            LeaseConsistency::Inconsistent,
            Timeliness::Fresh,
            true,
            false,
            false,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::AttachNeeded);
    }

    #[test]
    fn malformed_evidence_paths_is_attach_needed() {
        // Everything Trusted-shaped except evidence paths not wellformed
        // (D8 syntactic check failed) => fail-closed AttachNeeded.
        let o = classify_stage_output_trust(&ev(
            parsed("plan", "success"),
            "plan",
            "planning",
            AttemptIdentity::Match,
            LeaseConsistency::Consistent,
            Timeliness::Fresh,
            false,
            false,
            false,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::AttachNeeded);
    }

    // --- D4: sentinel subordination (AC3). ---

    #[test]
    fn sentinel_cannot_override_parsed_canonical_output() {
        // AC3/D4: a Parsed input with nl_sentinel_only==true is STILL
        // canonical-first — the sentinel is irrelevant and the result is
        // exactly what it would be without the sentinel (Trusted here),
        // proving the sentinel never overrides parsed structured output.
        let with = classify_stage_output_trust(&ev(
            parsed("plan", "success"),
            "plan",
            "planning",
            AttemptIdentity::Match,
            LeaseConsistency::Consistent,
            Timeliness::Fresh,
            true,
            false,
            false,
            true,
        ));
        let without = classify_stage_output_trust(&ev(
            parsed("plan", "success"),
            "plan",
            "planning",
            AttemptIdentity::Match,
            LeaseConsistency::Consistent,
            Timeliness::Fresh,
            true,
            false,
            false,
            false,
        ));
        assert_eq!(with.trust, StageOutputTrust::Trusted);
        assert_eq!(
            with.trust, without.trust,
            "a parsed canonical output is unaffected by nl_sentinel_only"
        );
    }

    #[test]
    fn sentinel_only_with_no_structured_output_never_trusted() {
        // No valid structured output + sentinel => at most informs
        // Missing/Invalid; NEVER Trusted, NEVER advances.
        let m = classify_stage_output_trust(&ev(
            ParseEvidence::FileMissing,
            "plan",
            "planning",
            AttemptIdentity::Unknown,
            LeaseConsistency::NotApplicable,
            Timeliness::Unknown,
            false,
            false,
            false,
            true,
        ));
        assert_ne!(m.trust, StageOutputTrust::Trusted);
        assert_eq!(m.trust, StageOutputTrust::Missing);
        let i = classify_stage_output_trust(&ev(
            ParseEvidence::MalformedSchema,
            "execute",
            "executing",
            AttemptIdentity::Unknown,
            LeaseConsistency::NotApplicable,
            Timeliness::Unknown,
            false,
            false,
            false,
            true,
        ));
        assert_ne!(i.trust, StageOutputTrust::Trusted);
        assert_eq!(i.trust, StageOutputTrust::Invalid);
    }

    // --- D5: total / never-panics / operator-safe full-matrix oracle
    // (mirror worker_recovery.rs total_never_panics_*). ---

    #[test]
    fn total_never_panics_over_the_full_matrix_and_rationale_is_operator_safe() {
        let parses = [
            ParseEvidence::FileMissing,
            ParseEvidence::MalformedSchema,
            ParseEvidence::Parsed {
                claimed_stage: "plan".into(),
                status: "success".into(),
            },
            ParseEvidence::Parsed {
                claimed_stage: "execute".into(),
                status: "pending".into(),
            },
            ParseEvidence::Parsed {
                claimed_stage: "verify".into(),
                status: "failed".into(),
            },
            ParseEvidence::Parsed {
                claimed_stage: "bogus".into(),
                status: "weird".into(),
            },
        ];
        for parse in &parses {
            for js in ["plan", "execute", "verify", "bogus", ""] {
                for jst in [
                    "planning",
                    "executing",
                    "verifying",
                    "pr_opened",
                    "garbage",
                    "",
                ] {
                    for at in [
                        AttemptIdentity::Match,
                        AttemptIdentity::Mismatch,
                        AttemptIdentity::Unknown,
                    ] {
                        for lc in [
                            LeaseConsistency::Consistent,
                            LeaseConsistency::Inconsistent,
                            LeaseConsistency::NotApplicable,
                        ] {
                            for tl in [Timeliness::Fresh, Timeliness::Stale, Timeliness::Unknown] {
                                for p in [false, true] {
                                    for d in [false, true] {
                                        for ic in [false, true] {
                                            for so in [false, true] {
                                                let o = classify_stage_output_trust(&ev(
                                                    parse.clone(),
                                                    js,
                                                    jst,
                                                    at,
                                                    lc,
                                                    tl,
                                                    p,
                                                    d,
                                                    ic,
                                                    so,
                                                ));
                                                // operator-safe: never a raw account/provider/credential token
                                                assert!(
                                                    !o.rationale.contains("acct-"),
                                                    "rationale leaked account: {}",
                                                    o.rationale
                                                );
                                                assert!(
                                                    !o.rationale
                                                        .to_lowercase()
                                                        .contains("credential"),
                                                    "rationale leaked credential: {}",
                                                    o.rationale
                                                );
                                                assert!(
                                                    !o.rationale.contains("claude"),
                                                    "rationale leaked provider: {}",
                                                    o.rationale
                                                );
                                                // rationale names the trust outcome
                                                assert!(
                                                    o.rationale.contains(o.trust.as_str()),
                                                    "rationale must name the trust outcome: {}",
                                                    o.rationale
                                                );
                                                // D4 invariant: a Parsed input is NEVER
                                                // Missing (Missing is the file-absent
                                                // bucket only) and a Parsed-but-sentinel
                                                // input never silently becomes Trusted
                                                // via the sentinel.
                                                if let ParseEvidence::Parsed { .. } = parse {
                                                    assert_ne!(
                                                        o.trust,
                                                        StageOutputTrust::Missing,
                                                        "a parsed output is never Missing"
                                                    );
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod orchestrator_tests {
    use super::*;
    use crate::reconciliation::{JobClaimState, LaneState, ReconciliationDecision, RecoveryAction};
    use crate::state::{JobRow, ReconciliationStateRow, StateStore};

    const NOW: &str = "2026-05-19T12:00:00.000Z";

    async fn store() -> (tempfile::TempDir, StateStore) {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let s = StateStore::open(&url).await.unwrap();
        (dir, s)
    }

    fn job(issue: i64, id: &str, state: &str, stage: &str) -> JobRow {
        JobRow {
            job_id: id.to_string(),
            attempt_id: format!("{id}-1"),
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

    /// Write `<dir>/stages/<stage>.json` and return the `stages` dir
    /// path (exactly the `JobRow.stage_output_path` shape lane.rs sets).
    fn write_artifact(base: &std::path::Path, stage: &str, json: &str) -> String {
        let stages = base.join("stages");
        std::fs::create_dir_all(&stages).unwrap();
        std::fs::write(stages.join(format!("{stage}.json")), json).unwrap();
        stages.to_string_lossy().to_string()
    }

    fn ok_output(stage: &str) -> String {
        format!(
            r#"{{"stage":"{stage}","status":"success","summary":"done",
               "evidence":["src/x.rs:1"],"next_action":"proceed",
               "follow_up_requests":[],"workpad_update":{{}},"error":null}}"#
        )
    }

    #[tokio::test]
    async fn empty_db_is_clean_zero_report() {
        let (_d, s) = store().await;
        let rep = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
        assert_eq!(rep.total, 0);
        assert_eq!(rep.jobs.len(), 0);
        assert_eq!(rep.needs_attention, 0);
    }

    #[tokio::test]
    async fn missing_artifact_is_missing_and_recorded() {
        let (_d, s) = store().await;
        let mut j = job(80, "job-80", "executing", "execute");
        j.stage_output_path = Some("/no/such/stages".into());
        s.claim_job(&j).await.unwrap();
        let rep = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
        assert_eq!(rep.total, 1);
        let v = &rep.jobs[0];
        assert_eq!(v.trust, StageOutputTrust::Missing);
        assert_eq!(v.recovery, RecoveryAction::AttachManually);
        assert!(rep.needs_attention >= 1);
        let decs = s.list_reconciliation_decisions("job-80").await.unwrap();
        assert_eq!(decs.len(), 1, "AC5: a decision is durably recorded");
        let st = s.get_reconciliation_state("job-80").await.unwrap().unwrap();
        assert_eq!(st.decision, ReconciliationDecision::PendingAttach);
        assert!(
            !v.rationale.contains("acct-seed") && !v.rationale.contains("claude"),
            "operator-safe rationale: {}",
            v.rationale
        );
    }

    #[tokio::test]
    async fn malformed_artifact_is_invalid() {
        let (d, s) = store().await;
        let base = d.path().join("wt-81");
        let p = write_artifact(&base, "plan", "{ not valid json");
        let mut j = job(81, "job-81", "planning", "plan");
        j.stage_output_path = Some(p);
        s.claim_job(&j).await.unwrap();
        let rep = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
        assert_eq!(rep.jobs[0].trust, StageOutputTrust::Invalid);
        assert!(rep.needs_attention >= 1);
    }

    #[tokio::test]
    async fn trusted_when_consistent_and_lease_matches() {
        use crate::accounts::{AccountSnapshotInput, AuditActorKind, LeaseRequest};
        let (d, s) = store().await;
        s.sync_accounts(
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
            NOW,
        )
        .await
        .unwrap();
        let base = d.path().join("wt-82");
        let p = write_artifact(&base, "execute", &ok_output("execute"));
        let mut j = job(82, "job-82", "executing", "execute");
        j.stage_output_path = Some(p);
        s.claim_job(&j).await.unwrap();
        // A current lease on the SAME stage with no prior reconcile row
        // => AttemptIdentity::Match.
        s.acquire_stage_attempt_lease(
            &LeaseRequest {
                job_id: "job-82".into(),
                attempt_id: "job-82-1".into(),
                issue_number: 82,
                stage: "execute".into(),
                account_id: "acct-seed".into(),
            },
            NOW,
            "2026-05-19T13:00:00.000Z",
        )
        .await
        .unwrap();
        let rep = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
        let v = &rep.jobs[0];
        assert_eq!(v.trust, StageOutputTrust::Trusted);
        assert_eq!(v.decision, ReconciliationDecision::Proceed);
        assert_eq!(rep.trusted, 1);
        assert_eq!(rep.needs_attention, 0);
        // AC6: Trusted is RECORDED so #72/#73/#74 don't re-run the work.
        let st = s.get_reconciliation_state("job-82").await.unwrap().unwrap();
        assert_eq!(st.decision, ReconciliationDecision::Proceed);
        assert_eq!(st.stage, "execute", "#75 never moves the stage");
    }

    #[tokio::test]
    async fn mismatched_attempt_is_stale_ac4() {
        use crate::accounts::{AccountSnapshotInput, AuditActorKind, LeaseRequest};
        let (d, s) = store().await;
        s.sync_accounts(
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
            NOW,
        )
        .await
        .unwrap();
        let base = d.path().join("wt-83");
        let p = write_artifact(&base, "execute", &ok_output("execute"));
        let mut j = job(83, "job-83", "executing", "execute");
        j.stage_output_path = Some(p);
        s.claim_job(&j).await.unwrap();
        s.acquire_stage_attempt_lease(
            &LeaseRequest {
                job_id: "job-83".into(),
                attempt_id: "job-83-1".into(),
                issue_number: 83,
                stage: "execute".into(),
                account_id: "acct-seed".into(),
            },
            NOW,
            "2026-05-19T13:00:00.000Z",
        )
        .await
        .unwrap();
        // Seed a prior reconcile row whose stage_attempt_id differs from
        // the current lease's (a superseded attempt on the same stage).
        s.upsert_reconciliation_state(&ReconciliationStateRow {
            job_id: "job-83".into(),
            attempt_id: "job-83-1".into(),
            issue_number: 83,
            claim_state: JobClaimState::Active,
            lane_state: LaneState::Running,
            decision: ReconciliationDecision::Resume,
            recovery_action: RecoveryAction::ResumeSameWorker,
            stage: "execute".into(),
            stage_attempt_id: Some("stale-attempt-xyz".into()),
            lease_id: None,
            cooldown_id: None,
            workpad_comment_id: None,
            branch_name: None,
            pr_number: None,
            pr_url: None,
            worktree_path: None,
            container_id: None,
            session_id: None,
            reconciled_at: "2026-05-19T11:00:00.000Z".into(),
            created_at: "2026-05-19T11:00:00.000Z".into(),
            updated_at: "2026-05-19T11:00:00.000Z".into(),
        })
        .await
        .unwrap();
        let rep = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
        let v = &rep.jobs[0];
        assert_eq!(
            v.trust,
            StageOutputTrust::Stale,
            "AC4: a superseded prior attempt's output must not advance"
        );
        assert_eq!(v.recovery, RecoveryAction::Requeue);
    }

    #[tokio::test]
    async fn contradictory_backward_stage_records_decision_ac5() {
        let (d, s) = store().await;
        let base = d.path().join("wt-84");
        // The job is on `verify`, so the orchestrator reads
        // <stages>/verify.json. We write that file with a body that
        // CLAIMS `plan` — a BACKWARD move vs the job stage — so the
        // PURE classifier (via assert_forward_stage) returns
        // Contradictory. `write_artifact(base, "verify", body)` writes
        // exactly <base>/stages/verify.json with `body`.
        let p = write_artifact(&base, "verify", &ok_output("plan"));
        let mut j = job(84, "job-84", "verifying", "verify");
        j.stage_output_path = Some(p);
        s.claim_job(&j).await.unwrap();
        let rep = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
        let v = &rep.jobs[0];
        assert_eq!(v.trust, StageOutputTrust::Contradictory);
        assert_eq!(v.decision, ReconciliationDecision::PendingAttach);
        // AC5: the contradiction is durably recorded.
        let decs = s.list_reconciliation_decisions("job-84").await.unwrap();
        assert_eq!(decs.len(), 1);
        assert_eq!(decs[0].to_lane_state, LaneState::AttachNeeded);
    }

    #[tokio::test]
    async fn one_bad_job_does_not_starve_the_pass_lesson_8b() {
        // Seed a prior reconcile row for job-85 whose lane_state is
        // terminal `Done` (#71 rejects every transition). A Trusted
        // output wants Running; Done->Running is #71-impossible => the
        // job is degraded PER-JOB (needs_attention++, durable lane_state
        // held at Done, the rest of the row rewritten) and job-86 is
        // STILL processed.
        let (d, s) = store().await;
        let base85 = d.path().join("wt-85");
        let p85 = write_artifact(&base85, "execute", &ok_output("execute"));
        let mut j85 = job(85, "job-85", "executing", "execute");
        j85.stage_output_path = Some(p85);
        s.claim_job(&j85).await.unwrap();
        let base86 = d.path().join("wt-86");
        let p86 = write_artifact(&base86, "plan", &ok_output("plan"));
        let mut j86 = job(86, "job-86", "planning", "plan");
        j86.stage_output_path = Some(p86);
        s.claim_job(&j86).await.unwrap();
        s.upsert_reconciliation_state(&ReconciliationStateRow {
            job_id: "job-85".into(),
            attempt_id: "job-85-1".into(),
            issue_number: 85,
            claim_state: JobClaimState::Done,
            lane_state: LaneState::Done, // terminal — rejects everything
            decision: ReconciliationDecision::Done,
            recovery_action: RecoveryAction::None,
            stage: "execute".into(),
            stage_attempt_id: None,
            lease_id: None,
            cooldown_id: None,
            workpad_comment_id: None,
            branch_name: None,
            pr_number: None,
            pr_url: None,
            worktree_path: None,
            container_id: None,
            session_id: None,
            reconciled_at: "2026-05-19T00:00:00.000Z".into(),
            created_at: "2026-05-19T00:00:00.000Z".into(),
            updated_at: "2026-05-19T00:00:00.000Z".into(),
        })
        .await
        .unwrap();
        let rep = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
        assert_eq!(rep.total, 2, "one bad job must not abort the pass");
        let bad = rep.jobs.iter().find(|v| v.issue_number == 85).unwrap();
        assert!(
            bad.rationale.to_lowercase().contains("impossible")
                && bad.rationale.to_lowercase().contains("operator"),
            "bad job carries impossible-transition operator guidance: {}",
            bad.rationale
        );
        let st85 = s.get_reconciliation_state("job-85").await.unwrap().unwrap();
        assert_eq!(
            st85.lane_state,
            LaneState::Done,
            "fail-closed: impossible transition leaves the durable lane_state unchanged"
        );
        assert!(rep.needs_attention >= 1);
        assert!(rep.jobs.iter().any(|v| v.issue_number == 86));
    }

    #[tokio::test]
    async fn idempotent_second_pass_is_safe() {
        let (d, s) = store().await;
        let base = d.path().join("wt-87");
        let p = write_artifact(&base, "execute", &ok_output("execute"));
        let mut j = job(87, "job-87", "executing", "execute");
        j.stage_output_path = Some(p);
        s.claim_job(&j).await.unwrap();
        let r1 = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
        let r2 = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
        assert_eq!(r1.total, r2.total);
        assert_eq!(
            r1.jobs[0].to_lane_state, r2.jobs[0].to_lane_state,
            "a second pass over an already-verified job is a safe no-op"
        );
    }

    #[tokio::test]
    async fn two_nonterminal_rows_same_issue_are_each_processed() {
        // I3 regression: iterate the enumerated list_non_terminal_jobs
        // rows DIRECTLY (no find_job_by_issue per-issue re-read). Two
        // claims with the same issue but distinct job_id => two rows =>
        // each processed exactly once, no duplicate decisions.
        let (d, s) = store().await;
        let pa = write_artifact(&d.path().join("wt-88a"), "plan", &ok_output("plan"));
        let pb = write_artifact(&d.path().join("wt-88b"), "plan", &ok_output("plan"));
        let mut a = job(88, "job-88a", "planning", "plan");
        a.stage_output_path = Some(pa);
        let mut b = job(88, "job-88b", "planning", "plan");
        b.stage_output_path = Some(pb);
        s.claim_job(&a).await.unwrap();
        s.claim_job(&b).await.unwrap();
        let rep = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
        assert_eq!(rep.total, 2, "no per-issue collapse, no N× inflation");
        let ids: std::collections::BTreeSet<_> =
            rep.jobs.iter().map(|v| v.job_id.clone()).collect();
        assert_eq!(
            ids,
            ["job-88a".to_string(), "job-88b".to_string()]
                .into_iter()
                .collect()
        );
        assert_eq!(
            s.list_reconciliation_decisions("job-88a")
                .await
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            s.list_reconciliation_decisions("job-88b")
                .await
                .unwrap()
                .len(),
            1
        );
    }
}
