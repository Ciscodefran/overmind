//! Phase 2b (#59) account-inventory + stage-attempt-lease domain.
//!
//! PURE leaf module: NO I/O, no sqlite, no tokio. It owns the closed
//! enums, the row/domain structs, the single shared sanitization
//! chokepoints, and the pure config→snapshot mapping. `config::validate`
//! and `state::sync_accounts` both call the validators here so the rule
//! lives once.
//!
//! Phase-2a `jobs.account` is NOT the canonical account reference for
//! Phase 2b — `stage_attempts` + `account_leases` + `account_audit_events`
//! are the 2b audit source of truth (#59 builds the substrate; wiring it
//! into dispatch is #62). Nothing here renders to GitHub; only the
//! sanitized `alias`/`group` snapshots are display values.

use serde::{Deserialize, Serialize};

/// Why an [`AccountLease`] was released. Closed set (#59 AC7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseReason {
    Completed,
    Failed,
    TokenExhausted,
    Superseded,
    Expired,
    OperatorReleased,
    Cancelled,
}

impl ReleaseReason {
    pub const ALL: &'static [ReleaseReason] = &[
        ReleaseReason::Completed,
        ReleaseReason::Failed,
        ReleaseReason::TokenExhausted,
        ReleaseReason::Superseded,
        ReleaseReason::Expired,
        ReleaseReason::OperatorReleased,
        ReleaseReason::Cancelled,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            ReleaseReason::Completed => "completed",
            ReleaseReason::Failed => "failed",
            ReleaseReason::TokenExhausted => "token_exhausted",
            ReleaseReason::Superseded => "superseded",
            ReleaseReason::Expired => "expired",
            ReleaseReason::OperatorReleased => "operator_released",
            ReleaseReason::Cancelled => "cancelled",
        }
    }

    /// Total parse — `None` on any unknown string (never panics).
    pub fn parse(s: &str) -> Option<ReleaseReason> {
        ReleaseReason::ALL
            .iter()
            .copied()
            .find(|r| r.as_str() == s)
    }
}

/// Who caused an [`AccountAuditEvent`]. Closed set (#59 AC7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditActorKind {
    Master,
    Operator,
    System,
}

impl AuditActorKind {
    pub const ALL: &'static [AuditActorKind] = &[
        AuditActorKind::Master,
        AuditActorKind::Operator,
        AuditActorKind::System,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            AuditActorKind::Master => "master",
            AuditActorKind::Operator => "operator",
            AuditActorKind::System => "system",
        }
    }

    pub fn parse(s: &str) -> Option<AuditActorKind> {
        AuditActorKind::ALL
            .iter()
            .copied()
            .find(|a| a.as_str() == s)
    }
}

/// What kind of account/lease lifecycle event. Closed set (#59 AC7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditEventKind {
    AccountCreated,
    AccountUpdated,
    AccountUntombstoned,
    AccountTombstoned,
    LeaseAcquired,
    LeaseReleased,
}

impl AuditEventKind {
    pub const ALL: &'static [AuditEventKind] = &[
        AuditEventKind::AccountCreated,
        AuditEventKind::AccountUpdated,
        AuditEventKind::AccountUntombstoned,
        AuditEventKind::AccountTombstoned,
        AuditEventKind::LeaseAcquired,
        AuditEventKind::LeaseReleased,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            AuditEventKind::AccountCreated => "account_created",
            AuditEventKind::AccountUpdated => "account_updated",
            AuditEventKind::AccountUntombstoned => "account_untombstoned",
            AuditEventKind::AccountTombstoned => "account_tombstoned",
            AuditEventKind::LeaseAcquired => "lease_acquired",
            AuditEventKind::LeaseReleased => "lease_released",
        }
    }

    pub fn parse(s: &str) -> Option<AuditEventKind> {
        AuditEventKind::ALL
            .iter()
            .copied()
            .find(|e| e.as_str() == s)
    }
}

#[cfg(test)]
mod accounts_tests {
    use super::*;

    #[test]
    fn release_reason_closed_set_pinned() {
        assert_eq!(ReleaseReason::ALL.len(), 7);
        for r in ReleaseReason::ALL {
            assert_eq!(ReleaseReason::parse(r.as_str()), Some(*r));
        }
        assert_eq!(ReleaseReason::parse("not_a_reason"), None);
    }

    #[test]
    fn audit_actor_kind_closed_set_pinned() {
        assert_eq!(AuditActorKind::ALL.len(), 3);
        for a in AuditActorKind::ALL {
            assert_eq!(AuditActorKind::parse(a.as_str()), Some(*a));
        }
        assert_eq!(AuditActorKind::parse("intern"), None);
    }

    #[test]
    fn audit_event_kind_closed_set_pinned() {
        assert_eq!(AuditEventKind::ALL.len(), 6);
        for e in AuditEventKind::ALL {
            assert_eq!(AuditEventKind::parse(e.as_str()), Some(*e));
        }
        assert_eq!(AuditEventKind::parse("account_exploded"), None);
    }
}
