use std::io::{self, Write};
use std::process::ExitCode;

use clap::{CommandFactory, Parser, Subcommand};

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Parser)]
#[command(
    name = "overmind",
    version,
    about = "Overmind master CLI",
    long_about = None,
    disable_help_subcommand = true
)]
struct Cli {
    /// Path to the master config file
    #[arg(
        long,
        value_name = "PATH",
        default_value = overmind::config::DEFAULT_CONFIG_PATH,
        global = true,
    )]
    config: std::path::PathBuf,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Run the master daemon (Slice 1 stub: idle until SIGTERM)
    Master,
    /// Print the workers table from the master state DB.
    Status {
        /// Emit JSON instead of the default text table.
        #[arg(long)]
        json: bool,
    },
    /// Load and validate the config, then print it as YAML.
    ///
    /// Pre-Slice-7 `overmind status` did this; in Slice 7 `status` was
    /// rewritten to query the state DB, and this verb preserves the
    /// old behaviour for callers that want a config-validation echo.
    ConfigShow,
    /// Publish a test job to the named worker and wait for the reply.
    /// Three default-on assertions run after the reply arrives (slice 8);
    /// pass the corresponding --no-assert-* flag to opt out.
    SubmitTestJob {
        /// Worker id, must be present in the config's workers[]
        #[arg(value_name = "worker-id")]
        worker_id: String,

        /// Skip the heartbeat freshness check against the state DB.
        #[arg(long = "no-assert-heartbeat", action = clap::ArgAction::SetFalse, default_value_t = true)]
        assert_heartbeat: bool,

        /// Skip the NFS marker round-trip check (pre/worker/post triple-compare).
        #[arg(long = "no-assert-nfs", action = clap::ArgAction::SetFalse, default_value_t = true)]
        assert_nfs: bool,

        /// Skip the docker-registry prefix check on the worker-echoed image.
        #[arg(long = "no-assert-registry", action = clap::ArgAction::SetFalse, default_value_t = true)]
        assert_registry: bool,
    },
    /// Run submit-test-job with all assertions against each enabled
    /// worker; exit 0 iff every worker passes. Phase 1 exit criterion.
    #[command(name = "verify-phase-1")]
    VerifyPhase1 {
        /// Workers to verify. Default: all enabled workers in --config.
        #[arg(value_name = "worker-id")]
        worker_ids: Vec<String>,
    },
    /// Bootstrap an Ubuntu worker over SSH (idempotent). Resolves the
    /// worker from --config, scps the worker binary and rendered systemd
    /// unit, and runs scripts/worker-bootstrap.sh remotely.
    BootstrapWorker {
        /// Worker id, must be present in the config's workers[]
        #[arg(value_name = "worker-id")]
        worker_id: String,
        /// Override the SSH private key path. Default: the `overmind`
        /// system user's ~/.ssh/id_ed25519 (resolved via `getent passwd`).
        #[arg(long = "ssh-identity", value_name = "PATH")]
        ssh_identity: Option<std::path::PathBuf>,
    },
    /// Overwrite <nfs_export>/test-marker.txt with a fresh
    /// "overmind-master-<unix-ts>\n" body and chown 1000:1000 + chmod 0644.
    /// Use this to recover after `rm`ing the marker for an --assert-nfs
    /// test, or any time you want a fresh ts.
    ResetNfsMarker,
    /// Build docker/tracer/Dockerfile and push to
    /// <docker_registry>/overmind/tracer:latest. Run once after install
    /// (install.sh step 11.5 does this automatically) or any time you
    /// want to refresh the tracer image.
    BuildTracer {
        /// Path to the build context (must contain Dockerfile).
        #[arg(long, value_name = "PATH", default_value = "./docker/tracer")]
        context: std::path::PathBuf,
    },
    /// Phase 2a input gate: load+validate+render the repo-owned
    /// OVERMIND_WORKFLOW.md and create/find the single `## Overmind
    /// Workpad` comment, recording the Lane Claim — or write the
    /// Workpad blocked/invalid_workflow and claim nothing.
    ClaimIssue {
        /// Issue number whose Workpad to manage.
        #[arg(value_name = "issue-number")]
        issue_number: u64,
        /// Prepared local repo containing OVERMIND_WORKFLOW.md.
        #[arg(long, value_name = "PATH", default_value = ".")]
        repo_path: std::path::PathBuf,
        /// Account identity to claim. Phase 2a: single account.
        #[arg(long, value_name = "ACCOUNT", default_value = "default")]
        account: String,
        /// Lane identity to claim. Phase 2a: single lane.
        #[arg(long, value_name = "LANE", default_value = "0")]
        lane: String,
    },
    /// Phase 2a Plan gate: run the `plan` stage for a previously
    /// claimed issue and apply the executability gate — Workpad
    /// `planning`, then `proceed`/`pending`/`blocked`/`failed` with a
    /// typed reason code. The issue must already be claimed
    /// (`claim-issue`).
    PlanIssue {
        /// Issue number whose claimed job to plan.
        #[arg(value_name = "issue-number")]
        issue_number: u64,
        /// Prepared local repo containing OVERMIND_WORKFLOW.md and the
        /// `.overmind/` artifact dir.
        #[arg(long, value_name = "PATH", default_value = ".")]
        repo_path: std::path::PathBuf,
    },
    /// Phase 2a lane runtime: create the single-account lane (git
    /// worktree + branch `overmind/issue-<N>`), git-exclude the
    /// resolved artifact dir, scaffold the `.overmind/` artifact tree,
    /// persist the runtime durable record, and run the `plan` stage
    /// INSIDE the lane (reusing #46's gate). The issue must already be
    /// claimed (`claim-issue`). Execute/Verify/PR are later slices.
    RunLane {
        /// Issue number whose claimed job to run a lane for.
        #[arg(value_name = "issue-number")]
        issue_number: u64,
        /// Prepared local repo containing OVERMIND_WORKFLOW.md (may be
        /// the main checkout or itself a worktree).
        #[arg(long, value_name = "PATH", default_value = ".")]
        repo_path: std::path::PathBuf,
    },
    /// Phase 2a Execute stage: run the `execute` stage for a
    /// previously-claimed issue INSIDE its existing lane worktree (a
    /// prior `run-lane` must have created it). The stage modifies
    /// tracked files and writes the PR draft artifacts
    /// (`.overmind/pr/{title,body,commit_message}.md`) + a schema-valid
    /// `.overmind/stages/execute.json`. It does NOT create the PR or
    /// commit/push (that is a later slice). Workpad -> `executing` then
    /// the gate outcome.
    ExecuteIssue {
        /// Issue number whose claimed job to run the execute stage for.
        #[arg(value_name = "issue-number")]
        issue_number: u64,
        /// Prepared local repo containing OVERMIND_WORKFLOW.md (used to
        /// resolve the GitHub repo/branch; the execute stage runs in the
        /// persisted lane worktree from the prior `run-lane`).
        #[arg(long, value_name = "PATH", default_value = ".")]
        repo_path: std::path::PathBuf,
    },
    /// Phase 2a Verify stage: run the `verify` stage for a
    /// previously-claimed issue INSIDE its existing lane worktree (a
    /// prior `run-lane` + `execute-issue` must have prepared it). The
    /// stage runs the workflow-required validation command(s) and writes
    /// a schema-valid `.overmind/stages/verify.json`. On a clean gate +
    /// the master's Final Transition Check the durable job is marked
    /// `reviewable` (the Workpad stays `verifying` and reflects it). It
    /// does NOT create the PR or commit/push (that is #50). Workpad ->
    /// `verifying` then the gate / final-check outcome.
    VerifyIssue {
        /// Issue number whose claimed job to run the verify stage for.
        #[arg(value_name = "issue-number")]
        issue_number: u64,
        /// Prepared local repo containing OVERMIND_WORKFLOW.md (used to
        /// resolve the GitHub repo/branch; the verify stage runs in the
        /// persisted lane worktree from the prior `run-lane`).
        #[arg(long, value_name = "PATH", default_value = ".")]
        repo_path: std::path::PathBuf,
    },
    /// Phase 2a PR Lifecycle: open (or adopt) the GitHub PR for a
    /// previously-`reviewable` issue. A prior `claim-issue` +
    /// `run-lane` + `execute-issue` + `verify-issue` must have left the
    /// durable job `reviewable` with the persisted lane worktree
    /// carrying the execute change set + the #48 PR Draft Artifacts +
    /// schema-valid execute.json/verify.json. The master commits the
    /// change set (using pr/commit_message.md), pushes the lane branch,
    /// composes the PR body FRESH from the stage outputs (the 8 frozen
    /// sections), runs `gh pr create` (or adopts an existing PR — never
    /// a second one), persists pr_number/pr_url, and transitions the
    /// Workpad to `pr_opened`. A blocking follow-up in a stage output
    /// holds the parent `blocked` and opens NO PR (DEFENSIVE — the
    /// verify gate already filtered verify.json). It creates NO
    /// follow-up GitHub issues (that stays #43).
    OpenPrIssue {
        /// Issue number whose `reviewable` job to open the PR for.
        #[arg(value_name = "issue-number")]
        issue_number: u64,
        /// Prepared local repo containing OVERMIND_WORKFLOW.md (used to
        /// resolve the GitHub repo/branch; the PR lifecycle runs in the
        /// persisted lane worktree from the prior `run-lane`).
        #[arg(long, value_name = "PATH", default_value = ".")]
        repo_path: std::path::PathBuf,
    },
    /// Issue #87: read the parent Workpad's follow_up_evidence and create
    /// linked GitHub follow-up issues for any not already in created_follow_ups.
    /// Idempotent by source-index alignment; writes back the Workpad
    /// after each successful create (partial-batch durability).
    CreateFollowUpIssues {
        #[arg(value_name = "issue-number")]
        issue_number: u64,
        #[arg(long, value_name = "PATH", default_value = ".")]
        repo_path: std::path::PathBuf,
    },
    /// Issue #89: run the OBSERVATION-ONLY auto-merge dry-run for the
    /// parent issue. Reads the parent JobRow + the three Stage Outputs
    /// already pre-written by `plan-issue`/`execute-issue`/`verify-issue`
    /// from `<stage_output_path>/<stage>.json`, derives the
    /// `MergeReadinessEvidence` via the pure #88 builder, evaluates the
    /// `DryRunVerdict` via the pure #89 evaluator against
    /// operator-supplied `PolicyInputs` (or `None` → `policy_missing`
    /// verdict), writes a `DryRunAudit` to the parent Workpad, and
    /// prints the rendered lines + JSON to stdout. Never calls a merge
    /// mutation (AC5: this is a dry-run by contract).
    DryRunMerge {
        #[arg(value_name = "issue-number")]
        issue_number: u64,
        #[arg(long, value_name = "PATH", default_value = ".")]
        repo_path: std::path::PathBuf,
        /// Optional path to a JSON file with `PolicyInputs`. Absent →
        /// the evaluator returns `policy_missing` (the default Phase-2
        /// path).
        #[arg(long, value_name = "PATH")]
        policy_config: Option<std::path::PathBuf>,
    },
    /// Sync the operator-owned account inventory (config desired state)
    /// into the durable account snapshot (Phase 2b #59). Idempotent.
    SyncAccounts,
    /// Clear an active token-exhaustion cooldown for the given account
    /// (Phase 2b #60). Idempotent: exits 0 even if no cooldown is active.
    CooldownClear {
        /// Account identity whose active cooldown to clear.
        #[arg(long, value_name = "ACCOUNT_ID")]
        account: String,
    },
    /// Diagnostic: run the pure account selector over the current
    /// account inventory for a given issue + stage and print a sanitized
    /// selection summary (Phase 2b #61). Records a selection-audit row.
    /// Does NOT acquire a lease or write a Workpad (that is #62).
    SelectAccount {
        /// Issue number (i64 — matches the DB job/issue storage
        /// boundary; sibling verbs use u64 for the GitHub-facing arg,
        /// this diagnostic verb deliberately mirrors the DB column type).
        #[arg(long)]
        issue: i64,
        /// The stage to select for (e.g. execute).
        #[arg(long)]
        stage: String,
    },
    /// Phase 2b (#62): run ONE deterministic parallel-dispatch round —
    /// enumerate `ready-for-agent` candidates (one bounded GitHub call),
    /// reconcile against the DB, select accounts, and acquire stage-
    /// attempt leases + record selection audit for each started attempt.
    /// Does NOT run a stage container (#63) or write a Workpad (#64).
    DispatchOnce {
        /// Prepared local repo (used to resolve the GitHub repo slug).
        #[arg(long, value_name = "PATH", default_value = ".")]
        repo_path: std::path::PathBuf,
    },
    /// Phase 2c (#72): diagnostic — run the reconciliation-first dispatch
    /// guard for one issue (read durable evidence DB-first, classify, and
    /// record a sanitized reconciliation decision on a conflict/gating
    /// outcome). READ-ONLY of dispatch: it acquires NO lease, allocates
    /// NO worker/lane, runs NO stage, and never writes/corrects the
    /// GitHub Workpad. SEPARATE from the #51 claim-time duplicate-dispatch
    /// guard. Exit 0 on a CONTINUE decision (`proceed` OR `resume` — the
    /// AC1/AC5 resume path), 2 on a conflict/gating decision
    /// (`blocked`/`pending_attach`/`failed`/`done`/`requeue`) OR a bad
    /// config (the codebase-wide config-class exit-2 convention), 1 on a
    /// runtime/DB/slug infra error.
    ReconcileDispatch {
        /// Issue number to reconcile-check.
        #[arg(long)]
        issue: u64,
        /// Prepared local repo (used to resolve the GitHub repo slug for
        /// the bounded duplicate-PR lookup on ambiguous evidence).
        #[arg(long, value_name = "PATH", default_value = ".")]
        repo_path: std::path::PathBuf,
    },
    /// Phase 2c (#73): master restart recovery — run a reconciliation
    /// pass over every non-terminal job BEFORE normal dispatch and APPLY
    /// the safe durable next state (the APPLY delta over #72's
    /// decide+gate). Reuses #72's reconcile_before_dispatch; NEVER
    /// creates a PR, acquires a lease, or starts a worker; validates
    /// every transition via #71 try_transition + assert_forward_stage.
    /// Exit 0 clean, 2 on needs-attention OR bad config (codebase
    /// config-class exit-2 convention), 1 on runtime/DB/slug infra error.
    RecoverRestart {
        /// Prepared local repo (used to resolve the GitHub repo slug for
        /// the bounded duplicate-PR lookup on ambiguous evidence).
        #[arg(long, value_name = "PATH", default_value = ".")]
        repo_path: std::path::PathBuf,
    },
    /// Phase 2e Slice 2 (#135): manual dependency reconciliation pass for one
    /// GitHub repo. Lists every open `afk-slice` issue, re-reads persisted
    /// bodies + labels, validates the dependency graph (#130/#131/#132),
    /// applies the resulting label plan + one `## Dependency Attention` note
    /// per attention case (#133), and prints a sanitized summary. Does NOT
    /// acquire leases, start workers, or mutate Workpads (#134's preflight
    /// invariant). Exit 0 on a clean reconciliation pass even when the
    /// summary reports `failed > 0` (per-issue gh failures are surfaced in
    /// the printed `failed=` count for the operator to parse — the summary
    /// line is the canonical signal); exit 2 on infra/config failure
    /// (matches the codebase's exit-2 convention); exit 1 on runtime/DB
    /// infra error.
    ReconcileDependencies {
        /// GitHub repo slug, e.g. `owner/name`. Required.
        #[arg(long, value_name = "OWNER/NAME")]
        repo: String,
        /// Reserved for Slice-2 v2 per-repo state-db routing; currently
        /// ignored. The handler resolves the state DB exclusively from
        /// `--config`. Default: current directory.
        #[arg(long, value_name = "PATH", default_value = ".")]
        repo_path: std::path::PathBuf,
    },
    /// Phase 2c (#74): worker container & session interruption recovery
    /// — run a lane-liveness recovery pass over every non-terminal job
    /// BEFORE normal dispatch. Classifies worker-restart / stale-heartbeat
    /// / container-exit / session-interruption / lost-lane into typed #71
    /// LaneStates from DURABLE evidence; attempts same-worker grace-window
    /// recovery ONLY when evidence is consistent + the lease is valid;
    /// NEVER reuses an expired lease, starts a worker, or writes the
    /// Workpad. Exit 0 clean, 2 on needs-attention OR bad config (codebase
    /// config-class exit-2 convention), 1 on runtime/DB/slug infra error.
    RecoverWorkers {
        /// Prepared local repo (used to resolve the GitHub repo slug,
        /// kept for parity with recover-restart; #74 does NO gh call).
        #[arg(long, value_name = "PATH", default_value = ".")]
        repo_path: std::path::PathBuf,
    },
    /// Phase 2c (#75): stage output trust & stale detection — run a
    /// stage-output-trust pass over every non-terminal job BEFORE
    /// normal dispatch. Reads the structured stage-output artifact
    /// READ-ONLY and classifies it into a closed trust outcome
    /// (trusted/stale/ignored/contradictory/invalid/missing/
    /// attach_needed); stale/contradictory/invalid/missing/attach
    /// fail closed, trusted is RECORDED so completed work is not
    /// re-run. It NEVER mutates the job stage, creates a PR/lease/
    /// worker, touches git/docker, or writes the Workpad. Exit 0 clean,
    /// 2 on needs-attention OR bad config (codebase config-class exit-2
    /// convention), 1 on runtime/DB/slug infra error.
    VerifyStageOutputs {
        /// Prepared local repo (used to resolve the GitHub repo slug,
        /// kept for parity with recover-workers; #75 does NO gh call).
        #[arg(long, value_name = "PATH", default_value = ".")]
        repo_path: std::path::PathBuf,
    },
    /// Phase 2c (#76): render the pending-attach Workpad guide for every
    /// non-terminal job whose persisted reconciliation state needs human
    /// attention. Exit 0 clean, 2 needs-attention, 1 infra.
    RenderPendingAttach {
        #[arg(long, value_name = "PATH", default_value = ".")]
        repo_path: std::path::PathBuf,
    },
    /// Phase 2b (#64): operator op — disable an account (it becomes a
    /// HARD selection exclusion). Idempotent; appends an audit event.
    AccountDisable {
        /// Account identity to disable.
        #[arg(long, value_name = "ACCOUNT_ID")]
        account: String,
    },
    /// Phase 2b (#64): operator op — re-enable a disabled account.
    /// Idempotent; appends an audit event.
    AccountEnable {
        /// Account identity to enable.
        #[arg(long, value_name = "ACCOUNT_ID")]
        account: String,
    },
    /// Phase 2b (#64): operator op — reset an account's health: clear
    /// any active token-exhaustion cooldown AND re-enable it (Phase-2b
    /// has no live auth probe — that is Phase-2c — so reset-health is a
    /// composite of cooldown-clear + enable, not an auth_health column).
    /// Idempotent; appends audit events for whatever it changed.
    AccountResetHealth {
        /// Account identity whose health to reset.
        #[arg(long, value_name = "ACCOUNT_ID")]
        account: String,
    },
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(e) => {
            // clap prints errors to stderr and version/help to stdout.
            // Its exit_code mirrors that distinction: 0 for --help/--version,
            // 2 for everything else.
            let code = if e.use_stderr() { 2 } else { 0 };
            e.print().ok();
            return ExitCode::from(code);
        }
    };

    match cli.command {
        None => {
            // Mirror Slice 1/2 behavior: no args → print help, exit 0.
            let mut cmd = Cli::command();
            cmd.print_help().ok();
            println!();
            ExitCode::SUCCESS
        }
        Some(Commands::Master) => run_master(&cli.config),
        Some(Commands::Status { json }) => run_status(&cli.config, json),
        Some(Commands::ConfigShow) => run_config_show(&cli.config),
        Some(Commands::SubmitTestJob {
            worker_id,
            assert_heartbeat,
            assert_nfs,
            assert_registry,
        }) => run_submit_test_job(
            &cli.config,
            &worker_id,
            overmind::verify::AssertionOpts {
                heartbeat: assert_heartbeat,
                nfs: assert_nfs,
                registry: assert_registry,
            },
        ),
        Some(Commands::VerifyPhase1 { worker_ids }) => run_verify_phase_1(&cli.config, &worker_ids),
        Some(Commands::BootstrapWorker {
            worker_id,
            ssh_identity,
        }) => run_bootstrap_worker(&cli.config, &worker_id, ssh_identity.as_deref()),
        Some(Commands::ResetNfsMarker) => run_reset_nfs_marker(&cli.config),
        Some(Commands::BuildTracer { context }) => run_build_tracer(&cli.config, &context),
        Some(Commands::ClaimIssue {
            issue_number,
            repo_path,
            account,
            lane,
        }) => run_claim_issue(&cli.config, issue_number, &repo_path, &account, &lane),
        Some(Commands::PlanIssue {
            issue_number,
            repo_path,
        }) => run_plan_issue(&cli.config, issue_number, &repo_path),
        Some(Commands::RunLane {
            issue_number,
            repo_path,
        }) => run_lane_cli(&cli.config, issue_number, &repo_path),
        Some(Commands::ExecuteIssue {
            issue_number,
            repo_path,
        }) => run_execute_issue(&cli.config, issue_number, &repo_path),
        Some(Commands::VerifyIssue {
            issue_number,
            repo_path,
        }) => run_verify_issue(&cli.config, issue_number, &repo_path),
        Some(Commands::OpenPrIssue {
            issue_number,
            repo_path,
        }) => run_open_pr_issue(&cli.config, issue_number, &repo_path),
        Some(Commands::CreateFollowUpIssues {
            issue_number,
            repo_path,
        }) => run_create_follow_up_issues_cli(issue_number, &repo_path),
        Some(Commands::DryRunMerge {
            issue_number,
            repo_path,
            policy_config,
        }) => run_dry_run_merge_cli(
            &cli.config,
            issue_number,
            &repo_path,
            policy_config.as_deref(),
        ),
        Some(Commands::SyncAccounts) => run_sync_accounts(&cli.config),
        Some(Commands::CooldownClear { account }) => run_cooldown_clear(&cli.config, &account),
        Some(Commands::SelectAccount { issue, stage }) => {
            run_select_account(&cli.config, issue, &stage)
        }
        Some(Commands::DispatchOnce { repo_path }) => run_dispatch_once(&cli.config, &repo_path),
        Some(Commands::ReconcileDispatch { issue, repo_path }) => {
            run_reconcile_dispatch(&cli.config, issue, &repo_path)
        }
        Some(Commands::RecoverRestart { repo_path }) => {
            run_recover_restart(&cli.config, &repo_path)
        }
        Some(Commands::ReconcileDependencies { repo, repo_path }) => {
            run_reconcile_dependencies(&cli.config, &repo, &repo_path)
        }
        Some(Commands::RecoverWorkers { repo_path }) => {
            run_recover_workers(&cli.config, &repo_path)
        }
        Some(Commands::VerifyStageOutputs { repo_path }) => {
            run_verify_stage_outputs(&cli.config, &repo_path)
        }
        Some(Commands::RenderPendingAttach { repo_path }) => {
            run_render_pending_attach(&cli.config, &repo_path)
        }
        Some(Commands::AccountDisable { account }) => run_account_disable(&cli.config, &account),
        Some(Commands::AccountEnable { account }) => run_account_enable(&cli.config, &account),
        Some(Commands::AccountResetHealth { account }) => {
            run_account_reset_health(&cli.config, &account)
        }
    }
}

fn run_config_show(path: &std::path::Path) -> ExitCode {
    let cfg = match overmind::config::load_from_path(path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    match serde_yml::to_string(&cfg) {
        Ok(s) => {
            print!("{s}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            let _ = writeln!(io::stderr(), "error: failed to serialize config: {e}");
            ExitCode::from(2)
        }
    }
}

fn run_status(config_path: &std::path::Path, as_json: bool) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    init_tracing();
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    rt.block_on(async move {
        let store =
            match overmind::state::StateStore::open_read_only(&cfg.master.database_url).await {
                Ok(s) => s,
                Err(overmind::state::StoreError::Missing { path }) => {
                    let _ = writeln!(
                        io::stderr(),
                        "error: state DB {} does not exist — has 'overmind master' run yet?",
                        path.display()
                    );
                    return ExitCode::from(2);
                }
                Err(overmind::state::StoreError::Other(e)) => {
                    let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                    return ExitCode::from(1);
                }
            };
        let rows = match store.list_workers().await {
            Ok(r) => r,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: reading state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        if as_json {
            print_status_json(&rows)
        } else {
            print_status_table(&rows)
        }
    })
}

fn print_status_json(rows: &[overmind::state::WorkerRow]) -> ExitCode {
    use serde_json::{json, Value};
    let out: Vec<Value> = rows
        .iter()
        .map(|r| {
            let payload: Value = serde_json::from_str(&r.last_payload).unwrap_or(Value::Null);
            json!({
                "id": r.id,
                "last_seen_at": r.last_seen_at,
                "stale": r.stale,
                "lanes": payload.get("lanes").cloned().unwrap_or(Value::Null),
                "host": payload.get("host").cloned().unwrap_or(Value::Null),
            })
        })
        .collect();
    match serde_json::to_string(&Value::Array(out)) {
        Ok(s) => {
            println!("{s}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            let _ = writeln!(io::stderr(), "error: encoding JSON: {e}");
            ExitCode::from(1)
        }
    }
}

fn print_status_table(rows: &[overmind::state::WorkerRow]) -> ExitCode {
    if rows.is_empty() {
        println!("(no workers have reported yet)");
        return ExitCode::SUCCESS;
    }
    println!(
        "{:<10}  {:<18}  {:<5}  {:<22}  {:<6}  {:<7}  {:<8}",
        "ID", "LAST_SEEN", "STALE", "LANES", "CPU%", "MEM_GB", "DISK_GB"
    );
    for r in rows {
        let payload: serde_json::Value =
            serde_json::from_str(&r.last_payload).unwrap_or(serde_json::Value::Null);
        let lanes_summary = lanes_short(&payload);
        let (cpu, mem, disk) = host_metrics_for_display(&payload);
        let last_seen = humanize_last_seen(&r.last_seen_at);
        let stale_str = if r.stale { "true" } else { "false" };
        println!(
            "{:<10}  {:<18}  {:<5}  {:<22}  {:<6.1}  {:<7.2}  {:<8.1}",
            r.id, last_seen, stale_str, lanes_summary, cpu, mem, disk
        );
    }
    ExitCode::SUCCESS
}

fn lanes_short(payload: &serde_json::Value) -> String {
    let lanes = match payload.get("lanes").and_then(|v| v.as_array()) {
        Some(l) => l,
        None => return "?".to_string(),
    };
    lanes
        .iter()
        .map(|l| {
            let id = l.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
            let state = l.get("state").and_then(|v| v.as_str()).unwrap_or("?");
            let job = l.get("job_id").and_then(|v| v.as_str());
            match job {
                Some(j) => format!("{id}:{state}({j})"),
                None => format!("{id}:{state}"),
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn host_metrics_for_display(payload: &serde_json::Value) -> (f64, f64, f64) {
    let host = payload.get("host");
    let cpu = host
        .and_then(|h| h.get("cpu_pct"))
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let mem = host
        .and_then(|h| h.get("mem_used_gb"))
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let disk = host
        .and_then(|h| h.get("disk_free_gb"))
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    (cpu, mem, disk)
}

fn humanize_last_seen(rfc3339: &str) -> String {
    let parsed = match chrono::DateTime::parse_from_rfc3339(rfc3339) {
        Ok(dt) => dt.with_timezone(&chrono::Utc),
        Err(_) => return rfc3339.to_string(),
    };
    let now = chrono::Utc::now();
    let elapsed = now.signed_duration_since(parsed);
    let secs = elapsed.num_seconds();
    if (0..60).contains(&secs) {
        format!("{secs}s ago")
    } else if (60..3600).contains(&secs) {
        format!("{}m {}s ago", secs / 60, secs % 60)
    } else {
        rfc3339.to_string()
    }
}

fn run_submit_test_job(
    config_path: &std::path::Path,
    worker_id: &str,
    opts: overmind::verify::AssertionOpts,
) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    // D14: CLI-layer exit-2 gate. MUST run before submit_with_assertions.
    if let Err(code) = overmind::verify::validate_worker_enabled(&cfg, worker_id, config_path) {
        return code;
    }
    init_tracing();
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    rt.block_on(async move {
        let report = overmind::verify::submit_with_assertions(&cfg, worker_id, opts).await;
        overmind::verify::render_one(&report);
        if report.passed() {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(1)
        }
    })
}

fn run_verify_phase_1(config_path: &std::path::Path, worker_ids: &[String]) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    init_tracing();
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    rt.block_on(overmind::verify::verify_phase_1(
        &cfg,
        worker_ids,
        config_path,
    ))
}

fn init_tracing() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(io::stderr)
        .try_init();
}

fn run_master(config_path: &std::path::Path) -> ExitCode {
    eprintln!("[overmind master] starting (version {VERSION})");

    // Slice 6 didn't load the config here. Slice 7 needs database_url
    // + rabbitmq_url + heartbeat.*, so we load + validate up-front and
    // fail with exit 2 on a bad config (matches every other CLI verb).
    // This happens BEFORE init_tracing / the daemon runtime so a config
    // error short-circuits cheaply — CLI-shell responsibility.
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[overmind master] {e}");
            return ExitCode::from(2);
        }
    };

    init_tracing();

    // The daemon lifecycle (registry / AMQP / heartbeat / shutdown /
    // cleanup / failure policy) lives in `overmind::daemon`. The CLI
    // shell only maps the daemon result to a process exit code.
    ExitCode::from(overmind::daemon::run(cfg).code())
}

fn run_bootstrap_worker(
    config_path: &std::path::Path,
    worker_id: &str,
    ssh_identity: Option<&std::path::Path>,
) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    init_tracing();
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    rt.block_on(overmind::bootstrap::run_bootstrap(
        &cfg,
        worker_id,
        config_path,
        ssh_identity,
    ))
}

fn run_build_tracer(config_path: &std::path::Path, context: &std::path::Path) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    init_tracing();
    match overmind::tracer::build_and_push(&cfg, context) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let _ = writeln!(io::stderr(), "error: build-tracer failed: {e:#}");
            ExitCode::from(1)
        }
    }
}

fn run_reset_nfs_marker(config_path: &std::path::Path) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    let set_perms = std::env::var("OVERMIND_SKIP_PERMS").is_err();
    match overmind::nfs::reset_marker(&cfg, set_perms) {
        Ok(()) => {
            eprintln!(
                "[overmind] wrote {}",
                overmind::nfs::marker_path(&cfg).display()
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            let _ = writeln!(
                io::stderr(),
                "error: reset-nfs-marker failed for {}: {e} (need root, or set OVERMIND_SKIP_PERMS=1 to skip chown)",
                overmind::nfs::marker_path(&cfg).display()
            );
            ExitCode::from(1)
        }
    }
}

fn run_sync_accounts(config_path: &std::path::Path) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2); // codebase config-error convention
        }
    };
    let mut inputs = Vec::with_capacity(cfg.accounts.len());
    for a in &cfg.accounts {
        match overmind::accounts::snapshot_input_from_entry(
            &a.account_id,
            &a.alias,
            &a.group,
            &a.provider,
            &a.credential_ref,
            a.enabled,
            a.weight,
            a.max_concurrent_leases,
        ) {
            Ok(i) => inputs.push(i),
            Err(e) => {
                let _ = writeln!(io::stderr(), "account {:?} invalid: {e}", a.account_id);
                return ExitCode::from(2);
            }
        }
    }
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    rt.block_on(async move {
        let state =
            match overmind::state::StateStore::open(&cfg.master.database_url).await {
                Ok(s) => s,
                Err(e) => {
                    let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                    return ExitCode::from(1);
                }
            };
        match state
            .sync_accounts(
                &inputs,
                overmind::accounts::AuditActorKind::Master,
                &overmind::protocol::now_rfc3339(),
            )
            .await
        {
            Ok(o) => {
                println!(
                    "sync-accounts: created={} updated={} untombstoned={} tombstoned={} unchanged={}",
                    o.created, o.updated, o.untombstoned, o.tombstoned, o.unchanged
                );
                ExitCode::SUCCESS
            }
            Err(e) => {
                let _ = writeln!(io::stderr(), "sync-accounts failed: {e:#}");
                ExitCode::from(1)
            }
        }
    })
}

fn run_cooldown_clear(config_path: &std::path::Path, account_id: &str) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    rt.block_on(async move {
        let state = match overmind::state::StateStore::open(&cfg.master.database_url).await {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        match state
            .clear_cooldown(
                account_id,
                overmind::accounts::AuditActorKind::Operator,
                &overmind::protocol::now_rfc3339(),
                None,
            )
            .await
        {
            Ok(overmind::token_classifier::CooldownClearOutcome::Cleared) => {
                println!("cooldown-clear: cleared account={account_id}");
                ExitCode::SUCCESS
            }
            Ok(overmind::token_classifier::CooldownClearOutcome::NoActiveCooldown) => {
                println!("cooldown-clear: no active cooldown account={account_id}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                let _ = writeln!(io::stderr(), "cooldown-clear failed: {e:#}");
                ExitCode::from(1)
            }
        }
    })
}

fn run_set_account_enabled(
    config_path: &std::path::Path,
    account_id: &str,
    enabled: bool,
) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    let verb = if enabled {
        "account-enable"
    } else {
        "account-disable"
    };
    rt.block_on(async move {
        let state = match overmind::state::StateStore::open(&cfg.master.database_url).await {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        match state
            .set_account_enabled(
                account_id,
                enabled,
                overmind::accounts::AuditActorKind::Operator,
                &overmind::protocol::now_rfc3339(),
                None,
            )
            .await
        {
            Ok(overmind::state::AccountEnableOutcome::Changed) => {
                let what = if enabled { "enabled" } else { "disabled" };
                println!("{verb}: {what} account={account_id}");
                ExitCode::SUCCESS
            }
            Ok(overmind::state::AccountEnableOutcome::Unchanged) => {
                let what = if enabled { "enabled" } else { "disabled" };
                println!("{verb}: unchanged (already {what}) account={account_id}");
                ExitCode::SUCCESS
            }
            Ok(overmind::state::AccountEnableOutcome::NotFound) => {
                let _ = writeln!(io::stderr(), "{verb}: unknown account={account_id}");
                ExitCode::from(1)
            }
            Err(e) => {
                let _ = writeln!(io::stderr(), "{verb} failed: {e:#}");
                ExitCode::from(1)
            }
        }
    })
}

fn run_account_disable(config_path: &std::path::Path, account_id: &str) -> ExitCode {
    run_set_account_enabled(config_path, account_id, false)
}

fn run_account_enable(config_path: &std::path::Path, account_id: &str) -> ExitCode {
    run_set_account_enabled(config_path, account_id, true)
}

fn run_account_reset_health(config_path: &std::path::Path, account_id: &str) -> ExitCode {
    // Phase-2b reset-health = composite clear-cooldown + enable (D1: no
    // auth_health column; Phase-2c adds the live probe). Both ops are
    // idempotent so this is safe to re-run.
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    rt.block_on(async move {
        let state = match overmind::state::StateStore::open(&cfg.master.database_url).await {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        let now = overmind::protocol::now_rfc3339();
        let cleared = match state
            .clear_cooldown(
                account_id,
                overmind::accounts::AuditActorKind::Operator,
                &now,
                None,
            )
            .await
        {
            Ok(overmind::token_classifier::CooldownClearOutcome::Cleared) => "cleared",
            Ok(overmind::token_classifier::CooldownClearOutcome::NoActiveCooldown) => "none",
            Err(e) => {
                let _ = writeln!(io::stderr(), "account-reset-health (clear) failed: {e:#}");
                return ExitCode::from(1);
            }
        };
        let enabled = match state
            .set_account_enabled(
                account_id,
                true,
                overmind::accounts::AuditActorKind::Operator,
                &now,
                None,
            )
            .await
        {
            Ok(overmind::state::AccountEnableOutcome::Changed) => "enabled",
            Ok(overmind::state::AccountEnableOutcome::Unchanged) => "already-enabled",
            Ok(overmind::state::AccountEnableOutcome::NotFound) => {
                let _ = writeln!(
                    io::stderr(),
                    "account-reset-health: unknown account={account_id}"
                );
                return ExitCode::from(1);
            }
            Err(e) => {
                let _ = writeln!(io::stderr(), "account-reset-health (enable) failed: {e:#}");
                return ExitCode::from(1);
            }
        };
        println!("account-reset-health: account={account_id} cooldown={cleared} {enabled}");
        ExitCode::SUCCESS
    })
}

fn run_select_account(config_path: &std::path::Path, issue: i64, stage: &str) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    rt.block_on(async move {
        let state = match overmind::state::StateStore::open(&cfg.master.database_url).await {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        let now = overmind::protocol::now_rfc3339();
        let snaps = match state.list_account_snapshots().await {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(io::stderr(), "select-account failed: {e:#}");
                return ExitCode::from(1);
            }
        };
        let mut candidates = Vec::new();
        for s in &snaps {
            // Diagnostic verb: a per-account capacity/cooldown probe failure
            // degrades that single candidate (treated as no-cooldown / zero
            // leases) rather than aborting the whole diagnostic — the hard
            // error is reserved for the inventory load above.
            let active_cooldown = state
                .active_cooldown_for(&s.account_id, &now)
                .await
                .map(|o| o.is_some())
                .unwrap_or(false);
            let active_lease_count = state
                .count_active_leases(&s.account_id)
                .await
                .unwrap_or(0)
                .max(0) as u32;
            candidates.push(overmind::account_selector::SelectorCandidate {
                account_id: s.account_id.clone(),
                alias: s.alias.clone(),
                group: s.group.clone(),
                provider: s.provider.clone(),
                enabled: s.enabled,
                tombstoned: s.tombstoned,
                auth_health_ok: true, // Phase 2b: no live auth/health probe (Phase 2c) — Framing 2
                weight: s.weight,
                max_concurrent_leases: s.max_concurrent_leases,
                active_lease_count,
                active_cooldown,
                supported_models: Vec::new(), // no advertised model constraint in the diagnostic verb
                last_selected_at: s.last_selected_at.clone(),
            });
        }
        let ctx = overmind::account_selector::SelectionContext {
            stage: stage.to_string(),
            requested_model: None,
            prior_stage_account_id: None,
            prior_stage_group: None,
            prior_stage_provider: None,
            policy_name: "default".to_string(),
            tiebreak_seed: format!("{issue}:{stage}"),
        };
        // No live workflow in the diagnostic verb: the fully-permissive
        // default policy (no allow/prefer lists ⇒ no hard filter).
        let policy = overmind::account_selector::AccountPolicy::default();
        let outcome = overmind::account_selector::select_account(&candidates, &policy, &ctx);

        use overmind::account_selector::SelectionOutcome;
        let audit = match &outcome {
            SelectionOutcome::Selected { audit, .. }
            | SelectionOutcome::NoEligibleAllCooldown { audit }
            | SelectionOutcome::NoEligibleBlocked { audit, .. } => audit,
        };
        let outcome_kind: &str = match &outcome {
            SelectionOutcome::Selected { .. } => "selected",
            SelectionOutcome::NoEligibleAllCooldown { .. } => "all_cooldown",
            SelectionOutcome::NoEligibleBlocked { .. } => "blocked",
        };
        let mut selected_account_id: Option<String> = None;
        let mut selected_alias: Option<String> = None;
        let mut selected_group: Option<String> = None;
        let mut selected_rank: Option<u32> = None;
        let mut no_selection_reason: Option<String> = None;
        // `selected` is the alias/group pair the sanitized summary prints;
        // it borrows from the `Selected` arm so is derived here, in-place.
        let mut selected: Option<(&str, &str)> = None;
        match &outcome {
            SelectionOutcome::Selected {
                account_id,
                alias,
                group,
                rank,
                ..
            } => {
                selected_account_id = Some(account_id.clone());
                selected_alias = Some(alias.clone());
                selected_group = Some(group.clone());
                selected_rank = Some(*rank);
                selected = Some((alias.as_str(), group.as_str()));
            }
            SelectionOutcome::NoEligibleAllCooldown { .. } => {}
            SelectionOutcome::NoEligibleBlocked { reason, .. } => {
                no_selection_reason = Some(reason.as_str().to_string());
            }
        }
        let eligible_count = audit.eligible_count;
        let excluded_count = audit.excluded_count;
        let diversity_outcome = audit.diversity_outcome.as_str().to_string();
        let detail = overmind::account_selector::per_account_detail(audit);
        let rec = overmind::account_selector::SelectionRecordInput {
            job_id: format!("issue-{issue}"),
            attempt_id: format!("issue-{issue}-{stage}"),
            stage: stage.to_string(),
            policy_name: ctx.policy_name.clone(),
            eligible_count,
            excluded_count,
            selected_account_id,
            selected_alias,
            selected_group,
            selected_rank,
            diversity_outcome,
            outcome_kind: outcome_kind.to_string(),
            no_selection_reason,
        };
        if let Err(e) = state.record_selection(&rec, &detail, &now).await {
            let _ = writeln!(
                io::stderr(),
                "select-account: recording audit failed: {e:#}"
            );
            return ExitCode::from(1);
        }
        println!(
            "{}",
            overmind::account_selector::sanitize_selection_summary(audit, selected)
        );
        ExitCode::SUCCESS
    })
}

fn run_dispatch_once(config_path: &std::path::Path, repo_path: &std::path::Path) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    rt.block_on(async move {
        let state = match overmind::state::StateStore::open(&cfg.master.database_url).await {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        let repo = match overmind::workpad::GhWorkpadStore::from_repo_path(repo_path) {
            Ok(w) => w.slug().to_string(),
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "dispatch-once: resolving repo slug failed: {e:#}"
                );
                return ExitCode::from(1);
            }
        };
        let workpad = overmind::workpad::GhWorkpadStore::for_repo(repo.clone());
        let gh = overmind::reconcile_guard::GhBoundedPrLookup { repo: repo.clone() };
        // Phase 2c (#73): master restart recovery runs BEFORE normal
        // dispatch — a reconciliation pass over every non-terminal job
        // that APPLIES the safe durable next state (nudges resumable
        // rows back to `pending` for the existing #72-guarded dispatch
        // path below). It acquires NO lease and starts NO worker. It is
        // fail-closed: an infra error fails this whole round BEFORE any
        // dispatch (no partial dispatch on a half-recovered DB). Reuses
        // the already-built `state`/`workpad`/`gh` bindings (all are
        // borrowed, not moved, at this point — `source` moves `repo`
        // only below).
        //
        // NB: dispatch is CLI/scheduler-invoked (overmind has no
        // persistent daemon dispatch-loop), so there is no single
        // "startup moment" — this recovery pass runs before EVERY
        // `dispatch-once` BY DESIGN (continuous self-heal, not a
        // one-shot restart hook). That is safe and cheap because the
        // pass is IDEMPOTENT: with nothing to recover it is a fast
        // no-op (mostly `LeaveAsIs`/`AlreadyRecovered`, zero writes),
        // and the bounded `gh` lookup inside #72 is ambiguity-gated so
        // a clean non-terminal set stays DB-only.
        let recovery_now = overmind::protocol::now_rfc3339();
        if let Err(e) =
            overmind::restart_recovery::recover_on_restart(&state, &workpad, &gh, &recovery_now)
                .await
        {
            let _ = writeln!(
                io::stderr(),
                "dispatch-once: restart recovery pass failed: {e:#}"
            );
            return ExitCode::from(1);
        }
        // Phase 2c (#74): worker/lane interruption recovery runs
        // immediately AFTER #73's master restart recovery and BEFORE
        // normal dispatch (both recovery passes run before normal
        // dispatch). It classifies worker-restart/stale-heartbeat/
        // container-exit/session-interruption/lost-lane into typed #71
        // LaneStates from DURABLE evidence and RECORDS a sanitized
        // decision; it acquires NO lease, starts NO worker, touches NO
        // FS/git/docker, writes NO Workpad. Like #73 it runs before
        // EVERY `dispatch-once` BY DESIGN (continuous IDEMPOTENT
        // self-heal — overmind has no daemon startup moment; a clean
        // non-terminal set is a fast no-op). Fail-closed: a
        // `recover_workers` INFRA error fails this whole round BEFORE any
        // dispatch (no partial dispatch on a half-recovered DB).
        let worker_recovery_now = overmind::protocol::now_rfc3339();
        let worker_stale = cfg.heartbeat_settings().stale_threshold_seconds;
        if let Err(e) =
            overmind::worker_recovery::recover_workers(&state, worker_stale, &worker_recovery_now)
                .await
        {
            let _ = writeln!(
                io::stderr(),
                "dispatch-once: worker recovery pass failed: {e:#}"
            );
            return ExitCode::from(1);
        }
        // Phase 2c (#75): stage-output trust & stale detection runs
        // immediately AFTER #74's worker/lane recovery and BEFORE
        // normal dispatch. It reads each non-terminal job's structured
        // stage-output artifact READ-ONLY and RECORDS a closed trust
        // outcome via #71 persistence so the merged #72/#73/#74 passes
        // do not re-run completed work (AC6); stale/contradictory/
        // invalid/missing fail closed. It acquires NO lease, starts NO
        // worker, touches NO FS-beyond-the-artifact/git/docker, writes
        // NO Workpad, and NEVER moves the job stage. Like #73/#74 it
        // runs before EVERY `dispatch-once` BY DESIGN (continuous
        // IDEMPOTENT self-heal — a clean set is a fast no-op).
        // Fail-closed: a `verify_stage_outputs` INFRA error fails this
        // whole round BEFORE any dispatch (no partial dispatch on a
        // half-verified DB).
        let stage_trust_now = overmind::protocol::now_rfc3339();
        let stage_trust_stale = cfg.heartbeat_settings().stale_threshold_seconds;
        if let Err(e) = overmind::stage_output_trust::verify_stage_outputs(
            &state,
            stage_trust_stale,
            &stage_trust_now,
        )
        .await
        {
            let _ = writeln!(
                io::stderr(),
                "dispatch-once: stage-output trust pass failed: {e:#}"
            );
            return ExitCode::from(1);
        }
        // Phase 2c (#76): the pending-attach Workpad guide runs
        // immediately AFTER #75's stage-output trust and BEFORE normal
        // dispatch. For every non-terminal job whose persisted
        // reconciliation state needs human attention it rebuilds the
        // SINGLE `## Overmind Workpad` comment with a sanitized guide
        // appended (canonical claim block preserved; single-comment;
        // per-job lesson-8b degrade). It writes ONLY the guide section
        // — never jobs.state / reconciliation_state / a PR/lease/worker
        // / git/docker / a 2nd comment. Like #73/#74/#75 it runs before
        // EVERY dispatch-once BY DESIGN (continuous IDEMPOTENT self-heal
        // — a clean set is a fast no-op). Fail-closed: a
        // render_pending_attach_guides INFRA error (DB enumerate) fails
        // this whole round BEFORE any dispatch.
        let pending_attach_now = overmind::protocol::now_rfc3339();
        if let Err(e) = overmind::pending_attach::render_pending_attach_guides(
            &state,
            &workpad,
            &pending_attach_now,
        )
        .await
        {
            let _ = writeln!(
                io::stderr(),
                "dispatch-once: pending-attach guide pass failed: {e:#}"
            );
            return ExitCode::from(1);
        }
        let source = overmind::dispatch::GhReadyCandidateSource { repo };
        let now = overmind::protocol::now_rfc3339();
        match overmind::dispatch::dispatch_once_reconciled(
            &cfg, &state, &source, &workpad, &gh, &now,
        )
        .await
        {
            Ok((plan, summary)) => {
                println!(
                    "{}",
                    overmind::dispatch::sanitize_dispatch_summary(&summary, &plan.actions)
                );
                ExitCode::SUCCESS
            }
            Err(e) => {
                let _ = writeln!(io::stderr(), "dispatch-once failed: {e:#}");
                ExitCode::from(1)
            }
        }
    })
}

fn run_reconcile_dispatch(
    config_path: &std::path::Path,
    issue: u64,
    repo_path: &std::path::Path,
) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    rt.block_on(async move {
        let state = match overmind::state::StateStore::open(&cfg.master.database_url).await {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        // Resolve the repo slug for the bounded duplicate-PR lookup (used
        // ONLY on ambiguous evidence — AC4). A slug-resolution failure is
        // infra (exit 1), mirroring dispatch-once.
        let repo = match overmind::workpad::GhWorkpadStore::from_repo_path(repo_path) {
            Ok(w) => w.slug().to_string(),
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "reconcile-dispatch: resolving repo slug failed: {e:#}"
                );
                return ExitCode::from(1);
            }
        };
        let workpad = overmind::workpad::GhWorkpadStore::for_repo(repo.clone());
        let gh = overmind::reconcile_guard::GhBoundedPrLookup { repo };
        let now = overmind::protocol::now_rfc3339();
        match overmind::reconcile_guard::reconcile_before_dispatch(
            issue, &state, &workpad, &gh, &now,
        )
        .await
        {
            Ok(outcome) => {
                let line = format!(
                    "issue {issue}: decision={} recovery={} claim_state={} lane_state={} — {}",
                    outcome.decision.as_str(),
                    outcome.recovery.as_str(),
                    outcome.claim_state.as_str(),
                    outcome.lane_state.as_str(),
                    outcome.rationale
                );
                // Patch-1 semantics: `Proceed` OR `Resume` is a CONTINUE
                // (the AC1/AC5 resume path) ⇒ exit 0; every conflict/
                // gating decision ⇒ exit 2.
                if matches!(
                    outcome.decision,
                    overmind::reconciliation::ReconciliationDecision::Proceed
                        | overmind::reconciliation::ReconciliationDecision::Resume
                ) {
                    println!("{line}");
                    ExitCode::SUCCESS
                } else {
                    let _ = writeln!(io::stderr(), "{line}");
                    ExitCode::from(2)
                }
            }
            Err(e) => {
                let _ = writeln!(io::stderr(), "reconcile-dispatch failed: {e:#}");
                ExitCode::from(1)
            }
        }
    })
}

fn run_reconcile_dependencies(
    config_path: &std::path::Path,
    repo: &str,
    repo_path: &std::path::Path,
) -> ExitCode {
    use overmind::dependency_preflight::{run_dispatch_preflight, GhOpenAfkSliceLister};
    use overmind::dependency_reconciliation::{GhAttentionNoteWriter, GhLabelApplier};
    use overmind::dependency_source::GhIssueSource;

    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    let _ = repo_path; // reserved for future per-repo state-db routing; not used in Slice-2 v1
    let db_path = match overmind::state::resolve_sqlite_path(&cfg.master.database_url) {
        Ok(p) => p,
        Err(e) => {
            let _ = writeln!(
                io::stderr(),
                "reconcile-dependencies: resolve state db path failed: {e:#}"
            );
            return ExitCode::from(2);
        }
    };
    let mut conn = match rusqlite::Connection::open(&db_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(
                io::stderr(),
                "reconcile-dependencies: open state db at {} failed: {e:#}",
                db_path.display()
            );
            return ExitCode::from(1);
        }
    };
    if let Err(e) = overmind::state::run_migrations(&mut conn) {
        let _ = writeln!(
            io::stderr(),
            "reconcile-dependencies: state migration failed: {e:#}"
        );
        return ExitCode::from(1);
    }
    let lister = GhOpenAfkSliceLister::new();
    let source = GhIssueSource::new();
    let labels = GhLabelApplier::new();
    let notes = GhAttentionNoteWriter::new();
    let now = chrono::Utc::now();
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    let summary_result = rt.block_on(run_dispatch_preflight(
        repo, &lister, &source, &conn, &labels, &notes, now,
    ));
    let s = match summary_result {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(io::stderr(), "reconcile-dependencies: preflight failed: {e:#}");
            return ExitCode::from(1);
        }
    };
    println!(
        "reconcile-dependencies: repo={repo} ready={r} blocked={b} attention={a} ignored={i} label_ops_applied={lo} attention_notes_upserted={n} failed={f}",
        r = s.ready,
        b = s.blocked,
        a = s.attention,
        i = s.ignored,
        lo = s.label_ops_applied,
        n = s.attention_notes_upserted,
        f = s.failed,
    );
    ExitCode::SUCCESS
}

fn run_recover_restart(config_path: &std::path::Path, repo_path: &std::path::Path) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    rt.block_on(async move {
        let state = match overmind::state::StateStore::open(&cfg.master.database_url).await {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        // Resolve the repo slug for the bounded duplicate-PR lookup (used
        // ONLY on ambiguous evidence — AC4). A slug-resolution failure is
        // infra (exit 1), mirroring dispatch-once / reconcile-dispatch.
        let repo = match overmind::workpad::GhWorkpadStore::from_repo_path(repo_path) {
            Ok(w) => w.slug().to_string(),
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "recover-restart: resolving repo slug failed: {e:#}"
                );
                return ExitCode::from(1);
            }
        };
        let workpad = overmind::workpad::GhWorkpadStore::for_repo(repo.clone());
        let gh = overmind::reconcile_guard::GhBoundedPrLookup { repo };
        let now = overmind::protocol::now_rfc3339();
        match overmind::restart_recovery::recover_on_restart(&state, &workpad, &gh, &now).await {
            Ok(report) => {
                let summary = format!(
                    "recover-restart: total={} left_as_is={} moved_to_pending={} \
                     moved_to_pr_opened={} moved_to_failed={} already_recovered={} \
                     needs_attention={}",
                    report.total,
                    report.left_as_is,
                    report.moved_to_pending,
                    report.moved_to_pr_opened,
                    report.moved_to_failed,
                    report.already_recovered,
                    report.needs_attention,
                );
                for j in &report.jobs {
                    println!(
                        "issue {} job {}: decision={} recovery={:?} {}->{} — {}",
                        j.issue_number,
                        j.job_id,
                        j.decision.as_str(),
                        j.recovery,
                        j.from_state,
                        j.to_state,
                        j.rationale,
                    );
                }
                // needs_attention is the AC4 #73 durable operator signal:
                // a #72 conflict/gating decision held as LeaveAsIs OR an
                // #71-impossible transition degraded per-job. Any such
                // job ⇒ loud stderr summary + exit 2 (mirrors the
                // codebase config/operator-class exit-2 convention).
                if report.needs_attention > 0 {
                    let _ = writeln!(io::stderr(), "{summary}");
                    ExitCode::from(2)
                } else {
                    println!("{summary}");
                    ExitCode::SUCCESS
                }
            }
            Err(e) => {
                let _ = writeln!(io::stderr(), "recover-restart failed: {e:#}");
                ExitCode::from(1)
            }
        }
    })
}

fn run_recover_workers(config_path: &std::path::Path, repo_path: &std::path::Path) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    rt.block_on(async move {
        let state = match overmind::state::StateStore::open(&cfg.master.database_url).await {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        // Resolve the repo slug only for parity with recover-restart's
        // CLI shape (a slug failure is infra, exit 1). #74 does NO gh
        // call — all evidence is durable DB.
        let _repo = match overmind::workpad::GhWorkpadStore::from_repo_path(repo_path) {
            Ok(w) => w.slug().to_string(),
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "recover-workers: resolving repo slug failed: {e:#}"
                );
                return ExitCode::from(1);
            }
        };
        let stale = cfg.heartbeat_settings().stale_threshold_seconds;
        let now = overmind::protocol::now_rfc3339();
        match overmind::worker_recovery::recover_workers(&state, stale, &now).await {
            Ok(report) => {
                let summary = format!(
                    "recover-workers: total={} resumed_same_worker={} \
                     requeued={} wait_retry={} attach_needed={} \
                     terminal={} needs_attention={}",
                    report.total,
                    report.resumed_same_worker,
                    report.requeued,
                    report.wait_retry,
                    report.attach_needed,
                    report.terminal,
                    report.needs_attention,
                );
                for l in &report.lanes {
                    println!(
                        "issue {} job {}: lane_state={} recovery={} \
                         container_outcome={:?} {:?}->{} — {}",
                        l.issue_number,
                        l.job_id,
                        l.lane_state.as_str(),
                        l.recovery.as_str(),
                        l.container_outcome,
                        l.from_lane_state.map(|s| s.as_str()),
                        l.to_lane_state.as_str(),
                        l.rationale,
                    );
                }
                if report.needs_attention > 0 {
                    let _ = writeln!(io::stderr(), "{summary}");
                    ExitCode::from(2)
                } else {
                    println!("{summary}");
                    ExitCode::SUCCESS
                }
            }
            Err(e) => {
                let _ = writeln!(io::stderr(), "recover-workers failed: {e:#}");
                ExitCode::from(1)
            }
        }
    })
}

fn run_verify_stage_outputs(
    config_path: &std::path::Path,
    repo_path: &std::path::Path,
) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    rt.block_on(async move {
        let state = match overmind::state::StateStore::open(&cfg.master.database_url).await {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        // Resolve the repo slug only for parity with recover-workers's
        // CLI shape (a slug failure is infra, exit 1). #75 does NO gh
        // call — all evidence is the durable DB + the read-only
        // structured stage-output artifact.
        let _repo = match overmind::workpad::GhWorkpadStore::from_repo_path(repo_path) {
            Ok(w) => w.slug().to_string(),
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "verify-stage-outputs: resolving repo slug failed: {e:#}"
                );
                return ExitCode::from(1);
            }
        };
        let stale = cfg.heartbeat_settings().stale_threshold_seconds;
        let now = overmind::protocol::now_rfc3339();
        match overmind::stage_output_trust::verify_stage_outputs(&state, stale, &now).await {
            Ok(report) => {
                let summary = format!(
                    "verify-stage-outputs: total={} trusted={} stale={} \
                     ignored={} contradictory={} invalid={} missing={} \
                     attach_needed={} needs_attention={}",
                    report.total,
                    report.trusted,
                    report.stale,
                    report.ignored,
                    report.contradictory,
                    report.invalid,
                    report.missing,
                    report.attach_needed,
                    report.needs_attention,
                );
                for v in &report.jobs {
                    println!(
                        "issue {} job {}: trust={} decision={} recovery={} \
                         {:?}->{} — {}",
                        v.issue_number,
                        v.job_id,
                        v.trust.as_str(),
                        v.decision.as_str(),
                        v.recovery.as_str(),
                        v.from_lane_state.map(|s| s.as_str()),
                        v.to_lane_state.as_str(),
                        v.rationale,
                    );
                }
                if report.needs_attention > 0 {
                    let _ = writeln!(io::stderr(), "{summary}");
                    ExitCode::from(2)
                } else {
                    println!("{summary}");
                    ExitCode::SUCCESS
                }
            }
            Err(e) => {
                let _ = writeln!(io::stderr(), "verify-stage-outputs failed: {e:#}");
                ExitCode::from(1)
            }
        }
    })
}

fn run_render_pending_attach(
    config_path: &std::path::Path,
    repo_path: &std::path::Path,
) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    rt.block_on(async move {
        let state = match overmind::state::StateStore::open(&cfg.master.database_url).await {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        let workpad = match overmind::workpad::GhWorkpadStore::from_repo_path(repo_path) {
            Ok(w) => w,
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "render-pending-attach: resolving repo slug failed: {e:#}"
                );
                return ExitCode::from(1);
            }
        };
        let now = overmind::protocol::now_rfc3339();
        match overmind::pending_attach::render_pending_attach_guides(&state, &workpad, &now).await {
            Ok(report) => {
                let summary = format!(
                    "render-pending-attach: total={} attached={} skipped={} \
                     needs_attention={}",
                    report.total, report.attached, report.skipped, report.needs_attention,
                );
                for v in &report.jobs {
                    println!(
                        "issue {} job {}: reason={} recovery={} attached={} — {}",
                        v.issue_number,
                        v.job_id,
                        v.recovery_reason.as_str(),
                        v.recovery_action.as_str(),
                        v.attached,
                        v.rationale,
                    );
                }
                if report.needs_attention > 0 {
                    let _ = writeln!(io::stderr(), "{summary}");
                    ExitCode::from(2)
                } else {
                    println!("{summary}");
                    ExitCode::SUCCESS
                }
            }
            Err(e) => {
                let _ = writeln!(io::stderr(), "render-pending-attach failed: {e:#}");
                ExitCode::from(1)
            }
        }
    })
}

fn run_claim_issue(
    config_path: &std::path::Path,
    issue_number: u64,
    repo_path: &std::path::Path,
    account: &str,
    lane: &str,
) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    init_tracing();
    // Resolve the gh-backed identity synchronously BEFORE the runtime —
    // these shell out to `gh` (blocking) and need no async, mirroring
    // how every other verb loads config before `block_on`. This keeps
    // no blocking subprocess on the current-thread runtime.
    let store = match overmind::workpad::GhWorkpadStore::from_repo_path(repo_path) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(io::stderr(), "error: resolving GitHub repo: {e:#}");
            return ExitCode::from(1);
        }
    };
    // Reuse the slug the store already resolved (no second `gh repo
    // view`); `from_repo_path` already hard-failed if it was bad.
    let repo_slug = store.slug().to_string();
    let default_branch = repo_default_branch(repo_path);
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    rt.block_on(async move {
        let state = match overmind::state::StateStore::open(&cfg.master.database_url).await {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        // Duplicate-dispatch guard (#51, D1/D2/D6/D7): a READ-ONLY
        // pre-dispatch go/no-go check BEFORE the new Lane Claim. The
        // allow/deny is binary on whether the issue was ever claimed
        // (NOT a jobs.state equality — the #50 T3/T5 footgun). A
        // non-Allow verdict is the operator-precondition family: a loud
        // specific stderr line + exit 2 + NO claim_job (no new lane).
        // The guard NEVER writes/corrects the Workpad (that is #42) and
        // implements NO recovery (that is Phase 2c). There is no
        // --force/auto-retry (Phase-2a "no stale-job auto-restart").
        // ActiveOvermindPrExists is referenced only for the
        // RejectActivePr operator label (no new ReasonCode).
        match overmind::dispatch_guard::guard_dispatch(issue_number, &state).await {
            Ok(overmind::dispatch_guard::DispatchVerdict::Allow) => {}
            Ok(overmind::dispatch_guard::DispatchVerdict::RejectActivePr { number, url }) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: not starting a new lane: issue {issue_number} already has an active PR \
                     (#{number} {url}) [{}]",
                    overmind::stage::ReasonCode::ActiveOvermindPrExists.as_str()
                );
                return ExitCode::from(2);
            }
            Ok(overmind::dispatch_guard::DispatchVerdict::RejectActiveJob { state: s }) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: not starting a new lane: issue {issue_number} already has an active job \
                     (state: {s})"
                );
                return ExitCode::from(2);
            }
            Ok(overmind::dispatch_guard::DispatchVerdict::RejectWorkpadOccupied { state: s }) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: not starting a new lane: issue {issue_number} already has an occupied \
                     Workpad (state: {s})"
                );
                return ExitCode::from(2);
            }
            Ok(overmind::dispatch_guard::DispatchVerdict::SurfaceAmbiguous { state: s }) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: not starting a new lane: issue {issue_number} has an ambiguous prior \
                     attempt (state: {s}); surface it as failed/pending instead of starting another \
                     lane"
                );
                return ExitCode::from(2);
            }
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: claim-issue infrastructure failure: dispatch guard: {e:#}"
                );
                return ExitCode::from(1);
            }
        }
        let req = overmind::claim::ClaimRequest {
            repo_path: repo_path.to_path_buf(),
            repo_slug,
            default_branch,
            issue_number,
            account: account.to_string(),
            lane: lane.to_string(),
        };
        match overmind::claim::claim_issue(&req, &store, &state).await {
            Ok(overmind::claim::ClaimOutcome::Claimed { job_id, comment_id }) => {
                println!("claimed issue {issue_number}: job {job_id} (workpad {comment_id})");
                ExitCode::SUCCESS
            }
            Ok(overmind::claim::ClaimOutcome::Blocked { reason }) => {
                // Not an error: the gate correctly refused and wrote the
                // Workpad. Loud on stdout; exit 0 (no silent fallback).
                println!("blocked issue {issue_number}: {reason} (see Overmind Workpad)");
                ExitCode::SUCCESS
            }
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: claim-issue infrastructure failure: {e:#}"
                );
                ExitCode::from(1)
            }
        }
    })
}

/// Issue #87: read the parent Workpad's `follow_up_evidence` and create
/// linked GitHub follow-up issues for any entries not already in
/// `created_follow_ups`. Idempotent by source-index; writes back the
/// Workpad after each successful create (partial-batch durability).
/// The orchestrator + creator + workpad-store are all built before the
/// runtime — `gh` is shelled synchronously up-front so no blocking
/// subprocess sits on the current-thread runtime, matching the
/// `run_claim_issue` / `run_plan_issue` idiom.
fn run_create_follow_up_issues_cli(issue_number: u64, repo_path: &std::path::Path) -> ExitCode {
    init_tracing();
    let store = match overmind::workpad::GhWorkpadStore::from_repo_path(repo_path) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(io::stderr(), "error: resolving GitHub repo: {e:#}");
            return ExitCode::from(1);
        }
    };
    let creator =
        match overmind::follow_up_issue_creation::GhFollowUpIssueCreator::from_repo_path(repo_path)
        {
            Ok(c) => c,
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: resolving GitHub repo for follow-up creator: {e:#}"
                );
                return ExitCode::from(1);
            }
        };
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    rt.block_on(async move {
        match overmind::follow_up_issue_creation::run_create_follow_up_issues(
            issue_number,
            &creator,
            &store,
        )
        .await
        {
            Ok(()) => {
                println!("create-follow-up-issues: ok issue={issue_number}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "create-follow-up-issues failed for issue {issue_number}: {e:#}"
                );
                ExitCode::from(1)
            }
        }
    })
}

/// (#89) Handler for `overmind dry-run-merge <issue>`. Reads the
/// parent JobRow + the three Stage Output JSON files from
/// `<worktree_path>/<stage_output_path>/<stage>.json`, derives the
/// `MergeReadinessEvidence` via the #88 builder, loads
/// `PolicyInputs` from `--policy-config` if supplied, runs the pure
/// #89 evaluator via `run_dry_run_merge`, then prints the rendered
/// lines and JSON block to stdout. Exit 0 on a clean evaluator pass
/// (an observation-only verdict is NOT a non-zero exit — operators
/// inspect the audit and decide). Exit 2 on missing preconditions
/// or bad config (no claimed job, missing lane worktree, bad policy
/// JSON). Exit 1 on infrastructure errors.
fn run_dry_run_merge_cli(
    config_path: &std::path::Path,
    issue_number: u64,
    repo_path: &std::path::Path,
    policy_config: Option<&std::path::Path>,
) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    init_tracing();
    let store = match overmind::workpad::GhWorkpadStore::from_repo_path(repo_path) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(io::stderr(), "error: resolving GitHub repo: {e:#}");
            return ExitCode::from(1);
        }
    };
    // Optional PolicyInputs: absent → None → policy_missing verdict.
    // Present-but-unreadable / present-but-invalid → operator error
    // (exit 2). We do this BEFORE opening the DB so a misspelled flag
    // never burns DB resources.
    let policy: Option<overmind::auto_merge_dry_run::PolicyInputs> = match policy_config {
        None => None,
        Some(p) => match std::fs::read_to_string(p) {
            Ok(t) => match serde_json::from_str::<overmind::auto_merge_dry_run::PolicyInputs>(&t) {
                Ok(pi) => Some(pi),
                Err(e) => {
                    let _ = writeln!(
                        io::stderr(),
                        "error: --policy-config {p:?} is not valid PolicyInputs JSON: {e}"
                    );
                    return ExitCode::from(2);
                }
            },
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: reading --policy-config {p:?}: {e}");
                return ExitCode::from(2);
            }
        },
    };
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    rt.block_on(async move {
        let state = match overmind::state::StateStore::open(&cfg.master.database_url).await {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        let job = match state.find_job_by_issue(issue_number as i64).await {
            Ok(Some(j)) => j,
            Ok(None) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: issue {issue_number} has no claimed job; run `claim-issue {issue_number}` first"
                );
                return ExitCode::from(2);
            }
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: looking up claimed job: {e:#}");
                return ExitCode::from(1);
            }
        };
        // Stage Outputs live under <worktree>/<stage_output_path>/<stage>.json.
        // The lane writes `stage_output_path` once the worktree is up; absent
        // → no Stage Outputs available yet → operator error (exit 2).
        let worktree = match job.worktree_path.as_deref() {
            Some(p) if std::path::Path::new(p).is_dir() => std::path::PathBuf::from(p),
            _ => {
                let _ = writeln!(
                    io::stderr(),
                    "error: issue {issue_number} has no lane worktree; run `run-lane {issue_number}` first"
                );
                return ExitCode::from(2);
            }
        };
        let stage_root = match job.stage_output_path.as_deref() {
            Some(p) => p,
            None => {
                let _ = writeln!(
                    io::stderr(),
                    "error: no Stage Outputs available — run plan-issue first"
                );
                return ExitCode::from(2);
            }
        };
        let read_stage = |id: &str| -> Option<overmind::stage::StageOutput> {
            let path = worktree.join(stage_root).join(format!("{id}.json"));
            let txt = std::fs::read_to_string(&path).ok()?;
            overmind::stage::parse_stage_output(&txt).ok()
        };
        let plan = read_stage("plan");
        let execute = read_stage("execute");
        let verify = read_stage("verify");
        let evidence = overmind::merge_readiness_evidence::build_merge_readiness_evidence(
            &job, plan.as_ref(), execute.as_ref(), verify.as_ref(),
        );
        match overmind::auto_merge_dry_run::run_dry_run_merge(
            issue_number,
            &evidence,
            policy.as_ref(),
            &store,
        )
        .await
        {
            Ok(audit) => {
                for line in overmind::auto_merge_dry_run::render_dry_run_lines(&audit) {
                    println!("{line}");
                }
                println!("{}", overmind::auto_merge_dry_run::render_dry_run_json(&audit));
                ExitCode::SUCCESS
            }
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "dry-run-merge failed for issue {issue_number}: {e:#}"
                );
                ExitCode::from(1)
            }
        }
    })
}

/// Default branch from `gh repo view`; falls back to "main".
fn repo_default_branch(repo_path: &std::path::Path) -> String {
    std::process::Command::new("gh")
        .args([
            "repo",
            "view",
            "--json",
            "defaultBranchRef",
            "-q",
            ".defaultBranchRef.name",
        ])
        .current_dir(repo_path)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "main".to_string())
}

fn run_plan_issue(
    config_path: &std::path::Path,
    issue_number: u64,
    repo_path: &std::path::Path,
) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    init_tracing();
    // Resolve the gh-backed store synchronously BEFORE the runtime —
    // shells out to `gh` (blocking), mirroring run_claim_issue. Keeps
    // no blocking subprocess on the current-thread runtime.
    let store = match overmind::workpad::GhWorkpadStore::from_repo_path(repo_path) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(io::stderr(), "error: resolving GitHub repo: {e:#}");
            return ExitCode::from(1);
        }
    };
    // Reuse the slug the store already resolved (no second `gh repo
    // view`) and resolve the default branch synchronously BEFORE the
    // runtime — both shell out to `gh` (blocking), mirroring
    // run_claim_issue. These reconstruct RenderVars faithfully so the
    // plan stage renders identically to claim time (a `{{ repo }}`
    // template re-renders to the SAME real slug, never to empty).
    let repo_slug = store.slug().to_string();
    let default_branch = repo_default_branch(repo_path);
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    let repo_path = repo_path.to_path_buf();
    rt.block_on(async move {
        let state = match overmind::state::StateStore::open(&cfg.master.database_url).await {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        // No claimed job is an operator error (config-class): exit 2
        // with a clear message, never a silent proceed. Presence-only
        // check — run_plan_stage re-reads the row itself.
        match state.find_job_by_issue(issue_number as i64).await {
            Ok(Some(_)) => { /* proceed */ }
            Ok(None) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: issue {issue_number} has no claimed job; run `claim-issue {issue_number}` first"
                );
                return ExitCode::from(2);
            }
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: looking up claimed job: {e:#}");
                return ExitCode::from(1);
            }
        }
        let runner = overmind::plan_gate::LocalStageRunner::new(repo_path.clone());
        match overmind::plan_gate::run_plan_stage(
            issue_number,
            &repo_path,
            &repo_slug,
            &default_branch,
            &runner,
            &store,
            &state,
        )
        .await
        {
            Ok(outcome) => {
                // All gate outcomes exit 0 with a loud stdout line (no
                // silent fallback) — the Workpad carries the detail.
                let reason = outcome
                    .reason()
                    .map(|r| format!(" ({r})"))
                    .unwrap_or_default();
                println!(
                    "plan-issue {issue_number}: {}{reason} (see Overmind Workpad)",
                    outcome.workpad_state()
                );
                ExitCode::SUCCESS
            }
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: plan-issue infrastructure failure: {e:#}"
                );
                ExitCode::from(1)
            }
        }
    })
}

fn run_lane_cli(
    config_path: &std::path::Path,
    issue_number: u64,
    repo_path: &std::path::Path,
) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    init_tracing();
    // Resolve the gh-backed store synchronously BEFORE the runtime —
    // shells out to `gh` (blocking), mirroring run_plan_issue. Keeps
    // no blocking subprocess on the current-thread runtime.
    let store = match overmind::workpad::GhWorkpadStore::from_repo_path(repo_path) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(io::stderr(), "error: resolving GitHub repo: {e:#}");
            return ExitCode::from(1);
        }
    };
    // Reuse the slug the store already resolved (no second `gh repo
    // view`); resolve the default branch synchronously BEFORE the
    // runtime (mirrors run_plan_issue / run_claim_issue).
    let repo_slug = store.slug().to_string();
    let default_branch = repo_default_branch(repo_path);
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    let repo_path = repo_path.to_path_buf();
    rt.block_on(async move {
        let state = match overmind::state::StateStore::open(&cfg.master.database_url).await {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        // Presence-only check — no claimed job is an operator error
        // (config-class): exit 2 with a clear message. run_lane re-reads
        // the row itself; we do NOT double-use the Option here.
        match state.find_job_by_issue(issue_number as i64).await {
            Ok(Some(_)) => {}
            Ok(None) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: issue {issue_number} has no claimed job; run `claim-issue {issue_number}` first"
                );
                return ExitCode::from(2);
            }
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: looking up claimed job: {e:#}");
                return ExitCode::from(1);
            }
        }
        let base = match overmind::lane::lane_base(&repo_path) {
            Ok(b) => b,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: computing lane base: {e:#}");
                return ExitCode::from(1);
            }
        };
        match overmind::lane::run_lane(
            issue_number,
            &repo_path,
            &repo_slug,
            &default_branch,
            &base,
            &store,
            &state,
        )
        .await
        {
            Ok(outcome) => {
                // All gate outcomes exit 0 with a loud stdout line (no
                // silent fallback) — the Workpad carries the detail.
                let reason = outcome
                    .reason()
                    .map(|r| format!(" ({r})"))
                    .unwrap_or_default();
                println!(
                    "run-lane {issue_number}: {}{reason} (lane created; see Overmind Workpad)",
                    outcome.workpad_state()
                );
                ExitCode::SUCCESS
            }
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: run-lane infrastructure failure: {e:#}"
                );
                ExitCode::from(1)
            }
        }
    })
}

fn run_execute_issue(
    config_path: &std::path::Path,
    issue_number: u64,
    repo_path: &std::path::Path,
) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    init_tracing();
    // Resolve the gh-backed store synchronously BEFORE the runtime —
    // shells out to `gh` (blocking), mirroring run_plan_issue.
    let store = match overmind::workpad::GhWorkpadStore::from_repo_path(repo_path) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(io::stderr(), "error: resolving GitHub repo: {e:#}");
            return ExitCode::from(1);
        }
    };
    // Reuse the resolved slug + default branch (no second `gh repo
    // view`); both shell out to `gh` (blocking), mirroring
    // run_plan_issue — they reconstruct RenderVars faithfully so the
    // execute stage renders identically to claim time.
    let repo_slug = store.slug().to_string();
    let default_branch = repo_default_branch(repo_path);
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    rt.block_on(async move {
        let state = match overmind::state::StateStore::open(&cfg.master.database_url).await {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        // Presence + precondition checks (operator errors -> exit 2,
        // never a silent proceed). run_execute_via_container re-reads
        // the row + re-checks the worktree itself; this gives a clear,
        // early, distinct message for each missing precondition.
        let job = match state.find_job_by_issue(issue_number as i64).await {
            Ok(Some(j)) => j,
            Ok(None) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: issue {issue_number} has no claimed job; run `claim-issue {issue_number}` first"
                );
                return ExitCode::from(2);
            }
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: looking up claimed job: {e:#}");
                return ExitCode::from(1);
            }
        };
        match job.worktree_path.as_deref() {
            Some(p) if std::path::Path::new(p).is_dir() => { /* lane worktree ready */ }
            _ => {
                let _ = writeln!(
                    io::stderr(),
                    "error: issue {issue_number} has no lane worktree; run `run-lane {issue_number}` first"
                );
                return ExitCode::from(2);
            }
        }
        // The execute stage runs INSIDE the persisted lane worktree (the
        // prior run-lane created it + the per-worktree exclude).
        let worktree = std::path::PathBuf::from(
            job.worktree_path.expect("checked Some above"),
        );
        let caps = overmind::execute_handoff::RetryCaps {
            stage_max_attempts: cfg.retry_policy.stage_max_attempts,
            job_max_attempts: cfg.retry_policy.job_max_attempts,
        };
        let cooldown_policy = overmind::token_classifier::CooldownPolicy {
            default_seconds: cfg.token_cooldown.default_cooldown_seconds,
            min_seconds: cfg.token_cooldown.min_cooldown_seconds,
            max_seconds: cfg.token_cooldown.max_cooldown_seconds,
        };
        match overmind::plan_gate::run_execute_issue_with_handoff(
            issue_number,
            &worktree,
            &repo_slug,
            &default_branch,
            &store,
            &state,
            caps,
            cooldown_policy,
        )
        .await
        {
            Ok(outcome) => {
                // #63/D14: the handoff path can return
                // GateOutcome::Pending(ReasonCode::TestFailureNeedsProductDecision)
                // purely as a non-Proceed CLI exit signal — surfacing that
                // ReasonCode string here would mislead the operator (the
                // real reason is the free-text Overmind Workpad). Drop the
                // `outcome.reason()` interpolation entirely; the neutral
                // Workpad pointer is the single operator-facing signal.
                println!(
                    "execute-issue {issue_number}: {} (lane worktree; see Overmind Workpad)",
                    match outcome {
                        overmind::plan_gate::GateOutcome::Proceed => "executing",
                        _ => outcome.workpad_state(),
                    }
                );
                ExitCode::SUCCESS
            }
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: execute-issue infrastructure failure: {e:#}"
                );
                ExitCode::from(1)
            }
        }
    })
}

fn run_verify_issue(
    config_path: &std::path::Path,
    issue_number: u64,
    repo_path: &std::path::Path,
) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    init_tracing();
    // Resolve the gh-backed store synchronously BEFORE the runtime —
    // shells out to `gh` (blocking), mirroring run_execute_issue.
    let store = match overmind::workpad::GhWorkpadStore::from_repo_path(repo_path) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(io::stderr(), "error: resolving GitHub repo: {e:#}");
            return ExitCode::from(1);
        }
    };
    // Reuse the resolved slug + default branch (no second `gh repo
    // view`); both shell out to `gh` (blocking), mirroring
    // run_execute_issue — they reconstruct RenderVars faithfully so the
    // verify stage renders identically to claim time.
    let repo_slug = store.slug().to_string();
    let default_branch = repo_default_branch(repo_path);
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    rt.block_on(async move {
        let state = match overmind::state::StateStore::open(&cfg.master.database_url).await {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        // Presence + precondition checks (operator errors -> exit 2,
        // never a silent proceed). run_verify_via_container re-reads
        // the row + re-checks the worktree itself; this gives a clear,
        // early, distinct message for each missing precondition.
        let job = match state.find_job_by_issue(issue_number as i64).await {
            Ok(Some(j)) => j,
            Ok(None) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: issue {issue_number} has no claimed job; run `claim-issue {issue_number}` first"
                );
                return ExitCode::from(2);
            }
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: looking up claimed job: {e:#}");
                return ExitCode::from(1);
            }
        };
        match job.worktree_path.as_deref() {
            Some(p) if std::path::Path::new(p).is_dir() => { /* lane worktree ready */ }
            _ => {
                let _ = writeln!(
                    io::stderr(),
                    "error: issue {issue_number} has no lane worktree; run `run-lane {issue_number}` first"
                );
                return ExitCode::from(2);
            }
        }
        // The verify stage runs INSIDE the persisted lane worktree (the
        // prior run-lane created it + the per-worktree exclude; the
        // prior execute-issue staged the change set + pr drafts +
        // execute.json the Final Transition Check validates).
        let worktree = std::path::PathBuf::from(
            job.worktree_path.expect("checked Some above"),
        );
        match overmind::plan_gate::run_verify_via_container(
            issue_number,
            &worktree,
            &repo_slug,
            &default_branch,
            &store,
            &state,
        )
        .await
        {
            Ok(outcome) => {
                let reason = outcome
                    .reason()
                    .map(|r| format!(" ({r})"))
                    .unwrap_or_default();
                // On a clean Verify Gate + Final Transition Check pass
                // the durable job.state is the free-form `"reviewable"`
                // marker (D2) while the Workpad stays `verifying`. Re-read
                // the row so the CLI line surfaces the reviewable outcome
                // with a `(reviewable)` suffix; a Proceed that did NOT
                // reach reviewable is impossible (Proceed only survives a
                // passing final check) but the check is defensive.
                let reviewable = matches!(
                    outcome,
                    overmind::plan_gate::GateOutcome::Proceed
                ) && state
                    .find_job_by_issue(issue_number as i64)
                    .await
                    .ok()
                    .flatten()
                    .map(|j| j.state == "reviewable")
                    .unwrap_or(false);
                let suffix = if reviewable { " (reviewable)" } else { "" };
                println!(
                    "verify-issue {issue_number}: {}{reason}{suffix} (lane worktree; see Overmind Workpad)",
                    // Proceed prints "verifying" via the verify-accurate
                    // label (the Workpad stays `verifying` and reflects
                    // reviewable in its body); the non-proceed outcomes
                    // print their stage-agnostic workpad_state().
                    // GateOutcome::workpad_state() is left UNCHANGED (D3).
                    match outcome {
                        overmind::plan_gate::GateOutcome::Proceed => "verifying",
                        _ => outcome.workpad_state(),
                    }
                );
                ExitCode::SUCCESS
            }
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: verify-issue infrastructure failure: {e:#}"
                );
                ExitCode::from(1)
            }
        }
    })
}

fn run_open_pr_issue(
    config_path: &std::path::Path,
    issue_number: u64,
    repo_path: &std::path::Path,
) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    init_tracing();
    // Resolve the gh-backed store synchronously BEFORE the runtime —
    // shells out to `gh` (blocking), mirroring run_verify_issue.
    let store = match overmind::workpad::GhWorkpadStore::from_repo_path(repo_path) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(io::stderr(), "error: resolving GitHub repo: {e:#}");
            return ExitCode::from(1);
        }
    };
    // Reuse the resolved slug + default branch (no second `gh repo
    // view`); both shell out to `gh` (blocking), mirroring
    // run_verify_issue.
    let repo_slug = store.slug().to_string();
    let default_branch = repo_default_branch(repo_path);
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    rt.block_on(async move {
        let state = match overmind::state::StateStore::open(&cfg.master.database_url).await {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        // Presence + precondition checks (operator errors -> exit 2,
        // never a silent proceed). pr_lifecycle::open_pr re-asserts all
        // three itself (loud Err); this gives a clear, early, distinct
        // exit-2 message for each missing precondition (mirrors
        // verify-issue, plus the NEW reviewable check — D2/D11).
        let job = match state.find_job_by_issue(issue_number as i64).await {
            Ok(Some(j)) => j,
            Ok(None) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: issue {issue_number} has no claimed job; run `claim-issue {issue_number}` first"
                );
                return ExitCode::from(2);
            }
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: looking up claimed job: {e:#}");
                return ExitCode::from(1);
            }
        };
        match job.worktree_path.as_deref() {
            Some(p) if std::path::Path::new(p).is_dir() => { /* lane worktree ready */ }
            _ => {
                let _ = writeln!(
                    io::stderr(),
                    "error: issue {issue_number} has no lane worktree; run `run-lane {issue_number}` first"
                );
                return ExitCode::from(2);
            }
        }
        // D11 / D3 reconciliation: this mirrors `open_pr`'s D3-step-1
        // durable short-circuit, which precedes its own internal
        // `reviewable` `ensure!`. An idempotent re-run on an
        // already-opened job has durable `state == "pr_opened"` (not
        // `"reviewable"`), so a bare `state != "reviewable"` exit-2
        // would wrongly block the idempotent `already_open`.
        // `pr_number`/`pr_url` are set atomically by `persist_pr_opened`
        // (one `set_job_runtime` rebuild before the `pr_opened`
        // `set_job_state`), so `pr_number.is_none()` correctly
        // distinguishes the fresh path (still exit 2 "verify-issue
        // first" for a genuine not-reviewable job with no PR) from the
        // idempotent path (defer to `open_pr`'s D3-step-1 short-circuit,
        // which returns `already_open`).
        if job.state != "reviewable" && job.pr_number.is_none() {
            let _ = writeln!(
                io::stderr(),
                "error: issue {issue_number} is not reviewable (state: {}); run `verify-issue {issue_number}` first",
                job.state
            );
            return ExitCode::from(2);
        }
        // The PR lifecycle runs INSIDE the persisted lane worktree (the
        // prior run-lane created it + the per-worktree exclude; the
        // prior execute-issue staged the change set + pr drafts +
        // execute.json; the prior verify-issue marked it reviewable).
        let worktree = std::path::PathBuf::from(
            job.worktree_path.expect("checked Some above"),
        );
        match overmind::pr_lifecycle::open_pr(
            issue_number,
            &worktree,
            &repo_slug,
            &default_branch,
            &store,
            &state,
        )
        .await
        {
            Ok(outcome) => {
                use overmind::pr_lifecycle::PrOutcome;
                match outcome {
                    PrOutcome::Opened { number, url } => println!(
                        "open-pr-issue {issue_number}: pr_opened (#{number} {url}) (lane worktree; see Overmind Workpad)"
                    ),
                    PrOutcome::AlreadyOpen { number, url } => println!(
                        "open-pr-issue {issue_number}: already_open (#{number} {url}) (lane worktree; see Overmind Workpad)"
                    ),
                    PrOutcome::BlockedByFollowUp(code) => println!(
                        "open-pr-issue {issue_number}: blocked ({}) (lane worktree; see Overmind Workpad)",
                        code.as_str()
                    ),
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: open-pr-issue infrastructure failure: {e:#}"
                );
                ExitCode::from(1)
            }
        }
    })
}
