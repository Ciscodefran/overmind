//! Lane Claim orchestration — Issue #45.
//!
//! `claim_issue` ties the input gate together: load + render the
//! Workflow Manifest, then find-or-create the single Overmind Workpad
//! and persist the Lane Claim to durable state. Any Manifest problem
//! routes to a `blocked`/`invalid_workflow` Workpad and claims nothing
//! (no silent fallback).
