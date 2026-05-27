//! Phase 2b (#61) deterministic PURE account selector + selection-audit
//! vocabulary. NO I/O, no sqlite, no tokio, no provider calls. Depends
//! only on `crate::accounts::sanitize_detail`/`is_credential_like` +
//! `crate::token_classifier::bounded_master_detail` (master-authored
//! audit text — NOT the untrusted-input sanitizer, the #60 lesson).
//! Selector results are a SEPARATE vocabulary from Workpad ReasonCode /
//! WorkpadState (#61 adds none).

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

closed_enum!(ExclusionReason {
    Disabled => "disabled",
    Removed => "removed",
    ActiveCooldown => "active_cooldown",
    InvalidAuthHealth => "invalid_auth_health",
    UnsupportedProvider => "unsupported_provider",
    UnsupportedModel => "unsupported_model",
    UnsupportedStage => "unsupported_stage",
    WorkflowPolicyDenied => "workflow_policy_denied",
    LeaseCapacitySaturated => "lease_capacity_saturated",
    // Phase 2f (#151): candidate's provider is in the policy's
    // `provider_deny` list — typically the implementer's provider when
    // selecting the review-stage account.
    DeniedProvider => "denied_provider",
});

closed_enum!(NoSelectionReason {
    PolicyExcludedAll => "policy_excluded_all",
    ConfigNoAccounts => "config_no_accounts",
    AuthAllInvalid => "auth_all_invalid",
    CapacityAllSaturated => "capacity_all_saturated",
});

closed_enum!(DiversityOutcome {
    DifferentFromPriorStage => "different_from_prior_stage",
    SamePriorStageFallback => "same_prior_stage_fallback",
    NotApplicable => "not_applicable",
});

use crate::accounts::sanitize_detail;
use crate::token_classifier::bounded_master_detail;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

/// PURE selector input: a single candidate account snapshot. Holds NO
/// credentials — only routing/health/capacity facts the selector needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectorCandidate {
    pub account_id: String,
    pub alias: String,
    pub group: String,
    pub provider: String,
    pub enabled: bool,
    pub tombstoned: bool,
    pub auth_health_ok: bool,
    pub weight: u32,
    pub max_concurrent_leases: u32,
    pub active_lease_count: u32,
    pub active_cooldown: bool,
    /// empty = "no constraint advertised"
    pub supported_models: Vec<String>,
    /// RFC3339 string; None = never selected (MOST least-recently-used)
    pub last_selected_at: Option<String>,
}

/// PURE selector request context (the stage we are selecting for + the
/// prior-stage identity used for soft diversity + the deterministic
/// tiebreak seed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionContext {
    pub stage: String,
    pub requested_model: Option<String>,
    pub prior_stage_account_id: Option<String>,
    pub prior_stage_group: Option<String>,
    pub prior_stage_provider: Option<String>,
    pub policy_name: String,
    pub tiebreak_seed: String,
}

/// The PURE selector policy type. This is a SEPARATE type from the serde
/// workflow policy added in a later task. `Default` = fully permissive
/// (every allow/prefer list empty ⇒ no hard filter, no preference).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountPolicy {
    pub name: String,
    pub provider_allow: Vec<String>,
    /// Phase 2f (#151): hard deny by provider. Used by the review stage
    /// to exclude the implementer's provider so the reviewer is always
    /// from a different provider. Empty = no deny rule. Evaluated BEFORE
    /// `provider_allow` so deny wins (no soft fallback).
    pub provider_deny: Vec<String>,
    /// present for completeness; the D4 model filter uses
    /// `candidate.supported_models` vs `ctx.requested_model` (D4 rule 6).
    pub model_allow: Vec<String>,
    /// audit/forward-compat; not a D4 hard filter in #61
    pub runner_class_allow: Vec<String>,
    /// empty = all stages
    pub stage_allow: Vec<String>,
    /// empty = all groups
    pub group_allow: Vec<String>,
    /// soft preference (audit-only in #61; NOT a hard filter, NOT ranked)
    pub group_prefer: Vec<String>,
}

/// Per-account verdict recorded for every candidate in the audit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountDecision {
    Eligible { rank: u32 },
    Excluded { reason: ExclusionReason },
}

/// Full deterministic audit of one `select_account` call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionAudit {
    pub eligible_count: u32,
    pub excluded_count: u32,
    pub policy_name: String,
    pub diversity_outcome: DiversityOutcome,
    pub selected_rank: Option<u32>,
    /// (account_id, alias, group, decision) in input candidate order.
    pub per_account: Vec<(String, String, String, AccountDecision)>,
}

/// The terminal outcome of a selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionOutcome {
    Selected {
        account_id: String,
        alias: String,
        group: String,
        rank: u32,
        diversity_outcome: DiversityOutcome,
        audit: SelectionAudit,
    },
    NoEligibleAllCooldown {
        audit: SelectionAudit,
    },
    NoEligibleBlocked {
        reason: NoSelectionReason,
        audit: SelectionAudit,
    },
}

/// D4 — the FIRST matching hard-filter reason for `cand`, or `None` if it
/// survives every filter (i.e. is eligible). Order is the pinned priority.
fn first_matching_reason(
    cand: &SelectorCandidate,
    policy: &AccountPolicy,
    ctx: &SelectionContext,
) -> Option<ExclusionReason> {
    if !cand.enabled {
        return Some(ExclusionReason::Disabled);
    }
    if cand.tombstoned {
        return Some(ExclusionReason::Removed);
    }
    if cand.active_cooldown {
        return Some(ExclusionReason::ActiveCooldown);
    }
    if !cand.auth_health_ok {
        return Some(ExclusionReason::InvalidAuthHealth);
    }
    // Phase 2f (#151) AC2: a hard provider-deny is the higher-priority
    // filter than `provider_allow`. The review wrapper stamps the
    // implementer's provider into `provider_deny` so the reviewer is
    // always from a different provider (no soft diversity fallback).
    if !policy.provider_deny.is_empty()
        && policy.provider_deny.iter().any(|p| p == &cand.provider)
    {
        return Some(ExclusionReason::DeniedProvider);
    }
    if !policy.provider_allow.is_empty()
        && !policy.provider_allow.iter().any(|p| p == &cand.provider)
    {
        return Some(ExclusionReason::UnsupportedProvider);
    }
    if let Some(model) = &ctx.requested_model {
        if !cand.supported_models.is_empty() && !cand.supported_models.iter().any(|m| m == model) {
            return Some(ExclusionReason::UnsupportedModel);
        }
    }
    if !policy.stage_allow.is_empty() && !policy.stage_allow.iter().any(|s| s == &ctx.stage) {
        return Some(ExclusionReason::UnsupportedStage);
    }
    if !policy.group_allow.is_empty() && !policy.group_allow.iter().any(|g| g == &cand.group) {
        return Some(ExclusionReason::WorkflowPolicyDenied);
    }
    if cand.active_lease_count >= cand.max_concurrent_leases {
        return Some(ExclusionReason::LeaseCapacitySaturated);
    }
    None
}

/// Deterministic seeded tiebreak hash (D5 step b.4). One hasher built per
/// call; std `DefaultHasher` is deterministic for a fixed toolchain.
fn tiebreak_hash(seed: &str, account_id: &str) -> u64 {
    let mut h = DefaultHasher::new();
    Hash::hash(&(seed, account_id), &mut h);
    h.finish()
}

/// D5 step (b) — total ordering comparator over eligible candidates:
/// LRU asc (None first) → weight desc → leases asc → seeded-hash asc →
/// account_id asc (final total tiebreak).
fn weighted_lru_cmp(
    a: &SelectorCandidate,
    b: &SelectorCandidate,
    seed: &str,
) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    // 1. last_selected_at ascending; None is MOST-LRU -> sorts FIRST.
    let lru = match (&a.last_selected_at, &b.last_selected_at) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(x), Some(y)) => x.cmp(y),
    };
    if lru != Ordering::Equal {
        return lru;
    }
    // 2. higher weight first (descending).
    let w = b.weight.cmp(&a.weight);
    if w != Ordering::Equal {
        return w;
    }
    // 3. fewer active leases first (ascending).
    let l = a.active_lease_count.cmp(&b.active_lease_count);
    if l != Ordering::Equal {
        return l;
    }
    // 4. seeded deterministic hash ascending.
    let ha = tiebreak_hash(seed, &a.account_id);
    let hb = tiebreak_hash(seed, &b.account_id);
    let hc = ha.cmp(&hb);
    if hc != Ordering::Equal {
        return hc;
    }
    // final total tiebreak: account_id lexicographic ascending.
    a.account_id.cmp(&b.account_id)
}

/// PURE, TOTAL, DETERMINISTIC account selector (D4 hard filters → D5
/// soft diversity → D5 weighted-LRU). No I/O, no time, no RNG.
pub fn select_account(
    candidates: &[SelectorCandidate],
    policy: &AccountPolicy,
    ctx: &SelectionContext,
) -> SelectionOutcome {
    // Classify every candidate (input order preserved for the audit).
    let mut eligible_idx: Vec<usize> = Vec::new();
    let mut excluded_reasons: Vec<ExclusionReason> = Vec::new();
    let mut per_account: Vec<(String, String, String, AccountDecision)> =
        Vec::with_capacity(candidates.len());

    for (i, c) in candidates.iter().enumerate() {
        match first_matching_reason(c, policy, ctx) {
            Some(reason) => {
                excluded_reasons.push(reason);
                // rank filled below for eligible; excluded recorded now.
                per_account.push((
                    c.account_id.clone(),
                    c.alias.clone(),
                    c.group.clone(),
                    AccountDecision::Excluded { reason },
                ));
            }
            None => {
                eligible_idx.push(i);
                // placeholder; rank assigned after global sort.
                per_account.push((
                    c.account_id.clone(),
                    c.alias.clone(),
                    c.group.clone(),
                    AccountDecision::Eligible { rank: 0 },
                ));
            }
        }
    }

    let eligible_count = eligible_idx.len() as u32;
    let excluded_count = excluded_reasons.len() as u32;

    // ---- No eligible candidates: cooldown predicate then blocked ladder.
    if eligible_idx.is_empty() {
        // THE SINGLE PINNED ALL-COOLDOWN PREDICATE.
        let any_cooldown = excluded_reasons.contains(&ExclusionReason::ActiveCooldown);
        let all_cooldown = !excluded_reasons.is_empty()
            && excluded_reasons
                .iter()
                .all(|r| *r == ExclusionReason::ActiveCooldown);
        if any_cooldown && all_cooldown {
            let audit = SelectionAudit {
                eligible_count,
                excluded_count,
                policy_name: ctx.policy_name.clone(),
                diversity_outcome: DiversityOutcome::NotApplicable,
                selected_rank: None,
                per_account,
            };
            return SelectionOutcome::NoEligibleAllCooldown { audit };
        }

        // Deterministic blocked-reason ladder.
        let reason = if candidates.is_empty() {
            NoSelectionReason::ConfigNoAccounts
        } else if excluded_reasons.iter().all(|r| {
            matches!(
                r,
                ExclusionReason::Disabled
                    | ExclusionReason::Removed
                    | ExclusionReason::UnsupportedProvider
                    | ExclusionReason::UnsupportedModel
                    | ExclusionReason::UnsupportedStage
                    | ExclusionReason::WorkflowPolicyDenied
                    | ExclusionReason::DeniedProvider
            )
        }) {
            NoSelectionReason::PolicyExcludedAll
        } else if excluded_reasons
            .iter()
            .all(|r| *r == ExclusionReason::InvalidAuthHealth)
        {
            NoSelectionReason::AuthAllInvalid
        } else if excluded_reasons
            .iter()
            .all(|r| *r == ExclusionReason::LeaseCapacitySaturated)
        {
            NoSelectionReason::CapacityAllSaturated
        } else {
            // genuinely mixed -> deterministic catch-all.
            NoSelectionReason::PolicyExcludedAll
        };
        let audit = SelectionAudit {
            eligible_count,
            excluded_count,
            policy_name: ctx.policy_name.clone(),
            diversity_outcome: DiversityOutcome::NotApplicable,
            selected_rank: None,
            per_account,
        };
        return SelectionOutcome::NoEligibleBlocked { reason, audit };
    }

    // ---- D5: global weighted-LRU order over ALL eligible (1-based rank).
    let mut order: Vec<usize> = eligible_idx.clone();
    order.sort_by(|&x, &y| weighted_lru_cmp(&candidates[x], &candidates[y], &ctx.tiebreak_seed));
    // rank-by-index: order[k] is the candidate index with global rank k+1.
    let mut global_rank: std::collections::HashMap<usize, u32> = std::collections::HashMap::new();
    for (k, &idx) in order.iter().enumerate() {
        global_rank.insert(idx, (k as u32) + 1);
    }
    // Write ranks back into per_account (1:1 input-order vec; no map in
    // the produced output — per_account stays deterministic vec order).
    for (i, entry) in per_account.iter_mut().enumerate() {
        if let AccountDecision::Eligible { rank } = &mut entry.3 {
            *rank = *global_rank.get(&i).expect("eligible has global rank");
        }
    }

    // ---- D5 (a): soft diversity partition (best-effort, never sacrifices
    // eligibility). "prior applies" iff ANY prior_stage_* is Some.
    let prior_applies = ctx.prior_stage_account_id.is_some()
        || ctx.prior_stage_group.is_some()
        || ctx.prior_stage_provider.is_some();

    let is_different = |c: &SelectorCandidate| -> bool {
        // DIFFERENT iff, for every prior_stage_* that is Some, the
        // candidate's corresponding value != that prior value.
        let acct_ok = match &ctx.prior_stage_account_id {
            Some(p) => &c.account_id != p,
            None => true,
        };
        let group_ok = match &ctx.prior_stage_group {
            Some(p) => &c.group != p,
            None => true,
        };
        let prov_ok = match &ctx.prior_stage_provider {
            Some(p) => &c.provider != p,
            None => true,
        };
        acct_ok && group_ok && prov_ok
    };

    let (diversity_outcome, partition): (DiversityOutcome, Vec<usize>) = if !prior_applies {
        (DiversityOutcome::NotApplicable, eligible_idx.clone())
    } else {
        let different: Vec<usize> = eligible_idx
            .iter()
            .copied()
            .filter(|&i| is_different(&candidates[i]))
            .collect();
        if !different.is_empty() {
            (DiversityOutcome::DifferentFromPriorStage, different)
        } else {
            (
                DiversityOutcome::SamePriorStageFallback,
                eligible_idx.clone(),
            )
        }
    };

    // SELECTED = the candidate in the chosen partition with the smallest
    // global weighted-LRU position (i.e. smallest global rank).
    let selected_idx = *partition
        .iter()
        .min_by_key(|&&i| global_rank.get(&i).copied().expect("ranked"))
        .expect("partition non-empty (eligible non-empty)");
    let selected_rank = *global_rank.get(&selected_idx).expect("ranked");

    let sel = &candidates[selected_idx];
    let audit = SelectionAudit {
        eligible_count,
        excluded_count,
        policy_name: ctx.policy_name.clone(),
        diversity_outcome,
        selected_rank: Some(selected_rank),
        per_account,
    };
    SelectionOutcome::Selected {
        account_id: sel.account_id.clone(),
        alias: sel.alias.clone(),
        group: sel.group.clone(),
        rank: selected_rank,
        diversity_outcome,
        audit,
    }
}

/// Plain-data input for `state::record_selection` (the durable audit
/// row). Composed by the caller from a `SelectionOutcome` + job/attempt
/// context. The per-account rank/exclusion detail goes to the restricted
/// 0600 file (via `per_account_detail`), NEVER inline in a column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionRecordInput {
    pub job_id: String,
    pub attempt_id: String,
    pub stage: String,
    pub policy_name: String,
    pub eligible_count: u32,
    pub excluded_count: u32,
    pub selected_account_id: Option<String>,
    pub selected_alias: Option<String>,
    pub selected_group: Option<String>,
    pub selected_rank: Option<u32>,
    pub diversity_outcome: String, // a DiversityOutcome::as_str() value
    pub outcome_kind: String,      // "selected" | "all_cooldown" | "blocked"
    pub no_selection_reason: Option<String>, // a NoSelectionReason::as_str() when blocked
}

/// D8 — the GitHub-facing ONE-LINER. Shows only sanitized alias/group (or
/// the literal `none`), aggregate counts, sanitized policy name, and the
/// diversity outcome. NEVER interpolates a raw account_id, credential,
/// per-account internal detail, billing, or email. No `detail_ref` (that
/// is added by the DB layer in Task 6 — the pure summary omits it).
pub fn sanitize_selection_summary(
    audit: &SelectionAudit,
    selected: Option<(&str, &str)>,
) -> String {
    let sel = match selected {
        Some((alias, group)) => {
            let a = sanitize_detail(Some(alias)).unwrap_or_default();
            let g = sanitize_detail(Some(group)).unwrap_or_default();
            format!("{a}/{g}")
        }
        None => "none".to_string(),
    };
    let policy = sanitize_detail(Some(&audit.policy_name)).unwrap_or_default();
    format!(
        "selected={sel} eligible={} excluded={} policy={policy} diversity={}",
        audit.eligible_count,
        audit.excluded_count,
        audit.diversity_outcome.as_str()
    )
}

/// MASTER-authored per-account detail for the RESTRICTED 0600 file (Task
/// 6). MAY contain account_id (never reaches GitHub). Deterministic:
/// iterates `audit.per_account` in vec order; the fully composed string is
/// bounded/control-stripped via `bounded_master_detail` (NOT
/// `sanitize_detail` — the #60 lesson: its ≥32-char entropy rule would
/// `[redacted]` long structured master text).
pub fn per_account_detail(audit: &SelectionAudit) -> String {
    let mut lines: Vec<String> = Vec::with_capacity(audit.per_account.len());
    for (account_id, alias, group, decision) in &audit.per_account {
        let verdict = match decision {
            AccountDecision::Eligible { rank } => format!("eligible rank={rank}"),
            AccountDecision::Excluded { reason } => {
                format!("excluded={}", reason.as_str())
            }
        };
        lines.push(format!(
            "id={account_id} alias={alias} group={group} {verdict}"
        ));
    }
    let composed = format!(
        "policy={} eligible={} excluded={} diversity={} | {}",
        audit.policy_name,
        audit.eligible_count,
        audit.excluded_count,
        audit.diversity_outcome.as_str(),
        lines.join(" ; ")
    );
    bounded_master_detail(&composed)
}

#[cfg(test)]
mod account_selector_tests {
    use super::*;

    #[test]
    fn closed_sets_pinned() {
        assert_eq!(ExclusionReason::ALL.len(), 10);
        assert_eq!(NoSelectionReason::ALL.len(), 4);
        assert_eq!(DiversityOutcome::ALL.len(), 3);
        for r in ExclusionReason::ALL {
            assert_eq!(ExclusionReason::parse(r.as_str()), Some(*r));
        }
        for r in NoSelectionReason::ALL {
            assert_eq!(NoSelectionReason::parse(r.as_str()), Some(*r));
        }
        for r in DiversityOutcome::ALL {
            assert_eq!(DiversityOutcome::parse(r.as_str()), Some(*r));
        }
        assert_eq!(ExclusionReason::parse("nope"), None);
    }

    // ---- Task 3 test helpers --------------------------------------------

    fn cand(id: &str) -> SelectorCandidate {
        SelectorCandidate {
            account_id: id.to_string(),
            alias: format!("alias-{id}"),
            group: "g1".to_string(),
            provider: "anthropic".to_string(),
            enabled: true,
            tombstoned: false,
            auth_health_ok: true,
            weight: 1,
            max_concurrent_leases: 4,
            active_lease_count: 0,
            active_cooldown: false,
            supported_models: vec![],
            last_selected_at: None,
        }
    }

    fn ctx_basic() -> SelectionContext {
        SelectionContext {
            stage: "build".to_string(),
            requested_model: None,
            prior_stage_account_id: None,
            prior_stage_group: None,
            prior_stage_provider: None,
            policy_name: "p-default".to_string(),
            tiebreak_seed: "seed-xyz".to_string(),
        }
    }

    fn decision_for<'a>(audit: &'a SelectionAudit, id: &str) -> &'a AccountDecision {
        &audit
            .per_account
            .iter()
            .find(|(aid, _, _, _)| aid == id)
            .expect("account in per_account")
            .3
    }

    // ---- D4 hard filters: each fires + FIRST-match priority --------------

    #[test]
    fn hard_filter_each_reason_and_priority() {
        let pol = AccountPolicy {
            name: "p".to_string(),
            provider_allow: vec!["anthropic".to_string()],
            stage_allow: vec!["build".to_string()],
            group_allow: vec!["g1".to_string()],
            ..Default::default()
        };
        let ctx = SelectionContext {
            requested_model: Some("opus".to_string()),
            ..ctx_basic()
        };

        // priority: disabled+cooldown -> Disabled (rule 1 beats rule 3)
        let mut c_disabled = cand("a-dis");
        c_disabled.enabled = false;
        c_disabled.active_cooldown = true;

        let mut c_tomb = cand("a-tomb");
        c_tomb.tombstoned = true;
        c_tomb.active_cooldown = true; // rule 2 beats rule 3

        let mut c_cool = cand("a-cool");
        c_cool.active_cooldown = true;
        c_cool.auth_health_ok = false; // rule 3 beats rule 4

        let mut c_auth = cand("a-auth");
        c_auth.auth_health_ok = false;

        let mut c_prov = cand("a-prov");
        c_prov.provider = "openai".to_string(); // rule 5

        let mut c_model = cand("a-model");
        c_model.supported_models = vec!["sonnet".to_string()]; // rule 6 (no opus)

        let mut c_group = cand("a-group");
        c_group.group = "g9".to_string(); // rule 8

        let mut c_cap = cand("a-cap");
        c_cap.active_lease_count = 4;
        c_cap.max_concurrent_leases = 4; // rule 9

        let cands = vec![
            c_disabled, c_tomb, c_cool, c_auth, c_prov, c_model, c_group, c_cap,
        ];
        let out = select_account(&cands, &pol, &ctx);
        let audit = match &out {
            SelectionOutcome::NoEligibleBlocked { audit, .. } => audit,
            other => panic!("expected blocked, got {other:?}"),
        };
        assert_eq!(
            *decision_for(audit, "a-dis"),
            AccountDecision::Excluded {
                reason: ExclusionReason::Disabled
            }
        );
        assert_eq!(
            *decision_for(audit, "a-tomb"),
            AccountDecision::Excluded {
                reason: ExclusionReason::Removed
            }
        );
        assert_eq!(
            *decision_for(audit, "a-cool"),
            AccountDecision::Excluded {
                reason: ExclusionReason::ActiveCooldown
            }
        );
        assert_eq!(
            *decision_for(audit, "a-auth"),
            AccountDecision::Excluded {
                reason: ExclusionReason::InvalidAuthHealth
            }
        );
        assert_eq!(
            *decision_for(audit, "a-prov"),
            AccountDecision::Excluded {
                reason: ExclusionReason::UnsupportedProvider
            }
        );
        assert_eq!(
            *decision_for(audit, "a-model"),
            AccountDecision::Excluded {
                reason: ExclusionReason::UnsupportedModel
            }
        );
        assert_eq!(
            *decision_for(audit, "a-group"),
            AccountDecision::Excluded {
                reason: ExclusionReason::WorkflowPolicyDenied
            }
        );
        assert_eq!(
            *decision_for(audit, "a-cap"),
            AccountDecision::Excluded {
                reason: ExclusionReason::LeaseCapacitySaturated
            }
        );
        assert_eq!(audit.eligible_count, 0);
        assert_eq!(audit.excluded_count, 8);
    }

    #[test]
    fn hard_filter_unsupported_stage_fires() {
        let pol = AccountPolicy {
            stage_allow: vec!["test".to_string()],
            ..Default::default()
        };
        let ctx = ctx_basic(); // stage = "build", not in allow
        let out = select_account(&[cand("only")], &pol, &ctx);
        let audit = match &out {
            SelectionOutcome::NoEligibleBlocked { audit, .. } => audit,
            other => panic!("expected blocked, got {other:?}"),
        };
        assert_eq!(
            *decision_for(audit, "only"),
            AccountDecision::Excluded {
                reason: ExclusionReason::UnsupportedStage
            }
        );
    }

    // ---- eligibility beats diversity ------------------------------------

    #[test]
    fn eligibility_beats_diversity() {
        // prior applies; the only ELIGIBLE account is "same as prior".
        // A "different" account exists but is excluded (disabled).
        let mut same = cand("same-acct");
        same.group = "gP".to_string();
        same.provider = "anthropic".to_string();

        let mut different = cand("diff-acct");
        different.group = "gX".to_string();
        different.provider = "openai".to_string();
        different.enabled = false; // excluded -> not eligible

        let ctx = SelectionContext {
            prior_stage_account_id: Some("same-acct".to_string()),
            prior_stage_group: Some("gP".to_string()),
            prior_stage_provider: Some("anthropic".to_string()),
            ..ctx_basic()
        };
        let out = select_account(&[same, different], &AccountPolicy::default(), &ctx);
        match out {
            SelectionOutcome::Selected {
                account_id,
                diversity_outcome,
                ..
            } => {
                assert_eq!(account_id, "same-acct");
                assert_eq!(diversity_outcome, DiversityOutcome::SamePriorStageFallback);
            }
            other => panic!("expected Selected same-acct, got {other:?}"),
        }
    }

    // ---- deterministic weighted-LRU -------------------------------------

    #[test]
    fn weighted_lru_order_and_determinism() {
        // c-never: never selected (None) -> MOST LRU -> rank 1
        let mut c_never = cand("c-never");
        c_never.weight = 1;
        c_never.last_selected_at = None;

        let mut c_old = cand("c-old");
        c_old.last_selected_at = Some("2025-01-01T00:00:00Z".to_string());
        c_old.weight = 5;

        let mut c_new = cand("c-new");
        c_new.last_selected_at = Some("2025-12-31T00:00:00Z".to_string());
        c_new.weight = 9;

        let cands = vec![c_new.clone(), c_old.clone(), c_never.clone()];
        let ctx = ctx_basic();
        let out1 = select_account(&cands, &AccountPolicy::default(), &ctx);
        let out2 = select_account(&cands, &AccountPolicy::default(), &ctx);
        assert_eq!(out1, out2, "selector must be deterministic");

        match &out1 {
            SelectionOutcome::Selected {
                account_id, rank, ..
            } => {
                assert_eq!(account_id, "c-never");
                assert_eq!(*rank, 1);
            }
            other => panic!("expected Selected c-never, got {other:?}"),
        }
        let audit = match &out1 {
            SelectionOutcome::Selected { audit, .. } => audit,
            _ => unreachable!(),
        };
        // ranks 1..=3 unique across the 3 eligible
        let mut ranks: Vec<u32> = audit
            .per_account
            .iter()
            .map(|(_, _, _, d)| match d {
                AccountDecision::Eligible { rank } => *rank,
                _ => panic!("all eligible"),
            })
            .collect();
        ranks.sort_unstable();
        assert_eq!(ranks, vec![1, 2, 3]);
        // c-never rank1; tie on next (both Some) -> c-old (older) before c-new
        assert_eq!(
            *decision_for(audit, "c-never"),
            AccountDecision::Eligible { rank: 1 }
        );
        assert_eq!(
            *decision_for(audit, "c-old"),
            AccountDecision::Eligible { rank: 2 }
        );
        assert_eq!(
            *decision_for(audit, "c-new"),
            AccountDecision::Eligible { rank: 3 }
        );
    }

    #[test]
    fn weighted_lru_weight_then_leases_then_seed() {
        // All never-selected (None) -> tie on LRU; then weight desc.
        let mut hi = cand("w-hi");
        hi.weight = 10;
        let mut lo = cand("w-lo");
        lo.weight = 2;
        // same weight pair to exercise lease tiebreak
        let mut le_few = cand("le-few");
        le_few.weight = 2;
        le_few.active_lease_count = 0;
        let mut le_many = cand("le-many");
        le_many.weight = 2;
        le_many.active_lease_count = 3;

        let cands = vec![lo, le_many, le_few, hi];
        let ctx = ctx_basic();
        let out = select_account(&cands, &AccountPolicy::default(), &ctx);
        match out {
            SelectionOutcome::Selected { account_id, .. } => {
                assert_eq!(account_id, "w-hi"); // highest weight wins
            }
            other => panic!("expected Selected w-hi, got {other:?}"),
        }
    }

    // ---- NoEligibleAllCooldown vs mixed ---------------------------------

    #[test]
    fn all_cooldown_outcome() {
        let mut a = cand("a");
        a.active_cooldown = true;
        let mut b = cand("b");
        b.active_cooldown = true;
        let out = select_account(&[a, b], &AccountPolicy::default(), &ctx_basic());
        match out {
            SelectionOutcome::NoEligibleAllCooldown { .. } => {}
            other => panic!("expected NoEligibleAllCooldown, got {other:?}"),
        }
    }

    #[test]
    fn mixed_cooldown_and_disabled_is_blocked_policy_excluded() {
        let mut a = cand("a");
        a.active_cooldown = true;
        let mut b = cand("b");
        b.enabled = false;
        let out = select_account(&[a, b], &AccountPolicy::default(), &ctx_basic());
        match out {
            SelectionOutcome::NoEligibleBlocked { reason, .. } => {
                assert_eq!(reason, NoSelectionReason::PolicyExcludedAll);
            }
            other => panic!("expected NoEligibleBlocked PolicyExcludedAll, got {other:?}"),
        }
    }

    // ---- NoEligibleBlocked reasons --------------------------------------

    #[test]
    fn blocked_config_no_accounts() {
        let out = select_account(&[], &AccountPolicy::default(), &ctx_basic());
        match out {
            SelectionOutcome::NoEligibleBlocked { reason, audit } => {
                assert_eq!(reason, NoSelectionReason::ConfigNoAccounts);
                assert_eq!(audit.eligible_count, 0);
                assert_eq!(audit.excluded_count, 0);
            }
            other => panic!("expected blocked ConfigNoAccounts, got {other:?}"),
        }
    }

    #[test]
    fn blocked_policy_excluded_all_disabled() {
        let mut a = cand("a");
        a.enabled = false;
        let mut b = cand("b");
        b.enabled = false;
        let out = select_account(&[a, b], &AccountPolicy::default(), &ctx_basic());
        match out {
            SelectionOutcome::NoEligibleBlocked { reason, .. } => {
                assert_eq!(reason, NoSelectionReason::PolicyExcludedAll);
            }
            other => panic!("expected blocked PolicyExcludedAll, got {other:?}"),
        }
    }

    #[test]
    fn blocked_auth_all_invalid() {
        let mut a = cand("a");
        a.auth_health_ok = false;
        let mut b = cand("b");
        b.auth_health_ok = false;
        let out = select_account(&[a, b], &AccountPolicy::default(), &ctx_basic());
        match out {
            SelectionOutcome::NoEligibleBlocked { reason, .. } => {
                assert_eq!(reason, NoSelectionReason::AuthAllInvalid);
            }
            other => panic!("expected blocked AuthAllInvalid, got {other:?}"),
        }
    }

    #[test]
    fn blocked_capacity_all_saturated() {
        let mut a = cand("a");
        a.active_lease_count = 4;
        a.max_concurrent_leases = 4;
        let mut b = cand("b");
        b.active_lease_count = 7;
        b.max_concurrent_leases = 2;
        let out = select_account(&[a, b], &AccountPolicy::default(), &ctx_basic());
        match out {
            SelectionOutcome::NoEligibleBlocked { reason, .. } => {
                assert_eq!(reason, NoSelectionReason::CapacityAllSaturated);
            }
            other => panic!("expected blocked CapacityAllSaturated, got {other:?}"),
        }
    }

    // ---- DiversityOutcome variants --------------------------------------

    #[test]
    fn diversity_different_from_prior_stage() {
        let mut prior_like = cand("acct-prior");
        prior_like.group = "gP".to_string();
        prior_like.provider = "anthropic".to_string();
        let mut other = cand("acct-other");
        other.group = "gO".to_string();
        other.provider = "openai".to_string();

        let ctx = SelectionContext {
            prior_stage_account_id: Some("acct-prior".to_string()),
            prior_stage_group: Some("gP".to_string()),
            prior_stage_provider: Some("anthropic".to_string()),
            ..ctx_basic()
        };
        let out = select_account(&[prior_like, other], &AccountPolicy::default(), &ctx);
        match out {
            SelectionOutcome::Selected {
                account_id,
                diversity_outcome,
                ..
            } => {
                assert_eq!(account_id, "acct-other");
                assert_eq!(diversity_outcome, DiversityOutcome::DifferentFromPriorStage);
            }
            other => panic!("expected Selected acct-other, got {other:?}"),
        }
    }

    #[test]
    fn diversity_same_prior_stage_fallback() {
        // only eligible candidate matches prior in all dims -> SAME fallback
        let mut only = cand("acct-prior");
        only.group = "gP".to_string();
        only.provider = "anthropic".to_string();
        let ctx = SelectionContext {
            prior_stage_account_id: Some("acct-prior".to_string()),
            prior_stage_group: Some("gP".to_string()),
            prior_stage_provider: Some("anthropic".to_string()),
            ..ctx_basic()
        };
        let out = select_account(&[only], &AccountPolicy::default(), &ctx);
        match out {
            SelectionOutcome::Selected {
                account_id,
                diversity_outcome,
                ..
            } => {
                assert_eq!(account_id, "acct-prior");
                assert_eq!(diversity_outcome, DiversityOutcome::SamePriorStageFallback);
            }
            other => panic!("expected Selected acct-prior, got {other:?}"),
        }
    }

    #[test]
    fn diversity_not_applicable_no_prior() {
        let out = select_account(&[cand("solo")], &AccountPolicy::default(), &ctx_basic());
        match out {
            SelectionOutcome::Selected {
                diversity_outcome, ..
            } => {
                assert_eq!(diversity_outcome, DiversityOutcome::NotApplicable);
            }
            other => panic!("expected Selected NotApplicable, got {other:?}"),
        }
    }

    // ---- sanitize_selection_summary -------------------------------------

    #[test]
    fn summary_redacts_and_includes_aggregates() {
        let mut planted = cand("SECRETACCTID");
        planted.alias = "team-alpha".to_string();
        planted.group = "grp-prod".to_string();
        let out = select_account(&[planted], &AccountPolicy::default(), &ctx_basic());
        let audit = match &out {
            SelectionOutcome::Selected { audit, .. } => audit,
            other => panic!("expected Selected, got {other:?}"),
        };
        let s = sanitize_selection_summary(audit, Some(("team-alpha", "grp-prod")));
        assert!(!s.contains('\n'), "must be single-line: {s}");
        assert!(s.contains("team-alpha"), "alias missing: {s}");
        assert!(s.contains("grp-prod"), "group missing: {s}");
        assert!(s.contains("eligible=1"), "eligible count missing: {s}");
        assert!(s.contains("excluded=0"), "excluded count missing: {s}");
        assert!(s.contains("p-default"), "policy_name missing: {s}");
        assert!(
            s.contains(DiversityOutcome::NotApplicable.as_str()),
            "diversity missing: {s}"
        );
        assert!(!s.contains("SECRETACCTID"), "raw account_id leaked: {s}");
        // credential-like alias is redacted
        let s2 = sanitize_selection_summary(
            audit,
            Some(("sk-ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789", "grp")),
        );
        assert!(
            !s2.contains("sk-ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"),
            "credential alias leaked: {s2}"
        );
        // None -> selected=none
        let s3 = sanitize_selection_summary(audit, None);
        assert!(s3.contains("none"), "expected none marker: {s3}");
    }

    #[test]
    fn per_account_detail_is_deterministic_and_master_authored() {
        let mut a = cand("acct-1");
        a.alias = "al1".to_string();
        let mut b = cand("acct-2");
        b.enabled = false;
        let out = select_account(&[a, b], &AccountPolicy::default(), &ctx_basic());
        let audit = match &out {
            SelectionOutcome::Selected { audit, .. } => audit,
            other => panic!("expected Selected, got {other:?}"),
        };
        let d1 = per_account_detail(audit);
        let d2 = per_account_detail(audit);
        assert_eq!(d1, d2, "per_account_detail must be deterministic");
        assert!(
            d1.contains("acct-1"),
            "restricted file may contain id: {d1}"
        );
        assert!(d1.contains("acct-2"), "{d1}");
        assert!(d1.len() <= 256, "bounded to 256: len={}", d1.len());
    }

    // ---- Phase 2f (#151) provider_deny hard filter ---------------------

    fn base_candidate(id: &str, provider: &str) -> SelectorCandidate {
        SelectorCandidate {
            account_id: id.to_string(),
            alias: format!("alias-{id}"),
            group: "g1".to_string(),
            provider: provider.to_string(),
            enabled: true,
            tombstoned: false,
            auth_health_ok: true,
            weight: 1,
            max_concurrent_leases: 4,
            active_lease_count: 0,
            active_cooldown: false,
            supported_models: vec![],
            last_selected_at: None,
        }
    }

    fn base_ctx() -> SelectionContext {
        ctx_basic()
    }

    #[test]
    fn provider_deny_excludes_matching_provider() {
        let policy = AccountPolicy {
            name: "review".into(),
            provider_deny: vec!["claude".to_string()],
            ..Default::default()
        };
        let cand = base_candidate("acct-1", "claude");
        let ctx = base_ctx();
        let reason = first_matching_reason(&cand, &policy, &ctx);
        assert_eq!(reason, Some(ExclusionReason::DeniedProvider));
    }

    #[test]
    fn provider_deny_passes_through_different_provider() {
        let policy = AccountPolicy {
            name: "review".into(),
            provider_deny: vec!["claude".to_string()],
            ..Default::default()
        };
        let cand = base_candidate("acct-2", "codex");
        let ctx = base_ctx();
        let reason = first_matching_reason(&cand, &policy, &ctx);
        assert_eq!(reason, None);
    }

    #[test]
    fn provider_deny_evaluated_before_provider_allow() {
        // A candidate on the deny list MUST be excluded even when also in
        // the allow list — deny is the harder filter, matching the AC2
        // 'no soft diversity fallback' requirement.
        let policy = AccountPolicy {
            name: "review".into(),
            provider_allow: vec!["claude".to_string(), "codex".to_string()],
            provider_deny: vec!["claude".to_string()],
            ..Default::default()
        };
        let cand = base_candidate("acct-1", "claude");
        let ctx = base_ctx();
        let reason = first_matching_reason(&cand, &policy, &ctx);
        assert_eq!(reason, Some(ExclusionReason::DeniedProvider));
    }
}
