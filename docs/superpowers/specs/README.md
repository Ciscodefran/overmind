# Specs Index

This directory contains design specs that later PRDs, phase breakdowns, and slice issues should use as source material.

## Cross-phase required reading

When creating a new phase PRD with the `to-prd` skill, or when decomposing a phase into slice issues, read these files before drafting:

1. `Brainstorming.md`
2. `docs/superpowers/specs/README.md`
3. The cross-phase specs listed below

### Phase 2+

- `2026-05-15-workflow-extensibility-and-followups.md`
  - Required before drafting Phase 2 or later PRDs/issues.
  - Captures the decision to keep the Phase 2a runtime behavior fixed to Plan -> Execute -> Verify while modeling the internals as workflow/stage specs.
  - Defines structured follow-up issue requests, including blocking vs non-blocking follow-ups.
  - Defines the extension point for replacing review providers or skill chains without rewriting dispatcher logic.

## Slice specs

Slice specs under this directory are implementation-facing documents for individual issues. They can be used as examples, but they are not automatically required reading unless a parent PRD, issue, or this index explicitly references them.
