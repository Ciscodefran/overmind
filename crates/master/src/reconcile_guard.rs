//! The master-owned **Reconciliation-First Dispatch Guard** (Issue #72,
//! Phase 2c / Slice 2). This is the DISPATCH-TIME reconciliation gate —
//! SEPARATE from and NOT a replacement for the #51 claim-time
//! **Duplicate-Dispatch Guard** (`dispatch_guard.rs`, byte-frozen here).
//!
//! Split deliberately (mirrors #51's split + #71's pure-core):
//!  * `classify_reconcile` — a PURE, total, deterministic, fail-closed
//!    classifier (NO I/O; input pre-read) so it is exhaustively
//!    unit-tested without sqlite/gh.
//!  * `reconcile_before_dispatch` — a thin async orchestrator: durable
//!    DB reads FIRST, a bounded `gh pr list --head` ONLY on ambiguous/
//!    conflicting evidence (AC4), then `classify_reconcile`, then on a
//!    CONFLICT/gating outcome (any decision that is NOT `Proceed` AND
//!    NOT `Resume`) it records a sanitized reconciliation decision (#71
//!    persistence). `Proceed` AND a clean `Resume` (the AC1/AC5 resume
//!    path) are non-conflicting continuations and record NOTHING.
//!
//! It DECIDES + GATES dispatch only — it executes NO recovery
//! (master-restart #73 / worker #74 / stage-output classifier #75 /
//! pending-attach Workpad #76 / final smoke #77 are OUT) and NEVER
//! writes/corrects the GitHub Workpad (that stays #76/#42-family).

use crate::reconciliation::{JobClaimState, LaneState, ReconciliationDecision, RecoveryAction};

/// The JobRow-derived subset the durable readers can supply (no I/O —
/// pre-read by the orchestrator). Mirrors the #51 binary-on-presence
/// discipline: any `Some(ExistingJobSnapshot)` is a prior claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingJobSnapshot {
    pub job_id: String,
    pub attempt_id: String,
    pub state: String,
    pub stage: String,
    pub pr_number: Option<String>,
}

/// The `ReconciliationStateRow`-derived subset the orchestrator pre-reads
/// (#71 `get_reconciliation_state`). `None` when no prior reconcile row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriorReconcileSnapshot {
    pub claim_state: JobClaimState,
    pub lane_state: LaneState,
    pub decision: ReconciliationDecision,
}

/// All reconciliation evidence, pre-read (PURE input — no I/O).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcileEvidence {
    pub existing: Option<ExistingJobSnapshot>,
    pub workpad_state: Option<crate::workpad::WorkpadState>,
    pub stage_output_status: Option<String>,
    pub active_lease: bool,
    /// Reserved for the recovery slices (#73+); #72's classifier/orchestrator
    /// do not branch on it.
    pub active_cooldown: bool,
    pub gh_open_pr: Option<String>,
    pub blocking_dependency: bool,
    pub prior_reconcile: Option<PriorReconcileSnapshot>,
}

/// The guard outcome — bundles the #71 types (D2). `rationale` is
/// operator-safe sanitized text ONLY (D6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcileOutcome {
    pub decision: ReconciliationDecision,
    pub recovery: RecoveryAction,
    pub claim_state: JobClaimState,
    pub lane_state: LaneState,
    pub rationale: String,
}

/// Map a `jobs.state` string + has-PR hint to a #71 `JobClaimState`
/// (reuse the frozen #71 pure map).
fn claim_state_for(existing: &Option<ExistingJobSnapshot>) -> JobClaimState {
    match existing {
        None => JobClaimState::Pending,
        Some(j) => crate::reconciliation::classify_job(&j.state, j.pr_number.is_some()),
    }
}

/// Is this Workpad state an active/occupied state for the consistency
/// check (active family + PrOpened)? Pure; exhaustive over the closed 8.
fn workpad_is_active(w: crate::workpad::WorkpadState) -> bool {
    use crate::workpad::WorkpadState::*;
    match w {
        Claimed | Planning | Executing | Verifying | PrOpened => true,
        Pending | Blocked | Failed => false,
    }
}

/// PURE, TOTAL, DETERMINISTIC, FAIL-CLOSED reconciliation classifier
/// (D5). First match wins; NEVER `Proceed` when any duplicate-run /
/// duplicate-PR / cross-source conflict evidence is present.
pub fn classify_reconcile(ev: &ReconcileEvidence) -> ReconcileOutcome {
    let cs = claim_state_for(&ev.existing);
    let job_state = ev.existing.as_ref().map(|j| j.state.as_str());
    let job_id = ev
        .existing
        .as_ref()
        .map(|j| j.job_id.as_str())
        .unwrap_or("none");
    let active_state = matches!(
        job_state,
        Some("claimed")
            | Some("planning")
            | Some("executing")
            | Some("verifying")
            | Some("reviewable")
    );
    let has_durable_pr = ev
        .existing
        .as_ref()
        .map(|j| j.pr_number.is_some())
        .unwrap_or(false);

    // -- D5.1: clean new dispatch (no row + zero conflict signals).
    if ev.existing.is_none()
        && ev.workpad_state.is_none()
        && ev.stage_output_status.is_none()
        && ev.gh_open_pr.is_none()
        && !ev.active_lease
        && !ev.blocking_dependency
        && ev.prior_reconcile.is_none()
    {
        return ReconcileOutcome {
            decision: ReconciliationDecision::Proceed,
            recovery: RecoveryAction::None,
            claim_state: JobClaimState::Pending,
            lane_state: LaneState::Pending,
            rationale: format!(
                "proceed: issue has no prior claim/Workpad/PR/stage evidence; job={job_id}"
            ),
        };
    }

    // -- D5.2: duplicate-PR prevention (DB-first then Workpad then gh).
    // `cs == PrOpened` ties this fail-closed to the SAME #71 `classify_job`
    // map `claim_state_for` already uses: a `jobs.state=="pr_opened"` row
    // with NO durable `pr_number` (e.g. a crash between the non-atomic
    // `set_job_runtime` and `set_job_state("pr_opened")` writes) must NOT
    // fall through to the D5.8 residual `Proceed` and re-dispatch a PR.
    let job_pr_opened = matches!(cs, JobClaimState::PrOpened);
    if has_durable_pr
        || job_pr_opened
        || ev.workpad_state == Some(crate::workpad::WorkpadState::PrOpened)
        || ev.gh_open_pr.is_some()
    {
        return ReconcileOutcome {
            decision: ReconciliationDecision::Done,
            recovery: RecoveryAction::None,
            claim_state: JobClaimState::PrOpened,
            lane_state: LaneState::Done,
            rationale: format!(
                "done: duplicate-PR prevention (durable_pr={has_durable_pr} \
                 job_pr_opened={job_pr_opened} workpad_pr_opened={} gh_open_pr={}); \
                 job={job_id}; not re-dispatching",
                ev.workpad_state == Some(crate::workpad::WorkpadState::PrOpened),
                ev.gh_open_pr.is_some()
            ),
        };
    }

    // -- D5.3: active job / lease ⇒ duplicate-run prevention.
    if active_state || ev.active_lease {
        return ReconcileOutcome {
            decision: ReconciliationDecision::Blocked,
            recovery: RecoveryAction::WaitRetry,
            claim_state: cs,
            lane_state: LaneState::Running,
            rationale: format!(
                "blocked: duplicate-run prevention (active_state={active_state} \
                 active_lease={}); claim_state={}; job={job_id}",
                ev.active_lease,
                cs.as_str()
            ),
        };
    }

    // -- D5.4: unresolved blocking dependency / blocked state.
    if ev.blocking_dependency || job_state == Some("blocked") {
        return ReconcileOutcome {
            decision: ReconciliationDecision::Blocked,
            recovery: RecoveryAction::AttachManually,
            claim_state: cs,
            lane_state: LaneState::AttachNeeded,
            rationale: format!(
                "blocked: unresolved dependency (blocking_dependency={} \
                 jobs_state={}); claim_state={}; job={job_id}",
                ev.blocking_dependency,
                job_state.unwrap_or("none"),
                cs.as_str()
            ),
        };
    }

    // Cross-source consistency: when a Workpad and/or stage-output is
    // present alongside a non-terminal jobs.state they must AGREE with a
    // pending shape; any disagreement is ambiguous (D5.6, fail-closed).
    let pending_state = job_state == Some("pending");
    let workpad_pending = matches!(
        ev.workpad_state,
        None | Some(crate::workpad::WorkpadState::Pending)
    );
    let stage_pending = matches!(ev.stage_output_status.as_deref(), None | Some("pending"));
    let workpad_conflicts = ev
        .workpad_state
        .map(|w| {
            workpad_is_active(w)
                || w == crate::workpad::WorkpadState::Failed
                || w == crate::workpad::WorkpadState::Blocked
        })
        .unwrap_or(false);

    // -- D5.5: pending + consistent + no lease/pr ⇒ resume.
    if pending_state && workpad_pending && stage_pending {
        return ReconcileOutcome {
            decision: ReconciliationDecision::Resume,
            recovery: RecoveryAction::ResumeSameWorker,
            claim_state: JobClaimState::Pending,
            lane_state: LaneState::Running,
            rationale: format!(
                "resume: pending job with consistent Workpad/stage evidence and \
                 no active lease/PR; job={job_id}"
            ),
        };
    }

    // -- D5.6: sources disagree / stale Workpad / lone stage out / a
    // present-but-non-pending Workpad / unknown jobs.state ⇒ ambiguous.
    let lone_stage_out = ev.existing.is_none() && ev.stage_output_status.is_some();
    let unknown_state = matches!(cs, JobClaimState::Ambiguous) && ev.existing.is_some();
    if lone_stage_out
        || workpad_conflicts
        || unknown_state
        || (ev.stage_output_status.is_some() && !stage_pending)
        || ev.prior_reconcile.is_some()
    {
        return ReconcileOutcome {
            decision: ReconciliationDecision::PendingAttach,
            recovery: RecoveryAction::AttachManually,
            claim_state: if ev.existing.is_some() {
                cs
            } else {
                JobClaimState::Ambiguous
            },
            lane_state: LaneState::AttachNeeded,
            rationale: format!(
                "pending_attach: source-of-truth conflict \
                 (jobs_state={} workpad={} stage_output={} \
                 prior_reconcile={}); job={job_id}; needs operator attach",
                job_state.unwrap_or("none"),
                ev.workpad_state.map(|w| w.as_str()).unwrap_or("none"),
                ev.stage_output_status.as_deref().unwrap_or("none"),
                ev.prior_reconcile.is_some()
            ),
        };
    }

    // -- D5.7: failed + consistent ⇒ failed.
    if job_state == Some("failed") {
        return ReconcileOutcome {
            decision: ReconciliationDecision::Failed,
            recovery: RecoveryAction::MarkFailed,
            claim_state: JobClaimState::Failed,
            lane_state: LaneState::Failed,
            rationale: format!("failed: prior attempt failed consistently; job={job_id}"),
        };
    }

    // -- D5.8: residual ⇒ Proceed (no conflict signal remained).
    ReconcileOutcome {
        decision: ReconciliationDecision::Proceed,
        recovery: RecoveryAction::None,
        claim_state: JobClaimState::Pending,
        lane_state: LaneState::Pending,
        rationale: format!("proceed: no conflicting evidence; job={job_id}"),
    }
}

/// The bounded duplicate-PR lookup seam (AC4). Production shells ONE
/// bounded `gh pr list -R <repo> --head <branch> --state all --json
/// number,url` (NEVER an unbounded scan), shaped EXACTLY like
/// `crates/master/src/dispatch.rs::GhReadyCandidateSource` (a `-R
/// <repo>` scoped `gh` call inside `spawn_blocking`). The SEAM is tested
/// PURELY via the `BoundedPrLookup` trait fakes (no `gh` PATH shim, no
/// `OVERMIND_PR_EXISTS`). Tests use `FakeBoundedPrLookup`.
#[async_trait::async_trait]
pub trait BoundedPrLookup: Send + Sync {
    /// `Ok(Some(number))` when GitHub has any (open OR closed) PR for
    /// `branch`; `Ok(None)` when none. The ONLY allowed network call,
    /// and ONLY on ambiguous/conflicting evidence (AC4).
    async fn open_pr_for_branch(&self, branch: &str) -> anyhow::Result<Option<String>>;
}

/// Production lookup: shells `gh` mirroring
/// `dispatch.rs::GhReadyCandidateSource`'s shape — one bounded call,
/// scoped with `-R <repo>` (does not rely on cwd) inside
/// `spawn_blocking`, parsing the first `{number,url}` object the same
/// way `pr_lifecycle.rs::first_pr_from_list` does. Thin shell-out with
/// NO dedicated unit test (acceptable for a thin `gh` wrapper,
/// consistent with `GhReadyCandidateSource`).
pub struct GhBoundedPrLookup {
    pub repo: String,
}

#[async_trait::async_trait]
impl BoundedPrLookup for GhBoundedPrLookup {
    async fn open_pr_for_branch(&self, branch: &str) -> anyhow::Result<Option<String>> {
        use anyhow::Context as _;
        let repo = self.repo.clone();
        let branch = branch.to_string();
        tokio::task::spawn_blocking(move || -> anyhow::Result<Option<String>> {
            let out = std::process::Command::new("gh")
                .args([
                    "pr",
                    "list",
                    "-R",
                    &repo,
                    "--head",
                    &branch,
                    "--state",
                    "all",
                    "--json",
                    "number,url",
                ])
                .output()
                .with_context(|| format!("running `gh pr list --head {branch}`"))?;
            if !out.status.success() {
                anyhow::bail!(
                    "`gh pr list --head {branch}` failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            let text = String::from_utf8_lossy(&out.stdout);
            // FAIL-CLOSED: a `gh`-success but unparseable/empty body is an
            // INFRA error, NOT a conclusive "no PR" — swallowing it to
            // `Ok(None)` could let an ambiguous candidate proceed and open
            // a DUPLICATE PR. Propagate; `reconcile_before_dispatch`
            // surfaces it as an Err (caller gates, never Proceeds).
            let v: serde_json::Value = serde_json::from_str(text.trim()).with_context(|| {
                format!("parsing `gh pr list --head {branch}` JSON output: {text:?}")
            })?;
            let n = v
                .as_array()
                .and_then(|a| a.first())
                .and_then(|f| f.get("number"))
                .and_then(|n| {
                    n.as_u64()
                        .map(|n| n.to_string())
                        .or_else(|| n.as_str().map(|s| s.to_string()))
                });
            Ok(n)
        })
        .await
        .context("spawn_blocking gh pr list --head")?
    }
}

#[cfg(test)]
pub struct FakeBoundedPrLookup {
    pub number: Option<String>,
}

#[cfg(test)]
#[async_trait::async_trait]
impl BoundedPrLookup for FakeBoundedPrLookup {
    async fn open_pr_for_branch(&self, _branch: &str) -> anyhow::Result<Option<String>> {
        Ok(self.number.clone())
    }
}

/// Async orchestrator (D3/D4/AC6). Durable DB reads FIRST; the bounded
/// `gh` lookup runs ONLY when DB/Workpad/stage evidence is ambiguous or
/// conflicting (AC4). On a CONFLICT/gating outcome (any decision that is
/// NOT `Proceed` AND NOT `Resume`) it records a sanitized #71
/// reconciliation decision (AC6). `Proceed` AND a clean `Resume` (the
/// AC1/AC5 resume path, Patch-1 semantics) are non-conflicting
/// continuations and record NOTHING (preserves #64 all-cooldown-resume).
pub async fn reconcile_before_dispatch(
    issue_number: u64,
    state: &crate::state::StateStore,
    workpad: &dyn crate::workpad::WorkpadStore,
    gh: &dyn BoundedPrLookup,
    now: &str,
) -> anyhow::Result<ReconcileOutcome> {
    use anyhow::Context as _;

    // ---- 1. durable DB FIRST.
    let existing = state
        .find_job_by_issue(issue_number as i64)
        .await
        .context("reconcile guard: reading the prior Lane Claim")?;
    let snapshot = existing.as_ref().map(|j| ExistingJobSnapshot {
        job_id: j.job_id.clone(),
        attempt_id: j.attempt_id.clone(),
        state: j.state.clone(),
        stage: j.stage.clone(),
        pr_number: j.pr_number.clone(),
    });
    let active_lease = match &existing {
        Some(j) => state
            .job_has_active_lease(&j.job_id)
            .await
            .context("reconcile guard: job_has_active_lease")?,
        None => false,
    };
    // #72 does not gate on cooldown (the dispatch TierA path already
    // handles cooldown). Reserved for the recovery slices; no live DB
    // read here. TODO(#73+): wire the cooldown-bypass gate.
    let active_cooldown = false;
    let prior_reconcile = match &existing {
        Some(j) => state
            .get_reconciliation_state(&j.job_id)
            .await
            .context("reconcile guard: get_reconciliation_state")?
            .map(|r| PriorReconcileSnapshot {
                claim_state: r.claim_state,
                lane_state: r.lane_state,
                decision: r.decision,
            }),
        None => None,
    };

    // ---- 2. Workpad state (durable issue-side source of truth).
    let workpad_state = match workpad
        .find(issue_number)
        .await
        .context("reconcile guard: finding the Workpad")?
    {
        Some(c) => crate::workpad::extract_json_block(&c.body)
            .and_then(|j| serde_json::from_str::<crate::workpad::WorkpadClaim>(&j).ok())
            .map(|claim| claim.state),
        None => None,
    };

    // ---- 3. stage-output status from the durable JobRow (no FS read in
    // the guard — #75 is the stage-output trust classifier; here we only
    // surface a coarse coherence hint from the persisted job state).
    let stage_output_status: Option<String> = None;

    // ---- 4. AC4: bounded gh ONLY when DB/Workpad/stage are ambiguous/
    // conflicting and the DB is NOT already PR-conclusive.
    let has_durable_pr = snapshot
        .as_ref()
        .map(|s| s.pr_number.is_some())
        .unwrap_or(false);
    // AC4 fail-closed trigger — bounded gh fires when the DB is NOT
    // PR-conclusive AND evidence hints at a possibly-open PR:
    //   * a Workpad in PrOpened (explicit PR hint), OR
    //   * a Workpad present with a present non-`pending` DB row (the
    //     active-job duplicate-PR defense: gh can upgrade a Blocked to a
    //     conclusive Done; active jobs are not normally ready-dispatch
    //     candidates so this is not a per-round hot path — retained
    //     deliberately, gemini PR#80 G2 efficiency point declined), OR
    //   * a Workpad present with NO DB row at all (`unwrap_or(true)`) — a
    //     lost/at-risk Lane Claim row: check GitHub BEFORE any new
    //     dispatch (gemini PR#80 G2 correctness point — applied; strictly
    //     more fail-closed). A `pending` DB row with a Workpad is the
    //     clean Resume path (D5.5) and stays gh-free.
    let ambiguous_pr = !has_durable_pr
        && (workpad_state == Some(crate::workpad::WorkpadState::PrOpened)
            || (workpad_state.is_some()
                && snapshot
                    .as_ref()
                    .map(|s| s.state != "pending")
                    .unwrap_or(true)));
    let gh_open_pr = if ambiguous_pr {
        let branch = existing
            .as_ref()
            .and_then(|j| j.branch_name.clone())
            .unwrap_or_else(|| format!("overmind/issue-{issue_number}"));
        gh.open_pr_for_branch(&branch)
            .await
            .context("reconcile guard: bounded gh pr list --head")?
    } else {
        None
    };

    // ---- 5. PURE classify.
    let ev = ReconcileEvidence {
        existing: snapshot.clone(),
        workpad_state,
        stage_output_status,
        active_lease,
        active_cooldown,
        gh_open_pr,
        blocking_dependency: false,
        prior_reconcile,
    };
    let outcome = classify_reconcile(&ev);

    // ---- 6. AC6: record a sanitized decision ONLY on a CONFLICT/gating
    // outcome. `Proceed` AND a clean `Resume` (the AC1/AC5 resume path,
    // Patch-1 semantics) are non-conflicting continuations that record
    // NOTHING — preserving #64's all-cooldown-resume contract (the
    // parked `pending` job resumes into a Start with NO gating row).
    if outcome.decision != ReconciliationDecision::Proceed
        && outcome.decision != ReconciliationDecision::Resume
    {
        let (job_id, attempt_id, stage) = snapshot
            .as_ref()
            .map(|s| (s.job_id.clone(), s.attempt_id.clone(), s.stage.clone()))
            .unwrap_or_else(|| {
                (
                    format!("issue-{issue_number}"),
                    format!("issue-{issue_number}-recon"),
                    "plan".to_string(),
                )
            });
        let from_claim_state = snapshot
            .as_ref()
            .map(|s| crate::reconciliation::classify_job(&s.state, s.pr_number.is_some()));
        // Reject an impossible #71 transition (loud) when a prior
        // reconcile row exists; a fresh decision has no `from` to gate.
        if let Some(pr) = &ev.prior_reconcile {
            pr.claim_state
                .try_transition(outcome.claim_state)
                .map_err(|e| {
                    anyhow::anyhow!(
                        "reconcile guard: impossible claim-state transition {}→{} ({})",
                        e.from,
                        e.to,
                        e.kind
                    )
                })?;
        }
        let decision_input = crate::state::ReconciliationDecisionInput {
            job_id: job_id.clone(),
            attempt_id: attempt_id.clone(),
            issue_number: issue_number as i64,
            from_claim_state,
            to_claim_state: outcome.claim_state,
            // The prior reconcile row's lane state (when a prior row
            // exists) — recorded so the #71 decision log captures the
            // full from→to lane transition for operator auditability.
            from_lane_state: ev.prior_reconcile.as_ref().map(|p| p.lane_state),
            to_lane_state: outcome.lane_state,
            decision: outcome.decision,
            recovery_action: outcome.recovery,
            stage: stage.clone(),
            stage_attempt_id: None,
            rationale: outcome.rationale.clone(),
        };
        state
            .record_reconciliation_decision(&decision_input, now)
            .await
            .context("reconcile guard: recording the reconciliation decision")?;
        let row = crate::state::ReconciliationStateRow {
            job_id,
            attempt_id,
            issue_number: issue_number as i64,
            claim_state: outcome.claim_state,
            lane_state: outcome.lane_state,
            decision: outcome.decision,
            recovery_action: outcome.recovery,
            stage,
            stage_attempt_id: None,
            lease_id: None,
            cooldown_id: None,
            workpad_comment_id: None,
            branch_name: existing.as_ref().and_then(|j| j.branch_name.clone()),
            pr_number: existing.as_ref().and_then(|j| j.pr_number.clone()),
            pr_url: existing.as_ref().and_then(|j| j.pr_url.clone()),
            worktree_path: existing.as_ref().and_then(|j| j.worktree_path.clone()),
            container_id: existing.as_ref().and_then(|j| j.container_id.clone()),
            session_id: None,
            reconciled_at: now.to_string(),
            created_at: now.to_string(),
            updated_at: now.to_string(),
        };
        state
            .upsert_reconciliation_state(&row)
            .await
            .context("reconcile guard: upserting the reconciliation state")?;
    }

    Ok(outcome)
}

#[cfg(test)]
mod reconcile_guard_tests {
    use super::*;
    use crate::workpad::WorkpadStore as _;

    #[test]
    fn types_derive_debug_clone_partialeq_eq_and_compose_71_types() {
        let ev = ReconcileEvidence {
            existing: Some(ExistingJobSnapshot {
                job_id: "job-72".into(),
                attempt_id: "job-72-1".into(),
                state: "claimed".into(),
                stage: "plan".into(),
                pr_number: None,
            }),
            workpad_state: Some(crate::workpad::WorkpadState::Pending),
            stage_output_status: Some("pending".into()),
            active_lease: false,
            active_cooldown: false,
            gh_open_pr: None,
            blocking_dependency: false,
            prior_reconcile: Some(PriorReconcileSnapshot {
                claim_state: JobClaimState::Pending,
                lane_state: LaneState::Pending,
                decision: ReconciliationDecision::Resume,
            }),
        };
        assert_eq!(ev.clone(), ev);
        let out = ReconcileOutcome {
            decision: ReconciliationDecision::Proceed,
            recovery: RecoveryAction::None,
            claim_state: JobClaimState::Pending,
            lane_state: LaneState::Pending,
            rationale: "clean".into(),
        };
        assert_eq!(out.clone(), out);
        assert!(format!("{out:?}").contains("ReconcileOutcome"));
        assert!(format!("{ev:?}").contains("ReconcileEvidence"));
    }

    fn ev_empty() -> ReconcileEvidence {
        ReconcileEvidence {
            existing: None,
            workpad_state: None,
            stage_output_status: None,
            active_lease: false,
            active_cooldown: false,
            gh_open_pr: None,
            blocking_dependency: false,
            prior_reconcile: None,
        }
    }

    fn job(state: &str, pr: Option<&str>) -> ExistingJobSnapshot {
        ExistingJobSnapshot {
            job_id: "job-72".into(),
            attempt_id: "job-72-1".into(),
            state: state.into(),
            stage: "plan".into(),
            pr_number: pr.map(|s| s.to_string()),
        }
    }

    #[test]
    fn d5_1_clean_new_dispatch_is_proceed() {
        let out = classify_reconcile(&ev_empty());
        assert_eq!(out.decision, ReconciliationDecision::Proceed);
        assert_eq!(out.recovery, RecoveryAction::None);
        assert_eq!(out.claim_state, JobClaimState::Pending);
        assert_eq!(out.lane_state, LaneState::Pending);
    }

    #[test]
    fn d5_2_duplicate_pr_is_done_no_redispatch() {
        // (a) durable pr_number
        let mut ev = ev_empty();
        ev.existing = Some(job("verifying", Some("777")));
        let o = classify_reconcile(&ev);
        assert_eq!(o.decision, ReconciliationDecision::Done);
        assert_eq!(o.recovery, RecoveryAction::None);
        assert_eq!(o.claim_state, JobClaimState::PrOpened);
        assert_eq!(o.lane_state, LaneState::Done);
        // (b) Workpad PrOpened, no durable pr_number
        let mut ev = ev_empty();
        ev.existing = Some(job("verifying", None));
        ev.workpad_state = Some(crate::workpad::WorkpadState::PrOpened);
        assert_eq!(
            classify_reconcile(&ev).decision,
            ReconciliationDecision::Done
        );
        // (c) gh_open_pr present
        let mut ev = ev_empty();
        ev.gh_open_pr = Some("424".into());
        assert_eq!(
            classify_reconcile(&ev).decision,
            ReconciliationDecision::Done
        );
    }

    #[test]
    fn d5_2_pr_opened_state_without_durable_pr_is_done_not_proceed() {
        // FAIL-CLOSED: a `jobs.state=="pr_opened"` row with NO durable
        // pr_number, no Workpad, no gh hit (e.g. a crash between the
        // non-atomic set_job_runtime / set_job_state writes) must be
        // Done (duplicate-PR prevention) — NEVER the D5.8 residual
        // Proceed (which would re-dispatch a duplicate PR). Ties to the
        // same #71 classify_job PrOpened map claim_state_for uses.
        let mut ev = ev_empty();
        ev.existing = Some(job("pr_opened", None));
        let o = classify_reconcile(&ev);
        assert_eq!(o.decision, ReconciliationDecision::Done);
        assert_eq!(o.recovery, RecoveryAction::None);
        assert_eq!(o.claim_state, JobClaimState::PrOpened);
        assert_eq!(o.lane_state, LaneState::Done);
        assert!(o.rationale.contains("job_pr_opened=true"));
    }

    #[test]
    fn d5_3_active_job_or_lease_is_blocked_wait_retry() {
        for st in [
            "claimed",
            "planning",
            "executing",
            "verifying",
            "reviewable",
        ] {
            let mut ev = ev_empty();
            ev.existing = Some(job(st, None));
            let o = classify_reconcile(&ev);
            assert_eq!(o.decision, ReconciliationDecision::Blocked, "state {st}");
            assert_eq!(o.recovery, RecoveryAction::WaitRetry, "state {st}");
            assert_eq!(o.lane_state, LaneState::Running, "state {st}");
            assert_eq!(o.claim_state, JobClaimState::Active, "state {st}");
        }
        // active_lease with NO existing row still Blocked/WaitRetry.
        let mut ev = ev_empty();
        ev.active_lease = true;
        let o = classify_reconcile(&ev);
        assert_eq!(o.decision, ReconciliationDecision::Blocked);
        assert_eq!(o.recovery, RecoveryAction::WaitRetry);
    }

    #[test]
    fn d5_4_blocking_dependency_or_blocked_state_is_blocked_attach() {
        let mut ev = ev_empty();
        ev.blocking_dependency = true;
        let o = classify_reconcile(&ev);
        assert_eq!(o.decision, ReconciliationDecision::Blocked);
        assert_eq!(o.recovery, RecoveryAction::AttachManually);
        assert_eq!(o.lane_state, LaneState::AttachNeeded);
        let mut ev = ev_empty();
        ev.existing = Some(job("blocked", None));
        let o = classify_reconcile(&ev);
        assert_eq!(o.decision, ReconciliationDecision::Blocked);
        assert_eq!(o.recovery, RecoveryAction::AttachManually);
        assert_eq!(o.claim_state, JobClaimState::Blocked);
    }

    #[test]
    fn d5_5_pending_consistent_is_resume_same_worker() {
        // jobs.state pending + Workpad Pending + stage pending, no lease/pr.
        let mut ev = ev_empty();
        ev.existing = Some(job("pending", None));
        ev.workpad_state = Some(crate::workpad::WorkpadState::Pending);
        ev.stage_output_status = Some("pending".into());
        let o = classify_reconcile(&ev);
        assert_eq!(o.decision, ReconciliationDecision::Resume);
        assert_eq!(o.recovery, RecoveryAction::ResumeSameWorker);
        assert_eq!(o.claim_state, JobClaimState::Pending);
        assert_eq!(o.lane_state, LaneState::Running);
    }

    #[test]
    fn d5_6_source_disagreement_is_pending_attach() {
        // jobs.state executing but Workpad Pending — sources disagree.
        let mut ev = ev_empty();
        ev.existing = Some(job("pending", None));
        ev.workpad_state = Some(crate::workpad::WorkpadState::Failed);
        let o = classify_reconcile(&ev);
        assert_eq!(o.decision, ReconciliationDecision::PendingAttach);
        assert_eq!(o.recovery, RecoveryAction::AttachManually);
        assert_eq!(o.lane_state, LaneState::AttachNeeded);
        // stage-output vs jobs.state disagreement (no row, lone stage out).
        let mut ev = ev_empty();
        ev.stage_output_status = Some("failed".into());
        assert_eq!(
            classify_reconcile(&ev).decision,
            ReconciliationDecision::PendingAttach
        );
    }

    #[test]
    fn d5_7_failed_consistent_is_failed_mark_failed() {
        let mut ev = ev_empty();
        ev.existing = Some(job("failed", None));
        let o = classify_reconcile(&ev);
        assert_eq!(o.decision, ReconciliationDecision::Failed);
        assert_eq!(o.recovery, RecoveryAction::MarkFailed);
        assert_eq!(o.claim_state, JobClaimState::Failed);
        assert_eq!(o.lane_state, LaneState::Failed);
    }

    #[test]
    fn d5_total_unknown_state_never_panics() {
        for st in ["", "weird", "PLANNING", "claimed\n", "42"] {
            let mut ev = ev_empty();
            ev.existing = Some(job(st, None));
            let _ = classify_reconcile(&ev); // must not panic
        }
    }

    #[test]
    #[allow(clippy::type_complexity)]
    fn invariant_never_proceed_with_any_conflict_evidence() {
        // Fail-closed: any single conflict signal must NOT yield Proceed.
        let conflicts: Vec<Box<dyn Fn(&mut ReconcileEvidence)>> = vec![
            Box::new(|e| e.existing = Some(job("executing", None))),
            Box::new(|e| e.existing = Some(job("blocked", None))),
            Box::new(|e| e.existing = Some(job("failed", None))),
            Box::new(|e| e.existing = Some(job("pending", None))),
            Box::new(|e| e.existing = Some(job("anything", Some("9")))),
            Box::new(|e| e.workpad_state = Some(crate::workpad::WorkpadState::PrOpened)),
            Box::new(|e| e.workpad_state = Some(crate::workpad::WorkpadState::Blocked)),
            Box::new(|e| e.workpad_state = Some(crate::workpad::WorkpadState::Claimed)),
            Box::new(|e| e.workpad_state = Some(crate::workpad::WorkpadState::Planning)),
            Box::new(|e| e.workpad_state = Some(crate::workpad::WorkpadState::Executing)),
            Box::new(|e| e.workpad_state = Some(crate::workpad::WorkpadState::Verifying)),
            Box::new(|e| e.stage_output_status = Some("failed".into())),
            Box::new(|e| e.active_lease = true),
            Box::new(|e| e.gh_open_pr = Some("1".into())),
            Box::new(|e| e.blocking_dependency = true),
        ];
        for mutate in &conflicts {
            let mut ev = ev_empty();
            mutate(&mut ev);
            assert_ne!(
                classify_reconcile(&ev).decision,
                ReconciliationDecision::Proceed,
                "fail-closed: a conflict must never Proceed: {ev:?}"
            );
        }
    }

    #[test]
    fn d6_rationale_is_operator_safe_only() {
        // A conflict rationale carries safe tokens (decision/recovery/
        // state names, ids) and NEVER a raw account id / provider error.
        let mut ev = ev_empty();
        ev.existing = Some(ExistingJobSnapshot {
            job_id: "job-72".into(),
            attempt_id: "job-72-1".into(),
            state: "pending".into(),
            stage: "plan".into(),
            pr_number: None,
        });
        ev.workpad_state = Some(crate::workpad::WorkpadState::Failed);
        let r = classify_reconcile(&ev).rationale;
        assert!(r.contains("pending_attach"), "safe decision token: {r}");
        assert!(r.contains("job-72"), "safe job id token: {r}");
        assert!(
            !r.contains("acct-") && !r.to_lowercase().contains("token"),
            "no raw account id / credential ref leaks: {r}"
        );
        assert!(
            !r.to_lowercase().contains("rate limit")
                && !r.to_lowercase().contains("quota")
                && !r.contains('@'),
            "no provider-error / billing / email leaks: {r}"
        );
    }

    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    struct CountingPrLookup {
        calls: Arc<AtomicUsize>,
        result: Option<String>,
    }
    #[async_trait::async_trait]
    impl BoundedPrLookup for CountingPrLookup {
        async fn open_pr_for_branch(&self, _branch: &str) -> anyhow::Result<Option<String>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.result.clone())
        }
    }

    #[tokio::test]
    async fn fake_bounded_pr_lookup_returns_seeded() {
        let f = FakeBoundedPrLookup {
            number: Some("424".into()),
        };
        assert_eq!(
            f.open_pr_for_branch("overmind/issue-72").await.unwrap(),
            Some("424".to_string())
        );
        let none = FakeBoundedPrLookup { number: None };
        assert_eq!(
            none.open_pr_for_branch("overmind/issue-72").await.unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn db_first_pr_skips_the_bounded_gh_call() {
        // A durable pr_number is conclusive ⇒ classify Done ⇒ the
        // orchestrator MUST NOT call the bounded gh lookup (AC4).
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = crate::state::StateStore::open(&url).await.unwrap();
        store
            .claim_job(&recon_job_row(
                72,
                "job-72",
                "verifying",
                "verify",
                Some("777"),
            ))
            .await
            .unwrap();
        let wp = crate::workpad::FakeWorkpadStore::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let gh = CountingPrLookup {
            calls: calls.clone(),
            result: None,
        };
        let out = reconcile_before_dispatch(72, &store, &wp, &gh, NOW_72)
            .await
            .unwrap();
        assert_eq!(out.decision, ReconciliationDecision::Done);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "DB-conclusive ⇒ ZERO bounded gh calls (AC4)"
        );
    }

    #[tokio::test]
    async fn ambiguous_workpad_pr_opened_triggers_bounded_gh() {
        // Workpad=pr_opened but NO durable pr_number ⇒ ambiguous ⇒ ONE
        // bounded gh call; a found PR ⇒ Done.
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = crate::state::StateStore::open(&url).await.unwrap();
        store
            .claim_job(&recon_job_row(73, "job-73", "verifying", "verify", None))
            .await
            .unwrap();
        let wp = crate::workpad::FakeWorkpadStore::new();
        wp.create(
            73,
            &crate::workpad::render_workpad_body(&pr_opened_claim(73)),
        )
        .await
        .unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let gh = CountingPrLookup {
            calls: calls.clone(),
            result: Some("424".into()),
        };
        let out = reconcile_before_dispatch(73, &store, &wp, &gh, NOW_72)
            .await
            .unwrap();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "ambiguous Workpad=pr_opened ⇒ exactly ONE bounded gh call (AC4)"
        );
        assert_eq!(out.decision, ReconciliationDecision::Done);
    }

    const NOW_72: &str = "2026-05-19T00:00:00.000Z";

    fn recon_job_row(
        issue: i64,
        job: &str,
        state: &str,
        stage: &str,
        pr: Option<&str>,
    ) -> crate::state::JobRow {
        crate::state::JobRow {
            job_id: job.into(),
            attempt_id: format!("{job}-1"),
            issue_number: issue,
            state: state.into(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeef".into(),
            account: "acct-seed".into(),
            lane: "lane-0".into(),
            stage: stage.into(),
            workpad_comment_id: format!("100{issue}"),
            created_at: "2026-05-19T00:00:00.000Z".into(),
            updated_at: "2026-05-19T00:00:00.000Z".into(),
            worktree_path: None,
            container_id: None,
            stage_output_path: None,
            branch_name: Some(format!("overmind/issue-{issue}")),
            pr_number: pr.map(|s| s.to_string()),
            pr_url: pr.map(|_| "https://example/pr".to_string()),
            last_heartbeat_at: None,
        }
    }

    fn pr_opened_claim(issue: u64) -> crate::workpad::WorkpadClaim {
        crate::workpad::WorkpadClaim {
            job_id: format!("job-{issue}"),
            attempt_id: format!("job-{issue}-1"),
            issue_number: issue,
            state: crate::workpad::WorkpadState::PrOpened,
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeef".into(),
            account: "acct-seed".into(),
            lane: "lane-0".into(),
            stage: "verify".into(),
            updated_at: "2026-05-19T00:00:00.000Z".into(),
            last_heartbeat_at: None,
            blocked: None,
            non_blocking_follow_ups: vec![],
            follow_up_evidence: vec![],
            created_follow_ups: vec![],
            held_follow_ups: vec![],
            dry_run_audit: None,
        }
    }

    // ---- Task 4: persistence + try_transition rejection coverage --------

    /// AC6 persistence: a non-(Proceed|Resume) outcome must write exactly
    /// ONE `reconciliation_decisions` row and ONE `reconciliation_state`
    /// row, both with correct fields and a sanitized rationale.
    #[tokio::test]
    async fn non_proceed_records_decision_and_state_rows_ac6() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = crate::state::StateStore::open(&url).await.unwrap();
        // executing job, no PR ⇒ Blocked/WaitRetry (non-Proceed).
        store
            .claim_job(&recon_job_row(80, "job-80", "executing", "execute", None))
            .await
            .unwrap();
        let wp = crate::workpad::FakeWorkpadStore::new();
        let gh = FakeBoundedPrLookup { number: None };
        let out = reconcile_before_dispatch(80, &store, &wp, &gh, NOW_72)
            .await
            .unwrap();
        assert_eq!(out.decision, ReconciliationDecision::Blocked);

        // AC6: a decision-log row AND a reconciliation_state row exist,
        // both carrying the sanitized rationale (operator-safe only).
        let db = dir.path().join("state.db");
        let conn = rusqlite::Connection::open(&db).unwrap();
        let dcount: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM reconciliation_decisions WHERE job_id='job-80'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(dcount, 1, "one decision-log row recorded");
        let scount: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM reconciliation_state WHERE job_id='job-80'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(scount, 1, "one reconciliation_state row upserted");
        let rationale: String = conn
            .query_row(
                "SELECT rationale FROM reconciliation_decisions WHERE job_id='job-80'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(rationale.contains("blocked"), "decision token: {rationale}");
        assert!(
            !rationale.contains("acct-seed"),
            "no raw account id leaks into the durable rationale: {rationale}"
        );

        // Also verify via the StateStore reader API (not just raw rusqlite)
        // so a silent schema failure in record_reconciliation_decision /
        // upsert_reconciliation_state would be caught.
        let decisions = store.list_reconciliation_decisions("job-80").await.unwrap();
        assert_eq!(
            decisions.len(),
            1,
            "list_reconciliation_decisions returns 1 row"
        );
        let d = &decisions[0];
        assert_eq!(d.decision, ReconciliationDecision::Blocked);
        assert_eq!(d.recovery_action, RecoveryAction::WaitRetry);
        assert!(
            d.rationale.contains("blocked"),
            "decision row rationale carries decision token: {}",
            d.rationale
        );
        assert!(
            !d.rationale.contains("acct-seed"),
            "decision row rationale must not leak account id: {}",
            d.rationale
        );
        assert_eq!(d.to_claim_state, JobClaimState::Active);
        assert_eq!(
            d.from_claim_state,
            Some(JobClaimState::Active),
            "from_claim_state derived from the executing prior job"
        );

        let state_row = store
            .get_reconciliation_state("job-80")
            .await
            .unwrap()
            .expect("reconciliation_state row must be Some after non-Proceed");
        assert_eq!(state_row.decision, ReconciliationDecision::Blocked);
        assert_eq!(state_row.recovery_action, RecoveryAction::WaitRetry);
        assert_eq!(state_row.claim_state, JobClaimState::Active);
        assert_eq!(state_row.lane_state, LaneState::Running);
    }

    /// Proceed records NOTHING: a clean issue with no prior evidence must
    /// write ZERO reconciliation rows.
    #[tokio::test]
    async fn proceed_records_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = crate::state::StateStore::open(&url).await.unwrap();
        // Never-claimed issue, no Workpad ⇒ Proceed ⇒ NO recorded rows.
        let wp = crate::workpad::FakeWorkpadStore::new();
        let gh = FakeBoundedPrLookup { number: None };
        let out = reconcile_before_dispatch(81, &store, &wp, &gh, NOW_72)
            .await
            .unwrap();
        assert_eq!(out.decision, ReconciliationDecision::Proceed);

        let db = dir.path().join("state.db");
        let conn = rusqlite::Connection::open(&db).unwrap();
        let dcount: i64 = conn
            .query_row("SELECT COUNT(*) FROM reconciliation_decisions", [], |r| {
                r.get(0)
            })
            .unwrap();
        let scount: i64 = conn
            .query_row("SELECT COUNT(*) FROM reconciliation_state", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(dcount, 0, "Proceed records NO decision-log row");
        assert_eq!(scount, 0, "Proceed upserts NO reconciliation_state row");

        // (raw COUNT(*) above is the authoritative zero-rows assertion;
        // no job_id is written on a clean Proceed — the orchestrator
        // short-circuits at the `decision != Proceed` guard before the
        // fallback job_id is ever computed, so there is no meaningful
        // per-job-id to query here.)
    }

    /// Resume (AC1/AC5 resume path) records NOTHING — it is a legitimate
    /// non-conflicting continuation, not a gating/conflict outcome.
    #[tokio::test]
    async fn resume_records_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = crate::state::StateStore::open(&url).await.unwrap();
        // pending job with consistent Workpad=Pending and stage=pending
        // ⇒ D5.5 Resume ⇒ NO recorded rows.
        store
            .claim_job(&recon_job_row(84, "job-84", "pending", "plan", None))
            .await
            .unwrap();
        let wp = crate::workpad::FakeWorkpadStore::new();
        // Workpad=Pending (consistent).
        wp.create(
            84,
            &crate::workpad::render_workpad_body(&crate::workpad::WorkpadClaim {
                job_id: "job-84".into(),
                attempt_id: "job-84-1".into(),
                issue_number: 84,
                state: crate::workpad::WorkpadState::Pending,
                workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
                workflow_hash: "deadbeef".into(),
                account: "acct-seed".into(),
                lane: "lane-0".into(),
                stage: "plan".into(),
                updated_at: NOW_72.into(),
                last_heartbeat_at: None,
                blocked: None,
                non_blocking_follow_ups: vec![],
                follow_up_evidence: vec![],
                created_follow_ups: vec![],
                held_follow_ups: vec![],
                dry_run_audit: None,
            }),
        )
        .await
        .unwrap();
        let gh = FakeBoundedPrLookup { number: None };
        let out = reconcile_before_dispatch(84, &store, &wp, &gh, NOW_72)
            .await
            .unwrap();
        // D5.5: pending + Workpad Pending + no stage_output_status (None
        // treated as "pending") + no active_lease/PR ⇒ Resume.
        assert_eq!(
            out.decision,
            ReconciliationDecision::Resume,
            "pending+consistent Workpad must Resume, got: {:?}",
            out
        );

        // Resume is a non-conflicting continuation — records NOTHING.
        let decisions = store.list_reconciliation_decisions("job-84").await.unwrap();
        assert_eq!(
            decisions.len(),
            0,
            "Resume records NO decision-log row: {:?}",
            decisions
        );
        assert!(
            store
                .get_reconciliation_state("job-84")
                .await
                .unwrap()
                .is_none(),
            "Resume upserts NO reconciliation_state row"
        );
    }

    /// try_transition rejection: an impossible prior→new claim_state
    /// transition (terminal Failed → PrOpened) must return a LOUD Err,
    /// NOT a panic, NOT a silent skip — and must write ZERO partial rows.
    #[tokio::test]
    async fn impossible_prior_transition_is_a_loud_err() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = crate::state::StateStore::open(&url).await.unwrap();
        // job WITH a durable PR ⇒ classify Done (claim_state PrOpened).
        store
            .claim_job(&recon_job_row(
                82,
                "job-82",
                "verifying",
                "verify",
                Some("777"),
            ))
            .await
            .unwrap();
        // Seed a prior reconcile row whose claim_state is `Failed`
        // (terminal — rejects EVERY transition incl. →PrOpened).
        store
            .upsert_reconciliation_state(&crate::state::ReconciliationStateRow {
                job_id: "job-82".into(),
                attempt_id: "job-82-1".into(),
                issue_number: 82,
                claim_state: JobClaimState::Failed,
                lane_state: LaneState::Failed,
                decision: ReconciliationDecision::Failed,
                recovery_action: RecoveryAction::MarkFailed,
                stage: "verify".into(),
                stage_attempt_id: None,
                lease_id: None,
                cooldown_id: None,
                workpad_comment_id: None,
                branch_name: Some("overmind/issue-82".into()),
                pr_number: Some("777".into()),
                pr_url: Some("https://example/pr".into()),
                worktree_path: None,
                container_id: None,
                session_id: None,
                reconciled_at: NOW_72.into(),
                created_at: NOW_72.into(),
                updated_at: NOW_72.into(),
            })
            .await
            .unwrap();
        let wp = crate::workpad::FakeWorkpadStore::new();
        let gh = FakeBoundedPrLookup { number: None };
        let err = reconcile_before_dispatch(82, &store, &wp, &gh, NOW_72)
            .await
            .expect_err("a terminal prior claim_state must reject the transition LOUDLY");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("impossible claim-state transition")
                && msg.contains("job_claim_state_transition"),
            "loud typed #71 transition rejection: {msg}"
        );

        // No partial rows must have been written: try_transition fires
        // BEFORE record_reconciliation_decision / upsert_reconciliation_state.
        let decisions = store.list_reconciliation_decisions("job-82").await.unwrap();
        assert_eq!(
            decisions.len(),
            0,
            "impossible transition must write ZERO decision rows (no partial write): {:?}",
            decisions
        );
        // The reconciliation_state row seeded above (Failed) must still be
        // exactly as seeded — the orchestrator must not have overwritten it.
        let state_row = store
            .get_reconciliation_state("job-82")
            .await
            .unwrap()
            .expect("seeded Failed row must still be present");
        assert_eq!(
            state_row.claim_state,
            JobClaimState::Failed,
            "seeded Failed row must be unchanged after impossible transition Err"
        );
    }
}
