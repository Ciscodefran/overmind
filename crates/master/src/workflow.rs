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
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The only Workflow Manifest version Phase 2a supports.
pub const SUPPORTED_VERSION: u32 = 1;

/// The Phase 2a base workflow: `plan -> execute -> verify`. Loaded
/// as-is by every existing manifest. The master validates by these ids
/// (and the runner contract), never by provider.
pub const PHASE_2_BASE_STAGE_IDS: [&str; 3] = ["plan", "execute", "verify"];

/// Phase 2f (#151) full workflow: base + `review`. Manifests opting
/// into the Autonomous Merge Loop declare all four stages.
pub const PHASE_2F_FULL_STAGE_IDS: [&str; 4] = ["plan", "execute", "verify", "review"];

/// Phase 2f (#153) full workflow with master-executed merge stage.
pub const PHASE_2F_WITH_MERGE_STAGE_IDS: [&str; 5] =
    ["plan", "execute", "verify", "review", "merge"];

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
    /// Phase 2f (#153): master-executed stage; never dispatched to a
    /// worker container. Today the only Master-runner stage is `merge`.
    Master,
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

/// Issue #61: OPTIONAL workflow-manifest account-selection policy. The
/// SERDE manifest mirror of the pure `account_selector::AccountPolicy`
/// (kept separate so the pure leaf never depends on serde/workflow — no
/// cycle: `workflow` may use `account_selector`, never the reverse).
/// `.to_selector_policy()` maps it 1:1. Absent ⇒ `default()` ⇒ fully
/// permissive (Phase-2a single-account behavior unchanged). MUST NOT
/// carry raw account ids / credentials — `validate_shape` rejects
/// credential-like or shape-violating strings at parse time (no live
/// account-id cross-check here — that needs live config, deferred to #62).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct WorkflowAccountPolicy {
    pub name: String,
    pub provider_allow: Vec<String>,
    pub model_allow: Vec<String>,
    pub runner_class_allow: Vec<String>,
    pub stage_allow: Vec<String>,
    pub group_allow: Vec<String>,
    pub group_prefer: Vec<String>,
}

impl WorkflowAccountPolicy {
    /// Map the serde manifest policy to the pure selector policy (1:1).
    pub fn to_selector_policy(&self) -> crate::account_selector::AccountPolicy {
        crate::account_selector::AccountPolicy {
            name: self.name.clone(),
            provider_allow: self.provider_allow.clone(),
            // Phase 2f (#151): the serde manifest policy has no
            // `provider_deny` knob (the implementer-provider deny is
            // stamped in by `review_stage::select_independent_reviewer`,
            // not declared in the workflow file). Mirror as empty here.
            provider_deny: Vec::new(),
            model_allow: self.model_allow.clone(),
            runner_class_allow: self.runner_class_allow.clone(),
            stage_allow: self.stage_allow.clone(),
            group_allow: self.group_allow.clone(),
            group_prefer: self.group_prefer.clone(),
        }
    }

    /// Every policy string, for parse-time validation.
    fn all_strings(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.name.as_str())
            .chain(self.provider_allow.iter().map(String::as_str))
            .chain(self.model_allow.iter().map(String::as_str))
            .chain(self.runner_class_allow.iter().map(String::as_str))
            .chain(self.stage_allow.iter().map(String::as_str))
            .chain(self.group_allow.iter().map(String::as_str))
            .chain(self.group_prefer.iter().map(String::as_str))
    }
}

/// The parsed Workflow Manifest frontmatter.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowManifest {
    pub version: u32,
    /// Issue #47: optional override for the Artifact Dir the lane
    /// scaffolds the `.overmind/` tree under. Added as an explicit
    /// known field so `deny_unknown_fields` stays strict (a manifest
    /// naming `artifact_dir` is accepted; any *other* unknown key is
    /// still rejected). Absent → `.overmind` (see
    /// `artifact_dir_resolved`). Always git-excluded, never committed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_dir: Option<String>,
    /// Issue #61: optional account-selection policy (provider/model/
    /// runner-class + sanitized group allow/prefer). Absent ⇒ default
    /// ⇒ permissive. Raw account ids / credentials rejected at parse.
    #[serde(default)]
    pub account_policy: WorkflowAccountPolicy,
    pub stages: Vec<StageSpec>,
}

impl WorkflowManifest {
    /// The resolved Artifact Dir: the workflow override if present,
    /// else the `.overmind` default. The single source of truth for
    /// the artifact root (the lane parameterizes the Stage Runner with
    /// this and writes the per-worktree exclude line for it).
    pub fn artifact_dir_resolved(&self) -> &str {
        self.artifact_dir.as_deref().unwrap_or(".overmind")
    }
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
    Missing {
        path: PathBuf,
    },
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    NoFrontmatter {
        path: PathBuf,
    },
    Schema {
        path: PathBuf,
        detail: String,
    },
    UnsupportedShape {
        path: PathBuf,
        detail: String,
    },
    Template {
        path: PathBuf,
        field: String,
        detail: String,
    },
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
                "Wrap the workflow in a leading `---` ... `---` YAML frontmatter block.".to_string()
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
/// one-action-per-stage contract, never by provider. Also validates
/// `artifact_dir` when present: rejects empty, absolute, or
/// `..`-escaping paths so `workdir.join(artifact_dir)` can never
/// escape the worktree (PathBuf::join on an absolute component
/// silently discards the base).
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
    // Phase 2f (#151/#153): accept the Phase 2a base (3-stage), the
    // Phase 2f review (4-stage), or the Phase 2f master-merge (5-stage)
    // shape. Anything else is unsupported.
    let ok = ids == PHASE_2_BASE_STAGE_IDS
        || ids == PHASE_2F_FULL_STAGE_IDS
        || ids == PHASE_2F_WITH_MERGE_STAGE_IDS;
    if !ok {
        return Err(WorkflowError::UnsupportedShape {
            path: path.to_path_buf(),
            detail: format!(
                "stages {ids:?} unsupported; Phase 2 supports plan -> execute -> verify [-> review [-> merge]]"
            ),
        });
    }
    // Phase 2f (#153) AC1: the merge stage MUST use runner: master; no
    // other stage may use runner: master. This is a contract test: agent
    // containers must never receive merge-capable credentials, and the
    // only way the dispatcher recognises "do not send to a container" is
    // the Master runner tag on the merge stage.
    for s in &m.stages {
        match (s.id.as_str(), s.runner) {
            ("merge", Runner::Master) => {}
            ("merge", _) => {
                return Err(WorkflowError::Schema {
                    path: path.to_path_buf(),
                    detail: "stage `merge` must declare runner: master".into(),
                });
            }
            (_, Runner::Master) => {
                return Err(WorkflowError::Schema {
                    path: path.to_path_buf(),
                    detail: format!(
                        "runner: master is only valid on the merge stage; found on `{}`",
                        s.id
                    ),
                });
            }
            _ => {}
        }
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
    // M1: validate artifact_dir is a safe relative path inside the
    // worktree. PathBuf::join on an absolute component silently discards
    // the base, so an absolute or `..`-containing path would escape the
    // worktree. Reject before any caller (lane or runner) can misuse it.
    if let Some(d) = &m.artifact_dir {
        let p = std::path::Path::new(d);
        let is_bad = d.is_empty()
            || p.is_absolute()
            || d.starts_with('~')
            || p.components().any(|c| c == std::path::Component::ParentDir);
        if is_bad {
            return Err(WorkflowError::Schema {
                path: path.to_path_buf(),
                detail: format!(
                    "artifact_dir must be a relative path inside the worktree \
                     (no absolute path, no `..`): {d:?}"
                ),
            });
        }
    }
    // Issue #61: an OPTIONAL account_policy must never carry raw account
    // ids or credential references in a repo workflow file (AC2). The
    // conservative #61 rule: reject any credential-like string and any
    // value containing `:` / `=` / whitespace / `/` (an account-id slug
    // could embed these; a live configured-account-id cross-check needs
    // live config and is deferred to #62 — Framing 3). Group/provider/
    // model/stage/runner-class labels never need those chars.
    for s in m.account_policy.all_strings() {
        if crate::accounts::is_credential_like(s) {
            return Err(WorkflowError::Schema {
                path: path.to_path_buf(),
                detail: "account_policy contains a credential-like value (raw \
                     account ids / credentials are forbidden in workflow files)"
                    .to_string(),
            });
        }
        if s.chars()
            .any(|c| c == ':' || c == '=' || c == '/' || c.is_whitespace())
        {
            return Err(WorkflowError::Schema {
                path: path.to_path_buf(),
                detail: format!(
                    "account_policy value {s:?} is shape-violating (no `:` `=` \
                     `/` or whitespace allowed in a sanitized policy label)"
                ),
            });
        }
    }
    Ok(())
}

/// The closed set of variables a Stage Spec template may reference.
/// An unknown `{{ key }}` is a `Template` error (fail closed).
#[derive(Debug, Clone)]
pub struct RenderVars {
    pub issue_number: u64,
    pub repo: String,
    pub default_branch: String,
    pub job_id: String,
    pub attempt_id: String,
    pub workflow_hash: String,
    pub branch_name: String,
}

impl RenderVars {
    fn as_map(&self) -> BTreeMap<&'static str, String> {
        let mut m = BTreeMap::new();
        m.insert("issue_number", self.issue_number.to_string());
        m.insert("repo", self.repo.clone());
        m.insert("default_branch", self.default_branch.clone());
        m.insert("job_id", self.job_id.clone());
        m.insert("attempt_id", self.attempt_id.clone());
        m.insert("workflow_hash", self.workflow_hash.clone());
        m.insert("branch_name", self.branch_name.clone());
        m
    }
}

/// A stage with its single action rendered to a concrete string.
#[derive(Debug, Clone)]
pub struct RenderedStage {
    pub id: String,
    pub runner: Runner,
    /// The rendered prompt or command. `None` only for skill-chain
    /// stages (skills are names, not templated in Phase 2a).
    pub rendered: Option<String>,
    pub skills: Vec<String>,
}

/// The fully rendered workflow. Phase 2a only proves this is
/// producible; #46 consumes it to run stages.
#[derive(Debug, Clone)]
pub struct RenderedWorkflow {
    pub stages: Vec<RenderedStage>,
}

/// Substitute `{{ key }}` (any internal spacing) from `map`. Unknown
/// key or an unbalanced `{{` → `Err(detail)`. UTF-8-safe: all slicing
/// is on the ASCII `{{`/`}}` byte offsets returned by `str::find`
/// (always char boundaries) and copying is by `&str`, never
/// byte-as-char — multibyte template text survives verbatim.
pub fn substitute(input: &str, map: &BTreeMap<&'static str, String>) -> Result<String, String> {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let after = &rest[open + 2..];
        let close = after
            .find("}}")
            .ok_or_else(|| "unbalanced `{{` (no closing `}}`)".to_string())?;
        let key = after[..close].trim();
        match map.get(key) {
            Some(v) => out.push_str(v),
            None => {
                return Err(format!(
                    "unknown placeholder `{{{{ {key} }}}}` (known: {:?})",
                    map.keys().collect::<Vec<_>>()
                ))
            }
        }
        rest = &after[close + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Render every stage's single action with `vars`. Fails closed on any
/// unknown placeholder or unbalanced braces (→ `invalid_workflow`).
pub fn render(
    loaded: &LoadedWorkflow,
    vars: &RenderVars,
) -> Result<RenderedWorkflow, WorkflowError> {
    let map = vars.as_map();
    let mut stages = Vec::with_capacity(loaded.manifest.stages.len());
    for (idx, s) in loaded.manifest.stages.iter().enumerate() {
        let (raw, kind) = if let Some(t) = &s.prompt_template {
            (Some(t.as_str()), "prompt_template")
        } else if let Some(c) = &s.command {
            (Some(c.as_str()), "command")
        } else {
            (None, "skills")
        };
        let rendered = match raw {
            Some(template) => {
                let field = format!("stages[{idx}].{}.{kind}", s.id);
                let r = substitute(template, &map).map_err(|detail| WorkflowError::Template {
                    path: PathBuf::new(),
                    field,
                    detail,
                })?;
                Some(r)
            }
            None => None,
        };
        stages.push(RenderedStage {
            id: s.id.clone(),
            runner: s.runner,
            rendered,
            skills: s.skills.clone(),
        });
    }
    Ok(RenderedWorkflow { stages })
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
            PHASE_2_BASE_STAGE_IDS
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
        let err =
            load(std::path::Path::new("/no/such/OVERMIND_WORKFLOW.md")).expect_err("missing file");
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
        let f = write_tmp("---\nversion: 1\nstages: []\nbogus: 1\n---\n");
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
        assert!(err.detail().contains("plan -> execute -> verify"));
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

    // ---- Phase 2f (#151) optional `review` 4th stage --------------------

    const VALID_4_STAGE: &str = "---\nversion: 1\nstages:\n  - id: plan\n    runner: claude\n    prompt_template: \"p {{ issue_number }}\"\n  - id: execute\n    runner: claude\n    prompt_template: \"e {{ issue_number }}\"\n  - id: verify\n    runner: shell\n    command: \"true\"\n  - id: review\n    runner: claude\n    prompt_template: \"r {{ issue_number }}\"\n---\n";

    #[test]
    fn four_stage_manifest_with_review_loads() {
        let f = write_tmp(VALID_4_STAGE);
        let loaded = load(f.path()).expect("4-stage manifest should load");
        assert_eq!(loaded.manifest.stages.len(), 4);
        assert_eq!(loaded.manifest.stages[3].id, "review");
        assert_eq!(loaded.manifest.stages[3].runner, Runner::Claude);
    }

    #[test]
    fn five_stage_manifest_rejected() {
        // Append a bogus 5th stage so the shape is no longer one of the
        // two supported lists.
        let bad = "---\nversion: 1\nstages:\n  - id: plan\n    runner: claude\n    prompt_template: \"p\"\n  - id: execute\n    runner: claude\n    prompt_template: \"e\"\n  - id: verify\n    runner: shell\n    command: \"true\"\n  - id: review\n    runner: claude\n    prompt_template: \"r\"\n  - id: extra\n    runner: shell\n    command: \"true\"\n---\n";
        let f = write_tmp(bad);
        let err = load(f.path()).expect_err("5-stage manifest must be rejected");
        assert!(matches!(err, WorkflowError::UnsupportedShape { .. }));
    }

    #[test]
    fn three_stage_manifest_still_loads() {
        // Regression guard: existing 3-stage manifests must not be broken
        // by Phase 2f's 4-stage extension.
        const VALID_3_STAGE: &str = "---\nversion: 1\nstages:\n  - id: plan\n    runner: claude\n    prompt_template: \"p {{ issue_number }}\"\n  - id: execute\n    runner: claude\n    prompt_template: \"e {{ issue_number }}\"\n  - id: verify\n    runner: shell\n    command: \"true\"\n---\n";
        let f = write_tmp(VALID_3_STAGE);
        assert!(load(f.path()).is_ok());
    }

    // ---- Phase 2f (#153) optional 5th master-executed `merge` stage ----

    const VALID_5_STAGE_WITH_MERGE: &str = "---\nversion: 1\nstages:\n  - id: plan\n    runner: claude\n    prompt_template: \"p {{ issue_number }}\"\n  - id: execute\n    runner: claude\n    prompt_template: \"e {{ issue_number }}\"\n  - id: verify\n    runner: shell\n    command: \"true\"\n  - id: review\n    runner: claude\n    prompt_template: \"r {{ issue_number }}\"\n  - id: merge\n    runner: master\n    command: \"merge\"\n---\n";

    #[test]
    fn five_stage_manifest_with_master_merge_loads() {
        let f = write_tmp(VALID_5_STAGE_WITH_MERGE);
        let loaded = load(f.path()).expect("5-stage manifest with merge should load");
        assert_eq!(loaded.manifest.stages.len(), 5);
        assert_eq!(loaded.manifest.stages[4].id, "merge");
        assert!(matches!(loaded.manifest.stages[4].runner, Runner::Master));
    }

    #[test]
    fn merge_stage_with_non_master_runner_rejected() {
        let bad = VALID_5_STAGE_WITH_MERGE.replace("runner: master", "runner: claude");
        let f = write_tmp(&bad);
        let err = load(f.path()).expect_err("must reject merge with non-master runner");
        let s = format!("{err:?}");
        assert!(
            s.contains("merge") && s.contains("master"),
            "error must explain merge needs runner: master; got {s}"
        );
    }

    #[test]
    fn master_runner_on_non_merge_stage_rejected() {
        let bad = VALID_5_STAGE_WITH_MERGE.replace(
            "  - id: verify\n    runner: shell\n    command: \"true\"",
            "  - id: verify\n    runner: master\n    command: \"true\"",
        );
        let f = write_tmp(&bad);
        assert!(
            load(f.path()).is_err(),
            "runner: master only allowed on the merge stage"
        );
    }
}

#[cfg(test)]
mod render_tests {
    use super::*;

    fn vars() -> RenderVars {
        RenderVars {
            issue_number: 45,
            repo: "Ciscodefran/overmind".to_string(),
            default_branch: "main".to_string(),
            job_id: "job-abc".to_string(),
            attempt_id: "att-1".to_string(),
            workflow_hash: "deadbeef".to_string(),
            branch_name: "overmind/issue-45".to_string(),
        }
    }

    fn manifest_with(plan_tpl: &str) -> WorkflowManifest {
        WorkflowManifest {
            version: 1,
            artifact_dir: None,
            account_policy: WorkflowAccountPolicy::default(),
            stages: vec![
                StageSpec {
                    id: "plan".into(),
                    runner: Runner::Claude,
                    prompt_template: Some(plan_tpl.to_string()),
                    command: None,
                    skills: vec![],
                },
                StageSpec {
                    id: "execute".into(),
                    runner: Runner::Claude,
                    prompt_template: Some("do {{ issue_number }}".into()),
                    command: None,
                    skills: vec![],
                },
                StageSpec {
                    id: "verify".into(),
                    runner: Runner::Shell,
                    prompt_template: None,
                    command: Some("cargo test --workspace".into()),
                    skills: vec![],
                },
            ],
        }
    }

    fn loaded(m: WorkflowManifest) -> LoadedWorkflow {
        LoadedWorkflow {
            manifest: m,
            raw: b"raw".to_vec(),
            hash: "deadbeef".into(),
        }
    }

    #[test]
    fn render_substitutes_all_known_vars() {
        let lw = loaded(manifest_with(
            "Plan #{{ issue_number }} in {{ repo }} on {{default_branch}}; branch {{ branch_name }}",
        ));
        let r = render(&lw, &vars()).expect("renders");
        assert_eq!(
            r.stages[0].rendered.as_deref(),
            Some("Plan #45 in Ciscodefran/overmind on main; branch overmind/issue-45")
        );
        // The shell command stage renders too (no vars → unchanged).
        assert_eq!(
            r.stages[2].rendered.as_deref(),
            Some("cargo test --workspace")
        );
        assert_eq!(r.stages[0].id, "plan");
    }

    #[test]
    fn render_unknown_placeholder_is_template_error_naming_the_stage() {
        let lw = loaded(manifest_with("Plan {{ nope }}"));
        let err = render(&lw, &vars()).expect_err("unknown var");
        match &err {
            WorkflowError::Template { field, detail, .. } => {
                assert_eq!(field, "stages[0].plan.prompt_template");
                assert!(detail.contains("nope"), "names the bad key: {detail}");
            }
            other => panic!("expected Template, got {other:?}"),
        }
        assert_eq!(err.reason_code(), "invalid_workflow");
    }

    #[test]
    fn render_unbalanced_braces_is_template_error() {
        let lw = loaded(manifest_with("Plan {{ issue_number "));
        let err = render(&lw, &vars()).expect_err("unbalanced");
        assert!(matches!(err, WorkflowError::Template { .. }));
        assert!(err.detail().contains("unbalanced"));
    }

    #[test]
    fn render_preserves_multibyte_template() {
        let lw = loaded(manifest_with(
            "Café plan — issue {{ issue_number }} 日本語 🚀",
        ));
        let r = render(&lw, &vars()).expect("renders");
        assert_eq!(
            r.stages[0].rendered.as_deref(),
            Some("Café plan — issue 45 日本語 🚀")
        );
    }

    #[test]
    fn substitute_is_utf8_safe_and_handles_spacing() {
        let mut map = std::collections::BTreeMap::new();
        map.insert("a", "X".to_string());
        assert_eq!(
            substitute("{{a}}-{{ a }}-{{  a  }}", &map).unwrap(),
            "X-X-X"
        );
        assert_eq!(substitute("no vars", &map).unwrap(), "no vars");
        // Regression: multibyte text before/around the placeholder must
        // survive verbatim (no byte-as-char corruption / boundary panic).
        assert_eq!(
            substitute("café — über {{a}} 日本語 🚀", &map).unwrap(),
            "café — über X 日本語 🚀"
        );
        assert!(
            substitute("{{}}", &map).is_err(),
            "empty key is unknown -> fail closed"
        );
        assert!(substitute("{{ a ", &map).is_err(), "unbalanced");
    }
}

#[cfg(test)]
mod artifact_dir_tests {
    use super::*;
    use std::io::Write;

    fn write_tmp(body: &str) -> tempfile::NamedTempFile {
        let mut f = tempfile::NamedTempFile::new().expect("tempfile");
        f.write_all(body.as_bytes()).expect("write");
        f.flush().expect("flush");
        f
    }

    const WITHOUT: &str = "---\nversion: 1\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: claude\n    prompt_template: \"do {{ issue_number }}\"\n  - id: verify\n    runner: shell\n    command: \"cargo test\"\n---\n# docs\n";

    const WITH_OVERRIDE: &str = "---\nversion: 1\nartifact_dir: \".om-out\"\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: claude\n    prompt_template: \"do {{ issue_number }}\"\n  - id: verify\n    runner: shell\n    command: \"cargo test\"\n---\n# docs\n";

    #[test]
    fn absent_artifact_dir_resolves_to_overmind_default() {
        let f = write_tmp(WITHOUT);
        let loaded = load(f.path()).expect("valid manifest");
        assert_eq!(loaded.manifest.artifact_dir, None);
        assert_eq!(loaded.manifest.artifact_dir_resolved(), ".overmind");
    }

    #[test]
    fn present_artifact_dir_is_used_verbatim() {
        let f = write_tmp(WITH_OVERRIDE);
        let loaded = load(f.path()).expect("valid manifest with override");
        assert_eq!(loaded.manifest.artifact_dir.as_deref(), Some(".om-out"));
        assert_eq!(loaded.manifest.artifact_dir_resolved(), ".om-out");
    }

    #[test]
    fn unknown_top_level_field_is_still_rejected() {
        let f = write_tmp("---\nversion: 1\nartifact_dir: \".om\"\nbogus: 1\nstages: []\n---\n");
        let err = load(f.path()).expect_err("unknown field still rejected");
        match &err {
            WorkflowError::Schema { detail, .. } => {
                assert!(detail.contains("bogus"), "names the field: {detail}");
            }
            other => panic!("expected Schema, got {other:?}"),
        }
    }

    #[test]
    fn manifest_round_trips_artifact_dir_through_serde() {
        let m = WorkflowManifest {
            version: 1,
            artifact_dir: Some(".custom".to_string()),
            account_policy: WorkflowAccountPolicy::default(),
            stages: vec![],
        };
        let json = serde_json::to_value(&m).unwrap();
        assert_eq!(json["artifact_dir"], serde_json::json!(".custom"));
        let m_none = WorkflowManifest {
            version: 1,
            artifact_dir: None,
            account_policy: WorkflowAccountPolicy::default(),
            stages: vec![],
        };
        let json_none = serde_json::to_value(&m_none).unwrap();
        assert!(
            json_none.get("artifact_dir").is_none(),
            "None artifact_dir is skipped: {json_none}"
        );
    }

    // M1: safety validation — artifact_dir must be a relative path
    // inside the worktree (no absolute, no `..`, no empty).

    #[test]
    fn absolute_artifact_dir_is_rejected() {
        let body = "---\nversion: 1\nartifact_dir: \"/etc\"\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: claude\n    prompt_template: \"do {{ issue_number }}\"\n  - id: verify\n    runner: shell\n    command: \"cargo test\"\n---\n# docs\n";
        let f = write_tmp(body);
        let err = load(f.path()).expect_err("absolute artifact_dir must be rejected");
        match &err {
            WorkflowError::Schema { detail, .. } => {
                assert!(
                    detail.contains("artifact_dir"),
                    "detail names artifact_dir: {detail}"
                );
            }
            other => panic!("expected Schema, got {other:?}"),
        }
    }

    #[test]
    fn parent_escaping_artifact_dir_is_rejected() {
        let body = "---\nversion: 1\nartifact_dir: \"../escape\"\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: claude\n    prompt_template: \"do {{ issue_number }}\"\n  - id: verify\n    runner: shell\n    command: \"cargo test\"\n---\n# docs\n";
        let f = write_tmp(body);
        let err = load(f.path()).expect_err(".. artifact_dir must be rejected");
        match &err {
            WorkflowError::Schema { detail, .. } => {
                assert!(
                    detail.contains("artifact_dir"),
                    "detail names artifact_dir: {detail}"
                );
            }
            other => panic!("expected Schema, got {other:?}"),
        }
    }

    #[test]
    fn empty_artifact_dir_is_rejected() {
        let body = "---\nversion: 1\nartifact_dir: \"\"\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: claude\n    prompt_template: \"do {{ issue_number }}\"\n  - id: verify\n    runner: shell\n    command: \"cargo test\"\n---\n# docs\n";
        let f = write_tmp(body);
        let err = load(f.path()).expect_err("empty artifact_dir must be rejected");
        match &err {
            WorkflowError::Schema { detail, .. } => {
                assert!(
                    detail.contains("artifact_dir"),
                    "detail names artifact_dir: {detail}"
                );
            }
            other => panic!("expected Schema, got {other:?}"),
        }
    }

    #[test]
    fn nested_relative_artifact_dir_is_accepted() {
        let body = "---\nversion: 1\nartifact_dir: \".overmind/sub\"\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: claude\n    prompt_template: \"do {{ issue_number }}\"\n  - id: verify\n    runner: shell\n    command: \"cargo test\"\n---\n# docs\n";
        let f = write_tmp(body);
        let loaded = load(f.path()).expect("nested relative artifact_dir is valid");
        assert_eq!(loaded.manifest.artifact_dir_resolved(), ".overmind/sub");
    }

    // Issue #61: OPTIONAL account_policy manifest block. Absent ⇒
    // permissive default; valid policy round-trips and maps 1:1 to the
    // pure selector; credential-like / shape-violating strings rejected
    // at parse time via the existing Schema path.

    #[test]
    fn account_policy_absent_is_permissive_default() {
        let f = write_tmp(WITHOUT);
        let loaded = load(f.path()).expect("valid manifest without account_policy");
        assert_eq!(
            loaded.manifest.account_policy,
            WorkflowAccountPolicy::default()
        );
        assert_eq!(
            loaded.manifest.account_policy.to_selector_policy(),
            crate::account_selector::AccountPolicy::default()
        );
    }

    #[test]
    fn valid_account_policy_parses() {
        let body = "---\nversion: 1\naccount_policy:\n  name: pool-a\n  provider_allow: [claude]\n  model_allow: [sonnet]\n  runner_class_allow: [std]\n  stage_allow: [execute]\n  group_allow: [team-a]\n  group_prefer: [team-a]\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: claude\n    prompt_template: \"do {{ issue_number }}\"\n  - id: verify\n    runner: shell\n    command: \"cargo test\"\n---\n# docs\n";
        let f = write_tmp(body);
        let loaded = load(f.path()).expect("valid manifest with account_policy");
        let ap = &loaded.manifest.account_policy;
        assert_eq!(ap.name, "pool-a");
        assert_eq!(ap.provider_allow, vec!["claude".to_string()]);
        assert_eq!(ap.model_allow, vec!["sonnet".to_string()]);
        assert_eq!(ap.runner_class_allow, vec!["std".to_string()]);
        assert_eq!(ap.stage_allow, vec!["execute".to_string()]);
        assert_eq!(ap.group_allow, vec!["team-a".to_string()]);
        assert_eq!(ap.group_prefer, vec!["team-a".to_string()]);
        let sel = ap.to_selector_policy();
        assert_eq!(
            sel,
            crate::account_selector::AccountPolicy {
                name: "pool-a".to_string(),
                provider_allow: vec!["claude".to_string()],
                provider_deny: Vec::new(),
                model_allow: vec!["sonnet".to_string()],
                runner_class_allow: vec!["std".to_string()],
                stage_allow: vec!["execute".to_string()],
                group_allow: vec!["team-a".to_string()],
                group_prefer: vec!["team-a".to_string()],
            }
        );
    }

    #[test]
    fn account_policy_credential_like_is_rejected() {
        let body = "---\nversion: 1\naccount_policy:\n  provider_allow: [\"sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\"]\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: claude\n    prompt_template: \"do {{ issue_number }}\"\n  - id: verify\n    runner: shell\n    command: \"cargo test\"\n---\n# docs\n";
        let f = write_tmp(body);
        let err = load(f.path()).expect_err("credential-like account_policy must be rejected");
        match &err {
            WorkflowError::Schema { detail, .. } => {
                assert!(
                    detail.contains("account_policy"),
                    "detail names account_policy: {detail}"
                );
            }
            other => panic!("expected Schema, got {other:?}"),
        }
        assert_eq!(err.reason_code(), "invalid_workflow");
    }

    #[test]
    fn account_policy_shape_violating_is_rejected() {
        let body = "---\nversion: 1\naccount_policy:\n  group_allow: [\"a/b\"]\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: claude\n    prompt_template: \"do {{ issue_number }}\"\n  - id: verify\n    runner: shell\n    command: \"cargo test\"\n---\n# docs\n";
        let f = write_tmp(body);
        let err = load(f.path()).expect_err("shape-violating account_policy must be rejected");
        match &err {
            WorkflowError::Schema { detail, .. } => {
                assert!(
                    detail.contains("account_policy"),
                    "detail names account_policy: {detail}"
                );
            }
            other => panic!("expected Schema, got {other:?}"),
        }
        assert_eq!(err.reason_code(), "invalid_workflow");
    }
}
