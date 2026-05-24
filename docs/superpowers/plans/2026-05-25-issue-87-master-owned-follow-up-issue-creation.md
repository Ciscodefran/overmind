# Issue #87 — Phase 2 / Slice 4.2: Master-Owned Follow-up Issue Creation Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let the master deterministically create GitHub follow-up issues from the validated follow-up requests captured in #86's carry-forward — both BLOCKING and NON-BLOCKING kinds — link them to the parent issue, and record the resulting issue numbers/URLs on the parent Workpad so #90's dedup guard and #91's smoke harness have a durable source of truth. Blocking follow-ups still prevent unsafe parent continuation (Plan Gate Rule 2, unchanged); they additionally now get a tracked GitHub issue. The master is the sole creator; agents do NOT create issues. No auto-merge code lands in this slice.

**Architecture:** (1) A NEW richer carry-forward struct `FollowUpEvidence` (kind + title + body + labels + depends_on + blocks_current_job) added to `crates/master/src/follow_up_validation.rs`, populated by `run_plan_stage` into a NEW `WorkpadClaim.follow_up_evidence: Vec<FollowUpEvidence>` field (additive, skip-if-empty) carrying BOTH blocking and non-blocking entries. The existing `non_blocking_follow_ups: Vec<NonBlockingFollowUpEvidence>` field stays — populated in parallel for backward-compat with merged #86 — but #87 reads from the new richer field. (2) A NEW pure module `crates/master/src/follow_up_issue_creation.rs` carries the issue title/body/label renderer + the `FollowUpIssueCreator` async trait + production `GhFollowUpIssueCreator` (shells `gh issue create`) + the in-memory `FakeFollowUpIssueCreator` test fake. (3) A NEW `WorkpadClaim.created_follow_ups: Vec<CreatedFollowUp>` field (additive, skip-if-empty) records the master-created child issue numbers + URLs + kind + the source index linking back to `follow_up_evidence`. (4) A NEW CLI verb `create-follow-up-issues <issue-number>` orchestrates: read the parent Workpad → for each `follow_up_evidence` entry not already in `created_follow_ups`, invoke the creator → write the updated Workpad. Idempotent across retries via the source-index check (true dedup against equivalent prior issues is #90's scope). (5) `render_workpad_body` gains a `## Created Follow-Ups` section under the canonical JSON block when `created_follow_ups` is non-empty. (6) NEW docs guard + CONTEXT.md term. **All Phase-2c production modules stay byte-frozen except for the additive `WorkpadClaim` field touch and the parallel-population in `run_plan_stage`.**

**Tech Stack:** Rust 1.x workspace toolchain (same as #86), `serde` + `serde_json`, `regex` (already in `[dependencies]` from #86), `tokio` + `async-trait`, `anyhow`, `std::process::Command` (the existing `gh`-shell pattern from `workpad.rs::GhWorkpadStore`), `tokio::task::spawn_blocking` for blocking-in-async, `tempfile` + `chrono` (test deps). No new workspace dependency.

---

## Spec Reference

GitHub issue #87 acceptance criteria, verbatim:

- [ ] AC1: Given a validated blocking follow-up request, the master creates a child GitHub issue linked to the parent job.
- [ ] AC2: Given a validated non-blocking follow-up request, the master creates a linked follow-up issue while allowing the parent job to continue toward PR where otherwise valid.
- [ ] AC3: The parent Workpad records follow-up issue references, blocking/non-blocking kind, and current parent state.
- [ ] AC4: Blocking follow-ups prevent unsafe continuation until the dependency is resolved.
- [ ] AC5: Created issue bodies include parent reference, what to build, acceptance criteria, and blocked-by/dependency context.
- [ ] AC6: Tests cover GitHub creation, parent Workpad update, and blocking vs non-blocking parent-state behavior.

Parent: #43 (Phase 2 / Slice 4 PRD). Blocked by: #86 ✅ MERGED (commit `4daf83b`).

## Scope Decisions

- **D1 — extend the carry-forward to ALL kinds, not just non-blocking:** #86's `non_blocking_follow_ups: Vec<NonBlockingFollowUpEvidence>` field intentionally captures only the non-blocking subset on `Proceed`. #87 AC1 says BLOCKING follow-ups ALSO get a child issue, so the carry-forward must capture them. **Fix:** add a NEW `WorkpadClaim.follow_up_evidence: Vec<FollowUpEvidence>` field populated by `run_plan_stage` with BOTH kinds (blocking entries are included on a `Blocked(BlockingDependencyUnresolved)` outcome; non-blocking entries are included on `Proceed`). The existing `non_blocking_follow_ups` field stays for backward-compat with merged #86 — populated in parallel from the SAME validation pass. #87 reads from the new richer field.
- **D2 — `FollowUpEvidence` is the new richer struct:** carries `kind: FollowUpKind`, `title: String`, `body: String`, `labels: Vec<String>`, `depends_on: Vec<String>`, `blocks_current_job: bool`. The `body` field is the original request body (needed by AC5 for the created issue body; the existing `NonBlockingFollowUpEvidence` deliberately dropped it because #86 didn't need it). Serde `deny_unknown_fields` + snake_case.
- **D3 — `CreatedFollowUp` records the master-created child issue:** struct with `source_index: usize` (index into `follow_up_evidence`), `issue_number: u64`, `issue_url: String`, `kind: FollowUpKind`, `created_at: String` (RFC3339). Serde `deny_unknown_fields`. `WorkpadClaim.created_follow_ups: Vec<CreatedFollowUp>` is additive + `#[serde(default, skip_serializing_if = "Vec::is_empty")]`.
- **D4 — idempotency by source-index alignment:** the creator iterates `follow_up_evidence` indices `0..N`. For each index `i`, if `created_follow_ups.iter().any(|c| c.source_index == i)` returns true, skip — already created on a prior run. Otherwise, create. This gives "create exactly once across re-runs" without #90's full content-based dedup (which is #90's scope). The source-index alignment is stable because `follow_up_evidence` is durable on the Workpad from Plan-time forward.
- **D5 — `gh issue create` is the only mutation:** the production creator shells `gh issue create --title "<rendered>" --body "<rendered>" --label "<lbl>" --label "<lbl>"` (no `--repo` flag — `gh` infers from the current directory's git remote, matching the pattern in `GhWorkpadStore::find` via `current_dir`). On success, `gh` prints the new issue URL to stdout (e.g., `https://github.com/owner/repo/issues/N`); parse the trailing `/N` for the issue number. `--json url,number` would be cleaner but the gh issue create CLI does NOT support `--json` on create; manual parsing is the established pattern. Failure → propagate `anyhow::bail!` with the gh stderr.
- **D6 — dependency labels are out of scope for this slice:** AC5 says the created issue body must include "blocked-by/dependency context" — that's the BODY text (rendered from `depends_on: Vec<String>`), NOT a GitHub label like `blocked-by:#N`. Adding dependency labels is a separate concern (gh labels need to pre-exist; cross-repo refs need org-level config). #87 keeps it simple: render dep refs INTO the body as a `Depends-on:` / `Blocked-by:` line, mirroring the source format. #90 or a later slice can layer label-based dep linking on top.
- **D7 — created issue body template (AC5):** four required sections in this exact order:
  ```markdown
  ## Parent
  - #<parent_issue_number>

  ## What to build
  <body — the original `FollowUpRequest.body` verbatim>

  ## Acceptance criteria
  <AC bullets — if the body contains `- [ ]` markdown checklist items, pass them through; otherwise emit a single placeholder bullet "- [ ] Define acceptance criteria for this follow-up.">

  ## Blocked by
  - #<dep_ref_1>
  - #<dep_ref_2>
  ...
  ```
  When `depends_on` is empty, the "## Blocked by" section is OMITTED entirely (don't render an empty section). When the source body has no checklist items, the placeholder bullet is emitted so the issue is operator-actionable. This is a pure-function render; tested in isolation.
- **D8 — labels passed through verbatim from the source:** the master adds NO new labels of its own in this slice (no `overmind/follow-up`, no `overmind/blocking`). Reason: GitHub labels must pre-exist on the repo; adding a master-owned label silently fails or errors. Label policy management is #90's scope. #87 passes `evidence.labels` directly to `gh issue create --label`. Empty labels = no `--label` flags.
- **D9 — new CLI verb `create-follow-up-issues <issue-number>`:** mirrors the existing `plan-issue` / `claim-issue` shape. Reads the parent Workpad, iterates `follow_up_evidence`, calls the creator for each unsourced entry, writes back the updated Workpad. Idempotent. Returns Ok if any/all were created OR skipped; returns Err only on infra failure (gh down, Workpad missing, etc.). Hooks into `main.rs::main`'s command dispatch.
- **D10 — PR Lifecycle integration deferred to #90/#91:** AC3 says "current parent state" is recorded on the Workpad — the Workpad ALREADY carries `state` (via #71's reconciliation/state-machine work), so #87 just needs to make sure the `created_follow_ups` field is consumable from any parent state. Hooking the creator INTO the PR Lifecycle (so it runs automatically after Plan Gate Proceed) is a separate orchestration concern — deferred so #87's blast radius stays small. The new CLI verb is the operator-facing seam; later slices can call it from `run_pr_lifecycle`.
- **D11 — Plan Gate populates BOTH fields in parallel:** `run_plan_stage`'s outcome-handling block currently calls `validate_all_follow_up_requests` once and threads the resulting `Vec<NonBlockingFollowUpEvidence>` through `write_workpad`. Change: also compute a `Vec<FollowUpEvidence>` (a richer projection from the SAME validation pass) and thread BOTH through `write_workpad`. The two fields carry the SAME validated information; one is the #86 frozen contract, one is the #87 richer view. No double-validation, no perf cost beyond a clone.
- **D12 — Carry-forward includes BLOCKING entries when the gate returns Blocked(BlockingDependencyUnresolved):** the existing logic only populates `non_blocking_follow_ups` on `Proceed`. Extend: when the outcome is `Blocked(BlockingDependencyUnresolved)`, populate `follow_up_evidence` with the BLOCKING entries (so #87 can create issues for them). `non_blocking_follow_ups` stays narrower (non-blocking only on Proceed) for #86 backward-compat.
- **D13 — Workpad body adds a `## Created Follow-Ups` section** (rendered BELOW the canonical JSON block) when `created_follow_ups` is non-empty. Format:
  ```
  ## Created Follow-Ups
  - [blocking] #<num> — <title> (<url>)
  - [non_blocking] #<num> — <title> (<url>)
  ```
  Purely cosmetic; the canonical JSON block IS the machine source of truth. The fence-safety guard (D4 of #51) still applies.
- **D14 — `gh issue create` ROBUSTNESS:** on network/auth failure the creator returns `Err` and the orchestrator surfaces it; the orchestrator does NOT write back partial `created_follow_ups`. On a partial-batch failure (e.g., first 2 of 5 succeeded, 3rd failed), the orchestrator writes back the 2 successful entries and returns Err — so a re-run continues from index 3. This matches the source-index idempotency.
- **D15 — CONTEXT.md term in house style:** add a new "Follow-up Issue Creation" term, positioned AFTER "Follow-up Request Validation" (#86's term) and BEFORE "Duplicate-Dispatch Guard". The docs guard pins position + presence + four anchor strings.
- **D16 — no migration (state.rs frozen):** all new persistence rides on the Workpad's `WorkpadClaim` JSON. No schema_version bump, no new table, no JobRow change. Phase-2c state substrate stays byte-frozen.
- **D17 — `FollowUpKind` is reused from `stage.rs`:** the existing closed enum `Blocking | NonBlocking` is already pub. The new `FollowUpEvidence` uses it directly. No new kind enum.

## Adversarial Hardening (applied 2026-05-25 BEFORE Task 1)

Per the [[issue-86-91-workflow]] pipeline, the initial plan was reviewed by an adversarial subagent against the actual checked-out worktree (origin/main 4daf83b — post-#86-merge). The subagent surfaced 3 CRITICAL + 7 IMPORTANT + 5 MINOR defects. Each is fixed below as a typed Decision that supersedes the original. The original commit + this hardening commit are the "plan==code" baseline the implementer reads.

- **D-CR1 — `validate_all_follow_up_requests_with_kind` MUST reuse the evidence returned by `validate_follow_up_request`, not double-extract `depends_on`:** the original Task 1.4 sketch called `let _ = validate_follow_up_request(r)?;` then re-called `extract_dependency_hints(&r.body)` — discarding the first call's `NonBlockingFollowUpEvidence` (which already carries `title`/`labels`/`depends_on`). **Fix:** Task 1.4 body is now:
  ```rust
  let evidence = validate_follow_up_request(r).map_err(|e| (i, e))?;
  out.push(FollowUpEvidence {
      kind: r.kind,
      title: evidence.title,
      body: r.body.clone(),
      labels: evidence.labels,
      depends_on: evidence.depends_on,
      blocks_current_job: r.blocks_current_job,
  });
  ```
  Eliminates duplicate work + drift risk.

- **D-CR2 — `WorkpadClaim` struct-literal sites are 14 total, NOT 13; the plan's File-Structure enumeration uses stale line numbers and misses `plan_gate.rs:1590`:** verified by `grep -rn "WorkpadClaim {" crates/master/{src,tests}/`. The authoritative list (line numbers as of origin/main 4daf83b — implementer MUST re-grep at execution because Task 2 inserts content that shifts subsequent line numbers):
  1. `crates/master/src/claim.rs:85` (block_invalid_workflow)
  2. `crates/master/src/claim.rs:160` (claim_issue)
  3. `crates/master/src/pending_attach.rs:941` (sample_claim test helper)
  4. `crates/master/src/plan_gate.rs:515` (write_workpad — Task 3.3 rewrites the signature here AND the literal)
  5. **`crates/master/src/plan_gate.rs:1590`** (a SECOND literal — NOT in original plan; needs the additive two lines, NO signature change)
  6. `crates/master/src/pr_lifecycle.rs:401` (write_pr_workpad)
  7. `crates/master/src/reconcile_guard.rs:983` (pr_opened_claim test helper)
  8. `crates/master/src/reconcile_guard.rs:1149` (inline; original plan said "1162" — drift)
  9. `crates/master/src/restart_recovery.rs:414` (test helper)
  10. `crates/master/src/workpad.rs:486` (claim() test helper — Task 2.6 updates)
  11. `crates/master/tests/dispatch_lifecycle.rs:1006`
  12. `crates/master/tests/pending_attach_lifecycle.rs:122`
  13. `crates/master/tests/recovery_smoke.rs:115`
  14. `crates/master/tests/restart_recovery_lifecycle.rs:48`
  
  The original plan also referenced `crates/master/tests/follow_up_request_validation.rs` as a 14th site — that was wrong (file uses an `Fx` builder, not an inline `WorkpadClaim { ... }` literal). Dropped.
  
  Each site adds EXACTLY two lines `follow_up_evidence: vec![],` and `created_follow_ups: vec![],` at the end of the struct-literal init. Verified by `cargo build --workspace` clean post-edit.

- **D-CR3 — Task 6.5 CLI integration is clap v4 derive, NOT clap v2 builder:** verified at `crates/master/src/main.rs:4-30` (uses `#[derive(Parser)]` + `#[derive(Subcommand)] enum Commands { ... }`). **Fix:** Task 6.5 is rewritten below. The new CLI verb becomes a new variant on the `Commands` enum:
  ```rust
  /// Issue #87: read the parent Workpad's follow_up_evidence and create
  /// linked GitHub follow-up issues for any not already in created_follow_ups.
  CreateFollowUpIssues {
      #[arg(value_name = "issue-number")]
      issue_number: u64,
      #[arg(long, value_name = "PATH", default_value = ".")]
      repo_path: std::path::PathBuf,
  },
  ```
  And the dispatch arm in `main()`:
  ```rust
  Commands::CreateFollowUpIssues { issue_number, repo_path } => {
      run_create_follow_up_issues_cli(issue_number, &repo_path).await?;
  }
  ```
  (Read the surrounding `Commands` enum variants in `main.rs` to confirm field names + types; e.g., `ClaimIssue` has `issue_number: u64` and `repo_path: PathBuf` per the same idiom.)

- **D-IMP4 — D5/Task 5.3 contradiction on `--repo` vs `current_dir`: keep `--repo <slug>`, drop the "no `--repo`" claim:** original D5 said "no `--repo` flag — `gh` infers from cwd" while Task 5.3 code passed `--repo <slug>`. **Fix:** D5 is rewritten: "`gh issue create --repo <slug>` is the SOLE mutation; the slug is resolved once via `gh repo view` in `GhFollowUpIssueCreator::from_repo_path` (matching the `GhWorkpadStore::from_repo_path` precedent) and stored on the struct. `current_dir` is set during the slug-resolution step ONLY; `gh issue create` runs without `current_dir` (the explicit `--repo` flag is sufficient and is robust against the CLI being invoked from any working directory). Failure → propagate `anyhow::bail!` with the gh stderr."

- **D-IMP5 — `extract_acceptance_criteria` accepts uppercase `[X]` and asterisk-bullet variants:** original predicate only matched `- [ ]` / `- [x]`. **Fix:** Task 5.3's `extract_acceptance_criteria` is updated:
  ```rust
  fn extract_acceptance_criteria(body: &str) -> Vec<String> {
      let mut out = Vec::new();
      for line in body.lines() {
          let trimmed = line.trim_start();
          let is_checklist = trimmed.starts_with("- [ ]")
              || trimmed.starts_with("- [x]")
              || trimmed.starts_with("- [X]")
              || trimmed.starts_with("* [ ]")
              || trimmed.starts_with("* [x]")
              || trimmed.starts_with("* [X]");
          if is_checklist {
              out.push(line.to_string());
          }
      }
      out
  }
  ```
  Task 5.4 gains ONE additional test `extract_acceptance_criteria_accepts_uppercase_X_and_asterisk_bullets`:
  ```rust
  #[test]
  fn extract_acceptance_criteria_accepts_uppercase_X_and_asterisk_bullets() {
      let body = "prose\n- [X] caps\n* [ ] star\n* [x] star-done\n* [X] STAR CAPS";
      let ac = extract_acceptance_criteria(body);
      assert_eq!(ac, vec![
          "- [X] caps".to_string(),
          "* [ ] star".to_string(),
          "* [x] star-done".to_string(),
          "* [X] STAR CAPS".to_string(),
      ]);
  }
  ```

- **D-IMP6 — document idempotency invariant in D4:** D4 is extended: "Idempotency is sound IFF the Plan stage runs at most once per claim lifecycle. The dispatch-guard #51 (`reconcile_guard.rs::classify_dispatch`) guarantees this — a `Blocked(BlockingDependencyUnresolved)` outcome leaves the durable `JobRow.state = blocked`, and the next dispatch is rejected until an operator transitions the job. If a future slice (#90 dedup or beyond) enables a Plan-stage replan, that slice MUST EITHER content-hash-dedup the existing `created_follow_ups` against the new evidence OR seed-write `created_follow_ups: vec![]` on Plan re-entry to invalidate stale `source_index` references."

- **D-IMP7 — document `CreatedFollowUp.kind` mirror invariant in D3:** D3 is extended: "**INVARIANT**: `CreatedFollowUp.kind == follow_up_evidence[source_index].kind`. The two are written atomically by `run_create_follow_up_issues` from the same evidence entry; the field is mirrored for `render_workpad_body` convenience (avoids cross-reference on every render). A future slice that reorders or rewrites `follow_up_evidence` MUST also update the mirror or drop the linkage. Verified by `ac3_workpad_records_kind_and_references`."

- **D-IMP8 — Task 3.3's `write_workpad` body sketch is expanded to show all 13 existing fields + 2 new:** the original sketch elided the existing fields with `// ... existing fields unchanged ...`. **Fix:** the implementer reads the current `write_workpad` (around `plan_gate.rs:515-533`) and the rewritten body shows the FULL field list explicitly:
  ```rust
  let claim = WorkpadClaim {
      job_id: job.job_id.clone(),
      attempt_id: job.attempt_id.clone(),
      issue_number: job.issue_number as u64,
      state,
      workflow_ref: job.workflow_ref.clone(),
      workflow_hash: job.workflow_hash.clone(),
      account: job.account.clone(),
      lane: job.lane.clone(),
      stage: stage.to_string(),
      updated_at: now(),
      last_heartbeat_at: job.last_heartbeat_at.clone(),
      blocked: reason.map(|(code, offending, action)| BlockedInfo {
          reason: code.to_string(),
          offending,
          human_action: action,
      }),
      non_blocking_follow_ups,
      follow_up_evidence,    // NEW (#87)
      created_follow_ups,    // NEW (#87)
  };
  ```
  No existing field is removed or renamed.

- **D-IMP9 — body fence-injection is accepted risk; documented in D7:** D7 is extended: "The created issue's `body` interpolates `evidence.body` verbatim — markdown fences or section headers in the agent's body propagate to the issue. The #86 validation contract (non-empty body) is the only sanitization; deeper escaping is deferred (out of scope for #87). Agents emitting confusing markdown are responsible for the output. #90 may layer content-aware escaping if the operator-facing rendering becomes noisy."

- **D-IMP10 — `gh issue create --body-file <tmp>` instead of `--body <string>`:** the workpad.rs `write_body_tmp` pattern (lines ~329-335) IS the established idiom for embedding bodies via `gh`. **Fix:** Task 5.3's `GhFollowUpIssueCreator::create_issue` rewritten to use `tempfile::NamedTempFile` + `--body-file <path>`:
  ```rust
  use std::io::Write as _;
  // ... inside spawn_blocking ...
  let mut tmp = tempfile::NamedTempFile::new().context("follow-up body tempfile")?;
  tmp.write_all(body.as_bytes()).context("write follow-up body")?;
  tmp.flush().context("flush follow-up body")?;
  let mut args: Vec<String> = vec![
      "issue".into(),
      "create".into(),
      "--repo".into(),
      repo.clone(),
      "--title".into(),
      title,
      "--body-file".into(),
      tmp.path().display().to_string(),
  ];
  for lbl in &labels {
      args.push("--label".into());
      args.push(lbl.clone());
  }
  let out = std::process::Command::new("gh")
      .args(&args)
      .output()
      .with_context(|| format!("spawning gh issue create on {repo}"))?;
  // ... existing stdout parsing ...
  // tmp drops here (after gh exits) — the file is unlinked cleanly.
  ```
  The tempfile lives until end-of-scope (`drop`), so the path is valid through the `gh` exec. Matches the `write_body_tmp` precedent.

- **D-MIN11 — Task 5.3 references `gh pr create` in `pr_lifecycle.rs` as the structural model:** the existing `pr_lifecycle.rs` `gh pr create` invocation is the closest analog (spawn_blocking, `--title`/`--body-file`, stdout-URL parsing). Add a 1-line cross-reference comment to `GhFollowUpIssueCreator::create_issue`: `// Mirrors the pr_lifecycle::gh pr create pattern (spawn_blocking + --body-file + stdout URL parse).`

- **D-MIN15 — docs guard strengthens position assertion: `fic < ddg`:** Task 8.1's guard is extended to also check the new term appears BEFORE `**Duplicate-Dispatch Guard**:`:
  ```rust
  let ddg = s.find("**Duplicate-Dispatch Guard**:")
      .expect("CONTEXT.md must define 'Duplicate-Dispatch Guard'");
  assert!(
      fic < ddg,
      "'Follow-up Issue Creation' must appear BEFORE 'Duplicate-Dispatch Guard' (fic={fic}, ddg={ddg})"
  );
  ```

## File Structure

**New files:**
- `crates/master/src/follow_up_issue_creation.rs` — new pure module + async trait + production impl + test fake + co-located unit tests.
- `crates/master/tests/follow_up_issue_creation.rs` — acceptance integration tests through the new CLI verb path.
- `docs/superpowers/plans/2026-05-25-issue-87-master-owned-follow-up-issue-creation.md` — this plan.

**Modified files (all additive, no semantic removals):**
- `crates/master/src/lib.rs` — add `pub mod follow_up_issue_creation;`.
- `crates/master/src/follow_up_validation.rs` — add the new `FollowUpEvidence` struct + a helper `validate_all_follow_up_requests_with_kind` that returns `Vec<FollowUpEvidence>` (the richer view; the existing `validate_all_follow_up_requests` stays for #86 backward-compat).
- `crates/master/src/workpad.rs` — add two new optional fields to `WorkpadClaim`: `follow_up_evidence: Vec<FollowUpEvidence>` and `created_follow_ups: Vec<CreatedFollowUp>` (both with `#[serde(default, skip_serializing_if = "Vec::is_empty")]`). Extend `render_workpad_body` to append the `## Created Follow-Ups` section when populated.
- `crates/master/src/plan_gate.rs` — extend `run_plan_stage` to populate `follow_up_evidence` (BOTH kinds, on both Proceed AND Blocked-by-follow-up) AND `non_blocking_follow_ups` (existing #86 path, unchanged behavior). Update `write_workpad` signature to accept the new arg.
- `crates/master/src/main.rs` — add the new CLI verb `create-follow-up-issues` + its handler.
- `crates/master/tests/docs.rs` — add `context_defines_follow_up_issue_creation_after_follow_up_request_validation` docs guard.
- `CONTEXT.md` — add the new "Follow-up Issue Creation" term in house style.

**WorkpadClaim struct-literal sites that need `follow_up_evidence: vec![],` + `created_follow_ups: vec![],` (mirror #86's D-CR2 enumeration):**
1. `crates/master/src/claim.rs:107` (block_invalid_workflow) — verify exact line by `grep`.
2. `crates/master/src/claim.rs:172` (claim_issue).
3. `crates/master/src/pending_attach.rs:954` (sample_claim test helper).
4. `crates/master/src/plan_gate.rs::write_workpad` (the function that builds the claim — needs signature update too).
5. `crates/master/src/plan_gate.rs::write_master_pending_workpad` (or whatever the Execute/Verify-side site is called).
6. `crates/master/src/pr_lifecycle.rs:418` (write_pr_workpad).
7. `crates/master/src/reconcile_guard.rs:996, 1162` (test helper + inline).
8. `crates/master/src/restart_recovery.rs:427` (test helper).
9. `crates/master/src/workpad.rs::claim()` (test helper).
10. `crates/master/tests/dispatch_lifecycle.rs:1019`.
11. `crates/master/tests/pending_attach_lifecycle.rs:135`.
12. `crates/master/tests/recovery_smoke.rs:128`.
13. `crates/master/tests/restart_recovery_lifecycle.rs:61`.
14. `crates/master/tests/follow_up_request_validation.rs` (the #86 acceptance file — its `Fx` fixture uses inline struct literal? confirm by reading).

Each site adds EXACTLY TWO lines: `follow_up_evidence: vec![],` and `created_follow_ups: vec![],`. Verified by `cargo build --workspace` clean.

**Byte-frozen files:**
- `crates/master/src/state.rs` (no schema change).
- `crates/master/src/reconciliation.rs`, `dispatch_guard.rs`, `dispatch.rs`, `worker_recovery.rs`, `stage_output_trust.rs`, `execute_handoff.rs`, `verify.rs`, `workflow.rs`, `lane.rs`.
- `crates/master/src/gate_stage` body (Plan Gate D-CR1 boundary from #86).
- `scripts/test/slice71_e2e.sh`..`slice77_e2e.sh` (merged Phase-2c smokes).
- The merged #86 file `crates/master/src/follow_up_validation.rs` is touched additively (NEW struct + NEW helper); existing `FollowUpRejection`, `NonBlockingFollowUpEvidence`, `validate_all_follow_up_requests`, the 4 pure validators all stay byte-identical.

**Baseline gate (origin/main 4daf83b):** `cargo test --workspace` = 847 passed, 0 failed, 1 ignored. Post-#87 expected: 847 + (new co-located creator unit tests ≈ 20) + (new integration tests ≈ 8) + (new docs guard 1) + (extension of existing tests for the new fields ≈ 4) ≈ **880 passed, 0 failed, 1 ignored**.

---

## Task 1: New `FollowUpEvidence` struct + `validate_all_follow_up_requests_with_kind` helper

**Files:**
- Modify: `crates/master/src/follow_up_validation.rs` — add the new struct + helper + tests.

**Goal:** Land the richer carry-forward struct + the new validation helper that returns it (alongside the existing `NonBlockingFollowUpEvidence` path). Pure, no I/O.

- [ ] **Step 1.1: Write the failing test for `FollowUpEvidence` round-trip**

Append to the `#[cfg(test)] mod tests` block in `crates/master/src/follow_up_validation.rs`:

```rust
    #[test]
    fn follow_up_evidence_round_trips_through_json() {
        let e = FollowUpEvidence {
            kind: FollowUpKind::Blocking,
            title: "ship #99".into(),
            body: "Required dependency.\nDepends-on: #99".into(),
            labels: vec!["dependency".into()],
            depends_on: vec!["#99".into()],
            blocks_current_job: true,
        };
        let s = serde_json::to_string(&e).unwrap();
        let back: FollowUpEvidence = serde_json::from_str(&s).unwrap();
        assert_eq!(back, e);

        // deny_unknown_fields rejects extra keys.
        let bad = r#"{"kind":"blocking","title":"x","body":"y","labels":[],"depends_on":[],"blocks_current_job":false,"sneaky":1}"#;
        let err = serde_json::from_str::<FollowUpEvidence>(bad).expect_err("extra");
        assert!(err.to_string().contains("sneaky"));
    }

    #[test]
    fn validate_all_follow_up_requests_with_kind_returns_both_kinds_in_source_order() {
        let reqs = vec![
            req(
                FollowUpKind::NonBlocking,
                "nb1",
                "body1\nDepends-on: #1",
                vec![],
                false,
            ),
            req(FollowUpKind::Blocking, "b1", "body2", vec!["dep".into()], true),
            req(
                FollowUpKind::NonBlocking,
                "nb2",
                "body3",
                vec!["nb".into()],
                false,
            ),
        ];
        let v = validate_all_follow_up_requests_with_kind(&reqs).expect("ok");
        assert_eq!(v.len(), 3, "every kind carries forward");
        assert_eq!(v[0].kind, FollowUpKind::NonBlocking);
        assert_eq!(v[0].title, "nb1");
        assert_eq!(v[0].body, "body1\nDepends-on: #1");
        assert_eq!(v[0].depends_on, vec!["#1"]);
        assert_eq!(v[1].kind, FollowUpKind::Blocking);
        assert_eq!(v[1].blocks_current_job, true);
        assert_eq!(v[1].labels, vec!["dep"]);
        assert_eq!(v[2].kind, FollowUpKind::NonBlocking);

        // First rejection short-circuits and returns (index, kind).
        let bad = vec![
            req(FollowUpKind::Blocking, "ok", "body", vec![], true),
            req(FollowUpKind::NonBlocking, "", "body", vec![], false),
        ];
        assert_eq!(
            validate_all_follow_up_requests_with_kind(&bad),
            Err((1, FollowUpRejection::EmptyTitle))
        );
    }

    #[test]
    fn validate_all_with_kind_runs_same_first_match_wins_precedence_per_entry() {
        // Title → body → labels → dep hints, per request.
        let r = req(
            FollowUpKind::Blocking,
            "  ",        // empty title
            "fine body", // OK
            vec!["-bad".into()], // would be unsafe_label
            true,
        );
        assert_eq!(
            validate_all_follow_up_requests_with_kind(&vec![r]),
            Err((0, FollowUpRejection::EmptyTitle))
        );
    }
```

- [ ] **Step 1.2: Run the tests to verify they fail (struct/function not defined)**

```bash
cargo test --package overmind --lib follow_up_validation::tests::follow_up_evidence_round_trips_through_json 2>&1 | tail -10
```

Expected: compile errors `cannot find type 'FollowUpEvidence'` + `cannot find function 'validate_all_follow_up_requests_with_kind'`.

- [ ] **Step 1.3: Add the `FollowUpEvidence` struct**

Add to `crates/master/src/follow_up_validation.rs` BEFORE the existing `NonBlockingFollowUpEvidence` (or after — placement is purely stylistic). The struct:

```rust
/// (#87) Richer carry-forward record for ONE validated follow-up
/// request — captures the `kind` discriminant AND the original body
/// text (the existing [`NonBlockingFollowUpEvidence`] dropped both for
/// #86's narrower scope). The master's follow-up-issue creator
/// ([`crate::follow_up_issue_creation`]) consumes this from durable
/// Workpad state to render the created GitHub issue title/body/labels
/// and select the kind-driven dependency rendering.
///
/// `serde(deny_unknown_fields)` ensures forward-compat parsing fails
/// loud on stray keys. The struct mirrors the locked
/// [`crate::stage::FollowUpRequest`] shape except for the dropped
/// invalid-source data (every entry is post-validation, so every field
/// is canonical).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FollowUpEvidence {
    pub kind: crate::stage::FollowUpKind,
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
    pub depends_on: Vec<String>,
    pub blocks_current_job: bool,
}
```

- [ ] **Step 1.4: Add the `validate_all_follow_up_requests_with_kind` helper**

Below the existing `validate_all_follow_up_requests` function in `follow_up_validation.rs`:

```rust
/// (#87) Like [`validate_all_follow_up_requests`] but returns the
/// richer [`FollowUpEvidence`] view for EVERY entry (both blocking and
/// non-blocking). Same first-match-wins precedence per entry; same
/// `Err((index, FollowUpRejection))` short-circuit. The Plan Gate
/// (`run_plan_stage`) calls BOTH this and the original helper in
/// parallel — the original drives the #86 narrower `non_blocking_
/// follow_ups` carry-forward; this drives the #87 richer
/// `follow_up_evidence` carry-forward.
pub fn validate_all_follow_up_requests_with_kind(
    reqs: &[FollowUpRequest],
) -> Result<Vec<FollowUpEvidence>, (usize, FollowUpRejection)> {
    let mut out: Vec<FollowUpEvidence> = Vec::new();
    for (i, r) in reqs.iter().enumerate() {
        // Reuse the same per-entry validation chain (title → body →
        // labels → dependency hints). On success, project to the
        // richer evidence shape.
        let _ = validate_follow_up_request(r).map_err(|e| (i, e))?;
        // Re-extract the dependency hints (validate_follow_up_request
        // already validated them; re-extract is cheap and pure).
        let depends_on = extract_dependency_hints(&r.body).map_err(|e| (i, e))?;
        out.push(FollowUpEvidence {
            kind: r.kind,
            title: r.title.clone(),
            body: r.body.clone(),
            labels: r.labels.clone(),
            depends_on,
            blocks_current_job: r.blocks_current_job,
        });
    }
    Ok(out)
}
```

- [ ] **Step 1.5: Run the tests to verify they pass**

```bash
cargo test --package overmind --lib follow_up_validation:: 2>&1 | tail -10
```

Expected: 17 (#86 pre-existing) + 3 (new) = 20 passed.

- [ ] **Step 1.6: Build + clippy + fmt clean**

```bash
cargo build --workspace --release --locked
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

Expected: all green.

- [ ] **Step 1.7: Commit**

```bash
git add crates/master/src/follow_up_validation.rs docs/superpowers/plans/2026-05-25-issue-87-master-owned-follow-up-issue-creation.md
git commit -m "Issue 87: plan + FollowUpEvidence + validate_all_follow_up_requests_with_kind (richer carry-forward view)"
```

---

## Task 2: `WorkpadClaim.follow_up_evidence` field + `CreatedFollowUp` struct + `WorkpadClaim.created_follow_ups` field

**Files:**
- Modify: `crates/master/src/follow_up_issue_creation.rs` — define `CreatedFollowUp` (this new module is created NOW even though the rest of its content lands in Task 3).
- Modify: `crates/master/src/lib.rs` — add `pub mod follow_up_issue_creation;`.
- Modify: `crates/master/src/workpad.rs` — add the two new optional fields on `WorkpadClaim`.

**Goal:** Land the new Workpad fields + the new module skeleton. No GitHub I/O yet.

- [ ] **Step 2.1: Create the new module with the `CreatedFollowUp` struct**

Create `crates/master/src/follow_up_issue_creation.rs`:

```rust
//! Follow-up Issue Creation — Issue #87.
//!
//! The master-owned async seam that turns validated [`FollowUpEvidence`]
//! entries (recorded on the parent Workpad by #86's Plan Gate pass)
//! into real GitHub issues, linked to the parent via the issue body.
//! Agents do NOT create issues — every mutation to GitHub goes through
//! this module's [`FollowUpIssueCreator`] trait (production:
//! [`GhFollowUpIssueCreator`] shells `gh issue create`; tests:
//! [`FakeFollowUpIssueCreator`] is in-memory).
//!
//! Idempotency is by source-index alignment: the orchestrator iterates
//! the durable `follow_up_evidence` Vec and skips any index already
//! recorded on `created_follow_ups`. Content-based dedup (the same
//! follow-up request seen twice across stages) is #90's scope.

use serde::{Deserialize, Serialize};

/// (#87) The Workpad record of ONE master-created follow-up GitHub
/// issue. Persisted on the parent Workpad's `WorkpadClaim.created_
/// follow_ups: Vec<CreatedFollowUp>` field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreatedFollowUp {
    /// Index into the parent's `follow_up_evidence: Vec<FollowUpEvidence>`
    /// that this issue was created from. Drives source-index
    /// idempotency on re-run.
    pub source_index: usize,
    /// The created child issue's GitHub issue number.
    pub issue_number: u64,
    /// The created child issue's full URL (as returned by
    /// `gh issue create` on stdout).
    pub issue_url: String,
    /// Mirrors `follow_up_evidence[source_index].kind` for convenience
    /// (so callers don't need to cross-reference).
    pub kind: crate::stage::FollowUpKind,
    /// RFC3339-millis timestamp of creation, matching the rest of the
    /// crate's timestamp idiom.
    pub created_at: String,
}
```

- [ ] **Step 2.2: Wire the module into `lib.rs`**

Modify `crates/master/src/lib.rs`. Add ONE line in alphabetical order:

```rust
pub mod follow_up_issue_creation;
```

(Position: between `follow_up_validation` and `heartbeat`.)

- [ ] **Step 2.3: Write the failing test for the two new `WorkpadClaim` fields**

In `crates/master/src/workpad.rs` `#[cfg(test)] mod workpad_tests`, append:

```rust
    #[test]
    fn workpad_claim_round_trips_with_follow_up_evidence_and_created_follow_ups_fields() {
        let mut c = claim();
        c.follow_up_evidence = vec![
            crate::follow_up_validation::FollowUpEvidence {
                kind: crate::stage::FollowUpKind::Blocking,
                title: "ship #99".into(),
                body: "Body.\nDepends-on: #99".into(),
                labels: vec!["dep".into()],
                depends_on: vec!["#99".into()],
                blocks_current_job: true,
            },
        ];
        c.created_follow_ups = vec![
            crate::follow_up_issue_creation::CreatedFollowUp {
                source_index: 0,
                issue_number: 100,
                issue_url: "https://github.com/owner/repo/issues/100".into(),
                kind: crate::stage::FollowUpKind::Blocking,
                created_at: "2026-05-25T00:00:00Z".into(),
            },
        ];
        let s = serde_json::to_string(&c).unwrap();
        assert!(s.contains("follow_up_evidence"));
        assert!(s.contains("created_follow_ups"));
        let back: WorkpadClaim = serde_json::from_str(&s).unwrap();
        assert_eq!(back.follow_up_evidence.len(), 1);
        assert_eq!(back.follow_up_evidence[0].title, "ship #99");
        assert_eq!(back.created_follow_ups.len(), 1);
        assert_eq!(back.created_follow_ups[0].issue_number, 100);
    }

    #[test]
    fn workpad_claim_empty_follow_up_evidence_and_created_follow_ups_are_omitted_on_serialize() {
        // skip_serializing_if = "Vec::is_empty" — byte-stable with
        // merged #86 Workpad bodies (which carry neither field).
        let c = claim();
        assert!(c.follow_up_evidence.is_empty());
        assert!(c.created_follow_ups.is_empty());
        let s = serde_json::to_string(&c).unwrap();
        assert!(!s.contains("follow_up_evidence"));
        assert!(!s.contains("created_follow_ups"));
    }
```

- [ ] **Step 2.4: Run the test to verify it fails (field not defined)**

```bash
cargo test --package overmind --lib workpad::workpad_tests::workpad_claim_round_trips_with_follow_up_evidence_and_created_follow_ups_fields 2>&1 | tail -10
```

Expected: `no field 'follow_up_evidence' on type 'WorkpadClaim'`.

- [ ] **Step 2.5: Add the two new fields to `WorkpadClaim`**

In `crates/master/src/workpad.rs`, AFTER the existing `non_blocking_follow_ups` field (added in #86) and BEFORE the closing `}` of the struct:

```rust
    /// (#87) Richer carry-forward for both blocking and non-blocking
    /// follow-up requests parsed off the Plan stage output. Populated
    /// by `run_plan_stage` in parallel with `non_blocking_follow_ups`
    /// (#86 backward-compat). Read by the follow-up-issue creator
    /// (#87 CLI verb `create-follow-up-issues`) to render and
    /// `gh issue create` the child GitHub issues. Empty + skip-if-empty
    /// keeps merged-#86 Workpad bodies byte-stable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub follow_up_evidence: Vec<crate::follow_up_validation::FollowUpEvidence>,
    /// (#87) The master's record of follow-up GitHub issues already
    /// created from this Workpad's `follow_up_evidence`. The orchestrator
    /// uses `source_index` alignment to skip already-created entries
    /// on re-run (source-index idempotency). Empty + skip-if-empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub created_follow_ups: Vec<crate::follow_up_issue_creation::CreatedFollowUp>,
```

- [ ] **Step 2.6: Update the test helper `claim()` to default the two new fields**

Find `fn claim()` in `mod workpad_tests`. ADD two lines to the struct-literal init:

```rust
            follow_up_evidence: vec![],
            created_follow_ups: vec![],
```

- [ ] **Step 2.7: Run the tests to verify they pass**

```bash
cargo test --package overmind --lib workpad::workpad_tests 2>&1 | tail -10
```

Expected: pre-existing workpad tests + 2 new = all pass.

- [ ] **Step 2.8: Commit**

```bash
git add crates/master/src/follow_up_issue_creation.rs crates/master/src/lib.rs crates/master/src/workpad.rs
git commit -m "Issue 87: workpad — follow_up_evidence + created_follow_ups fields (additive, skip-if-empty); follow_up_issue_creation module + CreatedFollowUp"
```

---

## Task 3: Update all 13 `WorkpadClaim { ... }` struct-literal sites + `plan_gate.rs::write_workpad` signature

**Files:**
- Modify each of the 13+ `WorkpadClaim { ... }` struct-literal sites enumerated in the File Structure section.
- Modify: `crates/master/src/plan_gate.rs::write_workpad` to accept and thread the two new fields.

**Goal:** Make the workspace compile after Task 2 (which added two required-on-construction fields to `WorkpadClaim`). Each site adds exactly two lines.

- [ ] **Step 3.1: Confirm the build fails with the expected "missing field" errors**

```bash
cargo build --workspace --release --locked 2>&1 | grep "missing field" | head -20
```

Expected: ~13 errors, one per `WorkpadClaim { ... }` site.

- [ ] **Step 3.2: Add the two lines at every site**

For EACH of the 13 sites (see File Structure D-CR2-style enumeration above — find the current line numbers with `grep -n "WorkpadClaim {" crates/`), ADD two lines `follow_up_evidence: vec![],` and `created_follow_ups: vec![],` at the end of the struct-literal init (before the closing `}`). NO other change to those files.

The `plan_gate.rs::write_workpad` site is more substantive — see Step 3.3.

- [ ] **Step 3.3: Update `write_workpad` signature + body to thread the two new fields**

In `crates/master/src/plan_gate.rs`, modify `write_workpad`:

```rust
async fn write_workpad(
    store: &dyn WorkpadStore,
    job: &crate::state::JobRow,
    state: WorkpadState,
    stage: &str,
    reason: Option<(&str, String, String)>,
    // (#86) gemini-G1 preservation semantics:
    // - Some(v) — SET; Plan Gate outcome write uses this.
    // - None    — PRESERVE prior; Execute/Verify writes use this.
    non_blocking_follow_ups: Option<
        Vec<crate::follow_up_validation::NonBlockingFollowUpEvidence>,
    >,
    // (#87) Same semantics for the richer richer carry-forward.
    follow_up_evidence: Option<
        Vec<crate::follow_up_validation::FollowUpEvidence>,
    >,
    // (#87) Same semantics for the created-follow-ups record.
    created_follow_ups: Option<
        Vec<crate::follow_up_issue_creation::CreatedFollowUp>,
    >,
) -> Result<()> {
    let non_blocking_follow_ups = match non_blocking_follow_ups {
        Some(v) => v,
        None => preserved_non_blocking_follow_ups(store, job.issue_number as u64).await?,
    };
    let follow_up_evidence = match follow_up_evidence {
        Some(v) => v,
        None => preserved_follow_up_evidence(store, job.issue_number as u64).await?,
    };
    let created_follow_ups = match created_follow_ups {
        Some(v) => v,
        None => preserved_created_follow_ups(store, job.issue_number as u64).await?,
    };
    let claim = WorkpadClaim {
        job_id: job.job_id.clone(),
        // ... existing fields unchanged ...
        non_blocking_follow_ups,
        follow_up_evidence,
        created_follow_ups,
    };
    // ... rest of the function unchanged ...
}
```

Also add the two new preservation helpers next to the existing `preserved_non_blocking_follow_ups`:

```rust
async fn preserved_follow_up_evidence(
    store: &dyn WorkpadStore,
    issue: u64,
) -> Result<Vec<crate::follow_up_validation::FollowUpEvidence>> {
    let Some(wp) = store.find(issue).await? else {
        return Ok(Vec::new());
    };
    let Some(json) = crate::workpad::extract_json_block(&wp.body) else {
        return Ok(Vec::new());
    };
    match serde_json::from_str::<WorkpadClaim>(&json) {
        Ok(claim) => Ok(claim.follow_up_evidence),
        Err(_) => Ok(Vec::new()),
    }
}

async fn preserved_created_follow_ups(
    store: &dyn WorkpadStore,
    issue: u64,
) -> Result<Vec<crate::follow_up_issue_creation::CreatedFollowUp>> {
    let Some(wp) = store.find(issue).await? else {
        return Ok(Vec::new());
    };
    let Some(json) = crate::workpad::extract_json_block(&wp.body) else {
        return Ok(Vec::new());
    };
    match serde_json::from_str::<WorkpadClaim>(&json) {
        Ok(claim) => Ok(claim.created_follow_ups),
        Err(_) => Ok(Vec::new()),
    }
}
```

- [ ] **Step 3.4: Update ALL `write_workpad(...)` call sites** to pass the two new args

There are 6 sites in `plan_gate.rs` (Plan Gate seed, Plan Gate outcome, Execute pre, Execute outcome, Verify pre, Verify outcome). The Plan Gate outcome write SETS `follow_up_evidence` to the new richer Vec (computed alongside `non_blocking_follow_ups`); every other call passes `None` to PRESERVE.

Apply the new-arg threading in this order at each site (the carry-forward param order is non_blocking → follow_up_evidence → created_follow_ups). The Plan Gate seed:

```rust
write_workpad(
    store,
    &job,
    WorkpadState::Planning,
    "plan",
    None,
    Some(vec![]),  // non_blocking (seed empty)
    Some(vec![]),  // follow_up_evidence (seed empty)
    Some(vec![]),  // created_follow_ups (seed empty)
)
.await?;
```

The Plan Gate outcome write (after computing `non_blocking` from `validate_all_follow_up_requests` AND computing `follow_up_evidence_vec` from `validate_all_follow_up_requests_with_kind`):

```rust
write_workpad(
    store,
    &job,
    wp_state,
    "plan",
    reason,
    Some(non_blocking),
    Some(follow_up_evidence_vec),
    None,  // PRESERVE created_follow_ups — only the create-follow-up-issues CLI verb sets them
)
.await?;
```

The Execute/Verify pre and outcome writes pass `None` for all three (PRESERVE everything across stages):

```rust
write_workpad(store, &job, ..., None, None, None).await?;
```

- [ ] **Step 3.5: Build clean**

```bash
cargo build --workspace --release --locked 2>&1 | tail -5
cargo test --workspace 2>&1 | grep "test result:" | awk '{p+=$4; f+=$6; i+=$8} END {print p, f, i}'
```

Expected: build green; tests still 847+ (no new tests yet beyond Task 1+2). May lose 0–2 tests if existing tests assert on the field absence — adjust those test assertions to use the new field name where appropriate.

- [ ] **Step 3.6: Commit**

```bash
git add -A
git commit -m "Issue 87: workpad — thread follow_up_evidence + created_follow_ups through all 13 WorkpadClaim sites + write_workpad signature"
```

---

## Task 4: Plan Gate populates `follow_up_evidence` in parallel with `non_blocking_follow_ups`

**Files:**
- Modify: `crates/master/src/plan_gate.rs::run_plan_stage` — compute the new richer Vec and thread it through the Plan-stage outcome write.

**Goal:** When the Plan Gate succeeds OR blocks-by-follow-up, populate the new `follow_up_evidence` field with BOTH kinds of validated follow-ups. The existing `non_blocking_follow_ups` field keeps its #86 behavior (non-blocking subset on Proceed only).

- [ ] **Step 4.1: Write the failing tests for the new carry-forward behavior**

In `crates/master/src/plan_gate.rs::orchestration_tests`, append:

```rust
    #[tokio::test]
    async fn proceed_with_mixed_follow_ups_populates_follow_up_evidence_with_both_kinds() {
        let fx = fixture().await;
        let mut o = injected(StageStatus::Success, None);
        o.follow_up_requests.push(crate::stage::FollowUpRequest {
            kind: crate::stage::FollowUpKind::NonBlocking,
            title: "nb1".into(),
            body: "body1".into(),
            labels: vec![],
            blocks_current_job: false,
        });
        // A second non-blocking — gate still Proceeds.
        o.follow_up_requests.push(crate::stage::FollowUpRequest {
            kind: crate::stage::FollowUpKind::NonBlocking,
            title: "nb2".into(),
            body: "body2\nDepends-on: #42".into(),
            labels: vec!["nb".into()],
            blocks_current_job: false,
        });
        let runner = FakeStageRunner::new(o);
        let g = run(&fx, &runner).await;
        assert_eq!(g, GateOutcome::Proceed);
        let v = workpad_json(&fx).await;
        // #87: follow_up_evidence has BOTH entries.
        let evid = v["follow_up_evidence"].as_array().unwrap();
        assert_eq!(evid.len(), 2);
        assert_eq!(evid[0]["kind"], "non_blocking");
        assert_eq!(evid[0]["title"], "nb1");
        assert_eq!(evid[1]["title"], "nb2");
        assert_eq!(evid[1]["depends_on"], serde_json::json!(["#42"]));
        // #86 non_blocking_follow_ups (narrow subset) also populated.
        let nb = v["non_blocking_follow_ups"].as_array().unwrap();
        assert_eq!(nb.len(), 2);
    }

    #[tokio::test]
    async fn blocking_follow_up_populates_follow_up_evidence_even_though_non_blocking_subset_is_empty() {
        let fx = fixture().await;
        let mut o = injected(StageStatus::Success, None);
        o.follow_up_requests.push(crate::stage::FollowUpRequest {
            kind: crate::stage::FollowUpKind::Blocking,
            title: "ship #99 first".into(),
            body: "Required.\nDepends-on: #99".into(),
            labels: vec!["dep".into()],
            blocks_current_job: true,
        });
        let runner = FakeStageRunner::new(o);
        let g = run(&fx, &runner).await;
        assert_eq!(
            g,
            GateOutcome::Blocked(ReasonCode::BlockingDependencyUnresolved)
        );
        let v = workpad_json(&fx).await;
        // #87: blocking follow-up IS carried forward in follow_up_evidence.
        let evid = v["follow_up_evidence"].as_array().unwrap();
        assert_eq!(evid.len(), 1, "blocking follow-up captured for #87");
        assert_eq!(evid[0]["kind"], "blocking");
        assert_eq!(evid[0]["title"], "ship #99 first");
        assert_eq!(evid[0]["body"], "Required.\nDepends-on: #99");
        assert_eq!(evid[0]["depends_on"], serde_json::json!(["#99"]));
        // #86 non_blocking_follow_ups stays empty (the field's contract
        // is the non-blocking subset, and there are none here).
        assert!(v.get("non_blocking_follow_ups").is_none(), "skip-if-empty");
    }
```

- [ ] **Step 4.2: Run the tests to verify they fail (carry-forward not populated yet)**

Expected: assertion failures (the field is absent or empty in the Workpad JSON).

- [ ] **Step 4.3: Compute and thread `follow_up_evidence` in `run_plan_stage`**

In `crates/master/src/plan_gate.rs::run_plan_stage`, find the section where `non_blocking` is derived from `follow_up_validation` (the post-`gate_plan`-decision block). Extend it to ALSO compute the richer Vec from `validate_all_follow_up_requests_with_kind`:

```rust
    let follow_up_validation_with_kind =
        crate::follow_up_validation::validate_all_follow_up_requests_with_kind(
            &output.follow_up_requests,
        );
    // (#87) On Proceed, carry forward EVERY validated follow-up
    // (both kinds). On Blocked(BlockingDependencyUnresolved), the
    // blocking entries are STILL captured so #87 can create issues
    // for them. On every other outcome, the carry-forward is empty
    // (typed reason already drives operator action).
    let follow_up_evidence_vec = match (&outcome, &follow_up_validation_with_kind) {
        (GateOutcome::Proceed, Ok(v)) => v.clone(),
        (GateOutcome::Blocked(ReasonCode::BlockingDependencyUnresolved), Ok(v)) => v.clone(),
        _ => Vec::new(),
    };
    write_workpad(
        store,
        &job,
        wp_state,
        "plan",
        reason,
        Some(non_blocking),
        Some(follow_up_evidence_vec),
        None,
    )
    .await?;
```

- [ ] **Step 4.4: Run the tests to verify they pass**

```bash
cargo test --package overmind --lib plan_gate::orchestration_tests 2>&1 | tail -10
```

Expected: pre-existing + 2 new = all pass.

- [ ] **Step 4.5: Build/clippy/fmt clean**

- [ ] **Step 4.6: Commit**

```bash
git add crates/master/src/plan_gate.rs
git commit -m "Issue 87: gate — populate follow_up_evidence (BOTH kinds) on Proceed and Blocked(BlockingDependencyUnresolved)"
```

---

## Task 5: `FollowUpIssueCreator` trait + production `GhFollowUpIssueCreator` + `FakeFollowUpIssueCreator`

**Files:**
- Modify: `crates/master/src/follow_up_issue_creation.rs` — define the trait + production impl + test fake + co-located tests.

**Goal:** Land the GitHub-issue-creation seam. Production shells `gh issue create`; tests use the in-memory fake. NO orchestration yet (that is Task 6).

- [ ] **Step 5.1: Write the failing test for the `FollowUpIssueCreator` trait shape**

In `crates/master/src/follow_up_issue_creation.rs`, append a `#[cfg(test)] mod tests` block:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::follow_up_validation::FollowUpEvidence;
    use crate::stage::FollowUpKind;

    fn evidence(kind: FollowUpKind, title: &str, body: &str) -> FollowUpEvidence {
        FollowUpEvidence {
            kind,
            title: title.into(),
            body: body.into(),
            labels: vec!["tech-debt".into()],
            depends_on: vec!["#42".into()],
            blocks_current_job: kind == FollowUpKind::Blocking,
        }
    }

    #[tokio::test]
    async fn fake_creator_returns_a_synthetic_issue_number_and_url_per_call() {
        let f = FakeFollowUpIssueCreator::new("Ciscodefran/overmind".into());
        let e = evidence(FollowUpKind::NonBlocking, "clean up later", "Free-form body");
        let r = f.create_issue(86, &e).await.expect("ok");
        // Synthetic but deterministic: the fake assigns issue numbers
        // sequentially starting at 1000.
        assert_eq!(r.issue_number, 1000);
        assert_eq!(
            r.issue_url,
            "https://github.com/Ciscodefran/overmind/issues/1000"
        );
        assert_eq!(r.kind, FollowUpKind::NonBlocking);
        // A second call increments.
        let r2 = f
            .create_issue(86, &evidence(FollowUpKind::Blocking, "blocker", "b"))
            .await
            .expect("ok");
        assert_eq!(r2.issue_number, 1001);
        assert_eq!(r2.kind, FollowUpKind::Blocking);
        // The fake records the per-issue body so tests can assert on it.
        assert_eq!(f.created_count(), 2);
        let body0 = f.body_at(0);
        assert!(body0.contains("## Parent"));
        assert!(body0.contains("## What to build"));
        assert!(body0.contains("Free-form body"));
    }
}
```

- [ ] **Step 5.2: Run the test to verify it fails (`FakeFollowUpIssueCreator` not defined)**

- [ ] **Step 5.3: Implement the trait + production + fake**

Append to `crates/master/src/follow_up_issue_creation.rs` (BEFORE the `#[cfg(test)]` block):

```rust
use anyhow::{Context, Result};
use async_trait::async_trait;

/// (#87) The result of one successful follow-up issue creation. The
/// orchestrator threads this into the parent Workpad's
/// `created_follow_ups: Vec<CreatedFollowUp>` field (after composing
/// the source_index).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedFollowUpResult {
    pub issue_number: u64,
    pub issue_url: String,
    pub kind: crate::stage::FollowUpKind,
}

/// (#87) The provider-agnostic seam for creating a follow-up GitHub
/// issue from a validated [`FollowUpEvidence`]. Production:
/// [`GhFollowUpIssueCreator`] shells `gh issue create`. Tests:
/// [`FakeFollowUpIssueCreator`] is in-memory.
#[async_trait]
pub trait FollowUpIssueCreator: Send + Sync {
    /// Create a new GitHub issue from `evidence` linked to
    /// `parent_issue`. Returns the new issue's number + URL. Errors
    /// only on genuine infra failure (gh down, auth missing, network
    /// timeout); a 4xx from gh is propagated as Err.
    async fn create_issue(
        &self,
        parent_issue: u64,
        evidence: &crate::follow_up_validation::FollowUpEvidence,
    ) -> Result<CreatedFollowUpResult>;
}

/// (#87) Production creator: shells `gh issue create` against the
/// repo the master is operating in. The repo slug is resolved once
/// from `gh repo view`, mirroring `workpad::GhWorkpadStore`.
pub struct GhFollowUpIssueCreator {
    repo: String,
}

impl GhFollowUpIssueCreator {
    pub fn from_repo_path(repo_path: &std::path::Path) -> Result<Self> {
        let out = std::process::Command::new("gh")
            .args([
                "repo",
                "view",
                "--json",
                "nameWithOwner",
                "-q",
                ".nameWithOwner",
            ])
            .current_dir(repo_path)
            .output()
            .context("running `gh repo view` (is gh installed and authenticated?)")?;
        if !out.status.success() {
            anyhow::bail!(
                "`gh repo view` failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        let repo = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if repo.is_empty() {
            anyhow::bail!("`gh repo view` returned an empty repo slug");
        }
        Ok(Self { repo })
    }

    pub fn for_repo(repo: impl Into<String>) -> Self {
        Self { repo: repo.into() }
    }
}

#[async_trait]
impl FollowUpIssueCreator for GhFollowUpIssueCreator {
    async fn create_issue(
        &self,
        parent_issue: u64,
        evidence: &crate::follow_up_validation::FollowUpEvidence,
    ) -> Result<CreatedFollowUpResult> {
        let repo = self.repo.clone();
        let kind = evidence.kind;
        let title = render_issue_title(evidence);
        let body = render_issue_body(parent_issue, evidence);
        let labels = evidence.labels.clone();
        tokio::task::spawn_blocking(move || -> Result<CreatedFollowUpResult> {
            // gh issue create writes the new issue URL to stdout on
            // success. We parse the trailing /N for the issue number.
            let mut args: Vec<String> = vec![
                "issue".into(),
                "create".into(),
                "--repo".into(),
                repo.clone(),
                "--title".into(),
                title,
                "--body".into(),
                body,
            ];
            for lbl in &labels {
                args.push("--label".into());
                args.push(lbl.clone());
            }
            let out = std::process::Command::new("gh")
                .args(&args)
                .output()
                .with_context(|| format!("spawning gh issue create on {repo}"))?;
            if !out.status.success() {
                anyhow::bail!(
                    "gh issue create failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            let url = String::from_utf8_lossy(&out.stdout).trim().to_string();
            // Trailing /N is the new issue number.
            let issue_number: u64 = url
                .rsplit('/')
                .next()
                .and_then(|s| s.parse().ok())
                .with_context(|| format!("could not parse issue number from gh stdout: {url}"))?;
            Ok(CreatedFollowUpResult {
                issue_number,
                issue_url: url,
                kind,
            })
        })
        .await
        .context("spawn_blocking gh issue create")?
    }
}

/// (#87) Pure: render the title for the created GitHub follow-up
/// issue. Prefixed with "Follow-up: " so operators can filter on it.
pub fn render_issue_title(evidence: &crate::follow_up_validation::FollowUpEvidence) -> String {
    format!("Follow-up: {}", evidence.title)
}

/// (#87) Pure: render the body for the created GitHub follow-up
/// issue. Sections in this fixed order: `## Parent`, `## What to
/// build`, `## Acceptance criteria`, `## Blocked by` (last is omitted
/// when `depends_on` is empty). The "What to build" section carries
/// the original `body` verbatim. The "Acceptance criteria" section
/// extracts `- [ ]` checklist items from the body, or emits a
/// placeholder when none are present.
pub fn render_issue_body(
    parent_issue: u64,
    evidence: &crate::follow_up_validation::FollowUpEvidence,
) -> String {
    let mut s = String::new();
    s.push_str(&format!("## Parent\n- #{parent_issue}\n\n"));
    s.push_str(&format!("## What to build\n{}\n\n", evidence.body));
    s.push_str("## Acceptance criteria\n");
    let ac = extract_acceptance_criteria(&evidence.body);
    if ac.is_empty() {
        s.push_str("- [ ] Define acceptance criteria for this follow-up.\n");
    } else {
        for line in ac {
            s.push_str(&line);
            s.push('\n');
        }
    }
    if !evidence.depends_on.is_empty() {
        s.push_str("\n## Blocked by\n");
        for dep in &evidence.depends_on {
            s.push_str(&format!("- {}\n", dep));
        }
    }
    s
}

/// (#87) Pure: extract `- [ ]` / `- [x]` checklist items from the
/// source body. Returns lines verbatim (with leading whitespace and
/// the checkbox). Used by `render_issue_body` to pass AC bullets
/// through to the created issue.
fn extract_acceptance_criteria(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in body.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("- [ ]") || trimmed.starts_with("- [x]") {
            out.push(line.to_string());
        }
    }
    out
}

#[cfg(test)]
pub struct FakeFollowUpIssueCreator {
    repo: String,
    next_id: std::sync::atomic::AtomicU64,
    issued: std::sync::Mutex<Vec<(u64, String)>>, // (parent_issue, body)
}

#[cfg(test)]
impl FakeFollowUpIssueCreator {
    pub fn new(repo: String) -> Self {
        Self {
            repo,
            next_id: std::sync::atomic::AtomicU64::new(1000),
            issued: std::sync::Mutex::new(Vec::new()),
        }
    }
    pub fn created_count(&self) -> usize {
        self.issued.lock().unwrap().len()
    }
    pub fn body_at(&self, idx: usize) -> String {
        self.issued.lock().unwrap()[idx].1.clone()
    }
}

#[cfg(test)]
#[async_trait]
impl FollowUpIssueCreator for FakeFollowUpIssueCreator {
    async fn create_issue(
        &self,
        parent_issue: u64,
        evidence: &crate::follow_up_validation::FollowUpEvidence,
    ) -> Result<CreatedFollowUpResult> {
        let n = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let body = render_issue_body(parent_issue, evidence);
        self.issued.lock().unwrap().push((parent_issue, body));
        Ok(CreatedFollowUpResult {
            issue_number: n,
            issue_url: format!("https://github.com/{}/issues/{}", self.repo, n),
            kind: evidence.kind,
        })
    }
}
```

- [ ] **Step 5.4: Add unit tests for the pure renderers**

Append to the `#[cfg(test)] mod tests` block:

```rust
    #[test]
    fn render_issue_title_prefixes_with_follow_up() {
        let e = evidence(FollowUpKind::NonBlocking, "Migrate config", "body");
        assert_eq!(render_issue_title(&e), "Follow-up: Migrate config");
    }

    #[test]
    fn render_issue_body_includes_parent_what_ac_blocked_by_when_dep_present() {
        let e = FollowUpEvidence {
            kind: FollowUpKind::Blocking,
            title: "x".into(),
            body: "Body text.\n\n- [ ] First AC\n- [x] Done AC\n".into(),
            labels: vec![],
            depends_on: vec!["#42".into(), "owner/repo#7".into()],
            blocks_current_job: true,
        };
        let s = render_issue_body(86, &e);
        assert!(s.contains("## Parent\n- #86"));
        assert!(s.contains("## What to build\nBody text."));
        assert!(s.contains("## Acceptance criteria\n- [ ] First AC\n- [x] Done AC\n"));
        assert!(s.contains("## Blocked by\n- #42\n- owner/repo#7\n"));
    }

    #[test]
    fn render_issue_body_omits_blocked_by_when_dep_empty() {
        let e = FollowUpEvidence {
            kind: FollowUpKind::NonBlocking,
            title: "x".into(),
            body: "body".into(),
            labels: vec![],
            depends_on: vec![],
            blocks_current_job: false,
        };
        let s = render_issue_body(86, &e);
        assert!(!s.contains("## Blocked by"));
    }

    #[test]
    fn render_issue_body_emits_placeholder_ac_when_no_checklist_in_body() {
        let e = FollowUpEvidence {
            kind: FollowUpKind::NonBlocking,
            title: "x".into(),
            body: "Just freeform prose with no checkboxes.".into(),
            labels: vec![],
            depends_on: vec![],
            blocks_current_job: false,
        };
        let s = render_issue_body(86, &e);
        assert!(s.contains("- [ ] Define acceptance criteria for this follow-up."));
    }

    #[test]
    fn extract_acceptance_criteria_returns_only_checklist_lines() {
        let body = "prose\n- [ ] one\nmiddle\n- [x] two\nend";
        let ac = extract_acceptance_criteria(body);
        assert_eq!(ac, vec!["- [ ] one".to_string(), "- [x] two".to_string()]);
    }
```

- [ ] **Step 5.5: Run all module tests**

```bash
cargo test --package overmind --lib follow_up_issue_creation::
```

Expected: 1 (round-trip from Task 2) + 1 (fake creator) + 5 (renderers) = 7 passed.

- [ ] **Step 5.6: Build/clippy/fmt clean**

- [ ] **Step 5.7: Commit**

```bash
git add crates/master/src/follow_up_issue_creation.rs
git commit -m "Issue 87: creator — FollowUpIssueCreator trait + GhFollowUpIssueCreator + FakeFollowUpIssueCreator + pure title/body renderers"
```

---

## Task 6: Orchestrator + new CLI verb `create-follow-up-issues <issue>`

**Files:**
- Modify: `crates/master/src/follow_up_issue_creation.rs` — add the async orchestrator function.
- Modify: `crates/master/src/main.rs` — add the new CLI verb + its handler.

**Goal:** Land the orchestration that reads the parent Workpad, iterates `follow_up_evidence`, calls the creator per entry, writes back the updated Workpad. Idempotent by source-index.

- [ ] **Step 6.1: Write the failing tests for `run_create_follow_up_issues`**

Append to the `mod tests` block in `crates/master/src/follow_up_issue_creation.rs`:

```rust
    use crate::workpad::{FakeWorkpadStore, WorkpadStore};
    // (Other imports as needed.)

    async fn seed_workpad(store: &FakeWorkpadStore, parent_issue: u64, evidence: Vec<FollowUpEvidence>) {
        // Render a canonical WorkpadClaim with the seeded evidence and
        // write it via the store.
        let claim = crate::workpad::WorkpadClaim {
            job_id: format!("job-{parent_issue}"),
            attempt_id: format!("job-{parent_issue}-1"),
            issue_number: parent_issue,
            state: crate::workpad::WorkpadState::Planning,
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef".into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "plan".into(),
            updated_at: "2026-05-25T00:00:00Z".into(),
            last_heartbeat_at: None,
            blocked: None,
            non_blocking_follow_ups: vec![],
            follow_up_evidence: evidence,
            created_follow_ups: vec![],
        };
        let body = crate::workpad::render_workpad_body(&claim);
        store.create(parent_issue, &body).await.unwrap();
    }

    #[tokio::test]
    async fn orchestrator_creates_one_issue_per_evidence_entry_in_source_order() {
        let store = FakeWorkpadStore::new();
        let creator = FakeFollowUpIssueCreator::new("Ciscodefran/overmind".into());
        let parent = 86_u64;
        seed_workpad(
            &store,
            parent,
            vec![
                evidence(FollowUpKind::Blocking, "blocker", "body1"),
                evidence(FollowUpKind::NonBlocking, "nb", "body2"),
            ],
        )
        .await;
        run_create_follow_up_issues(parent, &creator, &store)
            .await
            .expect("orchestrator ok");
        // Both issues created.
        assert_eq!(creator.created_count(), 2);
        // Workpad updated with both created_follow_ups entries.
        let wp = store.find(parent).await.unwrap().unwrap();
        let json = crate::workpad::extract_json_block(&wp.body).unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        let cfu = v["created_follow_ups"].as_array().unwrap();
        assert_eq!(cfu.len(), 2);
        assert_eq!(cfu[0]["source_index"], 0);
        assert_eq!(cfu[0]["kind"], "blocking");
        assert_eq!(cfu[1]["source_index"], 1);
        assert_eq!(cfu[1]["kind"], "non_blocking");
    }

    #[tokio::test]
    async fn orchestrator_is_idempotent_by_source_index_on_rerun() {
        let store = FakeWorkpadStore::new();
        let creator = FakeFollowUpIssueCreator::new("Ciscodefran/overmind".into());
        let parent = 86_u64;
        seed_workpad(
            &store,
            parent,
            vec![evidence(FollowUpKind::NonBlocking, "nb", "body")],
        )
        .await;
        // First run: creates one issue.
        run_create_follow_up_issues(parent, &creator, &store)
            .await
            .unwrap();
        assert_eq!(creator.created_count(), 1);
        // Second run on the same Workpad: skips because source_index 0
        // is already recorded.
        run_create_follow_up_issues(parent, &creator, &store)
            .await
            .unwrap();
        assert_eq!(creator.created_count(), 1, "no double-creation");
    }

    #[tokio::test]
    async fn orchestrator_no_evidence_is_a_noop_not_an_error() {
        let store = FakeWorkpadStore::new();
        let creator = FakeFollowUpIssueCreator::new("Ciscodefran/overmind".into());
        let parent = 86_u64;
        seed_workpad(&store, parent, vec![]).await;
        run_create_follow_up_issues(parent, &creator, &store)
            .await
            .expect("no evidence → no-op");
        assert_eq!(creator.created_count(), 0);
    }
```

- [ ] **Step 6.2: Run the tests to verify they fail (function not defined)**

- [ ] **Step 6.3: Implement `run_create_follow_up_issues`**

Append to `crates/master/src/follow_up_issue_creation.rs` (BEFORE the `#[cfg(test)]` block):

```rust
fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// (#87) Async orchestrator that creates GitHub follow-up issues for
/// every entry in the parent Workpad's `follow_up_evidence` Vec that
/// is NOT already recorded in `created_follow_ups`. Idempotent by
/// source-index alignment: on re-run, indices already created are
/// skipped (true content-based dedup is #90's scope).
///
/// Writes back the updated `created_follow_ups` after EACH successful
/// create (so a partial-batch failure preserves the work done so far).
/// Errors only on infra failure (gh down, Workpad missing, etc.).
pub async fn run_create_follow_up_issues(
    parent_issue: u64,
    creator: &dyn FollowUpIssueCreator,
    store: &dyn crate::workpad::WorkpadStore,
) -> anyhow::Result<()> {
    use anyhow::Context;
    // 1. Read the parent Workpad.
    let wp = store
        .find(parent_issue)
        .await?
        .with_context(|| format!("no Workpad for parent issue {parent_issue}"))?;
    let json = crate::workpad::extract_json_block(&wp.body).with_context(|| {
        format!("Workpad for issue {parent_issue} has no canonical JSON block")
    })?;
    let mut claim: crate::workpad::WorkpadClaim = serde_json::from_str(&json)
        .with_context(|| format!("parsing Workpad JSON for issue {parent_issue}"))?;
    // 2. Iterate evidence in source order.
    for (i, e) in claim.follow_up_evidence.iter().enumerate() {
        if claim.created_follow_ups.iter().any(|c| c.source_index == i) {
            continue;
        }
        let r = creator.create_issue(parent_issue, e).await?;
        claim.created_follow_ups.push(CreatedFollowUp {
            source_index: i,
            issue_number: r.issue_number,
            issue_url: r.issue_url,
            kind: r.kind,
            created_at: now(),
        });
        // 3. Write back after EACH success — partial-batch durability.
        let body = crate::workpad::render_workpad_body(&claim);
        store.update(parent_issue, &wp.id, &body).await?;
    }
    Ok(())
}
```

- [ ] **Step 6.4: Run the orchestrator tests**

```bash
cargo test --package overmind --lib follow_up_issue_creation::tests::orchestrator_
```

Expected: 3 passed.

- [ ] **Step 6.5: Add the new CLI verb `create-follow-up-issues <issue>` to `main.rs`**

In `crates/master/src/main.rs`, find the clap subcommand definition block. ADD a new subcommand alongside `plan-issue`/`claim-issue`/etc:

```rust
        SubCommand::with_name("create-follow-up-issues")
            .about("Create GitHub follow-up issues from the parent Workpad's follow_up_evidence")
            .arg(
                Arg::with_name("issue")
                    .help("The parent issue number")
                    .required(true)
                    .index(1),
            ),
```

(The exact clap idiom may differ — match the surrounding style.)

ADD the handler function:

```rust
async fn run_create_follow_up_issues_cli(
    issue: u64,
    repo_path: &std::path::Path,
) -> anyhow::Result<()> {
    let store = overmind::workpad::GhWorkpadStore::from_repo_path(repo_path)?;
    let creator = overmind::follow_up_issue_creation::GhFollowUpIssueCreator::from_repo_path(
        repo_path,
    )?;
    overmind::follow_up_issue_creation::run_create_follow_up_issues(
        issue, &creator, &store,
    )
    .await
}
```

And the dispatch arm:

```rust
        Some(("create-follow-up-issues", m)) => {
            let issue: u64 = m
                .value_of("issue")
                .unwrap()
                .parse()
                .context("issue number")?;
            run_create_follow_up_issues_cli(issue, &repo_path).await?;
        }
```

(Adapt to the actual main.rs idiom — read the surrounding code first.)

- [ ] **Step 6.6: Build/clippy/fmt clean + run full workspace tests**

```bash
cargo test --workspace 2>&1 | grep "test result:" | awk '{p+=$4; f+=$6; i+=$8} END {print p, f, i}'
```

Expected: 847 + (Task 1: 3) + (Task 2: 2) + (Task 5: 7) + (Task 6: 3) + extension tests = ~862/0/1.

- [ ] **Step 6.7: Commit**

```bash
git add crates/master/src/follow_up_issue_creation.rs crates/master/src/main.rs
git commit -m "Issue 87: orchestrator — run_create_follow_up_issues + create-follow-up-issues CLI verb (idempotent by source-index)"
```

---

## Task 7: Workpad body `## Created Follow-Ups` section

**Files:**
- Modify: `crates/master/src/workpad.rs::render_workpad_body` — append the new section when `created_follow_ups` is non-empty.

**Goal:** Make operators see the master-created follow-up issue links directly in the Workpad comment body. The canonical JSON block is the source of truth; this section is cosmetic.

- [ ] **Step 7.1: Write the failing test**

In `mod workpad_tests`:

```rust
    #[test]
    fn workpad_body_renders_created_follow_ups_section_when_populated() {
        let mut c = claim();
        c.created_follow_ups = vec![
            crate::follow_up_issue_creation::CreatedFollowUp {
                source_index: 0,
                issue_number: 100,
                issue_url: "https://github.com/Ciscodefran/overmind/issues/100".into(),
                kind: crate::stage::FollowUpKind::Blocking,
                created_at: "2026-05-25T00:00:00Z".into(),
            },
            crate::follow_up_issue_creation::CreatedFollowUp {
                source_index: 1,
                issue_number: 101,
                issue_url: "https://github.com/Ciscodefran/overmind/issues/101".into(),
                kind: crate::stage::FollowUpKind::NonBlocking,
                created_at: "2026-05-25T00:00:01Z".into(),
            },
        ];
        // Populate follow_up_evidence with matching entries so the
        // titles are renderable.
        c.follow_up_evidence = vec![
            crate::follow_up_validation::FollowUpEvidence {
                kind: crate::stage::FollowUpKind::Blocking,
                title: "ship #99 first".into(),
                body: "body".into(),
                labels: vec![],
                depends_on: vec![],
                blocks_current_job: true,
            },
            crate::follow_up_validation::FollowUpEvidence {
                kind: crate::stage::FollowUpKind::NonBlocking,
                title: "clean up later".into(),
                body: "body".into(),
                labels: vec![],
                depends_on: vec![],
                blocks_current_job: false,
            },
        ];
        let body = render_workpad_body(&c);
        assert!(body.contains("## Created Follow-Ups"));
        assert!(body.contains("- [blocking] #100 — ship #99 first"));
        assert!(body.contains("- [non_blocking] #101 — clean up later"));
        assert!(body.contains("https://github.com/Ciscodefran/overmind/issues/100"));
    }

    #[test]
    fn workpad_body_omits_created_follow_ups_section_when_empty() {
        let c = claim();
        let body = render_workpad_body(&c);
        assert!(!body.contains("## Created Follow-Ups"));
    }
```

- [ ] **Step 7.2: Run the test to verify it fails**

- [ ] **Step 7.3: Extend `render_workpad_body`**

In `crates/master/src/workpad.rs::render_workpad_body`, at the END of the function (after the fenced JSON closing), APPEND the new section conditionally:

```rust
    // ... existing code that produces format!("{WORKPAD_HEADING}\n\n{summary}\n\n{liveness}\n\n```json\n{json}\n```\n") ...
    let mut body = format!("{WORKPAD_HEADING}\n\n{summary}\n\n{liveness}\n\n```json\n{json}\n```\n");
    // (#87) Created follow-up issue list, rendered BELOW the canonical
    // JSON block. Purely cosmetic; the JSON block IS the machine
    // source of truth. Section omitted when no issues created.
    if !c.created_follow_ups.is_empty() {
        body.push_str("\n## Created Follow-Ups\n");
        for created in &c.created_follow_ups {
            let title = c
                .follow_up_evidence
                .get(created.source_index)
                .map(|e| e.title.as_str())
                .unwrap_or("(title unavailable)");
            let kind = match created.kind {
                crate::stage::FollowUpKind::Blocking => "blocking",
                crate::stage::FollowUpKind::NonBlocking => "non_blocking",
            };
            body.push_str(&format!(
                "- [{kind}] #{} — {title} ({})\n",
                created.issue_number, created.issue_url
            ));
        }
    }
    body
```

(Replace the existing `format!(...)` final expression with the `let mut body = ...; ... ; body` pattern.)

- [ ] **Step 7.4: Run the tests + workspace gate**

- [ ] **Step 7.5: Commit**

```bash
git add crates/master/src/workpad.rs
git commit -m "Issue 87: workpad — render Created Follow-Ups section under JSON block when populated"
```

---

## Task 8: CONTEXT.md term + docs guard

**Files:**
- Modify: `CONTEXT.md` — add "Follow-up Issue Creation" term in house style.
- Modify: `crates/master/tests/docs.rs` — add `context_defines_follow_up_issue_creation_after_follow_up_request_validation` docs guard.

**Goal:** Lock the new term + position into the glossary.

- [ ] **Step 8.1: Add the docs guard test FIRST (RED)**

Append to `crates/master/tests/docs.rs`:

```rust
#[test]
fn context_defines_follow_up_issue_creation_after_follow_up_request_validation() {
    let s = std::fs::read_to_string("../../CONTEXT.md")
        .expect("CONTEXT.md must be readable");
    let fic = s
        .find("**Follow-up Issue Creation**:")
        .expect("CONTEXT.md must define 'Follow-up Issue Creation'");
    let prior = s
        .find("**Follow-up Request Validation**:")
        .expect("CONTEXT.md must define 'Follow-up Request Validation'");
    assert!(
        fic > prior,
        "'Follow-up Issue Creation' must appear AFTER 'Follow-up Request Validation'"
    );
    let term_section = &s[fic..];
    let avoid_offset = term_section
        .find("_Avoid_:")
        .expect("term must include `_Avoid_:` clause");
    assert!(
        avoid_offset < 3500,
        "_Avoid_: clause within 3500 chars (was {avoid_offset})"
    );
    let body = &term_section[..avoid_offset];
    assert!(body.contains("FollowUpIssueCreator"));
    assert!(body.contains("created_follow_ups"));
    assert!(body.contains("gh issue create"));
    assert!(body.contains("source_index"));
}
```

- [ ] **Step 8.2: Add the new CONTEXT.md term**

In `CONTEXT.md`, find `**Follow-up Request Validation**:` and add AFTER its `_Avoid_:` line + blank line:

```markdown
**Follow-up Issue Creation**:
The Phase-2 / Slice-4.2 (Issue #87) master-owned asynchronous seam (`crates/master/src/follow_up_issue_creation.rs`) that turns every validated [`FollowUpEvidence`] entry on the parent Workpad into a real GitHub follow-up issue via `gh issue create`, linked to the parent through the issue body. The trait [`FollowUpIssueCreator`] is provider-agnostic — production [`GhFollowUpIssueCreator`] shells `gh`, tests use the in-memory [`FakeFollowUpIssueCreator`]. The orchestrator `run_create_follow_up_issues(parent_issue, creator, store)` reads the parent Workpad's `follow_up_evidence: Vec<FollowUpEvidence>` (populated by #86's Plan Gate pass, covering BOTH blocking and non-blocking kinds), iterates entries in source order, and skips any index already present in `created_follow_ups: Vec<CreatedFollowUp>` (source_index idempotency — true content-based dedup is #90's scope). Each created issue body follows the four-section template: `## Parent` + `## What to build` (the original validated body verbatim) + `## Acceptance criteria` (passes through `- [ ]` checklist items from the body, emits a placeholder otherwise) + `## Blocked by` (the `depends_on` refs, omitted when empty). Labels are passed through verbatim from `FollowUpEvidence.labels` — the master adds none of its own (label policy management is #90/#91 scope). On partial-batch failure, the orchestrator persists each successful create to the Workpad BEFORE attempting the next so a re-run continues from the failure point. Surfaced via the CLI verb `overmind create-follow-up-issues <issue>`; PR Lifecycle / dispatcher integration is deferred to a later slice. It does NOT bump the schema version (the `created_follow_ups` field rides on the existing Workpad JSON), does NOT add GitHub dependency labels, and does NOT close issues — closure stays operator-driven.
_Avoid_: follow-up dispatcher, child issue runner, gh issue gateway, follow-up factory
```

- [ ] **Step 8.3: Run the docs guard test**

```bash
cargo test --package overmind --test docs context_defines_follow_up_issue_creation
```

Expected: 1 passed.

- [ ] **Step 8.4: Run the full docs suite**

```bash
cargo test --package overmind --test docs
```

Expected: 7 (#86 baseline + the new one) passed.

- [ ] **Step 8.5: Commit**

```bash
git add CONTEXT.md crates/master/tests/docs.rs
git commit -m "Issue 87: docs — CONTEXT.md Follow-up Issue Creation term + docs guard"
```

---

## Task 9: Acceptance integration tests — `crates/master/tests/follow_up_issue_creation.rs`

**Files:**
- Create: `crates/master/tests/follow_up_issue_creation.rs` — full AC matrix end-to-end.

**Goal:** External integration test file (PUBLIC API) walking each AC. Mirrors #86's `follow_up_request_validation.rs` structure. Uses inline `InjectedFollowUpIssueCreator` (production-API-tight, no `#[cfg(test)]` private types leaked).

- [ ] **Step 9.1: Create the file**

```rust
//! Acceptance integration tests for Issue #87 — Master-owned Follow-up
//! Issue Creation. Walks the full AC matrix end-to-end through
//! `run_create_follow_up_issues`, using an inline `InjectedFollowUp
//! IssueCreator` and `InjectedWorkpadStore` because both fakes are
//! `#[cfg(test)]`-gated in the master crate.

use anyhow::{Context, Result};
use async_trait::async_trait;
use overmind::follow_up_issue_creation::{
    run_create_follow_up_issues, CreatedFollowUp, CreatedFollowUpResult, FollowUpIssueCreator,
};
use overmind::follow_up_validation::FollowUpEvidence;
use overmind::stage::FollowUpKind;
use overmind::workpad::{
    extract_json_block, render_workpad_body, WorkpadClaim, WorkpadComment, WorkpadState,
    WorkpadStore,
};

#[derive(Default)]
struct InjectedWorkpadStore {
    inner: std::sync::Mutex<std::collections::HashMap<u64, WorkpadComment>>,
    next_id: std::sync::atomic::AtomicU64,
}
impl InjectedWorkpadStore {
    fn new() -> Self {
        Self {
            inner: std::sync::Mutex::new(std::collections::HashMap::new()),
            next_id: std::sync::atomic::AtomicU64::new(1),
        }
    }
}

#[async_trait]
impl WorkpadStore for InjectedWorkpadStore {
    async fn find(&self, issue: u64) -> Result<Option<WorkpadComment>> {
        Ok(self.inner.lock().unwrap().get(&issue).cloned())
    }
    async fn create(&self, issue: u64, body: &str) -> Result<WorkpadComment> {
        let id = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            .to_string();
        let c = WorkpadComment {
            id,
            body: body.to_string(),
        };
        self.inner.lock().unwrap().insert(issue, c.clone());
        Ok(c)
    }
    async fn update(&self, issue: u64, comment_id: &str, body: &str) -> Result<()> {
        let mut g = self.inner.lock().unwrap();
        let c = g
            .get_mut(&issue)
            .filter(|c| c.id == comment_id)
            .context("inject: update of unknown Workpad")?;
        c.body = body.to_string();
        Ok(())
    }
}

struct InjectedFollowUpIssueCreator {
    repo: String,
    next_id: std::sync::atomic::AtomicU64,
    issued: std::sync::Mutex<Vec<String>>, // captured bodies for assertions
}
impl InjectedFollowUpIssueCreator {
    fn new(repo: &str) -> Self {
        Self {
            repo: repo.into(),
            next_id: std::sync::atomic::AtomicU64::new(1000),
            issued: std::sync::Mutex::new(Vec::new()),
        }
    }
    fn issued_bodies(&self) -> Vec<String> {
        self.issued.lock().unwrap().clone()
    }
}

#[async_trait]
impl FollowUpIssueCreator for InjectedFollowUpIssueCreator {
    async fn create_issue(
        &self,
        parent_issue: u64,
        evidence: &FollowUpEvidence,
    ) -> Result<CreatedFollowUpResult> {
        let n = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let body = overmind::follow_up_issue_creation::render_issue_body(parent_issue, evidence);
        self.issued.lock().unwrap().push(body);
        Ok(CreatedFollowUpResult {
            issue_number: n,
            issue_url: format!("https://github.com/{}/issues/{}", self.repo, n),
            kind: evidence.kind,
        })
    }
}

async fn seed(parent_issue: u64, evidence: Vec<FollowUpEvidence>) -> InjectedWorkpadStore {
    let store = InjectedWorkpadStore::new();
    let claim = WorkpadClaim {
        job_id: format!("job-{parent_issue}"),
        attempt_id: format!("job-{parent_issue}-1"),
        issue_number: parent_issue,
        state: WorkpadState::Planning,
        workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
        workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef".into(),
        account: "acct-1".into(),
        lane: "lane-0".into(),
        stage: "plan".into(),
        updated_at: "2026-05-25T00:00:00Z".into(),
        last_heartbeat_at: None,
        blocked: None,
        non_blocking_follow_ups: vec![],
        follow_up_evidence: evidence,
        created_follow_ups: vec![],
    };
    let body = render_workpad_body(&claim);
    store.create(parent_issue, &body).await.unwrap();
    store
}

async fn workpad_claim(store: &InjectedWorkpadStore, issue: u64) -> WorkpadClaim {
    let wp = store.find(issue).await.unwrap().unwrap();
    let json = extract_json_block(&wp.body).unwrap();
    serde_json::from_str(&json).unwrap()
}

#[tokio::test]
async fn ac1_blocking_follow_up_creates_a_linked_child_issue() {
    let store = seed(
        87,
        vec![FollowUpEvidence {
            kind: FollowUpKind::Blocking,
            title: "ship #99 first".into(),
            body: "Required dependency.\nDepends-on: #99".into(),
            labels: vec!["dependency".into()],
            depends_on: vec!["#99".into()],
            blocks_current_job: true,
        }],
    )
    .await;
    let creator = InjectedFollowUpIssueCreator::new("Ciscodefran/overmind");
    run_create_follow_up_issues(87, &creator, &store).await.unwrap();
    let claim = workpad_claim(&store, 87).await;
    assert_eq!(claim.created_follow_ups.len(), 1);
    let cfu = &claim.created_follow_ups[0];
    assert_eq!(cfu.kind, FollowUpKind::Blocking);
    assert!(cfu.issue_url.starts_with("https://github.com/"));
    // The created issue body includes parent + AC + dep context.
    let body = &creator.issued_bodies()[0];
    assert!(body.contains("## Parent\n- #87"));
    assert!(body.contains("## What to build\nRequired dependency."));
    assert!(body.contains("## Blocked by\n- #99"));
}

#[tokio::test]
async fn ac2_non_blocking_creates_issue_and_parent_remains_recordable() {
    let store = seed(
        87,
        vec![FollowUpEvidence {
            kind: FollowUpKind::NonBlocking,
            title: "clean up later".into(),
            body: "Free-form body.".into(),
            labels: vec!["tech-debt".into()],
            depends_on: vec![],
            blocks_current_job: false,
        }],
    )
    .await;
    let creator = InjectedFollowUpIssueCreator::new("Ciscodefran/overmind");
    run_create_follow_up_issues(87, &creator, &store).await.unwrap();
    let claim = workpad_claim(&store, 87).await;
    assert_eq!(claim.created_follow_ups.len(), 1);
    assert_eq!(claim.created_follow_ups[0].kind, FollowUpKind::NonBlocking);
    // Parent Workpad state is unchanged (still Planning, no Blocked).
    assert_eq!(claim.state, WorkpadState::Planning);
    assert!(claim.blocked.is_none());
}

#[tokio::test]
async fn ac3_workpad_records_kind_and_references() {
    let store = seed(
        87,
        vec![
            FollowUpEvidence {
                kind: FollowUpKind::Blocking,
                title: "b".into(),
                body: "body".into(),
                labels: vec![],
                depends_on: vec!["#10".into()],
                blocks_current_job: true,
            },
            FollowUpEvidence {
                kind: FollowUpKind::NonBlocking,
                title: "nb".into(),
                body: "body".into(),
                labels: vec![],
                depends_on: vec![],
                blocks_current_job: false,
            },
        ],
    )
    .await;
    let creator = InjectedFollowUpIssueCreator::new("Ciscodefran/overmind");
    run_create_follow_up_issues(87, &creator, &store).await.unwrap();
    let claim = workpad_claim(&store, 87).await;
    assert_eq!(claim.created_follow_ups.len(), 2);
    assert_eq!(claim.created_follow_ups[0].source_index, 0);
    assert_eq!(claim.created_follow_ups[0].kind, FollowUpKind::Blocking);
    assert_eq!(claim.created_follow_ups[1].source_index, 1);
    assert_eq!(claim.created_follow_ups[1].kind, FollowUpKind::NonBlocking);
    // Workpad body has the Created Follow-Ups section.
    let wp = store.find(87).await.unwrap().unwrap();
    assert!(wp.body.contains("## Created Follow-Ups"));
}

#[tokio::test]
async fn ac4_blocking_follow_up_records_dep_context_in_created_issue_body() {
    let store = seed(
        87,
        vec![FollowUpEvidence {
            kind: FollowUpKind::Blocking,
            title: "blocker".into(),
            body: "Body text\nDepends-on: #99".into(),
            labels: vec![],
            depends_on: vec!["#99".into()],
            blocks_current_job: true,
        }],
    )
    .await;
    let creator = InjectedFollowUpIssueCreator::new("Ciscodefran/overmind");
    run_create_follow_up_issues(87, &creator, &store).await.unwrap();
    let body = &creator.issued_bodies()[0];
    assert!(body.contains("## Blocked by\n- #99"));
}

#[tokio::test]
async fn ac5_issue_body_has_four_sections_in_locked_order() {
    let store = seed(
        87,
        vec![FollowUpEvidence {
            kind: FollowUpKind::NonBlocking,
            title: "x".into(),
            body: "Free prose.\n\n- [ ] AC1\n- [ ] AC2".into(),
            labels: vec![],
            depends_on: vec!["#5".into()],
            blocks_current_job: false,
        }],
    )
    .await;
    let creator = InjectedFollowUpIssueCreator::new("Ciscodefran/overmind");
    run_create_follow_up_issues(87, &creator, &store).await.unwrap();
    let body = &creator.issued_bodies()[0];
    let parent = body.find("## Parent").unwrap();
    let what = body.find("## What to build").unwrap();
    let ac = body.find("## Acceptance criteria").unwrap();
    let blocked = body.find("## Blocked by").unwrap();
    assert!(parent < what && what < ac && ac < blocked, "section order");
    assert!(body.contains("- [ ] AC1"));
    assert!(body.contains("- [ ] AC2"));
}

#[tokio::test]
async fn ac6_idempotent_rerun_does_not_create_duplicate_issues() {
    let store = seed(
        87,
        vec![FollowUpEvidence {
            kind: FollowUpKind::NonBlocking,
            title: "x".into(),
            body: "body".into(),
            labels: vec![],
            depends_on: vec![],
            blocks_current_job: false,
        }],
    )
    .await;
    let creator = InjectedFollowUpIssueCreator::new("Ciscodefran/overmind");
    run_create_follow_up_issues(87, &creator, &store).await.unwrap();
    run_create_follow_up_issues(87, &creator, &store).await.unwrap();
    let claim = workpad_claim(&store, 87).await;
    assert_eq!(claim.created_follow_ups.len(), 1);
}
```

- [ ] **Step 9.2: Run the integration tests**

```bash
cargo test --package overmind --test follow_up_issue_creation
```

Expected: 6 passed.

- [ ] **Step 9.3: Run the full workspace suite**

```bash
cargo test --workspace 2>&1 | grep "test result:" | awk '{p+=$4; f+=$6; i+=$8} END {print p, f, i}'
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

Expected: ~870/0/1 (Task 1: 3 + Task 2: 2 + Task 4: 2 + Task 5: 7 + Task 6: 3 + Task 7: 2 + Task 8: 1 + Task 9: 6 = ~26 new; baseline 847 → ~873).

- [ ] **Step 9.4: Commit**

```bash
git add crates/master/tests/follow_up_issue_creation.rs
git commit -m "Issue 87: acceptance — follow_up_issue_creation.rs (full AC matrix end-to-end through run_create_follow_up_issues)"
```

---

## Self-Review

**1. Spec coverage:**
- AC1 (blocking creates child issue) → Tasks 4 (carry-forward blocking) + 5/6 (creator + orchestrator) + Task 9 ac1 test.
- AC2 (non-blocking creates issue, parent continues) → Task 9 ac2 test.
- AC3 (Workpad records refs + kind + state) → Tasks 2/7 (Workpad field + section) + Task 9 ac3 test.
- AC4 (blocking prevents unsafe continuation) → Already #86's Plan Gate Rule 2; #87 does NOT remove this. The Plan Gate still returns `Blocked(BlockingDependencyUnresolved)` for any blocking follow-up; #87 just ALSO creates the GitHub issue.
- AC5 (issue body has parent + what + AC + dep) → Task 5 `render_issue_body` + Task 9 ac4/ac5 tests.
- AC6 (tests) → Task 9 has 6 AC-named tests + 7 unit tests in Task 5 + 3 orchestrator tests in Task 6 + 2 gate tests in Task 4 = 18 #87-specific tests.

**2. Placeholder scan:** none found.

**3. Type consistency:** `FollowUpEvidence` is referenced consistently. `CreatedFollowUp` matches `WorkpadClaim.created_follow_ups`'s element type. `CreatedFollowUpResult` (creator's return type) maps to `CreatedFollowUp` via the orchestrator (which adds `source_index` + `created_at`). The `FollowUpIssueCreator` trait signature and its impls all match. `run_create_follow_up_issues` takes `&dyn FollowUpIssueCreator + &dyn WorkpadStore` for trait-object polymorphism.

**4. Adversarial review readiness:** the plan deliberately preserves the #86 frozen contract (`non_blocking_follow_ups` field name + `NonBlockingFollowUpEvidence` struct stay byte-identical), introduces parallel additive surfaces (`follow_up_evidence` + `created_follow_ups`), and avoids touching the Phase-2c frozen modules. The adversarial pass should check: (i) every `WorkpadClaim { ... }` site is enumerated and updated (Task 3); (ii) Task 4's `follow_up_evidence` population on `Blocked(BlockingDependencyUnresolved)` is a NEW path — does it break any existing test? Likely no (the field is new); (iii) the `gh issue create` stdout parsing in Task 5 — what if `gh` changes its stdout format? The parser is `.rsplit('/').next().parse()` which is robust to URL-only output; (iv) idempotency by source-index alignment is sound IFF `follow_up_evidence` is never reordered post-creation (it isn't — the field is write-once on Plan Gate).

## Execution Handoff

Plan complete and saved to `docs/superpowers/plans/2026-05-25-issue-87-master-owned-follow-up-issue-creation.md`. Per [[issue-86-91-workflow]] autonomous pipeline: subagent-driven execution with adversarial review first.
