//! Stage Output — Issue #46.
//!
//! The single, schema-validated structured contract a stage produces at
//! `.overmind/stages/<stage>.json`. Exactly the eight PRD #40 fields
//! (`stage`, `status`, `summary`, `evidence`, `next_action`,
//! `follow_up_requests`, `workpad_update`, `error`); unknown top-level
//! fields are rejected (`deny_unknown_fields`). The pending/blocked
//! Reason Code is carried in the typed `error` field, never threaded
//! through the generic `workpad_update`. State transitions derive only
//! from `status` + `error.code`, never from a provider or from prose.
//! See the "Canonical Stage Output contract" section of
//! `docs/superpowers/plans/2026-05-17-issue-46-stage-runner-plan-gate.md`.
