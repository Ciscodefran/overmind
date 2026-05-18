//! Phase 2b (#62) deterministic parallel-dispatch scheduler. The
//! `plan_dispatch` core is PURE (no I/O, no sqlite, no tokio, no gh, no
//! time); the `dispatch_once` orchestrator does the bounded GitHub list
//! + DB reads and composes the FROZEN #51/#59/#60/#61 primitives plus
//! two additive read-only state queries. It never runs a stage container
//! (#63) and never writes a Workpad (#64). Scheduler results are a
//! SEPARATE vocabulary from Workpad ReasonCode / WorkpadState /
//! DispatchVerdict / account_selector enums (#62 adds none).

// No serde derive on these closed enums: #60 persists them via `as_str()`
// only (the authoritative wire vocabulary, e.g. `none`). A serde
// `rename_all="snake_case"` would make `NoneSource` serialize as
// `"none_source"`, silently diverging from `as_str()=="none"` (MINOR-1).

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

closed_enum!(CandidateDisposition {
    ActivePr => "active_pr",
    ActiveJobLeased => "active_job_leased",
    WorkpadOccupied => "workpad_occupied",
    AmbiguousReconcile => "ambiguous_reconcile",
    DependencyUnresolved => "dependency_unresolved",
    NotReadyForAgent => "not_ready_for_agent",
});

closed_enum!(QueuedReason {
    LaneCapacityExhausted => "lane_capacity_exhausted",
    AccountCapacityExhausted => "account_capacity_exhausted",
});

closed_enum!(NoEligibleKind {
    AllCooldown => "all_cooldown",
    Blocked => "blocked",
});

#[cfg(test)]
mod dispatch_tests {
    use super::*;

    #[test]
    fn closed_sets_pinned() {
        assert_eq!(CandidateDisposition::ALL.len(), 6);
        assert_eq!(QueuedReason::ALL.len(), 2);
        assert_eq!(NoEligibleKind::ALL.len(), 2);
        for r in CandidateDisposition::ALL { assert_eq!(CandidateDisposition::parse(r.as_str()), Some(*r)); }
        for r in QueuedReason::ALL { assert_eq!(QueuedReason::parse(r.as_str()), Some(*r)); }
        for r in NoEligibleKind::ALL { assert_eq!(NoEligibleKind::parse(r.as_str()), Some(*r)); }
        assert_eq!(CandidateDisposition::parse("nope"), None);
    }
}
