//! Pure dependency resolution + label decisions (#143). No I/O.
use std::collections::BTreeMap;
use crate::dependency_parser::{DepBlock, DependencyRef, LABEL_AFK_SLICE, LABEL_ATTENTION, LABEL_BLOCKED, LABEL_READY};

/// Persisted facts about one GitHub issue, gathered by the #144 adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueFacts {
    pub number: u64,
    pub is_afk_slice: bool,
    pub labels: Vec<String>,
    pub open: bool,
    /// Closure reason when closed: `completed` / `not_planned` / `duplicate`.
    pub closed_reason: Option<String>,
    /// For a closed-as-duplicate issue: the readable duplicate target(s).
    pub duplicate_of: Vec<DependencyRef>,
    /// Parse outcome of this issue's own `## Blocked by`. `None` = unreadable body.
    pub block: Option<DepBlock>,
}

/// Computed dependency status for one issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DependencyStatus {
    Ready,
    Blocked,
    Resolved,
    Attention(AttentionReason),
    /// Not an afk-slice: never promoted by inference.
    NotAfk,
}

/// Closed reason an issue needs operator attention.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttentionReason {
    NotPlannedBlocker,
    MissingRef,
    UnreadableRef,
    DuplicateRefs,
    SelfDependency,
    Cycle,
    AmbiguousDuplicate,
    UntrustedUpstream,
}

impl AttentionReason {
    pub fn code(&self) -> &'static str {
        match self {
            AttentionReason::NotPlannedBlocker => "not_planned_blocker",
            AttentionReason::MissingRef => "missing_ref",
            AttentionReason::UnreadableRef => "unreadable_ref",
            AttentionReason::DuplicateRefs => "duplicate_refs",
            AttentionReason::SelfDependency => "self_dependency",
            AttentionReason::Cycle => "cycle",
            AttentionReason::AmbiguousDuplicate => "ambiguous_duplicate",
            AttentionReason::UntrustedUpstream => "untrusted_upstream",
        }
    }
}

/// The desired dependency-owned label for an issue (exactly one, or none).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelDecision {
    pub issue: u64,
    /// The one owned label to ensure present; `None` ⇒ ensure none of the 3 present.
    pub desired: Option<&'static str>,
    pub status: DependencyStatus,
}

impl DependencyStatus {
    /// Map a status to its desired owned label. A `Resolved` (all blockers
    /// completed) afk-slice is promotable, so it maps to ready-for-agent.
    pub fn desired_label(&self) -> Option<&'static str> {
        match self {
            DependencyStatus::Ready => Some(LABEL_READY),
            DependencyStatus::Blocked => Some(LABEL_BLOCKED),
            DependencyStatus::Resolved => Some(LABEL_READY),
            DependencyStatus::Attention(_) => Some(LABEL_ATTENTION),
            DependencyStatus::NotAfk => None,
        }
    }
}
