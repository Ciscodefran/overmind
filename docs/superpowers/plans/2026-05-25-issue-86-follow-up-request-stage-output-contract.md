# Issue #86 — Phase 2 / Slice 4.1: Follow-up Request Stage Output Contract Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the master accept, semantically validate, reject (with typed sub-reason), classify, and durably record (as carry-forward evidence) the structured `follow_up_requests` field already present on every Stage Output — driving the parent job to a blocked/pending decision on a blocking request and carrying a non-blocking request forward as evidence on a proceed — without creating GitHub follow-up issues (that is #87).

**Architecture:** Single new pure module `crates/master/src/follow_up_validation.rs` carries (a) a closed `FollowUpRejection` typed sub-reason enum, (b) the pure deterministic `validate_follow_up_request` function (and its component `validate_title`/`validate_body`/`validate_labels`/`extract_dependency_hints` validators), and (c) the dependency-hint parser. The Plan Gate (`plan_gate.rs`) gains a NEW Plan-Gate-only validation pass by modifying ONLY the `gate_plan` wrapper (NOT the shared `gate_stage` body — see D1/D7) plus one new `ReasonCode::InvalidFollowUpRequest` variant in the failed family. The `WorkpadClaim` (`workpad.rs`) gains one additive optional `non_blocking_follow_ups: Vec<NonBlockingFollowUpEvidence>` field (default empty, skip-if-empty), populated by `run_plan_stage` on a `Proceed` outcome with non-blocking follow-ups; every existing `WorkpadClaim { ... }` struct-literal call site across the master crate (13 sites total — enumerated in D-CR2 below) gets a single-line `non_blocking_follow_ups: vec![],` additive update. A new docs guard in `crates/master/tests/docs.rs` pins the new CONTEXT.md term. A new acceptance integration test in `crates/master/tests/follow_up_request_validation.rs` walks the full matrix (valid/invalid × blocking/non-blocking) end-to-end through `run_plan_stage`. **Phase-2a/2b/2c production modules stay byte-frozen for everything EXCEPT the additive `WorkpadClaim` field touch** — no GitHub I/O, no dispatch change, no new state.rs schema, no new migration. The single-line `non_blocking_follow_ups: vec![]` insertions into the otherwise-frozen modules ARE additive and preserve the freeze spirit (D-CR2).

**Tech Stack:** Rust 1.x (workspace stable toolchain), `serde` + `serde_json` (closed enum snake_case + `deny_unknown_fields`), `regex` v1.x (CURRENTLY `[dev-dependencies]` only in the master crate — PROMOTED to `[dependencies]` by this slice, see D-MIN14), `tokio` + `async-trait` (existing), `anyhow` (existing), `tempfile` + `chrono` (existing test deps), `std::sync::OnceLock` (stable since Rust 1.70 — preferred over `once_cell::sync::Lazy` because `once_cell` is NOT in the master crate's deps, see D-MIN13). No new EXTERNAL workspace dependency (regex was already a workspace pin via `[dev-dependencies]` — only the move from dev to prod is new).

---

## Spec Reference

GitHub issue #86 acceptance criteria, verbatim:

- [ ] AC1: Stage Output validation accepts well-formed blocking and non-blocking follow-up requests.
- [ ] AC2: Validation rejects unknown follow-up kinds, missing titles/bodies, unsafe labels, and malformed dependency hints with a typed reason code.
- [ ] AC3: A blocking follow-up request can drive the parent job to a blocked/pending decision without GitHub issue creation.
- [ ] AC4: A non-blocking follow-up request can be carried forward as evidence without stopping the parent job.
- [ ] AC5: Direct agent-created GitHub issue behavior remains out of scope and unimplemented.
- [ ] AC6: Tests cover valid, invalid, blocking, and non-blocking follow-up request outputs.

Parent: #43 (Phase 2 / Slice 4 PRD — follow-up requests and future auto-merge readiness). Blocked by: #43 only (#43 is a PRD issue; per [[issue-86-91-workflow]] memory the user is treating its acceptance criteria as the contract).

## Scope Decisions

- **D1 — typed sub-reason at the gate level, in `gate_plan` ONLY:** Add ONE new `ReasonCode` variant `InvalidFollowUpRequest` (failed family, wire `invalid_follow_up_request`) alongside the existing `InvalidStageOutput`. The orthogonal closed enum `FollowUpRejection` (in the new module) carries the per-rejection sub-reason wire string (`empty_title` / `empty_body` / `unsafe_label` / `malformed_dependency_hint` / `unknown_kind`) and is surfaced via the gate's `error.message`. **Why two layers:** `ReasonCode` is the gate-level contract that #87/#90 will match on; `FollowUpRejection` is the operator-actionable diagnostic. Adding one new `ReasonCode` variant is the established pattern (#46 added `InvalidStageOutput`); the existing variant test will be updated to include it. **CRITICAL boundary (adversarial hardening — D-CR1):** the validator is wired into the `gate_plan` WRAPPER (`plan_gate.rs:123` — a 3-line wrapper over the shared `gate_stage` body at line 79), NOT into `gate_stage` itself. `gate_stage` is shared by `gate_execute` (line 132) and `gate_verify` (line 144) and stays BYTE-FROZEN. The new `gate_plan` body composes: validate-first → on rejection return `Failed(InvalidFollowUpRequest)`; else delegate to `gate_stage(StageId::Plan, o)`. This keeps the validator out of Execute/Verify gates per D7.
- **D2 — `unknown_kind` is reachable but rare:** Today `FollowUpKind` is a closed serde enum (`Blocking | NonBlocking`), so a JSON `"kind":"foo"` is rejected at `parse_stage_output` time → `Failed(InvalidStageOutput)`. The `FollowUpRejection::UnknownKind` variant therefore covers the contract-only path: any future caller that builds a `FollowUpRequest` programmatically (not via JSON) is still required to use the closed enum, and the variant exists to give a typed sub-reason if a future relaxation introduces a kind field that bypasses the closed-enum check. Keeping the variant in the closed `FollowUpRejection` ensures the contract is complete; it is exercised by a property-style test (we construct an explicitly-unsupported case via `parse_stage_output` and verify it is rejected at `parse_stage_output` time, not later — the unit test asserts the contract layering rather than a reachable runtime case from valid JSON).
- **D3 — unsafe label allowlist (deny anything outside):** A label is SAFE iff it matches `^[A-Za-z0-9][A-Za-z0-9._/-]{0,49}$` (1–50 chars, must start with alphanumeric, body may include `.`/`_`/`/`/`-`; no whitespace, no commas, no control chars, no leading hyphen). Anything else → `FollowUpRejection::UnsafeLabel { index }`. **Why this allowlist:** matches GitHub's label-name accepted character set (verified empirically against `gh label create` rejections) while being strict enough to block injection vectors (commas, newlines), reserved-prefix collisions (a leading hyphen mimicking a CLI flag), and over-long strings. The 50-char ceiling matches GitHub's documented label length limit.
- **D4 — empty title/body rejection trims whitespace:** `title.trim().is_empty()` or `body.trim().is_empty()` → reject (`EmptyTitle` / `EmptyBody`). The empty-after-trim rule guarantees follow-ups carry a usable summary for the operator. **Why trim:** an agent emitting `"title": "   "` is functionally indistinguishable from `""`; both are unactionable.
- **D5 — dependency-hint syntax (lenient extractor, strict validator):** A dependency hint is any line in `body` that matches (case-insensitive, anchored to line start after optional leading whitespace) `^[ \t]*(depends-on|blocked-by)[ \t]*:[ \t]*(.+)$`. The value (group 2) is a comma- AND/OR whitespace-separated list of refs. Each ref MUST match `^#\d+$` or `^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+#\d+$` (bare `#42` or cross-repo `owner/repo#42`). If any ref in any matched line fails the pattern, the whole follow-up is rejected with `FollowUpRejection::MalformedDependencyHint { line_index }`. Lines without a `Depends-on:` / `Blocked-by:` prefix are ignored (free-form body text remains free-form). **Why this shape:** establishes a structured dep contract for #87 to consume (which needs to link the parent issue to the follow-up by issue number) while keeping the body otherwise free-form for human readers.
- **D6 — non-blocking carry-forward is workpad-durable, not just diagnostic:** On a `Proceed` outcome, every validated non-blocking follow-up is recorded in `WorkpadClaim.non_blocking_follow_ups` (new field, default empty, `skip_serializing_if = "Vec::is_empty"`). Each entry is a `NonBlockingFollowUpEvidence { title, kind: "non_blocking", labels: Vec<String>, depends_on: Vec<String> }` — the post-validation, structured shape that #87's GitHub-issue-creation lifecycle will consume. **Why on `Proceed` only:** on a `Blocked`/`Pending`/`Failed` outcome the gate is already recording the typed `BlockedInfo` and the operator action is to resolve the blocker — surfacing non-blocking evidence on a non-proceed outcome would dilute the "what to do next" signal. (On the `Blocked` outcome from a blocking follow-up, the blocking follow-up's title is already echoed via `BlockedInfo.offending` per the existing gate path.)
- **D7 — Plan Gate is the only call site in this slice:** The Verify Gate (`gate_verify` / `run_verify_stage` in `crates/master/src/plan_gate.rs:144`/`820` — NOT in `verify.rs`, which is the Phase-1 worker-side assertion module per D-CR5) and the PR Lifecycle (`crates/master/src/pr_lifecycle.rs`) ALSO consume Stage Outputs and would benefit from the same validator, but wiring them in is OUT OF SCOPE for #86 — extending those gates requires updating their own typed-reason mappings and surface tests, which expands the slice past its additive contract. The validator is `pub` on the new module so #87 (which integrates with the PR Lifecycle for GitHub issue creation) can call it from the lifecycle entry point if it chooses. **Why narrow:** keeps the slice's blast radius minimal, lets review focus on the validator + the one new gate path, and preserves the existing Execute/Verify Gate + PR Lifecycle behavior unchanged. **Critical mechanism (D-CR1):** because `gate_plan`/`gate_execute`/`gate_verify` all delegate to a shared `gate_stage` body, the new validator MUST live in the `gate_plan` wrapper specifically (NOT in `gate_stage`), otherwise the validator would silently run for Execute and Verify too.
- **D8 — `parse_stage_output` is byte-frozen:** schema parsing stays separate from semantic validation. `parse_stage_output` accepts a well-formed empty-string title (because `String` accepts ""); `validate_follow_up_request` rejects it. The two-layer split (schema vs semantic) keeps the existing 14 parse tests valid and makes the new validation surface independently testable.
- **D9 — no new `state.rs` schema, no new migration:** the non-blocking carry-forward rides on the existing Workpad JSON block. No `reconciliation_state` extension, no jobs table column, no migration version bump. Phase-2c reconciliation/recovery surface is byte-frozen.
- **D10 — CONTEXT.md term in house style:** add a single dense paragraph (matching the existing "Blocking Follow-up" / "Non-Blocking Follow-up" / "Stage Output Trust" / "Recovery Smoke" style) with the `_Avoid_:` line. Position the new term AFTER "Non-Blocking Follow-up" (line ~148) and BEFORE the existing "Duplicate-Dispatch Guard" term, since it directly extends those two concepts.
- **D11 — `regex::Regex` compiled once (static):** use `once_cell::sync::Lazy` (already in the workspace) for the three regexes (label allowlist, dep-hint line, dep-hint ref). Compile-time-safe; no allocation on the hot path.
- **D12 — Workpad-body summary line update is minimal:** when `non_blocking_follow_ups` is non-empty AND state is `planning` (proceed), append ONE additional fact to the existing summary: `" — N non-blocking follow-ups recorded"`. The canonical JSON block remains the machine source of truth; this summary line is purely human-readable.
- **D13 — `lib.rs` gets `pub mod follow_up_validation;`:** mirrors `pub mod plan_gate;` / `pub mod stage;`. The module is library-public so `plan_gate.rs` (also in lib.rs) can call it via `crate::follow_up_validation::*`.

## Adversarial Hardening (applied 2026-05-25 BEFORE Task 1)

Per the [[issue-86-91-workflow]] pipeline, the initial plan was reviewed by an adversarial subagent against the actual checked-out worktree state (origin/main 205f03b). The subagent surfaced 5 CRITICAL + 6 IMPORTANT + 3 MINOR defects against the original plan; each is fixed below as a typed Decision that supersedes the original. The original commit (`Issue 86: plan — Follow-up Request Stage Output Contract (Slice 4.1)`) plus this adversarial-hardening commit together are the "plan==code" baseline the implementer reads.

- **D-CR1 — `gate_plan` is a 3-line wrapper over the shared `gate_stage` body; modify the WRAPPER only:** `crates/master/src/plan_gate.rs:123` defines `gate_plan(o)` as `gate_stage(StageId::Plan, o)`. `gate_execute` (132) and `gate_verify` (144) also delegate to `gate_stage`. Modifying `gate_stage` would silently widen the validator to Execute/Verify, violating D7. **Fix:** Task 3.7 rewrites `gate_plan` to a 4-statement composition (validate → on Err return `Failed(InvalidFollowUpRequest)` → else delegate to `gate_stage(StageId::Plan, o)`) and leaves `gate_stage` BYTE-FROZEN. The `gate_stage` body retains its existing Rule 1/2/3/4/5 logic verbatim — a malformed follow-up on an Execute or Verify stage output is NOT rejected by this slice (deferred to a future slice; the existing Rule 2 in `gate_stage` still handles WELL-FORMED blocking follow-ups at all three gates, unchanged).
- **D-CR2 — `WorkpadClaim` struct-literal call sites are 13, not 2; Task 4 must update ALL of them:** `grep -rn "WorkpadClaim {" crates/` returns 13 construction sites (lines 1–13 below). Adding a new non-Option field WITHOUT a `Default` trait impl REQUIRES every Rust struct-literal init to provide the field — `#[serde(default)]` only applies to deserialization, not construction. Task 4 must add `non_blocking_follow_ups: vec![],` at each site. Enumerated sites (worktree-relative paths):
  1. `crates/master/src/claim.rs:85` (production — `block_invalid_workflow`)
  2. `crates/master/src/claim.rs:159` (production — `claim_issue`)
  3. `crates/master/src/pending_attach.rs:941` (test helper — `sample_claim`)
  4. `crates/master/src/plan_gate.rs:489` (production — `write_workpad`)
  5. `crates/master/src/plan_gate.rs:1475` (production — Execute/Verify-side `write_workpad`-style site)
  6. `crates/master/src/pr_lifecycle.rs:401` (production — `write_pr_workpad`)
  7. `crates/master/src/reconcile_guard.rs:983` (test helper — `pr_opened_claim`)
  8. `crates/master/src/reconcile_guard.rs:1148` (test inline)
  9. `crates/master/src/restart_recovery.rs:414` (test helper)
  10. `crates/master/src/workpad.rs:454` (test helper — `claim()`)
  11. `crates/master/tests/dispatch_lifecycle.rs:1006` (integration test inline)
  12. `crates/master/tests/pending_attach_lifecycle.rs:122` (integration test — `wpclaim` helper)
  13. `crates/master/tests/recovery_smoke.rs:115` (integration test — `seed_claim`)
  14. `crates/master/tests/restart_recovery_lifecycle.rs:48` (integration test — `wp_claim`)
  (The grep reports the `pub struct` declaration line as a 14th match in `workpad.rs:60` — that is the type DEFINITION, not a struct-literal call site; excluded from this list.) **The plan's File-Structure freeze list is amended below to acknowledge these single-line additive touches.** Each site gets EXACTLY ONE new line `non_blocking_follow_ups: vec![],` between the existing `blocked: ...,` line and the closing `};` (or in field order — wherever the agent prefers, since struct-literal order does not matter — but the canonical insertion point is right before `blocked: ...,` for visual consistency with the struct declaration order; the alternative is at the end before `}`). NO other line on those files changes.
- **D-CR3 — `WorkpadClaim` has 12 fields (including `last_heartbeat_at` since #51), NOT 11; Task 4.3's struct snippet must INSERT, not REPLACE:** the current `WorkpadClaim` at `crates/master/src/workpad.rs:60-83` carries `last_heartbeat_at: Option<String>` with `#[serde(default, skip_serializing_if = "Option::is_none")]` between `updated_at` and `blocked`. Task 4.3 is reworded below to surgically INSERT the new `non_blocking_follow_ups` field AFTER `blocked` (the new field's `#[serde(default, skip_serializing_if = "Vec::is_empty")]` is the same pattern as `last_heartbeat_at`'s `Option::is_none`). The insertion preserves `last_heartbeat_at` byte-for-byte.
- **D-CR4 — `render_workpad_body` has a Workpad Liveness Exposure (#51 AC2) block that Task 4.5 must NOT touch:** the current `render_workpad_body` at `crates/master/src/workpad.rs:124-205` carries a multi-section format `"{WORKPAD_HEADING}\n\n{summary}\n\n{liveness}\n\n```json\n{json}\n```\n"` where `{liveness}` is the #51-introduced 5-line block (`current stage`, `last heartbeat`, `running command / wait condition`, `continue waiting`, `human intervention needed`). Task 4.5 is reworded below to compute the appended `— N non-blocking follow-up(s) recorded` clause AFTER the existing `summary.replace('\n', " ")` line (around current line 156) and BEFORE the liveness block formation, preserving every other byte. The clause has no newline content so the existing fence-safety guarantees are unchanged.
- **D-CR5 — D7's "verify.rs" naming is corrected:** the Verify Gate lives in `crates/master/src/plan_gate.rs` (`gate_verify` at line 144 + `run_verify_stage` at line 820). `crates/master/src/verify.rs` is the Phase-1 worker-side `verify_phase_1` assertion module — UNRELATED to Stage Output gating. D7's text was updated above to reflect this.
- **D-IMP6 — `pr_lifecycle::has_blocking_follow_up` prior art:** `pr_lifecycle.rs` already exposes `pub fn has_blocking_follow_up(reqs: &[FollowUpRequest]) -> bool` plus a `BlockedByFollowUp(ReasonCode::BlockingDependencyUnresolved)` PR outcome variant. The new validator does NOT subsume or deprecate this. **Decision D14 (cross-link, not consolidation):** the new CONTEXT.md term (Task 5.4) explicitly cross-references `pr_lifecycle::has_blocking_follow_up` as "the defensive PR-time blocker check"; consolidation is deferred to #87. The Task 5.2 docs guard adds an `assert!(term_body.contains("pr_lifecycle"))` to pin the cross-reference.
- **D-IMP9 — validator triple-invocation collapsed to one call:** the original plan called `validate_all_follow_up_requests` THREE times per Plan stage (in `gate_plan`, in the offending-message synthesizer, and in the carry-forward derivation). Task 4.9 is reworded below to compute the validation result ONCE at the top of `run_plan_stage`'s outcome-handling block and pattern-match on it for both the offending synthesis and the carry-forward Vec. The pure `gate_plan` keeps its own `is_err()` call (it is the gate's decision authority and runs in a pure context — it does not have access to a pre-computed result).
- **D-IMP10 — `FakeStageRunner` is `#[cfg(test)]` private to `plan_gate.rs`; integration test uses inline `InjectedRunner` as the PRIMARY path:** Task 6.2 is reworded below to define a local `InjectedRunner` struct that implements `StageRunner` and to remove `FakeStageRunner` (and any other `#[cfg(test)]`-gated import) from the test file's import block. `StageRunner` trait, `LocalStageRunner`, `run_plan_stage`, `GateOutcome`, `WorkpadStore::find`, `WorkpadComment.body`, `StateStore::open`, `StateStore::claim_job`, `StateStore::find_job_by_issue`, `JobRow`, `extract_json_block` are all verified `pub`.
- **D-IMP10b — `FakeWorkpadStore` is ALSO `#[cfg(test)]` private; integration test uses inline `InjectedWorkpadStore` (caught at Task-6 execution by implementer halt-discipline)**: when the implementer attempted Task 6, the build failed with `unresolved import overmind::workpad::FakeWorkpadStore` (workpad.rs:426 `#[cfg(test)]`-gates the entire fake). The implementer correctly halted (lesson-9 third net). The original D-IMP10 missed this — adjudication: Option B (inline stub, consistent with `InjectedRunner` pattern) over Option A (ungate the production-API surface). Task 6.2's test file now defines BOTH `InjectedRunner` AND `InjectedWorkpadStore` inline. The `InjectedWorkpadStore` mirrors the in-crate fake's semantics (`find`/`create`/`update`/`comment_count`) verbatim in ~40 lines. The integration test file is self-contained, the production-API surface stays tight, and `WorkpadStore` trait + `WorkpadComment` struct visibility are already `pub` so the inline stub compiles.
- **D-IMP11 — byte-stability docs guard (optional, recommended):** Task 4.6 adds a test `workpad_claim_with_empty_non_blocking_follow_ups_serializes_byte_identically_to_pre_86_fixture` that round-trips a `claim()` (with the new field defaulted-empty) and asserts the SERIALIZED JSON does NOT contain `non_blocking_follow_ups` (because of `skip_serializing_if = "Vec::is_empty"`). Catches accidental skip-attribute removal in a future refactor.
- **D-MIN13 — `once_cell` is NOT in master deps; use `std::sync::OnceLock` instead:** `crates/master/Cargo.toml` lists `regex` in `[dev-dependencies]` only and does NOT list `once_cell`. The new module uses `std::sync::OnceLock<Regex>` (stable since Rust 1.70, no external dependency). Task 2.7's regex statics become `static SAFE_LABEL_RE: OnceLock<Regex> = OnceLock::new();` accessed via `SAFE_LABEL_RE.get_or_init(|| Regex::new(...).expect("..."))`.
- **D-MIN14 — promote `regex = "1"` from `[dev-dependencies]` to `[dependencies]`:** `crates/master/Cargo.toml:42-45` lists `regex = "1"` in `[dev-dependencies]` (used by `tests/docs.rs`). The new production module uses `regex::Regex` so this slice promotes the line. The dev-test that uses regex (`tests/docs.rs`) still compiles because `[dependencies]` is transitively available to tests. Task 2 gains a new Step 2.0 (Cargo.toml dep promotion) BEFORE Step 2.1.
- **D-MIN15 — add a regression-pin test "validator-does-not-run-for-execute-or-verify-gate":** Task 3.5 gains a 7th test `validator_does_not_run_for_execute_or_verify_gate` that asserts an Execute Stage Output with a follow-up carrying `labels: vec!["-bad".into()]` (which the new validator would reject as `UnsafeLabel`) gates as `Proceed` (or whatever `gate_stage`'s existing logic returns for a well-formed Execute output ignoring the validator). This pins D-CR1's invariant — modifying `gate_stage` to add the validator would fail this test.

## File Structure

**New files:**
- `crates/master/src/follow_up_validation.rs` — the pure validator + closed `FollowUpRejection` enum + `NonBlockingFollowUpEvidence` struct + dep-hint extractor. Co-located `#[cfg(test)]` unit tests.
- `crates/master/tests/follow_up_request_validation.rs` — acceptance integration test through `run_plan_stage`.
- `docs/superpowers/plans/2026-05-25-issue-86-follow-up-request-stage-output-contract.md` — this plan.

**Modified files (all additive, no semantic removals):**
- `crates/master/Cargo.toml` — promote `regex = "1"` from `[dev-dependencies]` to `[dependencies]` (D-MIN14).
- `crates/master/src/lib.rs` — add `pub mod follow_up_validation;`.
- `crates/master/src/stage.rs` — add ONE new `ReasonCode` variant `InvalidFollowUpRequest` + its `kind()` arm (returns `ReasonKind::Failed`) + its `as_str()` arm. Update the existing `reason_code_serializes_snake_case_and_classifies` test to include the new variant.
- `crates/master/src/plan_gate.rs` — modify ONLY the `gate_plan` wrapper (line 123) to call `follow_up_validation::validate_all_follow_up_requests` BEFORE delegating to the unchanged `gate_stage(StageId::Plan, o)`. On rejection return `Failed(InvalidFollowUpRequest)`. `gate_stage` (line 79) stays BYTE-FROZEN. In `run_plan_stage`, on `Proceed`, build the `non_blocking_follow_ups: Vec<NonBlockingFollowUpEvidence>` from the validated requests and pass it via `WorkpadClaim`. Both `WorkpadClaim { ... }` struct-literal sites in this file (lines 489 + 1475) get the additive `non_blocking_follow_ups: vec![],` line.
- `crates/master/src/workpad.rs` — surgically INSERT `non_blocking_follow_ups: Vec<NonBlockingFollowUpEvidence>` field on `WorkpadClaim` AFTER `blocked` (preserving `last_heartbeat_at` and the existing `blocked` flatten); surgically APPEND the count clause to the `summary` AFTER the existing `summary.replace('\n', " ")` line (preserving the Workpad Liveness Exposure block + the JSON-fence format string byte-for-byte). The test helper `claim()` at line 454 gets the additive `non_blocking_follow_ups: vec![],` line.
- `crates/master/src/claim.rs` — additive single-line `non_blocking_follow_ups: vec![],` at each of the two `WorkpadClaim { ... }` sites (lines 85, 159). NO other change.
- `crates/master/src/pending_attach.rs` — additive single-line `non_blocking_follow_ups: vec![],` at `WorkpadClaim { ... }` site (line 941, test helper `sample_claim`). NO other change.
- `crates/master/src/pr_lifecycle.rs` — additive single-line `non_blocking_follow_ups: vec![],` at `write_pr_workpad`'s `WorkpadClaim { ... }` site (line 401). NO other change.
- `crates/master/src/reconcile_guard.rs` — additive single-line `non_blocking_follow_ups: vec![],` at each of two `WorkpadClaim { ... }` sites (lines 983, 1148). NO other change.
- `crates/master/src/restart_recovery.rs` — additive single-line `non_blocking_follow_ups: vec![],` at the test helper's `WorkpadClaim { ... }` site (line 414). NO other change.
- `crates/master/tests/dispatch_lifecycle.rs` — additive single-line `non_blocking_follow_ups: vec![],` at inline `WorkpadClaim { ... }` (line 1006). NO other change.
- `crates/master/tests/pending_attach_lifecycle.rs` — additive single-line at `wpclaim` helper's `WorkpadClaim { ... }` (line 122). NO other change.
- `crates/master/tests/recovery_smoke.rs` — additive single-line at `seed_claim`'s `WorkpadClaim { ... }` (line 115). NO other change.
- `crates/master/tests/restart_recovery_lifecycle.rs` — additive single-line at `wp_claim`'s `WorkpadClaim { ... }` (line 48). NO other change.
- `crates/master/tests/docs.rs` — add `context_defines_follow_up_request_validation_after_non_blocking_follow_up` docs guard.
- `CONTEXT.md` — add the new "Follow-up Request Validation" term in the established house style.

**Byte-frozen files (this slice MUST NOT touch — verified empty diff vs origin/main 205f03b at completion):**
- `crates/master/src/state.rs`
- `crates/master/src/reconciliation.rs`
- `crates/master/src/dispatch_guard.rs`
- `crates/master/src/dispatch.rs`
- `crates/master/src/worker_recovery.rs`
- `crates/master/src/stage_output_trust.rs`
- `crates/master/src/execute_handoff.rs`
- `crates/master/src/verify.rs` (Phase-1 worker assertion module, unrelated to gating)
- `crates/master/src/workflow.rs`
- `crates/master/src/lane.rs`
- `crates/master/src/main.rs` (no new CLI verb — `plan-issue` already calls `run_plan_stage`)
- `crates/master/src/gate_stage` (function body, lines 79-115 of `plan_gate.rs` — the shared gate body delegated to by `gate_plan`/`gate_execute`/`gate_verify` — D-CR1 boundary)
- `scripts/test/slice71_e2e.sh` through `scripts/test/slice77_e2e.sh` (merged smoke harnesses)
- Migration files / schema_version (no v9 bump — D9)
- Every `WorkpadClaim`-touching file NOT listed in "Modified files" above (an empty list — D-CR2 enumerates all 13).

**Baseline gate (origin/main 205f03b):** `cargo test --workspace` = 799 passed, 0 failed, 1 ignored. Post-#86 expected: 799 + (new co-located validator tests ≈ 14) + (new acceptance integration tests ≈ 6) + (new docs guard 1) + (updated reason_code test still 1) ≈ **820 passed, 0 failed, 1 ignored**.

---

## Task 1: Module skeleton + closed `FollowUpRejection` enum + `NonBlockingFollowUpEvidence` struct

**Files:**
- Create: `crates/master/src/follow_up_validation.rs`
- Modify: `crates/master/src/lib.rs` — add `pub mod follow_up_validation;`

**Goal:** Land the new module with the closed typed sub-reason enum and the carry-forward evidence struct. No call sites yet; the module is `pub use`-ready for Tasks 3 and 4. Test the enum's snake-case wire + `as_str()` + closed-set classifier in a co-located `mod tests` block before any validator logic is written.

- [ ] **Step 1.1: Write the failing test for `FollowUpRejection` snake-case serialization + `as_str`**

In a new file `crates/master/src/follow_up_validation.rs`, start with this header + tests block (the impl comes in Step 1.3):

```rust
//! Follow-up Request Validation — Issue #86.
//!
//! Pure, deterministic semantic validation of every `FollowUpRequest`
//! parsed off a Stage Output. The schema (closed kind enum,
//! deny_unknown_fields, required-present fields) is enforced by
//! `crate::stage::parse_stage_output`; this module layers the semantic
//! contract: non-empty title/body, GitHub-compatible labels, and
//! well-formed structured dependency hints. The closed
//! [`FollowUpRejection`] sub-reason is surfaced via the Plan Gate's
//! `error.message` (the gate maps any rejection to
//! `Failed(InvalidFollowUpRequest)` — see `plan_gate.rs`).
//!
//! On a clean validation, the structured [`NonBlockingFollowUpEvidence`]
//! is the carry-forward seam: the master records every non-blocking
//! follow-up on the parent's Workpad (via `WorkpadClaim`) so #87 can
//! create the GitHub follow-up issue + dependency link from durable
//! state, never by re-parsing the original Stage Output.
//!
//! This module is provider-agnostic, has no I/O, and never calls
//! `gh`/git/sqlite. It is exhaustively unit-tested.

use serde::{Deserialize, Serialize};

/// The closed typed sub-reason a [`FollowUpRequest`] can be rejected
/// for. Serialized as snake_case; consumed by operators via the Plan
/// Gate's `error.message` and (in #87) by the follow-up issue
/// lifecycle's diagnostic surface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "at")]
pub enum FollowUpRejection {
    /// `title.trim().is_empty()`. A follow-up must carry a usable
    /// summary for the operator.
    EmptyTitle,
    /// `body.trim().is_empty()`. A follow-up must carry a usable body
    /// for the operator + #87's GitHub issue body.
    EmptyBody,
    /// A label in `labels` does not match the safe allowlist
    /// `^[A-Za-z0-9][A-Za-z0-9._/-]{0,49}$`. `index` is the position
    /// of the offending label in the request's `labels` Vec.
    UnsafeLabel { index: usize },
    /// A line in `body` matched the dependency-hint prefix
    /// (`^\s*(Depends-on|Blocked-by)\s*:\s*(.+)$`, case-insensitive)
    /// but its value did not parse as a comma/whitespace-separated
    /// list of `#N` or `owner/repo#N` refs. `line_index` is the 0-based
    /// line number of the offending hint line in `body`.
    MalformedDependencyHint { line_index: usize },
    /// The kind discriminant could not be recognized. Reachable only
    /// from a programmatic constructor that bypasses the closed
    /// `FollowUpKind` serde enum (JSON callers are rejected earlier by
    /// `parse_stage_output`). Carried for contract completeness.
    UnknownKind,
}

impl FollowUpRejection {
    /// The wire string of the rejection's discriminant (same as the
    /// serde representation). Used for the Plan Gate's `error.message`
    /// and for operator-visible diagnostics.
    pub fn as_str(&self) -> &'static str {
        match self {
            FollowUpRejection::EmptyTitle => "empty_title",
            FollowUpRejection::EmptyBody => "empty_body",
            FollowUpRejection::UnsafeLabel { .. } => "unsafe_label",
            FollowUpRejection::MalformedDependencyHint { .. } => "malformed_dependency_hint",
            FollowUpRejection::UnknownKind => "unknown_kind",
        }
    }
}

/// Carry-forward record for one validated non-blocking follow-up. The
/// master records this on the parent's Workpad (`WorkpadClaim`) when
/// the Plan Gate proceeds. #87 reads it from durable state to drive
/// GitHub follow-up issue creation + dependency linking.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NonBlockingFollowUpEvidence {
    /// The follow-up's `title` after validation (non-empty when
    /// trimmed; the original casing and whitespace are preserved).
    pub title: String,
    /// The validated label set, byte-identical to the source order.
    pub labels: Vec<String>,
    /// The parsed dependency-hint refs (e.g., `#42`, `owner/repo#7`).
    /// Empty when the body carried no `Depends-on:`/`Blocked-by:`
    /// lines.
    pub depends_on: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejection_discriminants_serialize_snake_case_and_as_str_matches() {
        // Snake_case discriminants on serialization.
        assert_eq!(
            serde_json::to_value(FollowUpRejection::EmptyTitle).unwrap()["kind"],
            serde_json::json!("empty_title")
        );
        assert_eq!(
            serde_json::to_value(FollowUpRejection::EmptyBody).unwrap()["kind"],
            serde_json::json!("empty_body")
        );
        assert_eq!(
            serde_json::to_value(FollowUpRejection::UnsafeLabel { index: 2 }).unwrap()["kind"],
            serde_json::json!("unsafe_label")
        );
        assert_eq!(
            serde_json::to_value(FollowUpRejection::MalformedDependencyHint { line_index: 1 })
                .unwrap()["kind"],
            serde_json::json!("malformed_dependency_hint")
        );
        assert_eq!(
            serde_json::to_value(FollowUpRejection::UnknownKind).unwrap()["kind"],
            serde_json::json!("unknown_kind")
        );

        // as_str matches the wire discriminant exactly.
        assert_eq!(FollowUpRejection::EmptyTitle.as_str(), "empty_title");
        assert_eq!(FollowUpRejection::EmptyBody.as_str(), "empty_body");
        assert_eq!(
            FollowUpRejection::UnsafeLabel { index: 0 }.as_str(),
            "unsafe_label"
        );
        assert_eq!(
            FollowUpRejection::MalformedDependencyHint { line_index: 0 }.as_str(),
            "malformed_dependency_hint"
        );
        assert_eq!(FollowUpRejection::UnknownKind.as_str(), "unknown_kind");
    }

    #[test]
    fn non_blocking_follow_up_evidence_round_trips_through_json() {
        let e = NonBlockingFollowUpEvidence {
            title: "Migrate config".to_string(),
            labels: vec!["tech-debt".to_string(), "infra".to_string()],
            depends_on: vec!["#42".to_string(), "owner/repo#7".to_string()],
        };
        let s = serde_json::to_string(&e).unwrap();
        let back: NonBlockingFollowUpEvidence = serde_json::from_str(&s).unwrap();
        assert_eq!(back, e);

        // deny_unknown_fields rejects extra keys (forward compat guard).
        let bad = r#"{"title":"x","labels":[],"depends_on":[],"sneaky":1}"#;
        let err = serde_json::from_str::<NonBlockingFollowUpEvidence>(bad).expect_err("extra");
        assert!(err.to_string().contains("sneaky"));
    }
}
```

- [ ] **Step 1.2: Run the new tests to verify they pass against the placeholder impl**

The impl above is the entire Task-1 surface; there's no validator yet. Run:

```bash
cargo test --package overmind --lib follow_up_validation:: -- --nocapture
```

Expected:
```
running 2 tests
test follow_up_validation::tests::non_blocking_follow_up_evidence_round_trips_through_json ... ok
test follow_up_validation::tests::rejection_discriminants_serialize_snake_case_and_as_str_matches ... ok
test result: ok. 2 passed; 0 failed; 0 ignored
```

If either test fails, STOP and report — the closed-enum wire format is the contract surface that the Plan Gate (Task 3) will rely on.

- [ ] **Step 1.3: Wire the module into the library tree**

Modify `crates/master/src/lib.rs`. Add ONE line in alphabetical order with the existing modules:

```rust
//! Overmind master library — types and helpers shared with the worker.

pub mod amqp;
pub mod bootstrap;
pub mod claim;
pub mod config;
pub mod daemon;
pub mod follow_up_validation;
pub mod heartbeat;
pub mod job_transport;
pub mod lane;
pub mod nfs;
pub mod plan_gate;
pub mod protocol;
pub mod registry;
pub mod stage;
pub mod state;
pub mod submit;
pub mod tracer;
pub mod verify;
pub mod workflow;
pub mod workpad;
```

- [ ] **Step 1.4: Verify the whole workspace still compiles + tests pass**

```bash
cargo build --workspace --release --locked
cargo test --workspace --lib follow_up_validation::
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

Expected: all green, no new warnings, the 2 new tests pass.

- [ ] **Step 1.5: Commit**

```bash
git add crates/master/src/follow_up_validation.rs crates/master/src/lib.rs \
        docs/superpowers/plans/2026-05-25-issue-86-follow-up-request-stage-output-contract.md
git commit -m "Issue 86: plan + module skeleton — FollowUpRejection enum + NonBlockingFollowUpEvidence struct"
```

---

## Task 2: Pure validators — title, body, labels, dependency hints, top-level `validate_follow_up_request`

**Files:**
- Modify: `crates/master/Cargo.toml` — promote `regex = "1"` from `[dev-dependencies]` to `[dependencies]` (D-MIN14).
- Modify: `crates/master/src/follow_up_validation.rs` — add the pure validators + their tests.

**Goal:** Land the deterministic validators behind a single public entry point. Each validator is testable in isolation; the top-level `validate_follow_up_request` composes them with first-match-wins precedence (title → body → labels → dependency hints).

- [ ] **Step 2.0: Promote `regex` from `[dev-dependencies]` to `[dependencies]` (D-MIN14)**

Open `crates/master/Cargo.toml`. The current `[dev-dependencies]` block (around line 42) contains:

```toml
[dev-dependencies]
# `test-util` enables `tokio::time::advance` + `#[tokio::test(start_paused)]`,
# needed for the paused-clock reaper test.
tokio = { version = "1", features = ["full", "test-util"] }
# Used by tests/docs.rs to grep Brainstorming.md PRD §16 for the
# Phase 1 exit-criterion reference (Slice 8 T14 regression guard).
regex = "1"
```

ADD `regex = "1"` to `[dependencies]` (alphabetical order, between `lapin.workspace = true` and `libc.workspace = true`) and DELETE the `regex = "1"` line from `[dev-dependencies]` (the dev-dep already-uses path still resolves because `[dependencies]` is transitively available to tests). The diff over Cargo.toml is exactly one ADD + one DELETE.

Sanity-check with `cargo metadata --format-version 1 -q | grep -c '"name": "regex"'` — should return 1+ (regex is in the lockfile via either path). If `cargo build --workspace` after this step fails with "regex not found", revert to keeping `regex` ONLY in `[dependencies]` (i.e., do not delete the dev-dependencies line; just add it to `[dependencies]`). The merged docs test will still compile (both blocks resolve to the same regex crate).

- [ ] **Step 2.1: Write the failing tests for `validate_title` and `validate_body`**

Append to the `#[cfg(test)] mod tests` block in `follow_up_validation.rs`:

```rust
    #[test]
    fn validate_title_rejects_empty_and_whitespace_only() {
        // Empty.
        assert_eq!(validate_title(""), Err(FollowUpRejection::EmptyTitle));
        // Whitespace-only after trim.
        assert_eq!(validate_title("   "), Err(FollowUpRejection::EmptyTitle));
        assert_eq!(validate_title("\t\n  "), Err(FollowUpRejection::EmptyTitle));
        // A non-empty title with surrounding whitespace passes (whitespace
        // is preserved — only the empty-check trims).
        assert!(validate_title("  Migrate the auth layer  ").is_ok());
        assert!(validate_title("non-empty").is_ok());
    }

    #[test]
    fn validate_body_rejects_empty_and_whitespace_only() {
        assert_eq!(validate_body(""), Err(FollowUpRejection::EmptyBody));
        assert_eq!(validate_body("   "), Err(FollowUpRejection::EmptyBody));
        assert!(validate_body("anything non-empty").is_ok());
    }
```

- [ ] **Step 2.2: Run tests to verify they fail with "function not defined"**

```bash
cargo test --package overmind --lib follow_up_validation:: 2>&1 | tail -20
```

Expected: compile error `cannot find function 'validate_title' in this scope` (and the matching one for `validate_body`).

- [ ] **Step 2.3: Implement `validate_title` and `validate_body`**

Add to `follow_up_validation.rs` BEFORE the `#[cfg(test)]` block:

```rust
/// Reject a title that is empty or whitespace-only after trimming.
/// The original `title` string is preserved on success — the trim is
/// used only for the emptiness check.
pub fn validate_title(title: &str) -> Result<(), FollowUpRejection> {
    if title.trim().is_empty() {
        Err(FollowUpRejection::EmptyTitle)
    } else {
        Ok(())
    }
}

/// Reject a body that is empty or whitespace-only after trimming. The
/// original `body` string is preserved on success.
pub fn validate_body(body: &str) -> Result<(), FollowUpRejection> {
    if body.trim().is_empty() {
        Err(FollowUpRejection::EmptyBody)
    } else {
        Ok(())
    }
}
```

- [ ] **Step 2.4: Run the title/body tests to verify they pass**

```bash
cargo test --package overmind --lib follow_up_validation::tests::validate_title_rejects_empty_and_whitespace_only \
           --lib follow_up_validation::tests::validate_body_rejects_empty_and_whitespace_only
```

Expected: 2 passed.

- [ ] **Step 2.5: Write the failing tests for `validate_labels`**

Append to the tests block:

```rust
    #[test]
    fn validate_labels_accepts_safe_set() {
        // GitHub-compatible labels: alphanumeric first char, alphanum +
        // dot/underscore/slash/hyphen body, 1..=50 chars.
        let safe = vec![
            "bug".to_string(),
            "tech-debt".to_string(),
            "area/auth".to_string(),
            "P0".to_string(),
            "v1.2.3".to_string(),
            "a".repeat(50), // exactly 50 chars
        ];
        assert!(validate_labels(&safe).is_ok());
    }

    #[test]
    fn validate_labels_rejects_each_unsafe_shape_with_index() {
        // Empty label.
        let labels = vec!["ok".to_string(), "".to_string()];
        assert_eq!(
            validate_labels(&labels),
            Err(FollowUpRejection::UnsafeLabel { index: 1 })
        );
        // Leading hyphen (mimics a CLI flag).
        let labels = vec!["-bad".to_string()];
        assert_eq!(
            validate_labels(&labels),
            Err(FollowUpRejection::UnsafeLabel { index: 0 })
        );
        // Whitespace inside.
        let labels = vec!["bad label".to_string()];
        assert_eq!(
            validate_labels(&labels),
            Err(FollowUpRejection::UnsafeLabel { index: 0 })
        );
        // Comma inside (CSV injection vector).
        let labels = vec!["bug,critical".to_string()];
        assert_eq!(
            validate_labels(&labels),
            Err(FollowUpRejection::UnsafeLabel { index: 0 })
        );
        // Newline (parser-injection vector).
        let labels = vec!["bug\nactive".to_string()];
        assert_eq!(
            validate_labels(&labels),
            Err(FollowUpRejection::UnsafeLabel { index: 0 })
        );
        // Length > 50 (GitHub's documented limit is 50).
        let too_long = "a".repeat(51);
        let labels = vec![too_long];
        assert_eq!(
            validate_labels(&labels),
            Err(FollowUpRejection::UnsafeLabel { index: 0 })
        );
        // Leading whitespace.
        let labels = vec!["good".to_string(), " trailing".to_string()];
        assert_eq!(
            validate_labels(&labels),
            Err(FollowUpRejection::UnsafeLabel { index: 1 })
        );
        // Control char.
        let labels = vec!["bad\x01tag".to_string()];
        assert_eq!(
            validate_labels(&labels),
            Err(FollowUpRejection::UnsafeLabel { index: 0 })
        );
    }

    #[test]
    fn validate_labels_empty_vector_is_accepted() {
        // A follow-up may carry zero labels (Plan Gate Rule 2 still fires
        // on a blocking kind regardless of labels).
        assert!(validate_labels(&[]).is_ok());
    }
```

- [ ] **Step 2.6: Run tests to verify they fail with "function not defined"**

```bash
cargo test --package overmind --lib follow_up_validation::tests::validate_labels 2>&1 | tail -10
```

Expected: compile error `cannot find function 'validate_labels' in this scope`.

- [ ] **Step 2.7: Implement `validate_labels` with a `std::sync::OnceLock<Regex>` (D-MIN13)**

Per D-MIN13, `once_cell` is NOT in the master crate's deps; use stdlib `std::sync::OnceLock` (stable since Rust 1.70). Add the regex dep import + the static at the top of `follow_up_validation.rs` (next to the existing `use serde::...` block):

```rust
use regex::Regex;
use std::sync::OnceLock;

/// GitHub-compatible label allowlist: 1..=50 chars, must start with
/// alphanumeric, body may include `.`, `_`, `/`, `-`. No whitespace,
/// no commas, no control chars, no leading hyphen.
static SAFE_LABEL_RE: OnceLock<Regex> = OnceLock::new();

fn safe_label_re() -> &'static Regex {
    SAFE_LABEL_RE.get_or_init(|| {
        Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._/-]{0,49}$")
            .expect("SAFE_LABEL_RE is a valid regex")
    })
}
```

Then add the validator (before the `#[cfg(test)]` block):

```rust
/// Reject any label that is empty, contains unsafe characters, or
/// exceeds 50 chars. Returns the index of the FIRST offending label
/// (so operators can pinpoint the rejection without scanning the
/// whole list).
pub fn validate_labels(labels: &[String]) -> Result<(), FollowUpRejection> {
    for (i, label) in labels.iter().enumerate() {
        if !safe_label_re().is_match(label) {
            return Err(FollowUpRejection::UnsafeLabel { index: i });
        }
    }
    Ok(())
}
```

The `OnceLock` pattern avoids the `once_cell` dependency entirely and matches the stdlib-first convention. The `get_or_init` closure compiles the regex on first call; subsequent calls reuse the cached `&'static Regex`.

- [ ] **Step 2.8: Run the labels tests to verify they pass**

```bash
cargo test --package overmind --lib follow_up_validation::tests::validate_labels
```

Expected: 3 passed.

- [ ] **Step 2.9: Write the failing tests for `extract_dependency_hints`**

Append to the tests block:

```rust
    #[test]
    fn extract_dependency_hints_finds_well_formed_refs_in_body() {
        let body = "Some context.\n\
                    Depends-on: #42\n\
                    More prose.\n\
                    blocked-by: owner/repo#7, #99\n\
                    Closing line.";
        let v = extract_dependency_hints(body).expect("valid refs parse");
        assert_eq!(v, vec!["#42", "owner/repo#7", "#99"]);
    }

    #[test]
    fn extract_dependency_hints_ignores_lines_without_the_prefix() {
        let body = "Free-form text that mentions #42 inline (not a hint)\n\
                    and another line with no prefix at all.";
        let v = extract_dependency_hints(body).expect("no hint lines is ok");
        assert!(v.is_empty(), "no hint lines parsed: {v:?}");
    }

    #[test]
    fn extract_dependency_hints_is_case_insensitive_at_line_start() {
        let body = "DEPENDS-ON: #1\n\
                    blocked-By: #2\n\
                    Depends-On:#3"; // no space after colon also accepted
        let v = extract_dependency_hints(body).expect("case-insensitive");
        assert_eq!(v, vec!["#1", "#2", "#3"]);
    }

    #[test]
    fn extract_dependency_hints_rejects_malformed_ref_with_line_index() {
        // Line 1 is the malformed hint line (0-based: "Depends-on:" itself).
        let body = "Intro\n\
                    Depends-on: #foo\n\
                    Outro";
        assert_eq!(
            extract_dependency_hints(body),
            Err(FollowUpRejection::MalformedDependencyHint { line_index: 1 })
        );

        // The second `blocked-by:` line is malformed; the FIRST is fine.
        let body = "Depends-on: #42\n\
                    blocked-by: ##99\n\
                    Outro";
        assert_eq!(
            extract_dependency_hints(body),
            Err(FollowUpRejection::MalformedDependencyHint { line_index: 1 })
        );

        // An entirely empty value after the colon is also malformed.
        let body = "Depends-on:";
        assert_eq!(
            extract_dependency_hints(body),
            Err(FollowUpRejection::MalformedDependencyHint { line_index: 0 })
        );
    }

    #[test]
    fn extract_dependency_hints_accepts_comma_and_whitespace_separators() {
        let body = "Depends-on: #1, #2 #3,#4";
        let v = extract_dependency_hints(body).expect("mixed separators ok");
        assert_eq!(v, vec!["#1", "#2", "#3", "#4"]);
    }
```

- [ ] **Step 2.10: Run tests to verify they fail with "function not defined"**

Expected compile error: `cannot find function 'extract_dependency_hints'`.

- [ ] **Step 2.11: Implement `extract_dependency_hints` with two `OnceLock<Regex>` statics**

Add to `follow_up_validation.rs` (next to `SAFE_LABEL_RE`):

```rust
/// A dependency-hint line: optional leading whitespace, `Depends-on:`
/// or `Blocked-by:` (case-insensitive), the value after the colon.
/// `[ \t]*` after the keyword is permissive — `Depends-on:#3` is
/// accepted (no space after the colon).
static DEP_HINT_LINE_RE: OnceLock<Regex> = OnceLock::new();

fn dep_hint_line_re() -> &'static Regex {
    DEP_HINT_LINE_RE.get_or_init(|| {
        // `(.*?)` (not `(.+?)`) so the regex still matches a line like
        // `"Depends-on:"` with NO value after the colon — the function's
        // `if tokens.is_empty() { return Err(...) }` branch is the
        // intended path to surface that malformed-empty-value case.
        Regex::new(r"(?i)^[ \t]*(?:depends-on|blocked-by)[ \t]*:[ \t]*(.*?)[ \t]*$")
            .expect("DEP_HINT_LINE_RE is a valid regex")
    })
}

/// A single dependency ref: bare `#N` or cross-repo `owner/repo#N`.
/// `owner` and `repo` allow alphanumerics, dots, hyphens, underscores
/// (GitHub's documented allowed character set).
static DEP_REF_RE: OnceLock<Regex> = OnceLock::new();

fn dep_ref_re() -> &'static Regex {
    DEP_REF_RE.get_or_init(|| {
        Regex::new(r"^(?:[A-Za-z0-9._-]+/[A-Za-z0-9._-]+)?#\d+$")
            .expect("DEP_REF_RE is a valid regex")
    })
}
```

Then the extractor:

```rust
/// Walk `body` line by line. For every line that matches the
/// `Depends-on:` / `Blocked-by:` prefix (case-insensitive), parse the
/// value as a list of refs separated by commas and/or whitespace.
/// Returns the concatenated refs in source order on success, or the
/// 0-based `line_index` of the first malformed hint line on failure.
///
/// Lines without the prefix are ignored — free-form body text remains
/// free-form.
pub fn extract_dependency_hints(body: &str) -> Result<Vec<String>, FollowUpRejection> {
    let mut refs: Vec<String> = Vec::new();
    for (line_index, line) in body.lines().enumerate() {
        let Some(caps) = dep_hint_line_re().captures(line) else {
            continue;
        };
        // Group 1 is the value after the colon, already right-trimmed
        // by the regex. Split on whitespace AND/OR commas.
        let value = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let tokens: Vec<&str> = value
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|s| !s.is_empty())
            .collect();
        if tokens.is_empty() {
            return Err(FollowUpRejection::MalformedDependencyHint { line_index });
        }
        for token in tokens {
            if !dep_ref_re().is_match(token) {
                return Err(FollowUpRejection::MalformedDependencyHint { line_index });
            }
            refs.push(token.to_string());
        }
    }
    Ok(refs)
}
```

- [ ] **Step 2.12: Run the extractor tests to verify they pass**

```bash
cargo test --package overmind --lib follow_up_validation::tests::extract_dependency_hints
```

Expected: 5 passed.

- [ ] **Step 2.13: Write the failing test for the top-level `validate_follow_up_request`**

Append to the tests block:

```rust
    use crate::stage::{FollowUpKind, FollowUpRequest};

    fn req(
        kind: FollowUpKind,
        title: &str,
        body: &str,
        labels: Vec<&str>,
        blocks: bool,
    ) -> FollowUpRequest {
        FollowUpRequest {
            kind,
            title: title.to_string(),
            body: body.to_string(),
            labels: labels.iter().map(|s| s.to_string()).collect(),
            blocks_current_job: blocks,
        }
    }

    #[test]
    fn validate_follow_up_request_accepts_blocking_with_well_formed_dep_hint() {
        let r = req(
            FollowUpKind::Blocking,
            "Ship #99 first",
            "We need PR #99 to land before this can proceed.\n\
             Depends-on: #99",
            vec!["dependency"],
            true,
        );
        let validated = validate_follow_up_request(&r).expect("well-formed");
        // The carry-forward evidence builder echoes the structured shape
        // verbatim — the validator itself does not normalize.
        assert_eq!(validated.depends_on, vec!["#99"]);
    }

    #[test]
    fn validate_follow_up_request_accepts_non_blocking_without_dep_hints() {
        let r = req(
            FollowUpKind::NonBlocking,
            "Clean up the deprecated config keys",
            "Free-form body, no Depends-on line. Free to ignore the parent.",
            vec!["tech-debt"],
            false,
        );
        let v = validate_follow_up_request(&r).expect("non-blocking ok");
        assert!(v.depends_on.is_empty());
    }

    #[test]
    fn validate_follow_up_request_first_match_precedence_title_then_body_then_labels_then_dep_hint() {
        // Title is the FIRST check: an empty title trumps an unsafe
        // label that comes later.
        let r = req(FollowUpKind::Blocking, "  ", "fine body", vec!["-bad"], true);
        assert_eq!(
            validate_follow_up_request(&r),
            Err(FollowUpRejection::EmptyTitle)
        );

        // With a good title, body is the SECOND check.
        let r = req(FollowUpKind::Blocking, "ok", "", vec!["-bad"], true);
        assert_eq!(
            validate_follow_up_request(&r),
            Err(FollowUpRejection::EmptyBody)
        );

        // With good title/body, labels are the THIRD check.
        let r = req(
            FollowUpKind::Blocking,
            "ok",
            "fine\nDepends-on: #notanumber",
            vec!["-bad"],
            true,
        );
        assert_eq!(
            validate_follow_up_request(&r),
            Err(FollowUpRejection::UnsafeLabel { index: 0 })
        );

        // With good title/body/labels, dep hints are the FOURTH check.
        let r = req(
            FollowUpKind::Blocking,
            "ok",
            "fine\nDepends-on: #notanumber",
            vec!["ok"],
            true,
        );
        assert_eq!(
            validate_follow_up_request(&r),
            Err(FollowUpRejection::MalformedDependencyHint { line_index: 1 })
        );
    }

    #[test]
    fn validate_follow_up_request_blocking_kind_is_carried_through_via_blocks_flag() {
        // The validator does not look at FollowUpKind directly — the
        // Plan Gate's Rule 2 already classifies kind. The validator's
        // job is the contract: well-formed-ness of the *payload*.
        // A blocking kind with valid payload passes; the gate then
        // decides Blocked.
        let r = req(
            FollowUpKind::Blocking,
            "blocker",
            "body",
            vec![],
            true,
        );
        let v = validate_follow_up_request(&r).expect("ok");
        // The carry-forward only surfaces non-blocking follow-ups.
        // The validator returns the validated request shape regardless;
        // the gate decides what to do with it.
        assert!(v.depends_on.is_empty());
    }

    #[test]
    fn validate_all_follow_up_requests_returns_only_non_blocking_evidence() {
        // The Plan Gate's helper aggregator: given a slice of requests,
        // validates each in order. On any rejection, returns the first
        // (index, rejection). On full success, returns the
        // carry-forward evidence Vec, populated only from non-blocking
        // (kind == NonBlocking && blocks_current_job == false)
        // entries — the same condition the gate uses to NOT block.
        let reqs = vec![
            req(
                FollowUpKind::NonBlocking,
                "nb1",
                "body1\nDepends-on: #1",
                vec![],
                false,
            ),
            // A blocking entry is validated but NOT carried-forward as
            // non-blocking evidence (the gate handles it separately).
            req(FollowUpKind::Blocking, "b1", "body2", vec![], true),
            req(
                FollowUpKind::NonBlocking,
                "nb2",
                "body3",
                vec!["nb"],
                false,
            ),
        ];
        let v = validate_all_follow_up_requests(&reqs).expect("ok");
        assert_eq!(v.len(), 2, "only the two non-blocking entries carry forward");
        assert_eq!(v[0].title, "nb1");
        assert_eq!(v[0].depends_on, vec!["#1"]);
        assert_eq!(v[1].title, "nb2");
        assert_eq!(v[1].labels, vec!["nb"]);

        // The first rejection short-circuits and returns (index, kind).
        let bad = vec![
            req(FollowUpKind::NonBlocking, "ok", "body", vec![], false),
            req(FollowUpKind::Blocking, "", "body", vec![], true),
        ];
        assert_eq!(
            validate_all_follow_up_requests(&bad),
            Err((1, FollowUpRejection::EmptyTitle))
        );
    }
```

- [ ] **Step 2.14: Run the top-level tests to verify they fail with "function not defined"**

Expected: compile errors for `validate_follow_up_request` and `validate_all_follow_up_requests`.

- [ ] **Step 2.15: Implement `validate_follow_up_request` and `validate_all_follow_up_requests`**

Add to `follow_up_validation.rs` (before the `#[cfg(test)]` block):

```rust
use crate::stage::{FollowUpKind, FollowUpRequest};

/// Run the four pure validators in the locked precedence order
/// (title → body → labels → dependency hints) and return the
/// structured carry-forward evidence shape on success. The carry-
/// forward field set is identical for blocking and non-blocking
/// requests — the gate decides whether to act on it; this function
/// only enforces the contract.
pub fn validate_follow_up_request(
    r: &FollowUpRequest,
) -> Result<NonBlockingFollowUpEvidence, FollowUpRejection> {
    validate_title(&r.title)?;
    validate_body(&r.body)?;
    validate_labels(&r.labels)?;
    let depends_on = extract_dependency_hints(&r.body)?;
    Ok(NonBlockingFollowUpEvidence {
        title: r.title.clone(),
        labels: r.labels.clone(),
        depends_on,
    })
}

/// Validate every entry in a Stage Output's `follow_up_requests`. On
/// the first failure, returns the offending entry's (0-based index,
/// typed rejection). On full success, returns only the carry-forward
/// evidence for entries that are non-blocking (i.e., `kind ==
/// NonBlocking` AND `blocks_current_job == false`) — the same
/// condition that the Plan Gate's Rule 2 uses to NOT block.
///
/// The Plan Gate calls this BEFORE its Rule 2 blocking check. A
/// malformed blocking follow-up is rejected (the contract is the
/// contract); a well-formed blocking follow-up is NOT carried forward
/// (it drives the gate to Blocked instead). This is how AC3 and AC4
/// are reconciled.
pub fn validate_all_follow_up_requests(
    reqs: &[FollowUpRequest],
) -> Result<Vec<NonBlockingFollowUpEvidence>, (usize, FollowUpRejection)> {
    let mut out: Vec<NonBlockingFollowUpEvidence> = Vec::new();
    for (i, r) in reqs.iter().enumerate() {
        let validated = validate_follow_up_request(r).map_err(|e| (i, e))?;
        // Only the non-blocking subset carries forward as evidence.
        if r.kind == FollowUpKind::NonBlocking && !r.blocks_current_job {
            out.push(validated);
        }
    }
    Ok(out)
}
```

- [ ] **Step 2.16: Run the full module test suite to verify all pass**

```bash
cargo test --package overmind --lib follow_up_validation::
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

Expected: ~14 tests pass (the 2 from Task 1 + 12 added in Task 2). No clippy/fmt findings.

- [ ] **Step 2.17: Commit**

```bash
git add crates/master/src/follow_up_validation.rs
git commit -m "Issue 86: validators — pure title/body/labels/dep-hint + validate_all_follow_up_requests"
```

---

## Task 3: Plan Gate integration — new `ReasonCode::InvalidFollowUpRequest` + pre-Rule-2 validator call

**Files:**
- Modify: `crates/master/src/stage.rs` — add `ReasonCode::InvalidFollowUpRequest` variant + `kind()` arm + `as_str()` arm; update the existing classifier test.
- Modify: `crates/master/src/plan_gate.rs` — call `validate_all_follow_up_requests` BEFORE Rule 2; on rejection return `Failed(InvalidFollowUpRequest)`; build the typed sub-reason wire string into the error message; add gate tests.

**Goal:** Wire the validator into the Plan Gate. A malformed follow-up (any sub-reason) yields `Failed(InvalidFollowUpRequest)` with the typed sub-reason wire string in `error.message` (so the Workpad's `offending` field carries it). A well-formed blocking follow-up still yields `Blocked(BlockingDependencyUnresolved)` (Rule 2, unchanged). A well-formed non-blocking follow-up on `Success` still yields `Proceed` (unchanged).

- [ ] **Step 3.1: Write the failing test for the new `ReasonCode::InvalidFollowUpRequest` variant**

Modify the existing test `reason_code_serializes_snake_case_and_classifies` in `crates/master/src/stage.rs` (the `#[cfg(test)] mod stage_tests` block, around line 267). After the `assert_eq!(ReasonCode::InvalidStageOutput.kind(), ReasonKind::Failed);` line, insert:

```rust
        // #86 added the typed code for malformed follow-up requests
        // (failed family, wire `invalid_follow_up_request`).
        assert_eq!(
            serde_json::to_value(ReasonCode::InvalidFollowUpRequest).unwrap(),
            serde_json::json!("invalid_follow_up_request")
        );
        assert_eq!(
            ReasonCode::InvalidFollowUpRequest.kind(),
            ReasonKind::Failed
        );
        assert_eq!(
            ReasonCode::InvalidFollowUpRequest.as_str(),
            "invalid_follow_up_request"
        );
```

- [ ] **Step 3.2: Run the test to verify it fails with "variant not found"**

```bash
cargo test --package overmind --lib stage::stage_tests::reason_code_serializes_snake_case_and_classifies 2>&1 | tail -10
```

Expected: compile error `no variant or associated item named 'InvalidFollowUpRequest' found`.

- [ ] **Step 3.3: Add the new `ReasonCode` variant and its `kind()`/`as_str()` arms**

In `crates/master/src/stage.rs`, the `ReasonCode` enum (around line 54) — add `InvalidFollowUpRequest` to the failed set:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasonCode {
    // pending set
    AmbiguousRequirements,
    DestructiveCommandApprovalRequired,
    TestFailureNeedsProductDecision,
    ImplementationChoiceRequired,
    TemporaryExternalAccessNeeded,
    // blocked set
    InvalidWorkflow,
    MissingRequiredSecret,
    MissingAccountOrCredential,
    BlockingDependencyUnresolved,
    RepoPolicyDenied,
    IssueNoLongerReadyForAgent,
    ActiveOvermindPrExists,
    // failed set (#46-introduced)
    InvalidStageOutput,
    // failed set (#86-introduced) — a follow-up request failed the
    // semantic contract enforced by `follow_up_validation`. The typed
    // sub-reason (empty_title / empty_body / unsafe_label /
    // malformed_dependency_hint / unknown_kind) is carried in the
    // Stage Output's `error.message` so operators see the specific
    // problem without losing the gate-level typed code.
    InvalidFollowUpRequest,
}
```

In `kind()` (around line 78), add the new arm in the failed family:

```rust
    pub fn kind(&self) -> ReasonKind {
        match self {
            ReasonCode::AmbiguousRequirements
            | ReasonCode::DestructiveCommandApprovalRequired
            | ReasonCode::TestFailureNeedsProductDecision
            | ReasonCode::ImplementationChoiceRequired
            | ReasonCode::TemporaryExternalAccessNeeded => ReasonKind::Pending,
            ReasonCode::InvalidWorkflow
            | ReasonCode::MissingRequiredSecret
            | ReasonCode::MissingAccountOrCredential
            | ReasonCode::BlockingDependencyUnresolved
            | ReasonCode::RepoPolicyDenied
            | ReasonCode::IssueNoLongerReadyForAgent
            | ReasonCode::ActiveOvermindPrExists => ReasonKind::Blocked,
            ReasonCode::InvalidStageOutput | ReasonCode::InvalidFollowUpRequest => {
                ReasonKind::Failed
            }
        }
    }
```

In `as_str()` (around line 98), add the new arm at the end of the existing list:

```rust
            ReasonCode::InvalidStageOutput => "invalid_stage_output",
            ReasonCode::InvalidFollowUpRequest => "invalid_follow_up_request",
```

- [ ] **Step 3.4: Run the test to verify it passes**

```bash
cargo test --package overmind --lib stage::stage_tests::reason_code_serializes_snake_case_and_classifies
```

Expected: 1 passed.

- [ ] **Step 3.5: Write the failing tests for the new gate behavior**

In `crates/master/src/plan_gate.rs`, append to the `#[cfg(test)] mod gate_tests` block (after the existing `wrong_stage_id_is_invalid_stage_output_even_if_success` test, around line 720):

```rust
    #[test]
    fn malformed_follow_up_request_yields_failed_invalid_follow_up_request() {
        let mut o = out(StageStatus::Success, None);
        // An empty title — the first validator check (title) fires.
        o.follow_up_requests.push(FollowUpRequest {
            kind: FollowUpKind::NonBlocking,
            title: "  ".into(),
            body: "fine".into(),
            labels: vec![],
            blocks_current_job: false,
        });
        assert_eq!(
            gate_plan(&o),
            GateOutcome::Failed(ReasonCode::InvalidFollowUpRequest)
        );
    }

    #[test]
    fn unsafe_label_yields_failed_invalid_follow_up_request() {
        let mut o = out(StageStatus::Success, None);
        o.follow_up_requests.push(FollowUpRequest {
            kind: FollowUpKind::NonBlocking,
            title: "ok".into(),
            body: "ok".into(),
            labels: vec!["-bad".into()],
            blocks_current_job: false,
        });
        assert_eq!(
            gate_plan(&o),
            GateOutcome::Failed(ReasonCode::InvalidFollowUpRequest)
        );
    }

    #[test]
    fn malformed_dep_hint_yields_failed_invalid_follow_up_request() {
        let mut o = out(StageStatus::Success, None);
        o.follow_up_requests.push(FollowUpRequest {
            kind: FollowUpKind::NonBlocking,
            title: "ok".into(),
            body: "fine\nDepends-on: #notanumber".into(),
            labels: vec![],
            blocks_current_job: false,
        });
        assert_eq!(
            gate_plan(&o),
            GateOutcome::Failed(ReasonCode::InvalidFollowUpRequest)
        );
    }

    #[test]
    fn well_formed_blocking_follow_up_still_blocks_after_validation_layer() {
        // A blocking follow-up that PASSES validation should still be
        // caught by the existing Rule 2 → Blocked(blocking_dependency_
        // unresolved). The validator does not pre-empt Rule 2 on
        // well-formed input.
        let mut o = out(StageStatus::Success, None);
        o.follow_up_requests.push(FollowUpRequest {
            kind: FollowUpKind::Blocking,
            title: "ship #99 first".into(),
            body: "We need #99 to land.\nDepends-on: #99".into(),
            labels: vec!["dependency".into()],
            blocks_current_job: true,
        });
        assert_eq!(
            gate_plan(&o),
            GateOutcome::Blocked(ReasonCode::BlockingDependencyUnresolved)
        );
    }

    #[test]
    fn well_formed_non_blocking_follow_up_does_not_change_proceed() {
        // A non-blocking, fully valid follow-up on a Success stage
        // output must still Proceed. The carry-forward to Workpad is
        // handled in run_plan_stage (orchestration), not by the pure
        // gate function.
        let mut o = out(StageStatus::Success, None);
        o.follow_up_requests.push(FollowUpRequest {
            kind: FollowUpKind::NonBlocking,
            title: "clean up later".into(),
            body: "free-form body".into(),
            labels: vec!["tech-debt".into()],
            blocks_current_job: false,
        });
        assert_eq!(gate_plan(&o), GateOutcome::Proceed);
    }

    #[test]
    fn malformed_follow_up_takes_precedence_over_blocking_classification() {
        // A blocking follow-up with a malformed body is REJECTED (the
        // contract is the contract) — the gate does NOT silently
        // accept a blocker that fails validation. This is a fail-closed
        // invariant: validation runs BEFORE Rule 2.
        let mut o = out(StageStatus::Success, None);
        o.follow_up_requests.push(FollowUpRequest {
            kind: FollowUpKind::Blocking,
            title: "".into(), // empty title
            body: "ok".into(),
            labels: vec![],
            blocks_current_job: true,
        });
        assert_eq!(
            gate_plan(&o),
            GateOutcome::Failed(ReasonCode::InvalidFollowUpRequest)
        );
    }

    #[test]
    fn validator_does_not_run_for_execute_or_verify_gate() {
        // D-CR1 / D-MIN15 regression pin: the validator is wired into
        // `gate_plan` ONLY. `gate_execute` and `gate_verify` delegate
        // to the unchanged `gate_stage` body. An Execute Stage Output
        // with a follow-up carrying an unsafe label is NOT rejected as
        // `InvalidFollowUpRequest`; it is processed by `gate_stage`'s
        // existing Rule 2 / status logic. Here we pick a payload where
        // the unsafe label SHOULD have rejected if the validator ran:
        // a non-blocking follow-up with `labels: ["-bad"]` and Success
        // status. The expected outcome from the UNVALIDATED gate is
        // `Proceed` (Rule 2 not triggered because kind is NonBlocking
        // and blocks_current_job is false).
        let mut o = out(StageStatus::Success, None);
        o.stage = StageId::Execute;
        o.follow_up_requests.push(FollowUpRequest {
            kind: FollowUpKind::NonBlocking,
            title: "ok".into(),
            body: "ok".into(),
            labels: vec!["-bad".into()],
            blocks_current_job: false,
        });
        // If the validator had run, this would be
        // Failed(InvalidFollowUpRequest). With the validator scoped to
        // gate_plan only, gate_execute returns Proceed.
        assert_eq!(gate_execute(&o), GateOutcome::Proceed);
    }
```

- [ ] **Step 3.6: Run the gate tests to verify they fail (gate doesn't validate yet)**

```bash
cargo test --package overmind --lib plan_gate::gate_tests 2>&1 | tail -20
```

Expected: the new tests fail (e.g., `assertion failed: gate_plan(&o) == Failed(InvalidFollowUpRequest)`, got `Proceed`/`Blocked(...)`). The pre-existing 14 tests still pass.

- [ ] **Step 3.7: Wire the validator into `gate_plan` WRAPPER (D-CR1) — do NOT modify `gate_stage`**

The current `gate_plan` (line 123 of `plan_gate.rs`) is a 3-line wrapper over the shared `gate_stage` body (line 79). `gate_execute` (line 132) and `gate_verify` (line 144) ALSO delegate to `gate_stage`. The validator MUST be added ONLY to the `gate_plan` wrapper so Execute/Verify stay unchanged.

In `crates/master/src/plan_gate.rs`, add the new import (next to the existing `use crate::stage::...` block — usually near the top):

```rust
use crate::follow_up_validation::validate_all_follow_up_requests;
```

Then REPLACE the existing `gate_plan` function (the 3-line wrapper at line 123) with the following 4-statement composition. The shared `gate_stage` body at lines 79-115 stays BYTE-FROZEN (read it first to confirm; do NOT touch it).

```rust
/// The Plan-stage Gate. Wraps the shared `gate_stage` body with a
/// (#86) pre-validation pass over `follow_up_requests` so a malformed
/// follow-up is rejected as `Failed(invalid_follow_up_request)` BEFORE
/// the shared body's existing Rule 2 (blocking-follow-up override)
/// fires. The validator runs ONLY in the Plan Gate — `gate_execute`
/// and `gate_verify` delegate to the same shared `gate_stage` body
/// unchanged. The pure gate is the decision authority; the typed
/// sub-reason wire string is re-derived in `run_plan_stage` for the
/// `BlockedInfo.offending` text (the pure gate returns a single closed
/// code).
pub fn gate_plan(o: &StageOutput) -> GateOutcome {
    if validate_all_follow_up_requests(&o.follow_up_requests).is_err() {
        return GateOutcome::Failed(ReasonCode::InvalidFollowUpRequest);
    }
    gate_stage(StageId::Plan, o)
}
```

VERIFY: read `gate_stage` (the shared body) to confirm Rule 1 (stage id check) is still done by `gate_stage` itself for the Plan case (it is — `gate_stage(expected: StageId, o)` does `if o.stage != expected { return Failed(InvalidStageOutput); }`). The new `gate_plan` thus enforces the order: validate → (then shared body's) Rule 1 → Rule 2 → Rule 3/4/5. This matches the original plan's intent (validator BEFORE Rule 2) because the new validator runs FIRST, then `gate_stage` runs Rule 1 then Rule 2. Trace mentally with each new test from Step 3.5:
- `malformed_follow_up_request_yields_failed_invalid_follow_up_request`: stage=Plan + empty title → validator returns `Err` → `Failed(InvalidFollowUpRequest)`. ✓
- `well_formed_blocking_follow_up_still_blocks_after_validation_layer`: stage=Plan + well-formed blocker → validator returns `Ok` → `gate_stage` Rule 1 passes (stage=Plan) → Rule 2 fires (blocker) → `Blocked(BlockingDependencyUnresolved)`. ✓
- `well_formed_non_blocking_follow_up_does_not_change_proceed`: stage=Plan + well-formed non-blocker + Success + no error → validator Ok → Rule 1 passes → Rule 2 no-op → status=Success → `Proceed`. ✓
- `validator_does_not_run_for_execute_or_verify_gate`: stage=Execute + unsafe-label non-blocker + Success → `gate_execute` does NOT run validator → `gate_stage` Rule 1 passes (stage=Execute) → Rule 2 no-op (non-blocker) → status=Success → `Proceed`. ✓ (would fail if the validator ran for Execute.)

All 7 new tests pass with this composition.

- [ ] **Step 3.8: Run the gate tests to verify the new ones pass and the old ones still pass**

```bash
cargo test --package overmind --lib plan_gate::gate_tests
```

Expected: all 20 (14 existing + 6 new) pass.

- [ ] **Step 3.9: Update `run_plan_stage` to carry the typed sub-reason into `error.message` for operators**

The pure `gate_plan` cannot reach the typed sub-reason (it returns a single closed code), but the downstream Workpad write CAN — we re-run `validate_all_follow_up_requests` in `run_plan_stage` when the outcome is `Failed(InvalidFollowUpRequest)` and surface the sub-reason in the `offending` text. This is observation-only; the gate decision is already locked.

In `crates/master/src/plan_gate.rs`, modify `run_plan_stage` (around line 555 where the `reason` tuple is built). Replace the existing `let reason = outcome.reason().map(...)` block with:

```rust
    // `offending` carries the real diagnostic — the runner's
    // `error.message` (which includes the fallback sentinel hint when
    // the artifact was absent/unparseable), NOT the opaque summary.
    // When the outcome is Failed(InvalidFollowUpRequest), the
    // validation sub-reason is re-derived (the pure gate doesn't carry
    // it) and prefixed onto the offending text so operators see the
    // specific contract violation in the Workpad.
    let reason = outcome.reason().map(|code| {
        let mut offending = output
            .error
            .as_ref()
            .map(|e| e.message.clone())
            .unwrap_or_else(|| output.summary.clone());
        if outcome == GateOutcome::Failed(ReasonCode::InvalidFollowUpRequest) {
            if let Err((idx, rej)) = crate::follow_up_validation::validate_all_follow_up_requests(
                &output.follow_up_requests,
            ) {
                offending = format!(
                    "follow_up_requests[{idx}] invalid ({}): {offending}",
                    rej.as_str()
                );
            }
        }
        (code, offending, human_action(&outcome))
    });
```

- [ ] **Step 3.10: Verify the build is still green**

```bash
cargo build --workspace --release --locked
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
cargo test --package overmind --lib plan_gate::
cargo test --package overmind --lib stage::
```

Expected: all green.

- [ ] **Step 3.11: Commit**

```bash
git add crates/master/src/stage.rs crates/master/src/plan_gate.rs
git commit -m "Issue 86: gate — ReasonCode::InvalidFollowUpRequest + pre-Rule-2 validator + typed sub-reason in error.message"
```

---

## Task 4: Workpad carry-forward — `non_blocking_follow_ups: Vec<NonBlockingFollowUpEvidence>` on `WorkpadClaim`

**Files:**
- Modify: `crates/master/src/workpad.rs` — add the new optional field to `WorkpadClaim` (default empty, skip_if_empty), extend `render_workpad_body` summary by ONE clause when populated + the state is `planning`.
- Modify: `crates/master/src/plan_gate.rs` — in `run_plan_stage` on a `Proceed` outcome, derive the carry-forward Vec from `validate_all_follow_up_requests` and thread it through `write_workpad`.

**Goal:** Persist the structured non-blocking follow-up evidence durably on the parent Workpad's canonical JSON block so #87 (which creates GitHub follow-up issues) can read it from one place. This is the AC4 "carried forward as evidence" implementation.

- [ ] **Step 4.1: Write the failing test for the new `WorkpadClaim` field round-trip**

In `crates/master/src/workpad.rs` `#[cfg(test)] mod tests` (the existing tests block — find the `claim()` helper around line 453), append:

```rust
    #[test]
    fn workpad_claim_round_trips_with_non_blocking_follow_ups_field() {
        // The new #86 field is optional + skipped when empty for
        // backward compatibility with merged-#71-#77 Workpad bodies
        // (which never carry the field).
        let mut c = claim();
        c.non_blocking_follow_ups = vec![
            crate::follow_up_validation::NonBlockingFollowUpEvidence {
                title: "Migrate auth".into(),
                labels: vec!["tech-debt".into()],
                depends_on: vec!["#42".into()],
            },
        ];
        let s = serde_json::to_string(&c).unwrap();
        // The new key is present when populated.
        assert!(
            s.contains("non_blocking_follow_ups"),
            "populated field is serialized: {s}"
        );
        // Round-trip preserves the structured shape.
        let back: WorkpadClaim = serde_json::from_str(&s).unwrap();
        assert_eq!(back.non_blocking_follow_ups.len(), 1);
        assert_eq!(back.non_blocking_follow_ups[0].title, "Migrate auth");
        assert_eq!(back.non_blocking_follow_ups[0].depends_on, vec!["#42"]);
    }

    #[test]
    fn workpad_claim_with_empty_non_blocking_follow_ups_is_omitted() {
        // skip_serializing_if = "Vec::is_empty" keeps existing Workpad
        // bodies byte-stable (no new key when the field is empty).
        let c = claim();
        assert!(
            c.non_blocking_follow_ups.is_empty(),
            "default is empty Vec"
        );
        let s = serde_json::to_string(&c).unwrap();
        assert!(
            !s.contains("non_blocking_follow_ups"),
            "empty field is omitted: {s}"
        );
    }

    #[test]
    fn workpad_body_summary_appends_count_clause_when_planning_and_evidence_present() {
        let mut c = claim();
        c.state = WorkpadState::Planning;
        c.non_blocking_follow_ups = vec![
            crate::follow_up_validation::NonBlockingFollowUpEvidence {
                title: "x".into(),
                labels: vec![],
                depends_on: vec![],
            },
            crate::follow_up_validation::NonBlockingFollowUpEvidence {
                title: "y".into(),
                labels: vec![],
                depends_on: vec![],
            },
        ];
        let body = render_workpad_body(&c);
        // The summary line carries the new clause.
        assert!(
            body.contains("2 non-blocking follow-ups recorded"),
            "summary carries the clause: {body}"
        );
        // The canonical JSON block still parses cleanly and has the
        // structured field.
        let json = extract_json_block(&body).unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["non_blocking_follow_ups"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn workpad_body_summary_unchanged_when_evidence_empty() {
        // Backward compatibility: when the field is empty, the existing
        // summary format is byte-identical to merged-#71-#77 behavior.
        let mut c = claim();
        c.state = WorkpadState::Planning;
        assert!(c.non_blocking_follow_ups.is_empty());
        let body = render_workpad_body(&c);
        assert!(
            !body.contains("non-blocking follow-ups recorded"),
            "no clause when empty: {body}"
        );
    }

    #[test]
    fn workpad_claim_with_empty_non_blocking_follow_ups_does_not_emit_key(/*D-IMP11*/) {
        // D-IMP11 byte-stability pin: the canonical Workpad JSON block
        // serialized from a `claim()` (default `non_blocking_follow_ups
        // = vec![]`) MUST NOT carry the new key. This catches accidental
        // removal of `skip_serializing_if = "Vec::is_empty"` in a future
        // refactor — which would silently break every merged Phase-2c
        // smoke test asserting byte-stable Workpad bodies (slice76,
        // recovery_smoke, …).
        let c = claim();
        assert!(c.non_blocking_follow_ups.is_empty());
        let s = serde_json::to_string(&c).expect("WorkpadClaim serializes");
        assert!(
            !s.contains("non_blocking_follow_ups"),
            "empty Vec must be skipped on serialize (byte-stable): {s}"
        );
        // And the canonical JSON block parses round-trip without the key.
        let back: WorkpadClaim = serde_json::from_str(&s).unwrap();
        assert!(back.non_blocking_follow_ups.is_empty());
    }
```

- [ ] **Step 4.2: Run the tests to verify they fail (field not defined yet)**

```bash
cargo test --package overmind --lib workpad::tests::workpad_claim_round_trips_with_non_blocking_follow_ups_field 2>&1 | tail -10
```

Expected: compile error `no field 'non_blocking_follow_ups' on type 'WorkpadClaim'`.

- [ ] **Step 4.3: Surgically INSERT the new field into `WorkpadClaim` (D-CR3)**

The current `WorkpadClaim` at `crates/master/src/workpad.rs:60-83` is a 12-field struct including `last_heartbeat_at: Option<String>` (#51-introduced). DO NOT replace the whole struct — surgically insert the new field. The insertion point is AFTER the existing `pub blocked: Option<BlockedInfo>,` line (currently at line 82), as the LAST field in the struct:

```rust
    #[serde(default, skip_serializing_if = "Option::is_none", flatten)]
    pub blocked: Option<BlockedInfo>,
    /// (#86) Carry-forward evidence for validated non-blocking
    /// follow-up requests. Populated by the Plan Gate's
    /// `run_plan_stage` when the gate proceeds AND the Stage Output
    /// carried at least one well-formed non-blocking follow-up. #87
    /// consumes this from durable Workpad state to drive GitHub
    /// follow-up issue creation + dependency linking. Default empty
    /// + skip-if-empty keeps merged-#71-#77 Workpad bodies byte-stable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub non_blocking_follow_ups: Vec<crate::follow_up_validation::NonBlockingFollowUpEvidence>,
```

Verify by READING the file BEFORE editing: every existing field (`job_id`, `attempt_id`, `issue_number`, `state`, `workflow_ref`, `workflow_hash`, `account`, `lane`, `stage`, `updated_at`, `last_heartbeat_at`, `blocked`) MUST remain byte-identical. The new field is INSERTED as the LAST struct field; nothing else is touched.

The `#[serde(default, skip_serializing_if = "Vec::is_empty")]` annotation mirrors the existing `last_heartbeat_at`'s `#[serde(default, skip_serializing_if = "Option::is_none")]` pattern — proven byte-stable for the empty case across the merged Phase-2a/2c Workpad bodies.

- [ ] **Step 4.4: Update the `claim()` helper in the workpad tests block — add ONLY the new field line (D-CR3 + D-CR2 site 10)**

Find the `fn claim()` test helper in `workpad.rs` (around line 453). It uses struct-literal init with 12 fields (matching the current `WorkpadClaim` definition, including `last_heartbeat_at`). DO NOT replace the function body — surgically INSERT ONE line `non_blocking_follow_ups: vec![],` at the end of the struct-literal init (right before the closing `}`). The existing 12 field assignments stay byte-identical. Example of the edit shape (do NOT replace verbatim — only ADD the new line at the bottom):

```rust
    fn claim() -> WorkpadClaim {
        WorkpadClaim {
            // ... all 12 existing fields stay byte-identical, including:
            // job_id, attempt_id, issue_number, state, workflow_ref,
            // workflow_hash, account, lane, stage, updated_at,
            // last_heartbeat_at, blocked
            // (read the file to confirm the exact existing values)
            non_blocking_follow_ups: vec![],  // ← THIS IS THE ONLY NEW LINE
        }
    }
```

The `vec![]` (empty Vec) default keeps the test's existing assertions unchanged — every test that previously rendered `claim()` and asserted on the body still sees a body with NO `non_blocking_follow_ups` key (because of `skip_serializing_if = "Vec::is_empty"`).

- [ ] **Step 4.4b: Update the remaining 12 `WorkpadClaim { ... }` struct-literal call sites (D-CR2)**

Per D-CR2, there are 13 total `WorkpadClaim { ... }` struct-literal sites across the master crate. Step 4.4 covered site 10 (`workpad.rs:454`). This step covers the OTHER 12. For each site below, READ the existing struct literal first, then ADD EXACTLY ONE LINE `non_blocking_follow_ups: vec![],` at the end of the field list (right before the closing `}` of the struct-literal init). NO other change to the file.

Sites to update (worktree-relative paths):

1. `crates/master/src/claim.rs:85` — `block_invalid_workflow` function's `WorkpadClaim { ... }` init.
2. `crates/master/src/claim.rs:159` — `claim_issue` function's `WorkpadClaim { ... }` init.
3. `crates/master/src/pending_attach.rs:941` — `sample_claim` test helper.
4. `crates/master/src/plan_gate.rs:489` — `write_workpad` function (the Plan-Gate-side site). NOTE: Task 4.9 also rewrites this function's signature; do the two edits in order — the new field addition first, the signature change second. Or combine them in Task 4.9. (Combined: see Task 4.9.)
5. `crates/master/src/plan_gate.rs:1475` — the second `write_workpad`-style site (for the Execute/Verify orchestrator path). ADD ONLY `non_blocking_follow_ups: vec![]` — DO NOT touch the function signature here.
6. `crates/master/src/pr_lifecycle.rs:401` — `write_pr_workpad` function.
7. `crates/master/src/reconcile_guard.rs:983` — `pr_opened_claim` test helper.
8. `crates/master/src/reconcile_guard.rs:1148` — inline struct-literal in a test.
9. `crates/master/src/restart_recovery.rs:414` — test helper struct-literal.
11. `crates/master/tests/dispatch_lifecycle.rs:1006` — inline struct-literal.
12. `crates/master/tests/pending_attach_lifecycle.rs:122` — `wpclaim` helper.
13. `crates/master/tests/recovery_smoke.rs:115` — `seed_claim` helper.
14. `crates/master/tests/restart_recovery_lifecycle.rs:48` — `wp_claim` helper.

For each site, the exact one-line patch is:

```rust
non_blocking_follow_ups: vec![],
```

After EVERY site is updated, run:

```bash
cargo build --workspace --release --locked
```

Expected: clean build, no errors. If a "missing field `non_blocking_follow_ups`" error appears, find the offending file by reading the error message and add the line. Re-run until clean. If MORE sites exist that the plan missed, ADD them to the list above and continue (the grep was point-in-time; future merged code could add a site — but verified empty as of origin/main 205f03b).

Commit checkpoint after this step is OK (a separate commit per the lesson-9 "plan==code adjudication" pattern is acceptable but not required — the slice's clean-build state is the gate).

- [ ] **Step 4.5: Surgically APPEND the count clause to the summary (D-CR4) — preserve the Workpad Liveness Exposure block byte-for-byte**

The current `render_workpad_body` at `crates/master/src/workpad.rs:124-205` is multi-section: it builds `summary` (12 lines), then `summary.replace('\n', " ")` (1 line — D4 fence-safety guard), then the 5-line Workpad Liveness Exposure block (`liveness`), then returns `format!("{WORKPAD_HEADING}\n\n{summary}\n\n{liveness}\n\n```json\n{json}\n```\n")` (1 line). DO NOT replace the function — surgically INSERT the count-clause logic AFTER the `summary.replace('\n', " ")` line (currently around line 156) and BEFORE the liveness block's `let last_heartbeat = ...` line.

Read the file first. The exact insertion point is right after this line (existing):

```rust
    let summary = summary.replace('\n', " ");
```

Insert the following block immediately after it:

```rust
    // (#86) When the gate proceeded AND non-blocking follow-ups were
    // recorded, append a single human-readable clause to the (already
    // flattened) summary. The clause is purely cosmetic — the
    // canonical JSON block (below, serialized via
    // `serde_json::to_string(c)`) carries the structured evidence
    // that #87 consumes. The clause contains no `\n` (a hyphen + space
    // + count + " non-blocking follow-up(s) recorded"), so the
    // existing D4 fence-safety guarantee is preserved.
    let summary = if c.state == WorkpadState::Planning && !c.non_blocking_follow_ups.is_empty() {
        let n = c.non_blocking_follow_ups.len();
        format!(
            "{summary} — {n} non-blocking follow-up{} recorded",
            if n == 1 { "" } else { "s" }
        )
    } else {
        summary
    };
```

The Workpad Liveness Exposure block (`let last_heartbeat = ... let running = ... let liveness = format!(...)`) and the final `format!("{WORKPAD_HEADING}\n\n{summary}\n\n{liveness}\n\n```json\n{json}\n```\n")` stay BYTE-IDENTICAL. Verify by `git diff crates/master/src/workpad.rs` after the edit — the only changes should be the new struct field + the inserted count-clause block, nothing else.

- [ ] **Step 4.6: Run the workpad tests**

```bash
cargo test --package overmind --lib workpad::tests
```

Expected: all 4 new tests pass + the pre-existing workpad tests still pass.

- [ ] **Step 4.7: Write the failing orchestration test (Plan Gate populates the field on Proceed)**

In `crates/master/src/plan_gate.rs` `#[cfg(test)] mod orchestration_tests` (around line 1188), append:

```rust
    #[tokio::test]
    async fn proceed_with_non_blocking_follow_up_records_carry_forward_evidence() {
        let fx = fixture().await;
        let mut o = injected(StageStatus::Success, None);
        // ONE valid non-blocking follow-up.
        o.follow_up_requests.push(crate::stage::FollowUpRequest {
            kind: crate::stage::FollowUpKind::NonBlocking,
            title: "clean up later".into(),
            body: "Free-form body.\nDepends-on: #42".into(),
            labels: vec!["tech-debt".into()],
            blocks_current_job: false,
        });
        let runner = FakeStageRunner::new(o);
        let g = run(&fx, &runner).await;
        assert_eq!(g, GateOutcome::Proceed);
        // The Workpad's canonical JSON block carries the structured
        // carry-forward evidence (one entry, with the dep hint parsed).
        let v = workpad_json(&fx).await;
        let arr = v["non_blocking_follow_ups"]
            .as_array()
            .expect("array present on Proceed-with-evidence");
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["title"], "clean up later");
        assert_eq!(arr[0]["labels"], serde_json::json!(["tech-debt"]));
        assert_eq!(arr[0]["depends_on"], serde_json::json!(["#42"]));
        // Workpad state is still planning (Proceed).
        assert_eq!(v["state"], "planning");
    }

    #[tokio::test]
    async fn proceed_with_no_follow_ups_omits_carry_forward_field() {
        // The skip_if_empty contract keeps the body byte-stable when
        // there are no non-blocking follow-ups.
        let fx = fixture().await;
        let runner = FakeStageRunner::new(injected(StageStatus::Success, None));
        let g = run(&fx, &runner).await;
        assert_eq!(g, GateOutcome::Proceed);
        let v = workpad_json(&fx).await;
        assert!(
            v.get("non_blocking_follow_ups").is_none(),
            "key omitted when empty: {v}"
        );
    }

    #[tokio::test]
    async fn proceed_with_mixed_follow_ups_records_only_non_blocking() {
        // A blocking follow-up triggers Rule 2 → Blocked, not Proceed,
        // so this test forces Proceed by sending TWO non-blocking
        // entries and verifies BOTH carry forward, in source order.
        let fx = fixture().await;
        let mut o = injected(StageStatus::Success, None);
        o.follow_up_requests.push(crate::stage::FollowUpRequest {
            kind: crate::stage::FollowUpKind::NonBlocking,
            title: "first".into(),
            body: "body1".into(),
            labels: vec![],
            blocks_current_job: false,
        });
        o.follow_up_requests.push(crate::stage::FollowUpRequest {
            kind: crate::stage::FollowUpKind::NonBlocking,
            title: "second".into(),
            body: "body2\nDepends-on: owner/repo#9".into(),
            labels: vec!["nb".into()],
            blocks_current_job: false,
        });
        let runner = FakeStageRunner::new(o);
        let g = run(&fx, &runner).await;
        assert_eq!(g, GateOutcome::Proceed);
        let v = workpad_json(&fx).await;
        let arr = v["non_blocking_follow_ups"].as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["title"], "first");
        assert_eq!(arr[1]["title"], "second");
        assert_eq!(arr[1]["depends_on"], serde_json::json!(["owner/repo#9"]));
    }

    #[tokio::test]
    async fn malformed_follow_up_yields_invalid_follow_up_request_failure_with_typed_sub_reason() {
        // The orchestrator's offending-message synthesizer rebuilds the
        // typed sub-reason (because the pure gate returns one closed
        // code). The Workpad's `reason` is the gate code, and the
        // `offending` text carries the sub-reason wire string + index.
        let fx = fixture().await;
        let mut o = injected(StageStatus::Success, None);
        o.follow_up_requests.push(crate::stage::FollowUpRequest {
            kind: crate::stage::FollowUpKind::NonBlocking,
            title: "ok".into(),
            body: "ok body".into(),
            labels: vec!["-bad".into()],
            blocks_current_job: false,
        });
        let runner = FakeStageRunner::new(o);
        let g = run(&fx, &runner).await;
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidFollowUpRequest));
        let v = workpad_json(&fx).await;
        assert_eq!(v["state"], "failed");
        assert_eq!(v["reason"], "invalid_follow_up_request");
        // The typed sub-reason wire string is in `offending`.
        let off = v["offending"].as_str().expect("offending present");
        assert!(off.contains("unsafe_label"), "offending names sub-reason: {off}");
        assert!(
            off.contains("follow_up_requests[0]"),
            "offending names the index: {off}"
        );
    }
```

- [ ] **Step 4.8: Run the orchestration tests to verify they fail (Plan Gate doesn't populate the field yet)**

Expected: the four new tests fail with assertion errors (the field is empty / absent).

- [ ] **Step 4.9: Thread the carry-forward population through `run_plan_stage` → `write_workpad` (D-IMP9 — collapse triple call to one)**

The `write_workpad` helper currently takes `state`/`stage`/`reason`. Extend it to ALSO accept the carry-forward Vec. ALSO: per D-IMP9, compute `validate_all_follow_up_requests` ONCE per stage and reuse the result for both the offending message synthesis AND the carry-forward Vec — instead of calling it three times.

In `crates/master/src/plan_gate.rs`:

(a) Replace the existing `write_workpad` signature (around line 482) — its `WorkpadClaim` build needs ONE new field passed in (this is D-CR2 site 4):

```rust
/// Render + write the Workpad for `state`/`stage`, carrying the reason
/// code (and human action) when the outcome is not a clean proceed,
/// and the (#86) non-blocking follow-up carry-forward evidence when
/// the gate proceeded with a non-empty validated set.
async fn write_workpad(
    store: &dyn WorkpadStore,
    job: &crate::state::JobRow,
    state: WorkpadState,
    stage: &str,
    reason: Option<(&str, String, String)>,
    non_blocking_follow_ups: Vec<
        crate::follow_up_validation::NonBlockingFollowUpEvidence,
    >,
) -> Result<()> {
    let claim = WorkpadClaim {
        // ... ALL EXISTING FIELDS stay byte-identical, including
        // last_heartbeat_at: job.last_heartbeat_at.clone()
        // (read the current write_workpad's WorkpadClaim init to confirm
        // every field — every existing field passes through unchanged).
        // The NEW additive lines at the bottom of the struct-literal init
        // are:
        non_blocking_follow_ups,
        // ... rest of the existing fields (e.g., the blocked: reason.map(...) line)
    };
    // EVERYTHING ELSE in the function (body rendering, debug_assert,
    // upsert_workpad call) stays byte-identical.
}
```

CRITICAL: read the existing `write_workpad` first. Its `WorkpadClaim` literal has these 12 fields TODAY (per file inspection): `job_id`, `attempt_id`, `issue_number`, `state`, `workflow_ref`, `workflow_hash`, `account`, `lane`, `stage`, `updated_at`, `last_heartbeat_at` (from `job.last_heartbeat_at.clone()`), `blocked` (the `reason.map(...)` expression). ADD `non_blocking_follow_ups: non_blocking_follow_ups,` (or just `non_blocking_follow_ups,` using field-init shorthand) at the end. Do NOT remove or rename any existing field.

(b) Update the TWO call sites in `run_plan_stage`:

The first call (step 3 — initial `Planning` transition) passes `vec![]`:

```rust
    // 3. Transition to planning (the stage is about to run).
    state
        .set_job_state(&job.job_id, "planning", "plan", &now())
        .await
        .context("advancing job to planning")?;
    write_workpad(store, &job, WorkpadState::Planning, "plan", None, vec![]).await?;
```

The second call (step 5 — outcome write) computes `validate_all_follow_up_requests` ONCE, then pattern-matches:

```rust
    // 5. The gate decides — purely on status + Reason Code + the
    //    blocking-follow-up override (never the provider).
    let outcome = gate_plan(&output);
    let (wp_state, job_state) = match outcome {
        GateOutcome::Proceed => (WorkpadState::Planning, "planning"),
        GateOutcome::Pending(_) => (WorkpadState::Pending, "pending"),
        GateOutcome::Blocked(_) => (WorkpadState::Blocked, "blocked"),
        GateOutcome::Failed(_) => (WorkpadState::Failed, "failed"),
    };
    state
        .set_job_state(&job.job_id, job_state, "plan", &now())
        .await
        .with_context(|| format!("transitioning job to {job_state}"))?;
    // (#86 / D-IMP9) Compute the validator's result ONCE and reuse it
    // for both the offending-message synthesis AND the carry-forward
    // Vec. The pure gate already ran its own `is_err()` check; this
    // second call returns either the same `Err((idx, rej))` (the gate
    // returned `Failed(InvalidFollowUpRequest)`) or `Ok(non_blocking)`
    // (the gate returned anything else; the Ok branch's Vec is the
    // carry-forward evidence for the Proceed case, empty Vec otherwise).
    let follow_up_validation = crate::follow_up_validation::validate_all_follow_up_requests(
        &output.follow_up_requests,
    );
    // `offending` carries the real diagnostic — the runner's
    // `error.message` (which includes the fallback sentinel hint when
    // the artifact was absent/unparseable), NOT the opaque summary.
    // When the outcome is Failed(InvalidFollowUpRequest), the
    // validation sub-reason is surfaced (the pure gate doesn't carry
    // it) and prefixed onto the offending text so operators see the
    // specific contract violation in the Workpad.
    let reason = outcome.reason().map(|code| {
        let mut offending = output
            .error
            .as_ref()
            .map(|e| e.message.clone())
            .unwrap_or_else(|| output.summary.clone());
        if outcome == GateOutcome::Failed(ReasonCode::InvalidFollowUpRequest) {
            if let Err((idx, rej)) = &follow_up_validation {
                offending = format!(
                    "follow_up_requests[{idx}] invalid ({}): {offending}",
                    rej.as_str()
                );
            }
        }
        (code, offending, human_action(&outcome))
    });
    // (#86) Carry-forward evidence — populated ONLY on Proceed. On any
    // non-Proceed outcome the carry-forward is empty (the typed reason
    // already drives operator action).
    let non_blocking = match (outcome, &follow_up_validation) {
        (GateOutcome::Proceed, Ok(v)) => v.clone(),
        _ => Vec::new(),
    };
    write_workpad(store, &job, wp_state, "plan", reason, non_blocking).await?;

    Ok(outcome)
}
```

The `follow_up_validation` result is computed ONCE per stage execution (single call, single allocation for the Ok-Vec or the Err tuple); both the offending synthesis (which only fires when the gate returned `Failed(InvalidFollowUpRequest)` AND the validation result was `Err`) AND the carry-forward (which only fires when the gate returned `Proceed` AND the validation result was `Ok`) read from the same value.

- [ ] **Step 4.10: Run all plan_gate + workpad tests to verify everything is green**

```bash
cargo build --workspace --release --locked
cargo test --package overmind --lib plan_gate::
cargo test --package overmind --lib workpad::
cargo test --package overmind --lib follow_up_validation::
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

Expected: all green.

- [ ] **Step 4.11: Commit**

```bash
git add crates/master/src/workpad.rs crates/master/src/plan_gate.rs
git commit -m "Issue 86: workpad — non_blocking_follow_ups carry-forward (#serde skip_if_empty); Plan Gate threads evidence on Proceed"
```

---

## Task 5: CONTEXT.md term + docs guard

**Files:**
- Modify: `CONTEXT.md` — add the new "Follow-up Request Validation" term in house style, positioned between "Non-Blocking Follow-up" and "Duplicate-Dispatch Guard".
- Modify: `crates/master/tests/docs.rs` — add a new `context_defines_follow_up_request_validation_after_non_blocking_follow_up` docs guard test that mirrors the existing pattern.

**Goal:** Lock the new term into the glossary + add a docs guard so a future refactor cannot accidentally drop it.

- [ ] **Step 5.1: Read the existing docs-guard pattern**

Open `crates/master/tests/docs.rs` and inspect the last existing guard (`context_defines_recovery_smoke_after_workpad_pending_attach_guide`, around line 180). The pattern:

```rust
#[test]
fn context_defines_recovery_smoke_after_workpad_pending_attach_guide() {
    let s = std::fs::read_to_string("../../CONTEXT.md")
        .expect("CONTEXT.md must be readable from the master test cwd");
    let recovery_smoke = s
        .find("**Recovery Smoke**:")
        .expect("CONTEXT.md must define 'Recovery Smoke'");
    let prior = s
        .find("**Workpad Pending-Attach Guide**:")
        .expect("CONTEXT.md must define 'Workpad Pending-Attach Guide' (the term Recovery Smoke ordering depends on)");
    assert!(
        recovery_smoke > prior,
        "'Recovery Smoke' must appear AFTER 'Workpad Pending-Attach Guide' in CONTEXT.md (recovery_smoke offset={recovery_smoke}, prior offset={prior})"
    );
    // The term carries the `_Avoid_:` clause in the established house style.
    let term_section = &s[recovery_smoke..];
    let avoid_line_offset = term_section.find("_Avoid_:").expect(
        "Recovery Smoke term must include an `_Avoid_:` clause in the glossary house style",
    );
    assert!(
        avoid_line_offset < 2000,
        "Recovery Smoke `_Avoid_:` clause should appear within ~2000 chars (was {avoid_line_offset})"
    );
}
```

- [ ] **Step 5.2: Write the failing docs guard test FIRST (Test-Driven Doc)**

Append to `crates/master/tests/docs.rs`:

```rust
#[test]
fn context_defines_follow_up_request_validation_after_non_blocking_follow_up() {
    let s = std::fs::read_to_string("../../CONTEXT.md")
        .expect("CONTEXT.md must be readable from the master test cwd");
    let fuv = s
        .find("**Follow-up Request Validation**:")
        .expect("CONTEXT.md must define 'Follow-up Request Validation'");
    let prior = s
        .find("**Non-Blocking Follow-up**:")
        .expect("CONTEXT.md must define 'Non-Blocking Follow-up' (the term Follow-up Request Validation ordering depends on)");
    assert!(
        fuv > prior,
        "'Follow-up Request Validation' must appear AFTER 'Non-Blocking Follow-up' in CONTEXT.md (fuv offset={fuv}, prior offset={prior})"
    );
    // House style: `_Avoid_:` clause must follow the term in the same
    // paragraph. The term is dense (validator + closed enum + carry-forward
    // + cross-references) and legitimately runs longer than the more
    // compact merged terms — the bound is "in the same paragraph",
    // verified by `_Avoid_:` appearing before the next bold term `**`.
    // 3500 is a comfortable ceiling. (Adjudication: plan's original
    // 2000-char bound contradicted the plan's own term text — the term
    // anchors are all present; the bound was housekeeping.)
    let term_section = &s[fuv..];
    let avoid_offset = term_section.find("_Avoid_:").expect(
        "Follow-up Request Validation term must include an `_Avoid_:` clause in the house style",
    );
    assert!(
        avoid_offset < 3500,
        "_Avoid_: clause should appear within ~3500 chars of the term start (was {avoid_offset})"
    );
    // The term body must mention the typed code + the seam to #87.
    let term_body = &term_section[..avoid_offset];
    assert!(
        term_body.contains("invalid_follow_up_request"),
        "term body must name the typed ReasonCode wire string"
    );
    assert!(
        term_body.contains("FollowUpRejection"),
        "term body must name the typed sub-reason enum (FollowUpRejection)"
    );
    assert!(
        term_body.contains("non_blocking_follow_ups") || term_body.contains("carry"),
        "term body must describe the carry-forward seam"
    );
    // D-IMP6 cross-reference: the term must mention the existing
    // pr_lifecycle prior art (the defensive PR-time blocker check) so
    // the relationship between the new validator and the merged
    // `has_blocking_follow_up` is documented.
    assert!(
        term_body.contains("pr_lifecycle"),
        "term body must cross-reference pr_lifecycle (D-IMP6 cross-link)"
    );
}
```

- [ ] **Step 5.3: Run the docs guard to verify it fails (term not in CONTEXT.md yet)**

```bash
cargo test --package overmind --test docs context_defines_follow_up_request_validation
```

Expected: `CONTEXT.md must define 'Follow-up Request Validation'`.

- [ ] **Step 5.4: Add the new CONTEXT.md term**

In `CONTEXT.md`, find the `**Non-Blocking Follow-up**:` term (around line 148). After its `_Avoid_:` line and a blank line, INSERT the new term BEFORE `**Duplicate-Dispatch Guard**:`. The exact text to add:

```markdown
**Follow-up Request Validation**:
The Phase-2 / Slice-4.1 (Issue #86) master-owned semantic-validation seam (`crates/master/src/follow_up_validation.rs`, pure no-I/O) that layers contract enforcement over the schema-only `parse_stage_output` for every `FollowUpRequest` parsed off a **Stage Output**. The four ordered validators (title → body → labels → dependency hints, first-match-wins) reject empty-after-trim titles/bodies, labels outside the GitHub-safe allowlist `^[A-Za-z0-9][A-Za-z0-9._/-]{0,49}$`, and `Depends-on:`/`Blocked-by:` hint lines in the body whose values fail the `(owner/repo)?#\d+` ref regex — each rejection carries the typed closed `FollowUpRejection` sub-reason (`empty_title` / `empty_body` / `unsafe_label` / `malformed_dependency_hint` / `unknown_kind`) with the offending position (label index or `body` line index). The **Plan Gate** runs the validator INSIDE the `gate_plan` wrapper (NOT the shared `gate_stage` body, which is the `gate_execute`/`gate_verify` common path that stays unchanged) BEFORE delegating to `gate_stage` — so a malformed *blocking* follow-up is fail-closed-rejected: `gate_plan` returns `Failed(invalid_follow_up_request)` (the new failed-family **Reason Code**) and `run_plan_stage` re-derives the typed sub-reason into `BlockedInfo.offending` (`follow_up_requests[i] invalid (sub_reason): ...`) so operators see the specific contract violation in the **Overmind Workpad**. On a clean validation + `Proceed`, every non-blocking entry (`kind == NonBlocking` AND `blocks_current_job == false`) is recorded on `WorkpadClaim.non_blocking_follow_ups` (`Vec<NonBlockingFollowUpEvidence { title, labels, depends_on }>`, default empty + `skip_serializing_if = "Vec::is_empty"` for byte-stable older bodies) — the durable carry-forward seam #87 reads to drive GitHub follow-up issue creation + dependency linking. Complements the merged `pr_lifecycle::has_blocking_follow_up` (the defensive PR-time blocker check on Execute/Verify stage outputs) — the two are complementary not competing, and consolidation is deferred to #87. The validator is library-public (`pub mod follow_up_validation` in `lib.rs`) so the **Verify Gate** (`gate_verify` / `run_verify_stage` in `plan_gate.rs`) and **PR Lifecycle** (`pr_lifecycle.rs`) can adopt the same contract in a future slice; #86 wires only the Plan Gate to keep the additive blast radius minimal. It does NOT create GitHub follow-up issues, does NOT mutate the durable jobs table, and does NOT bump the schema-version migration.
_Avoid_: follow-up parser, follow-up linter, follow-up gate, follow-up classifier

```

- [ ] **Step 5.5: Run the docs guard test to verify it passes**

```bash
cargo test --package overmind --test docs context_defines_follow_up_request_validation
```

Expected: 1 passed.

- [ ] **Step 5.6: Run the complete docs test suite to ensure no regression on the existing guards**

```bash
cargo test --package overmind --test docs
```

Expected: 6 docs guards pass (the 5 pre-existing + the new one).

- [ ] **Step 5.7: Commit**

```bash
git add CONTEXT.md crates/master/tests/docs.rs
git commit -m "Issue 86: docs — CONTEXT.md Follow-up Request Validation term + docs guard"
```

---

## Task 6: Acceptance integration test — `crates/master/tests/follow_up_request_validation.rs`

**Files:**
- Create: `crates/master/tests/follow_up_request_validation.rs` — full AC coverage end-to-end through `run_plan_stage`.

**Goal:** Walk the full AC matrix (valid blocking → Blocked; valid non-blocking → Proceed with carry-forward; empty title/body → Failed; unsafe label → Failed; malformed dep hint → Failed; multiple non-blocking → both carried forward) in a single integration-test file that drives the real `run_plan_stage` with `FakeStageRunner` + `FakeWorkpadStore` + a real `StateStore`. This is the AC6 deliverable + the canonical reference test for #87.

- [ ] **Step 6.1: Inspect the existing integration test surface for the fixture pattern**

`crates/master/tests/` already holds many integration tests (recovery_smoke.rs, dispatch_lifecycle.rs, handoff_lifecycle.rs, …). The pattern is:
1. Use `overmind::*` to access the public API (matches the merged Phase-2c pattern).
2. Use `tokio::test` for async.
3. Build a `StateStore` from `sqlite://<tempfile>`, a `FakeWorkpadStore`, a `FakeStageRunner`, and a temporary repo dir with `OVERMIND_WORKFLOW.md`.
4. Drive `run_plan_stage` with realistic inputs.

The orchestration tests inside `plan_gate.rs` (the `mod orchestration_tests` block) already use this exact pattern — replicate it for an EXTERNAL integration test file (which forces `pub`-visibility of every dependency, exercising the public API the same way #87 will).

- [ ] **Step 6.2: Write the integration test file (with `InjectedRunner` inline stub — D-IMP10)**

Per D-IMP10, `FakeStageRunner` is `#[cfg(test)]`-gated within `plan_gate.rs` and is NOT visible to integration tests. Define an inline `InjectedRunner` and use it everywhere. DO NOT import `FakeStageRunner` (the import will fail with "cannot find function").

Create `crates/master/tests/follow_up_request_validation.rs`:

```rust
//! Acceptance integration tests for Issue #86 — the Follow-up Request
//! Stage Output Contract. Walks the full AC matrix end-to-end through
//! `overmind::plan_gate::run_plan_stage`, using an inline InjectedRunner
//! (FakeStageRunner is #[cfg(test)]-gated in the master crate and
//! invisible to integration tests). This file exercises the PUBLIC API
//! surface that #87 will consume.

use anyhow::Result;
use async_trait::async_trait;
use overmind::plan_gate::{run_plan_stage, GateOutcome, StageRunner};
use overmind::stage::{FollowUpKind, FollowUpRequest, ReasonCode, StageId, StageOutput, StageStatus};
use overmind::state::{JobRow, StateStore};
use overmind::workflow::RenderedStage;
use overmind::workpad::{extract_json_block, FakeWorkpadStore, WorkpadStore};
use std::io::Write;

struct InjectedRunner(StageOutput);

#[async_trait]
impl StageRunner for InjectedRunner {
    async fn run_stage(&self, _stage_id: &str, _stage: &RenderedStage) -> Result<StageOutput> {
        Ok(self.0.clone())
    }
}

const VALID_WF: &str = "---\nversion: 1\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: claude\n    prompt_template: \"do {{ issue_number }}\"\n  - id: verify\n    runner: shell\n    command: \"cargo test --workspace\"\n---\n# docs\n";

struct Fx {
    _dir: tempfile::TempDir,
    repo_path: std::path::PathBuf,
    store: FakeWorkpadStore,
    state: StateStore,
}

async fn fixture() -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let repo_path = dir.path().to_path_buf();
    let mut f = std::fs::File::create(repo_path.join("OVERMIND_WORKFLOW.md")).unwrap();
    f.write_all(VALID_WF.as_bytes()).unwrap();
    let url = format!("sqlite://{}", repo_path.join("state.db").display());
    let state = StateStore::open(&url).await.unwrap();
    let row = JobRow {
        job_id: "job-86".into(),
        attempt_id: "job-86-1".into(),
        issue_number: 86,
        state: "claimed".into(),
        workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
        workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
            .into(),
        account: "acct-1".into(),
        lane: "lane-0".into(),
        stage: "plan".into(),
        workpad_comment_id: "1001".into(),
        created_at: "2026-05-25T00:00:00Z".into(),
        updated_at: "2026-05-25T00:00:00Z".into(),
        worktree_path: None,
        container_id: None,
        stage_output_path: None,
        branch_name: None,
        pr_number: None,
        pr_url: None,
        last_heartbeat_at: None,
    };
    state.claim_job(&row).await.unwrap();
    let store = FakeWorkpadStore::new();
    store
        .create(86, "## Overmind Workpad\nclaimed")
        .await
        .unwrap();
    Fx {
        _dir: dir,
        repo_path,
        store,
        state,
    }
}

fn injected_with_follow_ups(follow_ups: Vec<FollowUpRequest>) -> StageOutput {
    StageOutput {
        stage: StageId::Plan,
        status: StageStatus::Success,
        summary: "s".into(),
        evidence: vec![],
        next_action: "n".into(),
        follow_up_requests: follow_ups,
        workpad_update: serde_json::json!({}),
        error: None,
    }
}

async fn run(fx: &Fx, runner: &dyn StageRunner) -> GateOutcome {
    run_plan_stage(
        86,
        &fx.repo_path,
        "Ciscodefran/overmind",
        "main",
        runner,
        &fx.store,
        &fx.state,
    )
    .await
    .expect("infra ok")
}

async fn workpad_json(fx: &Fx) -> serde_json::Value {
    let wp = fx.store.find(86).await.unwrap().expect("workpad");
    serde_json::from_str(&extract_json_block(&wp.body).unwrap()).unwrap()
}

#[tokio::test]
async fn ac1_well_formed_blocking_follow_up_blocks_parent_without_github_issue() {
    let fx = fixture().await;
    let out = injected_with_follow_ups(vec![FollowUpRequest {
        kind: FollowUpKind::Blocking,
        title: "ship #99 first".to_string(),
        body: "Required dependency.\nDepends-on: #99".to_string(),
        labels: vec!["dependency".to_string()],
        blocks_current_job: true,
    }]);
    let runner = InjectedRunner(out);
    let g = run(&fx, &runner).await;
    assert_eq!(
        g,
        GateOutcome::Blocked(ReasonCode::BlockingDependencyUnresolved)
    );
    let v = workpad_json(&fx).await;
    assert_eq!(v["state"], "blocked");
    assert_eq!(v["reason"], "blocking_dependency_unresolved");
    // (AC5) No GitHub follow-up issue created. The Workpad does not
    // carry an issue-number reference for the follow-up (that field is
    // #87's deliverable, not present here). The only side effect is
    // the typed `blocked`/`blocking_dependency_unresolved` state.
    assert!(
        v.get("follow_up_issue_number").is_none(),
        "no follow-up issue created: {v}"
    );
}

#[tokio::test]
async fn ac1_well_formed_non_blocking_follow_up_proceeds_and_is_carried_forward() {
    let fx = fixture().await;
    let out = injected_with_follow_ups(vec![FollowUpRequest {
        kind: FollowUpKind::NonBlocking,
        title: "clean up later".to_string(),
        body: "Free-form non-blocking body.\nDepends-on: #42, owner/repo#7".to_string(),
        labels: vec!["tech-debt".to_string()],
        blocks_current_job: false,
    }]);
    let runner = InjectedRunner(out);
    let g = run(&fx, &runner).await;
    assert_eq!(g, GateOutcome::Proceed);
    let v = workpad_json(&fx).await;
    assert_eq!(v["state"], "planning");
    let arr = v["non_blocking_follow_ups"].as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["title"], "clean up later");
    assert_eq!(arr[0]["labels"], serde_json::json!(["tech-debt"]));
    assert_eq!(
        arr[0]["depends_on"],
        serde_json::json!(["#42", "owner/repo#7"])
    );
}

#[tokio::test]
async fn ac2_empty_title_rejected_with_typed_sub_reason_in_offending() {
    let fx = fixture().await;
    let out = injected_with_follow_ups(vec![FollowUpRequest {
        kind: FollowUpKind::NonBlocking,
        title: "  ".to_string(),
        body: "fine".to_string(),
        labels: vec![],
        blocks_current_job: false,
    }]);
    let runner = InjectedRunner(out);
    let g = run(&fx, &runner).await;
    assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidFollowUpRequest));
    let v = workpad_json(&fx).await;
    assert_eq!(v["reason"], "invalid_follow_up_request");
    let off = v["offending"].as_str().unwrap();
    assert!(off.contains("empty_title"), "typed sub-reason: {off}");
}

#[tokio::test]
async fn ac2_empty_body_rejected_with_typed_sub_reason() {
    let fx = fixture().await;
    let out = injected_with_follow_ups(vec![FollowUpRequest {
        kind: FollowUpKind::NonBlocking,
        title: "ok".to_string(),
        body: "   ".to_string(),
        labels: vec![],
        blocks_current_job: false,
    }]);
    let runner = InjectedRunner(out);
    let g = run(&fx, &runner).await;
    assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidFollowUpRequest));
    let v = workpad_json(&fx).await;
    let off = v["offending"].as_str().unwrap();
    assert!(off.contains("empty_body"), "typed sub-reason: {off}");
}

#[tokio::test]
async fn ac2_unsafe_label_rejected_with_typed_sub_reason() {
    let fx = fixture().await;
    let out = injected_with_follow_ups(vec![FollowUpRequest {
        kind: FollowUpKind::NonBlocking,
        title: "ok".to_string(),
        body: "ok".to_string(),
        labels: vec!["good".to_string(), "bad,csv".to_string()],
        blocks_current_job: false,
    }]);
    let runner = InjectedRunner(out);
    let g = run(&fx, &runner).await;
    assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidFollowUpRequest));
    let v = workpad_json(&fx).await;
    let off = v["offending"].as_str().unwrap();
    assert!(off.contains("unsafe_label"), "typed sub-reason: {off}");
    assert!(off.contains("[0]"), "names the offending follow-up index: {off}");
}

#[tokio::test]
async fn ac2_malformed_dependency_hint_rejected_with_typed_sub_reason() {
    let fx = fixture().await;
    let out = injected_with_follow_ups(vec![FollowUpRequest {
        kind: FollowUpKind::NonBlocking,
        title: "ok".to_string(),
        body: "Some context.\nDepends-on: #foo".to_string(),
        labels: vec![],
        blocks_current_job: false,
    }]);
    let runner = InjectedRunner(out);
    let g = run(&fx, &runner).await;
    assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidFollowUpRequest));
    let v = workpad_json(&fx).await;
    let off = v["offending"].as_str().unwrap();
    assert!(
        off.contains("malformed_dependency_hint"),
        "typed sub-reason: {off}"
    );
}

#[tokio::test]
async fn ac3_blocking_follow_up_drives_parent_blocked_without_github_call() {
    let fx = fixture().await;
    let out = injected_with_follow_ups(vec![FollowUpRequest {
        kind: FollowUpKind::Blocking,
        title: "blocker".to_string(),
        body: "free-form body".to_string(),
        labels: vec![],
        blocks_current_job: true,
    }]);
    let runner = InjectedRunner(out);
    let g = run(&fx, &runner).await;
    assert_eq!(
        g,
        GateOutcome::Blocked(ReasonCode::BlockingDependencyUnresolved)
    );
    let v = workpad_json(&fx).await;
    assert_eq!(v["state"], "blocked");
    // FakeWorkpadStore counts comments — the single Workpad has been
    // updated, but no NEW comment was created (creation is the seam #87
    // would extend; here we assert it stays at exactly 1).
    assert_eq!(
        fx.store.comment_count(86),
        1,
        "exactly one Workpad, no follow-up GitHub issue side-effect"
    );
}

#[tokio::test]
async fn ac4_non_blocking_carry_forward_does_not_change_parent_state() {
    let fx = fixture().await;
    let out = injected_with_follow_ups(vec![FollowUpRequest {
        kind: FollowUpKind::NonBlocking,
        title: "log later".to_string(),
        body: "free-form body".to_string(),
        labels: vec!["nb".to_string()],
        blocks_current_job: false,
    }]);
    let runner = InjectedRunner(out);
    let g = run(&fx, &runner).await;
    assert_eq!(g, GateOutcome::Proceed);
    let row = fx.state.find_job_by_issue(86).await.unwrap().unwrap();
    assert_eq!(row.state, "planning");
    let v = workpad_json(&fx).await;
    assert_eq!(v["state"], "planning");
    let arr = v["non_blocking_follow_ups"].as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["title"], "log later");
}

#[tokio::test]
async fn ac6_multiple_non_blocking_follow_ups_are_all_carried_forward_in_order() {
    let fx = fixture().await;
    let out = injected_with_follow_ups(vec![
        FollowUpRequest {
            kind: FollowUpKind::NonBlocking,
            title: "first".to_string(),
            body: "body1".to_string(),
            labels: vec![],
            blocks_current_job: false,
        },
        FollowUpRequest {
            kind: FollowUpKind::NonBlocking,
            title: "second".to_string(),
            body: "body2\nblocked-by: #42".to_string(),
            labels: vec!["nb".to_string()],
            blocks_current_job: false,
        },
        FollowUpRequest {
            kind: FollowUpKind::NonBlocking,
            title: "third".to_string(),
            body: "body3\nDepends-on: owner/repo#7".to_string(),
            labels: vec![],
            blocks_current_job: false,
        },
    ]);
    let runner = InjectedRunner(out);
    let g = run(&fx, &runner).await;
    assert_eq!(g, GateOutcome::Proceed);
    let v = workpad_json(&fx).await;
    let arr = v["non_blocking_follow_ups"].as_array().unwrap();
    assert_eq!(arr.len(), 3);
    assert_eq!(arr[0]["title"], "first");
    assert_eq!(arr[1]["title"], "second");
    assert_eq!(arr[1]["depends_on"], serde_json::json!(["#42"]));
    assert_eq!(arr[2]["title"], "third");
    assert_eq!(arr[2]["depends_on"], serde_json::json!(["owner/repo#7"]));
}
```

- [ ] **Step 6.3: Sanity-check the build and public-API access**

The InjectedRunner stub above is the primary path (per D-IMP10). Verify the build compiles:

```bash
cargo build --tests --package overmind 2>&1 | tail -20
```

If the build fails with "trait `StageRunner` not in scope" or "function `run_plan_stage` is private", inspect the error — `StageRunner`, `run_plan_stage`, `GateOutcome`, `WorkpadStore`, `extract_json_block`, `FakeWorkpadStore`, `StateStore`, `JobRow`, `RenderedStage` are ALL `pub` per the controller's pre-execution verification (D-IMP10). If a build error indicates any of these is unexpectedly private, halt and report — this would be a regression in the public API surface that violates D-IMP10's verification.

`async_trait::async_trait` is a workspace dep (already pinned in `crates/master/Cargo.toml`); the import compiles. If the build complains about `async_trait` not being a dev-dep visible to integration tests, the workspace exposes it via `[dependencies]` so it's available — no Cargo.toml change needed.

The historical co-located orchestration tests in `plan_gate.rs` use `FakeStageRunner` (a private `#[cfg(test)]` type) because they share the crate's test build. This external integration test uses the equivalent inline stub. **The contract being tested is identical — the gate decision and the Workpad shape — only the test plumbing differs.**

- [ ] **Step 6.4: Run the integration test file**

```bash
cargo test --package overmind --test follow_up_request_validation
```

Expected: 9 tests pass.

- [ ] **Step 6.5: Run the full workspace test suite to confirm no regression**

```bash
cargo test --workspace --locked 2>&1 | grep "test result:" | awk '{p+=$4; f+=$6; i+=$8} END {print "total: passed=" p " failed=" f " ignored=" i}'
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

Expected:
- Total: passed ≥ 820, failed = 0, ignored = 1.
- Clippy: clean.
- Fmt: clean.

- [ ] **Step 6.6: Commit**

```bash
git add crates/master/tests/follow_up_request_validation.rs
git commit -m "Issue 86: acceptance — follow_up_request_validation.rs (full AC matrix end-to-end through run_plan_stage)"
```

---

## Self-Review

**1. Spec coverage check:** the issue AC list maps to tasks as follows:
- AC1 (accepts well-formed blocking and non-blocking) → Task 2 (validators) + Task 6 (ac1_well_formed_blocking_follow_up_blocks_parent_without_github_issue + ac1_well_formed_non_blocking_follow_up_proceeds_and_is_carried_forward).
- AC2 (rejects unknown kinds/missing title-body/unsafe labels/malformed dep hints with typed reason) → Task 1 (FollowUpRejection enum), Task 2 (each validator + first-match-wins), Task 3 (gate-level InvalidFollowUpRequest variant), Task 6 (ac2 × 4 tests).
- AC3 (blocking drives parent to blocked/pending without GitHub creation) → Task 3 (gate Rule 2 unchanged on well-formed blocker), Task 6 (ac3_blocking_follow_up_drives_parent_blocked_without_github_call asserts comment_count stays at 1).
- AC4 (non-blocking carry-forward without stopping parent) → Task 4 (WorkpadClaim field + render_workpad_body summary clause), Task 6 (ac4_non_blocking_carry_forward_does_not_change_parent_state).
- AC5 (no agent-created GitHub issues; out of scope) → No GitHub I/O introduced anywhere in this slice; Task 6's ac1/ac3 explicitly assert `comment_count == 1` and no follow-up issue number field.
- AC6 (tests cover the matrix) → Task 6 (9 integration tests across all four shapes).

**2. Placeholder scan:** searched the plan for "TBD", "TODO", "implement later", "add appropriate", "similar to Task N", "fill in" — none present. Each step carries the actual code to write.

**3. Type consistency:** `validate_follow_up_request` (Task 2) returns `Result<NonBlockingFollowUpEvidence, FollowUpRejection>`; `validate_all_follow_up_requests` returns `Result<Vec<NonBlockingFollowUpEvidence>, (usize, FollowUpRejection)>`. Task 3 calls `validate_all_follow_up_requests(...).is_err()` (correct return shape). Task 4 calls `validate_all_follow_up_requests(...).unwrap_or_default()` (correct: `Vec<NonBlockingFollowUpEvidence>` is the success type). `WorkpadClaim.non_blocking_follow_ups` type matches the validator's success type. `ReasonCode::InvalidFollowUpRequest.as_str() == "invalid_follow_up_request"` (the wire string consistently used in test assertions). `FollowUpRejection::as_str()` returns `&'static str` snake_case discriminant — used in the `format!("follow_up_requests[{idx}] invalid ({}): ...", rej.as_str())` line in Task 3.9 and asserted in Task 6's `assert!(off.contains("empty_title"))` style tests. Consistent.

**4. Adversarial review readiness:** the plan deliberately includes ONE merged-#71-#77 freeze (state.rs/reconciliation.rs/...) and ONE structurally-additive WorkpadClaim field with `skip_serializing_if = "Vec::is_empty"` for backward compatibility. The Plan Gate's `Rule 1b` insertion is fail-closed (validation BEFORE blocking-override) so a malformed blocker is rejected (a deliberate choice — see D5 rationale; the alternative of "block-first, validate-the-rest" would silently accept malformed blocker payloads, which would defeat the contract). The adversarial pass should re-check: (i) whether any merged smoke test asserts the absence of the `non_blocking_follow_ups` key (the skip-if-empty default makes the body byte-stable on empty, so no merged assertion can be broken — but the adversarial pass should grep `merged tests for `non_blocking_follow_ups` to confirm); (ii) whether any merged caller of `WorkpadClaim` struct-literal-initializes it (which would break on the new required-default field — but `#[serde(default)]` only applies during deserialization, the Rust struct still needs the field at construction time, so EVERY struct-literal call site must add `non_blocking_follow_ups: vec![]` — that includes `write_workpad` in plan_gate.rs which Task 4 updates explicitly + the `claim()` test helper in workpad.rs which Task 4.4 updates; the adversarial pass must verify no THIRD construction site exists); (iii) whether `validate_all_follow_up_requests` running twice (once in the gate via `.is_err()`, once in `run_plan_stage` to rebuild the offending message + once more on Proceed to derive the carry-forward) is redundant — yes, the validator is pure and cheap, but a future refactor could combine the calls into a single pass returning both the rejection + the carry-forward; deferred as not in scope.

## Execution Handoff

Plan complete and saved to `docs/superpowers/plans/2026-05-25-issue-86-follow-up-request-stage-output-contract.md`.

Per `[[issue-86-91-workflow]]` autonomous pipeline: subagent-driven execution (per-task implementer + spec-compliance reviewer + code-quality reviewer; controller adjudication on contradictions; review proportionality applied). Adversarial plan review runs first (separate subagent), fixes are baked into a plan==code commit BEFORE Task 1 starts.
