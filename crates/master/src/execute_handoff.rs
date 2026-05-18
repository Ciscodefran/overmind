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
}
