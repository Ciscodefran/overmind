# Architecture Decision Records

This directory contains durable design-decision records (ADRs). They sit
alongside `docs/superpowers/specs/` (which holds slice/PRD specs) and
`CONTEXT.md` (the canonical domain glossary).

**When to add an ADR:** when a slice or PRD makes a decision that future
slices will need to reference and that does not fit cleanly inside the
slice's own implementation plan. Pure implementation choices that only
matter for one slice belong in that slice's plan; decisions that the
*next* slice has to honor belong here.

**Naming:** `ADR-NNNN-<kebab-case-title>.md`. NNNN is a zero-padded
monotonic counter; this is the first ADR.

**Format (Michael Nygard variant):**

```
# ADR-NNNN: <Title>

- Status: <Proposed | Accepted | Superseded by ADR-MMMM | Rejected>
- Date: YYYY-MM-DD
- Drivers: <issue refs, PRD refs>

## Context

<the problem and the forces shaping the decision>

## Decisions

- D1: <decision>
- D2: <decision>
...

## Consequences

- <positive>
- <negative>
- <neutral>

## Cross-references

- PRD: <path>
- CONTEXT term(s): <names>
```

## Index

- [ADR-0001 — Phase 2d Ubuntu Hardening](ADR-0001-phase-2d-ubuntu-hardening.md)
