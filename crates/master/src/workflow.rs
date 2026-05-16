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
