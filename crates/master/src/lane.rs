//! Lane — Issue #47.
//!
//! The single-account, single-lane runtime. A `Lane` owns a git
//! worktree, a resolved Artifact Dir, and the Runtime Durable Record.
//! It creates the worktree + branch `overmind/issue-<N>`, writes a
//! genuinely per-worktree `info/exclude` line for the resolved artifact
//! dir (never the shared `.git/info/exclude`, never the tracked
//! `.gitignore`), scaffolds the `.overmind/` Artifact Tree
//! (`issue.json`, `workflow.json`, empty `stages/`,`logs/`,`pr/`),
//! persists the seven runtime durable fields, then runs the Plan stage
//! INSIDE the worktree by REUSING #46's `plan_gate::run_plan_stage`
//! (never reimplemented). A real `bollard` `ubuntu:24.04` container
//! (`LaneContainer`) backs agent runners; it is provider-agnostic
//! (depends on the stage id + the StageRunner contract, never on the
//! provider) and its test is gated behind `OVERMIND_DOCKER_TESTS=1`
//! (mirroring the worker `docker.rs` convention) so CI without Docker
//! stays green — the default tests + the slice47 smoke prove the
//! pipeline with a shell stage. Execute/Verify/PR are #48/#49/#50.
//! See `docs/superpowers/plans/2026-05-17-issue-47-container-lane-runtime.md`.
