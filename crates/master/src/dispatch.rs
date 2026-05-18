//! Phase 2b (#62) deterministic parallel-dispatch scheduler. The `plan_dispatch`
//! core is PURE (no I/O, no sqlite, no tokio, no gh, no time); the
//! `dispatch_once` orchestrator does the bounded GitHub list + DB reads and
//! composes the FROZEN #51/#59/#60/#61 primitives plus two additive read-only
//! state queries. It never runs a stage container (issue #63) and never writes a
//! Workpad (issue #64). Scheduler results are a SEPARATE vocabulary from Workpad
//! ReasonCode / WorkpadState / DispatchVerdict / account_selector enums
//! (issue #62 adds none).

use crate::account_selector::{AccountPolicy, SelectionAudit};

// No serde derive on these closed enums: #60 persists them via `as_str()`
// only (the authoritative wire vocabulary, e.g. `none`). A serde
// `rename_all="snake_case"` would make `NoneSource` serialize as
// `"none_source"`, silently diverging from `as_str()=="none"` (MINOR-1).

macro_rules! closed_enum {
    ($name:ident { $($variant:ident => $s:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name { $($variant),+ }
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];
            pub fn as_str(&self) -> &'static str { match self { $($name::$variant => $s),+ } }
            pub fn parse(s: &str) -> Option<$name> {
                $name::ALL.iter().copied().find(|v| v.as_str() == s)
            }
        }
    };
}

closed_enum!(CandidateDisposition {
    ActivePr => "active_pr",
    ActiveJobLeased => "active_job_leased",
    WorkpadOccupied => "workpad_occupied",
    AmbiguousReconcile => "ambiguous_reconcile",
    DependencyUnresolved => "dependency_unresolved",
    NotReadyForAgent => "not_ready_for_agent",
});

closed_enum!(QueuedReason {
    LaneCapacityExhausted => "lane_capacity_exhausted",
    AccountCapacityExhausted => "account_capacity_exhausted",
});

closed_enum!(NoEligibleKind {
    AllCooldown => "all_cooldown",
    Blocked => "blocked",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchVerdictKind {
    Allow,
    RejectActivePr,
    RejectActiveJob,
    RejectWorkpadOccupied,
    SurfaceAmbiguous,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobFacts {
    pub job_id: String,
    pub attempt_id: String,
    pub state: String,
    pub stage: String,
    pub pr_number: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateFacts {
    pub issue_number: u64,
    pub verdict: DispatchVerdictKind,
    pub job: Option<JobFacts>,
    pub unresolved_dependency: bool,
    pub job_has_active_lease: bool,
    pub parked_all_cooldown: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountFacts {
    pub account_id: String,
    pub alias: String,
    pub group: String,
    pub provider: String,
    pub enabled: bool,
    pub tombstoned: bool,
    pub weight: u32,
    pub max_concurrent_leases: u32,
    pub active_lease_count: u32,
    pub active_cooldown: bool,
    pub last_selected_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchInput {
    pub now: String,
    pub lane_capacity: u32,
    pub in_flight_leases: u32,
    pub candidates: Vec<CandidateFacts>,
    pub accounts: Vec<AccountFacts>,
    pub policy: AccountPolicy,
    pub tiebreak_seed: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchAction {
    Start {
        issue_number: u64,
        job_id: String,
        attempt_id: String,
        stage: String,
        account_id: String,
        alias: String,
        group: String,
        rank: u32,
        audit: SelectionAudit,
    },
    Skip {
        issue_number: u64,
        reason: CandidateDisposition,
    },
    NoEligibleAccount {
        issue_number: u64,
        job_id: String,
        attempt_id: String,
        stage: String,
        outcome: NoEligibleKind,
        no_selection_reason: Option<String>,
        audit: SelectionAudit,
    },
    Queued {
        issue_number: u64,
        reason: QueuedReason,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DispatchSummary {
    pub started: u32,
    pub skipped: u32,
    pub no_eligible: u32,
    pub queued: u32,
    pub lane_capacity: u32,
    pub in_flight_before: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchPlan {
    pub actions: Vec<DispatchAction>,
    pub summary: DispatchSummary,
}

pub struct LaneCapacity(u32);

impl LaneCapacity {
    pub fn from_workers(workers: &[crate::config::WorkerEntry]) -> Self {
        LaneCapacity(
            workers
                .iter()
                .filter(|w| w.enabled)
                .map(|w| w.max_lanes)
                .sum(),
        )
    }
    pub fn total(&self) -> u32 {
        self.0
    }
}

/// Internal: the resolved bucket for one `CandidateFacts` after Step-B
/// classification. `Skip` consumes no capacity; `TierA`/`TierB` enter the
/// ordered capacity walk (Step C/D). PURE — no I/O, no allocation beyond
/// the owned strings carried for the eventual action.
enum Bucket {
    Skip(CandidateDisposition),
    /// Resumable (existing job) — ids come from the existing `JobFacts`.
    TierA {
        issue_number: u64,
        job_id: String,
        attempt_id: String,
        stage: String,
    },
    /// Brand-new — no prior job; ids are deterministic from issue+stage.
    TierB {
        issue_number: u64,
        job_id: String,
        attempt_id: String,
        stage: String,
    },
}

/// PURE, TOTAL, DETERMINISTIC dispatch planner. Same input ⇒ identical
/// `DispatchPlan` (no I/O, time, env, RNG, or HashMap iteration into output).
pub fn plan_dispatch(input: &DispatchInput) -> DispatchPlan {
    // ---- Step A: selector candidate projection (1:1, auth_health_ok=true).
    let selector_candidates: Vec<crate::account_selector::SelectorCandidate> = input
        .accounts
        .iter()
        .map(|a| crate::account_selector::SelectorCandidate {
            account_id: a.account_id.clone(),
            alias: a.alias.clone(),
            group: a.group.clone(),
            provider: a.provider.clone(),
            enabled: a.enabled,
            tombstoned: a.tombstoned,
            auth_health_ok: true, // Phase-2b has no live probe.
            weight: a.weight,
            max_concurrent_leases: a.max_concurrent_leases,
            active_lease_count: a.active_lease_count,
            active_cooldown: a.active_cooldown,
            supported_models: Vec::new(),
            last_selected_at: a.last_selected_at.clone(),
        })
        .collect();

    // ---- Step B: per-candidate bucketing (D5).
    let any_account_not_cooldown = input.accounts.iter().any(|a| !a.active_cooldown);

    let mut skips: Vec<DispatchAction> = Vec::new();
    let mut tier_a: Vec<Bucket> = Vec::new();
    let mut tier_b: Vec<Bucket> = Vec::new();

    for c in &input.candidates {
        let bucket = match c.verdict {
            DispatchVerdictKind::RejectActivePr => Bucket::Skip(CandidateDisposition::ActivePr),
            DispatchVerdictKind::RejectActiveJob => {
                if c.job_has_active_lease {
                    Bucket::Skip(CandidateDisposition::ActiveJobLeased)
                } else {
                    match &c.job {
                        Some(j) => Bucket::TierA {
                            issue_number: c.issue_number,
                            job_id: j.job_id.clone(),
                            attempt_id: j.attempt_id.clone(),
                            stage: j.stage.clone(),
                        },
                        // Defensive: a RejectActiveJob Tier-A candidate
                        // always has a job; absent ⇒ NotReadyForAgent.
                        None => Bucket::Skip(CandidateDisposition::NotReadyForAgent),
                    }
                }
            }
            DispatchVerdictKind::RejectWorkpadOccupied => {
                if c.parked_all_cooldown && any_account_not_cooldown {
                    match &c.job {
                        Some(j) => Bucket::TierA {
                            issue_number: c.issue_number,
                            job_id: j.job_id.clone(),
                            attempt_id: j.attempt_id.clone(),
                            stage: j.stage.clone(),
                        },
                        None => Bucket::Skip(CandidateDisposition::NotReadyForAgent),
                    }
                } else {
                    Bucket::Skip(CandidateDisposition::WorkpadOccupied)
                }
            }
            DispatchVerdictKind::SurfaceAmbiguous => {
                Bucket::Skip(CandidateDisposition::AmbiguousReconcile)
            }
            DispatchVerdictKind::Allow => {
                if c.unresolved_dependency {
                    Bucket::Skip(CandidateDisposition::DependencyUnresolved)
                } else if c.job.is_some() {
                    // (totality) Allow + job present is contradictory and
                    // unreachable from the orchestrator — defensive Skip.
                    Bucket::Skip(CandidateDisposition::NotReadyForAgent)
                } else {
                    // Tier-B brand-new: stage is the Tier-B new-issue stage.
                    let stage = crate::workflow::PHASE_2A_STAGE_IDS[0].to_string();
                    // #62 D4: Tier-B job/attempt ids are deterministic from
                    // issue+stage (no prior JobRow).
                    Bucket::TierB {
                        job_id: format!("issue-{}", c.issue_number),
                        attempt_id: format!("issue-{}-{}", c.issue_number, stage),
                        issue_number: c.issue_number,
                        stage,
                    }
                }
            }
        };

        match bucket {
            Bucket::Skip(reason) => skips.push(DispatchAction::Skip {
                issue_number: c.issue_number,
                reason,
            }),
            b @ Bucket::TierA { .. } => tier_a.push(b),
            b @ Bucket::TierB { .. } => tier_b.push(b),
        }
    }

    // ---- Step C: ordering (D4). All Tier-A before all Tier-B; within each
    // tier ascending issue_number. Stable sort ⇒ deterministic.
    fn bucket_issue(b: &Bucket) -> u64 {
        match b {
            Bucket::TierA { issue_number, .. } | Bucket::TierB { issue_number, .. } => {
                *issue_number
            }
            Bucket::Skip(_) => unreachable!("skips are not in the ordered tiers"),
        }
    }
    tier_a.sort_by_key(bucket_issue);
    tier_b.sort_by_key(bucket_issue);
    let ordered: Vec<Bucket> = tier_a.into_iter().chain(tier_b).collect();

    // ---- Step D: capacity walk + selection (D6).
    let mut remaining = input.lane_capacity.saturating_sub(input.in_flight_leases);
    let mut exhausted = false;
    let mut walked: Vec<DispatchAction> = Vec::with_capacity(ordered.len());

    for entry in ordered {
        let (issue_number, job_id, attempt_id, stage) = match entry {
            Bucket::TierA {
                issue_number,
                job_id,
                attempt_id,
                stage,
            }
            | Bucket::TierB {
                issue_number,
                job_id,
                attempt_id,
                stage,
            } => (issue_number, job_id, attempt_id, stage),
            Bucket::Skip(_) => unreachable!("skips are not walked"),
        };

        let ctx = crate::account_selector::SelectionContext {
            stage: stage.clone(),
            requested_model: None,
            prior_stage_account_id: None,
            prior_stage_group: None,
            prior_stage_provider: None,
            policy_name: input.policy.name.clone(),
            tiebreak_seed: format!("{}:{}", input.tiebreak_seed, issue_number),
        };

        let action = match crate::account_selector::select_account(
            &selector_candidates,
            &input.policy,
            &ctx,
        ) {
            crate::account_selector::SelectionOutcome::Selected {
                account_id,
                alias,
                group,
                rank,
                audit,
                ..
            } => {
                if exhausted || remaining == 0 {
                    exhausted = true;
                    DispatchAction::Queued {
                        issue_number,
                        reason: QueuedReason::LaneCapacityExhausted,
                    }
                } else {
                    remaining -= 1;
                    DispatchAction::Start {
                        issue_number,
                        job_id,
                        attempt_id,
                        stage,
                        account_id,
                        alias,
                        group,
                        rank,
                        audit,
                    }
                }
            }
            crate::account_selector::SelectionOutcome::NoEligibleAllCooldown { audit } => {
                DispatchAction::NoEligibleAccount {
                    issue_number,
                    job_id,
                    attempt_id,
                    stage,
                    outcome: NoEligibleKind::AllCooldown,
                    no_selection_reason: None,
                    audit,
                }
            }
            crate::account_selector::SelectionOutcome::NoEligibleBlocked { reason, audit } => {
                DispatchAction::NoEligibleAccount {
                    issue_number,
                    job_id,
                    attempt_id,
                    stage,
                    outcome: NoEligibleKind::Blocked,
                    no_selection_reason: Some(reason.as_str().to_string()),
                    audit,
                }
            }
        };
        walked.push(action);
    }

    // ---- Step E: assemble + summary. Skips first (input order), then the
    // ordered Tier-A-then-Tier-B walk results.
    let mut started = 0u32;
    let mut no_eligible = 0u32;
    let mut queued = 0u32;
    for a in &walked {
        match a {
            DispatchAction::Start { .. } => started += 1,
            DispatchAction::NoEligibleAccount { .. } => no_eligible += 1,
            DispatchAction::Queued { .. } => queued += 1,
            DispatchAction::Skip { .. } => {}
        }
    }
    let skipped = skips.len() as u32;

    let mut actions = skips;
    actions.extend(walked);

    DispatchPlan {
        actions,
        summary: DispatchSummary {
            started,
            skipped,
            no_eligible,
            queued,
            lane_capacity: input.lane_capacity,
            in_flight_before: input.in_flight_leases,
        },
    }
}

/// GitHub-facing ONE-LINER for a dispatch round. Shows ONLY aggregate
/// counts + the sanitized alias/group of each started account. NEVER a
/// raw account_id / credential (the #61 D8 chokepoint discipline —
/// every displayed alias/group goes through accounts::sanitize_detail).
pub fn sanitize_dispatch_summary(summary: &DispatchSummary, actions: &[DispatchAction]) -> String {
    let mut started: Vec<String> = Vec::new();
    for a in actions {
        if let DispatchAction::Start { alias, group, .. } = a {
            let al = crate::accounts::sanitize_detail(Some(alias)).unwrap_or_default();
            let gr = crate::accounts::sanitize_detail(Some(group)).unwrap_or_default();
            started.push(format!("{al}/{gr}"));
        }
    }
    format!(
        "started={} skipped={} no_eligible={} queued={} lane_capacity={} in_flight_before={} started:[{}]",
        summary.started,
        summary.skipped,
        summary.no_eligible,
        summary.queued,
        summary.lane_capacity,
        summary.in_flight_before,
        started.join(",")
    )
}

#[async_trait::async_trait]
pub trait ReadyCandidateSource: Send + Sync {
    /// Bounded enumeration of open `ready-for-agent` issue numbers
    /// (AC7: exactly one GitHub call per dispatch-once).
    async fn list_ready(&self) -> anyhow::Result<Vec<u64>>;
}

/// Production source: shells `gh` exactly like workpad.rs::GhWorkpadStore.
/// ONE bounded call, scoped with `-R <repo>` (do NOT rely on cwd).
pub struct GhReadyCandidateSource {
    pub repo: String,
}

impl GhReadyCandidateSource {
    fn gh_json(args: &[String]) -> anyhow::Result<Vec<u8>> {
        use anyhow::Context as _;
        let out = std::process::Command::new("gh")
            .args(args)
            .output()
            .with_context(|| format!("running `gh {}`", args.join(" ")))?;
        if !out.status.success() {
            anyhow::bail!(
                "`gh {}` failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(out.stdout)
    }
}

#[async_trait::async_trait]
impl ReadyCandidateSource for GhReadyCandidateSource {
    async fn list_ready(&self) -> anyhow::Result<Vec<u64>> {
        use anyhow::Context as _;
        let repo = self.repo.clone();
        tokio::task::spawn_blocking(move || -> anyhow::Result<Vec<u64>> {
            let args = vec![
                "issue".to_string(),
                "list".to_string(),
                "-R".to_string(),
                repo,
                "--label".to_string(),
                "ready-for-agent".to_string(),
                "--state".to_string(),
                "open".to_string(),
                "--json".to_string(),
                "number".to_string(),
                "--jq".to_string(),
                ".[].number".to_string(),
            ];
            let stdout = GhReadyCandidateSource::gh_json(&args)?;
            let text = String::from_utf8_lossy(&stdout);
            let mut nums = Vec::new();
            for line in text.lines() {
                let t = line.trim();
                if t.is_empty() {
                    continue;
                }
                let n: u64 = t.parse().with_context(|| {
                    format!("parsing `gh issue list` number line {t:?} (fail closed)")
                })?;
                nums.push(n);
            }
            Ok(nums)
        })
        .await
        .context("spawn_blocking gh issue list")?
    }
}

#[cfg(test)]
pub struct FakeReadyCandidateSource {
    pub numbers: Vec<u64>,
}

#[cfg(test)]
#[async_trait::async_trait]
impl ReadyCandidateSource for FakeReadyCandidateSource {
    async fn list_ready(&self) -> anyhow::Result<Vec<u64>> {
        Ok(self.numbers.clone())
    }
}

#[cfg(test)]
mod dispatch_tests {
    use super::*;

    #[test]
    fn closed_sets_pinned() {
        assert_eq!(CandidateDisposition::ALL.len(), 6);
        assert_eq!(QueuedReason::ALL.len(), 2);
        assert_eq!(NoEligibleKind::ALL.len(), 2);
        for r in CandidateDisposition::ALL {
            assert_eq!(CandidateDisposition::parse(r.as_str()), Some(*r));
        }
        for r in QueuedReason::ALL {
            assert_eq!(QueuedReason::parse(r.as_str()), Some(*r));
        }
        for r in NoEligibleKind::ALL {
            assert_eq!(NoEligibleKind::parse(r.as_str()), Some(*r));
        }
        assert_eq!(CandidateDisposition::parse("nope"), None);
    }

    #[test]
    fn lane_capacity_sums_enabled_workers_only() {
        use crate::config::{WorkerEntry, WorkerOs};
        let workers = vec![
            WorkerEntry {
                id: "w1".into(),
                host: "h".into(),
                ssh_user: "u".into(),
                os: WorkerOs::Ubuntu,
                max_lanes: 2,
                enabled: true,
            },
            WorkerEntry {
                id: "w2".into(),
                host: "h".into(),
                ssh_user: "u".into(),
                os: WorkerOs::Ubuntu,
                max_lanes: 5,
                enabled: false,
            },
            WorkerEntry {
                id: "w3".into(),
                host: "h".into(),
                ssh_user: "u".into(),
                os: WorkerOs::Ubuntu,
                max_lanes: 3,
                enabled: true,
            },
        ];
        assert_eq!(LaneCapacity::from_workers(&workers).total(), 5); // 2 + 3 (w2 disabled excluded)
    }

    // ---- #62 Task 4: plan_dispatch fixtures --------------------------------

    /// One enabled, non-cooldown account ⇒ `select_account` ⇒ `Selected`.
    fn acct_ok(id: &str) -> AccountFacts {
        AccountFacts {
            account_id: id.into(),
            alias: format!("{id}-alias"),
            group: "g1".into(),
            provider: "anthropic".into(),
            enabled: true,
            tombstoned: false,
            weight: 1,
            max_concurrent_leases: 4,
            active_lease_count: 0,
            active_cooldown: false,
            last_selected_at: None,
        }
    }

    /// Enabled but `active_cooldown:true` ⇒ all-cooldown set ⇒
    /// `NoEligibleAllCooldown`.
    fn acct_cooldown(id: &str) -> AccountFacts {
        AccountFacts {
            active_cooldown: true,
            ..acct_ok(id)
        }
    }

    /// `enabled:false` ⇒ all-disabled set ⇒ `NoEligibleBlocked`.
    fn acct_disabled(id: &str) -> AccountFacts {
        AccountFacts {
            enabled: false,
            ..acct_ok(id)
        }
    }

    fn job(stage: &str) -> JobFacts {
        JobFacts {
            job_id: format!("job-{stage}"),
            attempt_id: format!("att-{stage}"),
            state: "leased".into(),
            stage: stage.into(),
            pr_number: None,
        }
    }

    fn cand(issue: u64, verdict: DispatchVerdictKind) -> CandidateFacts {
        CandidateFacts {
            issue_number: issue,
            verdict,
            job: None,
            unresolved_dependency: false,
            job_has_active_lease: false,
            parked_all_cooldown: false,
        }
    }

    fn input(
        lane_capacity: u32,
        in_flight_leases: u32,
        candidates: Vec<CandidateFacts>,
        accounts: Vec<AccountFacts>,
    ) -> DispatchInput {
        DispatchInput {
            now: "2026-05-18T00:00:00Z".into(),
            lane_capacity,
            in_flight_leases,
            candidates,
            accounts,
            policy: AccountPolicy::default(),
            tiebreak_seed: "seed".into(),
        }
    }

    // ---- 1. exclusion buckets ---------------------------------------------

    #[test]
    fn exclusion_buckets_map_to_skip_dispositions() {
        let candidates = vec![
            cand(1, DispatchVerdictKind::RejectActivePr),
            CandidateFacts {
                job: Some(job("execute")),
                job_has_active_lease: true,
                ..cand(2, DispatchVerdictKind::RejectActiveJob)
            },
            CandidateFacts {
                job: Some(job("execute")),
                parked_all_cooldown: false,
                ..cand(3, DispatchVerdictKind::RejectWorkpadOccupied)
            },
            cand(4, DispatchVerdictKind::SurfaceAmbiguous),
            CandidateFacts {
                unresolved_dependency: true,
                ..cand(5, DispatchVerdictKind::Allow)
            },
        ];
        let plan = plan_dispatch(&input(4, 0, candidates, vec![acct_ok("a1")]));
        let skips: Vec<(u64, CandidateDisposition)> = plan
            .actions
            .iter()
            .filter_map(|a| match a {
                DispatchAction::Skip {
                    issue_number,
                    reason,
                } => Some((*issue_number, *reason)),
                _ => None,
            })
            .collect();
        assert_eq!(
            skips,
            vec![
                (1, CandidateDisposition::ActivePr),
                (2, CandidateDisposition::ActiveJobLeased),
                (3, CandidateDisposition::WorkpadOccupied),
                (4, CandidateDisposition::AmbiguousReconcile),
                (5, CandidateDisposition::DependencyUnresolved),
            ]
        );
        assert_eq!(plan.summary.skipped, 5);
        assert_eq!(plan.summary.started, 0);
    }

    // ---- 2. AC4: Tier-A resumable beats lower-numbered Tier-B new ----------

    #[test]
    fn tier_a_resumable_preferred_over_tier_b_new() {
        // Tier-A resumable issue 200 (RejectActiveJob, no active lease,
        // job stage "execute"); Tier-B new issue 100 (Allow, no job).
        // 2 eligible accounts but lane_capacity 1 ⇒ only ONE Start.
        let candidates = vec![
            CandidateFacts {
                job: Some(job("execute")),
                job_has_active_lease: false,
                ..cand(200, DispatchVerdictKind::RejectActiveJob)
            },
            cand(100, DispatchVerdictKind::Allow),
        ];
        let plan = plan_dispatch(&input(1, 0, candidates, vec![acct_ok("a1"), acct_ok("a2")]));
        // Action order: no Skips, then Tier-A (200) then Tier-B (100).
        let non_skip: Vec<&DispatchAction> = plan
            .actions
            .iter()
            .filter(|a| !matches!(a, DispatchAction::Skip { .. }))
            .collect();
        assert_eq!(non_skip.len(), 2);
        match non_skip[0] {
            DispatchAction::Start {
                issue_number,
                stage,
                ..
            } => {
                assert_eq!(*issue_number, 200, "Tier-A 200 must Start first");
                assert_eq!(stage, "execute");
            }
            other => panic!("expected Start for issue 200, got {other:?}"),
        }
        match non_skip[1] {
            DispatchAction::Queued {
                issue_number,
                reason,
            } => {
                assert_eq!(*issue_number, 100, "Tier-B 100 must be Queued");
                assert_eq!(*reason, QueuedReason::LaneCapacityExhausted);
            }
            other => panic!("expected Queued for issue 100, got {other:?}"),
        }
        assert_eq!(plan.summary.started, 1);
        assert_eq!(plan.summary.queued, 1);
    }

    // ---- 3. within-tier ascending issue_number ----------------------------

    #[test]
    fn within_tier_orders_by_ascending_issue_number() {
        let candidates = vec![
            cand(300, DispatchVerdictKind::Allow),
            cand(150, DispatchVerdictKind::Allow),
        ];
        let plan = plan_dispatch(&input(2, 0, candidates, vec![acct_ok("a1"), acct_ok("a2")]));
        let started: Vec<u64> = plan
            .actions
            .iter()
            .filter_map(|a| match a {
                DispatchAction::Start { issue_number, .. } => Some(*issue_number),
                _ => None,
            })
            .collect();
        assert_eq!(started, vec![150, 300], "ascending issue order within tier");
        // Tier-B new ⇒ deterministic job/attempt ids from issue+stage.
        for a in &plan.actions {
            if let DispatchAction::Start {
                issue_number,
                job_id,
                attempt_id,
                stage,
                ..
            } = a
            {
                assert_eq!(job_id, &format!("issue-{issue_number}"));
                assert_eq!(attempt_id, &format!("issue-{issue_number}-{stage}"));
                assert_eq!(stage, crate::workflow::PHASE_2A_STAGE_IDS[0]);
            }
        }
        assert_eq!(plan.summary.started, 2);
    }

    // ---- 4. all-cooldown-wakeup -------------------------------------------

    #[test]
    fn workpad_occupied_all_cooldown_wakeup_is_tier_a() {
        // parked_all_cooldown:true AND >=1 non-cooldown account ⇒ Tier A.
        let candidates = vec![CandidateFacts {
            job: Some(job("verify")),
            parked_all_cooldown: true,
            ..cand(42, DispatchVerdictKind::RejectWorkpadOccupied)
        }];
        let plan = plan_dispatch(&input(4, 0, candidates, vec![acct_ok("a1")]));
        match &plan.actions[0] {
            DispatchAction::Start {
                issue_number,
                stage,
                job_id,
                attempt_id,
                ..
            } => {
                assert_eq!(*issue_number, 42);
                assert_eq!(stage, "verify");
                // Tier-A ⇒ ids from the existing job, NOT issue-derived.
                assert_eq!(job_id, "job-verify");
                assert_eq!(attempt_id, "att-verify");
            }
            other => panic!("expected Start (wakeup Tier-A), got {other:?}"),
        }
    }

    #[test]
    fn workpad_occupied_all_cooldown_but_every_account_cooldown_no_eligible() {
        let candidates = vec![CandidateFacts {
            job: Some(job("verify")),
            parked_all_cooldown: true,
            ..cand(42, DispatchVerdictKind::RejectWorkpadOccupied)
        }];
        // Every account cooldown ⇒ predicate "at least one non-cooldown"
        // is FALSE ⇒ EXCLUDED Skip{WorkpadOccupied} (not Tier-A).
        let plan = plan_dispatch(&input(
            4,
            0,
            candidates,
            vec![acct_cooldown("a1"), acct_cooldown("a2")],
        ));
        match &plan.actions[0] {
            DispatchAction::Skip {
                issue_number,
                reason,
            } => {
                assert_eq!(*issue_number, 42);
                assert_eq!(*reason, CandidateDisposition::WorkpadOccupied);
            }
            other => panic!("expected Skip{{WorkpadOccupied}}, got {other:?}"),
        }
        assert_eq!(plan.summary.skipped, 1);
    }

    #[test]
    fn tier_a_with_non_cooldown_account_but_selector_all_cooldown() {
        // Mixed presence is impossible: if parked_all_cooldown wakeup
        // promotes to Tier-A, but the SELECTOR set is all-cooldown, the
        // outcome is NoEligibleAccount{AllCooldown,no_selection_reason:None}.
        // Force Tier-A via RejectActiveJob (no lease) so the wakeup
        // predicate is not what gates it; accounts are all cooldown.
        let candidates = vec![CandidateFacts {
            job: Some(job("plan")),
            job_has_active_lease: false,
            ..cand(7, DispatchVerdictKind::RejectActiveJob)
        }];
        let plan = plan_dispatch(&input(
            4,
            0,
            candidates,
            vec![acct_cooldown("a1"), acct_cooldown("a2")],
        ));
        match &plan.actions[0] {
            DispatchAction::NoEligibleAccount {
                issue_number,
                outcome,
                no_selection_reason,
                stage,
                ..
            } => {
                assert_eq!(*issue_number, 7);
                assert_eq!(*outcome, NoEligibleKind::AllCooldown);
                assert_eq!(*no_selection_reason, None);
                assert_eq!(stage, "plan");
            }
            other => panic!("expected NoEligibleAccount{{AllCooldown}}, got {other:?}"),
        }
        assert_eq!(plan.summary.no_eligible, 1);
    }

    // ---- 5. capacity ------------------------------------------------------

    #[test]
    fn capacity_two_tier_b_lane_two_starts_both() {
        let candidates = vec![
            cand(10, DispatchVerdictKind::Allow),
            cand(20, DispatchVerdictKind::Allow),
        ];
        let plan = plan_dispatch(&input(2, 0, candidates, vec![acct_ok("a1"), acct_ok("a2")]));
        assert_eq!(plan.summary.started, 2);
        assert_eq!(plan.summary.queued, 0);
    }

    #[test]
    fn capacity_two_tier_b_lane_one_one_start_one_queued() {
        let candidates = vec![
            cand(10, DispatchVerdictKind::Allow),
            cand(20, DispatchVerdictKind::Allow),
        ];
        let plan = plan_dispatch(&input(1, 0, candidates, vec![acct_ok("a1"), acct_ok("a2")]));
        assert_eq!(plan.summary.started, 1);
        assert_eq!(plan.summary.queued, 1);
        // The lower issue (10) Starts; 20 is Queued.
        let non_skip: Vec<&DispatchAction> = plan
            .actions
            .iter()
            .filter(|a| !matches!(a, DispatchAction::Skip { .. }))
            .collect();
        assert!(matches!(
            non_skip[0],
            DispatchAction::Start {
                issue_number: 10,
                ..
            }
        ));
        assert!(matches!(
            non_skip[1],
            DispatchAction::Queued {
                issue_number: 20,
                reason: QueuedReason::LaneCapacityExhausted
            }
        ));
    }

    #[test]
    fn capacity_in_flight_ge_lane_all_queued() {
        let candidates = vec![
            cand(10, DispatchVerdictKind::Allow),
            cand(20, DispatchVerdictKind::Allow),
        ];
        let plan = plan_dispatch(&input(2, 2, candidates, vec![acct_ok("a1"), acct_ok("a2")]));
        assert_eq!(plan.summary.started, 0);
        assert_eq!(plan.summary.queued, 2);
        for a in &plan.actions {
            assert!(matches!(
                a,
                DispatchAction::Queued {
                    reason: QueuedReason::LaneCapacityExhausted,
                    ..
                }
            ));
        }
    }

    // ---- 6. no-eligible blocked -------------------------------------------

    #[test]
    fn all_disabled_accounts_no_eligible_blocked() {
        let candidates = vec![cand(99, DispatchVerdictKind::Allow)];
        let plan = plan_dispatch(&input(
            4,
            0,
            candidates,
            vec![acct_disabled("a1"), acct_disabled("a2")],
        ));
        match &plan.actions[0] {
            DispatchAction::NoEligibleAccount {
                issue_number,
                outcome,
                no_selection_reason,
                ..
            } => {
                assert_eq!(*issue_number, 99);
                assert_eq!(*outcome, NoEligibleKind::Blocked);
                assert!(
                    no_selection_reason.is_some(),
                    "Blocked must carry a no_selection_reason"
                );
            }
            other => panic!("expected NoEligibleAccount{{Blocked}}, got {other:?}"),
        }
        assert_eq!(plan.summary.no_eligible, 1);
    }

    // ---- 7. determinism ---------------------------------------------------

    #[test]
    fn plan_dispatch_is_deterministic() {
        let candidates = vec![
            cand(5, DispatchVerdictKind::RejectActivePr),
            CandidateFacts {
                job: Some(job("execute")),
                job_has_active_lease: false,
                ..cand(200, DispatchVerdictKind::RejectActiveJob)
            },
            cand(100, DispatchVerdictKind::Allow),
            cand(101, DispatchVerdictKind::Allow),
            cand(4, DispatchVerdictKind::SurfaceAmbiguous),
        ];
        let inp = input(
            2,
            0,
            candidates,
            vec![acct_ok("a1"), acct_ok("a2"), acct_ok("a3")],
        );
        let p1 = plan_dispatch(&inp);
        let p2 = plan_dispatch(&inp);
        assert_eq!(p1, p2);
    }

    // ---- 8. summary invariant ---------------------------------------------

    #[test]
    fn summary_counts_and_echo_invariant() {
        let candidates = vec![
            cand(5, DispatchVerdictKind::RejectActivePr),
            CandidateFacts {
                job: Some(job("execute")),
                job_has_active_lease: false,
                ..cand(200, DispatchVerdictKind::RejectActiveJob)
            },
            cand(100, DispatchVerdictKind::Allow),
            cand(101, DispatchVerdictKind::Allow),
            CandidateFacts {
                unresolved_dependency: true,
                ..cand(7, DispatchVerdictKind::Allow)
            },
        ];
        let n = candidates.len() as u32;
        let plan = plan_dispatch(&input(1, 0, candidates, vec![acct_ok("a1"), acct_ok("a2")]));
        let s = &plan.summary;
        assert_eq!(
            s.started + s.skipped + s.no_eligible + s.queued,
            n,
            "every candidate maps to exactly one outcome"
        );
        assert_eq!(plan.actions.len() as u32, n);
        assert_eq!(s.lane_capacity, 1);
        assert_eq!(s.in_flight_before, 0);
        // Skips emitted FIRST in input iteration order, then ordered walk.
        let first_two: Vec<&DispatchAction> = plan.actions.iter().take(2).collect();
        assert!(matches!(
            first_two[0],
            DispatchAction::Skip {
                issue_number: 5,
                reason: CandidateDisposition::ActivePr
            }
        ));
        assert!(matches!(
            first_two[1],
            DispatchAction::Skip {
                issue_number: 7,
                reason: CandidateDisposition::DependencyUnresolved
            }
        ));
    }

    // ---- 9. Task 5: sanitize_dispatch_summary + ReadyCandidateSource ------

    #[test]
    fn sanitize_dispatch_summary_aggregates_and_redacts() {
        let summary = DispatchSummary {
            started: 2,
            skipped: 1,
            no_eligible: 1,
            queued: 3,
            lane_capacity: 4,
            in_flight_before: 1,
        };
        let mk_audit = || crate::account_selector::SelectionAudit {
            eligible_count: 1,
            excluded_count: 0,
            policy_name: "default".to_string(),
            diversity_outcome: crate::account_selector::DiversityOutcome::NotApplicable,
            selected_rank: Some(1),
            per_account: vec![],
        };
        let actions = vec![
            DispatchAction::Start {
                issue_number: 7,
                job_id: "issue-7".into(),
                attempt_id: "issue-7-plan".into(),
                stage: "plan".into(),
                account_id: "acct-secret-7".into(),
                alias: "Pool A".into(),
                group: "team-a".into(),
                rank: 1,
                audit: mk_audit(),
            },
            DispatchAction::Queued {
                issue_number: 8,
                reason: QueuedReason::LaneCapacityExhausted,
            },
        ];
        let line = sanitize_dispatch_summary(&summary, &actions);
        assert!(!line.contains('\n'), "single line");
        assert!(line.contains("started=2"), "{line}");
        assert!(
            line.contains("skipped=1")
                && line.contains("no_eligible=1")
                && line.contains("queued=3"),
            "{line}"
        );
        assert!(
            line.contains("lane_capacity=4") && line.contains("in_flight_before=1"),
            "{line}"
        );
        assert!(
            !line.contains("acct-secret-7"),
            "raw account_id must NOT leak: {line}"
        );
        // alias/group MAY appear (sanitized): the started account is shown as alias/group
        assert!(
            line.contains("Pool A") || line.contains("team-a"),
            "sanitized alias/group shown: {line}"
        );
        assert_eq!(
            line,
            sanitize_dispatch_summary(&summary, &actions),
            "deterministic"
        );
    }

    #[tokio::test]
    async fn fake_ready_candidate_source_returns_numbers() {
        let src = FakeReadyCandidateSource {
            numbers: vec![10, 20, 30],
        };
        assert_eq!(src.list_ready().await.unwrap(), vec![10, 20, 30]);
    }
}
