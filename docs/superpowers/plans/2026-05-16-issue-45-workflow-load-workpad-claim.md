# Issue 45 — Workflow load/validate/render + Workpad claim Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give the master a fail-closed input gate that loads, schema-validates, template-renders, and snapshot-hashes a repo-owned `OVERMIND_WORKFLOW.md`, then creates or finds the single `## Overmind Workpad` GitHub issue comment and records the lane-claim boundary in durable state — or, on any workflow problem, writes the Workpad `blocked`/`invalid_workflow` and claims nothing.

**Architecture:** Three new master modules behind small interfaces. `workflow` owns parse → schema/shape validation → templating → SHA-256 snapshot (pure, no I/O beyond reading the file). `workpad` owns the `WorkpadState` enum, the canonical Workpad comment body, and a `WorkpadStore` trait (production impl shells to `gh api`; tests use an in-memory fake). `claim` orchestrates: load → render → find-or-create Workpad → persist a `jobs` row, with every workflow failure routed to a `blocked`/`invalid_workflow` Workpad and **no** durable claim. Durable state extends the existing SQLite migration set with a `jobs` table. The Phase 2a runtime stays fixed to `plan -> execute -> verify`: the loader validates by stage **id** and a generic `runner` enum, never by provider, preserving the workflow-extensibility decision.

**Tech Stack:** Rust 2021, tokio (current-thread on the master), `serde` + `serde_yml` (frontmatter), `serde_json` (canonical Workpad block), `sha2` (snapshot hash), `rusqlite` (durable state), `uuid` (ids), `chrono` (timestamps), `async-trait` (the `WorkpadStore` seam — already a workspace dependency, used by the worker's `DockerKill`; newly referenced by the master crate). The Workpad talks to GitHub by shelling to the `gh` CLI (the project's established GitHub touchpoint; mirrors `tracer.rs`→`docker`, `bootstrap.rs`→`ssh`). **No new workspace dependencies.**

**Issue:** [#45 — Phase 2a Impl 1: Workflow load/validate/render + Workpad claim](https://github.com/Ciscodefran/overmind/issues/45) (Parent: #40; preserves #39 umbrella invariants and `docs/superpowers/specs/2026-05-15-workflow-extensibility-and-followups.md`).

**Domain language:** [`CONTEXT.md`](../../../CONTEXT.md) — new terms added in Task 1: "Workflow Manifest", "Stage Spec", "Overmind Workpad", "Lane Claim", "Workpad State".

---

## File map

**Create:**
- `crates/master/src/workflow.rs` — Workflow Manifest: `WorkflowManifest`, `StageSpec`, `Runner`, `WorkflowError`, `LoadedWorkflow`, `RenderVars`, `RenderedWorkflow`, `load()`, `render()`, `snapshot_hash()`, `split_frontmatter()`.
- `crates/master/src/workpad.rs` — `WorkpadState`, `WorkpadClaim`, `BlockedInfo`, `WORKPAD_HEADING`, `render_workpad_body()`, `WorkpadComment`, `WorkpadStore` trait, `GhWorkpadStore`, and (cfg(test)) `FakeWorkpadStore`.
- `crates/master/src/claim.rs` — `ClaimRequest`, `ClaimOutcome`, `ClaimError`, `claim_issue()`.
- `docs/examples/OVERMIND_WORKFLOW.md` — the canonical example/fixture workflow.
- `scripts/test/slice45_e2e.sh` — opt-in (`OVERMIND_E2E=1`) end-to-end smoke: valid workflow → `claimed`; invalid workflow → `blocked`/`invalid_workflow`.

**Modify:**
- `crates/master/Cargo.toml` — add `async-trait.workspace = true`.
- `crates/master/src/lib.rs` — add `pub mod claim; pub mod workflow; pub mod workpad;`.
- `crates/master/src/state.rs` — append migration v2 (`jobs` table), `JobRow`, `claim_job()`, `find_job_by_issue()`, `set_job_state()`.
- `crates/master/src/main.rs` — add `ClaimIssue` subcommand + `run_claim_issue` handler.
- `CONTEXT.md` — Phase 2a domain terms + relationships.

**Regression net (must stay green):** `cargo test --workspace` (baseline at branch point: 297 passed, 1 ignored, 0 failed). No existing behavior changes — this slice is purely additive.

---

## Setup

- [ ] **Confirm the worktree + clean baseline**

We are already in an isolated worktree (`.claude/worktrees/issue-45-workflow-workpad-claim`, branch `worktree-issue-45-workflow-workpad-claim`, branched fresh from `origin/main`). Do **not** create a new branch.

Run: `cargo test --workspace 2>&1 | tail -5`
Expected: all tests PASS (regression baseline this slice must preserve — 297 passed, 1 ignored).

---

## Task 1: Domain language, module scaffolding, and the async-trait dependency

Land the docs and compile-only scaffolding so later tasks have stable module paths and the `CONTEXT.md` vocabulary is the contract reviewers check against. No logic yet.

**Files:**
- Modify: `CONTEXT.md`
- Modify: `crates/master/Cargo.toml`
- Modify: `crates/master/src/lib.rs`
- Create: `crates/master/src/workflow.rs`
- Create: `crates/master/src/workpad.rs`
- Create: `crates/master/src/claim.rs`

- [ ] **Step 1: Extend `CONTEXT.md` with Phase 2a domain language**

In `CONTEXT.md`, after the `**Heartbeat Transport**:` definition block and before the `## Relationships` heading, insert:

```markdown
**Workflow Manifest**:
The repository-owned `OVERMIND_WORKFLOW.md` the master loads, schema-validates, template-renders, and SHA-256 snapshots before claiming a lane. It declares the fixed Phase 2a `plan -> execute -> verify` **Stage Specs**. It is the project-owned automation contract; there is no default fallback.
_Avoid_: workflow config, manifest file, spec document

**Stage Spec**:
One declared stage inside a **Workflow Manifest**: a stage `id`, a generic `runner` (`claude`, `codex`, `gemini`, or `shell`), and exactly one of a prompt template, a command, or a skill chain. The master depends on the stage `id` and runner contract, never on a specific provider.
_Avoid_: stage config, runner block, job spec

**Overmind Workpad**:
Exactly one master-managed GitHub issue comment, headed `## Overmind Workpad`, that is the issue-side source of truth for a job's **Workpad State** and **Lane Claim**. The master creates it or finds the existing one; agents never post duplicate progress comments.
_Avoid_: status comment, dashboard, progress note

**Lane Claim**:
The boundary at which the master commits a job to one account/lane and records `job_id`, `attempt_id`, `issue_number`, **Workpad State**, workflow ref + snapshot hash, account, lane, current stage, and the Workpad comment id to durable state. An invalid **Workflow Manifest** produces no Lane Claim.
_Avoid_: job claim, lease, lane lock

**Workpad State**:
The lifecycle state shown on the **Overmind Workpad** and stored with the **Lane Claim**: one of `claimed`, `planning`, `executing`, `verifying`, `pr_opened`, `pending`, `blocked`, `failed`.
_Avoid_: job status, phase, stage
```

- [ ] **Step 2: Extend the `## Relationships` section of `CONTEXT.md`**

At the end of the `## Relationships` list in `CONTEXT.md`, append:

```markdown
- The master loads exactly one repository-owned **Workflow Manifest** and must validate, render, and snapshot it before any **Lane Claim**; a missing, schema-invalid, shape-invalid, or unrenderable Manifest yields a `blocked` **Overmind Workpad** with reason `invalid_workflow` and no **Lane Claim**.
- A **Workflow Manifest** declares exactly the fixed Phase 2a **Stage Specs** `plan -> execute -> verify`; the master validates by stage id and runner contract, never by provider, so review/runner providers stay interchangeable.
- Each GitHub issue has exactly one **Overmind Workpad**; the master creates it or finds the existing one and records the **Lane Claim** and **Workpad State** there and in durable state.
```

- [ ] **Step 3: Add `async-trait` to the master crate**

In `crates/master/Cargo.toml`, in the `[dependencies]` table, add this line in alphabetical position (immediately after `anyhow.workspace = true`):

```toml
async-trait.workspace = true
```

(`async-trait` is already declared in the workspace `[workspace.dependencies]`; this only references it from the master crate, mirroring the worker's `DockerKill` trait.)

- [ ] **Step 4: Declare the three modules**

In `crates/master/src/lib.rs`, the module list is currently:

```rust
pub mod amqp;
pub mod bootstrap;
pub mod config;
pub mod daemon;
pub mod heartbeat;
pub mod job_transport;
pub mod nfs;
pub mod protocol;
pub mod registry;
pub mod state;
pub mod submit;
pub mod tracer;
pub mod verify;
```

Change it to (keep alphabetical ordering):

```rust
pub mod amqp;
pub mod bootstrap;
pub mod claim;
pub mod config;
pub mod daemon;
pub mod heartbeat;
pub mod job_transport;
pub mod nfs;
pub mod protocol;
pub mod registry;
pub mod state;
pub mod submit;
pub mod tracer;
pub mod verify;
pub mod workflow;
pub mod workpad;
```

- [ ] **Step 5: Create the three module files with compile-only stubs**

Create `crates/master/src/workflow.rs`:

```rust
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
```

Create `crates/master/src/workpad.rs`:

```rust
//! Overmind Workpad — Issue #45.
//!
//! Exactly one master-managed GitHub issue comment, headed
//! `## Overmind Workpad`, is the issue-side source of truth for the
//! Workpad State and Lane Claim. `WorkpadStore` is the seam: production
//! shells to `gh api`; tests use an in-memory fake. The comment body
//! carries a canonical JSON block (machine source of truth) plus a
//! short human summary.
```

Create `crates/master/src/claim.rs`:

```rust
//! Lane Claim orchestration — Issue #45.
//!
//! `claim_issue` ties the input gate together: load + render the
//! Workflow Manifest, then find-or-create the single Overmind Workpad
//! and persist the Lane Claim to durable state. Any Manifest problem
//! routes to a `blocked`/`invalid_workflow` Workpad and claims nothing
//! (no silent fallback).
```

- [ ] **Step 6: Verify it compiles and the suite is still green**

Run: `cargo test --workspace 2>&1 | tail -5`
Expected: all tests PASS (the three new modules are empty doc-comment files; `async-trait` now compiled into the master crate; no behavior change).

- [ ] **Step 7: Commit**

```bash
git add CONTEXT.md crates/master/Cargo.toml crates/master/src/lib.rs crates/master/src/workflow.rs crates/master/src/workpad.rs crates/master/src/claim.rs
git commit -m "$(cat <<'EOF'
Issue 45: scaffolding — domain language + modules + async-trait

Add Phase 2a domain terms (Workflow Manifest, Stage Spec, Overmind
Workpad, Lane Claim, Workpad State) and relationships to CONTEXT.md.
Declare empty workflow/workpad/claim modules and reference the existing
workspace async-trait dep from the master crate (the WorkpadStore seam,
mirroring the worker's DockerKill). No behavior change.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 2: `workflow::load` — frontmatter split, parse, schema/shape validation, snapshot hash

`load()` reads the file, splits YAML frontmatter from the human body, parses the manifest with `deny_unknown_fields`, validates the fixed Phase 2a shape, and returns the manifest plus the SHA-256 of the raw bytes. Every failure mode is a typed `WorkflowError` carrying the offending file/field and the human action — the exact data the Workpad `invalid_workflow` block needs.

**Files:**
- Modify: `crates/master/src/workflow.rs`

- [ ] **Step 1: Write the failing tests**

Append to `crates/master/src/workflow.rs`:

```rust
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
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p overmind --lib workflow::load_tests 2>&1 | tail -20`
Expected: FAIL — compile error, `load`/`snapshot_hash`/`split_frontmatter`/`WorkflowError`/`SUPPORTED_VERSION`/`PHASE_2A_STAGE_IDS`/`Runner`/`WorkflowManifest` not defined.

- [ ] **Step 3: Implement the loader**

Insert into `crates/master/src/workflow.rs`, immediately after the module doc-comment (before the `#[cfg(test)] mod load_tests`):

```rust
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
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p overmind --lib workflow::load_tests 2>&1 | tail -20`
Expected: PASS — all 8 `load_tests` green.

- [ ] **Step 5: Full suite still green**

Run: `cargo test --workspace 2>&1 | tail -5`
Expected: all tests PASS (purely additive).

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/workflow.rs
git commit -m "$(cat <<'EOF'
Issue 45: workflow — load/parse/validate + snapshot hash

workflow::load reads OVERMIND_WORKFLOW.md, splits YAML frontmatter from
the human body, parses WorkflowManifest with deny_unknown_fields, and
enforces the fixed Phase 2a shape (version 1; stages plan -> execute ->
verify; exactly one action per stage), returning the manifest + raw
bytes + SHA-256 snapshot. WorkflowError carries offending field +
human action for the Workpad invalid_workflow block. Validates by stage
id, never by provider.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 3: `workflow::render` — template variables and fail-closed invalid-template detection

`render()` substitutes the known `{{ var }}` placeholders in every stage's `prompt_template`/`command` and fails closed on an unknown placeholder or unbalanced braces. Phase 2a only needs rendering to *succeed* (proving the contract is satisfiable) or produce a `Template` error (→ `invalid_workflow`). Stages are not executed here (that is #46).

**Files:**
- Modify: `crates/master/src/workflow.rs`

- [ ] **Step 1: Write the failing tests**

Append to `crates/master/src/workflow.rs` (after `mod load_tests`):

```rust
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
        let lw = loaded(manifest_with("Café plan — issue {{ issue_number }} 日本語 🚀"));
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
        assert!(substitute("{{ a ", &map).is_err(), "unbalanced");
    }
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p overmind --lib workflow::render_tests 2>&1 | tail -20`
Expected: FAIL — `render`/`RenderVars`/`RenderedWorkflow`/`substitute` not defined.

- [ ] **Step 3: Implement rendering**

Append to `crates/master/src/workflow.rs` (after `validate_shape`, before the test modules):

```rust
use std::collections::BTreeMap;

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
pub fn substitute(
    input: &str,
    map: &BTreeMap<&'static str, String>,
) -> Result<String, String> {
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
                let r = substitute(template, &map).map_err(|detail| {
                    WorkflowError::Template {
                        path: PathBuf::new(),
                        field,
                        detail,
                    }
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
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p overmind --lib workflow::render_tests 2>&1 | tail -20`
Expected: PASS — all 5 `render_tests` green.

- [ ] **Step 5: Full suite still green**

Run: `cargo test --workspace 2>&1 | tail -5`
Expected: all tests PASS.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/workflow.rs
git commit -m "$(cat <<'EOF'
Issue 45: workflow — fail-closed template rendering

render() substitutes the closed RenderVars set ({{ issue_number }},
repo, default_branch, job_id, attempt_id, workflow_hash, branch_name)
into each stage's prompt_template/command. An unknown placeholder or
unbalanced braces is a Template error labelled by stages[i].<id>.<kind>
(→ invalid_workflow). Stages are rendered, not executed (that is #46).

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 4: `workpad` — state, canonical body, and the `WorkpadStore` seam

The `WorkpadState` enum, the canonical Workpad comment body (a JSON block as the machine source of truth plus a one-line human summary), and the `WorkpadStore` trait with a production `gh api` impl and an in-memory `FakeWorkpadStore` for tests. The seam means orchestration tests never touch GitHub.

**Files:**
- Modify: `crates/master/src/workpad.rs`

- [ ] **Step 1: Write the failing tests**

Append to `crates/master/src/workpad.rs`:

```rust
#[cfg(test)]
mod workpad_tests {
    use super::*;

    fn claim() -> WorkpadClaim {
        WorkpadClaim {
            job_id: "job-abc".into(),
            attempt_id: "att-1".into(),
            issue_number: 45,
            state: WorkpadState::Claimed,
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeef".into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "plan".into(),
            updated_at: "2026-05-16T00:00:00Z".into(),
            blocked: None,
        }
    }

    #[test]
    fn state_round_trips_as_snake_case() {
        assert_eq!(WorkpadState::PrOpened.as_str(), "pr_opened");
        assert_eq!(WorkpadState::Blocked.as_str(), "blocked");
        let all = [
            WorkpadState::Claimed,
            WorkpadState::Planning,
            WorkpadState::Executing,
            WorkpadState::Verifying,
            WorkpadState::PrOpened,
            WorkpadState::Pending,
            WorkpadState::Blocked,
            WorkpadState::Failed,
        ];
        assert_eq!(all.len(), 8);
    }

    #[test]
    fn body_starts_with_exact_heading_and_has_canonical_json() {
        let body = render_workpad_body(&claim());
        assert!(body.starts_with(WORKPAD_HEADING));
        assert_eq!(WORKPAD_HEADING, "## Overmind Workpad");
        // The fenced ```json block parses and is the machine truth.
        let json = extract_json_block(&body).expect("json block present");
        let v: serde_json::Value = serde_json::from_str(&json).expect("valid json");
        assert_eq!(v["state"], "claimed");
        assert_eq!(v["job_id"], "job-abc");
        assert_eq!(v["attempt_id"], "att-1");
        assert_eq!(v["issue_number"], 45);
        assert_eq!(v["workflow_hash"], "deadbeef");
        assert_eq!(v["account"], "acct-1");
        assert_eq!(v["lane"], "lane-0");
        assert_eq!(v["stage"], "plan");
        assert!(v.get("reason").is_none(), "no reason when not blocked");
    }

    #[test]
    fn blocked_body_carries_reason_offending_and_human_action() {
        let mut c = claim();
        c.state = WorkpadState::Blocked;
        c.stage = "-".into();
        c.blocked = Some(BlockedInfo {
            reason: "invalid_workflow".into(),
            offending: "OVERMIND_WORKFLOW.md".into(),
            human_action: "Add a valid OVERMIND_WORKFLOW.md.".into(),
        });
        let body = render_workpad_body(&c);
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&body).unwrap()).unwrap();
        assert_eq!(v["state"], "blocked");
        assert_eq!(v["reason"], "invalid_workflow");
        assert_eq!(v["offending"], "OVERMIND_WORKFLOW.md");
        assert!(v["human_action"].as_str().unwrap().contains("Add a valid"));
        assert!(body.contains("invalid_workflow"));
    }

    #[test]
    fn json_block_survives_a_fenced_snippet_in_a_string_value() {
        // Regression (review M2): a string value containing a newline
        // + ``` must not let extract_json_block stop early. Compact
        // single-line JSON guarantees the only `\n```` is the closing
        // fence.
        let mut c = claim();
        c.state = WorkpadState::Blocked;
        c.blocked = Some(BlockedInfo {
            reason: "invalid_workflow".into(),
            offending: "OVERMIND_WORKFLOW.md (frontmatter)".into(),
            human_action: "Fix it, e.g.:\n```yaml\nversion: 1\n```\nthen retry.".into(),
        });
        let body = render_workpad_body(&c);
        let json = extract_json_block(&body).expect("json block present");
        let v: serde_json::Value =
            serde_json::from_str(&json).expect("still valid json despite the fence");
        assert_eq!(v["reason"], "invalid_workflow");
        assert!(v["human_action"].as_str().unwrap().contains("```yaml"));
    }

    #[tokio::test]
    async fn fake_store_is_find_or_create_idempotent() {
        let store = FakeWorkpadStore::new();
        assert!(store.find(45).await.unwrap().is_none());
        let c = store.create(45, "## Overmind Workpad\nfirst").await.unwrap();
        let found = store.find(45).await.unwrap().expect("now present");
        assert_eq!(found.id, c.id);
        store
            .update(45, &c.id, "## Overmind Workpad\nsecond")
            .await
            .unwrap();
        let after = store.find(45).await.unwrap().unwrap();
        assert_eq!(after.body, "## Overmind Workpad\nsecond");
        // Still exactly one Workpad for the issue.
        assert_eq!(store.comment_count(45), 1);
    }
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p overmind --lib workpad::workpad_tests 2>&1 | tail -20`
Expected: FAIL — `WorkpadState`/`WorkpadClaim`/`BlockedInfo`/`WORKPAD_HEADING`/`render_workpad_body`/`extract_json_block`/`FakeWorkpadStore`/`WorkpadComment`/`WorkpadStore` not defined.

- [ ] **Step 3: Implement the module**

Insert into `crates/master/src/workpad.rs`, after the module doc-comment (before the `#[cfg(test)]`):

```rust
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// The exact, reserved heading of the single Overmind Workpad comment.
/// "Find the Workpad" = the issue comment whose body starts with this.
pub const WORKPAD_HEADING: &str = "## Overmind Workpad";

/// Workpad lifecycle state (issue #45 AC: the eight minimum states).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkpadState {
    Claimed,
    Planning,
    Executing,
    Verifying,
    PrOpened,
    Pending,
    Blocked,
    Failed,
}

impl WorkpadState {
    pub fn as_str(&self) -> &'static str {
        match self {
            WorkpadState::Claimed => "claimed",
            WorkpadState::Planning => "planning",
            WorkpadState::Executing => "executing",
            WorkpadState::Verifying => "verifying",
            WorkpadState::PrOpened => "pr_opened",
            WorkpadState::Pending => "pending",
            WorkpadState::Blocked => "blocked",
            WorkpadState::Failed => "failed",
        }
    }
}

/// The `blocked` detail block (reason code + offending file/field +
/// the concrete human action).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockedInfo {
    pub reason: String,
    pub offending: String,
    pub human_action: String,
}

/// Everything the Workpad records at the claim/blocked boundary.
///
/// NB: no `#[serde(deny_unknown_fields)]` here — it is incompatible
/// with the `#[serde(flatten)]` on `blocked` and will fail to compile.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkpadClaim {
    pub job_id: String,
    pub attempt_id: String,
    pub issue_number: u64,
    #[serde(serialize_with = "ser_state", deserialize_with = "de_state")]
    pub state: WorkpadState,
    pub workflow_ref: String,
    pub workflow_hash: String,
    pub account: String,
    pub lane: String,
    pub stage: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none", flatten)]
    pub blocked: Option<BlockedInfo>,
}

fn ser_state<S: serde::Serializer>(s: &WorkpadState, ser: S) -> Result<S::Ok, S::Error> {
    ser.serialize_str(s.as_str())
}
fn de_state<'de, D: serde::Deserializer<'de>>(de: D) -> Result<WorkpadState, D::Error> {
    WorkpadState::deserialize(de)
}

/// Render the canonical Workpad comment body: the exact heading, a one
/// line human summary, then the fenced ```json machine source of truth.
pub fn render_workpad_body(c: &WorkpadClaim) -> String {
    // Compact (single-line) on purpose: a pretty-printed value that
    // itself contains a newline + ```` ``` ```` (e.g. a human_action
    // echoing a fenced snippet) would let `extract_json_block` stop at
    // a false terminator. With one line, the only `\n``` ` is the true
    // closing fence. This is the machine source of truth all later
    // Phase 2a slices (#42 reconcile, #51 dup-dispatch) parse.
    let json = serde_json::to_string(c).expect("WorkpadClaim is always serializable");
    let summary = match &c.blocked {
        Some(b) => format!(
            "**State:** `{}` — reason `{}` ({}). Action: {}",
            c.state.as_str(),
            b.reason,
            b.offending,
            b.human_action
        ),
        None => format!(
            "**State:** `{}` — job `{}` (attempt `{}`), stage `{}`, workflow `{}`.",
            c.state.as_str(),
            c.job_id,
            c.attempt_id,
            c.stage,
            c.workflow_ref
        ),
    };
    format!("{WORKPAD_HEADING}\n\n{summary}\n\n```json\n{json}\n```\n")
}

/// Extract the contents of the first fenced ```json block (test/parsing
/// helper; also used by reconciliation in later slices).
pub fn extract_json_block(body: &str) -> Option<String> {
    let start = body.find("```json\n")? + "```json\n".len();
    let end = body[start..].find("\n```")?;
    Some(body[start..start + end].to_string())
}

/// One issue comment as seen by the store.
#[derive(Debug, Clone)]
pub struct WorkpadComment {
    /// The GitHub REST comment id (numeric, as a string).
    pub id: String,
    pub body: String,
}

/// The Overmind Workpad seam. Production shells to `gh api`; tests use
/// `FakeWorkpadStore`. Implementations must guarantee "exactly one"
/// Workpad per issue: `find` returns the single comment whose body
/// starts with `WORKPAD_HEADING`, and `create` is only called when
/// `find` returned `None`.
#[async_trait::async_trait]
pub trait WorkpadStore: Send + Sync {
    async fn find(&self, issue: u64) -> Result<Option<WorkpadComment>>;
    async fn create(&self, issue: u64, body: &str) -> Result<WorkpadComment>;
    async fn update(&self, issue: u64, comment_id: &str, body: &str) -> Result<()>;
}

/// Production store: shells to `gh api` against the GitHub REST API.
/// `repo` is `owner/name`, resolved once from the target repo's origin
/// remote. Each call runs `gh` in `tokio::task::spawn_blocking`
/// (mirrors the `state.rs` blocking-in-async pattern).
pub struct GhWorkpadStore {
    repo: String,
}

impl GhWorkpadStore {
    /// Resolve `owner/name` from the prepared repo's git remote via
    /// `gh repo view`. This is the only place repo identity is derived.
    pub fn from_repo_path(repo_path: &std::path::Path) -> Result<Self> {
        let out = std::process::Command::new("gh")
            .args(["repo", "view", "--json", "nameWithOwner", "-q", ".nameWithOwner"])
            .current_dir(repo_path)
            .output()
            .context("running `gh repo view` (is gh installed and authenticated?)")?;
        if !out.status.success() {
            anyhow::bail!(
                "`gh repo view` failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        let repo = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if repo.is_empty() {
            anyhow::bail!("`gh repo view` returned an empty repo slug");
        }
        Ok(Self { repo })
    }

    pub fn for_repo(repo: impl Into<String>) -> Self {
        Self { repo: repo.into() }
    }

    /// The already-resolved `owner/name`. Lets the caller reuse the
    /// slug instead of re-running `gh repo view` a second time.
    pub fn slug(&self) -> &str {
        &self.repo
    }

    fn gh_json(args: &[String]) -> Result<Vec<u8>> {
        let out = std::process::Command::new("gh")
            .args(args)
            .output()
            .with_context(|| format!("running `gh {}`", args.join(" ")))?;
        if !out.status.success() {
            anyhow::bail!(
                "`gh {}` failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(out.stdout)
    }

    fn write_body_tmp(body: &str) -> Result<tempfile::NamedTempFile> {
        use std::io::Write as _;
        let mut f = tempfile::NamedTempFile::new().context("workpad body tempfile")?;
        f.write_all(body.as_bytes()).context("write workpad body")?;
        f.flush().context("flush workpad body")?;
        Ok(f)
    }
}

#[async_trait::async_trait]
impl WorkpadStore for GhWorkpadStore {
    async fn find(&self, issue: u64) -> Result<Option<WorkpadComment>> {
        let repo = self.repo.clone();
        tokio::task::spawn_blocking(move || -> Result<Option<WorkpadComment>> {
            // `--paginate` walks every comment page; `--jq` keeps only
            // the Workpad and emits `{id,body}` lines.
            let endpoint = format!("repos/{repo}/issues/{issue}/comments");
            let args = vec![
                "api".to_string(),
                "--paginate".to_string(),
                endpoint,
                "--jq".to_string(),
                r#".[] | select(.body|startswith("## Overmind Workpad")) | {id:.id, body:.body}"#
                    .to_string(),
            ];
            let stdout = GhWorkpadStore::gh_json(&args)?;
            let text = String::from_utf8_lossy(&stdout);
            let mut found: Vec<WorkpadComment> = Vec::new();
            for line in text.lines().filter(|l| !l.trim().is_empty()) {
                let v: serde_json::Value =
                    serde_json::from_str(line).context("parsing gh comment json")?;
                let id = v["id"].to_string().trim_matches('"').to_string();
                let body = v["body"].as_str().unwrap_or_default().to_string();
                found.push(WorkpadComment { id, body });
            }
            match found.len() {
                0 => Ok(None),
                1 => Ok(Some(found.pop().expect("len==1"))),
                // "Exactly one Workpad" is an invariant, not an
                // assumption. Duplicates (a crash mid-create, a manual
                // paste, a race) must be loud — infra Err → exit 1 with
                // the ids so a human can clean up. Never silently pick.
                n => anyhow::bail!(
                    "Overmind Workpad invariant violated: {n} `## Overmind Workpad` comments on issue {issue} (ids {:?}); manual cleanup required",
                    found.iter().map(|c| c.id.clone()).collect::<Vec<_>>()
                ),
            }
        })
        .await
        .context("spawn_blocking gh find")?
    }

    async fn create(&self, issue: u64, body: &str) -> Result<WorkpadComment> {
        let repo = self.repo.clone();
        let body = body.to_string();
        tokio::task::spawn_blocking(move || -> Result<WorkpadComment> {
            let tmp = GhWorkpadStore::write_body_tmp(&body)?;
            let endpoint = format!("repos/{repo}/issues/{issue}/comments");
            let args = vec![
                "api".to_string(),
                "--method".to_string(),
                "POST".to_string(),
                endpoint,
                "-F".to_string(),
                format!("body=@{}", tmp.path().display()),
                "--jq".to_string(),
                ".id".to_string(),
            ];
            let stdout = GhWorkpadStore::gh_json(&args)?;
            let id = String::from_utf8_lossy(&stdout).trim().to_string();
            anyhow::ensure!(!id.is_empty(), "gh create returned no comment id");
            Ok(WorkpadComment { id, body })
        })
        .await
        .context("spawn_blocking gh create")?
    }

    async fn update(&self, _issue: u64, comment_id: &str, body: &str) -> Result<()> {
        let repo = self.repo.clone();
        let comment_id = comment_id.to_string();
        let body = body.to_string();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let tmp = GhWorkpadStore::write_body_tmp(&body)?;
            let endpoint = format!("repos/{repo}/issues/comments/{comment_id}");
            let args = vec![
                "api".to_string(),
                "--method".to_string(),
                "PATCH".to_string(),
                endpoint,
                "-F".to_string(),
                format!("body=@{}", tmp.path().display()),
                "--jq".to_string(),
                ".id".to_string(),
            ];
            GhWorkpadStore::gh_json(&args)?;
            Ok(())
        })
        .await
        .context("spawn_blocking gh update")?
    }
}

/// In-memory `WorkpadStore` for tests: one optional Workpad per issue.
#[cfg(test)]
#[derive(Default)]
pub struct FakeWorkpadStore {
    inner: std::sync::Mutex<std::collections::HashMap<u64, WorkpadComment>>,
    next_id: std::sync::atomic::AtomicU64,
}

#[cfg(test)]
impl FakeWorkpadStore {
    pub fn new() -> Self {
        Self {
            inner: std::sync::Mutex::new(std::collections::HashMap::new()),
            next_id: std::sync::atomic::AtomicU64::new(1),
        }
    }
    pub fn comment_count(&self, issue: u64) -> usize {
        usize::from(self.inner.lock().unwrap().contains_key(&issue))
    }
}

#[cfg(test)]
#[async_trait::async_trait]
impl WorkpadStore for FakeWorkpadStore {
    async fn find(&self, issue: u64) -> Result<Option<WorkpadComment>> {
        Ok(self.inner.lock().unwrap().get(&issue).cloned())
    }
    async fn create(&self, issue: u64, body: &str) -> Result<WorkpadComment> {
        let id = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            .to_string();
        let c = WorkpadComment {
            id,
            body: body.to_string(),
        };
        self.inner.lock().unwrap().insert(issue, c.clone());
        Ok(c)
    }
    async fn update(&self, issue: u64, comment_id: &str, body: &str) -> Result<()> {
        let mut g = self.inner.lock().unwrap();
        let c = g
            .get_mut(&issue)
            .filter(|c| c.id == comment_id)
            .context("fake: update of unknown Workpad")?;
        c.body = body.to_string();
        Ok(())
    }
}
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p overmind --lib workpad::workpad_tests 2>&1 | tail -20`
Expected: PASS — all 5 `workpad_tests` green.

- [ ] **Step 5: Full suite still green**

Run: `cargo test --workspace 2>&1 | tail -5`
Expected: all tests PASS.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/workpad.rs
git commit -m "$(cat <<'EOF'
Issue 45: workpad — state, canonical body, and gh-backed store seam

WorkpadState (8 states), WorkpadClaim/BlockedInfo, and
render_workpad_body() emitting the exact `## Overmind Workpad` heading,
a one-line human summary, and the canonical fenced json block (machine
source of truth). WorkpadStore trait with GhWorkpadStore (shells to
`gh api` for find/create/update, find-or-create idempotent) and an
in-memory FakeWorkpadStore for orchestration tests.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 5: `state` migration v2 — the `jobs` table and Lane Claim persistence

Append migration v2 (a `jobs` table) and three methods following the existing `spawn_blocking` + `Arc<Mutex<Connection>>` pattern: `claim_job` (insert the Lane Claim), `find_job_by_issue` (duplicate-claim lookup / reconciliation seed), `set_job_state`.

**Files:**
- Modify: `crates/master/src/state.rs`

- [ ] **Step 1: Write the failing tests**

Create `crates/master/tests/jobs_state.rs`:

```rust
//! Issue 45: jobs table (migration v2) + Lane Claim persistence.

use overmind::state::{JobRow, StateStore};

fn tmp_url() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("state.db");
    let url = format!("sqlite://{}", path.display());
    (dir, url)
}

fn sample(issue: i64, job: &str) -> JobRow {
    JobRow {
        job_id: job.to_string(),
        attempt_id: format!("{job}-att-1"),
        issue_number: issue,
        state: "claimed".to_string(),
        workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".to_string(),
        workflow_hash: "deadbeef".to_string(),
        account: "acct-1".to_string(),
        lane: "lane-0".to_string(),
        stage: "plan".to_string(),
        workpad_comment_id: "1001".to_string(),
        created_at: "2026-05-16T00:00:00Z".to_string(),
        updated_at: "2026-05-16T00:00:00Z".to_string(),
    }
}

#[tokio::test]
async fn claim_then_find_by_issue_round_trips() {
    let (_d, url) = tmp_url();
    let store = StateStore::open(&url).await.expect("open");
    assert!(store.find_job_by_issue(45).await.unwrap().is_none());
    store.claim_job(&sample(45, "job-a")).await.expect("claim");
    let got = store.find_job_by_issue(45).await.unwrap().expect("present");
    assert_eq!(got.job_id, "job-a");
    assert_eq!(got.state, "claimed");
    assert_eq!(got.stage, "plan");
    assert_eq!(got.workpad_comment_id, "1001");
}

#[tokio::test]
async fn set_job_state_updates_state_and_stage() {
    let (_d, url) = tmp_url();
    let store = StateStore::open(&url).await.expect("open");
    store.claim_job(&sample(45, "job-a")).await.unwrap();
    store
        .set_job_state("job-a", "planning", "plan", "2026-05-16T00:01:00Z")
        .await
        .expect("set state");
    let got = store.find_job_by_issue(45).await.unwrap().unwrap();
    assert_eq!(got.state, "planning");
    assert_eq!(got.updated_at, "2026-05-16T00:01:00Z");
}

#[tokio::test]
async fn duplicate_job_id_is_rejected() {
    let (_d, url) = tmp_url();
    let store = StateStore::open(&url).await.expect("open");
    store.claim_job(&sample(45, "job-a")).await.unwrap();
    let err = store.claim_job(&sample(45, "job-a")).await;
    assert!(err.is_err(), "job_id is the primary key — re-claim must fail");
}

#[tokio::test]
async fn migrations_are_idempotent_across_reopen() {
    let (_d, url) = tmp_url();
    {
        let s = StateStore::open(&url).await.expect("open 1");
        s.claim_job(&sample(45, "job-a")).await.unwrap();
    }
    // Reopen runs run_migrations again; v2 must be a no-op and data
    // must survive.
    let s2 = StateStore::open(&url).await.expect("open 2");
    assert!(s2.find_job_by_issue(45).await.unwrap().is_some());
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p overmind --test jobs_state 2>&1 | tail -20`
Expected: FAIL — `JobRow`/`claim_job`/`find_job_by_issue`/`set_job_state` not defined.

- [ ] **Step 3: Add migration v2**

In `crates/master/src/state.rs`, replace the `MIGRATIONS` constant (lines 328–336) with:

```rust
const MIGRATIONS: &[(i64, &str)] = &[
    (
        1,
        "CREATE TABLE workers (
             id            TEXT NOT NULL PRIMARY KEY,
             last_seen_at  TEXT NOT NULL,
             last_payload  TEXT NOT NULL,
             stale         INTEGER NOT NULL DEFAULT 0
         );",
    ),
    (
        2,
        "CREATE TABLE jobs (
             job_id             TEXT NOT NULL PRIMARY KEY,
             attempt_id         TEXT NOT NULL,
             issue_number       INTEGER NOT NULL,
             state              TEXT NOT NULL,
             workflow_ref       TEXT NOT NULL,
             workflow_hash      TEXT NOT NULL,
             account            TEXT NOT NULL,
             lane               TEXT NOT NULL,
             stage              TEXT NOT NULL,
             workpad_comment_id TEXT NOT NULL,
             created_at         TEXT NOT NULL,
             updated_at         TEXT NOT NULL
         );
         CREATE INDEX jobs_issue_idx ON jobs(issue_number);",
    ),
];
```

(The migration runner already iterates the slice and applies `v > current` in order, each in its own transaction — no runner change needed. Do not renumber v1.)

- [ ] **Step 4: Add `JobRow` and the three methods**

In `crates/master/src/state.rs`, after the `WorkerRow` struct (ends line 99), add:

```rust
/// One Lane Claim row (jobs table, migration v2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRow {
    pub job_id: String,
    pub attempt_id: String,
    pub issue_number: i64,
    pub state: String,
    pub workflow_ref: String,
    pub workflow_hash: String,
    pub account: String,
    pub lane: String,
    pub stage: String,
    pub workpad_comment_id: String,
    pub created_at: String,
    pub updated_at: String,
}
```

Then, inside `impl StateStore { ... }`, immediately before its closing `}` (after `find_worker`, line 318), add:

```rust
    /// Persist a Lane Claim. `job_id` is the primary key, so a second
    /// claim of the same job_id fails — the duplicate-claim guard.
    pub async fn claim_job(&self, row: &JobRow) -> Result<()> {
        use rusqlite::params;
        let pool = self.pool.clone();
        let r = row.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let conn = pool.lock().expect("state store mutex poisoned");
            conn.execute(
                "INSERT INTO jobs
                   (job_id, attempt_id, issue_number, state, workflow_ref,
                    workflow_hash, account, lane, stage, workpad_comment_id,
                    created_at, updated_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
                params![
                    r.job_id,
                    r.attempt_id,
                    r.issue_number,
                    r.state,
                    r.workflow_ref,
                    r.workflow_hash,
                    r.account,
                    r.lane,
                    r.stage,
                    r.workpad_comment_id,
                    r.created_at,
                    r.updated_at
                ],
            )
            .with_context(|| format!("claiming job {}", r.job_id))?;
            Ok(())
        })
        .await
        .context("spawn_blocking claim_job")?
    }

    /// Most-recent Lane Claim for an issue (the duplicate-dispatch seed
    /// for #51 and the reconciliation seed for #42). `Ok(None)` when the
    /// issue has never been claimed.
    pub async fn find_job_by_issue(&self, issue_number: i64) -> Result<Option<JobRow>> {
        let pool = self.pool.clone();
        tokio::task::spawn_blocking(move || -> Result<Option<JobRow>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let mut stmt = conn
                .prepare(
                    "SELECT job_id, attempt_id, issue_number, state, workflow_ref,
                            workflow_hash, account, lane, stage, workpad_comment_id,
                            created_at, updated_at
                     FROM jobs WHERE issue_number = ?1
                     ORDER BY created_at DESC, rowid DESC LIMIT 1",
                )
                .context("preparing find_job_by_issue")?;
            let mut rows = stmt
                .query_map([issue_number], |row| {
                    Ok(JobRow {
                        job_id: row.get(0)?,
                        attempt_id: row.get(1)?,
                        issue_number: row.get(2)?,
                        state: row.get(3)?,
                        workflow_ref: row.get(4)?,
                        workflow_hash: row.get(5)?,
                        account: row.get(6)?,
                        lane: row.get(7)?,
                        stage: row.get(8)?,
                        workpad_comment_id: row.get(9)?,
                        created_at: row.get(10)?,
                        updated_at: row.get(11)?,
                    })
                })
                .context("running find_job_by_issue")?;
            match rows.next() {
                Some(r) => Ok(Some(r.context("decoding job row")?)),
                None => Ok(None),
            }
        })
        .await
        .context("spawn_blocking find_job_by_issue")?
    }

    /// Advance a claimed job's `state`/`stage`/`updated_at`.
    pub async fn set_job_state(
        &self,
        job_id: &str,
        state: &str,
        stage: &str,
        updated_at: &str,
    ) -> Result<()> {
        use rusqlite::params;
        let pool = self.pool.clone();
        let (job_id, state, stage, updated_at) = (
            job_id.to_string(),
            state.to_string(),
            stage.to_string(),
            updated_at.to_string(),
        );
        tokio::task::spawn_blocking(move || -> Result<()> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let n = conn
                .execute(
                    "UPDATE jobs SET state=?2, stage=?3, updated_at=?4 WHERE job_id=?1",
                    params![job_id, state, stage, updated_at],
                )
                .with_context(|| format!("set_job_state {job_id}"))?;
            anyhow::ensure!(n == 1, "set_job_state: job {job_id} not found");
            Ok(())
        })
        .await
        .context("spawn_blocking set_job_state")?
    }
```

- [ ] **Step 5: Run the tests to verify they pass**

Run: `cargo test -p overmind --test jobs_state 2>&1 | tail -20`
Expected: PASS — all 4 `jobs_state` tests green.

- [ ] **Step 6: Full suite still green (migration v1 still applied first)**

Run: `cargo test --workspace 2>&1 | tail -5`
Expected: all tests PASS, including the existing `heartbeat_db` / `status_cli` tests (v1 unchanged; v2 is purely additive).

- [ ] **Step 7: Commit**

```bash
git add crates/master/src/state.rs crates/master/tests/jobs_state.rs
git commit -m "$(cat <<'EOF'
Issue 45: state — migration v2 jobs table + Lane Claim persistence

Append migration v2 (jobs table + issue index) to the linear migration
set (v1 unchanged, not renumbered). Add JobRow and claim_job (job_id PK
= duplicate-claim guard), find_job_by_issue (DESC LIMIT 1; the #51/#42
reconciliation seed), set_job_state — all via the existing
spawn_blocking + Arc<Mutex<Connection>> pattern. Purely additive.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 6: `claim::claim_issue` — the orchestration (claimed / blocked / no fallback)

Tie it together: load + render the Manifest, then find-or-create the single Workpad and persist the Lane Claim. **Every** Manifest failure → a `blocked`/`invalid_workflow` Workpad and **no** durable claim and **no** fallback. Tested entirely against the fakes + temp SQLite + a temp workflow file.

**Files:**
- Modify: `crates/master/src/claim.rs`

- [ ] **Step 1: Write the failing tests**

Append to `crates/master/src/claim.rs`:

```rust
#[cfg(test)]
mod claim_tests {
    use super::*;
    use crate::state::StateStore;
    use crate::workpad::{extract_json_block, FakeWorkpadStore, WorkpadStore};
    use std::io::Write;

    const VALID: &str = "---\nversion: 1\nstages:\n  - id: plan\n    runner: claude\n    prompt_template: \"Plan #{{ issue_number }} in {{ repo }}\"\n  - id: execute\n    runner: claude\n    prompt_template: \"Do #{{ issue_number }} on {{ branch_name }}\"\n  - id: verify\n    runner: shell\n    command: \"cargo test --workspace\"\n---\n# docs\n";

    struct Fx {
        _dir: tempfile::TempDir,
        repo_path: std::path::PathBuf,
        store: FakeWorkpadStore,
        state: StateStore,
    }

    async fn fixture(workflow_body: Option<&str>) -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let repo_path = dir.path().to_path_buf();
        if let Some(b) = workflow_body {
            let mut f = std::fs::File::create(repo_path.join("OVERMIND_WORKFLOW.md")).unwrap();
            f.write_all(b.as_bytes()).unwrap();
        }
        let url = format!("sqlite://{}", repo_path.join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        Fx {
            _dir: dir,
            repo_path,
            store: FakeWorkpadStore::new(),
            state,
        }
    }

    fn req(repo_path: &std::path::Path) -> ClaimRequest {
        ClaimRequest {
            repo_path: repo_path.to_path_buf(),
            repo_slug: "Ciscodefran/overmind".to_string(),
            default_branch: "main".to_string(),
            issue_number: 45,
            account: "acct-1".to_string(),
            lane: "lane-0".to_string(),
        }
    }

    #[tokio::test]
    async fn valid_workflow_claims_and_writes_claimed_workpad() {
        let fx = fixture(Some(VALID)).await;
        let out = claim_issue(&req(&fx.repo_path), &fx.store, &fx.state)
            .await
            .expect("infra ok");
        let (job_id, comment_id) = match out {
            ClaimOutcome::Claimed { job_id, comment_id } => (job_id, comment_id),
            ClaimOutcome::Blocked { reason } => panic!("unexpected blocked: {reason}"),
        };
        // Durable Lane Claim persisted.
        let row = fx.state.find_job_by_issue(45).await.unwrap().expect("row");
        assert_eq!(row.job_id, job_id);
        assert_eq!(row.state, "claimed");
        assert_eq!(row.stage, "plan");
        assert_eq!(row.workpad_comment_id, comment_id);
        assert_eq!(row.account, "acct-1");
        assert_eq!(row.workflow_hash.len(), 64);
        // Exactly one Workpad, state claimed.
        assert_eq!(fx.store.comment_count(45), 1);
        let wp = fx.store.find(45).await.unwrap().unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&wp.body).unwrap()).unwrap();
        assert_eq!(v["state"], "claimed");
        assert_eq!(v["issue_number"], 45);
    }

    #[tokio::test]
    async fn missing_workflow_blocks_and_claims_nothing() {
        let fx = fixture(None).await; // no OVERMIND_WORKFLOW.md
        let out = claim_issue(&req(&fx.repo_path), &fx.store, &fx.state)
            .await
            .expect("infra ok");
        match out {
            ClaimOutcome::Blocked { reason } => assert_eq!(reason, "invalid_workflow"),
            ClaimOutcome::Claimed { .. } => panic!("must not claim without a workflow"),
        }
        // No Lane Claim. No fallback.
        assert!(fx.state.find_job_by_issue(45).await.unwrap().is_none());
        // Workpad written, state blocked, reason recorded.
        let wp = fx.store.find(45).await.unwrap().expect("blocked workpad");
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&wp.body).unwrap()).unwrap();
        assert_eq!(v["state"], "blocked");
        assert_eq!(v["reason"], "invalid_workflow");
        assert!(v["offending"]
            .as_str()
            .unwrap()
            .contains("OVERMIND_WORKFLOW.md"));
        assert!(!v["human_action"].as_str().unwrap().is_empty());
    }

    #[tokio::test]
    async fn invalid_template_blocks_and_claims_nothing() {
        let bad = VALID.replace("{{ issue_number }}", "{{ not_a_var }}");
        let fx = fixture(Some(&bad)).await;
        let out = claim_issue(&req(&fx.repo_path), &fx.store, &fx.state)
            .await
            .expect("infra ok");
        assert!(matches!(out, ClaimOutcome::Blocked { .. }));
        assert!(fx.state.find_job_by_issue(45).await.unwrap().is_none());
        let wp = fx.store.find(45).await.unwrap().unwrap();
        assert!(wp.body.contains("invalid_workflow"));
        assert!(wp.body.contains("not_a_var"));
    }

    #[tokio::test]
    async fn unreadable_workflow_is_infra_err_not_blocked() {
        // A directory named OVERMIND_WORKFLOW.md makes std::fs::read
        // fail with a non-NotFound io error → WorkflowError::Io → an
        // infra Err, NOT a blocked Workpad. Portable (no chmod; safe
        // even when tests run as root).
        let fx = fixture(None).await;
        std::fs::create_dir(fx.repo_path.join("OVERMIND_WORKFLOW.md")).unwrap();
        let out = claim_issue(&req(&fx.repo_path), &fx.store, &fx.state).await;
        assert!(out.is_err(), "Io is infrastructure, not a blocked outcome");
        // No Workpad written and no Lane Claim on the infra-error path.
        assert!(fx.store.find(45).await.unwrap().is_none());
        assert!(fx.state.find_job_by_issue(45).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn re_run_updates_the_single_workpad_not_a_duplicate() {
        // First run blocks (no workflow), then the workflow is added and
        // a second run claims — the same single Workpad is updated.
        let fx = fixture(None).await;
        claim_issue(&req(&fx.repo_path), &fx.store, &fx.state)
            .await
            .unwrap();
        assert_eq!(fx.store.comment_count(45), 1);
        std::fs::write(fx.repo_path.join("OVERMIND_WORKFLOW.md"), VALID).unwrap();
        let out = claim_issue(&req(&fx.repo_path), &fx.store, &fx.state)
            .await
            .unwrap();
        assert!(matches!(out, ClaimOutcome::Claimed { .. }));
        assert_eq!(fx.store.comment_count(45), 1, "still exactly one Workpad");
        let wp = fx.store.find(45).await.unwrap().unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&wp.body).unwrap()).unwrap();
        assert_eq!(v["state"], "claimed");
    }
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p overmind --lib claim::claim_tests 2>&1 | tail -20`
Expected: FAIL — `ClaimRequest`/`ClaimOutcome`/`claim_issue` not defined.

- [ ] **Step 3: Implement the orchestration**

Insert into `crates/master/src/claim.rs`, after the module doc-comment (before the `#[cfg(test)]`):

```rust
use crate::state::{JobRow, StateStore};
use crate::workflow::{self, RenderVars, WorkflowError};
use crate::workpad::{
    render_workpad_body, BlockedInfo, WorkpadClaim, WorkpadState, WorkpadStore, WORKPAD_HEADING,
};
use anyhow::{Context, Result};
use std::path::PathBuf;

/// Inputs for one claim attempt (single account/lane, Phase 2a).
#[derive(Debug, Clone)]
pub struct ClaimRequest {
    /// The prepared local repo containing `OVERMIND_WORKFLOW.md`.
    pub repo_path: PathBuf,
    /// `owner/name` of the GitHub repo whose issue carries the Workpad.
    pub repo_slug: String,
    pub default_branch: String,
    pub issue_number: u64,
    pub account: String,
    pub lane: String,
}

/// The terminal state of `claim_issue`. Infra failures are `Err`.
#[derive(Debug)]
pub enum ClaimOutcome {
    Claimed { job_id: String, comment_id: String },
    Blocked { reason: String },
}

/// Infrastructure failure (gh/sqlite/io that is not a Manifest problem).
/// The CLI maps this to exit 1; an invalid Manifest is **not** this —
/// it is a successful `Blocked` outcome.
pub type ClaimError = anyhow::Error;

fn now() -> String {
    // Millis to match the crate's other RFC3339 producers
    // (protocol.rs / submit.rs) so durable timestamps are uniform.
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// `OVERMIND_WORKFLOW.md@<7-hex>` — stable, human-scannable workflow ref.
fn workflow_ref(hash: &str) -> String {
    format!("OVERMIND_WORKFLOW.md@{}", &hash[..hash.len().min(7)])
}

/// Write (find-or-create) the single Workpad with `body`. Guarantees
/// exactly one Workpad per issue: update if one exists, else create.
async fn upsert_workpad(
    store: &dyn WorkpadStore,
    issue: u64,
    body: &str,
) -> Result<String, ClaimError> {
    match store.find(issue).await.context("finding Workpad")? {
        Some(existing) => {
            store
                .update(issue, &existing.id, body)
                .await
                .context("updating Workpad")?;
            Ok(existing.id)
        }
        None => {
            let c = store
                .create(issue, body)
                .await
                .context("creating Workpad")?;
            Ok(c.id)
        }
    }
}

/// Route a Manifest failure to a `blocked`/`invalid_workflow` Workpad.
/// Claims nothing and never falls back to a default workflow.
async fn block_invalid_workflow(
    store: &dyn WorkpadStore,
    req: &ClaimRequest,
    err: &WorkflowError,
) -> Result<ClaimOutcome, ClaimError> {
    let claim = WorkpadClaim {
        job_id: "-".to_string(),
        attempt_id: "-".to_string(),
        issue_number: req.issue_number,
        state: WorkpadState::Blocked,
        workflow_ref: "-".to_string(),
        workflow_hash: "-".to_string(),
        account: "-".to_string(),
        lane: "-".to_string(),
        stage: "-".to_string(),
        updated_at: now(),
        blocked: Some(BlockedInfo {
            reason: err.reason_code().to_string(),
            // `detail()` (not `offending_field()`): for Template errors
            // only `detail()` carries the offending placeholder (e.g.
            // `not_a_var`); for Missing/Schema/Shape it still names the
            // file. The Workpad's `offending` must be actionable, so it
            // gets the file/field *and* the specific cause.
            offending: err.detail(),
            human_action: err.human_action(),
        }),
    };
    let body = render_workpad_body(&claim);
    debug_assert!(body.starts_with(WORKPAD_HEADING));
    upsert_workpad(store, req.issue_number, &body).await?;
    Ok(ClaimOutcome::Blocked {
        reason: err.reason_code().to_string(),
    })
}

/// The Phase 2a input gate. Load + render the Workflow Manifest, then
/// find-or-create the single Overmind Workpad and persist the Lane
/// Claim. Any Manifest problem → `blocked`/`invalid_workflow`, no claim,
/// no fallback. Returns `Err` only for real infrastructure failure
/// (`WorkflowError::Io`, gh, or sqlite).
pub async fn claim_issue(
    req: &ClaimRequest,
    store: &dyn WorkpadStore,
    state: &StateStore,
) -> Result<ClaimOutcome, ClaimError> {
    let workflow_path = req.repo_path.join("OVERMIND_WORKFLOW.md");

    // 1. Load + shape-validate. Io is infra; everything else blocks.
    let loaded = match workflow::load(&workflow_path) {
        Ok(l) => l,
        Err(WorkflowError::Io { path, source }) => {
            return Err(anyhow::Error::new(source)
                .context(format!("reading {}", path.display())))
        }
        Err(e) => return block_invalid_workflow(store, req, &e).await,
    };

    // 2. Render with the closed variable set. Generate the ids the
    //    render + claim need first.
    let job_id = uuid::Uuid::new_v4().to_string();
    let attempt_id = format!("{job_id}-1");
    let branch_name = format!("overmind/issue-{}", req.issue_number);
    let vars = RenderVars {
        issue_number: req.issue_number,
        repo: req.repo_slug.clone(),
        default_branch: req.default_branch.clone(),
        job_id: job_id.clone(),
        attempt_id: attempt_id.clone(),
        workflow_hash: loaded.hash.clone(),
        branch_name: branch_name.clone(),
    };
    if let Err(e) = workflow::render(&loaded, &vars) {
        // Template-invalid is still invalid_workflow: block, no claim.
        return block_invalid_workflow(store, req, &e).await;
    }

    // 3. Claimed: write the Workpad, then persist the Lane Claim.
    let ts = now();
    let wref = workflow_ref(&loaded.hash);
    let claim = WorkpadClaim {
        job_id: job_id.clone(),
        attempt_id: attempt_id.clone(),
        issue_number: req.issue_number,
        state: WorkpadState::Claimed,
        workflow_ref: wref.clone(),
        workflow_hash: loaded.hash.clone(),
        account: req.account.clone(),
        lane: req.lane.clone(),
        stage: "plan".to_string(),
        updated_at: ts.clone(),
        blocked: None,
    };
    let body = render_workpad_body(&claim);
    debug_assert!(body.starts_with(WORKPAD_HEADING));
    let comment_id = upsert_workpad(store, req.issue_number, &body).await?;

    state
        .claim_job(&JobRow {
            job_id: job_id.clone(),
            attempt_id,
            issue_number: req.issue_number as i64,
            state: "claimed".to_string(),
            workflow_ref: wref,
            workflow_hash: loaded.hash,
            account: req.account.clone(),
            lane: req.lane.clone(),
            stage: "plan".to_string(),
            workpad_comment_id: comment_id.clone(),
            created_at: ts.clone(),
            updated_at: ts,
        })
        .await
        .context("persisting Lane Claim")?;

    Ok(ClaimOutcome::Claimed { job_id, comment_id })
}
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p overmind --lib claim::claim_tests 2>&1 | tail -20`
Expected: PASS — all 5 `claim_tests` green.

- [ ] **Step 5: Full suite still green**

Run: `cargo test --workspace 2>&1 | tail -5`
Expected: all tests PASS.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/claim.rs
git commit -m "$(cat <<'EOF'
Issue 45: claim — orchestration (claimed / blocked / no fallback)

claim_issue ties load + render + find-or-create Workpad + persist Lane
Claim. Valid workflow -> Workpad `claimed` + a jobs row. Missing /
schema / shape / template-invalid workflow -> single Workpad
`blocked`/`invalid_workflow` with offending + human action and NO
durable claim and NO default-workflow fallback. Re-run updates the one
Workpad, never duplicates. Only WorkflowError::Io / gh / sqlite are
infra Err.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 7: CLI `claim-issue` verb, example workflow, e2e smoke, and the PR

Wire the verb, ship the canonical example `OVERMIND_WORKFLOW.md`, add the opt-in end-to-end smoke (the slice's own functional smoke evidence), run all gates, open the PR.

**Files:**
- Modify: `crates/master/src/main.rs`
- Create: `docs/examples/OVERMIND_WORKFLOW.md`
- Create: `scripts/test/slice45_e2e.sh`

- [ ] **Step 1: Add the `ClaimIssue` subcommand**

In `crates/master/src/main.rs`, in the `Commands` enum, after the `BuildTracer { ... }` variant (before the closing `}` at line 100), add:

```rust
    /// Phase 2a input gate: load+validate+render the repo-owned
    /// OVERMIND_WORKFLOW.md and create/find the single `## Overmind
    /// Workpad` comment, recording the Lane Claim — or write the
    /// Workpad blocked/invalid_workflow and claim nothing.
    ClaimIssue {
        /// Issue number whose Workpad to manage.
        #[arg(value_name = "issue-number")]
        issue_number: u64,
        /// Prepared local repo containing OVERMIND_WORKFLOW.md.
        #[arg(long, value_name = "PATH", default_value = ".")]
        repo_path: std::path::PathBuf,
        /// Account identity to claim. Phase 2a: single account.
        #[arg(long, value_name = "ACCOUNT", default_value = "default")]
        account: String,
        /// Lane identity to claim. Phase 2a: single lane.
        #[arg(long, value_name = "LANE", default_value = "0")]
        lane: String,
    },
```

- [ ] **Step 2: Route the subcommand**

In `crates/master/src/main.rs`, in the `match cli.command` block, after the `Some(Commands::BuildTracer { context }) => run_build_tracer(&cli.config, &context),` arm (line 146), add:

```rust
        Some(Commands::ClaimIssue {
            issue_number,
            repo_path,
            account,
            lane,
        }) => run_claim_issue(&cli.config, issue_number, &repo_path, &account, &lane),
```

- [ ] **Step 3: Add the handler**

In `crates/master/src/main.rs`, after `run_reset_nfs_marker` (ends line 498, end of file), add:

```rust
fn run_claim_issue(
    config_path: &std::path::Path,
    issue_number: u64,
    repo_path: &std::path::Path,
    account: &str,
    lane: &str,
) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    init_tracing();
    // Resolve the gh-backed identity synchronously BEFORE the runtime —
    // these shell out to `gh` (blocking) and need no async, mirroring
    // how every other verb loads config before `block_on`. This keeps
    // no blocking subprocess on the current-thread runtime.
    let store = match overmind::workpad::GhWorkpadStore::from_repo_path(repo_path) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(io::stderr(), "error: resolving GitHub repo: {e:#}");
            return ExitCode::from(1);
        }
    };
    // Reuse the slug the store already resolved (no second `gh repo
    // view`); `from_repo_path` already hard-failed if it was bad.
    let repo_slug = store.slug().to_string();
    let default_branch = repo_default_branch(repo_path);
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    rt.block_on(async move {
        let state = match overmind::state::StateStore::open(&cfg.master.database_url).await {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        let req = overmind::claim::ClaimRequest {
            repo_path: repo_path.to_path_buf(),
            repo_slug,
            default_branch,
            issue_number,
            account: account.to_string(),
            lane: lane.to_string(),
        };
        match overmind::claim::claim_issue(&req, &store, &state).await {
            Ok(overmind::claim::ClaimOutcome::Claimed { job_id, comment_id }) => {
                println!("claimed issue {issue_number}: job {job_id} (workpad {comment_id})");
                ExitCode::SUCCESS
            }
            Ok(overmind::claim::ClaimOutcome::Blocked { reason }) => {
                // Not an error: the gate correctly refused and wrote the
                // Workpad. Loud on stdout; exit 0 (no silent fallback).
                println!("blocked issue {issue_number}: {reason} (see Overmind Workpad)");
                ExitCode::SUCCESS
            }
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: claim-issue infrastructure failure: {e:#}");
                ExitCode::from(1)
            }
        }
    })
}

/// Default branch from `gh repo view`; falls back to "main".
fn repo_default_branch(repo_path: &std::path::Path) -> String {
    std::process::Command::new("gh")
        .args([
            "repo",
            "view",
            "--json",
            "defaultBranchRef",
            "-q",
            ".defaultBranchRef.name",
        ])
        .current_dir(repo_path)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "main".to_string())
}
```

- [ ] **Step 4: Create the canonical example workflow**

Create `docs/examples/OVERMIND_WORKFLOW.md`:

```markdown
---
version: 1
stages:
  - id: plan
    runner: claude
    prompt_template: "Plan GitHub issue #{{ issue_number }} in {{ repo }} against base branch {{ default_branch }}. Produce an executability verdict; do not write code yet."
  - id: execute
    runner: claude
    prompt_template: "Implement the approved plan for issue #{{ issue_number }} on branch {{ branch_name }}. Produce a commit message and a PR body draft."
  - id: verify
    runner: shell
    command: "cargo test --workspace"
---

# Overmind Workflow (example)

This is the canonical, copyable Phase 2a workflow. Everything above the
second `---` is the machine-read frontmatter; this body is human
documentation and is ignored by the loader.

Phase 2a runtime is fixed to `plan -> execute -> verify`. Allowed
template variables: `issue_number`, `repo`, `default_branch`, `job_id`,
`attempt_id`, `workflow_hash`, `branch_name`. Any other `{{ ... }}` is
rejected as `invalid_workflow`.
```

- [ ] **Step 5: Create the opt-in e2e smoke (the slice's functional smoke evidence)**

Create `scripts/test/slice45_e2e.sh` (mark it executable in the commit):

```bash
#!/usr/bin/env bash
# Issue 45 functional smoke: valid OVERMIND_WORKFLOW.md -> `claimed`;
# invalid (missing) -> `blocked`/`invalid_workflow`. Workpad I/O is
# stubbed by a fake `gh` on PATH, so this runs with no GitHub access.
# Opt-in: set OVERMIND_E2E=1. Self-skips otherwise.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice45_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice45_e2e] $*"; }
fail() { echo "[slice45_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice45_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

# Fake `gh`: `repo view` returns a slug/branch; `api` records the
# Workpad to a file and echoes a comment id. Put it first on PATH.
mkdir -p "$WORK/bin"
export OVERMIND_WP_FILE="$WORK/workpad.md"
export OVERMIND_GH_LOG="$WORK/gh_calls.log"
: > "$OVERMIND_GH_LOG"
cat > "$WORK/bin/gh" <<'GH'
#!/usr/bin/env bash
set -euo pipefail
echo "gh $*" >> "$OVERMIND_GH_LOG"
if [[ "${1:-}" == "repo" && "${2:-}" == "view" ]]; then
  if [[ "$*" == *defaultBranchRef* ]]; then echo "main"; else echo "Ciscodefran/overmind"; fi
  exit 0
fi
if [[ "${1:-}" == "api" ]]; then
  # create (POST)/update (PATCH): capture the @file body, echo a fixed id.
  if [[ "$*" == *"--method POST"* || "$*" == *"--method PATCH"* ]]; then
    for a in "$@"; do
      if [[ "$a" == body=@* ]]; then cp "${a#body=@}" "$OVERMIND_WP_FILE"; fi
    done
    echo "1001"; exit 0
  fi
  # find (GET): emit one compact NDJSON line iff a Workpad exists, so
  # the find-or-update path is genuinely exercised (review MI4).
  if [[ -s "$OVERMIND_WP_FILE" ]]; then
    python3 - "$OVERMIND_WP_FILE" <<'PY'
import json, sys
print(json.dumps({"id": 1001, "body": open(sys.argv[1]).read()}))
PY
  fi
  exit 0
fi
exit 0
GH
chmod +x "$WORK/bin/gh"
export PATH="$WORK/bin:$PATH"

# Minimal valid master config (sqlite state DB in the work dir).
CFG="$WORK/config.yaml"
cat > "$CFG" <<YAML
master:
  bind_addr: "127.0.0.1:0"
  rabbitmq_url: "amqp://guest:guest@127.0.0.1:5672/%2f"
  database_url: "sqlite://$WORK/state.db"
  docker_registry: "127.0.0.1:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "127.0.0.1"
workers: []
YAML

log "building overmind"
( cd "$ROOT" && cargo build -p overmind --quiet )
BIN="$ROOT/target/debug/overmind"

# --- Case 1: valid workflow -> claimed ---
REPO_OK="$WORK/repo_ok"
mkdir -p "$REPO_OK"
cp "$ROOT/docs/examples/OVERMIND_WORKFLOW.md" "$REPO_OK/OVERMIND_WORKFLOW.md"
: > "$OVERMIND_WP_FILE"
OUT="$("$BIN" --config "$CFG" claim-issue 45 --repo-path "$REPO_OK" --account a1 --lane 0)"
echo "$OUT" | grep -q "claimed issue 45" || fail "expected claimed, got: $OUT"
grep -Eq '"state":[[:space:]]*"claimed"' "$OVERMIND_WP_FILE" || fail "Workpad not claimed: $(cat "$OVERMIND_WP_FILE")"
head -1 "$OVERMIND_WP_FILE" | grep -qx "## Overmind Workpad" || fail "missing heading"
ok "valid workflow -> claimed + Workpad json state=claimed"

# --- Case 2: missing workflow -> blocked/invalid_workflow ---
REPO_BAD="$WORK/repo_bad"
mkdir -p "$REPO_BAD"   # no OVERMIND_WORKFLOW.md
: > "$OVERMIND_WP_FILE"
OUT="$("$BIN" --config "$CFG" claim-issue 99 --repo-path "$REPO_BAD")"
echo "$OUT" | grep -q "blocked issue 99: invalid_workflow" || fail "expected blocked, got: $OUT"
grep -Eq '"state":[[:space:]]*"blocked"' "$OVERMIND_WP_FILE" || fail "Workpad not blocked"
grep -Eq '"reason":[[:space:]]*"invalid_workflow"' "$OVERMIND_WP_FILE" || fail "missing reason code"
ok "missing workflow -> blocked/invalid_workflow, no claim"

# --- Case 3: re-running the claim updates the ONE Workpad (no dup) ---
: > "$OVERMIND_WP_FILE"
: > "$OVERMIND_GH_LOG"
"$BIN" --config "$CFG" claim-issue 77 --repo-path "$REPO_OK" >/dev/null
"$BIN" --config "$CFG" claim-issue 77 --repo-path "$REPO_OK" >/dev/null
grep -q -- "--method POST" "$OVERMIND_GH_LOG" || fail "first run should create (POST)"
grep -q -- "--method PATCH" "$OVERMIND_GH_LOG" || fail "second run should update (PATCH)"
test "$(grep -c -- '--method POST' "$OVERMIND_GH_LOG")" -eq 1 \
  || fail "more than one POST = duplicate Workpad"
grep -Eq '"state":[[:space:]]*"claimed"' "$OVERMIND_WP_FILE" || fail "not claimed after re-run"
ok "re-run updates the single Workpad (1 POST then PATCH, no duplicate)"

echo "[slice45_e2e] ALL OK"
```

- [ ] **Step 6: Format, lint, and full test gates**

Run: `cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -20`
Expected: `fmt` produces no diff (or commit the sweep with the standard footer); clippy is clean. The likeliest finding is an unused import — remove it and re-run until clean.

Run: `cargo test --workspace 2>&1 | tail -8`
Expected: all tests PASS, including the new `workflow::load_tests` (8), `workflow::render_tests` (5), `workpad::workpad_tests` (5), `claim::claim_tests` (5), and `tests/jobs_state.rs` (4), plus the full pre-existing suite (regression preserved).

- [ ] **Step 7: Run the opt-in functional smoke**

Run: `chmod +x scripts/test/slice45_e2e.sh && OVERMIND_E2E=1 bash scripts/test/slice45_e2e.sh`
Expected: ends with `[slice45_e2e] ALL OK` and exit 0 (valid → `claimed`; missing → `blocked`/`invalid_workflow`). This is the slice's functional smoke evidence; record the final lines in the PR body.

- [ ] **Step 8: Commit the wiring + assets**

```bash
git add crates/master/src/main.rs docs/examples/OVERMIND_WORKFLOW.md scripts/test/slice45_e2e.sh
git update-index --chmod=+x scripts/test/slice45_e2e.sh
git commit -m "$(cat <<'EOF'
Issue 45: cli — claim-issue verb + example workflow + e2e smoke

`overmind claim-issue ISSUE --repo-path P [--account A] [--lane L]`
runs the input gate: GhWorkpadStore + claim_issue, mapping Claimed/
Blocked to a loud stdout line (exit 0; no silent fallback) and infra
failure to exit 1. Ship docs/examples/OVERMIND_WORKFLOW.md (the
canonical fixture) and scripts/test/slice45_e2e.sh (opt-in
OVERMIND_E2E=1 functional smoke: valid->claimed, missing->blocked).

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

- [ ] **Step 9: Push and open the PR**

```bash
git push -u origin worktree-issue-45-workflow-workpad-claim
gh pr create --base main --title "Issue 45: Workflow load/validate/render + Workpad claim" --body "$(cat <<'EOF'
Closes #45. Parent #40. Preserves #39 umbrella invariants and the
workflow-extensibility decision.

Phase 2a input gate + Lane Claim boundary:

- `workflow`: load OVERMIND_WORKFLOW.md (YAML frontmatter + ignored
  human body), parse with `deny_unknown_fields`, enforce the fixed
  Phase 2a shape (version 1; `plan -> execute -> verify`; one action
  per stage — validated by stage id, never by provider), fail-closed
  `{{ var }}` rendering over a closed variable set, SHA-256 snapshot.
- `workpad`: `WorkpadState` (8 states), canonical `## Overmind Workpad`
  body (one-line summary + canonical json block), `WorkpadStore` seam
  (`GhWorkpadStore` shells to `gh api`; in-memory fake for tests).
- `claim`: load+render -> find-or-create the single Workpad -> persist
  the Lane Claim. Missing/schema/shape/template-invalid workflow ->
  one Workpad `blocked`/`invalid_workflow` (offending + human action),
  NO durable claim, NO default fallback. Re-run updates the one
  Workpad, never duplicates.
- `state`: additive migration v2 `jobs` table + claim_job (job_id PK
  duplicate-claim guard) / find_job_by_issue (the #51/#42 seed) /
  set_job_state.
- `claim-issue` CLI verb + canonical `docs/examples/OVERMIND_WORKFLOW.md`.

## Verification
- `cargo fmt --all` — clean
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace` — all pass (27 new tests; pre-existing suite green)
- Functional smoke: `OVERMIND_E2E=1 bash scripts/test/slice45_e2e.sh`
  — `[slice45_e2e] ALL OK` (valid → `claimed`; missing →
  `blocked`/`invalid_workflow`, no claim)

## Domain language
CONTEXT.md gains: Workflow Manifest, Stage Spec, Overmind Workpad,
Lane Claim, Workpad State (+ relationships).

🤖 Generated with [Claude Code](https://claude.com/claude-code)
EOF
)"
```

---

## Self-Review

**1. Spec/AC coverage (Issue #45):**
- "OVERMIND_WORKFLOW.md schema + templating defined and documented; CONTEXT.md updated" → Task 2 (schema), Task 3 (templating), `docs/examples/OVERMIND_WORKFLOW.md` (Task 7), CONTEXT.md (Task 1).
- "loads, schema-validates, template-renders, snapshot-hashes before claiming" → `workflow::load` + `render` + `snapshot_hash` (Tasks 2–3), called before any `claim_job` (Task 6 ordering: render must succeed before the Workpad-claimed/`claim_job`).
- "modeled internally as Plan→Execute→Verify stage specs; no provider hard-coding" → `WorkflowManifest`/`StageSpec`/`Runner`, `validate_shape` checks stage **ids** + one-action contract, never a provider branch (Task 2).
- "exactly one `## Overmind Workpad`; no duplicates" → `WORKPAD_HEADING`, `WorkpadStore` find-or-create, `upsert_workpad`, `comment_count`==1 tests (Tasks 4, 6).
- "claim boundary records job_id/attempt_id/issue/state/workflow_ref|hash/account/lane/stage" → `JobRow` + `claim_job` + `WorkpadClaim` (Tasks 5, 6).
- "missing/invalid → blocked/invalid_workflow + offending + human action; no claim; no fallback" → `block_invalid_workflow`, `WorkflowError::{offending_field,human_action,detail}`, tests `missing_workflow_blocks_and_claims_nothing` / `invalid_template_blocks_and_claims_nothing` (Tasks 2, 6).
- "Workpad supports the 8 states" → `WorkpadState` enum + `state_round_trips_as_snake_case` (Task 4).
- "slice carries its own functional smoke (valid→claimed; invalid→blocked)" → `scripts/test/slice45_e2e.sh` (Task 7) + `claim_tests` (Task 6).
- "preserves #39 / workflow-extensibility decision" → fixed `plan→execute→verify`, id/runner-only validation, deferred fields documented (Tasks 1–2 doc-comments + CONTEXT.md relationships).

**2. Placeholder scan:** No "TBD"/"handle errors"/"similar to"/"write tests for the above". Every code step contains complete code; every run step has an exact command and expected output.

**3. Type consistency:** `WorkflowManifest{version:u32,stages:Vec<StageSpec>}`, `StageSpec{id,runner:Runner,prompt_template:Option<String>,command:Option<String>,skills:Vec<String>}`, `LoadedWorkflow{manifest,raw:Vec<u8>,hash:String}`, `RenderVars{issue_number:u64,repo,default_branch,job_id,attempt_id,workflow_hash,branch_name}`, `RenderedWorkflow{stages:Vec<RenderedStage>}`, `WorkflowError::{Missing,Io,NoFrontmatter,Schema,UnsupportedShape,Template}` with `reason_code()/offending_field()/detail()/human_action()`, `WorkpadState` (8) `.as_str()`, `WorkpadClaim`/`BlockedInfo`, `WorkpadComment{id:String,body:String}`, `WorkpadStore::{find,create,update}`, `JobRow` (12 fields; `issue_number:i64`), `StateStore::{claim_job,find_job_by_issue,set_job_state}`, `ClaimRequest{repo_path,repo_slug,default_branch,issue_number:u64,account,lane}`, `ClaimOutcome::{Claimed{job_id,comment_id},Blocked{reason}}`, `claim_issue(&ClaimRequest,&dyn WorkpadStore,&StateStore)`. Names/signatures are consistent across Tasks 1–7 and across the `main.rs` call site (`issue_number:u64`, `ClaimRequest` fields match). `issue_number` is `u64` at the API/Workpad layer and stored as `i64` in SQLite (`as i64` at the single `claim_job` call), matching rusqlite's integer affinity and the existing schema style.

---

## Post-review fixes (review step, 2026-05-17)

Adversarial plan review returned `REVISE (1 blocker, 4 majors)`. All findings applied to this plan before execution:

- **B1+M1 (blocker):** `substitute()` rewritten char-safe (`str::find` on ASCII `{{`/`}}`, `&str` copy — never `byte as char`); dead `field` param dropped. Added `render_preserves_multibyte_template` + a multibyte/unbalanced case to `substitute_is_utf8_safe_and_handles_spacing` so the red→green cycle protects the UTF-8 contract.
- **M2:** Canonical Workpad JSON is now compact single-line (`serde_json::to_string`), so a string value containing a fenced block can no longer truncate `extract_json_block`. Added `json_block_survives_a_fenced_snippet_in_a_string_value`.
- **M3:** `GhWorkpadStore::from_repo_path`, `store_repo_slug`, `repo_default_branch` resolved synchronously *before* the tokio runtime in `run_claim_issue` (no blocking subprocess on the current-thread runtime; matches the load-before-`block_on` convention).
- **M4:** `GhWorkpadStore::find` collects all matches; ≥2 `## Overmind Workpad` comments is a loud infra `Err` (exit 1 + ids), not a silent first-match — the "exactly one" invariant is enforced, not assumed.
- **MI2:** `split_frontmatter` doc notes first-fence behavior under the frozen v1 schema.
- **MI3:** `WorkflowError::Schema` `offending_field()` now names the file too (`<path> (frontmatter)`); test asserts `.contains("frontmatter")`.
- **MI4:** e2e fake `gh` persists the Workpad and serves it on find; added Case 3 (re-run = 1 POST then PATCH, no duplicate).
- Test-count expectations updated: `render_tests` 5, `workpad_tests` 5; 26 new tests total.

All review-confirmed correct (codebase anchors/line numbers, serde `flatten`+`Option` round-trip, `Runner` lowercase deserialize, `gh api` POST/PATCH/`--paginate --jq` semantics, migration `execute_batch` multi-statement, exit-code scheme, YAGNI cut vs the PRD durable-state list) — kept as-is.

## Execution-discovered plan defect (Task 6, 2026-05-17)

During subagent-driven execution of Task 6, the implementer found a test/impl inconsistency the adversarial review and spec self-review both missed: `block_invalid_workflow` used `err.offending_field()`, but Task 6's own test `invalid_template_blocks_and_claims_nothing` asserts the Workpad body contains `not_a_var`. For `WorkflowError::Template`, `offending_field()` returns only the field path (`stages[0].plan.prompt_template`); the offending placeholder name lives in `detail()`. Resolved by `offending: err.detail()` — strictly more informative (file/field **and** specific cause), AC-compliant ("record the invalid file/field"), and keeps both blocked tests green without weakening them. Plan corrected above to match; one-symbol change.

## Task 6 code-quality review fixes (2026-05-17)

`APPROVE` with 3 Minors, all applied to plan + code:
- **Minor 1:** `now()` switched `SecondsFormat::Secs` → `Millis` to match the crate's other RFC3339 producers (`protocol.rs`/`submit.rs`) so durable `jobs` timestamps are uniform (parser-compatible either way; consistency only).
- **Minor 2:** restored the explanatory comment above `offending: err.detail()` (the single most surprising line — it documents the execution-discovered defect rationale for future readers).
- **Minor 3:** added `unreadable_workflow_is_infra_err_not_blocked` — the previously-untested half of #45's load-failure dichotomy (`WorkflowError::Io` → infra `Err`, no Workpad, no claim). `claim_tests` is now 5; 27 new tests total.
Out-of-scope items the reviewer raised (partial-state if `claim_job` fails after Workpad=`claimed`; `upsert_workpad` TOCTOU) confirmed correctly deferred to #42/#51 per the PRD — no #45 change.

## Execution-discovered plan defect (Task 7 e2e, 2026-05-17)

Task 7 execution found that the M2 fix (canonical Workpad JSON → compact `serde_json::to_string`, so `"state":"claimed"` with no colon-space) was not propagated to `slice45_e2e.sh`'s grep assertions, which still used the pretty form `"state": "claimed"` (colon-space) and therefore never matched. Fixed all four JSON-field assertions to whitespace-agnostic `grep -Eq '"<key>":[[:space:]]*"<val>"'` (matches compact and pretty). Plan corrected above; behavior of the implementation is unchanged.

## Task 7 code-quality review fixes (2026-05-17)

`APPROVE` with 2 Minors. Applied: **Minor 1** — `GhWorkpadStore` now exposes `slug()`; `run_claim_issue` reuses it instead of a second redundant `gh repo view` (the old `store_repo_slug` helper + its dead `""`-fallback/misleading doc-comment are removed; `from_repo_path` already hard-fails on a bad slug). **Minor 2** (benign `repo_default_branch` → `"main"` silent default) — explicitly out of #45 single-account scope per the reviewer (only feeds a rendered prompt string; `branch_name` is derived independently); left as documented plan behavior, a note for #46. (Supersedes the `store_repo_slug` mention in the M3 entry above.)
