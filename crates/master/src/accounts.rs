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
        ReleaseReason::ALL.iter().copied().find(|r| r.as_str() == s)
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
    CooldownStarted,
    CooldownCleared,
}

impl AuditEventKind {
    pub const ALL: &'static [AuditEventKind] = &[
        AuditEventKind::AccountCreated,
        AuditEventKind::AccountUpdated,
        AuditEventKind::AccountUntombstoned,
        AuditEventKind::AccountTombstoned,
        AuditEventKind::LeaseAcquired,
        AuditEventKind::LeaseReleased,
        AuditEventKind::CooldownStarted,
        AuditEventKind::CooldownCleared,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            AuditEventKind::AccountCreated => "account_created",
            AuditEventKind::AccountUpdated => "account_updated",
            AuditEventKind::AccountUntombstoned => "account_untombstoned",
            AuditEventKind::AccountTombstoned => "account_tombstoned",
            AuditEventKind::LeaseAcquired => "lease_acquired",
            AuditEventKind::LeaseReleased => "lease_released",
            AuditEventKind::CooldownStarted => "cooldown_started",
            AuditEventKind::CooldownCleared => "cooldown_cleared",
        }
    }

    pub fn parse(s: &str) -> Option<AuditEventKind> {
        AuditEventKind::ALL
            .iter()
            .copied()
            .find(|e| e.as_str() == s)
    }
}

const MAX_ID_LEN: usize = 64;
const MAX_DISPLAY_LEN: usize = 64;
const MAX_REF_LEN: usize = 256;
const MAX_DETAIL_LEN: usize = 256;

/// THE single shared credential-shape heuristic (D3/D9). Conservative
/// but real: rejects the obvious credential-shaped footguns. Not a typed
/// credential schema (deliberately out of #59 scope).
pub fn is_credential_like(s: &str) -> bool {
    if s.chars().any(|c| c.is_ascii_whitespace()) || s.contains('=') {
        return true;
    }
    let lower = s.to_ascii_lowercase();
    const PREFIXES: &[&str] = &[
        "sk-",
        "ghp_",
        "gho_",
        "github_pat_",
        "xox",
        "akia",
        "asia",
        "-----begin",
        "bearer ",
    ];
    if PREFIXES.iter().any(|p| lower.starts_with(p)) {
        return true;
    }
    if s.len() >= 32 {
        let blobish = s
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=' | '_' | '-'))
            .count();
        let has_alpha = s.chars().any(|c| c.is_ascii_alphabetic());
        let has_digit = s.chars().any(|c| c.is_ascii_digit());
        if blobish >= 32 && has_alpha && has_digit {
            return true;
        }
    }
    false
}

/// Trim, strip control chars (→ space), bound to 256, redact if the
/// result looks credential-like. The single chokepoint for every
/// free-text `detail` written to the audit (D9).
pub fn sanitize_detail(detail: Option<&str>) -> Option<String> {
    let raw = detail?;
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    let bounded: String = trimmed.chars().take(MAX_DETAIL_LEN).collect();
    // Free-text detail is legitimately multi-word; do NOT redact on the
    // bare whitespace rule (`is_credential_like` flags ANY space). Redact
    // only the unambiguous credential shapes (prefix / '=' / long-entropy
    // blob) evaluated on the whitespace-collapsed value (CRIT-1 fix).
    let collapsed: String = bounded.split_whitespace().collect::<Vec<_>>().join("");
    if is_credential_like(&collapsed) {
        return Some("[redacted]".to_string());
    }
    Some(bounded)
}

pub fn validate_account_id(id: &str) -> Result<(), String> {
    if id.is_empty() {
        return Err("account_id is empty".to_string());
    }
    if id.len() > MAX_ID_LEN {
        return Err(format!("account_id {id:?} exceeds {MAX_ID_LEN} chars"));
    }
    if is_credential_like(id) {
        return Err(format!("account_id {id:?} looks credential-like"));
    }
    let mut chars = id.chars();
    let first = chars.next().unwrap();
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(format!("account_id {id:?} must start with [a-z0-9]"));
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
    {
        return Err(format!("account_id {id:?} must match [a-z0-9][a-z0-9_-]*"));
    }
    Ok(())
}

fn validate_display(field: &str, v: &str) -> Result<(), String> {
    if v.is_empty() {
        return Err(format!("{field} is empty"));
    }
    if v.len() > MAX_DISPLAY_LEN {
        return Err(format!("{field} {v:?} exceeds {MAX_DISPLAY_LEN} chars"));
    }
    if !v.chars().all(|c| c.is_ascii_graphic() || c == ' ') {
        return Err(format!("{field} {v:?} has control/non-ascii-graphic chars"));
    }
    if v.contains('@') {
        return Err(format!("{field} {v:?} is email-shaped"));
    }
    // Display fields may contain human spaces, so do NOT apply the
    // whitespace-rejecting `is_credential_like` to the raw value —
    // evaluate it on the whitespace-collapsed value so a multi-word
    // alias is valid while a credential prefix / '=' / long-entropy blob
    // is still rejected (the locked rule; matches `sanitize_detail`).
    let collapsed: String = v.split_whitespace().collect::<Vec<_>>().join("");
    if is_credential_like(&collapsed) {
        return Err(format!("{field} {v:?} looks credential-like"));
    }
    Ok(())
}

pub fn validate_alias(alias: &str) -> Result<(), String> {
    validate_display("alias", alias)
}

pub fn validate_group(group: &str) -> Result<(), String> {
    validate_display("group", group)
}

pub fn validate_credential_ref(cref: &str) -> Result<(), String> {
    if cref.is_empty() {
        return Err("credential_ref is empty".to_string());
    }
    if cref.len() > MAX_REF_LEN {
        return Err(format!("credential_ref exceeds {MAX_REF_LEN} chars"));
    }
    if cref.contains("..") {
        return Err(format!("credential_ref {cref:?} contains '..' traversal"));
    }
    if is_credential_like(cref) {
        return Err(format!(
            "credential_ref {cref:?} looks like an inline secret; use a reference (env:NAME / file:/path / token-name)"
        ));
    }
    let safe = if let Some(name) = cref.strip_prefix("env:") {
        !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
            && name
                .chars()
                .next()
                .map(|c| c.is_ascii_uppercase() || c == '_')
                .unwrap_or(false)
    } else if let Some(path) = cref.strip_prefix("file:/") {
        !path.is_empty()
            && path
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '-'))
    } else {
        cref.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | ':' | '-'))
    };
    if !safe {
        return Err(format!(
            "credential_ref {cref:?} must match env:NAME | file:/path | a safe [A-Za-z0-9_./:-] token"
        ));
    }
    Ok(())
}

pub fn validate_weight(weight: u32) -> Result<(), String> {
    if weight == 0 {
        return Err("weight must be >= 1 (disabled is a separate state, not weight 0)".to_string());
    }
    Ok(())
}

pub fn validate_max_concurrent_leases(max: u32) -> Result<(), String> {
    if max == 0 {
        return Err("max_concurrent_leases must be >= 1".to_string());
    }
    Ok(())
}

fn first_case_insensitive_dup(values: &[String]) -> Option<String> {
    let mut seen = std::collections::HashSet::<String>::new();
    for v in values {
        let key = v.to_ascii_lowercase();
        if !seen.insert(key) {
            return Some(v.to_ascii_lowercase());
        }
    }
    None
}

pub fn find_duplicate_account_id(ids: &[String]) -> Option<String> {
    first_case_insensitive_dup(ids)
}

pub fn find_duplicate_alias(aliases: &[String]) -> Option<String> {
    first_case_insensitive_dup(aliases)
}

/// Validated, DB-ready account desired-state (the pure projection of an
/// `config::AccountEntry`). `state::sync_accounts` consumes a slice of
/// these; the mapping `snapshot_input_from_entry` re-validates so a sync
/// path that bypassed `config::validate` still cannot persist a bad row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountSnapshotInput {
    pub account_id: String,
    pub alias: String,
    pub group: String,
    pub provider: String,
    pub credential_ref: String,
    pub enabled: bool,
    pub weight: u32,
    pub max_concurrent_leases: u32,
}

/// Validate every field and project. Returns the validated input or the
/// first validation error string.
// 8 scalar params mirror the validated AccountEntry fields; accounts.rs
// is a pure leaf and must not depend on crate::config (D1), so it cannot
// take &config::AccountEntry. The arity is intrinsic, not a smell.
#[allow(clippy::too_many_arguments)]
pub fn snapshot_input_from_entry(
    account_id: &str,
    alias: &str,
    group: &str,
    provider: &str,
    credential_ref: &str,
    enabled: bool,
    weight: u32,
    max_concurrent_leases: u32,
) -> Result<AccountSnapshotInput, String> {
    validate_account_id(account_id)?;
    validate_alias(alias)?;
    validate_group(group)?;
    validate_credential_ref(credential_ref)?;
    validate_weight(weight)?;
    validate_max_concurrent_leases(max_concurrent_leases)?;
    if provider.trim().is_empty() {
        return Err("provider is empty".to_string());
    }
    Ok(AccountSnapshotInput {
        account_id: account_id.to_string(),
        alias: alias.to_string(),
        group: group.to_string(),
        provider: provider.to_string(),
        credential_ref: credential_ref.to_string(),
        enabled,
        weight,
        max_concurrent_leases,
    })
}

/// Counts returned by `state::sync_accounts` (#59 AC3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncOutcome {
    pub created: usize,
    pub updated: usize,
    pub untombstoned: usize,
    pub tombstoned: usize,
    pub unchanged: usize,
}

/// One stage-attempt lease request (#59 AC5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseRequest {
    pub job_id: String,
    pub attempt_id: String,
    pub issue_number: i64,
    pub stage: String,
    pub account_id: String,
}

/// The lease handed back on a successful acquire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcquiredLease {
    pub lease_id: String,
    pub stage_attempt_id: String,
    pub account_id: String,
    pub account_alias: String,
    pub account_group: String,
    pub acquired_at: String,
    pub expires_at: String,
}

/// Why an account cannot satisfy an acquire (closed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountUnavailableReason {
    Unknown,
    Tombstoned,
    Disabled,
}

/// Result of `state::acquire_stage_attempt_lease` (closed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeaseAcquireOutcome {
    Acquired(AcquiredLease),
    AccountUnavailable {
        account_id: String,
        reason: AccountUnavailableReason,
    },
    JobAlreadyLeased {
        existing_lease_id: String,
    },
    AccountAtCapacity {
        account_id: String,
        max: u32,
    },
}

/// Result of `state::release_lease` (closed, idempotent).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseOutcome {
    Released,
    AlreadyReleased,
    UnknownLease,
}

/// Result of `state::heartbeat_lease` (closed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeartbeatOutcome {
    Beat,
    AlreadyReleased,
    UnknownLease,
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
        assert_eq!(AuditEventKind::ALL.len(), 8);
        for e in AuditEventKind::ALL {
            assert_eq!(AuditEventKind::parse(e.as_str()), Some(*e));
        }
        assert_eq!(AuditEventKind::parse("account_exploded"), None);
    }

    #[test]
    fn is_credential_like_flags_secret_shapes() {
        // secret-prefixed
        assert!(is_credential_like("sk-ant-api03-AAAA"));
        assert!(is_credential_like("ghp_0123456789abcdef"));
        assert!(is_credential_like("github_pat_11ABCDEF"));
        assert!(is_credential_like("xoxb-1-2-abcdef"));
        assert!(is_credential_like("AKIAIOSFODNN7EXAMPLE"));
        assert!(is_credential_like("Bearer abc.def.ghi"));
        assert!(is_credential_like("-----BEGIN PRIVATE KEY-----"));
        // whitespace / '='
        assert!(is_credential_like("has space"));
        assert!(is_credential_like("KEY=value"));
        // long high-entropy-ish blob
        assert!(is_credential_like(
            "Ab1Cd2Ef3Gh4Ij5Kl6Mn7Op8Qr9St0Uv1Wx2Yz3"
        ));
        // safe references / single-token display strings are NOT cred-like
        assert!(!is_credential_like("env:CLAUDE_TOKEN"));
        assert!(!is_credential_like("file:/run/secrets/acct-a"));
        assert!(!is_credential_like("team-alpha"));
        assert!(!is_credential_like("acct-a"));
        // `is_credential_like` flags ANY whitespace by design; a human
        // alias like "Alpha Pool" is therefore credential-like to THIS
        // raw rule — `validate_display` (Step 3) deliberately evaluates
        // the WHITESPACE-COLLAPSED value so multi-word aliases are valid.
        assert!(is_credential_like("Alpha Pool"));
    }

    #[test]
    fn validate_account_id_grammar() {
        assert!(validate_account_id("acct-a").is_ok());
        assert!(validate_account_id("a1_b-c").is_ok());
        assert!(validate_account_id("").is_err()); // empty
        assert!(validate_account_id("Acct-A").is_err()); // uppercase
        assert!(validate_account_id("-lead").is_err()); // leading '-'
        assert!(validate_account_id("acct a").is_err()); // space
        assert!(
            validate_account_id("sk-ant-credential-like-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").is_err()
        );
        assert!(validate_account_id(&"a".repeat(65)).is_err()); // too long
    }

    #[test]
    fn validate_alias_and_group_are_github_safe() {
        assert!(validate_alias("Alpha Pool").is_ok());
        assert!(validate_group("team-alpha").is_ok());
        assert!(validate_alias("").is_err());
        assert!(validate_alias("has\nnewline").is_err());
        assert!(validate_alias("ops@example.com").is_err()); // email-shaped
        assert!(validate_alias(&"x".repeat(65)).is_err());
        assert!(validate_group("ghp_0123456789abcdef0123456789abcdef").is_err());
        // credential-like
    }

    #[test]
    fn validate_credential_ref_is_a_reference_not_a_secret() {
        assert!(validate_credential_ref("env:CLAUDE_TOKEN").is_ok());
        assert!(validate_credential_ref("file:/run/secrets/acct-a").is_ok());
        assert!(validate_credential_ref("vault-acct-a").is_ok());
        assert!(validate_credential_ref("").is_err());
        assert!(validate_credential_ref("sk-ant-api03-REALSECRETLOOKINGVALUE0000").is_err());
        assert!(validate_credential_ref("file:/etc/../secrets").is_err()); // traversal
        assert!(validate_credential_ref("has space").is_err());
    }

    #[test]
    fn validate_weight_and_concurrency() {
        assert!(validate_weight(1).is_ok());
        assert!(validate_weight(100).is_ok());
        assert!(validate_weight(0).is_err());
        assert!(validate_max_concurrent_leases(1).is_ok());
        assert!(validate_max_concurrent_leases(5).is_ok());
        assert!(validate_max_concurrent_leases(0).is_err());
    }

    #[test]
    fn duplicate_detection_is_case_insensitive() {
        let ids = ["acct-a".to_string(), "ACCT-A".to_string()];
        assert_eq!(find_duplicate_account_id(&ids), Some("acct-a".to_string()));
        let aliases = ["Alpha".to_string(), "alpha".to_string()];
        assert_eq!(find_duplicate_alias(&aliases), Some("alpha".to_string()));
        let uniq = ["a".to_string(), "b".to_string()];
        assert_eq!(find_duplicate_account_id(&uniq), None);
    }

    #[test]
    fn sanitize_detail_redacts_credential_like_and_bounds_length() {
        assert_eq!(sanitize_detail(None), None);
        assert_eq!(
            sanitize_detail(Some("  lease ok  ")),
            Some("lease ok".to_string())
        );
        assert_eq!(
            sanitize_detail(Some("token=ghp_0123456789abcdef")),
            Some("[redacted]".to_string())
        );
        let long = "a".repeat(400);
        assert_eq!(sanitize_detail(Some(&long)).unwrap().len(), 256);
        // control chars stripped
        assert_eq!(sanitize_detail(Some("a\tb\nc")), Some("a b c".to_string()));
    }

    #[test]
    fn snapshot_input_revalidates() {
        assert!(
            snapshot_input_from_entry("acct-a", "Alpha", "g", "claude", "env:X", true, 1, 1)
                .is_ok()
        );
        assert!(
            snapshot_input_from_entry("BAD", "Alpha", "g", "claude", "env:X", true, 1, 1).is_err()
        );
        assert!(
            snapshot_input_from_entry("acct-a", "Alpha", "g", "", "env:X", true, 1, 1).is_err()
        );
    }
}
