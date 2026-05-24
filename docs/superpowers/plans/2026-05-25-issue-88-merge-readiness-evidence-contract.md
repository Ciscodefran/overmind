# Issue #88 — Phase 2 / Slice 4.4: Merge Readiness Evidence Contract Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans.

**Goal:** Record structured merge-readiness evidence on every Phase-2 Overmind PR — required-check observations, validation status, review/approval placeholder, risk + rollback notes, missing policy inputs, audit identifiers — so a future policy evaluator (#89) can consume it. Phase 2 stays maintainer-owned: NO auto-merge code lands. Missing policy inputs are reported as missing evidence, NEVER as permission to merge.

**Architecture:** Single new pure module `crates/master/src/merge_readiness_evidence.rs` carrying (a) closed `MergeReadinessStatus { Ready | NotReady | PolicyMissing }` enum (snake_case serde wire), (b) `MergeReadinessEvidence` struct with the 7 structured fields (required_checks_observed: Vec<String>, validation_status: String, review_approval_placeholder: String, risk_summary: String, rollback_note: String, missing_policy_inputs: Vec<String>, audit: AuditIdentifiers), (c) pure `build_merge_readiness_evidence(...)` builder from observable inputs (JobRow + Stage Outputs), (d) pure `render_merge_readiness_lines(...)` for the human-readable bullet form + (e) pure `render_merge_readiness_json(...)` for the machine-parseable JSON block. The existing `pr_lifecycle::compose_pr_body` is extended ADDITIVELY: its frozen 8-section structure is preserved; the last section "## Overmind Evidence" gains new merge-readiness bullets + a single fenced `\`\`\`json` block carrying the structured evidence. `PrBodyInputs` struct gains one new field `merge_readiness: MergeReadinessEvidence`. `open_pr`'s input-builder populates the field from already-pre-read data. NO new gh calls, NO new state.rs schema, NO Workpad field, NO auto-merge code path.

**Tech Stack:** Rust 1.x, `serde` + `serde_json`, no new deps.

---

## Spec Reference (AC verbatim)

- AC1: PR body or Overmind Evidence includes a merge-readiness evidence section.
- AC2: Evidence records required-check observations, validation status, review/approval policy placeholders, risk summary, rollback note, missing policy inputs.
- AC3: Evidence format is structured enough for a later policy evaluator to consume.
- AC4: Phase 2 behavior remains maintainer-owned: no auto-merge is attempted.
- AC5: Missing policy inputs are reported as missing evidence, not as permission to merge.
- AC6: Tests cover ready, not-ready, and policy-missing cases.

Parent: #43. Blocked by: #40 ✅ (closed), #86 ✅ (merged via PR #92).

## Scope Decisions

- **D1 — extend "## Overmind Evidence" rather than add a 9th section:** the PR Body Evidence's 8 sections are documented as FROZEN in CONTEXT.md (Issue/Plan/Changes/Verification/Smoke Test/Risk/Follow-ups/Overmind Evidence). The merge-readiness data goes INSIDE the existing "Overmind Evidence" section (the documented machine-auditable trailer). This preserves the section-count invariant, satisfies AC1's "PR body OR Overmind Evidence" wording, and keeps blast radius minimal.

- **D2 — dual rendering (human bullets + fenced JSON block):** operators see bullet lines like `- merge-readiness: not_ready` immediately; a future policy evaluator (#89) parses the fenced `\`\`\`json {...} \`\`\`` block. Both render in the same Overmind Evidence section; AC3 satisfied by the JSON.

- **D3 — `MergeReadinessStatus` enum (closed, 3 variants):** `Ready` (all required inputs observed + validation passed), `NotReady` (validation failed or required check missing), `PolicyMissing` (one or more policy inputs absent — AC5 → "missing evidence, NOT permission"). Snake_case wire.

- **D4 — 7-field evidence struct (canonical shape):**
  ```rust
  pub struct MergeReadinessEvidence {
      pub status: MergeReadinessStatus,
      pub required_checks_observed: Vec<String>, // e.g. ["lint + cargo + cidr"]
      pub validation_status: String,             // verify-stage outcome (e.g., "verify=success" / "verify=failed")
      pub review_approval_placeholder: String,   // always "not-observed (#89 will populate)"
      pub risk_summary: String,                  // pulled from execute.evidence "risk-notes:" or "none reported"
      pub rollback_note: String,                 // pulled from execute.evidence "rollback-note:" or "not provided"
      pub missing_policy_inputs: Vec<String>,    // e.g., ["approval_rules", "rollback_plan"] when evidence not satisfied
      pub audit: AuditIdentifiers,
  }
  pub struct AuditIdentifiers {
      pub job_id: String,
      pub attempt_id: String,
      pub branch_name: String,
      pub pr_number: Option<u64>,    // None at this point — open_pr hasn't returned a number yet
      pub workflow_ref: String,
      pub workflow_hash: String,
  }
  ```
  Both structs: `serde(deny_unknown_fields)`. Snake_case.

- **D5 — builder takes observable inputs:** `build_merge_readiness_evidence(job, plan, execute, verify) -> MergeReadinessEvidence`. Pure, no I/O. Status derivation rules:
  - `Ready` iff verify stage succeeded AND `risk_summary != "none reported"` is fine AND `missing_policy_inputs.is_empty()`.
  - `PolicyMissing` iff `missing_policy_inputs.is_empty() == false` (takes precedence over Ready).
  - `NotReady` otherwise (verify failed, plan/execute missing, etc.).

- **D6 — `missing_policy_inputs` is HARDCODED to the four policy classes #89 will require:** `["required_checks_list", "approval_rules", "rollback_plan", "audit_log_target"]`. Until #89 ships, these are ALWAYS missing → every Phase 2 PR currently renders status `PolicyMissing`. AC5 is satisfied by the "policy_missing" wire string + the explicit Vec listing what's absent.

- **D7 — `required_checks_observed: Vec<String>`** — derived from the verify stage's `evidence` Vec, filtering lines that start with `check-passed:` or similar marker. If no observable checks, the Vec stays empty. The future #89 evaluator compares this to its `required_checks_list` policy input to decide eligibility.

- **D8 — NO auto-merge code path:** the entire module is OBSERVATION + RENDERING. No `gh pr merge`, no `--auto-merge` flag, no merge-eligibility branching that gates the existing PR-create. AC4 satisfied structurally — the slice's code never CALLS merge.

- **D9 — Phase-2c freeze preserved:** state.rs/reconciliation.rs/etc. byte-frozen. `pr_lifecycle.rs` is touched ADDITIVELY (only the "Overmind Evidence" section block is extended; PrBodyInputs struct gains one field). The frozen 8-section structure stays intact.

- **D10 — `PrBodyInputs.merge_readiness` is REQUIRED-on-construction:** every call site that builds `PrBodyInputs` must provide a `MergeReadinessEvidence` value. The `open_pr` caller computes it from observable inputs at the same point it builds the rest of `PrBodyInputs`. Test fixtures use a helper `merge_readiness_evidence::for_test()` that returns a default empty-Ready / PolicyMissing value for unit tests that don't care.

- **D11 — JSON block format:** fenced `\`\`\`json` with a single-line compact JSON (mirroring the existing Workpad fence-safety idiom: a multi-line JSON could let a downstream parser latch a false fence; single-line keeps it deterministic).

- **D12 — Workpad UNCHANGED:** AC1 says "PR body OR Overmind Evidence" — Overmind Evidence is in the PR body. No `WorkpadClaim` field added. No 13/14/16-site struct-literal update. Smaller blast radius than #87/#90.

- **D13 — CONTEXT.md term:** new "Merge Readiness Evidence" term, positioned AFTER "Follow-up Dedup Guard" (#90) and BEFORE "Duplicate-Dispatch Guard". Docs guard pins position + four anchor strings (`MergeReadinessStatus`, `policy_missing`, `not_ready`, `ready`).

## File Structure

**New files:**
- `crates/master/src/merge_readiness_evidence.rs` — pure module + unit tests.
- `crates/master/tests/merge_readiness_evidence.rs` — acceptance integration tests (3 AC-named: ready/not_ready/policy_missing).
- `docs/superpowers/plans/2026-05-25-issue-88-merge-readiness-evidence-contract.md` — this plan.

**Modified files:**
- `crates/master/src/lib.rs` — add `pub mod merge_readiness_evidence;`.
- `crates/master/src/pr_lifecycle.rs` — add `merge_readiness: MergeReadinessEvidence` field to `PrBodyInputs`; extend `compose_pr_body`'s "Overmind Evidence" section with the new bullets + fenced JSON block; update every test fixture that builds `PrBodyInputs` to include the new field.
- `crates/master/tests/docs.rs` — new docs guard `context_defines_merge_readiness_evidence_after_follow_up_dedup_guard`.
- `CONTEXT.md` — new "Merge Readiness Evidence" term.

**Byte-frozen:**
- All Phase-2c production (state.rs, reconciliation.rs, dispatch_guard.rs, dispatch.rs, worker_recovery.rs, stage_output_trust.rs, execute_handoff.rs, verify.rs, workflow.rs, lane.rs).
- `gate_stage` body in plan_gate.rs.
- `follow_up_validation.rs`, `follow_up_issue_creation.rs`, `workpad.rs::WorkpadClaim` (no new field).
- `slice71_e2e.sh`..`slice77_e2e.sh`.

**Baseline (origin/main 3b2198a):** 902/0/1. Post-#88 expected: ~920/0/1 (≈18 new tests).

---

## Task 1: Module skeleton + closed enums + struct definitions + serde round-trip tests

**Files:** Create `crates/master/src/merge_readiness_evidence.rs`. Modify `crates/master/src/lib.rs`.

- [ ] **Step 1.1: Write the module + struct/enum definitions**

Create `crates/master/src/merge_readiness_evidence.rs`:

```rust
//! Merge Readiness Evidence — Issue #88.
//!
//! Structured PR-body evidence the master records on every Phase-2
//! Overmind PR so a future policy-evaluator (#89) can decide auto-
//! merge eligibility. Phase 2 is STRICTLY observation + rendering —
//! this module never calls `gh pr merge` and never gates the existing
//! PR-create path. Missing policy inputs are reported as MISSING
//! EVIDENCE (status = `policy_missing`), NEVER as permission to merge.

use serde::{Deserialize, Serialize};

/// (#88) The closed merge-readiness verdict. Three variants:
/// - `Ready`: every observed input satisfied — would be eligible IF
///   the policy evaluator (#89) ran. Phase 2 still does NOT merge.
/// - `NotReady`: validation failed, a required check is missing, or
///   the Stage Outputs are incomplete.
/// - `PolicyMissing`: one or more required policy inputs are absent
///   from the evidence. Operators see this as "missing evidence",
///   never as permission to proceed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeReadinessStatus {
    Ready,
    NotReady,
    PolicyMissing,
}

impl MergeReadinessStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            MergeReadinessStatus::Ready => "ready",
            MergeReadinessStatus::NotReady => "not_ready",
            MergeReadinessStatus::PolicyMissing => "policy_missing",
        }
    }
}

/// (#88) Audit identifiers — the Stage-Output-independent metadata
/// that pinpoints WHICH job + attempt + branch + (eventual) PR the
/// evidence was generated from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditIdentifiers {
    pub job_id: String,
    pub attempt_id: String,
    pub branch_name: String,
    /// `None` at PR-creation time (the number is assigned by GitHub
    /// AFTER the PR is opened). The PR body is composed BEFORE the
    /// gh API call, so this stays `None` in the rendered body for
    /// the initial create.
    pub pr_number: Option<u64>,
    pub workflow_ref: String,
    pub workflow_hash: String,
}

/// (#88) The structured merge-readiness evidence the PR Body carries
/// inside its "## Overmind Evidence" section. A future policy
/// evaluator (#89) consumes this from the fenced JSON block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeReadinessEvidence {
    pub status: MergeReadinessStatus,
    /// Verify-stage check observations — derived from the verify
    /// Stage Output's `evidence` Vec, filtering lines that look like
    /// "check-passed: ..." / "required-check: ...". Empty Vec means
    /// no observable checks were reported.
    pub required_checks_observed: Vec<String>,
    /// One-line summary of the verify stage status (e.g., "success",
    /// "failed", "pending"). Used by #89 to gate eligibility on the
    /// validation outcome.
    pub validation_status: String,
    /// Placeholder text noting that review/approval observation is
    /// deferred to #89. Always `"not-observed (#89 will populate)"`.
    pub review_approval_placeholder: String,
    /// Risk summary pulled from execute stage's `risk-notes:` lines.
    /// Empty → `"none reported"`.
    pub risk_summary: String,
    /// Rollback note pulled from execute stage's `rollback-note:`
    /// lines. Empty → `"not provided"`.
    pub rollback_note: String,
    /// Policy inputs that are REQUIRED for #89's evaluator but are
    /// not yet observable in the evidence. Phase 2 always carries
    /// all four classes here (see D6 of the plan):
    /// `required_checks_list`, `approval_rules`, `rollback_plan`,
    /// `audit_log_target`. AC5 — these are MISSING EVIDENCE, never
    /// permission to merge.
    pub missing_policy_inputs: Vec<String>,
    /// Audit metadata identifying this evidence's source.
    pub audit: AuditIdentifiers,
}

impl MergeReadinessEvidence {
    /// (#88) Default test fixture — all-missing-policy-inputs +
    /// PolicyMissing status. Used by callers that don't compute a
    /// real evidence value (e.g., unit tests for unrelated PR-body
    /// surfaces).
    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn for_test() -> Self {
        Self {
            status: MergeReadinessStatus::PolicyMissing,
            required_checks_observed: vec![],
            validation_status: "verify=unknown".into(),
            review_approval_placeholder: "not-observed (#89 will populate)".into(),
            risk_summary: "none reported".into(),
            rollback_note: "not provided".into(),
            missing_policy_inputs: vec![
                "required_checks_list".into(),
                "approval_rules".into(),
                "rollback_plan".into(),
                "audit_log_target".into(),
            ],
            audit: AuditIdentifiers {
                job_id: "job-test".into(),
                attempt_id: "job-test-1".into(),
                branch_name: "overmind/issue-test".into(),
                pr_number: None,
                workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
                workflow_hash: "deadbeef".into(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_serializes_snake_case() {
        assert_eq!(
            serde_json::to_value(MergeReadinessStatus::Ready).unwrap(),
            serde_json::json!("ready")
        );
        assert_eq!(
            serde_json::to_value(MergeReadinessStatus::NotReady).unwrap(),
            serde_json::json!("not_ready")
        );
        assert_eq!(
            serde_json::to_value(MergeReadinessStatus::PolicyMissing).unwrap(),
            serde_json::json!("policy_missing")
        );
        assert_eq!(MergeReadinessStatus::Ready.as_str(), "ready");
        assert_eq!(MergeReadinessStatus::NotReady.as_str(), "not_ready");
        assert_eq!(
            MergeReadinessStatus::PolicyMissing.as_str(),
            "policy_missing"
        );
    }

    #[test]
    fn evidence_struct_round_trips_through_json() {
        let e = MergeReadinessEvidence {
            status: MergeReadinessStatus::NotReady,
            required_checks_observed: vec!["lint + cargo + cidr".into()],
            validation_status: "verify=failed".into(),
            review_approval_placeholder: "not-observed (#89 will populate)".into(),
            risk_summary: "shellcheck pending".into(),
            rollback_note: "git revert HEAD".into(),
            missing_policy_inputs: vec!["approval_rules".into()],
            audit: AuditIdentifiers {
                job_id: "job-88".into(),
                attempt_id: "job-88-1".into(),
                branch_name: "overmind/issue-88".into(),
                pr_number: Some(95),
                workflow_ref: "OVERMIND_WORKFLOW.md@cafe".into(),
                workflow_hash: "cafecafe".into(),
            },
        };
        let s = serde_json::to_string(&e).unwrap();
        let back: MergeReadinessEvidence = serde_json::from_str(&s).unwrap();
        assert_eq!(back, e);
        // deny_unknown_fields rejects extras.
        let bad = format!("{}{}", &s[..s.len() - 1], r#","sneaky":1}"#);
        assert!(serde_json::from_str::<MergeReadinessEvidence>(&bad).is_err());
    }

    #[test]
    fn for_test_fixture_is_policy_missing_with_all_four_classes() {
        let e = MergeReadinessEvidence::for_test();
        assert_eq!(e.status, MergeReadinessStatus::PolicyMissing);
        assert_eq!(e.missing_policy_inputs.len(), 4);
        assert!(e
            .missing_policy_inputs
            .iter()
            .any(|m| m == "required_checks_list"));
        assert!(e.missing_policy_inputs.iter().any(|m| m == "approval_rules"));
        assert!(e.missing_policy_inputs.iter().any(|m| m == "rollback_plan"));
        assert!(e
            .missing_policy_inputs
            .iter()
            .any(|m| m == "audit_log_target"));
    }
}
```

Note: the `for_test` fn is `cfg(test)` (no feature-gate complications — the test-fixtures feature line is left as future-proof but `any(test, feature = "test-fixtures")` should resolve cleanly with just `cfg(test)` in the workspace).

Actually, simpler: drop the `feature = "test-fixtures"` half — keep it as `#[cfg(test)]` only. Integration tests can re-implement the fixture locally per #87 D-IMP10b pattern.

Edit the snippet to remove the feature-gate half:
```rust
#[cfg(test)]
pub fn for_test() -> Self { ... }
```

- [ ] **Step 1.2: Wire into `lib.rs`**

Add `pub mod merge_readiness_evidence;` in alphabetical order (between `lane` and `nfs`, or wherever fits).

- [ ] **Step 1.3: Run tests + gates clean**

```bash
cargo test --package overmind --lib merge_readiness_evidence::
cargo build --workspace --release --locked
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

Expected: 3 new tests pass.

- [ ] **Step 1.4: Commit**

```
git add crates/master/src/merge_readiness_evidence.rs crates/master/src/lib.rs docs/superpowers/plans/2026-05-25-issue-88-merge-readiness-evidence-contract.md
git commit -m "Issue 88: plan + module skeleton — MergeReadinessStatus + MergeReadinessEvidence + AuditIdentifiers"
```

---

## Task 2: Pure builder + dual renderer (human bullets + fenced JSON)

**Files:** `crates/master/src/merge_readiness_evidence.rs` (additive).

- [ ] **Step 2.1: Write failing tests for the builder + renderer**

Append to `mod tests`:

```rust
    use crate::stage::{StageOutput, StageId, StageStatus};
    use crate::state::JobRow;

    fn job() -> JobRow {
        JobRow {
            job_id: "job-88".into(),
            attempt_id: "job-88-1".into(),
            issue_number: 88,
            state: "reviewable".into(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef".into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "verify".into(),
            workpad_comment_id: "1001".into(),
            created_at: "2026-05-25T00:00:00Z".into(),
            updated_at: "2026-05-25T00:00:00Z".into(),
            worktree_path: None,
            container_id: None,
            stage_output_path: None,
            branch_name: Some("overmind/issue-88".into()),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: None,
        }
    }

    fn stage(stage_id: StageId, status: StageStatus, evidence: Vec<&str>) -> StageOutput {
        StageOutput {
            stage: stage_id,
            status,
            summary: "s".into(),
            evidence: evidence.iter().map(|s| s.to_string()).collect(),
            next_action: "n".into(),
            follow_up_requests: vec![],
            workpad_update: serde_json::json!({}),
            error: None,
        }
    }

    #[test]
    fn build_evidence_policy_missing_is_default_for_phase_2() {
        let j = job();
        let p = stage(StageId::Plan, StageStatus::Success, vec![]);
        let e = stage(StageId::Execute, StageStatus::Success, vec![]);
        let v = stage(StageId::Verify, StageStatus::Success, vec!["check-passed: lint + cargo + cidr"]);
        let ev = build_merge_readiness_evidence(&j, Some(&p), Some(&e), Some(&v));
        // (D6) Phase 2 always reports the 4 missing policy classes.
        assert_eq!(ev.status, MergeReadinessStatus::PolicyMissing);
        assert_eq!(ev.missing_policy_inputs.len(), 4);
        // Verify-stage check observations passed through.
        assert_eq!(
            ev.required_checks_observed,
            vec!["lint + cargo + cidr".to_string()]
        );
        // Validation status mirrors verify outcome.
        assert_eq!(ev.validation_status, "verify=success");
    }

    #[test]
    fn build_evidence_not_ready_when_verify_failed() {
        let j = job();
        let p = stage(StageId::Plan, StageStatus::Success, vec![]);
        let e = stage(StageId::Execute, StageStatus::Success, vec![]);
        let v = stage(StageId::Verify, StageStatus::Failed, vec![]);
        let ev = build_merge_readiness_evidence(&j, Some(&p), Some(&e), Some(&v));
        // D5: NotReady takes precedence over PolicyMissing when validation fails.
        // ACTUALLY — re-read D5: PolicyMissing takes PRECEDENCE over Ready, but
        // validation-failed should report NotReady regardless of missing policy.
        // Decision: NotReady wins over PolicyMissing on validation failure
        // (operator must fix validation before evaluator even considers policy).
        assert_eq!(ev.status, MergeReadinessStatus::NotReady);
        assert_eq!(ev.validation_status, "verify=failed");
    }

    #[test]
    fn build_evidence_not_ready_when_verify_absent() {
        let j = job();
        let p = stage(StageId::Plan, StageStatus::Success, vec![]);
        let e = stage(StageId::Execute, StageStatus::Success, vec![]);
        let ev = build_merge_readiness_evidence(&j, Some(&p), Some(&e), None);
        assert_eq!(ev.status, MergeReadinessStatus::NotReady);
        assert_eq!(ev.validation_status, "verify=missing");
    }

    #[test]
    fn build_evidence_risk_and_rollback_pulled_from_execute_evidence_lines() {
        let j = job();
        let p = stage(StageId::Plan, StageStatus::Success, vec![]);
        let e = stage(
            StageId::Execute,
            StageStatus::Success,
            vec![
                "risk-notes: low risk — pure refactor",
                "rollback-note: git revert HEAD",
            ],
        );
        let v = stage(StageId::Verify, StageStatus::Success, vec![]);
        let ev = build_merge_readiness_evidence(&j, Some(&p), Some(&e), Some(&v));
        assert_eq!(ev.risk_summary, "low risk — pure refactor");
        assert_eq!(ev.rollback_note, "git revert HEAD");
    }

    #[test]
    fn build_evidence_audit_carries_branch_and_workflow_refs_from_jobrow() {
        let j = job();
        let p = stage(StageId::Plan, StageStatus::Success, vec![]);
        let e = stage(StageId::Execute, StageStatus::Success, vec![]);
        let v = stage(StageId::Verify, StageStatus::Success, vec![]);
        let ev = build_merge_readiness_evidence(&j, Some(&p), Some(&e), Some(&v));
        assert_eq!(ev.audit.job_id, "job-88");
        assert_eq!(ev.audit.branch_name, "overmind/issue-88");
        assert_eq!(ev.audit.workflow_ref, "OVERMIND_WORKFLOW.md@deadbee");
        assert_eq!(ev.audit.pr_number, None);
    }

    #[test]
    fn render_lines_emits_bullet_form_in_canonical_order() {
        let ev = MergeReadinessEvidence::for_test();
        let lines = render_merge_readiness_lines(&ev);
        let s = lines.join("\n");
        assert!(s.contains("- merge-readiness: policy_missing"));
        assert!(s.contains("- required-checks-observed:"));
        assert!(s.contains("- validation-status:"));
        assert!(s.contains("- review-approval: not-observed (#89 will populate)"));
        assert!(s.contains("- risk:"));
        assert!(s.contains("- rollback-note:"));
        assert!(s.contains("- missing-policy-inputs:"));
        assert!(s.contains("- audit: job_id=job-test"));
    }

    #[test]
    fn render_json_emits_single_line_fenced_block_with_full_struct() {
        let ev = MergeReadinessEvidence::for_test();
        let s = render_merge_readiness_json(&ev);
        assert!(s.starts_with("```json\n"));
        assert!(s.trim_end().ends_with("```"));
        // Single-line JSON inside (D11 fence-safety).
        let inner = s.lines().nth(1).unwrap();
        let v: serde_json::Value = serde_json::from_str(inner).unwrap();
        assert_eq!(v["status"], "policy_missing");
        assert_eq!(v["missing_policy_inputs"].as_array().unwrap().len(), 4);
    }
```

- [ ] **Step 2.2: Confirm compile errors** — `build_merge_readiness_evidence`, `render_merge_readiness_lines`, `render_merge_readiness_json` not defined.

- [ ] **Step 2.3: Implement the builder + renderers**

Append BEFORE the `#[cfg(test)]` block:

```rust
/// (#88) Pure builder. Composes the structured evidence from the
/// JobRow + the three Stage Outputs already pre-read by `open_pr`.
/// All-pure: no gh calls, no state.rs reads, no file I/O.
///
/// Status derivation (first-match-wins):
/// 1. Verify stage absent OR status != Success → `NotReady`.
/// 2. `missing_policy_inputs.is_empty() == false` → `PolicyMissing`
///    (D6: Phase 2 always carries 4 missing classes → always
///    PolicyMissing in practice).
/// 3. Otherwise → `Ready`.
pub fn build_merge_readiness_evidence(
    job: &crate::state::JobRow,
    _plan: Option<&crate::stage::StageOutput>,
    execute: Option<&crate::stage::StageOutput>,
    verify: Option<&crate::stage::StageOutput>,
) -> MergeReadinessEvidence {
    // Validation status from verify outcome.
    let (validation_status, verify_ok) = match verify {
        None => ("verify=missing".to_string(), false),
        Some(v) => {
            let s = match v.status {
                crate::stage::StageStatus::Success => "success",
                crate::stage::StageStatus::Pending => "pending",
                crate::stage::StageStatus::Blocked => "blocked",
                crate::stage::StageStatus::Failed => "failed",
            };
            (format!("verify={s}"), v.status == crate::stage::StageStatus::Success)
        }
    };

    // Required checks: scan verify evidence for "check-passed: " /
    // "required-check: " prefixes; strip the prefix.
    let required_checks_observed: Vec<String> = verify
        .iter()
        .flat_map(|v| v.evidence.iter())
        .filter_map(|line| {
            for prefix in ["check-passed: ", "required-check: "] {
                if let Some(rest) = line.strip_prefix(prefix) {
                    return Some(rest.to_string());
                }
            }
            None
        })
        .collect();

    // Risk summary from execute evidence.
    let risk_summary = execute
        .iter()
        .flat_map(|e| e.evidence.iter())
        .find_map(|line| line.strip_prefix("risk-notes: ").map(|s| s.to_string()))
        .unwrap_or_else(|| "none reported".to_string());

    // Rollback note from execute evidence.
    let rollback_note = execute
        .iter()
        .flat_map(|e| e.evidence.iter())
        .find_map(|line| line.strip_prefix("rollback-note: ").map(|s| s.to_string()))
        .unwrap_or_else(|| "not provided".to_string());

    // (D6) Phase 2 always carries these four missing classes —
    // until #89 ships its policy evaluator, every PR reports
    // PolicyMissing.
    let missing_policy_inputs: Vec<String> = vec![
        "required_checks_list".into(),
        "approval_rules".into(),
        "rollback_plan".into(),
        "audit_log_target".into(),
    ];

    let status = if !verify_ok {
        MergeReadinessStatus::NotReady
    } else if !missing_policy_inputs.is_empty() {
        MergeReadinessStatus::PolicyMissing
    } else {
        MergeReadinessStatus::Ready
    };

    MergeReadinessEvidence {
        status,
        required_checks_observed,
        validation_status,
        review_approval_placeholder: "not-observed (#89 will populate)".into(),
        risk_summary,
        rollback_note,
        missing_policy_inputs,
        audit: AuditIdentifiers {
            job_id: job.job_id.clone(),
            attempt_id: job.attempt_id.clone(),
            branch_name: job.branch_name.clone().unwrap_or_default(),
            pr_number: job.pr_number.as_ref().and_then(|s| s.parse().ok()),
            workflow_ref: job.workflow_ref.clone(),
            workflow_hash: job.workflow_hash.clone(),
        },
    }
}

/// (#88) Render the human-readable bullet form of the evidence —
/// 8 lines, in canonical order, suitable for appending into the
/// existing "## Overmind Evidence" PR-body section.
pub fn render_merge_readiness_lines(ev: &MergeReadinessEvidence) -> Vec<String> {
    let mut out = Vec::with_capacity(8);
    out.push(format!("- merge-readiness: {}", ev.status.as_str()));
    let checks = if ev.required_checks_observed.is_empty() {
        "(none observed)".to_string()
    } else {
        ev.required_checks_observed.join(", ")
    };
    out.push(format!("- required-checks-observed: {checks}"));
    out.push(format!("- validation-status: {}", ev.validation_status));
    out.push(format!(
        "- review-approval: {}",
        ev.review_approval_placeholder
    ));
    out.push(format!("- risk: {}", ev.risk_summary));
    out.push(format!("- rollback-note: {}", ev.rollback_note));
    let missing = if ev.missing_policy_inputs.is_empty() {
        "(none)".to_string()
    } else {
        ev.missing_policy_inputs.join(", ")
    };
    out.push(format!("- missing-policy-inputs: {missing}"));
    let pr = ev
        .audit
        .pr_number
        .map(|n| n.to_string())
        .unwrap_or_else(|| "(none)".to_string());
    out.push(format!(
        "- audit: job_id={} attempt={} branch={} pr={} workflow={}@{}",
        ev.audit.job_id,
        ev.audit.attempt_id,
        ev.audit.branch_name,
        pr,
        ev.audit.workflow_ref,
        ev.audit.workflow_hash
    ));
    out
}

/// (#88) Render the machine-parseable JSON block carrying the full
/// structured evidence. Single-line inside the fenced block so a
/// downstream parser can't latch a false fence (D11 fence-safety).
pub fn render_merge_readiness_json(ev: &MergeReadinessEvidence) -> String {
    let json = serde_json::to_string(ev).expect("MergeReadinessEvidence is always serializable");
    format!("```json\n{json}\n```")
}
```

- [ ] **Step 2.4: Tests + gates + commit**

---

## Task 3: PrBodyInputs extension + compose_pr_body integration

**Files:** `crates/master/src/pr_lifecycle.rs`.

**Goal:** Add `merge_readiness: MergeReadinessEvidence` field to `PrBodyInputs`; extend `compose_pr_body`'s "Overmind Evidence" section to append the bullets + the fenced JSON block. Update every test fixture that builds `PrBodyInputs` to include the new field.

- [ ] **Step 3.1: Add the field to `PrBodyInputs`** (the existing struct around line 58):

```rust
pub struct PrBodyInputs<'a> {
    // ... existing fields unchanged ...
    /// (#88) Merge-readiness evidence — computed by
    /// `merge_readiness_evidence::build_merge_readiness_evidence` from
    /// the same JobRow + Stage Outputs already pre-read above. Drives
    /// the trailing lines + fenced JSON block in the "## Overmind
    /// Evidence" section.
    pub merge_readiness: crate::merge_readiness_evidence::MergeReadinessEvidence,
}
```

- [ ] **Step 3.2: Extend `compose_pr_body`'s "Overmind Evidence" block**

Find the existing block (around line 282-300). AFTER the existing "- status digest: ..." line and BEFORE the section's trailing blank line, append:

```rust
    // (#88) Merge-readiness evidence — bullets + fenced JSON.
    for line in crate::merge_readiness_evidence::render_merge_readiness_lines(&i.merge_readiness) {
        let _ = writeln!(b, "{line}");
    }
    let _ = writeln!(
        b,
        "{}",
        crate::merge_readiness_evidence::render_merge_readiness_json(&i.merge_readiness)
    );
```

- [ ] **Step 3.3: Update every `PrBodyInputs { ... }` test fixture** to add `merge_readiness: MergeReadinessEvidence::for_test(),`.

Run `grep -rn "PrBodyInputs {" crates/master/`. Likely sites: `open_pr` in production (around line 728), and a `full_inputs` test helper around line 906. Update all sites — production uses `build_merge_readiness_evidence(...)`, tests use `MergeReadinessEvidence::for_test()`.

- [ ] **Step 3.4: Tests + gates + commit**

Expected: existing pr_lifecycle tests still pass; new tests added in Task 4 for the rendered section.

---

## Task 4: Open_pr wires the builder

**Files:** `crates/master/src/pr_lifecycle.rs::open_pr` (the caller that builds `PrBodyInputs`).

**Goal:** At PR-create time, populate `merge_readiness` by calling `build_merge_readiness_evidence` with the JobRow + Stage Outputs already pre-read.

- [ ] **Step 4.1: Find the call site** that builds `PrBodyInputs` in production (around line 728 — confirm with grep). After the inputs are gathered, ADD:

```rust
let merge_readiness = crate::merge_readiness_evidence::build_merge_readiness_evidence(
    &job, plan.as_ref(), execute.as_ref(), verify.as_ref(),
);
```

(The exact variable names depend on what `open_pr` uses; read the function and adapt.)

Then pass `merge_readiness` to the `PrBodyInputs { ... merge_readiness, }` literal.

- [ ] **Step 4.2: Add 2 integration-level tests** in pr_lifecycle.rs's tests block:

```rust
#[test]
fn pr_body_overmind_evidence_section_carries_merge_readiness_bullets_and_json() {
    let job = full_inputs_job();
    let plan = full_inputs_plan();
    let execute = full_inputs_execute();
    let verify = full_inputs_verify();
    let ev = crate::merge_readiness_evidence::build_merge_readiness_evidence(
        &job, Some(&plan), Some(&execute), Some(&verify),
    );
    let inputs = PrBodyInputs { merge_readiness: ev, ..full_inputs_default(&job) };
    let body = compose_pr_body(&inputs);
    // The Overmind Evidence section carries the bullets.
    let evidence_offset = body.find("## Overmind Evidence").unwrap();
    let evidence_section = &body[evidence_offset..];
    assert!(evidence_section.contains("- merge-readiness:"));
    assert!(evidence_section.contains("- required-checks-observed:"));
    assert!(evidence_section.contains("- validation-status:"));
    assert!(evidence_section.contains("- review-approval: not-observed"));
    assert!(evidence_section.contains("- audit: job_id="));
    // The fenced JSON block is present, single-line content.
    assert!(evidence_section.contains("```json\n"));
    // Parse the JSON block back to verify it's machine-parseable (AC3).
    let json_start = evidence_section.find("```json\n").unwrap() + "```json\n".len();
    let json_end = evidence_section[json_start..].find("\n```").unwrap();
    let json_inner = &evidence_section[json_start..json_start + json_end];
    let v: serde_json::Value = serde_json::from_str(json_inner).unwrap();
    assert_eq!(v["status"], "policy_missing");
}
```

- [ ] **Step 4.3: Tests + gates + commit**

---

## Task 5: CONTEXT.md term + docs guard

**Files:** `CONTEXT.md` + `crates/master/tests/docs.rs`.

- [ ] **Step 5.1: Docs guard test FIRST**

```rust
#[test]
fn context_defines_merge_readiness_evidence_after_follow_up_dedup_guard() {
    let s = std::fs::read_to_string("../../CONTEXT.md")
        .expect("CONTEXT.md must be readable");
    let mre = s
        .find("**Merge Readiness Evidence**:")
        .expect("CONTEXT.md must define 'Merge Readiness Evidence'");
    let prior = s
        .find("**Follow-up Dedup Guard**:")
        .expect("CONTEXT.md must define 'Follow-up Dedup Guard'");
    let ddg = s
        .find("**Duplicate-Dispatch Guard**:")
        .expect("CONTEXT.md must define 'Duplicate-Dispatch Guard'");
    assert!(
        mre > prior,
        "Merge Readiness Evidence must appear AFTER Follow-up Dedup Guard"
    );
    assert!(
        mre < ddg,
        "Merge Readiness Evidence must appear BEFORE Duplicate-Dispatch Guard"
    );
    let term_section = &s[mre..];
    let avoid_offset = term_section
        .find("_Avoid_:")
        .expect("term must include _Avoid_:");
    assert!(avoid_offset < 3500, "_Avoid_: within 3500 chars");
    let body = &term_section[..avoid_offset];
    assert!(body.contains("MergeReadinessStatus"));
    assert!(body.contains("policy_missing"));
    assert!(body.contains("not_ready"));
    assert!(body.contains("ready"));
}
```

- [ ] **Step 5.2: Add the CONTEXT.md term** (single dense paragraph, house style) covering:
  - Phase-2/Slice-4.4 + Issue #88 + pure module `merge_readiness_evidence`.
  - 3-variant closed enum `MergeReadinessStatus { Ready | NotReady | PolicyMissing }`.
  - 7-field `MergeReadinessEvidence` struct.
  - Pure builder + dual renderer.
  - Rendered into the existing "## Overmind Evidence" section (NOT a new section; preserves the 8-section frozen contract).
  - D6 hardcoded 4 missing classes (Phase 2 always PolicyMissing).
  - AC4/AC5 — observation + rendering only, NO auto-merge.
  - `_Avoid_:` clause: "merge gate, auto-merge engine, merge eligibility check, merge policy evaluator".

- [ ] **Step 5.3: Tests + commit**

---

## Task 6: Acceptance integration tests

**Files:** Create `crates/master/tests/merge_readiness_evidence.rs`.

- [ ] **Step 6.1: 3 AC tests**

```rust
//! Acceptance integration tests for Issue #88 — Merge Readiness Evidence.
use overmind::merge_readiness_evidence::{
    build_merge_readiness_evidence, render_merge_readiness_json,
    render_merge_readiness_lines, MergeReadinessEvidence, MergeReadinessStatus,
};
use overmind::stage::{StageId, StageOutput, StageStatus};
use overmind::state::JobRow;

fn jr() -> JobRow {
    JobRow {
        job_id: "job-88".into(),
        attempt_id: "job-88-1".into(),
        issue_number: 88,
        state: "reviewable".into(),
        workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
        workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef".into(),
        account: "acct-1".into(),
        lane: "lane-0".into(),
        stage: "verify".into(),
        workpad_comment_id: "1001".into(),
        created_at: "2026-05-25T00:00:00Z".into(),
        updated_at: "2026-05-25T00:00:00Z".into(),
        worktree_path: None,
        container_id: None,
        stage_output_path: None,
        branch_name: Some("overmind/issue-88".into()),
        pr_number: None,
        pr_url: None,
        last_heartbeat_at: None,
    }
}

fn stage(stage_id: StageId, status: StageStatus, evidence: Vec<&str>) -> StageOutput {
    StageOutput {
        stage: stage_id,
        status,
        summary: "s".into(),
        evidence: evidence.iter().map(|s| s.to_string()).collect(),
        next_action: "n".into(),
        follow_up_requests: vec![],
        workpad_update: serde_json::json!({}),
        error: None,
    }
}

#[test]
fn ac1_ready_case_renders_status_ready_in_bullets_and_json_when_no_missing_policy() {
    // Construct an evidence manually that has empty missing_policy_inputs
    // — testing the Ready code path even though Phase 2 always carries
    // the four classes (this proves the builder honors the contract).
    let ev = MergeReadinessEvidence {
        status: MergeReadinessStatus::Ready,
        required_checks_observed: vec!["lint + cargo + cidr".into()],
        validation_status: "verify=success".into(),
        review_approval_placeholder: "not-observed (#89 will populate)".into(),
        risk_summary: "none reported".into(),
        rollback_note: "not provided".into(),
        missing_policy_inputs: vec![],
        audit: overmind::merge_readiness_evidence::AuditIdentifiers {
            job_id: "job-test".into(),
            attempt_id: "att".into(),
            branch_name: "br".into(),
            pr_number: Some(1),
            workflow_ref: "ref".into(),
            workflow_hash: "hash".into(),
        },
    };
    let lines = render_merge_readiness_lines(&ev).join("\n");
    assert!(lines.contains("merge-readiness: ready"));
    let json = render_merge_readiness_json(&ev);
    assert!(json.contains("\"status\":\"ready\""));
}

#[test]
fn ac2_not_ready_case_renders_when_verify_failed() {
    let job = jr();
    let p = stage(StageId::Plan, StageStatus::Success, vec![]);
    let e = stage(StageId::Execute, StageStatus::Success, vec![]);
    let v = stage(StageId::Verify, StageStatus::Failed, vec![]);
    let ev = build_merge_readiness_evidence(&job, Some(&p), Some(&e), Some(&v));
    assert_eq!(ev.status, MergeReadinessStatus::NotReady);
    let lines = render_merge_readiness_lines(&ev).join("\n");
    assert!(lines.contains("merge-readiness: not_ready"));
    assert!(lines.contains("validation-status: verify=failed"));
}

#[test]
fn ac3_policy_missing_case_is_phase_2_default() {
    let job = jr();
    let p = stage(StageId::Plan, StageStatus::Success, vec![]);
    let e = stage(StageId::Execute, StageStatus::Success, vec!["risk-notes: low"]);
    let v = stage(StageId::Verify, StageStatus::Success, vec!["check-passed: lint + cargo + cidr"]);
    let ev = build_merge_readiness_evidence(&job, Some(&p), Some(&e), Some(&v));
    // (D6) Phase 2 always reports PolicyMissing.
    assert_eq!(ev.status, MergeReadinessStatus::PolicyMissing);
    assert_eq!(ev.missing_policy_inputs.len(), 4);
    let lines = render_merge_readiness_lines(&ev).join("\n");
    assert!(lines.contains("merge-readiness: policy_missing"));
    assert!(lines.contains("required-checks-observed: lint + cargo + cidr"));
    // (AC5) Missing policy inputs are REPORTED as missing, never permission.
    assert!(lines.contains("missing-policy-inputs: required_checks_list, approval_rules, rollback_plan, audit_log_target"));
}

#[test]
fn ac4_module_contains_no_gh_pr_merge_invocation() {
    // (AC4) — observe-only contract. Static check: the module
    // SHOULD NOT contain a "gh pr merge" string. (Read the file at
    // compile time via include_str!.)
    let src = include_str!("../src/merge_readiness_evidence.rs");
    assert!(!src.contains("gh pr merge"), "merge_readiness module must not invoke gh pr merge");
    assert!(!src.contains("--auto-merge"), "merge_readiness module must not pass --auto-merge");
}

#[test]
fn ac6_json_block_is_machine_parseable() {
    let job = jr();
    let p = stage(StageId::Plan, StageStatus::Success, vec![]);
    let e = stage(StageId::Execute, StageStatus::Success, vec![]);
    let v = stage(StageId::Verify, StageStatus::Success, vec![]);
    let ev = build_merge_readiness_evidence(&job, Some(&p), Some(&e), Some(&v));
    let json = render_merge_readiness_json(&ev);
    // Extract inner JSON (between the fences).
    let inner = json.lines().nth(1).expect("inner JSON line");
    let v: serde_json::Value = serde_json::from_str(inner).unwrap();
    assert!(v["status"].is_string());
    assert!(v["required_checks_observed"].is_array());
    assert!(v["missing_policy_inputs"].is_array());
    assert!(v["audit"]["job_id"].is_string());
}
```

- [ ] **Step 6.2: Run + commit**

Expected workspace post-#88: ~920/0/1 (902 baseline + 3 module-skel tests + 6 builder/renderer tests + 1 docs guard + 2 pr_lifecycle integration + 5 AC integration = ~919).

## Self-Review

- AC1 → Task 3 (Overmind Evidence section extension).
- AC2 → Task 2 (builder + 7-field struct) + acceptance tests.
- AC3 → Task 2 (`render_merge_readiness_json`) + `ac6_json_block_is_machine_parseable`.
- AC4 → Task 6 (`ac4_module_contains_no_gh_pr_merge_invocation` static check).
- AC5 → D6 + `ac3_policy_missing_case_is_phase_2_default` (4 missing classes ALWAYS reported, never permission).
- AC6 → 3 status-named AC tests + 5 module tests + 6 builder/renderer tests.

Phase-2c freeze preserved. No state.rs change. No WorkpadClaim change. No 13/14/16-site update. Smaller blast radius than #87/#90.
