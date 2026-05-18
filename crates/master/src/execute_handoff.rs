//! Phase 2b (#63) Execute handoff-evidence + account-reroute pure leaf.
//!
//! PURE leaf module: NO I/O, no sqlite, no tokio, no git, no gh, no time.
//! It owns the handoff-safety classifier, the serde handoff-manifest
//! model + composer, and the retry-cap decision. The orchestration that
//! reads git/logs/DB and writes the Workpad lives in `plan_gate.rs`
//! (#63 wiring); this module only DECIDES. It depends only on
//! `crate::token_classifier` (the FROZEN #60 classifier — reused, never
//! edited) and `crate::accounts::sanitize_detail` for untrusted-text
//! sanitization. #63 adds NO new `stage::ReasonCode` /
//! `workpad::WorkpadState` / `accounts::AuditEventKind` variant.

// No serde derive on these closed enums: persisted via `as_str()` only
// (the authoritative wire vocabulary). A serde `rename_all` would
// silently diverge from `as_str()`. Mirrors dispatch.rs:12-15.

macro_rules! closed_enum {
    ($name:ident { $($variant:ident => $s:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name { $($variant),+ }
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];
            pub fn as_str(&self) -> &'static str { match self { $($name::$variant => $s),+ } }
            pub fn parse(s: &str) -> Option<$name> {
                $name::ALL.iter().copied().find(|v| v.as_str() == s)
            }
        }
    };
}

closed_enum!(HandoffSafety {
    Clean => "clean",
    DirtyRecoverable => "dirty_recoverable",
    Ambiguous => "ambiguous",
});

closed_enum!(AttemptKind {
    Initial => "initial",
    RerouteRetry => "reroute_retry",
});

closed_enum!(RetryDecisionKind {
    Retry => "retry",
    PendingNeedsHandoff => "pending_needs_handoff",
    PendingRetryLimit => "pending_retry_limit",
    Failed => "failed",
});

/// PURE input: the git-porcelain + agent-progress facts the handoff
/// classifier needs. The orchestrator (plan_gate.rs) projects real
/// `git status --porcelain` / `git diff` / stage-output fields into
/// this; the classifier never runs git itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitWorktreeFacts {
    /// `true` when `git status --porcelain` produced ANY line.
    pub dirty: bool,
    /// One entry per `git status --porcelain` path (already trimmed).
    pub changed_files: Vec<String>,
    /// `true` when a non-empty `git diff` snapshot was captured.
    pub diff_captured: bool,
}

/// PURE input: the agent's semantic-progress + plan/spec context the
/// manifest indexes (read from `StageOutput.workpad_update` /
/// `next_action` / committed plan-spec paths by the orchestrator).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestContext {
    /// Agent-written `last_completed_step` (untrusted free text).
    pub last_completed_step: Option<String>,
    /// Agent-written `next_step` (untrusted free text).
    pub next_step: Option<String>,
    /// Relative committed plan/spec file paths (master-derived).
    pub plan_spec_files: Vec<String>,
    /// Short shas of branch-local checkpoint commits (master-derived).
    pub commits: Vec<String>,
}

/// PURE: decide handoff safety from git + agent-progress facts.
///
/// - `Clean`: NOT dirty AND a non-empty `next_step` is present.
/// - `DirtyRecoverable`: dirty BUT changed_files non-empty AND a
///   diff snapshot was captured AND a non-empty `next_step` is
///   present (the issue's "manifest+changed files+current diff+next
///   step are clear").
/// - `Ambiguous`: everything else (dirty with no next_step, no
///   changed-files capture, or no diff capture; OR clean with no
///   next_step — cannot safely resume without a next step).
pub fn classify_handoff_safety(git: &GitWorktreeFacts, ctx: &ManifestContext) -> HandoffSafety {
    let has_next = ctx
        .next_step
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    if !git.dirty {
        return if has_next {
            HandoffSafety::Clean
        } else {
            HandoffSafety::Ambiguous
        };
    }
    // dirty:
    if has_next && !git.changed_files.is_empty() && git.diff_captured {
        HandoffSafety::DirtyRecoverable
    } else {
        HandoffSafety::Ambiguous
    }
}

use serde::Serialize;

/// The canonical `.overmind/handoff/execute-<stage_attempt_id>.json`
/// manifest. INDEXES evidence (paths/refs + sanitized progress); it
/// NEVER embeds raw provider stdout/stderr/headers/credential refs
/// (AC2). Master-composed string fields are pre-bounded via
/// `bounded_master_detail`; untrusted agent fields via
/// `accounts::sanitize_detail`. `serde` is derived ONLY on this struct
/// (the closed enums above carry NO serde — they persist via `as_str`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HandoffManifest {
    /// Always `"execute"` (#63 only handles the Execute stage).
    pub stage: String,
    /// The FAILED attempt's stage_attempt_id (the manifest filename key).
    pub stage_attempt_id: String,
    pub job_id: String,
    pub issue_number: u64,
    /// Sanitized alias/group snapshot of the EXHAUSTED account
    /// (NEVER the raw account_id — D8/AC2).
    pub account_alias: String,
    pub account_group: String,
    /// Relative committed plan/spec file paths.
    pub plan_spec_files: Vec<String>,
    /// Short shas of branch-local checkpoint commits.
    pub commits: Vec<String>,
    /// `git status --porcelain` paths.
    pub changed_files: Vec<String>,
    /// Sanitized agent-written progress (untrusted → sanitize_detail).
    pub last_completed_step: Option<String>,
    pub next_step: Option<String>,
    /// `HandoffSafety::as_str()` — the AC1 `handoff_safety` field.
    pub handoff_safety: String,
    /// The 0600 restricted raw-evidence FILENAME only (never the body).
    pub restricted_evidence_ref: Option<String>,
    /// Sanitized one-line classifier summary (master-composed).
    pub classifier_summary: String,
}

/// PURE: compose the manifest. `alias`/`group` are the exhausted
/// account's sanitized display snapshot (the orchestrator passes the
/// `AcquiredLease`/cooldown alias/group, already display-safe). The
/// agent progress strings are run through `sanitize_detail` (untrusted);
/// `classifier_summary` is master-composed → `bounded_master_detail`.
#[allow(clippy::too_many_arguments)]
pub fn compose_manifest(
    stage_attempt_id: &str,
    job_id: &str,
    issue_number: u64,
    account_alias: &str,
    account_group: &str,
    git: &GitWorktreeFacts,
    ctx: &ManifestContext,
    safety: HandoffSafety,
    restricted_evidence_ref: Option<&str>,
    classifier_summary_raw: &str,
) -> HandoffManifest {
    HandoffManifest {
        stage: "execute".to_string(),
        stage_attempt_id: stage_attempt_id.to_string(),
        job_id: job_id.to_string(),
        issue_number,
        account_alias: crate::accounts::sanitize_detail(Some(account_alias))
            .unwrap_or_else(|| "[redacted]".to_string()),
        account_group: crate::accounts::sanitize_detail(Some(account_group))
            .unwrap_or_else(|| "[redacted]".to_string()),
        plan_spec_files: ctx.plan_spec_files.clone(),
        commits: ctx.commits.clone(),
        changed_files: git.changed_files.clone(),
        last_completed_step: ctx
            .last_completed_step
            .as_deref()
            .and_then(|s| crate::accounts::sanitize_detail(Some(s))),
        next_step: ctx
            .next_step
            .as_deref()
            .and_then(|s| crate::accounts::sanitize_detail(Some(s))),
        handoff_safety: safety.as_str().to_string(),
        restricted_evidence_ref: restricted_evidence_ref.map(|s| s.to_string()),
        classifier_summary: crate::token_classifier::bounded_master_detail(classifier_summary_raw),
    }
}

/// Retry caps (projected from `config::RetryPolicy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryCaps {
    pub stage_max_attempts: u32,
    pub job_max_attempts: u32,
}

/// The pure retry-cap decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetryDecision {
    pub kind: RetryDecisionKind,
    /// Master-composed sanitized rationale (bounded).
    pub detail: String,
}

/// PURE: given attempt counts + caps + whether a SAFE handoff exists,
/// decide. `safe_handoff` is true ONLY for `Clean`/`DirtyRecoverable`
/// on an actual exhaustion. `integrity_failure` is true when the
/// underlying failure is NOT a token/provider exhaustion or the
/// manifest could not be composed (state integrity requires `failed`
/// — AC6 "unless state integrity requires failed").
///
/// `stage_attempts_for_stage` is `count_stage_attempts(job,'execute')`;
/// `attempts_for_job` is the GENUINELY INDEPENDENT
/// `count_job_attempts(job)` (ALL stages) — NOT an alias of the stage
/// count (MAJOR-2). Both are the counts AFTER the failed attempt (how
/// many have already happened). Returns `PendingNeedsHandoff` (AC4)
/// vs `PendingRetryLimit` (AC6) as DISTINCT kinds (MINOR-4) so the
/// orchestrator never overloads one kind for both.
pub fn decide_retry(
    stage_attempts_for_stage: u32,
    attempts_for_job: u32,
    caps: &RetryCaps,
    safe_handoff: bool,
    integrity_failure: bool,
) -> RetryDecision {
    if integrity_failure {
        return RetryDecision {
            kind: RetryDecisionKind::Failed,
            detail: crate::token_classifier::bounded_master_detail(
                "state integrity requires failed: not a recoverable token/provider exhaustion",
            ),
        };
    }
    if !safe_handoff {
        // Not a cap problem, but no safe handoff -> operator review
        // via the pending-NEEDS-HANDOFF path (AC4 — DISTINCT from the
        // AC6 cap path; the orchestrator maps this to
        // partial_execute_needs_handoff, NOT a retry, NOT the
        // retry-limit reason).
        return RetryDecision {
            kind: RetryDecisionKind::PendingNeedsHandoff,
            detail: crate::token_classifier::bounded_master_detail(
                "no safe handoff evidence; operator review required",
            ),
        };
    }
    let stage_capped = stage_attempts_for_stage >= caps.stage_max_attempts;
    let job_capped = attempts_for_job >= caps.job_max_attempts;
    if stage_capped || job_capped {
        RetryDecision {
            kind: RetryDecisionKind::PendingRetryLimit,
            detail: crate::token_classifier::bounded_master_detail(&format!(
                "retry cap reached: stage_attempts={} (max {}) job_attempts={} (max {})",
                stage_attempts_for_stage,
                caps.stage_max_attempts,
                attempts_for_job,
                caps.job_max_attempts
            )),
        }
    } else {
        RetryDecision {
            kind: RetryDecisionKind::Retry,
            detail: crate::token_classifier::bounded_master_detail(&format!(
                "within retry caps: stage_attempts={} (max {}) job_attempts={} (max {})",
                stage_attempts_for_stage,
                caps.stage_max_attempts,
                attempts_for_job,
                caps.job_max_attempts
            )),
        }
    }
}

/// PURE: project a parsed `StageOutput` (the FAILED execute artifact)
/// plus log tails into a `token_classifier::ClassifierInput`. The
/// classifier is the FROZEN #60 leaf — #63 is its FIRST caller. We
/// feed the structured `error.message` + the master-captured log tails;
/// provider/headers are unknown at this layer (Phase 2b has no live
/// provider object), so `provider` is the workflow runner string and
/// headers are empty (the classifier's fallback-pattern + nonzero_exit
/// path still classifies real exhaustion text).
pub fn project_classifier_input(
    provider: &str,
    error_message: Option<&str>,
    stdout_tail: &str,
    stderr_tail: &str,
) -> crate::token_classifier::ClassifierInput {
    crate::token_classifier::ClassifierInput {
        provider: provider.to_string(),
        structured_code: None,
        http_status: None,
        retry_after_seconds: None,
        reset_at_rfc3339: None,
        headers: Vec::new(),
        stdout_tail: stdout_tail.to_string(),
        stderr_tail: match error_message {
            Some(m) => format!("{stderr_tail}\n{m}"),
            None => stderr_tail.to_string(),
        },
        nonzero_exit: true,
    }
}

#[cfg(test)]
mod execute_handoff_tests {
    use super::*;

    #[test]
    fn closed_sets_pinned() {
        assert_eq!(HandoffSafety::ALL.len(), 3);
        assert_eq!(AttemptKind::ALL.len(), 2);
        assert_eq!(RetryDecisionKind::ALL.len(), 4);
        for r in HandoffSafety::ALL {
            assert_eq!(HandoffSafety::parse(r.as_str()), Some(*r));
        }
        for r in AttemptKind::ALL {
            assert_eq!(AttemptKind::parse(r.as_str()), Some(*r));
        }
        for r in RetryDecisionKind::ALL {
            assert_eq!(RetryDecisionKind::parse(r.as_str()), Some(*r));
        }
        assert_eq!(HandoffSafety::parse("nope"), None);
    }

    #[test]
    fn clean_when_not_dirty_and_next_step_present() {
        let git = GitWorktreeFacts {
            dirty: false,
            changed_files: vec![],
            diff_captured: false,
        };
        let ctx = ManifestContext {
            last_completed_step: Some("step 3".into()),
            next_step: Some("run cargo test".into()),
            plan_spec_files: vec![],
            commits: vec![],
        };
        assert_eq!(classify_handoff_safety(&git, &ctx), HandoffSafety::Clean);
    }

    #[test]
    fn dirty_recoverable_requires_changed_files_diff_and_next_step() {
        let git = GitWorktreeFacts {
            dirty: true,
            changed_files: vec!["src/a.rs".into()],
            diff_captured: true,
        };
        let ctx = ManifestContext {
            last_completed_step: Some("edited a.rs".into()),
            next_step: Some("finish b.rs".into()),
            plan_spec_files: vec!["docs/plan.md".into()],
            commits: vec!["abc1234".into()],
        };
        assert_eq!(
            classify_handoff_safety(&git, &ctx),
            HandoffSafety::DirtyRecoverable
        );
    }

    #[test]
    fn ambiguous_when_dirty_but_missing_next_step_or_diff() {
        let base_git = GitWorktreeFacts {
            dirty: true,
            changed_files: vec!["src/a.rs".into()],
            diff_captured: true,
        };
        // missing next_step
        let c1 = ManifestContext {
            last_completed_step: None,
            next_step: None,
            plan_spec_files: vec![],
            commits: vec![],
        };
        assert_eq!(
            classify_handoff_safety(&base_git, &c1),
            HandoffSafety::Ambiguous
        );
        // empty next_step is treated as absent
        let c2 = ManifestContext {
            last_completed_step: None,
            next_step: Some("   ".into()),
            plan_spec_files: vec![],
            commits: vec![],
        };
        assert_eq!(
            classify_handoff_safety(&base_git, &c2),
            HandoffSafety::Ambiguous
        );
        // dirty, next_step present, but no diff captured
        let no_diff = GitWorktreeFacts {
            dirty: true,
            changed_files: vec!["x".into()],
            diff_captured: false,
        };
        let c3 = ManifestContext {
            last_completed_step: None,
            next_step: Some("go".into()),
            plan_spec_files: vec![],
            commits: vec![],
        };
        assert_eq!(
            classify_handoff_safety(&no_diff, &c3),
            HandoffSafety::Ambiguous
        );
        // clean but no next_step -> ambiguous (cannot resume blind)
        let clean = GitWorktreeFacts {
            dirty: false,
            changed_files: vec![],
            diff_captured: false,
        };
        assert_eq!(
            classify_handoff_safety(&clean, &c1),
            HandoffSafety::Ambiguous
        );
    }

    #[test]
    fn manifest_indexes_evidence_and_sanitizes_untrusted_progress() {
        let git = GitWorktreeFacts {
            dirty: true,
            changed_files: vec!["src/a.rs".into(), "src/b.rs".into()],
            diff_captured: true,
        };
        let ctx = ManifestContext {
            last_completed_step: Some("token=ghp_0123456789abcdef secret leaked".into()),
            next_step: Some("finish module b".into()),
            plan_spec_files: vec!["docs/plan.md".into()],
            commits: vec!["abc1234".into(), "def5678".into()],
        };
        let m = compose_manifest(
            "sa-1",
            "job-1",
            63,
            "Pool63A",
            "team-63a",
            &git,
            &ctx,
            HandoffSafety::DirtyRecoverable,
            Some("handoff-sa-1.txt"),
            "rate_limited high structured_code",
        );
        assert_eq!(m.stage, "execute");
        assert_eq!(m.stage_attempt_id, "sa-1");
        assert_eq!(m.handoff_safety, "dirty_recoverable");
        assert_eq!(m.changed_files, vec!["src/a.rs", "src/b.rs"]);
        assert_eq!(m.commits, vec!["abc1234", "def5678"]);
        assert_eq!(m.plan_spec_files, vec!["docs/plan.md"]);
        assert_eq!(
            m.restricted_evidence_ref.as_deref(),
            Some("handoff-sa-1.txt")
        );
        // untrusted last_completed_step with a credential shape is redacted
        assert_eq!(m.last_completed_step.as_deref(), Some("[redacted]"));
        assert_eq!(m.next_step.as_deref(), Some("finish module b"));
        // serializes to JSON with NO raw account_id key and NO raw provider blob
        let j = serde_json::to_string(&m).unwrap();
        assert!(j.contains("\"handoff_safety\":\"dirty_recoverable\""));
        assert!(
            !j.contains("ghp_0123456789abcdef"),
            "raw secret must not survive: {j}"
        );
        assert!(
            !j.contains("account_id"),
            "raw account_id key must not appear: {j}"
        );
    }

    #[test]
    fn decide_retry_caps_and_integrity_paths() {
        let caps = RetryCaps {
            stage_max_attempts: 3,
            job_max_attempts: 6,
        };
        // within caps, safe handoff -> Retry
        let d = decide_retry(1, 2, &caps, true, false);
        assert_eq!(d.kind, RetryDecisionKind::Retry);
        // stage cap hit -> PendingRetryLimit
        let d = decide_retry(3, 2, &caps, true, false);
        assert_eq!(d.kind, RetryDecisionKind::PendingRetryLimit);
        assert!(d.detail.contains("retry cap reached"));
        // JOB cap hit INDEPENDENTLY of the stage cap (MAJOR-2): stage
        // count is BELOW its cap (1 < 3) but the job count is AT its cap
        // (6 >= 6) -> still PendingRetryLimit. Proves the job cap is a
        // distinct, enforceable input — NOT an alias of the stage count.
        let d = decide_retry(1, 6, &caps, true, false);
        assert_eq!(d.kind, RetryDecisionKind::PendingRetryLimit);
        assert!(d.detail.contains("job_attempts=6"));
        // no safe handoff -> PendingNeedsHandoff (AC4 — DISTINCT from the
        // AC6 cap kind; MINOR-4)
        let d = decide_retry(0, 0, &caps, false, false);
        assert_eq!(d.kind, RetryDecisionKind::PendingNeedsHandoff);
        assert!(d.detail.contains("no safe handoff"));
        // integrity failure -> Failed (overrides everything)
        let d = decide_retry(0, 0, &caps, true, true);
        assert_eq!(d.kind, RetryDecisionKind::Failed);
        assert!(d.detail.contains("state integrity requires failed"));
    }

    #[test]
    fn project_classifier_input_appends_error_message_and_classifies_exhaustion() {
        let ci = project_classifier_input(
            "claude",
            Some("Error: you have exceeded your current quota, check your plan"),
            "",
            "execute stage failed",
        );
        assert_eq!(ci.provider, "claude");
        assert!(ci.nonzero_exit);
        assert!(ci.stderr_tail.contains("exceeded your current quota"));
        match crate::token_classifier::classify_token_exhaustion(&ci) {
            crate::token_classifier::Classification::ExhaustedFallback { reason, .. } => {
                assert_eq!(
                    reason,
                    crate::token_classifier::ClassifierReason::QuotaExhausted
                );
            }
            other => panic!("expected ExhaustedFallback, got {other:?}"),
        }
    }
}
