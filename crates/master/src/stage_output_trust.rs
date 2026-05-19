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
