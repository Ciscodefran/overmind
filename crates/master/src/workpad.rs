//! Overmind Workpad — Issue #45.
//!
//! Exactly one master-managed GitHub issue comment, headed
//! `## Overmind Workpad`, is the issue-side source of truth for the
//! Workpad State and Lane Claim. `WorkpadStore` is the seam: production
//! shells to `gh api`; tests use an in-memory fake. The comment body
//! carries a canonical JSON block (machine source of truth) plus a
//! short human summary.
