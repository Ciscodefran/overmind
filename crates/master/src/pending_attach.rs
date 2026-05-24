//! Workpad Pending Attach Guide — Issue #76 (Phase 2c / Slice 6).
//!
//! The Workpad-rendering analogue of #75 Stage Output Trust. A PURE
//! total deterministic fail-closed core (recovery-reason classifier +
//! action-guidance map + sanitized guide builder + fence-safe renderer)
//! plus a thin async orchestrator that, for every non-terminal job
//! whose persisted reconciliation state needs human attention, rebuilds
//! the SINGLE `## Overmind Workpad` comment with a sanitized
//! pending-attach guide appended (the canonical `WorkpadClaim` JSON
//! block is preserved byte-for-byte). It writes ONLY the Workpad guide
//! section — never `jobs.state`, `reconciliation_state`, a PR/lease/
//! worker, git/docker, and never a second comment.

use serde::{Deserialize, Serialize};

/// The constant, non-identifying account/group summary. #76 NEVER
/// renders `JobRow.account` (the internal account_id slug) to GitHub
/// (Phase-2c sanitization invariant, AC3) — the summary is always this
/// deliberately redacted token.
pub const REDACTED_ACCOUNT_GROUP: &str = "redacted";

/// The distinct subheading that introduces the pending-attach guide
/// section, appended AFTER the canonical Workpad body. Lets
/// `extract_pending_attach_json` locate the guide block without
/// disturbing the existing `extract_json_block` (which still returns
/// the FIRST, canonical, `WorkpadClaim` block).
pub const PENDING_ATTACH_HEADING: &str = "### Pending Attach Guide";

/// Closed set of recovery reasons surfaced to an operator (AC1). NO
/// open-ended variant — anything without a narrower signal is
/// `ManualDecisionRequired` (fail-closed: a human must decide).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryReason {
    AmbiguousRestart,
    PartialExecute,
    LostSession,
    StaleStageOutput,
    DuplicatePrAmbiguity,
    ManualDecisionRequired,
}

impl RecoveryReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            RecoveryReason::AmbiguousRestart => "ambiguous_restart",
            RecoveryReason::PartialExecute => "partial_execute",
            RecoveryReason::LostSession => "lost_session",
            RecoveryReason::StaleStageOutput => "stale_stage_output",
            RecoveryReason::DuplicatePrAmbiguity => "duplicate_pr_ambiguity",
            RecoveryReason::ManualDecisionRequired => "manual_decision_required",
        }
    }
}

/// Operator action guidance for a closed `RecoveryAction` (D5, AC4):
/// the single next safe action and the explicitly-unsafe actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionGuidance {
    pub next_safe_action: &'static str,
    pub blocked_unsafe_actions: &'static [&'static str],
}

/// The sanitized pending-attach guide — the machine JSON payload AND
/// the source of the human summary (AC2). Built ONLY from closed
/// reconciliation tokens + JobRow durable refs; `account_group` is
/// always `REDACTED_ACCOUNT_GROUP`; `rationale`/`evidence_paths` pass
/// through `accounts::sanitize_detail`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingAttachGuide {
    pub job_id: String,
    pub attempt_id: String,
    pub issue_number: i64,
    pub current_stage: String,
    pub stage_attempt_id: Option<String>,
    pub branch_name: Option<String>,
    pub pr_number: Option<String>,
    pub pr_url: Option<String>,
    pub account_group: String,
    pub evidence_paths: Vec<String>,
    pub recovery_reason: RecoveryReason,
    pub recovery_action: String,
    pub next_safe_action: String,
    pub blocked_unsafe_actions: Vec<String>,
    pub rationale: String,
}

/// One per-job line in the pending-attach report (mirrors #75
/// `VerifiedStageOutput` for CLI parity).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedPendingAttach {
    pub issue_number: i64,
    pub job_id: String,
    pub recovery_reason: RecoveryReason,
    pub recovery_action: crate::reconciliation::RecoveryAction,
    pub attached: bool,
    pub rationale: String,
}

/// The typed pending-attach report with aggregate counts. Mirrors #75
/// `StageOutputTrustReport`. `needs_attention` is the CLI exit-2
/// trigger: every job that required a guide (a human must look) PLUS
/// any per-job lesson-8b degrade.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PendingAttachReport {
    pub jobs: Vec<VerifiedPendingAttach>,
    pub total: usize,
    pub attached: usize,
    pub skipped: usize,
    pub needs_attention: usize,
}

use crate::reconciliation::{JobClaimState, LaneState, ReconciliationDecision, RecoveryAction};

/// PURE (D4): the FAIL-CLOSED operator-attention gate. Returns `false`
/// ONLY for the provably-clean steady state (a normally proceeding or
/// finished job); `true` for EVERY other reconciliation posture so the
/// `(Requeue,Requeue,Crashed/Retryable,…)` rows that yield
/// `partial_execute`/`stale_stage_output` (AC1) are NOT skipped
/// (adversarial CRITICAL-1). Rendering an informational guide for a
/// recovering job is fail-safe; withholding one when needed is not.
pub fn needs_pending_attach(
    decision: ReconciliationDecision,
    recovery: RecoveryAction,
    lane: LaneState,
    claim: JobClaimState,
) -> bool {
    use JobClaimState as C;
    use LaneState as L;
    use ReconciliationDecision as D;
    use RecoveryAction as R;
    let clean = matches!(decision, D::Proceed | D::Done)
        && matches!(recovery, R::None)
        && matches!(lane, L::Running | L::Pending | L::Done)
        && matches!(claim, C::Active | C::Pending | C::PrOpened | C::Done);
    !clean
}

/// PURE (D3): total deterministic first-match recovery-reason
/// classifier. The fail-closed `_` arm is `ManualDecisionRequired` —
/// the safest default (a human must decide). NO panic, NO I/O.
pub fn classify_recovery_reason(
    decision: ReconciliationDecision,
    recovery: RecoveryAction,
    lane: LaneState,
    claim: JobClaimState,
) -> RecoveryReason {
    use JobClaimState as C;
    use LaneState as L;
    use RecoveryAction as R;
    match (decision, recovery, lane, claim) {
        // #75 stale stage output: the trust pass requeues a superseded
        // artifact (decision=Requeue, recovery=Requeue, lane=Retryable).
        (_, R::Requeue, L::Retryable, _) => RecoveryReason::StaleStageOutput,
        // #74 lost worker session / lost lane: unknown state, manual
        // attach required (lane=AttachNeeded + recovery=AttachManually).
        (_, R::AttachManually, L::AttachNeeded, _) => RecoveryReason::LostSession,
        // #74 partial execute / container crash mid-stage: a
        // requeue-able or stuck crash shape.
        (_, _, L::Crashed, _) | (_, _, L::Stuck, _) => RecoveryReason::PartialExecute,
        // #73 ambiguous restart: the crash-shaped DB/Workpad divergence
        // (claim_state Ambiguous, no narrower lane signal).
        (_, _, _, C::Ambiguous) => RecoveryReason::AmbiguousRestart,
        // #77-family duplicate-PR ambiguity surfaced as a Blocked
        // decision on a pr_opened claim.
        (ReconciliationDecision::Blocked, _, _, C::PrOpened) => {
            RecoveryReason::DuplicatePrAmbiguity
        }
        // Fail-closed catch-all: an explicit operator decision
        // (cancel / mark_failed / attach with no narrower signal).
        _ => RecoveryReason::ManualDecisionRequired,
    }
}

/// PURE (D5, AC4): operator action guidance keyed on the closed
/// `RecoveryAction`. Distinguishes every wait/retry, resume-same-worker,
/// requeue, attach-manually, cancel, mark-failed, none path.
pub fn action_guidance(recovery: RecoveryAction) -> ActionGuidance {
    use RecoveryAction as R;
    match recovery {
        R::None => ActionGuidance {
            next_safe_action: "No recovery action required; observe and let the job proceed.",
            blocked_unsafe_actions: &["do not requeue", "do not cancel", "do not mark failed"],
        },
        R::WaitRetry => ActionGuidance {
            next_safe_action: "Wait for the automatic retry; no operator action is needed yet.",
            blocked_unsafe_actions: &[
                "do not manually requeue",
                "do not cancel",
                "do not resume the old worker",
            ],
        },
        R::ResumeSameWorker => ActionGuidance {
            next_safe_action: "Allow the existing worker to resume the current stage.",
            blocked_unsafe_actions: &[
                "do not requeue to a new worker",
                "do not cancel",
                "do not mark failed",
            ],
        },
        R::Requeue => ActionGuidance {
            next_safe_action:
                "Requeue the job to a fresh worker; the prior attempt is not reusable.",
            blocked_unsafe_actions: &[
                "do not resume the old container or session",
                "do not cancel",
                "do not mark failed",
            ],
        },
        R::AttachManually => ActionGuidance {
            next_safe_action:
                "Attach manually, inspect the linked evidence, then decide requeue or cancel.",
            blocked_unsafe_actions: &[
                "do not blind-requeue",
                "do not auto-resume",
                "do not mark failed without inspecting the evidence",
            ],
        },
        R::Cancel => ActionGuidance {
            next_safe_action: "Cancel the job; it cannot be safely recovered.",
            blocked_unsafe_actions: &["do not resume", "do not requeue", "do not retry"],
        },
        R::MarkFailed => ActionGuidance {
            next_safe_action: "Mark the job failed and triage the linked evidence.",
            blocked_unsafe_actions: &["do not auto-retry", "do not requeue", "do not resume"],
        },
    }
}

/// PURE (D6, AC3): sanitize an evidence path to a NON-IDENTIFYING tail
/// (adversarial IMPORTANT-2). A real `worktree_path`/`stage_output_path`
/// is an absolute `/home/<user>/…` path — emitting it verbatim leaks
/// the OS username, and `accounts::sanitize_detail` does NOT redact a
/// slash-heavy path. Keep ONLY the last two path components (e.g.
/// `.overmind/out`, `worktrees/issue-76-…`) then run that through
/// `sanitize_detail` as a credential-shape backstop (fail-closed to
/// `[redacted]`). Returns `None` for empty input.
pub fn sanitize_evidence_path(p: &str) -> Option<String> {
    let trimmed = p.trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let mut comps: Vec<&str> = trimmed
        .rsplit('/')
        .filter(|c| !c.is_empty())
        .take(2)
        .collect();
    comps.reverse();
    let tail = comps.join("/");
    crate::accounts::sanitize_detail(Some(&tail))
}

/// PURE (D6, AC2/AC3): build the sanitized guide from a JobRow + the
/// persisted reconciliation row. `account_group` is ALWAYS
/// `REDACTED_ACCOUNT_GROUP` (the raw `JobRow.account` slug is NEVER
/// rendered). `rationale` is composed ONLY from already-safe closed
/// tokens and is operator-safe AT THE SOURCE (the #73/#74/#75
/// precedent) — it is deliberately NOT passed through
/// `accounts::sanitize_detail` (adversarial IMPORTANT-1: that helper
/// would entropy-flag the long composed string and redact every
/// rationale to `[redacted]`). Evidence paths go through
/// `sanitize_evidence_path` (non-identifying tail + credential
/// backstop). Branch/PR refs are durable, non-sensitive GitHub links
/// rendered verbatim ("links when safe"). Total, deterministic, no I/O.
pub fn build_pending_attach_guide(
    job: &crate::state::JobRow,
    rec: &crate::state::ReconciliationStateRow,
) -> PendingAttachGuide {
    let reason = classify_recovery_reason(
        rec.decision,
        rec.recovery_action,
        rec.lane_state,
        rec.claim_state,
    );
    let guidance = action_guidance(rec.recovery_action);

    // Evidence: the stage-output artifact dir + the worktree path,
    // reduced to a NON-IDENTIFYING tail. NEVER the account/lease/
    // session/container ids.
    let evidence_paths: Vec<String> = [
        job.stage_output_path.as_deref(),
        rec.worktree_path.as_deref(),
    ]
    .into_iter()
    .flatten()
    .filter_map(sanitize_evidence_path)
    .collect();

    // Operator-safe rationale composed ONLY from closed tokens (mirrors
    // the #73/#74/#75 "operator-safe AT THE SOURCE" precedent). NOT
    // round-tripped through sanitize_detail (IMPORTANT-1).
    let rationale = format!(
        "issue {issue} job {job} stage `{stage}`: reconciliation decision `{dec}` \
         recovery `{rec_a}` (claim `{claim}`, lane `{lane}`) — reason `{reason}`. \
         Next safe action: {safe}",
        issue = job.issue_number,
        job = job.job_id,
        stage = job.stage,
        dec = rec.decision.as_str(),
        rec_a = rec.recovery_action.as_str(),
        claim = rec.claim_state.as_str(),
        lane = rec.lane_state.as_str(),
        reason = reason.as_str(),
        safe = guidance.next_safe_action,
    );

    PendingAttachGuide {
        job_id: job.job_id.clone(),
        attempt_id: job.attempt_id.clone(),
        issue_number: job.issue_number,
        current_stage: job.stage.clone(),
        stage_attempt_id: rec.stage_attempt_id.clone(),
        branch_name: job.branch_name.clone(),
        pr_number: job.pr_number.clone(),
        pr_url: job.pr_url.clone(),
        account_group: REDACTED_ACCOUNT_GROUP.to_string(),
        evidence_paths,
        recovery_reason: reason,
        recovery_action: rec.recovery_action.as_str().to_string(),
        next_safe_action: guidance.next_safe_action.to_string(),
        blocked_unsafe_actions: guidance
            .blocked_unsafe_actions
            .iter()
            .map(|s| s.to_string())
            .collect(),
        rationale,
    }
}

/// PURE (D7/D8): the pending-attach section appended after the
/// canonical Workpad body. A distinct `### Pending Attach Guide`
/// subheading, a single-line human summary, then a SECOND fenced
/// ```json block. Every embedded free-text value is newline-flattened
/// (the existing `render_workpad_body` precedent) so an injected
/// `\n```json` cannot create a false fence before the real one.
pub fn render_pending_attach_section(g: &PendingAttachGuide) -> String {
    let json = serde_json::to_string(g).expect("PendingAttachGuide is always serializable");
    let flat = |s: &str| s.replace('\n', " ");
    let unsafe_list = g
        .blocked_unsafe_actions
        .iter()
        .map(|s| flat(s))
        .collect::<Vec<_>>()
        .join("; ");
    let summary = format!(
        "**Recovery:** `{reason}` (action `{action}`). \
         **Next safe action:** {safe} \
         **Do NOT:** {unsafe_list} \
         **Why:** {why}",
        reason = g.recovery_reason.as_str(),
        action = flat(&g.recovery_action),
        safe = flat(&g.next_safe_action),
        unsafe_list = unsafe_list,
        why = flat(&g.rationale),
    );
    // (No outer `replace('\n', " ")` here — every embedded value is
    // already passed through `flat()` and the template literal has no
    // newlines, so the section is single-line by construction. Removed
    // per gemini G2 review on PR #84 — behavior-identical cleanup.)
    format!("{PENDING_ATTACH_HEADING}\n\n{summary}\n\n```json\n{json}\n```\n")
}

/// PURE (D7): the canonical Workpad body, then — when a guide is
/// present — the pending-attach section appended after it. The
/// canonical `WorkpadClaim` JSON stays the FIRST ```json block, so
/// `workpad::extract_json_block` and every existing parser/test is
/// unaffected; the guide is the SECOND, distinctly-headed block.
pub fn render_workpad_with_pending_attach(
    claim: &crate::workpad::WorkpadClaim,
    guide: Option<&PendingAttachGuide>,
) -> String {
    let base = crate::workpad::render_workpad_body(claim);
    match guide {
        None => base,
        Some(g) => format!("{base}\n{}", render_pending_attach_section(g)),
    }
}

/// PURE (D7): extract the guide JSON — the first ```json block that
/// appears AFTER `PENDING_ATTACH_HEADING`. Returns `None` if there is
/// no pending-attach section (an ordinary Workpad body).
pub fn extract_pending_attach_json(body: &str) -> Option<String> {
    let sec = body.find(PENDING_ATTACH_HEADING)?;
    let after = &body[sec..];
    let start = after.find("```json\n")? + "```json\n".len();
    let end = after[start..].find("\n```")?;
    Some(after[start..start + end].to_string())
}

/// The thin async orchestrator (D9). Mirrors #75 `verify_stage_outputs`
/// EXACTLY: enumerate non-terminal jobs (the ONLY `?`-abort — a genuine
/// INFRA error), per job read the persisted reconciliation row, and for
/// jobs that `needs_pending_attach` rebuild the SINGLE Workpad comment
/// from the parsed canonical claim with the sanitized guide appended
/// (idempotent — rebuilding from the claim drops any prior section).
/// Per-job lesson-8b degrade: missing Workpad / unparseable claim /
/// `update` error ⇒ `needs_attention += 1` and CONTINUE. It writes
/// ONLY the Workpad guide section and NEVER a second comment.
pub async fn render_pending_attach_guides(
    state: &crate::state::StateStore,
    workpad: &dyn crate::workpad::WorkpadStore,
    _now: &str,
) -> anyhow::Result<PendingAttachReport> {
    use anyhow::Context as _;

    let jobs = state
        .list_non_terminal_jobs()
        .await
        .context("pending-attach: enumerating non-terminal jobs")?;
    let mut report = PendingAttachReport::default();

    for job in jobs {
        report.total += 1;
        let rec = match state.get_reconciliation_state(&job.job_id).await {
            Ok(Some(r)) => r,
            // No reconciliation row yet ⇒ nothing to attach (the #72-#75
            // passes have not classified this job). Not attention.
            Ok(None) => {
                report.skipped += 1;
                continue;
            }
            // A decode/read error for ONE job degrades that job; the
            // pass continues (lesson 8b).
            Err(_) => {
                report.needs_attention += 1;
                report.jobs.push(VerifiedPendingAttach {
                    issue_number: job.issue_number,
                    job_id: job.job_id.clone(),
                    recovery_reason: RecoveryReason::ManualDecisionRequired,
                    recovery_action: crate::reconciliation::RecoveryAction::AttachManually,
                    attached: false,
                    rationale: "reconciliation state unreadable; manual inspection required"
                        .to_string(),
                });
                continue;
            }
        };

        if !needs_pending_attach(
            rec.decision,
            rec.recovery_action,
            rec.lane_state,
            rec.claim_state,
        ) {
            report.skipped += 1;
            continue;
        }

        let guide = build_pending_attach_guide(&job, &rec);
        let issue = u64::try_from(job.issue_number).unwrap_or(0);

        // Single-comment: find the existing Workpad, parse its canonical
        // claim, rebuild deterministically (idempotent), update in place.
        // Missing Workpad / unparseable claim / update error ⇒ per-job
        // degrade (NEVER create a 2nd comment).
        let degrade = |report: &mut PendingAttachReport, why: &str| {
            report.needs_attention += 1;
            report.jobs.push(VerifiedPendingAttach {
                issue_number: job.issue_number,
                job_id: job.job_id.clone(),
                recovery_reason: guide.recovery_reason,
                recovery_action: rec.recovery_action,
                attached: false,
                rationale: format!("{} — {}", guide.rationale, why),
            });
        };

        let existing = match workpad.find(issue).await {
            Ok(Some(c)) => c,
            Ok(None) => {
                degrade(
                    &mut report,
                    "no Overmind Workpad comment to attach the guide to",
                );
                continue;
            }
            Err(_) => {
                degrade(&mut report, "Workpad lookup failed");
                continue;
            }
        };
        let canon = match crate::workpad::extract_json_block(&existing.body) {
            Some(j) => j,
            None => {
                degrade(&mut report, "Workpad has no canonical claim block");
                continue;
            }
        };
        let claim: crate::workpad::WorkpadClaim = match serde_json::from_str(&canon) {
            Ok(c) => c,
            Err(_) => {
                degrade(&mut report, "Workpad canonical claim did not parse");
                continue;
            }
        };
        let new_body = render_workpad_with_pending_attach(&claim, Some(&guide));
        if workpad
            .update(issue, &existing.id, &new_body)
            .await
            .is_err()
        {
            degrade(&mut report, "Workpad update failed");
            continue;
        }

        report.attached += 1;
        report.needs_attention += 1;
        report.jobs.push(VerifiedPendingAttach {
            issue_number: job.issue_number,
            job_id: job.job_id.clone(),
            recovery_reason: guide.recovery_reason,
            recovery_action: rec.recovery_action,
            attached: true,
            rationale: guide.rationale.clone(),
        });
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reconciliation::{
        JobClaimState as C, LaneState as L, ReconciliationDecision as D, RecoveryAction as R,
    };

    #[test]
    fn needs_pending_attach_skips_only_the_provably_clean_steady_state() {
        // The ONLY skipped shape: clean steady-state (a normally
        // proceeding/finished job). Everything else fails closed → guide.
        assert!(!needs_pending_attach(
            D::Proceed,
            R::None,
            L::Running,
            C::Active
        ));
        assert!(!needs_pending_attach(
            D::Proceed,
            R::None,
            L::Pending,
            C::Pending
        ));
        assert!(!needs_pending_attach(
            D::Proceed,
            R::None,
            L::Pending,
            C::PrOpened
        ));
        assert!(!needs_pending_attach(D::Done, R::None, L::Done, C::Done));
        // Recovery postures → guide (fail-closed). Includes the exact
        // (Requeue,Requeue,Crashed/Retryable) rows AC1's partial_execute /
        // stale_stage_output reasons need (adversarial CRITICAL-1).
        assert!(needs_pending_attach(
            D::PendingAttach,
            R::None,
            L::Running,
            C::Active
        ));
        assert!(needs_pending_attach(
            D::Blocked,
            R::None,
            L::Running,
            C::Active
        ));
        assert!(needs_pending_attach(
            D::Failed,
            R::None,
            L::Running,
            C::Active
        ));
        assert!(needs_pending_attach(
            D::Proceed,
            R::AttachManually,
            L::Running,
            C::Active
        ));
        assert!(needs_pending_attach(
            D::Requeue,
            R::Requeue,
            L::Crashed,
            C::Active
        ));
        assert!(needs_pending_attach(
            D::Requeue,
            R::Requeue,
            L::Retryable,
            C::Active
        ));
        assert!(needs_pending_attach(
            D::Proceed,
            R::None,
            L::Stuck,
            C::Active
        ));
        assert!(needs_pending_attach(
            D::Proceed,
            R::None,
            L::Running,
            C::Ambiguous
        ));
        // Totality: never panics over the full closed cross-product.
        for d in [
            D::Proceed,
            D::Resume,
            D::Requeue,
            D::PendingAttach,
            D::Blocked,
            D::Failed,
            D::Done,
        ] {
            for rec in [
                R::None,
                R::WaitRetry,
                R::ResumeSameWorker,
                R::Requeue,
                R::AttachManually,
                R::Cancel,
                R::MarkFailed,
            ] {
                for lane in [
                    L::Running,
                    L::Pending,
                    L::Crashed,
                    L::Stuck,
                    L::Done,
                    L::Failed,
                    L::Retryable,
                    L::AttachNeeded,
                ] {
                    for claim in [
                        C::Active,
                        C::Pending,
                        C::Blocked,
                        C::PrOpened,
                        C::Done,
                        C::Failed,
                        C::Stale,
                        C::Ambiguous,
                        C::RecoveryNeeded,
                    ] {
                        let _ = needs_pending_attach(d, rec, lane, claim);
                    }
                }
            }
        }
    }

    #[test]
    fn classify_recovery_reason_is_total_and_deterministic_first_match() {
        // #75 stale stage output: trust pass requeues a superseded artifact.
        assert_eq!(
            classify_recovery_reason(D::Requeue, R::Requeue, L::Retryable, C::Active),
            RecoveryReason::StaleStageOutput
        );
        // #74 lost worker session / lost lane: nothing recoverable.
        assert_eq!(
            classify_recovery_reason(
                D::PendingAttach,
                R::AttachManually,
                L::AttachNeeded,
                C::Active
            ),
            RecoveryReason::LostSession
        );
        // #74 partial execute / container crash mid-stage.
        assert_eq!(
            classify_recovery_reason(D::Requeue, R::Requeue, L::Crashed, C::Active),
            RecoveryReason::PartialExecute
        );
        assert_eq!(
            classify_recovery_reason(D::PendingAttach, R::AttachManually, L::Stuck, C::Active),
            RecoveryReason::PartialExecute
        );
        // #73 ambiguous restart: crash-shaped DB/Workpad divergence.
        assert_eq!(
            classify_recovery_reason(D::Blocked, R::AttachManually, L::Pending, C::Ambiguous),
            RecoveryReason::AmbiguousRestart
        );
        // #77-family duplicate-PR ambiguity surfaced as blocked + pr_opened.
        assert_eq!(
            classify_recovery_reason(D::Blocked, R::AttachManually, L::Pending, C::PrOpened),
            RecoveryReason::DuplicatePrAmbiguity
        );
        // fail-closed catch-all.
        assert_eq!(
            classify_recovery_reason(D::Failed, R::MarkFailed, L::Failed, C::Failed),
            RecoveryReason::ManualDecisionRequired
        );

        // Totality: never panics over the full closed cross-product.
        for d in [
            D::Proceed,
            D::Resume,
            D::Requeue,
            D::PendingAttach,
            D::Blocked,
            D::Failed,
            D::Done,
        ] {
            for rec in [
                R::None,
                R::WaitRetry,
                R::ResumeSameWorker,
                R::Requeue,
                R::AttachManually,
                R::Cancel,
                R::MarkFailed,
            ] {
                for lane in [
                    L::Running,
                    L::Pending,
                    L::Crashed,
                    L::Stuck,
                    L::Done,
                    L::Failed,
                    L::Retryable,
                    L::AttachNeeded,
                ] {
                    for claim in [
                        C::Active,
                        C::Pending,
                        C::Blocked,
                        C::PrOpened,
                        C::Done,
                        C::Failed,
                        C::Stale,
                        C::Ambiguous,
                        C::RecoveryNeeded,
                    ] {
                        let _ = classify_recovery_reason(d, rec, lane, claim);
                    }
                }
            }
        }
    }

    #[test]
    fn action_guidance_distinguishes_every_recovery_action_path() {
        for rec in [
            R::None,
            R::WaitRetry,
            R::ResumeSameWorker,
            R::Requeue,
            R::AttachManually,
            R::Cancel,
            R::MarkFailed,
        ] {
            let g = action_guidance(rec);
            assert!(!g.next_safe_action.is_empty());
            assert!(!g.blocked_unsafe_actions.is_empty());
        }
        // The six AC paths are each distinct next-safe-action text.
        let texts: Vec<&str> = [
            R::WaitRetry,
            R::ResumeSameWorker,
            R::Requeue,
            R::AttachManually,
            R::Cancel,
            R::MarkFailed,
        ]
        .iter()
        .map(|r| action_guidance(*r).next_safe_action)
        .collect();
        let mut uniq = texts.clone();
        uniq.sort_unstable();
        uniq.dedup();
        assert_eq!(
            uniq.len(),
            texts.len(),
            "each RecoveryAction path must be distinct"
        );
    }

    #[test]
    fn recovery_reason_round_trips_as_snake_case_over_the_closed_6() {
        let all = [
            (RecoveryReason::AmbiguousRestart, "ambiguous_restart"),
            (RecoveryReason::PartialExecute, "partial_execute"),
            (RecoveryReason::LostSession, "lost_session"),
            (RecoveryReason::StaleStageOutput, "stale_stage_output"),
            (
                RecoveryReason::DuplicatePrAmbiguity,
                "duplicate_pr_ambiguity",
            ),
            (
                RecoveryReason::ManualDecisionRequired,
                "manual_decision_required",
            ),
        ];
        assert_eq!(all.len(), 6);
        for (r, s) in all {
            assert_eq!(r.as_str(), s);
            let j = serde_json::to_string(&r).unwrap();
            assert_eq!(j, format!("\"{s}\""));
            let back: RecoveryReason = serde_json::from_str(&j).unwrap();
            assert_eq!(back, r);
        }
    }

    #[test]
    fn report_default_is_all_zero() {
        let r = PendingAttachReport::default();
        assert_eq!(r.total, 0);
        assert_eq!(r.attached, 0);
        assert_eq!(r.skipped, 0);
        assert_eq!(r.needs_attention, 0);
        assert!(r.jobs.is_empty());
    }

    fn jobrow(stage: &str) -> crate::state::JobRow {
        crate::state::JobRow {
            job_id: "job-x".into(),
            attempt_id: "att-9".into(),
            issue_number: 76,
            state: "blocked".into(),
            workflow_ref: "OVERMIND_WORKFLOW.md@abc".into(),
            workflow_hash: "abc".into(),
            account: "acct-secret-77".into(),
            lane: "lane-2".into(),
            stage: stage.into(),
            workpad_comment_id: "555".into(),
            created_at: "2026-05-20T00:00:00Z".into(),
            updated_at: "2026-05-20T00:00:00Z".into(),
            worktree_path: Some("/w/76".into()),
            container_id: Some("ctr-1".into()),
            stage_output_path: Some("/w/76/.overmind/out".into()),
            branch_name: Some("overmind/issue-76".into()),
            pr_number: Some("83".into()),
            pr_url: Some("https://github.com/o/r/pull/83".into()),
            last_heartbeat_at: None,
        }
    }

    fn recrow(
        decision: crate::reconciliation::ReconciliationDecision,
        recovery: crate::reconciliation::RecoveryAction,
        lane: crate::reconciliation::LaneState,
        claim: crate::reconciliation::JobClaimState,
    ) -> crate::state::ReconciliationStateRow {
        crate::state::ReconciliationStateRow {
            job_id: "job-x".into(),
            attempt_id: "att-9".into(),
            issue_number: 76,
            claim_state: claim,
            lane_state: lane,
            decision,
            recovery_action: recovery,
            stage: "execute".into(),
            stage_attempt_id: Some("sa-3".into()),
            lease_id: Some("lease-secret".into()),
            cooldown_id: None,
            workpad_comment_id: Some("555".into()),
            branch_name: Some("overmind/issue-76".into()),
            pr_number: Some("83".into()),
            pr_url: Some("https://github.com/o/r/pull/83".into()),
            worktree_path: Some("/w/76".into()),
            container_id: Some("ctr-1".into()),
            session_id: Some("tmux-1".into()),
            reconciled_at: "2026-05-20T00:01:00Z".into(),
            created_at: "2026-05-20T00:00:00Z".into(),
            updated_at: "2026-05-20T00:01:00Z".into(),
        }
    }

    #[test]
    fn build_guide_is_sanitized_and_never_leaks_account_or_credential() {
        let job = jobrow("execute");
        let rec = recrow(D::Requeue, R::Requeue, L::Retryable, C::Active);
        let g = build_pending_attach_guide(&job, &rec);
        assert_eq!(g.recovery_reason, RecoveryReason::StaleStageOutput);
        assert_eq!(g.recovery_action, "requeue");
        assert_eq!(g.account_group, REDACTED_ACCOUNT_GROUP);
        assert_eq!(g.job_id, "job-x");
        assert_eq!(g.issue_number, 76);
        assert_eq!(g.current_stage, "execute");
        assert_eq!(g.stage_attempt_id.as_deref(), Some("sa-3"));
        assert_eq!(g.branch_name.as_deref(), Some("overmind/issue-76"));
        assert_eq!(g.pr_url.as_deref(), Some("https://github.com/o/r/pull/83"));
        assert_eq!(
            g.next_safe_action,
            action_guidance(R::Requeue).next_safe_action
        );
        assert!(!g.blocked_unsafe_actions.is_empty());
        // Sanitization: the raw account_id slug and the lease secret never
        // appear in ANY serialized field of the guide.
        let blob = serde_json::to_string(&g).unwrap();
        assert!(
            !blob.contains("acct-secret-77"),
            "leaked account_id: {blob}"
        );
        assert!(!blob.contains("acct-"), "leaked account prefix: {blob}");
        assert!(!blob.contains("lease-secret"), "leaked lease id: {blob}");
    }

    #[test]
    fn build_guide_evidence_is_non_identifying_and_credential_backstopped() {
        let mut job = jobrow("plan");
        // (IMPORTANT-2) a REAL absolute path must NOT leak the OS username.
        job.stage_output_path = Some("/home/alice/secret-proj/.overmind/out".into());
        let rec = recrow(
            D::PendingAttach,
            R::AttachManually,
            L::AttachNeeded,
            C::Active,
        );
        let g = build_pending_attach_guide(&job, &rec);
        assert_eq!(g.recovery_reason, RecoveryReason::LostSession);
        let blob = serde_json::to_string(&g).unwrap();
        assert!(!blob.contains("alice"), "OS username leaked: {blob}");
        assert!(
            !blob.contains("secret-proj"),
            "identifying prefix leaked: {blob}"
        );
        // the non-identifying tail (last two components) is still useful.
        assert!(g.evidence_paths.iter().any(|p| p == ".overmind/out"));
        // a credential-shaped path is still backstopped to [redacted].
        let mut j2 = jobrow("plan");
        j2.stage_output_path = Some("ghp_0123456789abcdef0123456789abcdefXYZW".into());
        let g2 = build_pending_attach_guide(&j2, &rec);
        for p in &g2.evidence_paths {
            assert!(!p.contains("ghp_"), "credential-shaped path leaked: {p}");
        }
        // (IMPORTANT-1) the rationale is NOT blanket-redacted: it carries
        // the operator-meaningful closed tokens verbatim.
        assert!(
            g.rationale.contains("lost_session"),
            "rationale lost its reason: {}",
            g.rationale
        );
        assert!(
            g.rationale.contains("issue 76"),
            "rationale lost its issue: {}",
            g.rationale
        );
        assert_ne!(g.rationale, "[redacted]");
        assert!(!g.rationale.contains("acct-"));
    }

    fn sample_claim() -> crate::workpad::WorkpadClaim {
        crate::workpad::WorkpadClaim {
            job_id: "job-x".into(),
            attempt_id: "att-9".into(),
            issue_number: 76,
            state: crate::workpad::WorkpadState::Blocked,
            workflow_ref: "OVERMIND_WORKFLOW.md@abc".into(),
            workflow_hash: "abc".into(),
            account: "acct-secret-77".into(),
            lane: "lane-2".into(),
            stage: "execute".into(),
            updated_at: "2026-05-20T00:00:00Z".into(),
            last_heartbeat_at: None,
            blocked: None,
            non_blocking_follow_ups: vec![],
            follow_up_evidence: vec![],
            created_follow_ups: vec![],
            held_follow_ups: vec![],
            dry_run_audit: None,
        }
    }

    #[test]
    fn render_with_none_is_exactly_render_workpad_body() {
        let claim = sample_claim();
        let plain = crate::workpad::render_workpad_body(&claim);
        let composed = render_workpad_with_pending_attach(&claim, None);
        assert_eq!(plain, composed, "None must not change the canonical body");
    }

    #[test]
    fn render_with_guide_preserves_canonical_block_and_adds_a_second() {
        let claim = sample_claim();
        let job = jobrow("execute");
        let rec = recrow(D::Blocked, R::AttachManually, L::Pending, C::PrOpened);
        let g = build_pending_attach_guide(&job, &rec);
        let body = render_workpad_with_pending_attach(&claim, Some(&g));

        // (a) the heading is still exactly the canonical Workpad heading.
        assert!(body.starts_with(crate::workpad::WORKPAD_HEADING));
        // (b) the EXISTING extractor still returns the canonical
        // WorkpadClaim (first ```json block) — existing parsers unaffected.
        let canon = crate::workpad::extract_json_block(&body).expect("canonical json present");
        let v: serde_json::Value = serde_json::from_str(&canon).unwrap();
        assert_eq!(v["state"], "blocked");
        assert_eq!(v["job_id"], "job-x");
        assert!(
            v.get("recovery_reason").is_none(),
            "guide must NOT be in the canonical block"
        );
        // (c) the new extractor returns the guide json.
        let pj = extract_pending_attach_json(&body).expect("pending-attach json present");
        let pg: PendingAttachGuide = serde_json::from_str(&pj).unwrap();
        assert_eq!(pg, g);
        // (d) the distinct subheading + the human summary are present.
        assert!(body.contains(PENDING_ATTACH_HEADING));
        assert!(body.contains("duplicate_pr_ambiguity"));
        assert!(body.contains(&g.next_safe_action));
        for u in &g.blocked_unsafe_actions {
            assert!(body.contains(u), "unsafe action {u:?} must be shown");
        }
        // (e) sanitization scope (adjudicated #76 plan defect 1, caught by
        // the Task-4 implementer halt — lesson 9): #76's AC3 guarantee is
        // about the GUIDE section it ADDS, NOT the canonical WorkpadClaim
        // block. That block is the FROZEN Phase-2a `## Overmind Workpad`
        // machine contract — it deliberately serializes
        // `WorkpadClaim.account` (see workpad.rs
        // `body_starts_with_exact_heading_and_has_canonical_json`, which
        // asserts `v["account"]`), and #76 preserves it BYTE-FOR-BYTE (D7).
        // So assert the ADDED guide block is sanitized AND that the
        // canonical block is preserved verbatim (incl. its account field).
        assert!(
            !pj.contains("acct-"),
            "the #76 guide block must not leak the account slug: {pj}"
        );
        assert_eq!(pg.account_group, REDACTED_ACCOUNT_GROUP);
        assert_eq!(
            v["account"], "acct-secret-77",
            "canonical Phase-2a claim block preserved verbatim (D7)"
        );
    }

    #[test]
    fn pending_attach_section_is_fence_safe_against_injection() {
        // A guide field carrying a `\n```json` fence must NOT let
        // extract_json_block (or extract_pending_attach_json) latch a false
        // fence. We force a fenced snippet into the rationale via a JobRow
        // whose stage embeds it (sanitize_detail strips control chars but
        // not literal backticks, so this still exercises newline-flatten).
        let claim = sample_claim();
        let mut g = build_pending_attach_guide(
            &jobrow("execute"),
            &recrow(D::Blocked, R::Cancel, L::Failed, C::Failed),
        );
        g.rationale = "boom\n```json\n{\"injected\":true}\n```\nend".into();
        let body = render_workpad_with_pending_attach(&claim, Some(&g));
        // The canonical block is still the FIRST and is the real claim.
        let canon = crate::workpad::extract_json_block(&body).expect("canonical present");
        let cv: serde_json::Value = serde_json::from_str(&canon).unwrap();
        assert_eq!(cv["job_id"], "job-x");
        assert!(
            cv.get("injected").is_none(),
            "injected object must not be the canonical block"
        );
        // The guide block parses to the real guide, not the injected object.
        let pj = extract_pending_attach_json(&body).expect("guide json present");
        let pv: serde_json::Value = serde_json::from_str(&pj).unwrap();
        assert_eq!(pv["job_id"], "job-x");
        assert!(
            pv.get("injected").is_none(),
            "injected object must not be the guide block"
        );
        // The human-summary rationale line is single-line (newline-flattened).
        assert!(body.contains("boom ```json {\"injected\":true} ``` end"));
    }

    #[test]
    fn build_guide_full_matrix_never_panics_and_is_operator_safe() {
        let job = jobrow("verify");
        for d in [
            D::Proceed,
            D::Resume,
            D::Requeue,
            D::PendingAttach,
            D::Blocked,
            D::Failed,
            D::Done,
        ] {
            for rec_a in [
                R::None,
                R::WaitRetry,
                R::ResumeSameWorker,
                R::Requeue,
                R::AttachManually,
                R::Cancel,
                R::MarkFailed,
            ] {
                for lane in [
                    L::Running,
                    L::Pending,
                    L::Crashed,
                    L::Stuck,
                    L::Done,
                    L::Failed,
                    L::Retryable,
                    L::AttachNeeded,
                ] {
                    for claim in [
                        C::Active,
                        C::Pending,
                        C::Blocked,
                        C::PrOpened,
                        C::Done,
                        C::Failed,
                        C::Stale,
                        C::Ambiguous,
                        C::RecoveryNeeded,
                    ] {
                        let g = build_pending_attach_guide(&job, &recrow(d, rec_a, lane, claim));
                        let blob = serde_json::to_string(&g).unwrap();
                        assert!(!blob.contains("acct-"), "account leak in {blob}");
                        assert!(
                            !blob.to_lowercase().contains("credential"),
                            "credential leak in {blob}"
                        );
                        assert_eq!(g.account_group, REDACTED_ACCOUNT_GROUP);
                    }
                }
            }
        }
    }

    // ---- Task 5 orchestrator tests ----

    use crate::state::StateStore;
    use crate::workpad::{FakeWorkpadStore, WorkpadStore as _};

    // Verified sibling pattern (stage_output_trust_lifecycle.rs:15-19,103,
    // 106): a real temp file-backed SQLite store (StateStore::open runs
    // migrations internally — there is NO `run_migrations` method and NO
    // in-memory `sqlite::memory:` support), seeded via `claim_job` (there
    // is NO `insert_job_for_test`). The TempDir guard MUST stay alive.
    fn tmp_db() -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().expect("tempdir");
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        (dir, url)
    }

    async fn store_with_job(
        decision: D,
        recovery: R,
        lane: L,
        claim: C,
    ) -> (tempfile::TempDir, StateStore, FakeWorkpadStore) {
        let (dir, url) = tmp_db();
        let st = StateStore::open(&url).await.unwrap();
        let mut j = jobrow("execute");
        j.state = "blocked".into();
        j.issue_number = 76;
        st.claim_job(&j).await.unwrap();
        let r = recrow(decision, recovery, lane, claim);
        st.upsert_reconciliation_state(&r).await.unwrap();
        let wp = FakeWorkpadStore::new();
        // Phase-2a wrote the canonical Workpad already.
        let claim_wp = sample_claim();
        wp.create(76, &crate::workpad::render_workpad_body(&claim_wp))
            .await
            .unwrap();
        (dir, st, wp)
    }

    #[tokio::test]
    async fn orchestrator_attaches_a_guide_to_a_pending_attach_job_single_comment() {
        let (_dir, st, wp) =
            store_with_job(D::Blocked, R::AttachManually, L::AttachNeeded, C::Active).await;
        let rep = render_pending_attach_guides(&st, &wp, "2026-05-20T00:02:00Z")
            .await
            .unwrap();
        assert_eq!(rep.total, 1);
        assert_eq!(rep.attached, 1);
        assert_eq!(rep.skipped, 0);
        assert_eq!(rep.needs_attention, 1);
        // single comment, guide appended, canonical block intact.
        assert_eq!(wp.comment_count(76), 1);
        let body = wp.find(76).await.unwrap().unwrap().body;
        assert!(body.starts_with(crate::workpad::WORKPAD_HEADING));
        let pj = extract_pending_attach_json(&body).expect("guide present");
        let g: PendingAttachGuide = serde_json::from_str(&pj).unwrap();
        assert_eq!(g.recovery_reason, RecoveryReason::LostSession);
        // Sanitization is scoped to the #76-ADDED guide block (the
        // canonical Phase-2a claim block legitimately carries `account` and
        // is preserved verbatim — adjudicated #76 plan defect 1).
        assert!(
            !pj.contains("acct-"),
            "guide block must not leak account: {pj}"
        );
        assert_eq!(g.account_group, "redacted");
        // idempotent: 2nd pass yields a byte-identical body, still 1 comment.
        let _ = render_pending_attach_guides(&st, &wp, "2026-05-20T00:03:00Z")
            .await
            .unwrap();
        assert_eq!(wp.comment_count(76), 1);
        assert_eq!(wp.find(76).await.unwrap().unwrap().body, body);
    }

    #[tokio::test]
    async fn orchestrator_skips_a_job_that_does_not_need_attention() {
        let (_dir, st, wp) = store_with_job(D::Proceed, R::None, L::Running, C::Active).await;
        let before = wp.find(76).await.unwrap().unwrap().body;
        let rep = render_pending_attach_guides(&st, &wp, "2026-05-20T00:02:00Z")
            .await
            .unwrap();
        assert_eq!(rep.total, 1);
        assert_eq!(rep.attached, 0);
        assert_eq!(rep.skipped, 1);
        assert_eq!(rep.needs_attention, 0);
        assert_eq!(
            wp.find(76).await.unwrap().unwrap().body,
            before,
            "untouched"
        );
    }

    #[tokio::test]
    async fn orchestrator_degrades_per_job_when_workpad_missing() {
        let (_dir, url) = tmp_db();
        let st = StateStore::open(&url).await.unwrap();
        let mut j = jobrow("execute");
        j.state = "blocked".into();
        j.issue_number = 76;
        st.claim_job(&j).await.unwrap();
        st.upsert_reconciliation_state(&recrow(D::Failed, R::MarkFailed, L::Failed, C::Failed))
            .await
            .unwrap();
        let wp = FakeWorkpadStore::new(); // NO Workpad created
        let rep = render_pending_attach_guides(&st, &wp, "2026-05-20T00:02:00Z")
            .await
            .unwrap();
        assert_eq!(rep.total, 1);
        assert_eq!(rep.attached, 0);
        assert_eq!(rep.needs_attention, 1, "missing Workpad degrades per-job");
        assert_eq!(wp.comment_count(76), 0, "never creates a 2nd/!st comment");
    }
}
