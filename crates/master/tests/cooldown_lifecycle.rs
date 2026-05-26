//! Issue 60 (Task 7) — cooldown DB ops integration tests over a real
//! temp StateStore (the #59 `lease_lifecycle.rs` shape).
//!
//! Covers: `record_cooldown` (row + restricted evidence file 0600 + audit);
//! raw evidence NEVER in any DB column or summary; `active_cooldown_for`
//! lazy eligibility (active / expired / cleared); `clear_cooldown`
//! idempotent + audit; reset-hint clamp evidence persisted; AC8 compat.

use overmind::accounts::{AccountSnapshotInput, AuditActorKind};
use overmind::state::StateStore;
use overmind::token_classifier::{
    resolve_cooldown_until, sanitize_cooldown_summary, Classification, ClassificationSource,
    ClassifierReason, Confidence, CooldownClearOutcome, CooldownPolicy, CooldownRecordInput,
    ResetHint,
};

fn tmp_url() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("state.db");
    let url = format!("sqlite://{}", path.display());
    (dir, url)
}

fn acct(id: &str) -> AccountSnapshotInput {
    AccountSnapshotInput {
        account_id: id.to_string(),
        alias: "Alpha Pool".to_string(),
        group: "team-alpha".to_string(),
        provider: "claude".to_string(),
        credential_ref: "env:CLAUDE_TOKEN".to_string(),
        enabled: true,
        weight: 1,
        max_concurrent_leases: 1,
    }
}

fn cooldown_input(account_id: &str, started_at: &str, until: &str) -> CooldownRecordInput {
    CooldownRecordInput {
        account_id: account_id.to_string(),
        provider: "claude".to_string(),
        classifier_reason: "rate_limited".to_string(),
        confidence: "high".to_string(),
        source: "http_status".to_string(),
        stage_attempt_id: None,
        cooldown_started_at: started_at.to_string(),
        cooldown_until: until.to_string(),
        clamp_evidence: None,
    }
}

/// record_cooldown inserts a row, writes restricted evidence file (mode 0600
/// under <db-dir>/restricted/), and appends a cooldown_started audit event.
/// Raw evidence string does NOT appear in any account_cooldowns column or in
/// sanitize_cooldown_summary output.
#[tokio::test]
async fn record_cooldown_inserts_row_and_writes_evidence_file() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[acct("acct-a")],
            AuditActorKind::Master,
            "2026-05-18T00:00:00Z",
        )
        .await
        .unwrap();

    // A credential-like raw evidence string: MUST NEVER appear in any DB column.
    let raw_evidence = "sk-ant-api03-SUPERSECRETTOKEN0000000000000000000000000000000000";

    let rec = cooldown_input("acct-a", "2026-05-18T01:00:00Z", "2026-05-18T03:00:00Z");
    let cooldown_id = store
        .record_cooldown(&rec, Some(raw_evidence), "2026-05-18T01:00:00Z")
        .await
        .unwrap();
    assert!(!cooldown_id.is_empty(), "cooldown_id must not be empty");

    // 1. Row exists via get_cooldown.
    let row = store
        .get_cooldown(&cooldown_id)
        .await
        .unwrap()
        .expect("cooldown row must exist");
    assert_eq!(row.account_id, "acct-a");
    assert_eq!(row.classifier_reason, "rate_limited");
    assert_eq!(row.confidence, "high");
    assert_eq!(row.cooldown_until, "2026-05-18T03:00:00Z");
    assert!(
        row.cleared_at.is_none(),
        "freshly recorded cooldown is not cleared"
    );

    // 2. raw_evidence_ref is set (not None).
    let ref_val = row
        .raw_evidence_ref
        .as_deref()
        .expect("raw_evidence_ref must be Some");
    assert!(
        ref_val.contains("cooldown-"),
        "ref should contain 'cooldown-'"
    );

    // 3. The credential-like raw evidence does NOT appear in any column of the row.
    let row_debug = format!("{row:?}");
    assert!(
        !row_debug.contains("SUPERSECRETTOKEN"),
        "raw evidence must not appear in any DB column; got: {row_debug}"
    );

    // 4. Restricted evidence file exists under <db-dir>/restricted/, mode 0600.
    let restricted_dir = dir.path().join("restricted");
    assert!(restricted_dir.exists(), "restricted dir must exist");
    let evidence_path = restricted_dir.join(ref_val);
    assert!(
        evidence_path.exists(),
        "evidence file must exist at {evidence_path:?}"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = std::fs::metadata(&evidence_path).unwrap();
        let mode = meta.permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "evidence file must be 0600, got {mode:o}");
    }
    // Evidence file content contains the raw evidence.
    let content = std::fs::read_to_string(&evidence_path).unwrap();
    assert!(
        content.contains("SUPERSECRETTOKEN"),
        "evidence file must contain raw evidence"
    );

    // 5. A cooldown_started audit event was appended.
    let audit_count = store.count_account_audit_events("acct-a").await.unwrap();
    // 1 (account_created) + 1 (cooldown_started) = 2
    assert!(
        audit_count >= 2,
        "expected at least 2 audit events (created + cooldown_started), got {audit_count}"
    );

    // 6. sanitize_cooldown_summary output does NOT contain raw evidence.
    let active = store
        .active_cooldown_for("acct-a", "2026-05-18T01:30:00Z")
        .await
        .unwrap()
        .expect("should be active at T+30m");
    let summary = sanitize_cooldown_summary(&active);
    assert!(
        !summary.contains("SUPERSECRETTOKEN"),
        "sanitized summary must not contain raw evidence; got: {summary}"
    );
    // Summary must contain alias/group/reason/confidence.
    assert!(summary.contains("Alpha Pool"), "summary must contain alias");
    assert!(summary.contains("team-alpha"), "summary must contain group");
    assert!(
        summary.contains("rate_limited"),
        "summary must contain reason"
    );
    assert!(summary.contains("high"), "summary must contain confidence");
    // Summary shows the ref, not the raw evidence.
    assert!(
        summary.contains("cooldown-"),
        "summary must show evidence ref"
    );
    // account_id must NOT be in summary (D8).
    assert!(
        !summary.contains("acct-a"),
        "summary must not expose raw account_id"
    );

    // M-1 (D9 security coverage): audit detail must NOT contain the credential marker.
    let detail = store
        .latest_audit_detail_for_account("acct-a")
        .await
        .unwrap();
    assert!(
        !detail.unwrap_or_default().contains("SUPERSECRETTOKEN"),
        "audit detail must not contain raw credential evidence"
    );
}

/// active_cooldown_for returns the active row while cooldown_until > now.
#[tokio::test]
async fn active_cooldown_for_returns_active_row() {
    let (_dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[acct("acct-b")],
            AuditActorKind::Master,
            "2026-05-18T00:00:00Z",
        )
        .await
        .unwrap();

    let rec = cooldown_input("acct-b", "2026-05-18T01:00:00Z", "2026-05-18T03:00:00Z");
    store
        .record_cooldown(&rec, None, "2026-05-18T01:00:00Z")
        .await
        .unwrap();

    // Active while cooldown_until > now.
    let active = store
        .active_cooldown_for("acct-b", "2026-05-18T02:00:00Z")
        .await
        .unwrap();
    assert!(active.is_some(), "should be active before cooldown_until");

    // None once expired (now >= cooldown_until).
    let expired = store
        .active_cooldown_for("acct-b", "2026-05-18T04:00:00Z")
        .await
        .unwrap();
    assert!(expired.is_none(), "should be None after cooldown_until");
}

/// active_cooldown_for returns None for an account with no cooldown.
#[tokio::test]
async fn active_cooldown_for_returns_none_with_no_cooldown() {
    let (_dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[acct("acct-c")],
            AuditActorKind::Master,
            "2026-05-18T00:00:00Z",
        )
        .await
        .unwrap();

    let result = store
        .active_cooldown_for("acct-c", "2026-05-18T01:00:00Z")
        .await
        .unwrap();
    assert!(result.is_none(), "no cooldown recorded => None");
}

/// clear_cooldown sets clear cols + appends cooldown_cleared audit.
/// Second call returns NoActiveCooldown (no dup audit).
#[tokio::test]
async fn clear_cooldown_is_idempotent() {
    let (_dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[acct("acct-d")],
            AuditActorKind::Master,
            "2026-05-18T00:00:00Z",
        )
        .await
        .unwrap();

    let rec = cooldown_input("acct-d", "2026-05-18T01:00:00Z", "2026-05-18T03:00:00Z");
    store
        .record_cooldown(&rec, None, "2026-05-18T01:00:00Z")
        .await
        .unwrap();

    // Confirm active before clear.
    let before = store
        .active_cooldown_for("acct-d", "2026-05-18T02:00:00Z")
        .await
        .unwrap();
    assert!(before.is_some(), "should be active before clear");

    let audit_before = store.count_account_audit_events("acct-d").await.unwrap();

    // First clear: returns Cleared.
    let outcome = store
        .clear_cooldown(
            "acct-d",
            AuditActorKind::Operator,
            "2026-05-18T02:30:00Z",
            Some("manual clear by operator"),
        )
        .await
        .unwrap();
    assert_eq!(outcome, CooldownClearOutcome::Cleared);

    // After clear: active_cooldown_for returns None.
    let after = store
        .active_cooldown_for("acct-d", "2026-05-18T02:31:00Z")
        .await
        .unwrap();
    assert!(after.is_none(), "after clear, no active cooldown");

    // Audit event count increased by 1 (cooldown_cleared).
    let audit_after = store.count_account_audit_events("acct-d").await.unwrap();
    assert_eq!(
        audit_after,
        audit_before + 1,
        "exactly one cooldown_cleared audit appended"
    );

    // Second clear: idempotent, returns NoActiveCooldown.
    let outcome2 = store
        .clear_cooldown(
            "acct-d",
            AuditActorKind::Operator,
            "2026-05-18T02:32:00Z",
            None,
        )
        .await
        .unwrap();
    assert_eq!(outcome2, CooldownClearOutcome::NoActiveCooldown);

    // No duplicate audit event.
    let audit_after2 = store.count_account_audit_events("acct-d").await.unwrap();
    assert_eq!(audit_after2, audit_after, "no dup audit on second clear");
}

/// active_cooldown_for returns None for a cleared cooldown even while cooldown_until > now.
#[tokio::test]
async fn active_cooldown_for_returns_none_when_cleared() {
    let (_dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[acct("acct-e")],
            AuditActorKind::Master,
            "2026-05-18T00:00:00Z",
        )
        .await
        .unwrap();

    let rec = cooldown_input("acct-e", "2026-05-18T01:00:00Z", "2026-05-18T10:00:00Z");
    store
        .record_cooldown(&rec, None, "2026-05-18T01:00:00Z")
        .await
        .unwrap();

    // Clear while still in the cooldown window.
    store
        .clear_cooldown(
            "acct-e",
            AuditActorKind::Operator,
            "2026-05-18T02:00:00Z",
            None,
        )
        .await
        .unwrap();

    // now=T+03:00 is still < cooldown_until T+10:00, but cleared.
    let result = store
        .active_cooldown_for("acct-e", "2026-05-18T03:00:00Z")
        .await
        .unwrap();
    assert!(
        result.is_none(),
        "cleared cooldown must not appear as active"
    );
}

/// reset-hint clamp evidence is persisted (in the restricted file or sanitized audit detail).
#[tokio::test]
async fn record_cooldown_with_clamp_evidence_persisted() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[acct("acct-f")],
            AuditActorKind::Master,
            "2026-05-18T00:00:00Z",
        )
        .await
        .unwrap();

    let raw_evidence =
        "provider hint clamp info: retry_after 5s clamped to 60s by min 60 max 86400";
    let rec = CooldownRecordInput {
        account_id: "acct-f".to_string(),
        provider: "claude".to_string(),
        classifier_reason: "rate_limited".to_string(),
        confidence: "high".to_string(),
        source: "reset_hint".to_string(),
        stage_attempt_id: None,
        cooldown_started_at: "2026-05-18T01:00:00Z".to_string(),
        cooldown_until: "2026-05-18T01:01:00Z".to_string(),
        clamp_evidence: Some(
            "provider hint retry_after 5s (5s) clamped to 60s by min 60 max 86400".to_string(),
        ),
    };
    let cooldown_id = store
        .record_cooldown(&rec, Some(raw_evidence), "2026-05-18T01:00:00Z")
        .await
        .unwrap();

    // Row must have raw_evidence_ref (the ref, not the evidence string).
    let row = store.get_cooldown(&cooldown_id).await.unwrap().unwrap();
    assert!(
        row.raw_evidence_ref.is_some(),
        "raw_evidence_ref must be set"
    );
    // Evidence file must contain the clamp info.
    let ref_val = row.raw_evidence_ref.as_deref().unwrap();
    let evidence_path = dir.path().join("restricted").join(ref_val);
    let content = std::fs::read_to_string(&evidence_path).unwrap();
    assert!(
        content.contains("clamped to 60s"),
        "evidence file must contain clamp evidence; got: {content}"
    );

    // I-1 regression: the persisted audit detail must contain the clamp text
    // and must NOT be "[redacted]" (bounded_master_detail, not sanitize_detail).
    let detail = store
        .latest_audit_detail_for_account("acct-f")
        .await
        .unwrap();
    let detail_str = detail.as_deref().unwrap_or("");
    assert!(
        detail_str.contains("clamped to"),
        "audit detail must contain clamp evidence; got: {detail_str:?}"
    );
    assert_ne!(
        detail_str, "[redacted]",
        "audit detail must not be redacted; got: {detail_str:?}"
    );
}

/// I-1 regression (AC5): a clamp produced by resolve_cooldown_until (retry_after 5s,
/// policy min 60s) survives the record_cooldown → audit-detail roundtrip WITHOUT
/// being redacted. The detail must CONTAIN "clamped to" and must NOT equal "[redacted]".
/// D9 no-leak: the credential marker never appears in the audit detail even via this path.
#[tokio::test]
async fn clamp_evidence_audit_detail_survives_un_redacted() {
    let (_dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[acct("acct-g")],
            AuditActorKind::Master,
            "2026-05-18T00:00:00.000Z",
        )
        .await
        .unwrap();

    // Produce a clamped ResolvedCooldown (retry_after 5s; min 60s → clamp up).
    let policy = CooldownPolicy {
        default_seconds: 7200,
        min_seconds: 60,
        max_seconds: 86400,
    };
    let classification = Classification::ExhaustedParsed {
        reason: ClassifierReason::RateLimited,
        confidence: Confidence::High,
        source: ClassificationSource::ResetHint,
        reset_hint: Some(ResetHint {
            retry_after_seconds: Some(5),
            reset_at_rfc3339: None,
        }),
    };
    let now_str = "2026-05-18T01:00:00.000Z";
    let resolved = resolve_cooldown_until(&classification, &policy, now_str)
        .expect("resolve_cooldown_until must succeed");
    // Sanity: clamp evidence must be present (5s < 60s min).
    let clamp_ev = resolved
        .clamp_evidence
        .as_deref()
        .expect("clamp evidence must be Some for retry_after 5s with min 60s");
    assert!(
        clamp_ev.contains("clamped to"),
        "clamp evidence from resolve_cooldown_until must contain 'clamped to'; got: {clamp_ev:?}"
    );

    let rec = CooldownRecordInput {
        account_id: "acct-g".to_string(),
        provider: "claude".to_string(),
        classifier_reason: ClassifierReason::RateLimited.as_str().to_string(),
        confidence: Confidence::High.as_str().to_string(),
        source: ClassificationSource::ResetHint.as_str().to_string(),
        stage_attempt_id: None,
        cooldown_started_at: now_str.to_string(),
        cooldown_until: resolved.cooldown_until_rfc3339.clone(),
        clamp_evidence: resolved.clamp_evidence.clone(),
    };
    store.record_cooldown(&rec, None, now_str).await.unwrap();

    // The audit detail must survive un-redacted through the persistence sink.
    let detail = store
        .latest_audit_detail_for_account("acct-g")
        .await
        .unwrap();
    let detail_str = detail.as_deref().unwrap_or("");
    assert!(
        detail_str.contains("clamped to"),
        "I-1: audit detail must contain clamp evidence after record_cooldown; got: {detail_str:?}"
    );
    assert_ne!(
        detail_str, "[redacted]",
        "I-1: audit detail must not be redacted (bounded_master_detail fix); got: {detail_str:?}"
    );
    // D9 no-leak: credential marker absent from the audit detail.
    assert!(
        !detail_str.contains("SUPERSECRETTOKEN"),
        "D9: audit detail must not contain raw credential evidence; got: {detail_str:?}"
    );
}

/// AC8 — No token_cooldown config: store still migrates to v5 and #59 lease/sync APIs work.
/// Schema_version is asserted == 5 explicitly (Task 8 AC8).
#[tokio::test]
async fn phase2b_compat_no_cooldown_config_still_migrates_v5() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    // sync with empty inventory is a no-op.
    let o = store
        .sync_accounts(&[], AuditActorKind::Master, "2026-05-18T00:00:00Z")
        .await
        .unwrap();
    assert_eq!(o.created, 0);
    assert_eq!(o.tombstoned, 0);
    // #59 job API still works.
    assert!(store.find_job_by_issue(99999_i64).await.unwrap().is_none());
    // active_cooldown_for on an unknown account is Ok(None), not an error.
    let result = store
        .active_cooldown_for("no-such-acct", "2026-05-18T00:00:00Z")
        .await
        .unwrap();
    assert!(result.is_none());

    // Explicit schema_version == 6 assertion (Issue 61 migration v6).
    let db_path = dir.path().join("state.db");
    let conn = rusqlite::Connection::open(&db_path).expect("open db for schema check");
    let version: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_version",
            [],
            |r| r.get(0),
        )
        .expect("query schema_version");
    assert_eq!(version, 10, "schema_version must be 10 after migration");
}
