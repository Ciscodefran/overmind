//! The master-owned **Duplicate-Dispatch Guard** (Issue #51). This is
//! NOT a stage gate and NOT reconciliation: it is a READ-ONLY
//! pre-dispatch go/no-go check run BEFORE a new Lane Claim in
//! `claim-issue`. It mirrors the #47 `lane.rs` / #50 `pr_lifecycle.rs`
//! precedent of a dedicated module for a distinct master-owned concern;
//! `plan_gate.rs`/`gate_*`/`run_*_stage`/`pr_lifecycle.rs` are
//! byte-UNCHANGED by it.
//!
//! Split deliberately:
//!  * `classify_dispatch` — a PURE classifier (NO I/O; input pre-read)
//!    so it is exhaustively unit-tested without sqlite. The allow/deny
//!    is BINARY on whether a prior `JobRow` exists for the issue
//!    (`None` → `Allow`; ANY `Some(row)` → a reject/surface verdict) —
//!    NEVER a `jobs.state` equality. This structurally dodges the #50
//!    T3/T5 footgun class (a precondition gating on a single expected
//!    `jobs.state` breaks once the state advances on a prior run): the
//!    decision is "has this issue ever been claimed?", not "is it in
//!    state X?". A new lane NEVER auto-starts when a prior row exists —
//!    this is also exactly Phase-2a's "no stale-job auto-restart"
//!    exclusion (#51 does NOT auto-replace/auto-retry; there is no
//!    `--force`).
//!  * `guard_dispatch` — a thin async orchestrator: ONE
//!    `state.find_job_by_issue(issue as i64)` read (READ-ONLY — NO
//!    Workpad write, NO state mutation, NO recovery) then
//!    `classify_dispatch`. Rejection is conveyed by the
//!    [`DispatchVerdict`] variant + a loud CLI stderr line + exit 2 —
//!    never a new `ReasonCode` and never a Workpad write
//!    (`ActiveOvermindPrExists` is referenced only for the
//!    `RejectActivePr` operator label). Workpad-vs-DB correction is #42;
//!    dead-container/stale-job/lease/replay/orphan recovery is Phase 2c
//!    — BOTH out of #51.

use crate::state::{JobRow, StateStore};
use anyhow::{Context, Result};

/// The pre-dispatch decision. The allow/deny is BINARY on prior-row
/// presence (see [`classify_dispatch`]); the variant is chosen ONLY for
/// the operator stderr message + AC mapping, never for the allow/deny.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchVerdict {
    /// The issue has never been claimed (`find_job_by_issue` → `None`):
    /// proceed to the unchanged claim flow.
    Allow,
    /// A prior row exists AND `pr_number.is_some()` — an active Overmind
    /// PR (the robust `pr_number` check per the #50 T3/T5 lesson, NOT a
    /// `state=="pr_opened"` equality). AC3 "active PR".
    RejectActivePr { number: String, url: String },
    /// A prior row exists, no PR, and `state ∈ {claimed, planning,
    /// executing, verifying, reviewable}` — an active Overmind job.
    /// AC3 "active job".
    RejectActiveJob { state: String },
    /// A prior row exists, no PR, and `state ∈ {pending, blocked,
    /// pr_opened}` — the Workpad is occupied. AC3 "pending/blocked/
    /// pr_opened Workpad".
    RejectWorkpadOccupied { state: String },
    /// A prior row exists, no PR, and any other `state` string (incl.
    /// `failed` and any unknown value) — an ambiguous prior attempt
    /// surfaced as failed/pending, NOT a new lane. AC4.
    SurfaceAmbiguous { state: String },
}

/// PURE (no I/O — input pre-read). The allow/deny is BINARY on prior-row
/// presence; `Some(row)` ALWAYS yields a reject/surface verdict (a new
/// lane NEVER auto-starts when a prior row exists — Phase-2a "no
/// stale-job auto-restart"). The variant (operator message + AC mapping
/// ONLY) follows the D2 priority:
///  1. `row.pr_number.is_some()`            → `RejectActivePr`   (AC3 PR)
///  2. active state set                      → `RejectActiveJob`  (AC3 job)
///  3. {pending, blocked, pr_opened}         → `RejectWorkpadOccupied` (AC3 wp)
///  4. else (incl. `failed`/unknown)         → `SurfaceAmbiguous` (AC4)
///
/// Total: the `else` catch-all guarantees no panic on any string.
pub fn classify_dispatch(existing: Option<&JobRow>) -> DispatchVerdict {
    let row = match existing {
        // Binary: never claimed → the ONLY Allow path.
        None => return DispatchVerdict::Allow,
        Some(r) => r,
    };
    // ANY prior row → reject/surface. The variant is for the message
    // only; it is NEVER the allow/deny discriminant (T3/T5-proof).
    if let (Some(number), Some(url)) = (row.pr_number.clone(), row.pr_url.clone()) {
        return DispatchVerdict::RejectActivePr { number, url };
    }
    if row.pr_number.is_some() {
        // A PR number with no URL is still an active PR (robust per the
        // #50 T3/T5 lesson — presence, not a state equality).
        return DispatchVerdict::RejectActivePr {
            number: row.pr_number.clone().unwrap_or_default(),
            url: row.pr_url.clone().unwrap_or_default(),
        };
    }
    match row.state.as_str() {
        "claimed" | "planning" | "executing" | "verifying" | "reviewable" => {
            DispatchVerdict::RejectActiveJob {
                state: row.state.clone(),
            }
        }
        "pending" | "blocked" | "pr_opened" => DispatchVerdict::RejectWorkpadOccupied {
            state: row.state.clone(),
        },
        _ => DispatchVerdict::SurfaceAmbiguous {
            state: row.state.clone(),
        },
    }
}

/// Thin async orchestrator: ONE `find_job_by_issue` read (READ-ONLY —
/// NO Workpad write, NO state mutation, NO recovery; Workpad-vs-DB
/// correction is #42, dead-container/stale-job/lease/replay/orphan
/// recovery is Phase 2c — BOTH out of #51) then the pure
/// [`classify_dispatch`]. `Err` = genuine infra (sqlite) only; the
/// caller maps a non-`Allow` verdict to a loud stderr line + exit 2 +
/// NO `claim_job`, and an `Err` to exit 1.
pub async fn guard_dispatch(issue_number: u64, state: &StateStore) -> Result<DispatchVerdict> {
    let existing = state
        .find_job_by_issue(issue_number as i64)
        .await
        .context("dispatch guard: reading the prior Lane Claim")?;
    Ok(classify_dispatch(existing.as_ref()))
}

#[cfg(test)]
mod dispatch_guard_tests {
    use super::*;

    /// A full `JobRow` with the given `state`/`pr_number`/`pr_url`. All
    /// other fields are deterministic non-empty placeholders (the 19
    /// fields verified in-tree at `state.rs`).
    fn job_row(state: &str, pr_number: Option<&str>, pr_url: Option<&str>) -> JobRow {
        JobRow {
            job_id: "job-xyz".into(),
            attempt_id: "job-xyz-1".into(),
            issue_number: 51,
            state: state.into(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeef".into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "plan".into(),
            workpad_comment_id: "1001".into(),
            created_at: "2026-05-18T00:00:00.000Z".into(),
            updated_at: "2026-05-18T00:00:01.000Z".into(),
            worktree_path: Some("/tmp/overmind-lanes-abc/issue-51".into()),
            container_id: None,
            stage_output_path: Some("/tmp/overmind-lanes-abc/issue-51/.overmind".into()),
            branch_name: Some("overmind/issue-51".into()),
            pr_number: pr_number.map(|s| s.to_string()),
            pr_url: pr_url.map(|s| s.to_string()),
            last_heartbeat_at: Some("2026-05-18T00:00:01.000Z".into()),
        }
    }

    #[test]
    fn none_is_the_only_allow_path() {
        // Binary rule: the issue was never claimed → Allow. This is the
        // ONLY Allow path; every Some(row) below is a reject/surface.
        assert_eq!(classify_dispatch(None), DispatchVerdict::Allow);
    }

    #[test]
    fn pr_number_some_is_reject_active_pr_regardless_of_state() {
        // The robust `pr_number.is_some()` check per the #50 T3/T5
        // lesson — NOT a `state=="pr_opened"` equality. Even a
        // "reviewable" or "claimed" state with a pr_number is an
        // active PR.
        for st in ["pr_opened", "reviewable", "claimed", "failed", "anything"] {
            let r = job_row(st, Some("777"), Some("https://x/pull/777"));
            assert_eq!(
                classify_dispatch(Some(&r)),
                DispatchVerdict::RejectActivePr {
                    number: "777".into(),
                    url: "https://x/pull/777".into()
                },
                "state={st} with a pr_number must be RejectActivePr"
            );
        }
    }

    #[test]
    fn pr_number_without_url_is_still_reject_active_pr() {
        let r = job_row("pr_opened", Some("777"), None);
        assert_eq!(
            classify_dispatch(Some(&r)),
            DispatchVerdict::RejectActivePr {
                number: "777".into(),
                url: String::new()
            }
        );
    }

    #[test]
    fn each_active_state_without_pr_is_reject_active_job() {
        for st in [
            "claimed",
            "planning",
            "executing",
            "verifying",
            "reviewable",
        ] {
            let r = job_row(st, None, None);
            assert_eq!(
                classify_dispatch(Some(&r)),
                DispatchVerdict::RejectActiveJob { state: st.into() },
                "active state {st} (no pr) must be RejectActiveJob"
            );
        }
    }

    #[test]
    fn pending_blocked_pr_opened_without_pr_is_reject_workpad_occupied() {
        for st in ["pending", "blocked", "pr_opened"] {
            let r = job_row(st, None, None);
            assert_eq!(
                classify_dispatch(Some(&r)),
                DispatchVerdict::RejectWorkpadOccupied { state: st.into() },
                "occupied state {st} (no pr) must be RejectWorkpadOccupied"
            );
        }
    }

    #[test]
    fn failed_without_pr_is_surface_ambiguous() {
        let r = job_row("failed", None, None);
        assert_eq!(
            classify_dispatch(Some(&r)),
            DispatchVerdict::SurfaceAmbiguous {
                state: "failed".into()
            }
        );
    }

    #[test]
    fn unknown_state_without_pr_is_surface_ambiguous_total_no_panic() {
        // Totality: any arbitrary string falls through to
        // SurfaceAmbiguous — never a panic (the D2 `else` catch-all).
        for st in ["", "weird", "PLANNING", "reviewable ", "42", "claimed\n"] {
            let r = job_row(st, None, None);
            assert_eq!(
                classify_dispatch(Some(&r)),
                DispatchVerdict::SurfaceAmbiguous { state: st.into() },
                "arbitrary state {st:?} must be total → SurfaceAmbiguous"
            );
        }
    }

    #[test]
    fn pr_number_priority_beats_an_active_state() {
        // D2 priority (1) pr_number wins over (2) active-state: a
        // "reviewable" row WITH a pr_number is RejectActivePr, not
        // RejectActiveJob.
        let r = job_row("reviewable", Some("9"), Some("u"));
        assert_eq!(
            classify_dispatch(Some(&r)),
            DispatchVerdict::RejectActivePr {
                number: "9".into(),
                url: "u".into()
            }
        );
    }

    #[test]
    fn pr_number_priority_beats_pending_blocked() {
        // D2 priority (1) pr_number wins over (3) pending/blocked: a
        // "blocked" row WITH a pr_number is RejectActivePr.
        let r = job_row("blocked", Some("9"), Some("u"));
        assert_eq!(
            classify_dispatch(Some(&r)),
            DispatchVerdict::RejectActivePr {
                number: "9".into(),
                url: "u".into()
            }
        );
    }

    #[test]
    fn any_some_row_is_never_allow() {
        // The binary-on-None rule, pinned exhaustively: NO Some(row),
        // for ANY state/pr combination, is ever Allow.
        for st in [
            "claimed",
            "planning",
            "executing",
            "verifying",
            "reviewable",
            "pending",
            "blocked",
            "pr_opened",
            "failed",
            "unknown",
            "",
        ] {
            for pr in [None, Some(("1", "u"))] {
                let r = job_row(st, pr.map(|p| p.0), pr.map(|p| p.1));
                assert_ne!(
                    classify_dispatch(Some(&r)),
                    DispatchVerdict::Allow,
                    "Some(row) state={st} pr={pr:?} must NEVER be Allow"
                );
            }
        }
    }

    #[test]
    fn allow_is_exactly_iff_none() {
        // The binary rule, both directions: Allow ⟺ None.
        assert_eq!(classify_dispatch(None), DispatchVerdict::Allow);
        assert_ne!(
            classify_dispatch(Some(&job_row("claimed", None, None))),
            DispatchVerdict::Allow
        );
    }

    #[test]
    fn verdict_derives_debug_clone_partialeq_eq() {
        // D2 requires Debug/Clone/PartialEq/Eq on DispatchVerdict.
        let v = DispatchVerdict::RejectActiveJob {
            state: "planning".into(),
        };
        let c = v.clone();
        assert_eq!(v, c);
        assert!(format!("{v:?}").contains("RejectActiveJob"));
        assert!(DispatchVerdict::Allow == DispatchVerdict::Allow);
    }

    use crate::state::StateStore;

    /// A real on-disk StateStore with issue 51 claimed and advanced to
    /// `state` (the `v3_tests` fixture idiom). Returns the store + the
    /// tempdir guard (keep it alive for the test's duration).
    async fn claimed_store(state_str: &str) -> (StateStore, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        store
            .claim_job(&job_row("claimed", None, None))
            .await
            .unwrap();
        if state_str != "claimed" {
            store
                .set_job_state("job-xyz", state_str, "plan", "2026-05-18T00:00:02.000Z")
                .await
                .unwrap();
        }
        (store, dir)
    }

    #[tokio::test]
    async fn guard_dispatch_allows_a_never_claimed_issue() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        // Issue 51 was never claimed → find_job_by_issue None → Allow.
        assert_eq!(
            guard_dispatch(51, &store).await.unwrap(),
            DispatchVerdict::Allow
        );
    }

    #[tokio::test]
    async fn guard_dispatch_rejects_an_active_job() {
        let (store, _d) = claimed_store("planning").await;
        assert_eq!(
            guard_dispatch(51, &store).await.unwrap(),
            DispatchVerdict::RejectActiveJob {
                state: "planning".into()
            }
        );
    }

    #[tokio::test]
    async fn guard_dispatch_rejects_a_pending_workpad() {
        let (store, _d) = claimed_store("pending").await;
        assert_eq!(
            guard_dispatch(51, &store).await.unwrap(),
            DispatchVerdict::RejectWorkpadOccupied {
                state: "pending".into()
            }
        );
    }

    #[tokio::test]
    async fn guard_dispatch_rejects_a_blocked_workpad() {
        let (store, _d) = claimed_store("blocked").await;
        assert_eq!(
            guard_dispatch(51, &store).await.unwrap(),
            DispatchVerdict::RejectWorkpadOccupied {
                state: "blocked".into()
            }
        );
    }

    #[tokio::test]
    async fn guard_dispatch_surfaces_a_failed_prior_attempt() {
        let (store, _d) = claimed_store("failed").await;
        // AC4: an ambiguous/failed prior attempt is surfaced, NOT a new
        // lane.
        assert_eq!(
            guard_dispatch(51, &store).await.unwrap(),
            DispatchVerdict::SurfaceAmbiguous {
                state: "failed".into()
            }
        );
    }

    #[tokio::test]
    async fn guard_dispatch_rejects_an_active_pr_via_pr_number() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        // Persist a row that already carries pr_number/pr_url (the #50
        // open-pr persisted shape): RejectActivePr regardless of state.
        store
            .claim_job(&job_row(
                "pr_opened",
                Some("777"),
                Some("https://x/pull/777"),
            ))
            .await
            .unwrap();
        assert_eq!(
            guard_dispatch(51, &store).await.unwrap(),
            DispatchVerdict::RejectActivePr {
                number: "777".into(),
                url: "https://x/pull/777".into()
            }
        );
    }

    #[tokio::test]
    async fn guard_dispatch_uses_the_most_recent_row_for_the_issue() {
        // find_job_by_issue returns the MOST-RECENT row (ORDER BY
        // created_at DESC, rowid DESC). A later row in "blocked"
        // supersedes an earlier "claimed" — the guard reads the latest.
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        let mut first = job_row("claimed", None, None);
        first.job_id = "job-old".into();
        first.attempt_id = "job-old-1".into();
        store.claim_job(&first).await.unwrap();
        let mut second = job_row("blocked", None, None);
        second.job_id = "job-new".into();
        second.attempt_id = "job-new-1".into();
        store.claim_job(&second).await.unwrap();
        assert_eq!(
            guard_dispatch(51, &store).await.unwrap(),
            DispatchVerdict::RejectWorkpadOccupied {
                state: "blocked".into()
            }
        );
    }

    use crate::state::RuntimeFields;

    #[tokio::test]
    async fn ac5_post_pipeline_jobrow_is_the_phase2c_reconciliation_seed() {
        // AC5 (D3): the EXISTING durable JobRow IS the minimal
        // reconciliation state that supports Phase-2c recovery WITHOUT
        // implementing any 2c behavior. Phase 2a only WRITES this
        // record (claim → run-lane set_job_runtime → execute/verify/
        // open-pr set_job_state); it NEVER auto-recovers from it.
        // Dead-container/stale-job/lease/replay/orphan recovery +
        // Workpad-vs-DB reconciliation are Phase-2c / #42 (OUT). This
        // test pins the assert+document half of AC5 (the CONTEXT term
        // is Task 1; the full-pipeline e2e assertion is slice51_e2e.sh)
        // — NO migration (schema stays 3), NO new struct/table.
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();

        // 1. claim-issue: the Lane Claim row (runtime cols NULL). Use a
        // bare claim-time row (worktree_path/container_id/
        // stage_output_path/branch_name/pr_number/pr_url/
        // last_heartbeat_at all None) to model what claim_issue actually
        // persists — the shared job_row() helper sets worktree_path/etc.
        // for classify_dispatch tests, so we build the claim row inline.
        let claim_row = JobRow {
            worktree_path: None,
            container_id: None,
            stage_output_path: None,
            branch_name: None,
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: None,
            ..job_row("claimed", None, None)
        };
        store.claim_job(&claim_row).await.unwrap();
        let claimed = store.find_job_by_issue(51).await.unwrap().unwrap();
        assert_eq!(claimed.worktree_path, None, "runtime cols NULL at claim");

        // 2. run-lane: set_job_runtime persists the 7 runtime cols.
        let rt = RuntimeFields {
            worktree_path: Some("/tmp/overmind-lanes-abc/issue-51".into()),
            container_id: Some("ctr-deadbeef".into()),
            stage_output_path: Some("/tmp/overmind-lanes-abc/issue-51/.overmind".into()),
            branch_name: Some("overmind/issue-51".into()),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: Some("2026-05-18T00:01:00.000Z".into()),
        };
        store.set_job_runtime("job-xyz", &rt).await.unwrap();

        // 3. open-pr: pr_number/pr_url persisted + state advanced.
        let rt_pr = RuntimeFields {
            pr_number: Some("777".into()),
            pr_url: Some("https://github.com/o/r/pull/777".into()),
            ..rt.clone()
        };
        store.set_job_runtime("job-xyz", &rt_pr).await.unwrap();
        store
            .set_job_state("job-xyz", "pr_opened", "verify", "2026-05-18T00:09:00.000Z")
            .await
            .unwrap();

        // The post-pipeline durable JobRow carries EVERY
        // reconciliation-critical field a Phase-2c recovery would seed
        // from. find_job_by_issue is the single shared read (state.rs
        // already names it "the duplicate-dispatch seed for #51 and the
        // reconciliation seed for #42").
        let seed = store.find_job_by_issue(51).await.unwrap().unwrap();
        assert_eq!(
            seed.worktree_path.as_deref(),
            Some("/tmp/overmind-lanes-abc/issue-51")
        );
        assert_eq!(seed.branch_name.as_deref(), Some("overmind/issue-51"));
        assert_eq!(
            seed.stage_output_path.as_deref(),
            Some("/tmp/overmind-lanes-abc/issue-51/.overmind")
        );
        assert_eq!(seed.container_id.as_deref(), Some("ctr-deadbeef"));
        assert_eq!(seed.pr_number.as_deref(), Some("777"));
        assert_eq!(
            seed.pr_url.as_deref(),
            Some("https://github.com/o/r/pull/777")
        );
        assert_eq!(
            seed.last_heartbeat_at.as_deref(),
            Some("2026-05-18T00:01:00.000Z")
        );
        assert_eq!(seed.state, "pr_opened");
        assert_eq!(seed.stage, "verify");
        // Identity fields (account/lane for a future multi-account
        // lease recovery — Phase 2c, NOT implemented here) are durable.
        assert_eq!(seed.account, "acct-1");
        assert_eq!(seed.lane, "lane-0");
        assert_eq!(seed.job_id, "job-xyz");
    }
}
