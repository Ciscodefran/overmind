# Merge Policy Loader + Merge Gate Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add the Merge Policy loader and the Merge Gate. A repository opts into autonomous merge by writing `.overmind/merge-policy.yaml`; without a valid policy the gate fail-closes with `PolicyMissing`. The gate decides merge eligibility from four independent inputs (current-base CI status, up-to-date with `main`, independent review verdict, and the existing dry-run outcome).

**Architecture:** New module `merge_policy_loader.rs` reads `.overmind/merge-policy.yaml` from a repo root and returns `PolicyInputs` (the existing #89 type) extended with a new `merge_method: MergeMethod` field that defaults to `Squash`. Loader errors map onto a typed `LoadPolicyError` that the master records as `policy_missing` audit evidence. New module `merge_gate.rs` exposes a pure `evaluate_merge_gate(MergeGateInputs) -> MergeGateDecision` that consumes the policy + 4 independent observations and returns `Eligible` or `Blocked { reasons }`. Audit lines render a stable JSON shape so the master and operator tooling read the same record. No merge mutation anywhere in this slice — the gate is observation-only.

**Tech Stack:** Rust 2021, existing workspace crates only (`serde_yml`, `serde`, `serde_json`). Reuses #89's `PolicyInputs`, `DryRunVerdict` and #151's `ReviewVerdict`.

---

## File Structure

**New files:**
- `crates/master/src/merge_policy_loader.rs` — YAML loader + `LoadPolicyError` + tests.
- `crates/master/src/merge_gate.rs` — `MergeGateInputs`, `MergeGateDecision`, `BlockReason`, `evaluate_merge_gate`, audit renderers + tests.
- `crates/master/tests/merge_gate_lifecycle.rs` — fake-seam integration tests covering all 5 AC paths.

**Modified files:**
- `crates/master/src/auto_merge_dry_run.rs` — add `MergeMethod` enum + `merge_method: MergeMethod` field on `PolicyInputs` (default `MergeMethod::Squash`).
- `crates/master/src/lib.rs` — `pub mod merge_policy_loader; pub mod merge_gate;`.
- `CONTEXT.md` — add **Merge Policy** and **Merge Gate** terms.

---

### Task 1: `MergeMethod` enum + extend `PolicyInputs`

**Files:**
- Modify: `crates/master/src/auto_merge_dry_run.rs:52-91`

- [ ] **Step 1: Write the failing tests**

Append to the `auto_merge_dry_run` test module:

```rust
    #[test]
    fn merge_method_defaults_to_squash() {
        let yaml = r#"
required_checks: []
approval_rules: { min_approvals: 0, from_codeowners_only: false }
rollback_expectations: { require_rollback_note: false, require_revert_command: false }
audit_log_target: "x"
"#;
        let p: PolicyInputs = serde_yml::from_str(yaml).expect("parse");
        assert_eq!(p.merge_method, MergeMethod::Squash);
    }

    #[test]
    fn merge_method_accepts_three_known_values() {
        for (s, want) in [
            ("squash", MergeMethod::Squash),
            ("merge", MergeMethod::Merge),
            ("rebase", MergeMethod::Rebase),
        ] {
            let yaml = format!(
                r#"
required_checks: []
approval_rules: {{ min_approvals: 0, from_codeowners_only: false }}
rollback_expectations: {{ require_rollback_note: false, require_revert_command: false }}
audit_log_target: "x"
merge_method: {s}
"#
            );
            let p: PolicyInputs = serde_yml::from_str(&yaml).expect("parse");
            assert_eq!(p.merge_method, want);
        }
    }

    #[test]
    fn merge_method_unknown_value_rejected() {
        let yaml = r#"
required_checks: []
approval_rules: { min_approvals: 0, from_codeowners_only: false }
rollback_expectations: { require_rollback_note: false, require_revert_command: false }
audit_log_target: "x"
merge_method: bogus
"#;
        let r: Result<PolicyInputs, _> = serde_yml::from_str(yaml);
        assert!(r.is_err(), "unknown merge_method must be rejected");
    }
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p overmind --lib auto_merge_dry_run::tests::merge_method -- --nocapture`
Expected: FAIL — `MergeMethod` is not defined; `merge_method` is an unknown field.

- [ ] **Step 3: Add `MergeMethod` enum + field**

In `crates/master/src/auto_merge_dry_run.rs`, add the enum (near other policy types around line 52):

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MergeMethod {
    Squash,
    Merge,
    Rebase,
}

impl Default for MergeMethod {
    fn default() -> Self {
        MergeMethod::Squash
    }
}
```

Extend `PolicyInputs` (around line 66-73):

```rust
    /// Phase 2f (#152): default merge method when the master performs
    /// the merge. Optional in YAML; defaults to `squash` which matches
    /// existing repo convention.
    #[serde(default)]
    pub merge_method: MergeMethod,
```

Update `PolicyInputs::for_test` (line 77-91) to set `merge_method: MergeMethod::Squash`.

If `PolicyInputs` has any other constructor or test fixture (search `PolicyInputs {`), add `merge_method: MergeMethod::Squash`.

- [ ] **Step 4: Run tests to verify pass + no regressions**

Run: `cargo test -p overmind --lib auto_merge_dry_run -- --nocapture`
Expected: PASS (3 new + existing).

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/auto_merge_dry_run.rs
git commit -m "Issue 152: auto_merge_dry_run — MergeMethod enum + PolicyInputs.merge_method"
```

---

### Task 2: Merge policy loader

**Files:**
- Create: `crates/master/src/merge_policy_loader.rs`
- Modify: `crates/master/src/lib.rs`

- [ ] **Step 1: Write the loader + tests**

Create `crates/master/src/merge_policy_loader.rs`:

```rust
//! Phase 2f (#152) `.overmind/merge-policy.yaml` loader.
//!
//! A repository opts into autonomous merge by writing this file. The
//! loader returns the existing `PolicyInputs` (the same shape #89's
//! dry-run already understands). Missing or malformed files map onto
//! typed `LoadPolicyError` values that the master records as
//! `policy_missing` audit evidence — autonomous merge stays fail-closed
//! until a valid policy is present.

use crate::auto_merge_dry_run::PolicyInputs;
use std::path::{Path, PathBuf};

/// Conventional location for the policy under a repo root.
pub const MERGE_POLICY_PATH: &str = ".overmind/merge-policy.yaml";

/// Outcome of attempting to read the policy file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadPolicyError {
    /// File does not exist at the expected path.
    FileMissing { path: PathBuf },
    /// File exists but cannot be read (IO error, permission, etc.).
    Unreadable { path: PathBuf, detail: String },
    /// File parses but the YAML shape is invalid (unknown field,
    /// missing required field, bad enum value, etc.).
    Malformed { path: PathBuf, detail: String },
}

impl LoadPolicyError {
    /// Operator-stable short tag used in audit JSON output.
    pub fn class_tag(&self) -> &'static str {
        match self {
            LoadPolicyError::FileMissing { .. } => "file_missing",
            LoadPolicyError::Unreadable { .. } => "unreadable",
            LoadPolicyError::Malformed { .. } => "malformed",
        }
    }
}

/// Read `<repo_root>/.overmind/merge-policy.yaml` and parse into
/// `PolicyInputs`. Returns `LoadPolicyError` on any failure (caller
/// records `policy_missing` evidence and fail-closes).
pub fn load_merge_policy(repo_root: &Path) -> Result<PolicyInputs, LoadPolicyError> {
    let path = repo_root.join(MERGE_POLICY_PATH);
    if !path.exists() {
        return Err(LoadPolicyError::FileMissing { path });
    }
    let bytes = std::fs::read_to_string(&path).map_err(|e| LoadPolicyError::Unreadable {
        path: path.clone(),
        detail: e.to_string(),
    })?;
    serde_yml::from_str::<PolicyInputs>(&bytes).map_err(|e| LoadPolicyError::Malformed {
        path,
        detail: e.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn write_policy(dir: &TempDir, body: &str) -> PathBuf {
        let path = dir.path().join(".overmind");
        fs::create_dir_all(&path).unwrap();
        let file = path.join("merge-policy.yaml");
        fs::write(&file, body).unwrap();
        file
    }

    #[test]
    fn missing_file_is_file_missing_error() {
        let dir = TempDir::new().unwrap();
        let err = load_merge_policy(dir.path()).unwrap_err();
        assert!(matches!(err, LoadPolicyError::FileMissing { .. }));
        assert_eq!(err.class_tag(), "file_missing");
    }

    #[test]
    fn valid_policy_loads() {
        let dir = TempDir::new().unwrap();
        write_policy(
            &dir,
            r#"
required_checks:
  - "lint + cargo + cidr"
approval_rules:
  min_approvals: 1
  from_codeowners_only: false
rollback_expectations:
  require_rollback_note: true
  require_revert_command: false
audit_log_target: "github://x/y/audit"
merge_method: squash
"#,
        );
        let p = load_merge_policy(dir.path()).expect("valid policy");
        assert_eq!(p.required_checks, vec!["lint + cargo + cidr".to_string()]);
        assert_eq!(p.approval_rules.min_approvals, 1);
    }

    #[test]
    fn malformed_yaml_is_malformed_error() {
        let dir = TempDir::new().unwrap();
        write_policy(&dir, "not: a: valid: yaml: shape");
        let err = load_merge_policy(dir.path()).unwrap_err();
        assert!(matches!(err, LoadPolicyError::Malformed { .. }));
        assert_eq!(err.class_tag(), "malformed");
    }

    #[test]
    fn unknown_merge_method_is_malformed_error() {
        let dir = TempDir::new().unwrap();
        write_policy(
            &dir,
            r#"
required_checks: []
approval_rules: { min_approvals: 0, from_codeowners_only: false }
rollback_expectations: { require_rollback_note: false, require_revert_command: false }
audit_log_target: "x"
merge_method: bogus
"#,
        );
        let err = load_merge_policy(dir.path()).unwrap_err();
        assert!(matches!(err, LoadPolicyError::Malformed { .. }));
    }
}
```

Add to `crates/master/src/lib.rs`:

```rust
pub mod merge_policy_loader;
```

(Alphabetical near `merge_readiness_evidence`.)

- [ ] **Step 2: Run tests**

Run: `cargo test -p overmind --lib merge_policy_loader -- --nocapture`
Expected: 4 PASS.

- [ ] **Step 3: Commit**

```bash
git add crates/master/src/merge_policy_loader.rs crates/master/src/lib.rs
git commit -m "Issue 152: merge_policy_loader — .overmind/merge-policy.yaml loader"
```

---

### Task 3: Merge Gate evaluator

**Files:**
- Create: `crates/master/src/merge_gate.rs`
- Modify: `crates/master/src/lib.rs`

- [ ] **Step 1: Write the gate + tests**

Create `crates/master/src/merge_gate.rs`:

```rust
//! Phase 2f (#152) Merge Gate.
//!
//! Pure observation-only evaluator that says whether a PR is
//! merge-eligible from four INDEPENDENT inputs:
//!   1. Current-base CI status (green vs stale vs failing).
//!   2. PR up-to-date with `main`.
//!   3. Independent review verdict (#151).
//!   4. Existing dry-run outcome (#89).
//!
//! A PR is `Eligible` only when all four conditions hold AND a valid
//! `PolicyInputs` was supplied. Missing/failing inputs accumulate into a
//! `Blocked { reasons }` list so the master operator sees every reason
//! a PR is held (not just the first). NEVER performs any merge mutation.

use crate::auto_merge_dry_run::{DryRunVerdict, PolicyInputs};
use crate::merge_policy_loader::LoadPolicyError;
use crate::review_stage::ReviewVerdict;
use serde::{Deserialize, Serialize};

/// Whether the latest CI on the PR's base SHA matches the current base.
/// `Stale` means the recorded CI run was against an older base; the
/// gate treats stale as not-eligible (#152 AC3 + #154 stale-base
/// requalification).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BaseCiStatus {
    /// All required checks green AND the runs were executed against
    /// the PR's current base SHA.
    GreenAgainstCurrentBase,
    /// Latest CI runs were green but ran against an older base SHA.
    StaleAgainstOlderBase,
    /// At least one required check is failing or missing.
    NotGreen,
}

/// Inputs to one Merge Gate evaluation. Pure data; caller sources each
/// field from a separate observation (GitHub API for CI/base-status,
/// review-stage output for verdict, dry-run for policy outcome).
#[derive(Debug, Clone)]
pub struct MergeGateInputs<'a> {
    pub policy: Result<&'a PolicyInputs, &'a LoadPolicyError>,
    pub base_ci: BaseCiStatus,
    pub up_to_date_with_main: bool,
    pub review_verdict: ReviewVerdict,
    pub dry_run: DryRunVerdict,
}

/// Why a PR is not merge-eligible.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", content = "details", rename_all = "snake_case")]
pub enum BlockReason {
    /// The repo has no valid `.overmind/merge-policy.yaml` — autonomous
    /// merge fail-closed.
    PolicyMissing { class_tag: String },
    /// Required CI checks are not all green on the PR's current base.
    StaleOrFailingBaseCi { observed: BaseCiStatus },
    /// PR is behind `main`.
    PrNotUpToDateWithMain,
    /// Independent review (#151) did not produce `approved`.
    ReviewNotApproved { observed: ReviewVerdict },
    /// The existing dry-run evaluator (#89) returned non-eligible.
    DryRunNotEligible { verdict: DryRunVerdict },
}

/// The Merge Gate's final answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum MergeGateDecision {
    Eligible,
    Blocked { reasons: Vec<BlockReason> },
}

impl MergeGateDecision {
    pub fn as_str(&self) -> &'static str {
        match self {
            MergeGateDecision::Eligible => "eligible",
            MergeGateDecision::Blocked { .. } => "blocked",
        }
    }
}

/// AC3/AC4: evaluate the four independent gates. Reasons accumulate so
/// the operator sees every blocker, not just the first. Eligible only
/// when policy is present AND all four observations satisfy.
pub fn evaluate_merge_gate(inputs: MergeGateInputs<'_>) -> MergeGateDecision {
    let mut reasons: Vec<BlockReason> = Vec::new();

    // Gate 0 (precondition): a valid policy must be loaded.
    let policy = match inputs.policy {
        Ok(p) => Some(p),
        Err(e) => {
            reasons.push(BlockReason::PolicyMissing {
                class_tag: e.class_tag().to_string(),
            });
            None
        }
    };

    // Gate 1: current-base CI.
    if inputs.base_ci != BaseCiStatus::GreenAgainstCurrentBase {
        reasons.push(BlockReason::StaleOrFailingBaseCi {
            observed: inputs.base_ci,
        });
    }

    // Gate 2: up to date with main.
    if !inputs.up_to_date_with_main {
        reasons.push(BlockReason::PrNotUpToDateWithMain);
    }

    // Gate 3: independent review approved.
    if inputs.review_verdict != ReviewVerdict::Approved {
        reasons.push(BlockReason::ReviewNotApproved {
            observed: inputs.review_verdict,
        });
    }

    // Gate 4: dry-run eligible.
    if !matches!(inputs.dry_run, DryRunVerdict::Eligible) {
        reasons.push(BlockReason::DryRunNotEligible {
            verdict: inputs.dry_run.clone(),
        });
    }

    // Belt-and-braces: even if all four observations pass but the
    // policy ref is None (impossible given the early push above, kept
    // here as a static invariant), refuse to declare Eligible.
    if reasons.is_empty() && policy.is_some() {
        MergeGateDecision::Eligible
    } else {
        MergeGateDecision::Blocked { reasons }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auto_merge_dry_run::PolicyInputs;
    use crate::merge_policy_loader::LoadPolicyError;
    use std::path::PathBuf;

    fn ok_policy() -> PolicyInputs {
        PolicyInputs::for_test()
    }

    fn all_green_inputs<'a>(p: &'a PolicyInputs) -> MergeGateInputs<'a> {
        MergeGateInputs {
            policy: Ok(p),
            base_ci: BaseCiStatus::GreenAgainstCurrentBase,
            up_to_date_with_main: true,
            review_verdict: ReviewVerdict::Approved,
            dry_run: DryRunVerdict::Eligible,
        }
    }

    #[test]
    fn all_green_returns_eligible() {
        let p = ok_policy();
        let d = evaluate_merge_gate(all_green_inputs(&p));
        assert_eq!(d, MergeGateDecision::Eligible);
    }

    #[test]
    fn missing_policy_blocks_with_class_tag() {
        let err = LoadPolicyError::FileMissing {
            path: PathBuf::from("/x"),
        };
        let p = ok_policy();
        let mut inp = all_green_inputs(&p);
        inp.policy = Err(&err);
        let d = evaluate_merge_gate(inp);
        match d {
            MergeGateDecision::Blocked { reasons } => {
                assert!(reasons.iter().any(|r| matches!(
                    r,
                    BlockReason::PolicyMissing { class_tag } if class_tag == "file_missing"
                )));
            }
            other => panic!("expected Blocked, got {other:?}"),
        }
    }

    #[test]
    fn stale_base_ci_blocks() {
        let p = ok_policy();
        let mut inp = all_green_inputs(&p);
        inp.base_ci = BaseCiStatus::StaleAgainstOlderBase;
        let d = evaluate_merge_gate(inp);
        match d {
            MergeGateDecision::Blocked { reasons } => {
                assert!(reasons.iter().any(|r| matches!(
                    r,
                    BlockReason::StaleOrFailingBaseCi {
                        observed: BaseCiStatus::StaleAgainstOlderBase
                    }
                )));
            }
            _ => panic!(),
        }
    }

    #[test]
    fn behind_main_blocks() {
        let p = ok_policy();
        let mut inp = all_green_inputs(&p);
        inp.up_to_date_with_main = false;
        let d = evaluate_merge_gate(inp);
        match d {
            MergeGateDecision::Blocked { reasons } => {
                assert!(
                    reasons
                        .iter()
                        .any(|r| matches!(r, BlockReason::PrNotUpToDateWithMain))
                );
            }
            _ => panic!(),
        }
    }

    #[test]
    fn unapproved_review_blocks() {
        for v in [
            ReviewVerdict::Revise,
            ReviewVerdict::Failed,
            ReviewVerdict::Pending,
        ] {
            let p = ok_policy();
            let mut inp = all_green_inputs(&p);
            inp.review_verdict = v;
            let d = evaluate_merge_gate(inp);
            match d {
                MergeGateDecision::Blocked { reasons } => {
                    assert!(reasons.iter().any(|r| matches!(
                        r,
                        BlockReason::ReviewNotApproved { observed } if observed == &v
                    )));
                }
                _ => panic!("expected Blocked for verdict {v:?}"),
            }
        }
    }

    #[test]
    fn non_eligible_dry_run_blocks() {
        let p = ok_policy();
        let mut inp = all_green_inputs(&p);
        inp.dry_run = DryRunVerdict::NotEligible {
            reasons: vec![crate::auto_merge_dry_run::NotEligibleReason::ValidationFailed],
        };
        let d = evaluate_merge_gate(inp);
        match d {
            MergeGateDecision::Blocked { reasons } => {
                assert!(
                    reasons
                        .iter()
                        .any(|r| matches!(r, BlockReason::DryRunNotEligible { .. }))
                );
            }
            _ => panic!(),
        }
    }

    #[test]
    fn multiple_blocks_accumulate() {
        let p = ok_policy();
        let mut inp = all_green_inputs(&p);
        inp.base_ci = BaseCiStatus::NotGreen;
        inp.up_to_date_with_main = false;
        inp.review_verdict = ReviewVerdict::Revise;
        let d = evaluate_merge_gate(inp);
        match d {
            MergeGateDecision::Blocked { reasons } => {
                assert_eq!(reasons.len(), 3, "expected 3 accumulated reasons");
            }
            _ => panic!(),
        }
    }
}
```

Add to `lib.rs`:

```rust
pub mod merge_gate;
```

- [ ] **Step 2: Run tests**

Run: `cargo test -p overmind --lib merge_gate -- --nocapture`
Expected: 7 PASS.

- [ ] **Step 3: Commit**

```bash
git add crates/master/src/merge_gate.rs crates/master/src/lib.rs
git commit -m "Issue 152: merge_gate — pure 4-input evaluator + 7 block-reason tests"
```

---

### Task 4: Audit renderers

**Files:**
- Modify: `crates/master/src/merge_gate.rs`

- [ ] **Step 1: Add audit rendering + tests**

Append to `crates/master/src/merge_gate.rs`:

```rust
/// Operator-readable audit line shape for a Merge Gate decision.
/// Stable across the master + ops tooling so the same JSON is
/// recoverable from logs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MergeGateAudit {
    pub decision: MergeGateDecision,
    pub evaluator_at: String,
    /// Sha256 hex of the PolicyInputs (only when a policy was supplied).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_hash: Option<String>,
}

/// Build an audit shape from a decision + optional hashed policy + now.
/// `evaluator_at` is RFC3339 (millisecond precision); the caller passes
/// the time so audit replay/golden tests stay deterministic.
pub fn build_audit(
    decision: MergeGateDecision,
    policy_hash: Option<String>,
    now_rfc3339: String,
) -> MergeGateAudit {
    MergeGateAudit {
        decision,
        evaluator_at: now_rfc3339,
        policy_hash,
    }
}

/// JSON line render (single-line, no trailing newline).
pub fn render_audit_json(audit: &MergeGateAudit) -> String {
    serde_json::to_string(audit).unwrap_or_else(|e| {
        format!("{{\"render_error\":\"{}\"}}", e.to_string().replace('"', "\\\""))
    })
}

#[cfg(test)]
mod audit_tests {
    use super::*;

    #[test]
    fn eligible_audit_renders_stable_shape() {
        let a = build_audit(
            MergeGateDecision::Eligible,
            Some("abcdef0123456789".into()),
            "2026-05-27T00:00:00.000Z".into(),
        );
        let s = render_audit_json(&a);
        assert!(s.contains("\"decision\":\"eligible\""));
        assert!(s.contains("\"evaluator_at\":\"2026-05-27T00:00:00.000Z\""));
        assert!(s.contains("\"policy_hash\":\"abcdef0123456789\""));
    }

    #[test]
    fn blocked_audit_lists_reasons() {
        let a = build_audit(
            MergeGateDecision::Blocked {
                reasons: vec![
                    BlockReason::PrNotUpToDateWithMain,
                    BlockReason::ReviewNotApproved {
                        observed: ReviewVerdict::Revise,
                    },
                ],
            },
            None,
            "2026-05-27T00:00:00.000Z".into(),
        );
        let s = render_audit_json(&a);
        assert!(s.contains("\"decision\":\"blocked\""));
        assert!(s.contains("pr_not_up_to_date_with_main"));
        assert!(s.contains("review_not_approved"));
        assert!(!s.contains("policy_hash"));
    }
}
```

- [ ] **Step 2: Run + commit**

```bash
cargo test -p overmind --lib merge_gate -- --nocapture
```
Expected: 9 PASS (7 from Task 3 + 2 new).

```bash
git add crates/master/src/merge_gate.rs
git commit -m "Issue 152: merge_gate — MergeGateAudit + render_audit_json"
```

---

### Task 5: Integration tests for AC1-AC5 paths

**Files:**
- Create: `crates/master/tests/merge_gate_lifecycle.rs`

- [ ] **Step 1: Write the test file**

Create `crates/master/tests/merge_gate_lifecycle.rs`:

```rust
//! Phase 2f (#152) AC5 integration tests for the Merge Policy loader
//! and the Merge Gate evaluator. Drives the real loader against a temp
//! repo root and the real gate against shaped inputs.

use overmind::auto_merge_dry_run::{DryRunVerdict, MergeMethod, PolicyInputs};
use overmind::merge_gate::{
    BaseCiStatus, BlockReason, MergeGateDecision, MergeGateInputs, evaluate_merge_gate,
    build_audit, render_audit_json,
};
use overmind::merge_policy_loader::{LoadPolicyError, load_merge_policy};
use overmind::review_stage::ReviewVerdict;
use std::fs;
use tempfile::TempDir;

fn write_policy(dir: &TempDir, body: &str) {
    let p = dir.path().join(".overmind");
    fs::create_dir_all(&p).unwrap();
    fs::write(p.join("merge-policy.yaml"), body).unwrap();
}

#[test]
fn absent_policy_yields_policy_missing_audit() {
    let dir = TempDir::new().unwrap();
    let err = load_merge_policy(dir.path()).unwrap_err();
    let inp = MergeGateInputs {
        policy: Err(&err),
        base_ci: BaseCiStatus::GreenAgainstCurrentBase,
        up_to_date_with_main: true,
        review_verdict: ReviewVerdict::Approved,
        dry_run: DryRunVerdict::Eligible,
    };
    let d = evaluate_merge_gate(inp);
    let a = build_audit(d.clone(), None, "2026-05-27T00:00:00.000Z".into());
    let s = render_audit_json(&a);
    assert!(s.contains("\"decision\":\"blocked\""));
    assert!(s.contains("policy_missing"));
    assert!(s.contains("file_missing"));
}

#[test]
fn malformed_policy_blocks_via_malformed_class() {
    let dir = TempDir::new().unwrap();
    write_policy(&dir, "garbage: : : :");
    let err = load_merge_policy(dir.path()).unwrap_err();
    assert!(matches!(err, LoadPolicyError::Malformed { .. }));
    assert_eq!(err.class_tag(), "malformed");
}

#[test]
fn valid_policy_all_green_returns_eligible() {
    let dir = TempDir::new().unwrap();
    write_policy(
        &dir,
        r#"
required_checks: ["lint + cargo + cidr"]
approval_rules: { min_approvals: 1, from_codeowners_only: false }
rollback_expectations: { require_rollback_note: true, require_revert_command: false }
audit_log_target: "github://x/y/audit"
merge_method: squash
"#,
    );
    let policy = load_merge_policy(dir.path()).expect("policy loads");
    assert_eq!(policy.merge_method, MergeMethod::Squash);
    let d = evaluate_merge_gate(MergeGateInputs {
        policy: Ok(&policy),
        base_ci: BaseCiStatus::GreenAgainstCurrentBase,
        up_to_date_with_main: true,
        review_verdict: ReviewVerdict::Approved,
        dry_run: DryRunVerdict::Eligible,
    });
    assert_eq!(d, MergeGateDecision::Eligible);
}

#[test]
fn each_independent_gate_blocks_independently() {
    // Build a baseline-green inputs set, then flip ONE field at a time
    // and assert exactly one corresponding BlockReason fires.
    let policy = PolicyInputs::for_test();
    let baseline = MergeGateInputs {
        policy: Ok(&policy),
        base_ci: BaseCiStatus::GreenAgainstCurrentBase,
        up_to_date_with_main: true,
        review_verdict: ReviewVerdict::Approved,
        dry_run: DryRunVerdict::Eligible,
    };

    {
        let mut inp = baseline.clone();
        inp.base_ci = BaseCiStatus::NotGreen;
        let d = evaluate_merge_gate(inp);
        match d {
            MergeGateDecision::Blocked { reasons } => {
                assert_eq!(reasons.len(), 1);
                assert!(matches!(
                    reasons[0],
                    BlockReason::StaleOrFailingBaseCi {
                        observed: BaseCiStatus::NotGreen
                    }
                ));
            }
            _ => panic!(),
        }
    }
    {
        let mut inp = baseline.clone();
        inp.up_to_date_with_main = false;
        let d = evaluate_merge_gate(inp);
        match d {
            MergeGateDecision::Blocked { reasons } => {
                assert_eq!(reasons.len(), 1);
                assert!(matches!(reasons[0], BlockReason::PrNotUpToDateWithMain));
            }
            _ => panic!(),
        }
    }
    {
        let mut inp = baseline.clone();
        inp.review_verdict = ReviewVerdict::Revise;
        let d = evaluate_merge_gate(inp);
        match d {
            MergeGateDecision::Blocked { reasons } => {
                assert_eq!(reasons.len(), 1);
                assert!(matches!(reasons[0], BlockReason::ReviewNotApproved { .. }));
            }
            _ => panic!(),
        }
    }
    {
        let mut inp = baseline.clone();
        inp.dry_run = DryRunVerdict::NotEligible {
            reasons: vec![overmind::auto_merge_dry_run::NotEligibleReason::ValidationFailed],
        };
        let d = evaluate_merge_gate(inp);
        match d {
            MergeGateDecision::Blocked { reasons } => {
                assert_eq!(reasons.len(), 1);
                assert!(matches!(reasons[0], BlockReason::DryRunNotEligible { .. }));
            }
            _ => panic!(),
        }
    }
}
```

`MergeGateInputs` derives `Clone` already (`#[derive(Debug, Clone)]` on the struct) — verify this is in the Task 3 code; if it's missing add it.

- [ ] **Step 2: Run + commit**

```bash
cargo test -p overmind --test merge_gate_lifecycle -- --nocapture
```
Expected: 4 PASS.

```bash
git add crates/master/tests/merge_gate_lifecycle.rs
git commit -m "Issue 152: merge_gate_lifecycle integration tests — AC5 paths"
```

---

### Task 6: Final sweep — CONTEXT + clippy + fmt

**Files:**
- Modify: `CONTEXT.md` (add **Merge Policy** + **Merge Gate** terms)

- [ ] **Step 1: Add CONTEXT terms**

Append to `CONTEXT.md` (after #151's Review Stage / Review Verdict terms, before `## Relationships`):

```markdown
**Merge Policy**:
The Phase 2f (#152) `.overmind/merge-policy.yaml` declared at the repo root. Encodes required checks, approval rules, rollback expectations, audit log target, and the master's default merge method. Absence or malformation maps onto a `LoadPolicyError` whose `class_tag` is recorded in `MergeGateAudit` as `policy_missing` evidence — autonomous merge fail-closes until a valid policy is present.
_Avoid_: merge config, .overmindrc, ci config

**Merge Gate**:
The Phase 2f (#152) pure evaluator that says whether a PR is merge-eligible from four independent observations: current-base CI status, up-to-date with `main`, [Review Verdict](#), and the existing #89 dry-run outcome. Returns `Eligible` only when all four pass AND a valid [Merge Policy](#) is loaded. Reasons accumulate so the operator sees every blocker, not just the first. Performs no merge mutation; the master executes the merge in #153.
_Avoid_: pre-merge check, merge guard, merge filter
```

- [ ] **Step 2: Run final checks**

```bash
cargo fmt -- crates/master/src/merge_policy_loader.rs crates/master/src/merge_gate.rs crates/master/tests/merge_gate_lifecycle.rs crates/master/src/auto_merge_dry_run.rs
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p overmind
```

All clean / passing.

If `cargo fmt` reformats unrelated files (pre-existing drift), restore them with `git checkout --` so the commit stays scope-tight.

- [ ] **Step 3: Commit**

```bash
git add CONTEXT.md
# only add fmt to files we already own
git add crates/master/src/merge_policy_loader.rs crates/master/src/merge_gate.rs \
        crates/master/tests/merge_gate_lifecycle.rs crates/master/src/auto_merge_dry_run.rs 2>/dev/null
git commit -m "Issue 152: CONTEXT terms + final fmt"
```

(Drop files from `git add` if `cargo fmt` didn't touch them.)

---

## Spec-Coverage Self-Review

- AC1 (`.overmind/merge-policy.yaml` loads into explicit policy inputs: required checks, approval rules, rollback expectations, audit target, merge method defaults) — Tasks 1, 2.
- AC2 (missing or malformed policy → `policy_missing` or equivalent fail-closed evidence; never permits merge) — Tasks 2, 3 (`BlockReason::PolicyMissing`), 5.
- AC3 (Merge Gate blocks independently on stale/current-base CI mismatch, PR not up to date with `main`, missing review approval, non-eligible policy outcome) — Tasks 3, 5.
- AC4 (a PR satisfying all four conditions returns merge-eligible WITHOUT performing a merge mutation) — Tasks 3 (`evaluate_merge_gate` is pure), 5 (`valid_policy_all_green_returns_eligible`).
- AC5 (pure tests cover every block reason, all-green eligibility, absent policy, malformed policy, audit rendering) — Tasks 3, 4, 5.

No placeholders, no "TBD". Every step shows real code or real commands.

## Out of scope for #152 (handled by later issues)

- Master-side merge mutation — #153 (`gh pr merge` invocation, merge queue serialization).
- Stale-base requalification ladder — #154.
- Post-merge rollback / `main`-red escalation — #155.
- The actual review-stage runner that produces the `ReviewVerdict` consumed here — separate from this contract slice.
