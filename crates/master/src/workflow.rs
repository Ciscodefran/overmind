//! Workflow Manifest — Issue #45.
//!
//! The master loads the repository-owned `OVERMIND_WORKFLOW.md`,
//! schema-validates it, template-renders its prompts/commands, and
//! SHA-256 snapshots the raw bytes — all before any Lane Claim. The
//! Phase 2a runtime is fixed to `plan -> execute -> verify`; this module
//! validates by stage id and a generic runner enum, never by provider,
//! preserving the workflow-extensibility decision (see
//! `docs/superpowers/specs/2026-05-15-workflow-extensibility-and-followups.md`).
//!
//! There is no default-workflow fallback: any failure here becomes a
//! `blocked`/`invalid_workflow` Overmind Workpad with no claim.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// The only Workflow Manifest version Phase 2a supports.
pub const SUPPORTED_VERSION: u32 = 1;

/// The fixed Phase 2a stage order. The master validates by these ids
/// (and the runner contract), never by provider.
pub const PHASE_2A_STAGE_IDS: [&str; 3] = ["plan", "execute", "verify"];

/// Generic stage runner. Adding a provider here must not introduce
/// provider-specific dispatcher branches elsewhere — the master depends
/// on the stage id + runner contract only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Runner {
    Claude,
    Codex,
    Gemini,
    Shell,
}

/// One declared Stage Spec. Phase 2a uses `id`, `runner`, and exactly
/// one action (`prompt_template` | `command` | `skills`). Later slices
/// (#46+) extend this with output_contract / transition / mount /
/// network — added then, not now (YAGNI).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StageSpec {
    pub id: String,
    pub runner: Runner,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_template: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
}

/// The parsed Workflow Manifest frontmatter.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowManifest {
    pub version: u32,
    pub stages: Vec<StageSpec>,
}

/// A validated manifest plus the raw bytes and their SHA-256 snapshot.
#[derive(Debug, Clone)]
pub struct LoadedWorkflow {
    pub manifest: WorkflowManifest,
    pub raw: Vec<u8>,
    pub hash: String,
}

/// Every way a Workflow Manifest can be unusable. All non-`Io` variants
/// map to the Overmind Workpad `invalid_workflow` reason; `Io` is a real
/// infrastructure error (the caller maps it to exit 1).
///
/// Hand-rolled `Display`/`Error` to match the project's `ConfigError` /
/// `StoreError` style (no `thiserror`).
#[derive(Debug)]
pub enum WorkflowError {
    Missing { path: PathBuf },
    Io { path: PathBuf, source: std::io::Error },
    NoFrontmatter { path: PathBuf },
    Schema { path: PathBuf, detail: String },
    UnsupportedShape { path: PathBuf, detail: String },
    Template { path: PathBuf, field: String, detail: String },
}

impl WorkflowError {
    /// The Workpad reason code. `Io` is infrastructure, not a blocked
    /// reason — callers handle it before reaching the Workpad.
    pub fn reason_code(&self) -> &'static str {
        "invalid_workflow"
    }

    /// The offending file/field for the Workpad block.
    pub fn offending_field(&self) -> String {
        match self {
            WorkflowError::Missing { path }
            | WorkflowError::Io { path, .. }
            | WorkflowError::NoFrontmatter { path }
            | WorkflowError::UnsupportedShape { path, .. } => path.display().to_string(),
            WorkflowError::Schema { path, .. } => {
                format!("{} (frontmatter)", path.display())
            }
            WorkflowError::Template { field, .. } => field.clone(),
        }
    }

    /// One-line machine/human detail for the Workpad block.
    pub fn detail(&self) -> String {
        match self {
            WorkflowError::Missing { path } => {
                format!("OVERMIND_WORKFLOW.md not found at {}", path.display())
            }
            WorkflowError::Io { path, source } => {
                format!("cannot read {}: {source}", path.display())
            }
            WorkflowError::NoFrontmatter { path } => format!(
                "{} has no leading `---` YAML frontmatter block",
                path.display()
            ),
            WorkflowError::Schema { detail, .. } => format!("schema invalid: {detail}"),
            WorkflowError::UnsupportedShape { detail, .. } => {
                format!("unsupported workflow: {detail}")
            }
            WorkflowError::Template { field, detail, .. } => {
                format!("template invalid in `{field}`: {detail}")
            }
        }
    }

    /// The concrete human action the Workpad tells the maintainer.
    pub fn human_action(&self) -> String {
        match self {
            WorkflowError::Missing { .. } => {
                "Add a valid OVERMIND_WORKFLOW.md to the repository root.".to_string()
            }
            WorkflowError::Io { .. } => {
                "Fix file permissions/encoding on OVERMIND_WORKFLOW.md.".to_string()
            }
            WorkflowError::NoFrontmatter { .. } => {
                "Wrap the workflow in a leading `---` ... `---` YAML frontmatter block."
                    .to_string()
            }
            WorkflowError::Schema { .. } => {
                "Fix the OVERMIND_WORKFLOW.md frontmatter to match the Stage Spec schema."
                    .to_string()
            }
            WorkflowError::UnsupportedShape { .. } => {
                "Declare exactly version 1 with stages plan -> execute -> verify.".to_string()
            }
            WorkflowError::Template { field, .. } => {
                format!("Fix the unresolved/invalid `{{{{ }}}}` placeholders in `{field}`.")
            }
        }
    }
}

impl std::fmt::Display for WorkflowError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.detail())
    }
}

impl std::error::Error for WorkflowError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            WorkflowError::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Hex SHA-256 of the raw manifest bytes — the workflow snapshot hash.
pub fn snapshot_hash(raw: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(raw);
    let digest = h.finalize();
    let mut s = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// Return the YAML between a leading `---\n` line and the next `\n---\n`
/// (or trailing `\n---`) line, or `None` if there is no such block.
///
/// Takes the *first* closing fence. Phase 2a's frozen v1 schema
/// (`version` + `stages`) cannot contain a body line that is exactly
/// `---`, so this is unambiguous here; revisit if the schema ever
/// admits free-form multi-line string values.
pub fn split_frontmatter(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("---\n")?;
    if let Some(end) = rest.find("\n---\n") {
        Some(&rest[..=end]) // include the trailing newline before the fence
    } else if let Some(end) = rest.strip_suffix("\n---") {
        Some(end_with_newline(end, rest))
    } else if let Some(end) = rest.strip_suffix("\n---\n") {
        Some(end_with_newline(end, rest))
    } else {
        None
    }
}

// Helper so both trailing-fence forms return a `&str` ending in `\n`.
fn end_with_newline<'a>(stripped: &'a str, original: &'a str) -> &'a str {
    &original[..stripped.len() + 1]
}

/// Load + validate the Workflow Manifest at `path`. Returns the parsed
/// manifest, the raw bytes, and the SHA-256 snapshot. The Phase 2a
/// runtime is fixed: the shape check enforces version 1 and exactly the
/// `plan -> execute -> verify` stage ids in order.
pub fn load(path: &Path) -> Result<LoadedWorkflow, WorkflowError> {
    let raw = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(WorkflowError::Missing {
                path: path.to_path_buf(),
            })
        }
        Err(e) => {
            return Err(WorkflowError::Io {
                path: path.to_path_buf(),
                source: e,
            })
        }
    };
    let text = std::str::from_utf8(&raw).map_err(|e| WorkflowError::Schema {
        path: path.to_path_buf(),
        detail: format!("file is not valid UTF-8: {e}"),
    })?;
    let yaml = split_frontmatter(text).ok_or_else(|| WorkflowError::NoFrontmatter {
        path: path.to_path_buf(),
    })?;
    let manifest: WorkflowManifest =
        serde_yml::from_str(yaml).map_err(|e| WorkflowError::Schema {
            path: path.to_path_buf(),
            detail: e.to_string(),
        })?;
    validate_shape(path, &manifest)?;
    let hash = snapshot_hash(&raw);
    Ok(LoadedWorkflow {
        manifest,
        raw,
        hash,
    })
}

/// Enforce the fixed Phase 2a shape. Validates by stage id + the
/// one-action-per-stage contract, never by provider.
fn validate_shape(path: &Path, m: &WorkflowManifest) -> Result<(), WorkflowError> {
    if m.version != SUPPORTED_VERSION {
        return Err(WorkflowError::UnsupportedShape {
            path: path.to_path_buf(),
            detail: format!(
                "version {} is unsupported; Phase 2a requires version {SUPPORTED_VERSION}",
                m.version
            ),
        });
    }
    let ids: Vec<&str> = m.stages.iter().map(|s| s.id.as_str()).collect();
    if ids != PHASE_2A_STAGE_IDS {
        return Err(WorkflowError::UnsupportedShape {
            path: path.to_path_buf(),
            detail: format!(
                "stages {ids:?} unsupported; Phase 2a requires fixed plan -> execute -> verify"
            ),
        });
    }
    for s in &m.stages {
        let actions = usize::from(s.prompt_template.is_some())
            + usize::from(s.command.is_some())
            + usize::from(!s.skills.is_empty());
        if actions != 1 {
            return Err(WorkflowError::Schema {
                path: path.to_path_buf(),
                detail: format!(
                    "stage `{}` must declare exactly one of prompt_template | command | skills (found {actions})",
                    s.id
                ),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod load_tests {
    use super::*;
    use std::io::Write;

    fn write_tmp(body: &str) -> tempfile::NamedTempFile {
        let mut f = tempfile::NamedTempFile::new().expect("tempfile");
        f.write_all(body.as_bytes()).expect("write");
        f.flush().expect("flush");
        f
    }

    const VALID: &str = "---\nversion: 1\nstages:\n  - id: plan\n    runner: claude\n    prompt_template: \"Plan #{{ issue_number }}\"\n  - id: execute\n    runner: claude\n    prompt_template: \"Do #{{ issue_number }}\"\n  - id: verify\n    runner: shell\n    command: \"cargo test --workspace\"\n---\n# Human docs\nignored body\n";

    #[test]
    fn load_accepts_the_fixed_phase_2a_shape() {
        let f = write_tmp(VALID);
        let loaded = load(f.path()).expect("valid manifest loads");
        assert_eq!(loaded.manifest.version, SUPPORTED_VERSION);
        assert_eq!(
            loaded
                .manifest
                .stages
                .iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>(),
            PHASE_2A_STAGE_IDS
        );
        assert_eq!(loaded.manifest.stages[0].runner, Runner::Claude);
        assert_eq!(loaded.manifest.stages[2].runner, Runner::Shell);
        // Snapshot hash is the SHA-256 of the raw file bytes, hex.
        assert_eq!(loaded.hash, snapshot_hash(VALID.as_bytes()));
        assert_eq!(loaded.hash.len(), 64);
        assert!(loaded.hash.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn load_missing_file_is_missing_variant() {
        let err = load(std::path::Path::new("/no/such/OVERMIND_WORKFLOW.md"))
            .expect_err("missing file");
        assert!(matches!(err, WorkflowError::Missing { .. }));
        assert_eq!(err.reason_code(), "invalid_workflow");
        assert!(err.human_action().to_lowercase().contains("add"));
    }

    #[test]
    fn load_without_frontmatter_is_no_frontmatter() {
        let f = write_tmp("# just markdown, no frontmatter\n");
        let err = load(f.path()).expect_err("no frontmatter");
        assert!(matches!(err, WorkflowError::NoFrontmatter { .. }));
        assert_eq!(err.reason_code(), "invalid_workflow");
    }

    #[test]
    fn load_unknown_field_is_schema_error_naming_the_field() {
        let f = write_tmp(
            "---\nversion: 1\nstages: []\nbogus: 1\n---\n",
        );
        let err = load(f.path()).expect_err("unknown field");
        match &err {
            WorkflowError::Schema { detail, .. } => {
                assert!(detail.contains("bogus"), "detail names the field: {detail}");
            }
            other => panic!("expected Schema, got {other:?}"),
        }
        assert!(
            err.offending_field().contains("frontmatter"),
            "offending names the frontmatter: {}",
            err.offending_field()
        );
    }

    #[test]
    fn load_rejects_non_phase_2a_shape() {
        // Right schema, wrong shape: only two stages, wrong ids.
        let f = write_tmp(
            "---\nversion: 1\nstages:\n  - id: build\n    runner: shell\n    command: \"make\"\n  - id: verify\n    runner: shell\n    command: \"make test\"\n---\n",
        );
        let err = load(f.path()).expect_err("wrong shape");
        assert!(matches!(err, WorkflowError::UnsupportedShape { .. }));
        assert!(err
            .detail()
            .contains("plan -> execute -> verify"));
    }

    #[test]
    fn load_rejects_unsupported_version() {
        let f = write_tmp(
            "---\nversion: 99\nstages:\n  - id: plan\n    runner: claude\n    prompt_template: \"x\"\n  - id: execute\n    runner: claude\n    prompt_template: \"x\"\n  - id: verify\n    runner: shell\n    command: \"x\"\n---\n",
        );
        let err = load(f.path()).expect_err("bad version");
        assert!(matches!(err, WorkflowError::UnsupportedShape { .. }));
        assert!(err.detail().contains("version"));
    }

    #[test]
    fn load_requires_exactly_one_action_per_stage() {
        // plan stage declares both prompt_template and command.
        let f = write_tmp(
            "---\nversion: 1\nstages:\n  - id: plan\n    runner: claude\n    prompt_template: \"x\"\n    command: \"y\"\n  - id: execute\n    runner: claude\n    prompt_template: \"x\"\n  - id: verify\n    runner: shell\n    command: \"x\"\n---\n",
        );
        let err = load(f.path()).expect_err("two actions");
        match &err {
            WorkflowError::Schema { detail, .. } => {
                assert!(detail.contains("plan"), "names the stage: {detail}");
            }
            other => panic!("expected Schema, got {other:?}"),
        }
    }

    #[test]
    fn split_frontmatter_extracts_yaml_only() {
        let y = split_frontmatter("---\na: 1\n---\nbody\n").expect("frontmatter");
        assert_eq!(y, "a: 1\n");
        assert!(split_frontmatter("no fence\n").is_none());
        assert!(split_frontmatter("---\nunterminated\n").is_none());
    }
}
