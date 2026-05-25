//! Lane — Issue #47.
//!
//! The single-account, single-lane runtime. A `Lane` owns a git
//! worktree, a resolved Artifact Dir, and the Runtime Durable Record.
//! It creates the worktree + branch `overmind/issue-<N>`, writes a
//! genuinely per-worktree exclude for the resolved artifact dir via
//! per-worktree config `core.excludesFile` (never the shared
//! `.git/info/exclude` — which is commondir-redirected on git 2.43 for
//! linked worktrees — and never the tracked `.gitignore`), scaffolds
//! the `.overmind/` Artifact Tree (`issue.json`, `workflow.json`, empty
//! `stages/`,`logs/`,`pr/`), persists the seven runtime durable fields,
//! then runs the Plan stage INSIDE the worktree by REUSING #46's
//! `plan_gate::run_plan_stage` (never reimplemented). A real `bollard`
//! `ubuntu:24.04` container (`LaneContainer`) backs agent runners; it
//! is provider-agnostic (depends on the stage id + the StageRunner
//! contract, never on the provider) and its test is gated behind
//! `OVERMIND_DOCKER_TESTS=1` (mirroring the worker `docker.rs`
//! convention) so CI without Docker stays green — the default tests +
//! the slice47 smoke prove the pipeline with a shell stage.
//! Execute/Verify/PR are #48/#49/#50.
//! See `docs/superpowers/plans/2026-05-17-issue-47-container-lane-runtime.md`.

use crate::plan_gate::{run_plan_stage, GateOutcome, LocalStageRunner};
use crate::state::{RuntimeFields, StateStore};
use crate::workflow;
use crate::workpad::WorkpadStore;
use anyhow::{Context, Result};
use bollard::container::{
    Config, CreateContainerOptions, StartContainerOptions, WaitContainerOptions,
};
use bollard::image::CreateImageOptions;
use bollard::Docker;
use futures_util::StreamExt;
use std::path::{Path, PathBuf};

/// A single-account, single-lane runtime: the worktree it owns, the
/// resolved Artifact Dir, and the deterministic branch name. The
/// Runtime Durable Record is persisted via `StateStore::set_job_runtime`
/// in `run_lane`; this struct is the in-memory view the lane builds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lane {
    /// Absolute path to the git worktree the stage runs inside.
    pub worktree_path: PathBuf,
    /// The deterministic branch name `overmind/issue-<N>`.
    pub branch_name: String,
}

/// RFC3339 millis, matching the crate's other timestamp producers
/// (protocol.rs / plan_gate.rs / claim.rs) so durable timestamps are
/// uniform.
fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Run `git <args>` in `cwd`; `Err` (with stderr) on non-zero exit.
/// Used for the worktree/branch plumbing (mirrors `repo_default_branch`
/// / `GhWorkpadStore` shelling out via std::process).
fn git(cwd: &Path, args: &[&str]) -> Result<String> {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .with_context(|| format!("running `git {}`", args.join(" ")))?;
    if !out.status.success() {
        anyhow::bail!(
            "`git {}` failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Compute the deterministic worktree base dir for `repo_path`,
/// namespaced by a SHA-256 of the canonicalized git common-dir so
/// distinct repos sharing a basename (or smoke re-runs of the same
/// repo) never collide. Used by both `ensure_worktree` and the CLI
/// handler so neither can diverge.
///
/// Formula: `<TMPDIR>/overmind-lanes-<hex8>` where `<hex8>` is the
/// first 8 hex digits of `SHA-256(canonical path of git common-dir)`.
pub fn lane_base(repo_path: &Path) -> Result<std::path::PathBuf> {
    use sha2::{Digest, Sha256};
    let common_dir_raw = git(repo_path, &["rev-parse", "--git-common-dir"])
        .context("resolving git common-dir for lane_base")?;
    let common_dir = {
        let p = std::path::Path::new(&common_dir_raw);
        if p.is_absolute() {
            std::fs::canonicalize(p).with_context(|| format!("canonicalizing {}", p.display()))?
        } else {
            std::fs::canonicalize(repo_path.join(p))
                .with_context(|| format!("canonicalizing {}", repo_path.join(p).display()))?
        }
    };
    let mut hasher = Sha256::new();
    hasher.update(common_dir.to_string_lossy().as_bytes());
    let hash = hasher.finalize();
    // 4 bytes → 8 hex digits; sufficient to be collision-safe in practice.
    let hex8 = format!(
        "{:02x}{:02x}{:02x}{:02x}",
        hash[0], hash[1], hash[2], hash[3]
    );
    Ok(std::env::temp_dir().join(format!("overmind-lanes-{hex8}")))
}

/// Create (or recover) the git worktree + branch `overmind/issue-<N>`
/// for `issue_number`. Deterministic path: `<base>/issue-<N>`.
/// Idempotent: if the worktree path already exists and is a valid live
/// worktree, it is reused; if the branch exists but the worktree dir
/// was deleted (stale admin entry), a best-effort `git worktree prune`
/// clears the stale registration and the dir is re-created fresh — so
/// `git worktree add` never hits "already registered" for a dead path.
/// Works whether `repo_path` is the main checkout or itself a linked
/// worktree (`git worktree add` resolves the common dir either way).
///
/// Recovery contract: prune-then-add.
/// 1. `git worktree prune` (best-effort; error ignored) clears stale
///    administrative entries.
/// 2. If the path exists but is NOT a live worktree (the
///    `--is-inside-work-tree` probe fails), `remove_dir_all` clears
///    it so `git worktree add` starts clean (no `-f/--force` — that
///    would clobber a live worktree).
pub fn ensure_worktree(repo_path: &Path, issue_number: u64, base: &Path) -> Result<Lane> {
    let branch_name = format!("overmind/issue-{issue_number}");
    let worktree_path = base.join(format!("issue-{issue_number}"));
    std::fs::create_dir_all(base)
        .with_context(|| format!("creating worktree base {}", base.display()))?;

    // Best-effort prune: clears stale admin entries so a subsequent
    // `git worktree add` on a formerly-deleted path does not die with
    // "missing but already registered worktree".
    let _ = git(repo_path, &["worktree", "prune"]);

    // Already a valid live worktree at the deterministic path → reuse it
    // (idempotent re-entry; #42 owns true reconciliation).
    if worktree_path.is_dir()
        && git(&worktree_path, &["rev-parse", "--is-inside-work-tree"]).is_ok()
    {
        return Ok(Lane {
            worktree_path,
            branch_name,
        });
    }

    // Path exists but is NOT a live worktree (e.g. a plain dir left by
    // a previous partial run, or a non-git dir). Remove it so
    // `git worktree add` starts clean — no -f/--force (that would
    // clobber a live worktree).
    if worktree_path.exists() {
        std::fs::remove_dir_all(&worktree_path).with_context(|| {
            format!(
                "removing stale non-worktree dir {}",
                worktree_path.display()
            )
        })?;
    }

    // Does the branch already exist (a prior partial run)? If so, add
    // the worktree on the existing branch; else create the branch with
    // `-b`. `git worktree add` is resolved against the common dir, so
    // it works whether `repo_path` is the main checkout or a worktree.
    let branch_exists = git(
        repo_path,
        &[
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch_name}"),
        ],
    )
    .is_ok();
    let wt_str = worktree_path.to_string_lossy().to_string();
    if branch_exists {
        git(
            repo_path,
            &["worktree", "add", "--quiet", &wt_str, &branch_name],
        )
        .with_context(|| format!("adding worktree on existing branch {branch_name}"))?;
    } else {
        git(
            repo_path,
            &["worktree", "add", "--quiet", "-b", &branch_name, &wt_str],
        )
        .with_context(|| format!("adding worktree + branch {branch_name}"))?;
    }
    Ok(Lane {
        worktree_path,
        branch_name,
    })
}

/// Git-exclude `artifact_dir` for THIS worktree only via genuinely
/// per-worktree config (`extensions.worktreeConfig` +
/// `core.excludesFile`). The exclude pattern is written to a custom
/// `<per-worktree-gitdir>/overmind-exclude` file (an arbitrary filename
/// directly under `.git/worktrees/<name>/` — NOT under `info/`, which
/// is commondir-redirected on git 2.43 for linked worktrees). The
/// per-worktree `config.worktree` is then pointed at that file via
/// `git config --worktree core.excludesFile <abs-path>`.
///
/// This is the ONLY git mechanism that excludes paths for one linked
/// worktree without touching the shared `.git/info/exclude`, the main
/// checkout, other worktrees, or a tracked `.gitignore`.
///
/// Idempotent: if the pattern line is already present in the exclude
/// file and `core.excludesFile` is already set, repeated calls are
/// no-ops (git config --worktree overwrites idempotently, and the file
/// write is skipped when the line is already present). Does NOT touch
/// the shared `.git/info/exclude`, the primary checkout, or a tracked
/// `.gitignore`.
///
/// Asserted via `git status --porcelain` cleanliness (not
/// `check-ignore`), because `check-ignore` does not honor per-worktree
/// `core.excludesFile` on all git versions.
pub fn write_worktree_exclude(worktree_path: &Path, artifact_dir: &str) -> Result<()> {
    let gitdir_raw = git(worktree_path, &["rev-parse", "--git-dir"])
        .context("resolving the worktree git-dir")?;
    // `--git-dir` may be relative to the worktree when the worktree
    // is itself a linked worktree (returns the absolute path to
    // `.git/worktrees/<name>`); resolve against the worktree path in
    // the relative case.
    let gitdir_path = {
        let p = Path::new(&gitdir_raw);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            worktree_path.join(p)
        }
    };

    // 1. Enable per-worktree config (benign capability flag; git writes
    //    `extensions.worktreeConfig = true` into the shared config and
    //    then also reads each worktree's own `config.worktree`).
    //    We call this from the worktree (no --git-dir required; git
    //    resolves the common-dir from inside the linked worktree).
    git(
        worktree_path,
        &["config", "extensions.worktreeConfig", "true"],
    )
    .context("enabling extensions.worktreeConfig")?;

    // 2. Write the pattern to a genuinely per-worktree file directly
    //    under the per-worktree gitdir (NOT under info/ — that is
    //    commondir-redirected on git 2.43).
    let exclude_file = gitdir_path.join("overmind-exclude");
    let line = format!("{}/", artifact_dir.trim_end_matches('/'));
    let existing = std::fs::read_to_string(&exclude_file).unwrap_or_default();
    if !existing.lines().any(|l| l.trim() == line) {
        let mut body = existing;
        if !body.is_empty() && !body.ends_with('\n') {
            body.push('\n');
        }
        body.push_str(&line);
        body.push('\n');
        std::fs::write(&exclude_file, body)
            .with_context(|| format!("writing per-worktree exclude {}", exclude_file.display()))?;
    }

    // 3. Point this worktree's core.excludesFile at our file (absolute
    //    path; `--worktree` writes into the per-worktree config.worktree,
    //    not the shared config — requires extensions.worktreeConfig=true).
    let abs_exclude = exclude_file
        .canonicalize()
        .with_context(|| format!("canonicalizing {}", exclude_file.display()))?;
    git(
        worktree_path,
        &[
            "config",
            "--worktree",
            "core.excludesFile",
            &abs_exclude.to_string_lossy(),
        ],
    )
    .context("setting per-worktree core.excludesFile")?;

    Ok(())
}

/// Scaffold the #47 Artifact Tree skeleton under
/// `<worktree>/<artifact_dir>`: write `issue.json` (the issue number)
/// and `workflow.json` (the raw manifest snapshot bytes the lane was
/// given), and create the empty `stages/`, `logs/`, `pr/` directories.
/// D5 scope boundary: it does NOT write `execute.json`/`verify.json`
/// or `pr/title.md`/`pr/body.md` contents (those are #48/#49/#50); the
/// stage count is never hard-coded.
pub fn scaffold_artifact_tree(
    worktree_path: &Path,
    artifact_dir: &str,
    issue_number: u64,
    workflow_raw: &[u8],
) -> Result<()> {
    let root = worktree_path.join(artifact_dir);
    for sub in ["stages", "logs", "pr"] {
        std::fs::create_dir_all(root.join(sub))
            .with_context(|| format!("creating {}/{sub}", root.display()))?;
    }
    let issue = serde_json::json!({
        "issue_number": issue_number,
        "created_at": now(),
    });
    std::fs::write(
        root.join("issue.json"),
        serde_json::to_vec_pretty(&issue).context("serializing issue.json")?,
    )
    .with_context(|| format!("writing {}/issue.json", root.display()))?;
    // workflow.json is the manifest text (UTF-8; `from_utf8_lossy` —
    // lossy only for non-UTF-8 bytes) wrapped as a JSON string so the
    // file is valid JSON and #50/#51 can read it back deterministically.
    let wf = serde_json::json!({
        "raw": String::from_utf8_lossy(workflow_raw),
    });
    std::fs::write(
        root.join("workflow.json"),
        serde_json::to_vec_pretty(&wf).context("serializing workflow.json")?,
    )
    .with_context(|| format!("writing {}/workflow.json", root.display()))?;
    Ok(())
}

/// Run the lane for a previously-claimed issue: create/recover the
/// worktree + branch, write the per-worktree exclude for the resolved
/// Artifact Dir, scaffold the Artifact Tree skeleton, persist the seven
/// runtime durable fields, then run the **plan** stage INSIDE the
/// worktree by REUSING #46's `run_plan_stage` (never reimplemented),
/// passing the worktree path as `repo_path` and a
/// `LocalStageRunner::with_artifact_dir`. Returns the `GateOutcome`.
/// `Err` is genuine infrastructure failure (no claimed job, git,
/// sqlite, io, workflow regression).
///
/// `base` is the deterministic worktree base dir (the CLI defaults it
/// to a `.overmind`-sibling temp dir; tests pass a tempdir).
#[allow(clippy::too_many_arguments)]
pub async fn run_lane(
    issue_number: u64,
    repo_path: &Path,
    repo: &str,
    default_branch: &str,
    base: &Path,
    store: &dyn WorkpadStore,
    state: &StateStore,
) -> Result<GateOutcome> {
    // 1. The claimed Lane Claim must exist (set by #45's claim-issue).
    //    Loud Err on absence — never a silent proceed (mirrors #46).
    let job = state
        .find_job_by_issue(issue_number as i64)
        .await
        .context("looking up the claimed job")?
        .with_context(|| {
            format!("issue {issue_number} has no claimed job; run `claim-issue` first")
        })?;

    // 2. Resolve the Artifact Dir from the manifest (D3 default
    //    `.overmind`). The manifest is loaded once here for the
    //    artifact-dir + the raw snapshot; `run_plan_stage` re-loads it
    //    itself (it owns the render) — we do NOT reimplement that.
    let workflow_path = repo_path.join("OVERMIND_WORKFLOW.md");
    let loaded = workflow::load(&workflow_path)
        .map_err(|e| anyhow::anyhow!("loading workflow for the lane: {}", e.detail()))?;
    let artifact_dir = loaded.manifest.artifact_dir_resolved().to_string();
    let workflow_raw = loaded.raw.clone();

    // 3. Create (or recover) the worktree + branch.
    let lane = {
        let repo_path = repo_path.to_path_buf();
        let base = base.to_path_buf();
        tokio::task::spawn_blocking(move || ensure_worktree(&repo_path, issue_number, &base))
            .await
            .context("spawn_blocking ensure_worktree")??
    };

    // 4. Git-exclude the resolved Artifact Dir for THIS worktree only,
    //    then scaffold the Artifact Tree skeleton inside the worktree.
    {
        let wt = lane.worktree_path.clone();
        let dir = artifact_dir.clone();
        let raw = workflow_raw.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            write_worktree_exclude(&wt, &dir)?;
            scaffold_artifact_tree(&wt, &dir, issue_number, &raw)?;
            Ok(())
        })
        .await
        .context("spawn_blocking exclude+scaffold")??;
    }

    // 5. Persist the seven runtime durable fields (D2). pr_number/
    //    pr_url stay NULL (that is #50). stage_output_path is the
    //    resolved artifact `stages` dir the plan stage writes into.
    let stage_output_path = format!("{}/stages", artifact_dir.trim_end_matches('/'));
    let rt = RuntimeFields {
        worktree_path: Some(lane.worktree_path.to_string_lossy().to_string()),
        container_id: None,
        stage_output_path: Some(stage_output_path),
        branch_name: Some(lane.branch_name.clone()),
        pr_number: None,
        pr_url: None,
        last_heartbeat_at: Some(now()),
    };
    state
        .set_job_runtime(&job.job_id, &rt)
        .await
        .context("persisting the runtime durable record")?;

    // 6. Run the PLAN stage INSIDE the worktree by REUSING #46's
    //    run_plan_stage unchanged — the worktree IS the repo_path, and
    //    the runner is rooted at the resolved Artifact Dir (D3). Only
    //    the plan stage proves the lane (Execute/Verify are #48/#49).
    let runner = LocalStageRunner::with_artifact_dir(lane.worktree_path.clone(), &artifact_dir);
    let outcome = run_plan_stage(
        issue_number,
        &lane.worktree_path,
        repo,
        default_branch,
        &runner,
        store,
        state,
    )
    .await
    .context("running the plan stage inside the lane")?;
    Ok(outcome)
}

/// The Ubuntu image agent-runner stages execute inside. Phase 2a is
/// Ubuntu-only (PRD #40). An immutable-ish pinned tag; bollard's pull
/// is a cheap manifest check when the local digest is current (mirrors
/// the worker `DockerSpawner::ensure_image` rationale).
pub const LANE_IMAGE: &str = "ubuntu:24.04";

/// The outcome of one container run: the id (persisted as the durable
/// `container_id`) + the exit code. Phase 2d (#99): when the container
/// exited because a `LaneResourceLimits` was reached, the classified
/// `ResourceLimitFailureEvidence` rides on the outcome and the JSON
/// evidence file is persisted under `.overmind/evidence/
/// resource_limit_failure/<container_id>.json` in the lane worktree.
#[derive(Debug, Clone)]
pub struct LaneContainerOutcome {
    pub container_id: String,
    pub exit_code: i64,
    pub resource_limit_failure:
        Option<crate::lane_resource_isolation::ResourceLimitFailureEvidence>,
}

/// A provider-agnostic `bollard` `ubuntu:24.04` backing for agent
/// runners inside the lane. It depends ONLY on the stage id + a command
/// (the StageRunner contract boundary); it NEVER branches on
/// Claude/Codex/Gemini to decide an outcome — the gate decides the
/// stage outcome from the artifact (#46). Implemented + opt-in-tested
/// (`OVERMIND_DOCKER_TESTS=1`); the default lane path uses the shell
/// `LocalStageRunner` so CI without Docker stays green. #48 wires this
/// into the agent-runner stage; #47 only proves it spawns Ubuntu.
pub struct LaneContainer {
    client: Docker,
}

impl LaneContainer {
    /// Connect to the local Docker daemon (`/var/run/docker.sock`),
    /// mirroring the worker `DockerSpawner::connect`.
    pub fn connect() -> Result<Self> {
        let client =
            Docker::connect_with_unix_defaults().context("connecting to /var/run/docker.sock")?;
        Ok(Self { client })
    }

    async fn ensure_image(&self) -> Result<()> {
        // Pull is a cheap manifest check when the local digest is
        // current (LAN/local). Always attempt — mirrors the worker
        // ensure_image rationale for mutable-ish tags.
        let opts = CreateImageOptions {
            from_image: LANE_IMAGE.to_string(),
            ..Default::default()
        };
        let mut stream = self.client.create_image(Some(opts), None, None);
        while let Some(chunk) = stream.next().await {
            chunk.with_context(|| format!("pulling image {LANE_IMAGE}"))?;
        }
        Ok(())
    }

    /// Run `command` (as `sh -c`) inside a fresh `ubuntu:24.04`
    /// container and wait for it to exit. `_stage_id` is reserved for
    /// #48 tracing — it is NOT used to branch on a provider. Returns
    /// the container id + exit code; the STAGE outcome is still the
    /// gate's call from the artifact (#46), never decided here.
    ///
    /// The container is ephemeral: `HostConfig.auto_remove = true` so
    /// the Docker daemon removes it on exit (mirrors the worker
    /// `DockerSpawner` `run` path — no dead containers leaked per run).
    /// The `wait_container` stream is subscribed BEFORE `start_container`
    /// (the documented bollard pattern) so the ordering is preserved even
    /// with auto_remove.
    pub async fn run_in_ubuntu(
        &self,
        stage_id: &str,
        command: &str,
    ) -> Result<LaneContainerOutcome> {
        // Phase 2d hardened-by-default: every default lane run carries
        // the PRD §2 LaneResourceLimits baseline. Tests and (later) the
        // config slice may opt out via `run_in_ubuntu_with_limits(...,
        // None)` (AC3 byte-identical pre-#99 fallback).
        self.run_in_ubuntu_with_limits(
            stage_id,
            command,
            Some(crate::lane_resource_isolation::LaneResourceLimits::default()),
        )
        .await
    }

    /// Phase 2d (#99) opt-out-capable variant. `Some(limits)` applies
    /// the PRD §2 baseline via `build_host_config`. `None` preserves
    /// the byte-identical pre-#99 `HostConfig { auto_remove: Some(true),
    /// .. Default::default() }`. Failure caused by a limit (OOMKilled /
    /// pids exhausted / tmpfs ENOSPC) is surfaced as
    /// `LaneContainerOutcome.resource_limit_failure` and persisted to
    /// `.overmind/evidence/resource_limit_failure/<container_id>.json`
    /// in the current working directory's `.overmind/` tree (the lane
    /// worktree owns the cwd).
    pub async fn run_in_ubuntu_with_limits(
        &self,
        _stage_id: &str,
        command: &str,
        limits: Option<crate::lane_resource_isolation::LaneResourceLimits>,
    ) -> Result<LaneContainerOutcome> {
        self.ensure_image().await?;
        let host_config = crate::lane_resource_isolation::build_host_config(limits.as_ref());
        let config = Config::<String> {
            image: Some(LANE_IMAGE.to_string()),
            cmd: Some(vec![
                "sh".to_string(),
                "-c".to_string(),
                command.to_string(),
            ]),
            host_config: Some(host_config),
            ..Default::default()
        };
        let created = self
            .client
            .create_container::<String, String>(None::<CreateContainerOptions<String>>, config)
            .await
            .context("creating ubuntu:24.04 lane container")?;
        let container_id = created.id;
        // Subscribe to wait BEFORE start so a fast exit is not missed
        // (the documented bollard pattern, as in the worker wrapper).
        let mut wait_stream = self
            .client
            .wait_container::<String>(&container_id, None::<WaitContainerOptions<String>>);
        self.client
            .start_container::<String>(&container_id, None::<StartContainerOptions<String>>)
            .await
            .context("starting lane container")?;
        let msg = wait_stream
            .next()
            .await
            .context("wait_container stream closed before a result")?
            .context("waiting for lane container exit")?;
        // Inspect the post-exit state to read `OOMKilled` reliably.
        // The hardened HostConfig leaves `auto_remove` unset so the
        // container is still queryable here; the `None`-limits path
        // keeps `auto_remove=true` (pre-#99) and the inspect/classify
        // branch is skipped below.
        let inspect_after_exit = if limits.is_some() {
            self.client
                .inspect_container(&container_id, None)
                .await
                .ok()
        } else {
            None
        };
        let resource_limit_failure = match (limits.as_ref(), inspect_after_exit.as_ref()) {
            (Some(l), Some(c)) => {
                let state = c.state.as_ref();
                let oom_killed = state.and_then(|s| s.oom_killed).unwrap_or(false);
                let error = state.and_then(|s| s.error.clone()).unwrap_or_default();
                let classifier_state =
                    crate::lane_resource_isolation::ClassifierState { oom_killed, error };
                let mut e = crate::lane_resource_isolation::classify_resource_limit_failure(
                    &classifier_state,
                    msg.status_code,
                    l,
                    &container_id,
                );
                if let Some(ref mut ev) = e {
                    // Persist evidence under the lane worktree's
                    // .overmind/evidence/ tree (the cwd is the lane
                    // worktree when run by the production lane path).
                    // Async fs so the executor thread is not blocked.
                    let dir = std::path::PathBuf::from(".overmind/evidence/resource_limit_failure");
                    let _ = tokio::fs::create_dir_all(&dir).await;
                    let path = dir.join(format!("{}.json", container_id));
                    let body = serde_json::to_string_pretty(&*ev).unwrap_or_default();
                    let _ = tokio::fs::write(&path, &body).await;
                    ev.evidence_path = path.to_string_lossy().into_owned();
                }
                e
            }
            _ => None,
        };
        // Hardened path: we disabled `auto_remove`, so explicitly
        // remove the container now that the inspect is done.
        // Best-effort — a leaked container is preferable to losing
        // the classified evidence.
        if limits.is_some() {
            let _ = self
                .client
                .remove_container(
                    &container_id,
                    Some(bollard::container::RemoveContainerOptions {
                        force: true,
                        ..Default::default()
                    }),
                )
                .await;
        }
        Ok(LaneContainerOutcome {
            container_id,
            exit_code: msg.status_code,
            resource_limit_failure,
        })
    }
}

#[cfg(test)]
mod lane_tests {
    use super::*;
    use crate::state::StateStore;
    use crate::workpad::{extract_json_block, FakeWorkpadStore, WorkpadStore};
    use std::process::Command;

    const WF: &str = "---\nversion: 1\nstages:\n  - id: plan\n    runner: shell\n    command: \"mkdir -p .overmind/stages && printf '%s' '{\\\"stage\\\":\\\"plan\\\",\\\"status\\\":\\\"success\\\",\\\"summary\\\":\\\"ok\\\",\\\"evidence\\\":[],\\\"next_action\\\":\\\"go\\\",\\\"follow_up_requests\\\":[],\\\"workpad_update\\\":{},\\\"error\\\":null}' > .overmind/stages/plan.json\"\n  - id: execute\n    runner: claude\n    prompt_template: \"do {{ issue_number }}\"\n  - id: verify\n    runner: shell\n    command: \"true\"\n---\n# e2e\n";

    fn git(repo: &std::path::Path, args: &[&str]) {
        let st = Command::new("git")
            .args(args)
            .current_dir(repo)
            .status()
            .expect("git runs");
        assert!(st.success(), "git {args:?} failed");
    }

    /// A real (main, non-worktree) git repo with a committed
    /// OVERMIND_WORKFLOW.md, so `git worktree add` works against it.
    fn temp_git_repo(wf: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        git(p, &["init", "-q", "-b", "main"]);
        git(p, &["config", "user.email", "t@t"]);
        git(p, &["config", "user.name", "t"]);
        std::fs::write(p.join("OVERMIND_WORKFLOW.md"), wf).unwrap();
        std::fs::write(p.join("README.md"), "seed\n").unwrap();
        git(p, &["add", "-A"]);
        git(p, &["commit", "-q", "-m", "seed"]);
        dir
    }

    async fn seed_claimed_job(state: &StateStore, issue: i64) {
        let row = crate::state::JobRow {
            job_id: format!("job-{issue}"),
            attempt_id: format!("job-{issue}-1"),
            issue_number: issue,
            state: "claimed".into(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
                .into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "plan".into(),
            workpad_comment_id: "1001".into(),
            created_at: "2026-05-17T00:00:00Z".into(),
            updated_at: "2026-05-17T00:00:00Z".into(),
            worktree_path: None,
            container_id: None,
            stage_output_path: None,
            branch_name: None,
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: None,
        };
        state.claim_job(&row).await.unwrap();
    }

    #[test]
    fn ensure_worktree_is_idempotent_and_deterministic() {
        let repo = temp_git_repo(WF);
        let base = tempfile::tempdir().unwrap();
        let l1 = ensure_worktree(repo.path(), 47, base.path()).expect("create");
        assert!(l1.worktree_path.is_dir(), "worktree dir exists");
        assert_eq!(l1.branch_name, "overmind/issue-47");
        assert!(l1.worktree_path.join("OVERMIND_WORKFLOW.md").is_file());
        // Re-running with a pre-existing worktree+branch must NOT crash
        // and must resolve to the SAME path/branch (recovery is #42; #47
        // must be idempotent so the smoke can re-run).
        let l2 = ensure_worktree(repo.path(), 47, base.path()).expect("idempotent");
        assert_eq!(l1.worktree_path, l2.worktree_path);
        assert_eq!(l1.branch_name, l2.branch_name);
    }

    #[test]
    fn write_worktree_exclude_is_per_worktree_and_idempotent() {
        let repo = temp_git_repo(WF);
        let base = tempfile::tempdir().unwrap();
        let lane = ensure_worktree(repo.path(), 47, base.path()).unwrap();
        write_worktree_exclude(&lane.worktree_path, ".overmind").unwrap();
        // Re-running does not error and does not duplicate the pattern line
        // (idempotent).
        write_worktree_exclude(&lane.worktree_path, ".overmind").unwrap();

        // --- Contract 1: worktree git status sees NO .overmind/ ---
        // Create .overmind/x inside the worktree and assert git status is
        // clean (the per-worktree exclude is honoured).
        let wt_overmind = lane.worktree_path.join(".overmind");
        std::fs::create_dir_all(wt_overmind.join("x")).unwrap();
        std::fs::write(wt_overmind.join("x/file.txt"), b"content").unwrap();
        let wt_st = Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(&lane.worktree_path)
            .output()
            .unwrap();
        let wt_porcelain = String::from_utf8_lossy(&wt_st.stdout);
        assert!(
            !wt_porcelain.contains(".overmind"),
            "worktree git status must not list .overmind (per-worktree exclude active): {wt_porcelain:?}"
        );

        // --- Contract 2: MAIN checkout git status STILL sees .overmind/ ---
        // This proves the shared .git/info/exclude was NOT polluted and the
        // main checkout / other worktrees are unaffected.
        let main_overmind = repo.path().join(".overmind");
        std::fs::create_dir_all(main_overmind.join("y")).unwrap();
        std::fs::write(main_overmind.join("y/file.txt"), b"main content").unwrap();
        let main_st = Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(repo.path())
            .output()
            .unwrap();
        let main_porcelain = String::from_utf8_lossy(&main_st.stdout);
        assert!(
            main_porcelain.contains(".overmind"),
            "main checkout git status must still list .overmind (no shared pollution): {main_porcelain:?}"
        );

        // --- Contract 3: no tracked .gitignore in the worktree ---
        assert!(
            !lane.worktree_path.join(".gitignore").exists(),
            "must not write a tracked .gitignore"
        );

        // --- Contract 4: idempotent — exactly one pattern line in the
        // per-worktree overmind-exclude file ---
        let gitdir_raw = Command::new("git")
            .args(["rev-parse", "--git-dir"])
            .current_dir(&lane.worktree_path)
            .output()
            .unwrap();
        let gitdir = String::from_utf8_lossy(&gitdir_raw.stdout)
            .trim()
            .to_string();
        let gitdir_path = if std::path::Path::new(&gitdir).is_absolute() {
            std::path::PathBuf::from(&gitdir)
        } else {
            lane.worktree_path.join(&gitdir)
        };
        let exclude_file = gitdir_path.join("overmind-exclude");
        let body = std::fs::read_to_string(&exclude_file).unwrap();
        assert_eq!(
            body.matches(".overmind/").count(),
            1,
            "exactly one .overmind/ line in overmind-exclude (idempotent): {body:?}"
        );
    }

    #[test]
    fn scaffold_artifact_tree_writes_only_the_47_skeleton() {
        let repo = temp_git_repo(WF);
        let base = tempfile::tempdir().unwrap();
        let lane = ensure_worktree(repo.path(), 47, base.path()).unwrap();
        scaffold_artifact_tree(
            &lane.worktree_path,
            ".overmind",
            47,
            b"---\nversion: 1\n---\n",
        )
        .unwrap();
        let root = lane.worktree_path.join(".overmind");
        assert!(root.join("issue.json").is_file(), "issue.json written");
        assert!(
            root.join("workflow.json").is_file(),
            "workflow.json written"
        );
        assert!(root.join("stages").is_dir(), "stages/ dir created");
        assert!(root.join("logs").is_dir(), "logs/ dir created");
        assert!(root.join("pr").is_dir(), "pr/ dir created");
        // D5 scope boundary: #47 does NOT write Execute/Verify/PR
        // contents.
        assert!(
            !root.join("stages/execute.json").exists(),
            "execute.json is #48, not #47"
        );
        assert!(
            !root.join("stages/verify.json").exists(),
            "verify.json is #49, not #47"
        );
        assert!(
            !root.join("pr/title.md").exists() && !root.join("pr/body.md").exists(),
            "pr/* contents are #50, not #47"
        );
        // issue.json carries the issue number; workflow.json the manifest
        // text (UTF-8; from_utf8_lossy) the lane was given.
        let issue: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.join("issue.json")).unwrap()).unwrap();
        assert_eq!(issue["issue_number"], serde_json::json!(47));
    }

    #[tokio::test]
    async fn run_lane_creates_lane_persists_runtime_and_proceeds() {
        let repo = temp_git_repo(WF);
        let base = tempfile::tempdir().unwrap();
        let db = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", db.path().join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        seed_claimed_job(&state, 47).await;
        let store = FakeWorkpadStore::new();
        store
            .create(47, "## Overmind Workpad\nclaimed")
            .await
            .unwrap();

        let outcome = run_lane(
            47,
            repo.path(),
            "Ciscodefran/overmind",
            "main",
            base.path(),
            &store,
            &state,
        )
        .await
        .expect("lane infra ok");
        // The shell plan stage wrote a success plan.json INSIDE the
        // worktree → the reused gate proceeds.
        assert_eq!(
            outcome,
            crate::plan_gate::GateOutcome::Proceed,
            "shell plan stage inside the lane proceeds"
        );
        // Durable runtime fields persisted.
        let job = state.find_job_by_issue(47).await.unwrap().unwrap();
        let wt = job.worktree_path.expect("worktree_path persisted");
        assert!(
            std::path::Path::new(&wt).is_dir(),
            "persisted worktree path is real"
        );
        assert_eq!(job.branch_name.as_deref(), Some("overmind/issue-47"));
        assert_eq!(job.stage_output_path.as_deref(), Some(".overmind/stages"));
        assert_eq!(job.state, "planning", "reused run_plan_stage proceeded");
        // The Workpad reflects planning (the reused gate wrote it).
        let wp = store.find(47).await.unwrap().unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&wp.body).unwrap()).unwrap();
        assert_eq!(v["state"], "planning");
        // The plan artifact really exists inside the worktree.
        let artifact = std::path::Path::new(&wt).join(".overmind/stages/plan.json");
        assert!(artifact.is_file(), "plan.json produced inside the lane");
        // The artifact dir is git-excluded: `git status --porcelain` in
        // the worktree is clean (NOT check-ignore — git 2.43 linked-
        // worktree limitation; assert via status cleanliness).
        let st = Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(&wt)
            .output()
            .unwrap();
        let porcelain = String::from_utf8_lossy(&st.stdout);
        assert!(
            !porcelain.contains(".overmind"),
            "the artifact dir must be git-excluded (status clean): {porcelain:?}"
        );
    }

    #[tokio::test]
    async fn run_lane_no_claimed_job_is_an_error() {
        let repo = temp_git_repo(WF);
        let base = tempfile::tempdir().unwrap();
        let db = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", db.path().join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        let store = FakeWorkpadStore::new();
        // Issue 999 was never claimed → loud Err, no Workpad.
        let res = run_lane(
            999,
            repo.path(),
            "Ciscodefran/overmind",
            "main",
            base.path(),
            &store,
            &state,
        )
        .await;
        assert!(
            res.is_err(),
            "running a lane for an unclaimed issue must fail loudly"
        );
        assert!(store.find(999).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn run_lane_works_when_repo_path_is_itself_a_worktree() {
        // The repo_path may itself be a linked worktree (the smoke / a
        // re-entry). `git worktree add` must still succeed from there.
        let repo = temp_git_repo(WF);
        let base = tempfile::tempdir().unwrap();
        // Create an intermediate worktree and treat IT as the repo_path.
        let mid = ensure_worktree(repo.path(), 100, base.path()).unwrap();
        let db = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", db.path().join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        seed_claimed_job(&state, 47).await;
        let store = FakeWorkpadStore::new();
        store
            .create(47, "## Overmind Workpad\nclaimed")
            .await
            .unwrap();
        let outcome = run_lane(
            47,
            &mid.worktree_path,
            "Ciscodefran/overmind",
            "main",
            base.path(),
            &store,
            &state,
        )
        .await
        .expect("lane infra ok from a worktree repo_path");
        assert_eq!(outcome, crate::plan_gate::GateOutcome::Proceed);
    }

    #[test]
    fn ensure_worktree_recovers_from_deleted_dir_with_stale_admin_entry() {
        // B1/B2 regression: create the worktree, then rm -rf the worktree
        // dir (leaving git's admin entry + the branch), then call
        // ensure_worktree again. Must return Ok with the same deterministic
        // path and the branch must be checked out.
        let repo = temp_git_repo(WF);
        let base = tempfile::tempdir().unwrap();
        let l1 = ensure_worktree(repo.path(), 55, base.path()).expect("first create");
        // Delete the worktree dir, leaving git's admin entry + branch.
        std::fs::remove_dir_all(&l1.worktree_path).expect("rm worktree dir");
        assert!(!l1.worktree_path.exists(), "dir removed");
        // Recovery via prune-then-add must succeed and return the SAME path.
        let l2 = ensure_worktree(repo.path(), 55, base.path())
            .expect("recover after deleted dir with stale admin entry");
        assert_eq!(
            l1.worktree_path, l2.worktree_path,
            "same deterministic path"
        );
        assert_eq!(l2.branch_name, "overmind/issue-55");
        // The recovered worktree has the branch checked out.
        let head = Command::new("git")
            .args(["rev-parse", "--abbrev-ref", "HEAD"])
            .current_dir(&l2.worktree_path)
            .output()
            .unwrap();
        let branch = String::from_utf8_lossy(&head.stdout).trim().to_string();
        assert_eq!(
            branch, "overmind/issue-55",
            "recovered worktree is on the right branch"
        );
    }

    #[test]
    fn ensure_worktree_succeeds_over_a_stale_non_worktree_dir() {
        // B1 regression: pre-create the deterministic worktree path as a
        // plain dir containing a junk file (no git admin entry). ensure_worktree
        // must remove it and create a real worktree in its place.
        let repo = temp_git_repo(WF);
        let base = tempfile::tempdir().unwrap();
        let worktree_path = base.path().join("issue-56");
        std::fs::create_dir_all(&worktree_path).unwrap();
        std::fs::write(worktree_path.join("junk.txt"), b"not a git repo").unwrap();
        // The path exists but is not a git worktree.
        assert!(worktree_path.exists());
        let lane = ensure_worktree(repo.path(), 56, base.path())
            .expect("ensure_worktree over a plain dir must succeed");
        assert_eq!(lane.worktree_path, worktree_path);
        // The path is now a real worktree.
        let inside = Command::new("git")
            .args(["rev-parse", "--is-inside-work-tree"])
            .current_dir(&lane.worktree_path)
            .status()
            .unwrap();
        assert!(inside.success(), "path is now a real git worktree");
        // The junk file is gone (the dir was replaced).
        assert!(
            !lane.worktree_path.join("junk.txt").exists(),
            "stale non-worktree dir was cleaned up"
        );
    }

    /// Mirrors `docker.rs`'s `OVERMIND_DOCKER_TESTS` env-gate convention
    /// (an early `return` is a passing skip in libtest): workstations
    /// without Docker aren't broken; CI/local with Docker exports
    /// OVERMIND_DOCKER_TESTS=1 to opt in.
    fn docker_or_skip() -> bool {
        std::env::var("OVERMIND_DOCKER_TESTS").is_ok()
    }

    #[tokio::test]
    async fn lane_container_runs_a_shell_in_ubuntu_when_docker_optin() {
        if !docker_or_skip() {
            eprintln!(
                "lane_container_runs_a_shell_in_ubuntu_when_docker_optin: \
                 skipped (set OVERMIND_DOCKER_TESTS=1 to run)"
            );
            return;
        }
        let lc = match LaneContainer::connect() {
            Ok(lc) => lc,
            Err(e) => {
                eprintln!("skipped: cannot connect to docker.sock: {e:#}");
                return;
            }
        };
        let out = lc
            .run_in_ubuntu("plan", "echo overmind-lane-ok")
            .await
            .expect("ubuntu:24.04 container runs the command");
        assert_eq!(out.exit_code, 0, "the shell ran in ubuntu:24.04");
        assert!(
            !out.container_id.is_empty(),
            "a real container id was returned"
        );
    }
}
