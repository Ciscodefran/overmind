# Issue #90 — Phase 2 / Slice 4.3: Follow-up Dedup + Backlog-Pollution Guard Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task.

**Goal:** Layer content-based dedup + possible-duplicate hold on top of #87's master-owned follow-up issue creation so retries, repeated Stage Output reads, master restarts, and equivalent-but-not-identical follow-up requests do NOT spawn duplicate GitHub issues OR noisy backlog entries. The orchestrator becomes a 4-way classifier: Create (truly distinct) / Reuse (exact content match — same `content_key`) / Hold (title matches an existing created entry but body differs — operator-attention required) / SkipBySourceIndex (#87's existing idempotency net for crash recovery). The Workpad records each entry's disposition so operators see which follow-ups were created, reused, or held.

**Architecture:** Three additive changes. (1) Extend `CreatedFollowUp` (in `follow_up_issue_creation.rs`) with `content_key: String` (a `sha256(title_normalized || "\n" || body)[..16]` digest) and `title_normalized: String` (`title.trim().to_lowercase()`) — populated by the orchestrator at create time. The two new fields are `#[serde(default)]` for backward-compat with merged #87 Workpad bodies (which will load with empty values; the dedup classifier treats empty `content_key` as "uncategorized old entry — proceed as if no prior"). (2) Add new struct `HeldFollowUp` + a new `WorkpadClaim.held_follow_ups: Vec<HeldFollowUp>` field (additive, skip-if-empty). (3) Add pure classifier `classify_dedup_action(evidence: &FollowUpEvidence, prior_created: &[CreatedFollowUp], prior_held: &[HeldFollowUp]) -> DedupAction` returning a closed 4-variant enum. `run_create_follow_up_issues` is rewritten to consult the classifier and populate `created_follow_ups` OR `held_follow_ups` per the verdict. New CLI verb output mentions dedup verdicts. Workpad body gains `## Held Follow-Ups` section. CONTEXT.md term + docs guard.

**Tech Stack:** Rust 1.x workspace, `serde` + `serde_json`, `sha2` (already a workspace dep — used by `state.rs`/`workflow.rs` for the hash digests), `tokio`/`async-trait`/`anyhow`/`chrono`/`tempfile`. No new dependencies.

---

## Spec Reference

Issue #90 AC verbatim:
- AC1: Follow-up issue creation is idempotent across retries of the same stage output.
- AC2: The master can detect an already-created linked follow-up for the same parent/request before creating another issue.
- AC3: Similar or duplicate follow-up requests are held for operator attention instead of creating unbounded backlog noise.
- AC4: The Workpad shows whether a follow-up was created, reused, or held as a possible duplicate.
- AC5: The guard does not suppress clearly distinct follow-up requests from the same parent job.
- AC6: Tests cover retry idempotency, existing-link reuse, possible-duplicate hold, and distinct-request creation.

Parent: #43. Blocked by: #87 ✅ MERGED (commit `c7cbe95`).

## Scope Decisions

- **D1 — 4-way classifier with closed enum:** `DedupAction { Create, ReuseExisting { existing_index }, HoldAsPossibleDuplicate { similar_created_index }, SkipBySourceIndex { existing_index } }`. The orchestrator pattern-matches and updates the Workpad accordingly. `existing_index` / `similar_created_index` is an index into `created_follow_ups`.

- **D2 — Content key is `sha256(title_normalized || "\n" || body)[0..16] hex`:** lowercase + trimmed title, joined with `"\n"` then the literal body. SHA-256 → first 16 hex chars (8 bytes, 64 bits — collision odds vanishing for the scale of a single parent's follow-ups). The 16-char hex digest is the wire form; comparison is exact-string.

- **D3 — Title key is `title.trim().to_lowercase()`:** the SECONDARY dedup signal. When `content_key` differs but `title_normalized` matches, the orchestrator treats it as a possible-duplicate hold (AC3) rather than a fresh create. Rationale: agents often emit "Clean up the X" with slightly varied bodies on each stage; titles tend to be more stable than bodies.

- **D4 — Classifier precedence (first-match-wins):**
  1. `content_key` matches an existing `created_follow_ups[i].content_key` → `ReuseExisting { existing_index: i }` (AC2 — true exact dup).
  2. `title_normalized` matches an existing `created_follow_ups[i].title_normalized` but `content_key` differs → `HoldAsPossibleDuplicate { similar_created_index: i }` (AC3 — similar but not identical).
  3. `source_index == i` exists in `created_follow_ups` (the legacy #87 alignment) → `SkipBySourceIndex { existing_index: i }` (AC1 backstop for crash recovery; the create loop is mid-batch durable, so this catches a crash-mid-create where content_key was never written).
  4. None of the above → `Create`.

- **D5 — Held entries persist on the Workpad** (`WorkpadClaim.held_follow_ups: Vec<HeldFollowUp>`), so on a re-run the same held entry is NOT held again (deduped against the held list too). `HeldFollowUp` fields: `source_index: usize`, `similar_to_created_index: usize`, `content_key: String`, `title_normalized: String`, `held_at: String` (RFC3339-millis). `serde(deny_unknown_fields)`.

- **D6 — Workpad shows the four dispositions:** `## Created Follow-Ups` (existing from #87) + a new `## Held Follow-Ups` section. The orchestrator's stdout / log line distinguishes Create / Reuse / Hold / SkipBySourceIndex per evidence index. AC4 is satisfied by the JSON block (machine source of truth: each entry in `created_follow_ups` shows source_index + content_key + title_normalized + url; each entry in `held_follow_ups` shows source_index + similar_to_created_index + title_normalized) AND by the human-readable sections.

- **D7 — Backward compat with merged-#87 Workpad bodies:** the new fields on `CreatedFollowUp` (`content_key`, `title_normalized`) use `#[serde(default)]` so older bodies parse with empty strings. The dedup classifier treats an empty `content_key` as "no key recorded" — it does NOT match any new entry's content_key (so no false-positive dedup against legacy entries). The classifier still respects `source_index` for SkipBySourceIndex on legacy entries.

- **D8 — Clearly distinct requests (AC5) preserved:** the classifier ONLY HOLDS on title-match-AND-body-differs. Different titles → always Create. This is the AC5 guarantee. Pinned by a regression test `distinct_titled_follow_ups_are_all_created_not_held`.

- **D9 — Phase-2c freeze preserved:** state.rs/reconciliation.rs/etc. untouched. The new `held_follow_ups` field rides on the Workpad's `WorkpadClaim` JSON. No migration.

- **D10 — Source-index alignment kept as backstop, not removed:** #87's source-index check stays in the classifier as the 3rd-precedence rule. Reason: a crash mid-create (between `creator.create_issue()` returning and the Workpad write_back) leaves `created_follow_ups[i]` empty AND the orchestrator un-aware of the partial work. On re-run, the new gh issue creation would happen TWICE (once before the crash on GitHub, once after). The source-index check is the last defense — but it depends on `follow_up_evidence` being write-once. The content_key check (D4.1) is more robust: even if the evidence Vec is replaced, the content_key still matches.

- **D11 — Held → Create transition:** when an operator manually resolves a held follow-up (out of scope for #90; #91 acceptance smoke may exercise it), the simplest path is to delete the entry from `held_follow_ups` (via a future CLI verb). #90 only WRITES held entries; it does NOT auto-promote held → created. The classifier on a re-run sees the held entry and treats the SAME evidence index as "still held". To force a create on the held entry, the operator deletes the held entry; the next orchestrator run sees no match and Creates.

- **D12 — CLI verb output:** the existing `overmind create-follow-up-issues <issue>` extends its stdout to print one line per evidence index: `[create] #N — <title>` / `[reuse] (#existing) — <title>` / `[hold] (similar to #existing) — <title>` / `[skip-index] — <title>`. Operator visibility.

- **D13 — CONTEXT.md term:** new "Follow-up Dedup Guard" term, positioned AFTER "Follow-up Issue Creation" and BEFORE "Duplicate-Dispatch Guard". Docs guard checks the four classifier-action wire strings (`create`, `reuse`, `hold`, `skip_by_source_index`) are present in the body.

- **D14 — DedupAction wire form:** snake_case serde for any future JSON exposure. Currently the enum is in-memory only (the orchestrator returns it from `classify_dedup_action`), but adding `#[derive(Serialize, Deserialize)]` + `#[serde(tag = "action", content = "details")]` keeps the option open for future telemetry/audit.

## File Structure

**Modified files (all additive):**
- `crates/master/src/follow_up_issue_creation.rs` — extend `CreatedFollowUp` with two new optional fields (`#[serde(default)]`); add `HeldFollowUp` struct; add `DedupAction` enum; add pure `classify_dedup_action`; add `sha256_content_key` helper; rewrite `run_create_follow_up_issues` to use the classifier. NEW co-located tests.
- `crates/master/src/workpad.rs` — add `held_follow_ups: Vec<HeldFollowUp>` to `WorkpadClaim` (additive, skip-if-empty); update `render_workpad_body` to render `## Held Follow-Ups` section when populated.
- `crates/master/src/plan_gate.rs::write_workpad` — add the new `held_follow_ups: Option<Vec<HeldFollowUp>>` arg + thread it. The 3 preservation reads in `preserved_carry_forwards` extend to ALSO return `held_follow_ups` — a 4-tuple instead of 3-tuple. Updates all 6 write_workpad call sites in plan_gate.rs.
- `crates/master/src/claim.rs` / `pending_attach.rs` / `pr_lifecycle.rs` / `reconcile_guard.rs` (2 sites) / `restart_recovery.rs` — single-line `held_follow_ups: vec![],` at each `WorkpadClaim { ... }` literal.
- `crates/master/tests/dispatch_lifecycle.rs` / `pending_attach_lifecycle.rs` / `recovery_smoke.rs` / `restart_recovery_lifecycle.rs` — single-line `held_follow_ups: vec![],` at each `WorkpadClaim { ... }` literal.
- `crates/master/src/workpad.rs::claim()` test helper — single-line addition.
- `crates/master/tests/docs.rs` — new docs guard `context_defines_follow_up_dedup_guard_after_follow_up_issue_creation`.
- `CONTEXT.md` — new term "Follow-up Dedup Guard".

**New files:**
- `crates/master/tests/follow_up_dedup_guard.rs` — acceptance integration tests (6 AC-named tests + reuse/hold/distinct/source-index-fallback).
- `docs/superpowers/plans/2026-05-25-issue-90-follow-up-dedup-backlog-pollution-guard.md` — this plan.

**Byte-frozen files:**
- All Phase-2c production modules (state.rs, reconciliation.rs, dispatch_guard.rs, dispatch.rs, worker_recovery.rs, stage_output_trust.rs, execute_handoff.rs, verify.rs, workflow.rs, lane.rs, main.rs).
- `gate_stage` body in plan_gate.rs (#86 D-CR1 invariant).
- `follow_up_validation.rs` (#87's parallel changes are complete; #90 doesn't touch validation).
- `slice71_e2e.sh`..`slice77_e2e.sh`.

**Baseline (origin/main c7cbe95):** 875/0/1. Post-#90 expected: ~895/0/1 (≈20 new tests).

---

## Task 1: New structs + classifier + pure helpers

**Files:** `crates/master/src/follow_up_issue_creation.rs` (additive).

**Goal:** Land `HeldFollowUp`, `DedupAction`, `classify_dedup_action`, `sha256_content_key`, `normalize_title`, AND extend `CreatedFollowUp` with `content_key` + `title_normalized`. All pure, no I/O.

- [ ] **Step 1.1: Write failing tests for the new structs and classifier**

In `crates/master/src/follow_up_issue_creation.rs::tests`, append:

```rust
    #[test]
    fn sha256_content_key_is_stable_and_first_16_hex_chars_of_sha256() {
        let key1 = sha256_content_key("hello world", "body text");
        assert_eq!(key1.len(), 16);
        assert_eq!(key1, sha256_content_key("hello world", "body text"));
        // Different inputs → different keys (vanishing collision odds).
        assert_ne!(key1, sha256_content_key("hello world", "DIFFERENT body"));
        assert_ne!(key1, sha256_content_key("DIFFERENT title", "body text"));
    }

    #[test]
    fn normalize_title_trims_and_lowercases() {
        assert_eq!(normalize_title("  Hello World  "), "hello world");
        assert_eq!(normalize_title("ALREADY-NORM"), "already-norm");
        assert_eq!(normalize_title(""), "");
    }

    #[test]
    fn dedup_action_variants_serialize_snake_case() {
        let a = DedupAction::Create;
        let s = serde_json::to_string(&a).unwrap();
        assert!(s.contains("create"));

        let a = DedupAction::ReuseExisting { existing_index: 2 };
        let s = serde_json::to_string(&a).unwrap();
        assert!(s.contains("reuse_existing"));
        assert!(s.contains("\"existing_index\":2"));
    }

    #[test]
    fn held_follow_up_round_trips() {
        let h = HeldFollowUp {
            source_index: 3,
            similar_to_created_index: 1,
            content_key: "abc1234567890def".into(),
            title_normalized: "clean up later".into(),
            held_at: "2026-05-25T00:00:00.000Z".into(),
        };
        let s = serde_json::to_string(&h).unwrap();
        let back: HeldFollowUp = serde_json::from_str(&s).unwrap();
        assert_eq!(back, h);
        // deny_unknown_fields rejects extras.
        let bad = r#"{"source_index":1,"similar_to_created_index":0,"content_key":"x","title_normalized":"y","held_at":"z","sneaky":1}"#;
        assert!(serde_json::from_str::<HeldFollowUp>(bad).is_err());
    }

    fn evidence(kind: FollowUpKind, title: &str, body: &str) -> FollowUpEvidence {
        FollowUpEvidence {
            kind,
            title: title.into(),
            body: body.into(),
            labels: vec![],
            depends_on: vec![],
            blocks_current_job: kind == FollowUpKind::Blocking,
        }
    }

    fn created(idx: usize, title: &str, body: &str, kind: FollowUpKind) -> CreatedFollowUp {
        CreatedFollowUp {
            source_index: idx,
            issue_number: 1000 + idx as u64,
            issue_url: format!("https://example/issues/{}", 1000 + idx),
            kind,
            created_at: "2026-05-25T00:00:00.000Z".into(),
            content_key: sha256_content_key(&normalize_title(title), body),
            title_normalized: normalize_title(title),
        }
    }

    #[test]
    fn classify_create_when_nothing_matches() {
        let e = evidence(FollowUpKind::NonBlocking, "first", "body1");
        let action = classify_dedup_action(0, &e, &[], &[]);
        assert_eq!(action, DedupAction::Create);
    }

    #[test]
    fn classify_reuse_on_exact_content_key_match() {
        let e = evidence(FollowUpKind::NonBlocking, "Same Title", "body content");
        let prior = vec![created(7, "same title", "body content", FollowUpKind::NonBlocking)];
        let action = classify_dedup_action(0, &e, &prior, &[]);
        assert_eq!(action, DedupAction::ReuseExisting { existing_index: 0 });
    }

    #[test]
    fn classify_hold_on_title_match_with_body_diff() {
        let e = evidence(FollowUpKind::NonBlocking, "Same Title", "DIFFERENT body");
        let prior = vec![created(7, "Same Title", "original body", FollowUpKind::NonBlocking)];
        let action = classify_dedup_action(0, &e, &prior, &[]);
        assert_eq!(
            action,
            DedupAction::HoldAsPossibleDuplicate {
                similar_created_index: 0
            }
        );
    }

    #[test]
    fn classify_skip_by_source_index_when_legacy_no_content_key() {
        // Legacy CreatedFollowUp from merged-#87 has empty content_key
        // (deserialized via #[serde(default)]). The source-index check
        // is the fallback.
        let e = evidence(FollowUpKind::NonBlocking, "any", "body");
        let mut prior = vec![created(0, "any", "body", FollowUpKind::NonBlocking)];
        // Simulate legacy entry: blank out the new fields.
        prior[0].content_key = String::new();
        prior[0].title_normalized = String::new();
        let action = classify_dedup_action(0, &e, &prior, &[]);
        assert_eq!(
            action,
            DedupAction::SkipBySourceIndex { existing_index: 0 }
        );
    }

    #[test]
    fn classify_create_when_held_doesnt_intercept() {
        // A held follow-up does NOT block a Create on a different evidence
        // index. (Held only matters when classifying THE SAME index on
        // re-run.)
        let e = evidence(FollowUpKind::NonBlocking, "distinct", "body");
        let held = vec![HeldFollowUp {
            source_index: 5,
            similar_to_created_index: 0,
            content_key: "x".into(),
            title_normalized: "other".into(),
            held_at: "now".into(),
        }];
        let action = classify_dedup_action(0, &e, &[], &held);
        assert_eq!(action, DedupAction::Create);
    }

    #[test]
    fn classify_skips_already_held_entry_on_rerun_via_held_list() {
        // If THIS source_index is already in held_follow_ups, treat as
        // "already classified — do nothing". Re-running the orchestrator
        // should not RE-classify (and thus not re-add to held).
        let e = evidence(FollowUpKind::NonBlocking, "duplicate", "body");
        let prior = vec![created(0, "duplicate", "different body", FollowUpKind::NonBlocking)];
        let held = vec![HeldFollowUp {
            source_index: 1,
            similar_to_created_index: 0,
            content_key: "y".into(),
            title_normalized: "duplicate".into(),
            held_at: "earlier".into(),
        }];
        let action = classify_dedup_action(1, &e, &prior, &held);
        // Already in held list — the orchestrator's "alreadyClassified"
        // signal is a Hold with the same similar_to_created_index.
        assert_eq!(
            action,
            DedupAction::HoldAsPossibleDuplicate {
                similar_created_index: 0
            }
        );
    }
```

- [ ] **Step 1.2: Confirm compile errors** — `cannot find type 'HeldFollowUp'`, etc.

- [ ] **Step 1.3: Add `sha256_content_key` + `normalize_title` pure helpers**

Add to `follow_up_issue_creation.rs` (near the top, after the existing `use` block):

```rust
use sha2::{Digest, Sha256};

/// (#90) Normalize a follow-up title for the dedup classifier:
/// trim + lowercase. Used as both the `title_normalized` field on
/// [`CreatedFollowUp`] and the AC3 "similar title" key.
pub fn normalize_title(title: &str) -> String {
    title.trim().to_lowercase()
}

/// (#90) Compute the dedup content key for a follow-up: the first
/// 16 hex chars of SHA-256 over `<normalized_title>\n<body>`. The
/// 16 chars (64 bits) make collision odds vanishing for the scale of
/// a single parent's follow-up set. Body is hashed verbatim (no
/// normalization — title is the lossy key, body is exact).
pub fn sha256_content_key(normalized_title: &str, body: &str) -> String {
    let mut h = Sha256::new();
    h.update(normalized_title.as_bytes());
    h.update(b"\n");
    h.update(body.as_bytes());
    let digest = h.finalize();
    let mut out = String::with_capacity(16);
    for b in &digest[..8] {
        out.push_str(&format!("{:02x}", b));
    }
    out
}
```

Verify `sha2` is already in `crates/master/Cargo.toml`'s `[dependencies]` (it is — used by `state.rs`/`workflow.rs`).

- [ ] **Step 1.4: Add the `HeldFollowUp` + `DedupAction` types**

After the existing `CreatedFollowUp` struct, add:

```rust
/// (#90) The Workpad record of ONE follow-up evidence entry that was
/// classified as "similar but not identical to an existing
/// `created_follow_ups` entry" and HELD for operator decision instead
/// of creating a new GitHub issue (AC3 backlog-pollution guard).
/// Persisted on `WorkpadClaim.held_follow_ups`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeldFollowUp {
    /// Index into `follow_up_evidence` this entry was held from.
    pub source_index: usize,
    /// Index into `created_follow_ups` whose title matches this entry's
    /// (but content_key differs). The operator can compare and decide
    /// whether to manually merge or force a fresh create.
    pub similar_to_created_index: usize,
    /// The content_key of THIS evidence entry (so a future
    /// content-aware tool can show the operator the exact diff).
    pub content_key: String,
    /// The normalized title (shared with `created_follow_ups[
    /// similar_to_created_index].title_normalized`).
    pub title_normalized: String,
    /// RFC3339-millis timestamp of the hold decision.
    pub held_at: String,
}

/// (#90) The pure classifier's verdict for ONE follow-up evidence
/// entry, given the parent Workpad's prior `created_follow_ups` and
/// `held_follow_ups` Vecs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", content = "details", rename_all = "snake_case")]
pub enum DedupAction {
    /// Truly distinct — create a new GitHub issue.
    Create,
    /// Exact content match against an existing entry — DO NOT create;
    /// the existing link is reused. `existing_index` is the index into
    /// `created_follow_ups`.
    ReuseExisting { existing_index: usize },
    /// Title matches an existing entry but body differs — HOLD for
    /// operator attention. `similar_created_index` is the index into
    /// `created_follow_ups` whose title matched.
    HoldAsPossibleDuplicate { similar_created_index: usize },
    /// Legacy / crash-recovery fallback: `source_index` already exists
    /// in `created_follow_ups` but its `content_key` is empty (a pre-
    /// #90 Workpad body OR a partial-batch crash where the content
    /// key was never recorded). Skip the create — the existing entry
    /// stands as the durable record.
    SkipBySourceIndex { existing_index: usize },
}

impl DedupAction {
    /// Operator-visible wire string of the verdict (drives the CLI
    /// output line and the docs guard's anchor strings).
    pub fn as_str(&self) -> &'static str {
        match self {
            DedupAction::Create => "create",
            DedupAction::ReuseExisting { .. } => "reuse",
            DedupAction::HoldAsPossibleDuplicate { .. } => "hold",
            DedupAction::SkipBySourceIndex { .. } => "skip_by_source_index",
        }
    }
}
```

- [ ] **Step 1.5: Extend `CreatedFollowUp` with the two new fields**

In the existing `CreatedFollowUp` struct, ADD two fields BEFORE the closing `}`:

```rust
    /// (#90) The dedup content key — first 16 hex chars of
    /// `sha256(title_normalized || "\n" || body)`. Empty on Workpad
    /// bodies written before #90; the classifier treats empty as "no
    /// key recorded" and falls back to `source_index` matching.
    #[serde(default)]
    pub content_key: String,
    /// (#90) `title.trim().to_lowercase()` — the secondary dedup
    /// signal. When `content_key` differs but this matches, the
    /// classifier holds the new evidence as a possible duplicate.
    #[serde(default)]
    pub title_normalized: String,
```

- [ ] **Step 1.6: Add the pure `classify_dedup_action`**

Add (BEFORE the `#[cfg(test)]` block):

```rust
/// (#90) Pure classifier. Given a follow-up evidence entry at index
/// `i` and the parent Workpad's prior `created_follow_ups` +
/// `held_follow_ups` Vecs, return the dedup verdict.
///
/// Precedence (first-match-wins):
/// 1. content_key matches an existing created entry → ReuseExisting
/// 2. title_normalized matches an existing created entry but
///    content_key differs → HoldAsPossibleDuplicate
/// 3. This source_index is already in held_follow_ups → restate the
///    prior Hold (re-runs don't re-add to held).
/// 4. source_index matches an existing created entry with EMPTY
///    content_key (legacy or partial-crash) → SkipBySourceIndex
/// 5. Otherwise → Create
pub fn classify_dedup_action(
    source_index: usize,
    evidence: &crate::follow_up_validation::FollowUpEvidence,
    prior_created: &[CreatedFollowUp],
    prior_held: &[HeldFollowUp],
) -> DedupAction {
    let title_norm = normalize_title(&evidence.title);
    let key = sha256_content_key(&title_norm, &evidence.body);

    // Rule 1: exact content_key match → Reuse.
    if let Some(existing_index) = prior_created
        .iter()
        .position(|c| !c.content_key.is_empty() && c.content_key == key)
    {
        return DedupAction::ReuseExisting { existing_index };
    }

    // Rule 2: title match + body diff → Hold.
    if let Some(similar_created_index) = prior_created.iter().position(|c| {
        !c.title_normalized.is_empty()
            && c.title_normalized == title_norm
            && c.content_key != key
    }) {
        return DedupAction::HoldAsPossibleDuplicate {
            similar_created_index,
        };
    }

    // Rule 3: this source_index is already held → restate (no re-hold).
    if let Some(h) = prior_held.iter().find(|h| h.source_index == source_index) {
        return DedupAction::HoldAsPossibleDuplicate {
            similar_created_index: h.similar_to_created_index,
        };
    }

    // Rule 4: legacy / partial-crash — content_key empty but
    // source_index matches an existing created entry.
    if let Some(existing_index) = prior_created
        .iter()
        .position(|c| c.content_key.is_empty() && c.source_index == source_index)
    {
        return DedupAction::SkipBySourceIndex { existing_index };
    }

    // Rule 5: default — Create.
    DedupAction::Create
}
```

- [ ] **Step 1.7: Run the tests + gates**

```bash
cargo test --package overmind --lib follow_up_issue_creation::tests 2>&1 | tail -5
cargo build --workspace --release --locked
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

Expected: pre-existing tests (~15) + 9 new = ~24 passed in this module. The two new `CreatedFollowUp` fields ARE required-on-construction; every existing test helper that builds a `CreatedFollowUp` literal needs `content_key: String::new(), title_normalized: String::new(),` added. Track down the failing call sites and update.

- [ ] **Step 1.8: Commit**

```bash
git add crates/master/src/follow_up_issue_creation.rs docs/superpowers/plans/2026-05-25-issue-90-follow-up-dedup-backlog-pollution-guard.md
git commit -m "Issue 90: plan + classifier — DedupAction + HeldFollowUp + classify_dedup_action (pure, 5-rule precedence)"
```

---

## Task 2: WorkpadClaim.held_follow_ups field + 14-site additive update

**Files:** `crates/master/src/workpad.rs` + every `WorkpadClaim { ... }` struct-literal site (mirrors #87 D-CR2).

**Goal:** Add the new optional field + thread `held_follow_ups: vec![],` through every struct-literal site (now 14 sites — same enumeration as #87 + the `claim()` helper in workpad.rs).

- [ ] **Step 2.1: Write the failing test for the new field round-trip**

In `crates/master/src/workpad.rs::workpad_tests`, append:

```rust
    #[test]
    fn workpad_claim_round_trips_with_held_follow_ups() {
        let mut c = claim();
        c.held_follow_ups = vec![crate::follow_up_issue_creation::HeldFollowUp {
            source_index: 2,
            similar_to_created_index: 0,
            content_key: "abc123def4567890".into(),
            title_normalized: "clean up later".into(),
            held_at: "2026-05-25T00:00:00.000Z".into(),
        }];
        let s = serde_json::to_string(&c).unwrap();
        assert!(s.contains("held_follow_ups"));
        let back: WorkpadClaim = serde_json::from_str(&s).unwrap();
        assert_eq!(back.held_follow_ups.len(), 1);
        assert_eq!(back.held_follow_ups[0].source_index, 2);
    }

    #[test]
    fn workpad_claim_empty_held_follow_ups_omits_key_on_serialize() {
        let c = claim();
        assert!(c.held_follow_ups.is_empty());
        let s = serde_json::to_string(&c).unwrap();
        assert!(!s.contains("held_follow_ups"));
    }
```

- [ ] **Step 2.2: Confirm compile error** `no field 'held_follow_ups'`.

- [ ] **Step 2.3: Add the field to `WorkpadClaim`**

In `workpad.rs`, after `created_follow_ups`:

```rust
    /// (#90) The Workpad record of follow-up evidence entries that the
    /// dedup classifier held for operator attention (similar to an
    /// existing `created_follow_ups` entry but with a different body).
    /// Populated by `run_create_follow_up_issues`. Default empty +
    /// skip-if-empty for byte-stable older bodies.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub held_follow_ups: Vec<crate::follow_up_issue_creation::HeldFollowUp>,
```

- [ ] **Step 2.4: Update `claim()` test helper + every other `WorkpadClaim { ... }` literal**

Run `grep -rn "WorkpadClaim {" crates/master/` to enumerate. At EACH site, add ONE line `held_follow_ups: vec![],` at the end of the struct-literal init. NO other change.

Sites (re-grep at execution; line numbers post-#87 will have drifted):
1. `crates/master/src/claim.rs` (2 sites — block_invalid_workflow + claim_issue)
2. `crates/master/src/pending_attach.rs` (1 — sample_claim)
3. `crates/master/src/plan_gate.rs` (2 — write_workpad + write_master_pending_workpad)
4. `crates/master/src/pr_lifecycle.rs` (1 — write_pr_workpad)
5. `crates/master/src/reconcile_guard.rs` (2 — pr_opened_claim + inline)
6. `crates/master/src/restart_recovery.rs` (1 — test helper)
7. `crates/master/src/workpad.rs::claim()` (1 — test helper, done by Step 2.4 already)
8. `crates/master/tests/dispatch_lifecycle.rs` (1)
9. `crates/master/tests/pending_attach_lifecycle.rs` (1)
10. `crates/master/tests/recovery_smoke.rs` (1)
11. `crates/master/tests/restart_recovery_lifecycle.rs` (1)

Total 14 sites including the `claim()` helper.

- [ ] **Step 2.5: Build clean + tests green**

```bash
cargo build --workspace --release --locked
cargo test --package overmind --lib workpad::workpad_tests 2>&1 | tail -5
```

- [ ] **Step 2.6: Commit**

```bash
git add -A
git commit -m "Issue 90: workpad — held_follow_ups field + 14-site additive update"
```

---

## Task 3: write_workpad signature + preservation 4-tuple

**Files:** `crates/master/src/plan_gate.rs`.

**Goal:** Extend `write_workpad`'s signature with `held_follow_ups: Option<Vec<HeldFollowUp>>` + extend `preserved_carry_forwards` to return a 4-tuple. Thread `None` for the preserve case + `Some(v)` for the orchestrator's SET case.

- [ ] **Step 3.1: Update `write_workpad` signature + body**

The function gains a new arg `held_follow_ups: Option<Vec<crate::follow_up_issue_creation::HeldFollowUp>>`. The `need_read` check + the `prior` tuple destructure both extend to 4 elements:

```rust
let need_read = non_blocking_follow_ups.is_none()
    || follow_up_evidence.is_none()
    || created_follow_ups.is_none()
    || held_follow_ups.is_none();
let prior = if need_read {
    preserved_carry_forwards(store, job.issue_number as u64).await?
} else {
    (Vec::new(), Vec::new(), Vec::new(), Vec::new())
};
let non_blocking_follow_ups = non_blocking_follow_ups.unwrap_or(prior.0);
let follow_up_evidence = follow_up_evidence.unwrap_or(prior.1);
let created_follow_ups = created_follow_ups.unwrap_or(prior.2);
let held_follow_ups = held_follow_ups.unwrap_or(prior.3);
```

The `WorkpadClaim { ... }` literal gains the new field assignment `held_follow_ups,`.

- [ ] **Step 3.2: Update `preserved_carry_forwards` to return a 4-tuple**

```rust
async fn preserved_carry_forwards(
    store: &dyn WorkpadStore,
    issue: u64,
) -> Result<(
    Vec<crate::follow_up_validation::NonBlockingFollowUpEvidence>,
    Vec<crate::follow_up_validation::FollowUpEvidence>,
    Vec<crate::follow_up_issue_creation::CreatedFollowUp>,
    Vec<crate::follow_up_issue_creation::HeldFollowUp>,
)> {
    let Some(wp) = store.find(issue).await? else {
        return Ok((Vec::new(), Vec::new(), Vec::new(), Vec::new()));
    };
    let Some(json) = crate::workpad::extract_json_block(&wp.body) else {
        return Ok((Vec::new(), Vec::new(), Vec::new(), Vec::new()));
    };
    match serde_json::from_str::<WorkpadClaim>(&json) {
        Ok(claim) => Ok((
            claim.non_blocking_follow_ups,
            claim.follow_up_evidence,
            claim.created_follow_ups,
            claim.held_follow_ups,
        )),
        Err(_) => Ok((Vec::new(), Vec::new(), Vec::new(), Vec::new())),
    }
}
```

- [ ] **Step 3.3: Update all 6 `write_workpad(...)` call sites in plan_gate.rs to pass the new arg**

Pattern: Plan Gate seed → `Some(vec![])`; Plan Gate outcome → `None` (the orchestrator will SET on its own write); Execute/Verify pre+post → `None` (preserve).

- [ ] **Step 3.4: Build clean + workspace tests still 875+**

- [ ] **Step 3.5: Commit**

---

## Task 4: Rewrite `run_create_follow_up_issues` to use the classifier

**Files:** `crates/master/src/follow_up_issue_creation.rs`.

**Goal:** Replace #87's source-index-only loop with the 4-way classifier. On `Create` → create + write back created_follow_ups (with content_key + title_normalized). On `ReuseExisting` / `SkipBySourceIndex` → noop. On `HoldAsPossibleDuplicate` → push to held_follow_ups + write back. Per-classification stdout line. Idempotent on re-run.

- [ ] **Step 4.1: Write 6 orchestrator tests covering all four classifications + the re-run idempotency**

(Steps 4.1.1..4.1.6: `creates_distinct_evidence`, `reuses_on_exact_match`, `holds_on_title_match_body_diff`, `legacy_skip_by_source_index_when_content_key_empty`, `idempotent_rerun_does_not_re_hold`, `mixed_classification_in_one_run`.)

- [ ] **Step 4.2: Rewrite `run_create_follow_up_issues`**

```rust
pub async fn run_create_follow_up_issues(
    parent_issue: u64,
    creator: &dyn FollowUpIssueCreator,
    store: &dyn crate::workpad::WorkpadStore,
) -> anyhow::Result<()> {
    use anyhow::Context;
    let wp = store
        .find(parent_issue)
        .await?
        .with_context(|| format!("no Workpad for parent issue {parent_issue}"))?;
    let json = crate::workpad::extract_json_block(&wp.body).with_context(|| {
        format!("Workpad for issue {parent_issue} has no canonical JSON block")
    })?;
    let mut claim: crate::workpad::WorkpadClaim = serde_json::from_str(&json)
        .with_context(|| format!("parsing Workpad JSON for issue {parent_issue}"))?;
    let evidence_snapshot = claim.follow_up_evidence.clone();
    for (i, e) in evidence_snapshot.iter().enumerate() {
        let action = classify_dedup_action(i, e, &claim.created_follow_ups, &claim.held_follow_ups);
        match action {
            DedupAction::Create => {
                let r = creator.create_issue(parent_issue, e).await?;
                let title_norm = normalize_title(&e.title);
                let key = sha256_content_key(&title_norm, &e.body);
                claim.created_follow_ups.push(CreatedFollowUp {
                    source_index: i,
                    issue_number: r.issue_number,
                    issue_url: r.issue_url,
                    kind: r.kind,
                    created_at: now(),
                    content_key: key,
                    title_normalized: title_norm,
                });
                let body = crate::workpad::render_workpad_body(&claim);
                store.update(parent_issue, &wp.id, &body).await?;
                println!("[create] #{} — {}", claim.created_follow_ups.last().unwrap().issue_number, e.title);
            }
            DedupAction::ReuseExisting { existing_index } => {
                println!(
                    "[reuse] (#{}) — {}",
                    claim.created_follow_ups[existing_index].issue_number,
                    e.title
                );
            }
            DedupAction::HoldAsPossibleDuplicate { similar_created_index } => {
                // Re-run guard: if THIS source_index is already in held,
                // do not double-add.
                let already = claim
                    .held_follow_ups
                    .iter()
                    .any(|h| h.source_index == i);
                if !already {
                    let title_norm = normalize_title(&e.title);
                    let key = sha256_content_key(&title_norm, &e.body);
                    claim.held_follow_ups.push(HeldFollowUp {
                        source_index: i,
                        similar_to_created_index: similar_created_index,
                        content_key: key,
                        title_normalized: title_norm,
                        held_at: now(),
                    });
                    let body = crate::workpad::render_workpad_body(&claim);
                    store.update(parent_issue, &wp.id, &body).await?;
                }
                println!(
                    "[hold] (similar to #{}) — {}",
                    claim.created_follow_ups[similar_created_index].issue_number,
                    e.title
                );
            }
            DedupAction::SkipBySourceIndex { existing_index } => {
                println!(
                    "[skip-index] (#{}) — {}",
                    claim.created_follow_ups[existing_index].issue_number,
                    e.title
                );
            }
        }
    }
    Ok(())
}
```

- [ ] **Step 4.3: Tests green + workspace gates**

- [ ] **Step 4.4: Commit**

---

## Task 5: Workpad body `## Held Follow-Ups` section

**Files:** `crates/master/src/workpad.rs::render_workpad_body`.

**Goal:** Append a `## Held Follow-Ups` section when `held_follow_ups` is non-empty. Below the existing `## Created Follow-Ups` (if any).

- [ ] **Step 5.1: Write 2 failing tests** (renders when populated, omits when empty).

- [ ] **Step 5.2: Extend `render_workpad_body`** — after the Created section block, add:

```rust
if !c.held_follow_ups.is_empty() {
    body.push_str("\n## Held Follow-Ups\n");
    for h in &c.held_follow_ups {
        let similar = c
            .created_follow_ups
            .get(h.similar_to_created_index)
            .map(|cr| format!("#{}", cr.issue_number))
            .unwrap_or_else(|| "(unknown)".to_string());
        body.push_str(&format!(
            "- (similar to {similar}) — {} (content_key: {})\n",
            h.title_normalized, h.content_key
        ));
    }
}
```

- [ ] **Step 5.3: Tests green + commit**

---

## Task 6: CONTEXT.md term + docs guard

**Files:** `CONTEXT.md` + `crates/master/tests/docs.rs`.

**Goal:** Add the "Follow-up Dedup Guard" term in house style. Docs guard pins position (after "Follow-up Issue Creation", before "Duplicate-Dispatch Guard") + four anchor strings (`DedupAction`, `create`, `reuse`, `hold`).

- [ ] **Step 6.1: Add the docs guard test** (mirror #87's pattern).
- [ ] **Step 6.2: Add the CONTEXT.md term** — a single dense paragraph in house style.
- [ ] **Step 6.3: Confirm pass + commit**.

---

## Task 7: Acceptance integration tests

**Files:** `crates/master/tests/follow_up_dedup_guard.rs` (new).

**Goal:** 6 AC-named tests using inline `InjectedFollowUpIssueCreator` + `InjectedWorkpadStore` (mirror #87's D-IMP10/IMP10b pattern):
1. `ac1_idempotent_retry_does_not_create_duplicate_issue`
2. `ac2_exact_content_match_reuses_existing_link_without_new_issue`
3. `ac3_title_match_body_diff_holds_for_operator_attention`
4. `ac4_workpad_shows_created_reuse_and_hold_dispositions`
5. `ac5_distinct_titled_follow_ups_are_all_created_not_held`
6. `ac6_mixed_classification_across_one_run`

- [ ] **Step 7.1: Create the file** with the 6 tests + inline stubs.
- [ ] **Step 7.2: Run** — expect 6 passes.
- [ ] **Step 7.3: Workspace gates** — expect ≈895/0/1 (875 baseline + 9 Task-1 + 2 Task-2 + 6 Task-4 + 2 Task-5 + 1 Task-6 + 6 Task-7 = ~26 new).
- [ ] **Step 7.4: Commit**.

---

## Self-Review

- **AC1** → Task 4 (`idempotent_rerun_does_not_re_hold` + AC1 integration test).
- **AC2** → Task 4 (`reuses_on_exact_match` + AC2 integration test).
- **AC3** → Task 4 (`holds_on_title_match_body_diff` + AC3 integration test).
- **AC4** → Tasks 2 + 5 (Workpad fields + body section) + AC4 integration test.
- **AC5** → Task 1 (`classify_create_when_nothing_matches`) + AC5 integration test.
- **AC6** → 25+ new tests across Tasks 1–7.

Phase-2c freeze preserved. No migration. Backward-compat via `#[serde(default)]` on new `CreatedFollowUp` fields. Source-index alignment kept as crash-recovery fallback.
