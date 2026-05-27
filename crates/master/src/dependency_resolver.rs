//! Pure dependency resolution + label decisions (#143). No I/O.
use crate::dependency_parser::{
    DepBlock, DependencyRef, LABEL_ATTENTION, LABEL_BLOCKED, LABEL_READY,
};
use std::collections::BTreeMap;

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

/// Resolve every issue in the bounded set. Pure: deterministic in input.
/// `facts` is the full reconciliation set; refs resolve within it only.
pub fn resolve_all(facts: &[IssueFacts]) -> Vec<LabelDecision> {
    let by_num: BTreeMap<u64, &IssueFacts> = facts.iter().map(|f| (f.number, f)).collect();
    let cycle_members = detect_cycles(facts, &by_num);

    let mut out = Vec::with_capacity(facts.len());
    for f in facts {
        let status = classify(f, &by_num, &cycle_members);
        out.push(LabelDecision {
            issue: f.number,
            desired: status.desired_label(),
            status,
        });
    }
    out
}

fn classify(
    f: &IssueFacts,
    by_num: &BTreeMap<u64, &IssueFacts>,
    cycle_members: &std::collections::BTreeSet<u64>,
) -> DependencyStatus {
    if !f.is_afk_slice {
        return DependencyStatus::NotAfk;
    }
    if cycle_members.contains(&f.number) {
        return DependencyStatus::Attention(AttentionReason::Cycle);
    }
    let edges = match &f.block {
        None => return DependencyStatus::Attention(AttentionReason::UnreadableRef),
        Some(DepBlock::Root) => return DependencyStatus::Ready,
        Some(DepBlock::Edges(e)) => e,
    };
    if edges
        .iter()
        .any(|e| e.repo.is_none() && e.number == f.number)
    {
        return DependencyStatus::Attention(AttentionReason::SelfDependency);
    }
    {
        let mut seen = std::collections::BTreeSet::new();
        for e in edges {
            if !seen.insert((&e.repo, e.number)) {
                return DependencyStatus::Attention(AttentionReason::DuplicateRefs);
            }
        }
    }
    let mut all_resolved = true;
    for e in edges {
        match blocker_state(e, by_num, cycle_members) {
            BlockerState::Resolved => {}
            BlockerState::OpenBlocked => all_resolved = false,
            BlockerState::Attention(r) => return DependencyStatus::Attention(r),
        }
    }
    if all_resolved {
        DependencyStatus::Resolved
    } else {
        DependencyStatus::Blocked
    }
}

enum BlockerState {
    Resolved,
    OpenBlocked,
    Attention(AttentionReason),
}

fn blocker_state(
    e: &DependencyRef,
    by_num: &BTreeMap<u64, &IssueFacts>,
    cycle_members: &std::collections::BTreeSet<u64>,
) -> BlockerState {
    // Cross-repo refs are conservative in v1: the #144 adapter only
    // populates same-repo facts, so a cross-repo ref is untrusted.
    if e.repo.is_some() {
        return BlockerState::Attention(AttentionReason::UntrustedUpstream);
    }
    let Some(up) = by_num.get(&e.number) else {
        return BlockerState::Attention(AttentionReason::MissingRef);
    };
    if cycle_members.contains(&e.number) {
        return BlockerState::Attention(AttentionReason::UntrustedUpstream);
    }
    if up.open {
        return BlockerState::OpenBlocked;
    }
    match up.closed_reason.as_deref() {
        Some("completed") => BlockerState::Resolved,
        Some("not_planned") => BlockerState::Attention(AttentionReason::NotPlannedBlocker),
        Some("duplicate") => duplicate_target_state(up, by_num),
        _ => BlockerState::Attention(AttentionReason::UnreadableRef),
    }
}

/// v1: resolves ONE duplicate hop only; a duplicate-of-a-duplicate is treated as AmbiguousDuplicate.
fn duplicate_target_state(up: &IssueFacts, by_num: &BTreeMap<u64, &IssueFacts>) -> BlockerState {
    match up.duplicate_of.as_slice() {
        [single] if single.repo.is_none() => match by_num.get(&single.number) {
            None => BlockerState::Attention(AttentionReason::AmbiguousDuplicate),
            Some(t) if t.open => BlockerState::OpenBlocked,
            Some(t) if t.closed_reason.as_deref() == Some("completed") => BlockerState::Resolved,
            Some(_) => BlockerState::Attention(AttentionReason::AmbiguousDuplicate),
        },
        _ => BlockerState::Attention(AttentionReason::AmbiguousDuplicate),
    }
}

fn detect_cycles(
    facts: &[IssueFacts],
    by_num: &BTreeMap<u64, &IssueFacts>,
) -> std::collections::BTreeSet<u64> {
    use std::collections::BTreeSet;
    fn reaches_self(
        start: u64,
        cur: u64,
        by_num: &BTreeMap<u64, &IssueFacts>,
        seen: &mut BTreeSet<u64>,
    ) -> bool {
        let Some(f) = by_num.get(&cur) else {
            return false;
        };
        let Some(DepBlock::Edges(edges)) = &f.block else {
            return false;
        };
        for e in edges {
            if e.repo.is_some() {
                continue;
            }
            if e.number == start && cur != start {
                return true;
            }
            if seen.insert(e.number) && reaches_self(start, e.number, by_num, seen) {
                return true;
            }
        }
        false
    }
    let mut members = BTreeSet::new();
    for f in facts {
        let mut seen = BTreeSet::new();
        if reaches_self(f.number, f.number, by_num, &mut seen) {
            members.insert(f.number);
        }
    }
    members
}

#[cfg(test)]
mod reason_tests {
    use super::*;
    #[test]
    fn all_reason_codes_unique() {
        let all = [
            AttentionReason::NotPlannedBlocker,
            AttentionReason::MissingRef,
            AttentionReason::UnreadableRef,
            AttentionReason::DuplicateRefs,
            AttentionReason::SelfDependency,
            AttentionReason::Cycle,
            AttentionReason::AmbiguousDuplicate,
            AttentionReason::UntrustedUpstream,
        ];
        let mut codes: Vec<&str> = all.iter().map(|r| r.code()).collect();
        codes.sort();
        let n = codes.len();
        codes.dedup();
        assert_eq!(codes.len(), n, "reason codes must be unique");
    }
}
