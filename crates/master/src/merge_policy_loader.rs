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
    // Single read attempt: distinguish NotFound from other IO errors so we
    // don't double-stat the path and avoid the TOCTOU window between
    // `path.exists()` and the actual open.
    let bytes = match std::fs::read_to_string(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(LoadPolicyError::FileMissing { path });
        }
        Err(e) => {
            return Err(LoadPolicyError::Unreadable {
                path,
                detail: e.to_string(),
            });
        }
    };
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
