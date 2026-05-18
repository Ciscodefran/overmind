//! Phase 2b (#62) deterministic parallel-dispatch scheduler. The `plan_dispatch`
//! core is PURE (no I/O, no sqlite, no tokio, no gh, no time); the
//! `dispatch_once` orchestrator does the bounded GitHub list + DB reads and
//! composes the FROZEN #51/#59/#60/#61 primitives plus two additive read-only
//! state queries. It never runs a stage container (issue #63) and never writes a
//! Workpad (issue #64). Scheduler results are a SEPARATE vocabulary from Workpad
//! ReasonCode / WorkpadState / DispatchVerdict / account_selector enums
//! (issue #62 adds none).

use crate::account_selector::{AccountPolicy, SelectionAudit};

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchVerdictKind {
    Allow,
    RejectActivePr,
    RejectActiveJob,
    RejectWorkpadOccupied,
    SurfaceAmbiguous,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobFacts {
    pub job_id: String,
    pub attempt_id: String,
    pub state: String,
    pub stage: String,
    pub pr_number: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateFacts {
    pub issue_number: u64,
    pub verdict: DispatchVerdictKind,
    pub job: Option<JobFacts>,
    pub unresolved_dependency: bool,
    pub job_has_active_lease: bool,
    pub parked_all_cooldown: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountFacts {
    pub account_id: String,
    pub alias: String,
    pub group: String,
    pub provider: String,
    pub enabled: bool,
    pub tombstoned: bool,
    pub weight: u32,
    pub max_concurrent_leases: u32,
    pub active_lease_count: u32,
    pub active_cooldown: bool,
    pub last_selected_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchInput {
    pub now: String,
    pub lane_capacity: u32,
    pub in_flight_leases: u32,
    pub candidates: Vec<CandidateFacts>,
    pub accounts: Vec<AccountFacts>,
    pub policy: AccountPolicy,
    pub tiebreak_seed: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchAction {
    Start {
        issue_number: u64,
        job_id: String,
        attempt_id: String,
        stage: String,
        account_id: String,
        alias: String,
        group: String,
        rank: u32,
        audit: SelectionAudit,
    },
    Skip {
        issue_number: u64,
        reason: CandidateDisposition,
    },
    NoEligibleAccount {
        issue_number: u64,
        job_id: String,
        attempt_id: String,
        stage: String,
        outcome: NoEligibleKind,
        no_selection_reason: Option<String>,
        audit: SelectionAudit,
    },
    Queued {
        issue_number: u64,
        reason: QueuedReason,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DispatchSummary {
    pub started: u32,
    pub skipped: u32,
    pub no_eligible: u32,
    pub queued: u32,
    pub lane_capacity: u32,
    pub in_flight_before: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchPlan {
    pub actions: Vec<DispatchAction>,
    pub summary: DispatchSummary,
}

pub struct LaneCapacity(u32);

impl LaneCapacity {
    pub fn from_workers(workers: &[crate::config::WorkerEntry]) -> Self {
        LaneCapacity(
            workers
                .iter()
                .filter(|w| w.enabled)
                .map(|w| w.max_lanes)
                .sum(),
        )
    }
    pub fn total(&self) -> u32 {
        self.0
    }
}

#[cfg(test)]
mod dispatch_tests {
    use super::*;

    #[test]
    fn closed_sets_pinned() {
        assert_eq!(CandidateDisposition::ALL.len(), 6);
        assert_eq!(QueuedReason::ALL.len(), 2);
        assert_eq!(NoEligibleKind::ALL.len(), 2);
        for r in CandidateDisposition::ALL {
            assert_eq!(CandidateDisposition::parse(r.as_str()), Some(*r));
        }
        for r in QueuedReason::ALL {
            assert_eq!(QueuedReason::parse(r.as_str()), Some(*r));
        }
        for r in NoEligibleKind::ALL {
            assert_eq!(NoEligibleKind::parse(r.as_str()), Some(*r));
        }
        assert_eq!(CandidateDisposition::parse("nope"), None);
    }

    #[test]
    fn lane_capacity_sums_enabled_workers_only() {
        use crate::config::{WorkerEntry, WorkerOs};
        let workers = vec![
            WorkerEntry {
                id: "w1".into(),
                host: "h".into(),
                ssh_user: "u".into(),
                os: WorkerOs::Ubuntu,
                max_lanes: 2,
                enabled: true,
            },
            WorkerEntry {
                id: "w2".into(),
                host: "h".into(),
                ssh_user: "u".into(),
                os: WorkerOs::Ubuntu,
                max_lanes: 5,
                enabled: false,
            },
            WorkerEntry {
                id: "w3".into(),
                host: "h".into(),
                ssh_user: "u".into(),
                os: WorkerOs::Ubuntu,
                max_lanes: 3,
                enabled: true,
            },
        ];
        assert_eq!(LaneCapacity::from_workers(&workers).total(), 5); // 2 + 3 (w2 disabled excluded)
    }
}
