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

#[cfg(test)]
mod account_selector_tests {
    use super::*;

    #[test]
    fn closed_sets_pinned() {
        assert_eq!(ExclusionReason::ALL.len(), 9);
        assert_eq!(NoSelectionReason::ALL.len(), 4);
        assert_eq!(DiversityOutcome::ALL.len(), 3);
        for r in ExclusionReason::ALL { assert_eq!(ExclusionReason::parse(r.as_str()), Some(*r)); }
        for r in NoSelectionReason::ALL { assert_eq!(NoSelectionReason::parse(r.as_str()), Some(*r)); }
        for r in DiversityOutcome::ALL { assert_eq!(DiversityOutcome::parse(r.as_str()), Some(*r)); }
        assert_eq!(ExclusionReason::parse("nope"), None);
    }
}
