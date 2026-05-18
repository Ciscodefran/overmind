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
pub fn classify_handoff_safety(
    git: &GitWorktreeFacts,
    ctx: &ManifestContext,
) -> HandoffSafety {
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
        let git = GitWorktreeFacts { dirty: false, changed_files: vec![], diff_captured: false };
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
        let c1 = ManifestContext { last_completed_step: None, next_step: None, plan_spec_files: vec![], commits: vec![] };
        assert_eq!(classify_handoff_safety(&base_git, &c1), HandoffSafety::Ambiguous);
        // empty next_step is treated as absent
        let c2 = ManifestContext { last_completed_step: None, next_step: Some("   ".into()), plan_spec_files: vec![], commits: vec![] };
        assert_eq!(classify_handoff_safety(&base_git, &c2), HandoffSafety::Ambiguous);
        // dirty, next_step present, but no diff captured
        let no_diff = GitWorktreeFacts { dirty: true, changed_files: vec!["x".into()], diff_captured: false };
        let c3 = ManifestContext { last_completed_step: None, next_step: Some("go".into()), plan_spec_files: vec![], commits: vec![] };
        assert_eq!(classify_handoff_safety(&no_diff, &c3), HandoffSafety::Ambiguous);
        // clean but no next_step -> ambiguous (cannot resume blind)
        let clean = GitWorktreeFacts { dirty: false, changed_files: vec![], diff_captured: false };
        assert_eq!(classify_handoff_safety(&clean, &c1), HandoffSafety::Ambiguous);
    }
}
