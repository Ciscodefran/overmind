//! Stage Runner + Plan Gate — Issue #46.
//!
//! `StageRunner` is the provider-agnostic seam that executes one
//! rendered Stage Spec and yields a `StageOutput`. `LocalStageRunner`
//! runs a `shell` stage as a local subprocess and reads the
//! agent-written `.overmind/stages/plan.json` for agent runners (the
//! agent/container spawn itself is #47). `gate_plan` maps a
//! `StageOutput` to a `GateOutcome` (Proceed / Pending / Blocked /
//! Failed) using only `status` + the Reason Code and the stage id
//! `plan` — never the runner provider. `run_plan_stage` ties it to the
//! Workpad (`planning` then the outcome) and the durable jobs row,
//! reusing #45's workflow/workpad/state seams.
