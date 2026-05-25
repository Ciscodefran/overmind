# Issue #89 — Phase 2 / Slice 4.5: Policy-gated Auto-merge Dry-Run Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:subagent-driven-development or superpowers:executing-plans.

**Goal:** Define and implement a PURE policy-gated dry-run evaluator that consumes #88's `MergeReadinessEvidence` + explicit `PolicyInputs` and returns a closed `DryRunVerdict { Eligible | NotEligible(Vec<NotEligibleReason>) | PolicyMissing(Vec<MissingPolicyClass>) }`. **NEVER merges** — observation-only, dry-run by contract. Missing policy → missing evidence, never permission. A new CLI verb `overmind dry-run-merge <issue>` reads the parent Workpad's JobRow + Stage Outputs, calls #88's builder to derive evidence, runs the evaluator with operator-supplied (or absent) policy inputs, writes a structured audit record to the parent Workpad's new `dry_run_audit` field, and prints the verdict to stdout. No `gh pr merge` call, no `--auto-merge` flag, no merge-eligibility branching gating any other code path.

**Architecture:** Single new pure module `crates/master/src/auto_merge_dry_run.rs` carrying (a) closed enums `DryRunVerdict`, `NotEligibleReason`, `MissingPolicyClass` + the `PolicyInputs` and `DryRunAudit` structs; (b) the pure `evaluate_dry_run(evidence: &MergeReadinessEvidence, policy: Option<&PolicyInputs>) -> DryRunVerdict` function; (c) pure renderers `render_dry_run_lines(verdict, audit)` + `render_dry_run_json(audit)`. The async orchestrator `run_dry_run_merge(parent_issue, store, state)` reads the parent's JobRow + reconstructs the Stage Outputs (or accepts pre-read evidence; both supported via overloads), calls #88's builder, the pure evaluator, and writes the typed audit to `WorkpadClaim.dry_run_audit: Option<DryRunAudit>`. New CLI verb `dry-run-merge <issue> [--policy-config <path>]` — `--policy-config` is OPTIONAL; absent = `PolicyMissing` verdict (the typical Phase 2 path). Workpad body gains a `## Dry-Run Merge Audit` section. CONTEXT.md term + docs guard. No state.rs schema, no migration, no auto-merge code path.

**Tech Stack:** Rust 1.x, `serde` + `serde_json`, `chrono` for the audit timestamp. No new external deps.

---

## Spec Reference (AC verbatim)

- AC1: PRD/contract defines required policy inputs: required checks, approval rules, rollback expectations, audit logging.
- AC2: Evaluator returns `eligible`, `not_eligible`, or `policy_missing` with typed reasons.
- AC3: Evaluator consumes merge-readiness evidence, NOT prose scraping.
- AC4: Evaluator writes audit evidence to Workpad/PR output WITHOUT exposing secrets.
- AC5: No code path merges a PR by default OR as part of dry-run.
- AC6: Tests prove dry-run never calls merge AND correctly handles eligible/not-eligible/policy-missing.

Parent: #43. Blocked by: #88 ✅ MERGED (commit `265fd8e`).

## Scope Decisions

- **D1 — closed `DryRunVerdict` (3-variant)** with typed reasons inline:
  ```rust
  pub enum DryRunVerdict {
      Eligible,
      NotEligible { reasons: Vec<NotEligibleReason> },
      PolicyMissing { classes: Vec<MissingPolicyClass> },
  }
  ```
  Snake_case wire (`serde(tag = "verdict", content = "reasons" | "classes")`). The `reasons`/`classes` Vec is the typed-reason carrier (AC2).

- **D2 — `NotEligibleReason` enum (closed)**:
  ```rust
  pub enum NotEligibleReason {
      ValidationFailed,                                     // verify=failed
      RequiredCheckMissing { check: String },               // policy required N but evidence shows it not observed
      ReviewApprovalNotObserved,                            // placeholder until real review observation
      RollbackPlanIncomplete,                               // policy required rollback but rollback_note = "not provided"
      RiskUnacceptable { detail: String },                  // policy threshold exceeded; "detail" is operator-safe summary
  }
  ```

- **D3 — `MissingPolicyClass` enum (closed)** mirrors #88's four hardcoded classes:
  ```rust
  pub enum MissingPolicyClass {
      RequiredChecksList,
      ApprovalRules,
      RollbackPlan,
      AuditLogTarget,
  }
  ```

- **D4 — `PolicyInputs` struct** (AC1 — the four required input classes):
  ```rust
  pub struct PolicyInputs {
      pub required_checks: Vec<String>,        // e.g. ["lint + cargo + cidr"]
      pub approval_rules: ApprovalRules,        // who/how many approvals
      pub rollback_expectations: RollbackExpectations, // mandatory rollback fields
      pub audit_log_target: String,             // operator-safe identifier (no creds)
  }
  pub struct ApprovalRules {
      pub min_approvals: u32,
      pub from_codeowners_only: bool,
  }
  pub struct RollbackExpectations {
      pub require_rollback_note: bool,
      pub require_revert_command: bool,
  }
  ```
  Serde `deny_unknown_fields` + snake_case. The operator constructs this from a config file (loading is OUT OF SCOPE — see D11) or programmatically.

- **D5 — `DryRunAudit` struct** (AC4 — what gets persisted on Workpad):
  ```rust
  pub struct DryRunAudit {
      pub verdict: DryRunVerdict,
      pub evidence_status: MergeReadinessStatus,  // mirrors the evidence's status at evaluation time
      pub evaluator_at: String,                    // RFC3339-millis timestamp
      pub policy_provided: bool,                   // false when None was passed
      pub policy_hash: Option<String>,             // sha256(serde_json(policy))[..16] when Some — for audit reproducibility
  }
  ```
  Operator-safe by construction — NO credentials, NO file paths, NO secrets pass through. AC4 satisfied structurally.

- **D6 — pure evaluator precedence** (in `evaluate_dry_run`):
  1. `policy.is_none()` → `PolicyMissing { classes: ALL FOUR }`.
  2. `evidence.status == NotReady` → `NotEligible { reasons: [ValidationFailed] }`.
  3. `evidence.status == PolicyMissing` → mirror to `PolicyMissing` with the classes from `evidence.missing_policy_inputs`.
  4. For each `policy.required_checks[i]`: if not in `evidence.required_checks_observed` → push `RequiredCheckMissing { check: i.clone() }`.
  5. `policy.approval_rules.min_approvals > 0` AND `evidence.review_approval_placeholder == "not-observed (#89 will populate)"` → push `ReviewApprovalNotObserved`.
  6. `policy.rollback_expectations.require_rollback_note` AND `evidence.rollback_note == "not provided"` → push `RollbackPlanIncomplete`.
  7. If `reasons` accumulator non-empty → `NotEligible { reasons }`. Else → `Eligible`.

- **D7 — NO merge call anywhere**: the module/CLI verb/orchestrator NEVER invokes `gh pr merge` / `--auto-merge` / any merge mutation. Static-source test pins this (mirrors #88 AC4).

- **D8 — `WorkpadClaim.dry_run_audit: Option<DryRunAudit>`** field (additive, skip-if-none). The 14-16 WorkpadClaim struct-literal sites get the additive `dry_run_audit: None,` line.

- **D9 — New CLI verb** `overmind dry-run-merge <issue-number> [--policy-config <path>]` per clap-v4 derive idiom (matching #87's `CreateFollowUpIssues` shape).

- **D10 — Policy loading from config is OPTIONAL for #89:** if `--policy-config` is provided, the file is read as JSON + parsed as `PolicyInputs`. Absent → `None` → `PolicyMissing` verdict (the default Phase-2 path). Loading is a thin io shell; the evaluator stays pure.

- **D11 — Workpad body section `## Dry-Run Merge Audit`** rendered below the existing `## Created Follow-Ups` / `## Held Follow-Ups` sections from #87/#90. Format:
  ```
  ## Dry-Run Merge Audit
  - verdict: eligible / not_eligible / policy_missing
  - evidence-status: ready / not_ready / policy_missing
  - evaluator-at: <RFC3339>
  - policy-provided: true/false
  - policy-hash: <sha256[..16]> (when policy provided)
  - reasons/classes: <comma-separated list>
  ```
  Plus a single-line fenced ```json block (D11 fence-safety from #88).

- **D12 — CONTEXT.md term "Auto-merge Dry-Run"** positioned AFTER "Merge Readiness Evidence" (#88's term) and BEFORE "Duplicate-Dispatch Guard". Docs guard pins position + 4 anchor strings (`DryRunVerdict`, `eligible`, `not_eligible`, `policy_missing`).

- **D13 — Phase-2c freeze preserved.** No state.rs, no reconciliation, no migration. Static-source AC4 test verifies the module never contains `gh pr merge` / `--auto-merge`.

## File Structure

**New files:**
- `crates/master/src/auto_merge_dry_run.rs` — pure module + unit tests.
- `crates/master/tests/auto_merge_dry_run.rs` — acceptance integration tests (6 AC-named).
- `docs/superpowers/plans/2026-05-25-issue-89-policy-gated-auto-merge-dry-run.md` — this plan.

**Modified:**
- `crates/master/src/lib.rs` — `pub mod auto_merge_dry_run;`.
- `crates/master/src/workpad.rs` — add `dry_run_audit: Option<DryRunAudit>` field + render the section in `render_workpad_body`.
- `crates/master/src/plan_gate.rs::write_workpad` — add `dry_run_audit: Option<Option<DryRunAudit>>` arg + extend `preserved_carry_forwards` to a 5-tuple. Thread through 6 call sites + every `WorkpadClaim { ... }` struct-literal site (16 sites — same enumeration as #87/#90).
- `crates/master/src/main.rs` — new `Commands::DryRunMerge { issue_number, repo_path, policy_config }` variant + handler.
- `crates/master/tests/docs.rs` — new docs guard `context_defines_auto_merge_dry_run_after_merge_readiness_evidence`.
- `CONTEXT.md` — new "Auto-merge Dry-Run" term.

**Byte-frozen:**
- All Phase-2c production (state.rs, reconciliation.rs, dispatch_guard.rs, dispatch.rs, worker_recovery.rs, stage_output_trust.rs, execute_handoff.rs, verify.rs, workflow.rs, lane.rs).
- `gate_stage` body in plan_gate.rs.
- `merge_readiness_evidence.rs`, `follow_up_validation.rs`, `follow_up_issue_creation.rs` (#88/#87/#90 surfaces — additive consumption only, no edits to those modules).
- `slice71_e2e.sh`..`slice77_e2e.sh`.

**Baseline (origin/main 265fd8e):** 923/0/1. Post-#89 expected: ~945/0/1 (≈22 new tests).

---

## Task 1: Module skeleton + closed enums + structs + serde round-trip

**Files:** Create `crates/master/src/auto_merge_dry_run.rs`. Modify `crates/master/src/lib.rs`.

- [ ] **Step 1.1: Module skeleton + types**

```rust
//! Auto-merge Dry-Run — Issue #89.
//!
//! Policy-gated, OBSERVATION-ONLY evaluator that consumes #88's
//! `MergeReadinessEvidence` and explicit `PolicyInputs` and returns
//! a closed `DryRunVerdict`. NEVER calls `gh pr merge`. Missing
//! policy → missing evidence (`PolicyMissing` verdict), never
//! permission to proceed.
//!
//! Phase 2 stays maintainer-owned: this is a dry-run by contract.
//! A future slice may layer real auto-merge on top, but #89 itself
//! cannot perform the merge.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum DryRunVerdict {
    Eligible,
    NotEligible { reasons: Vec<NotEligibleReason> },
    PolicyMissing { classes: Vec<MissingPolicyClass> },
}

impl DryRunVerdict {
    pub fn as_str(&self) -> &'static str {
        match self {
            DryRunVerdict::Eligible => "eligible",
            DryRunVerdict::NotEligible { .. } => "not_eligible",
            DryRunVerdict::PolicyMissing { .. } => "policy_missing",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", content = "details", rename_all = "snake_case")]
pub enum NotEligibleReason {
    ValidationFailed,
    RequiredCheckMissing { check: String },
    ReviewApprovalNotObserved,
    RollbackPlanIncomplete,
    RiskUnacceptable { detail: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingPolicyClass {
    RequiredChecksList,
    ApprovalRules,
    RollbackPlan,
    AuditLogTarget,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalRules {
    pub min_approvals: u32,
    pub from_codeowners_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RollbackExpectations {
    pub require_rollback_note: bool,
    pub require_revert_command: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyInputs {
    pub required_checks: Vec<String>,
    pub approval_rules: ApprovalRules,
    pub rollback_expectations: RollbackExpectations,
    pub audit_log_target: String,
}

impl PolicyInputs {
    #[cfg(test)]
    pub fn for_test() -> Self {
        Self {
            required_checks: vec!["lint + cargo + cidr".into()],
            approval_rules: ApprovalRules {
                min_approvals: 1,
                from_codeowners_only: false,
            },
            rollback_expectations: RollbackExpectations {
                require_rollback_note: true,
                require_revert_command: false,
            },
            audit_log_target: "github://Ciscodefran/overmind/audit-merge".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DryRunAudit {
    pub verdict: DryRunVerdict,
    pub evidence_status: crate::merge_readiness_evidence::MergeReadinessStatus,
    pub evaluator_at: String,
    pub policy_provided: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_hash: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dry_run_verdict_serializes_snake_case_with_typed_reasons() {
        let v = DryRunVerdict::Eligible;
        assert!(serde_json::to_string(&v).unwrap().contains("eligible"));
        let v = DryRunVerdict::NotEligible {
            reasons: vec![
                NotEligibleReason::ValidationFailed,
                NotEligibleReason::RequiredCheckMissing { check: "x".into() },
            ],
        };
        let s = serde_json::to_string(&v).unwrap();
        assert!(s.contains("not_eligible"));
        assert!(s.contains("validation_failed"));
        assert!(s.contains("required_check_missing"));
        assert!(s.contains("\"check\":\"x\""));
    }

    #[test]
    fn policy_inputs_round_trips() {
        let p = PolicyInputs::for_test();
        let s = serde_json::to_string(&p).unwrap();
        let back: PolicyInputs = serde_json::from_str(&s).unwrap();
        assert_eq!(back, p);
        // deny_unknown_fields.
        let bad = format!("{}{}", &s[..s.len() - 1], r#","sneaky":1}"#);
        assert!(serde_json::from_str::<PolicyInputs>(&bad).is_err());
    }

    #[test]
    fn audit_round_trips_with_optional_policy_hash() {
        let a = DryRunAudit {
            verdict: DryRunVerdict::PolicyMissing {
                classes: vec![MissingPolicyClass::RequiredChecksList],
            },
            evidence_status: crate::merge_readiness_evidence::MergeReadinessStatus::PolicyMissing,
            evaluator_at: "2026-05-25T00:00:00.000Z".into(),
            policy_provided: false,
            policy_hash: None,
        };
        let s = serde_json::to_string(&a).unwrap();
        assert!(!s.contains("policy_hash")); // skip-if-none.
        let back: DryRunAudit = serde_json::from_str(&s).unwrap();
        assert_eq!(back, a);
    }
}
```

- [ ] **Step 1.2: Wire into lib.rs.** Add `pub mod auto_merge_dry_run;` alphabetically (between `amqp` and `bootstrap`).

- [ ] **Step 1.3: Tests + gates clean + commit.** Expected: 923 + 3 = 926.

---

## Task 2: Pure evaluator + dual renderer

**Files:** `crates/master/src/auto_merge_dry_run.rs` (additive).

- [ ] **Step 2.1: Tests for evaluator + renderers**

```rust
    use crate::merge_readiness_evidence::{
        AuditIdentifiers, MergeReadinessEvidence, MergeReadinessStatus,
    };

    fn ev(
        status: MergeReadinessStatus,
        checks: Vec<&str>,
        validation: &str,
        review: &str,
        rollback: &str,
        missing: Vec<&str>,
    ) -> MergeReadinessEvidence {
        MergeReadinessEvidence {
            status,
            required_checks_observed: checks.iter().map(|s| s.to_string()).collect(),
            validation_status: validation.into(),
            review_approval_placeholder: review.into(),
            risk_summary: "none reported".into(),
            rollback_note: rollback.into(),
            missing_policy_inputs: missing.iter().map(|s| s.to_string()).collect(),
            audit: AuditIdentifiers {
                job_id: "job-89".into(),
                attempt_id: "job-89-1".into(),
                branch_name: "overmind/issue-89".into(),
                pr_number: None,
                workflow_ref: "ref".into(),
                workflow_hash: "hash".into(),
            },
        }
    }

    #[test]
    fn evaluate_returns_policy_missing_when_policy_is_none() {
        let e = ev(
            MergeReadinessStatus::Ready,
            vec!["lint + cargo + cidr"],
            "verify=success",
            "not-observed (#89 will populate)",
            "git revert HEAD",
            vec![],
        );
        let v = evaluate_dry_run(&e, None);
        match v {
            DryRunVerdict::PolicyMissing { classes } => {
                assert_eq!(classes.len(), 4);
                assert!(classes.contains(&MissingPolicyClass::RequiredChecksList));
                assert!(classes.contains(&MissingPolicyClass::ApprovalRules));
                assert!(classes.contains(&MissingPolicyClass::RollbackPlan));
                assert!(classes.contains(&MissingPolicyClass::AuditLogTarget));
            }
            other => panic!("expected PolicyMissing, got {other:?}"),
        }
    }

    #[test]
    fn evaluate_returns_not_eligible_when_evidence_status_is_not_ready() {
        let e = ev(
            MergeReadinessStatus::NotReady,
            vec![],
            "verify=failed",
            "not-observed (#89 will populate)",
            "not provided",
            vec![],
        );
        let policy = PolicyInputs::for_test();
        let v = evaluate_dry_run(&e, Some(&policy));
        match v {
            DryRunVerdict::NotEligible { reasons } => {
                assert!(reasons
                    .iter()
                    .any(|r| matches!(r, NotEligibleReason::ValidationFailed)));
            }
            other => panic!("expected NotEligible, got {other:?}"),
        }
    }

    #[test]
    fn evaluate_returns_policy_missing_when_evidence_status_is_policy_missing_with_classes() {
        let e = ev(
            MergeReadinessStatus::PolicyMissing,
            vec!["lint + cargo + cidr"],
            "verify=success",
            "not-observed (#89 will populate)",
            "git revert HEAD",
            vec![
                "required_checks_list",
                "approval_rules",
                "rollback_plan",
                "audit_log_target",
            ],
        );
        let policy = PolicyInputs::for_test();
        let v = evaluate_dry_run(&e, Some(&policy));
        match v {
            DryRunVerdict::PolicyMissing { classes } => {
                assert_eq!(classes.len(), 4);
            }
            other => panic!("expected PolicyMissing, got {other:?}"),
        }
    }

    #[test]
    fn evaluate_aggregates_typed_reasons_when_multiple_policy_checks_fail() {
        let e = ev(
            MergeReadinessStatus::Ready,
            vec![],
            "verify=success",
            "not-observed (#89 will populate)",
            "not provided",
            vec![],
        );
        let policy = PolicyInputs::for_test();
        let v = evaluate_dry_run(&e, Some(&policy));
        match v {
            DryRunVerdict::NotEligible { reasons } => {
                assert!(reasons.iter().any(|r| matches!(
                    r,
                    NotEligibleReason::RequiredCheckMissing { check }
                        if check == "lint + cargo + cidr"
                )));
                assert!(reasons
                    .iter()
                    .any(|r| matches!(r, NotEligibleReason::ReviewApprovalNotObserved)));
                assert!(reasons
                    .iter()
                    .any(|r| matches!(r, NotEligibleReason::RollbackPlanIncomplete)));
            }
            other => panic!("expected NotEligible, got {other:?}"),
        }
    }

    #[test]
    fn evaluate_returns_eligible_only_when_every_check_passes() {
        let e = ev(
            MergeReadinessStatus::Ready,
            vec!["lint + cargo + cidr"],
            "verify=success",
            // Simulate a future world where review was observed —
            // override the placeholder string.
            "review observed: 1 approval from @ci",
            "git revert HEAD",
            vec![],
        );
        let policy = PolicyInputs::for_test();
        let v = evaluate_dry_run(&e, Some(&policy));
        assert_eq!(v, DryRunVerdict::Eligible);
    }

    #[test]
    fn render_lines_emits_canonical_order_with_verdict_first() {
        let audit = DryRunAudit {
            verdict: DryRunVerdict::PolicyMissing {
                classes: vec![
                    MissingPolicyClass::RequiredChecksList,
                    MissingPolicyClass::ApprovalRules,
                ],
            },
            evidence_status: MergeReadinessStatus::PolicyMissing,
            evaluator_at: "2026-05-25T00:00:00.000Z".into(),
            policy_provided: false,
            policy_hash: None,
        };
        let lines = render_dry_run_lines(&audit);
        let s = lines.join("\n");
        assert!(s.contains("- dry-run-verdict: policy_missing"));
        assert!(s.contains("- evidence-status: policy_missing"));
        assert!(s.contains("- evaluator-at: 2026-05-25T00:00:00.000Z"));
        assert!(s.contains("- policy-provided: false"));
        assert!(s.contains("required_checks_list"));
        assert!(s.contains("approval_rules"));
    }

    #[test]
    fn render_json_emits_single_line_fenced_block() {
        let audit = DryRunAudit {
            verdict: DryRunVerdict::Eligible,
            evidence_status: MergeReadinessStatus::Ready,
            evaluator_at: "2026-05-25T00:00:00.000Z".into(),
            policy_provided: true,
            policy_hash: Some("abc1234567890def".into()),
        };
        let s = render_dry_run_json(&audit);
        assert!(s.starts_with("```json\n"));
        assert!(s.trim_end().ends_with("```"));
        let inner = s.lines().nth(1).unwrap();
        let v: serde_json::Value = serde_json::from_str(inner).unwrap();
        assert_eq!(v["verdict"]["verdict"], "eligible");
        assert_eq!(v["evidence_status"], "ready");
    }
```

- [ ] **Step 2.2: Implement the evaluator + renderers**

```rust
use sha2::{Digest, Sha256};

pub fn evaluate_dry_run(
    evidence: &crate::merge_readiness_evidence::MergeReadinessEvidence,
    policy: Option<&PolicyInputs>,
) -> DryRunVerdict {
    use crate::merge_readiness_evidence::MergeReadinessStatus;

    // D6 Rule 1: no policy → PolicyMissing with all 4 classes.
    let Some(policy) = policy else {
        return DryRunVerdict::PolicyMissing {
            classes: vec![
                MissingPolicyClass::RequiredChecksList,
                MissingPolicyClass::ApprovalRules,
                MissingPolicyClass::RollbackPlan,
                MissingPolicyClass::AuditLogTarget,
            ],
        };
    };

    // D6 Rule 2: evidence NotReady → NotEligible with ValidationFailed.
    if evidence.status == MergeReadinessStatus::NotReady {
        return DryRunVerdict::NotEligible {
            reasons: vec![NotEligibleReason::ValidationFailed],
        };
    }

    // D6 Rule 3: evidence PolicyMissing → mirror to PolicyMissing with
    // classes derived from evidence.missing_policy_inputs.
    if evidence.status == MergeReadinessStatus::PolicyMissing {
        let mut classes = Vec::new();
        for m in &evidence.missing_policy_inputs {
            match m.as_str() {
                "required_checks_list" => classes.push(MissingPolicyClass::RequiredChecksList),
                "approval_rules" => classes.push(MissingPolicyClass::ApprovalRules),
                "rollback_plan" => classes.push(MissingPolicyClass::RollbackPlan),
                "audit_log_target" => classes.push(MissingPolicyClass::AuditLogTarget),
                _ => {} // unknown class → ignore (forward-compat).
            }
        }
        return DryRunVerdict::PolicyMissing { classes };
    }

    // D6 Rules 4-6: aggregate typed reasons against the supplied policy.
    let mut reasons = Vec::new();

    // Rule 4: required-check coverage.
    for required in &policy.required_checks {
        if !evidence
            .required_checks_observed
            .iter()
            .any(|c| c == required)
        {
            reasons.push(NotEligibleReason::RequiredCheckMissing {
                check: required.clone(),
            });
        }
    }

    // Rule 5: review/approval placeholder check.
    if policy.approval_rules.min_approvals > 0
        && evidence.review_approval_placeholder == "not-observed (#89 will populate)"
    {
        reasons.push(NotEligibleReason::ReviewApprovalNotObserved);
    }

    // Rule 6: rollback plan check.
    if policy.rollback_expectations.require_rollback_note
        && evidence.rollback_note == "not provided"
    {
        reasons.push(NotEligibleReason::RollbackPlanIncomplete);
    }

    // D6 Rule 7: aggregate → NotEligible OR Eligible.
    if reasons.is_empty() {
        DryRunVerdict::Eligible
    } else {
        DryRunVerdict::NotEligible { reasons }
    }
}

pub fn policy_hash(policy: &PolicyInputs) -> String {
    let s = serde_json::to_string(policy).expect("PolicyInputs serializable");
    let mut h = Sha256::new();
    h.update(s.as_bytes());
    let digest = h.finalize();
    use std::fmt::Write as _;
    let mut out = String::with_capacity(16);
    for b in &digest[..8] {
        let _ = write!(out, "{:02x}", b);
    }
    out
}

pub fn render_dry_run_lines(audit: &DryRunAudit) -> Vec<String> {
    let mut out = Vec::new();
    out.push(format!("- dry-run-verdict: {}", audit.verdict.as_str()));
    out.push(format!(
        "- evidence-status: {}",
        audit.evidence_status.as_str()
    ));
    out.push(format!("- evaluator-at: {}", audit.evaluator_at));
    out.push(format!(
        "- policy-provided: {}",
        if audit.policy_provided { "true" } else { "false" }
    ));
    if let Some(h) = &audit.policy_hash {
        out.push(format!("- policy-hash: {h}"));
    }
    let reasons_or_classes = match &audit.verdict {
        DryRunVerdict::Eligible => String::new(),
        DryRunVerdict::NotEligible { reasons } => {
            let mut acc = Vec::new();
            for r in reasons {
                acc.push(match r {
                    NotEligibleReason::ValidationFailed => "validation_failed".to_string(),
                    NotEligibleReason::RequiredCheckMissing { check } => {
                        format!("required_check_missing({check})")
                    }
                    NotEligibleReason::ReviewApprovalNotObserved => {
                        "review_approval_not_observed".to_string()
                    }
                    NotEligibleReason::RollbackPlanIncomplete => {
                        "rollback_plan_incomplete".to_string()
                    }
                    NotEligibleReason::RiskUnacceptable { detail } => {
                        format!("risk_unacceptable({detail})")
                    }
                });
            }
            acc.join(", ")
        }
        DryRunVerdict::PolicyMissing { classes } => {
            let mut acc = Vec::new();
            for c in classes {
                acc.push(match c {
                    MissingPolicyClass::RequiredChecksList => "required_checks_list",
                    MissingPolicyClass::ApprovalRules => "approval_rules",
                    MissingPolicyClass::RollbackPlan => "rollback_plan",
                    MissingPolicyClass::AuditLogTarget => "audit_log_target",
                });
            }
            acc.join(", ")
        }
    };
    if !reasons_or_classes.is_empty() {
        out.push(format!("- reasons-or-classes: {reasons_or_classes}"));
    }
    out
}

pub fn render_dry_run_json(audit: &DryRunAudit) -> String {
    let json = serde_json::to_string(audit).expect("DryRunAudit serializable");
    format!("```json\n{json}\n```")
}
```

- [ ] **Step 2.3: Tests + gates + commit.** Expected: 926 + 7 = 933.

---

## Task 3: WorkpadClaim.dry_run_audit + 16-site update + write_workpad signature

**Goal:** Mirror #87/#90's additive WorkpadClaim field pattern. write_workpad gains a 5th preservation slot.

- [ ] **Step 3.1: Add `dry_run_audit: Option<DryRunAudit>` to WorkpadClaim** with `#[serde(default, skip_serializing_if = "Option::is_none")]`. Update the `claim()` test helper.

- [ ] **Step 3.2: Update 14-16 `WorkpadClaim { ... }` struct-literal sites** with `dry_run_audit: None,` (re-grep via `grep -rn "WorkpadClaim {" crates/master/`).

- [ ] **Step 3.3: Extend `write_workpad` signature** with `dry_run_audit: Option<Option<DryRunAudit>>` arg. Extend `preserved_carry_forwards` to a 5-tuple. Thread `None` through 6 call sites.

- [ ] **Step 3.4: Build + workspace tests still ≥933 + commit.**

---

## Task 4: CLI verb `dry-run-merge <issue> [--policy-config <path>]` + orchestrator

**Files:** `crates/master/src/auto_merge_dry_run.rs` (orchestrator + 3 tests) + `crates/master/src/main.rs` (clap-v4 derive variant + handler).

- [ ] **Step 4.1: Implement `run_dry_run_merge(parent_issue, evidence, policy, store) -> Result<DryRunAudit>`** — pure orchestrator (no gh I/O). Reads the Workpad, builds the audit, writes it back. Returns the audit for the CLI to print.

```rust
fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub async fn run_dry_run_merge(
    parent_issue: u64,
    evidence: &crate::merge_readiness_evidence::MergeReadinessEvidence,
    policy: Option<&PolicyInputs>,
    store: &dyn crate::workpad::WorkpadStore,
) -> anyhow::Result<DryRunAudit> {
    use anyhow::Context;
    let verdict = evaluate_dry_run(evidence, policy);
    let audit = DryRunAudit {
        verdict,
        evidence_status: evidence.status,
        evaluator_at: now(),
        policy_provided: policy.is_some(),
        policy_hash: policy.map(policy_hash),
    };
    // Persist on the Workpad.
    let wp = store
        .find(parent_issue)
        .await?
        .with_context(|| format!("no Workpad for parent issue {parent_issue}"))?;
    let json = crate::workpad::extract_json_block(&wp.body)
        .with_context(|| "Workpad has no JSON block")?;
    let mut claim: crate::workpad::WorkpadClaim = serde_json::from_str(&json)?;
    claim.dry_run_audit = Some(audit.clone());
    let body = crate::workpad::render_workpad_body(&claim);
    store.update(parent_issue, &wp.id, &body).await?;
    Ok(audit)
}
```

3 orchestrator tests:
1. `orchestrator_writes_audit_to_workpad_and_returns_it`.
2. `orchestrator_with_no_policy_produces_policy_missing_audit`.
3. `orchestrator_rerun_overwrites_prior_audit` (idempotent — the latest run wins, with a new timestamp).

- [ ] **Step 4.2: New CLI verb** in `crates/master/src/main.rs`:

```rust
DryRunMerge {
    #[arg(value_name = "issue-number")]
    issue_number: u64,
    #[arg(long, value_name = "PATH", default_value = ".")]
    repo_path: std::path::PathBuf,
    /// Optional path to a JSON file with PolicyInputs. Absent →
    /// the evaluator returns PolicyMissing.
    #[arg(long, value_name = "PATH")]
    policy_config: Option<std::path::PathBuf>,
},
```

Handler `run_dry_run_merge_cli`:
1. Build a `GhWorkpadStore` + `StateStore`.
2. Read the parent JobRow + Stage Outputs (mirror the pattern in #87's CLI verb).
3. Call `merge_readiness_evidence::build_merge_readiness_evidence(...)` to derive the evidence.
4. If `policy_config.is_some()`, read the JSON file + parse as `PolicyInputs`.
5. Call `run_dry_run_merge(...)`.
6. Print the rendered lines + JSON to stdout.

Static-source AC4 test in this commit: the module file MUST NOT contain `gh pr merge` / `--auto-merge`. Same idiom as #88's AC4 test.

- [ ] **Step 4.3: Tests + gates + commit.** Expected: 933 + 3 = 936.

---

## Task 5: Workpad body `## Dry-Run Merge Audit` section + CONTEXT.md term + docs guard

**Files:** `crates/master/src/workpad.rs::render_workpad_body`, `CONTEXT.md`, `crates/master/tests/docs.rs`.

- [ ] **Step 5.1: Extend `render_workpad_body`** to render `## Dry-Run Merge Audit` section when `c.dry_run_audit.is_some()`. Format: human bullets from `render_dry_run_lines` + the fenced JSON block from `render_dry_run_json`.

- [ ] **Step 5.2: Add docs guard test** `context_defines_auto_merge_dry_run_after_merge_readiness_evidence` + the CONTEXT.md term "Auto-merge Dry-Run". 4 anchor strings: `DryRunVerdict`, `eligible`, `not_eligible`, `policy_missing`.

- [ ] **Step 5.3: Tests + commit.** Expected: 936 + 2 (body) + 1 (docs guard) = 939.

---

## Task 6: Acceptance integration tests

**Files:** Create `crates/master/tests/auto_merge_dry_run.rs`.

- [ ] **Step 6.1: 6 AC-named tests**

1. `ac1_policy_inputs_struct_covers_required_checks_approval_rollback_audit` — static-shape check.
2. `ac2_evaluator_returns_eligible_with_full_policy_and_ready_evidence`.
3. `ac2_evaluator_returns_not_eligible_with_typed_reasons_on_partial_evidence`.
4. `ac3_evaluator_consumes_evidence_struct_not_prose` — pass evidence WITH adversarial prose in the risk_summary; assert verdict ignores the prose.
5. `ac4_audit_written_to_workpad_contains_no_secret_string_inputs` — pass a policy with a "secret"-shaped audit_log_target string; assert the persisted Workpad audit does NOT contain the literal secret value (verifies the `policy_hash` only carries a digest, not the raw input).
6. `ac5_module_contains_no_gh_pr_merge_invocation` — static include_str! check.

(AC6 is satisfied by the test corpus itself.)

- [ ] **Step 6.2: Run + commit.** Expected: 939 + 6 = 945.

## Self-Review

- AC1 → `PolicyInputs` struct + Task 1 ac-test + integration `ac1_*`.
- AC2 → `DryRunVerdict` enum + `evaluate_dry_run` aggregation tests.
- AC3 → evaluator takes `&MergeReadinessEvidence`, not strings; `ac3_*` proves prose doesn't matter.
- AC4 → `DryRunAudit` struct + `ac4_no_secrets` test (policy_hash carries digest only).
- AC5 → `ac5_no_gh_pr_merge` + the module-doc disclaim.
- AC6 → 6 AC tests + 10+ unit tests + 3 orchestrator tests.

Phase-2c freeze preserved. No state.rs change. AC4 satisfied by `policy_hash` (digest-only) + `DryRunAudit` shape (no raw policy fields, no credentials).
