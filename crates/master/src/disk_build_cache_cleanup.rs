//! Phase 2d (#100) disk + build-cache cleanup policy.
//!
//! PRD: `docs/superpowers/specs/2026-05-25-phase-2d-ubuntu-hardening.md` §3
//! ADR: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md` D3
//!
//! Pure planner + applier behind a `CleanupFilesystem` / `DockerCleanup`
//! seam. The production wiring (real filesystem + real bollard prune)
//! lands in #101 when the dispatch-time disk-pressure guard reads free
//! space and may invoke this cleanup once per round.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Closed mode discriminator for a cleanup invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanupMode {
    /// Identify candidates and produce a report; never mutate the
    /// filesystem or Docker daemon.
    DryRun,
    /// Identify candidates AND remove them; report records the actual
    /// deletions + bytes reclaimed.
    Apply,
}

/// Closed category discriminator for an eligible cleanup candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanupCategory {
    /// Per-lane scratch dir (older than `scratch_max_age_secs`).
    LaneScratch,
    /// Subdirectory of the worker's cargo target dir, eligible via
    /// LRU when the dir exceeds `cargo_target_max_bytes`.
    CargoTarget,
    /// Docker dangling image (no tag, no parent container).
    DockerDangling,
    /// Docker build-cache entry (`docker buildx du` analogue).
    DockerBuildCache,
}

/// Closed reason a path is preserved instead of deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProtectedReason {
    /// An in-flight `JobRow.worktree_path` is an ancestor (or equal).
    InFlightLane,
    /// The worker state DB directory (or its ancestor).
    WorkerStateDb,
    /// The NFS share root (or its ancestor).
    NfsShareRoot,
    /// Operator-configured `hardening.cleanup.protected_paths` entry.
    OperatorConfigured,
    /// The worker binary path (or its containing dir).
    WorkerBinary,
}

/// One eligible deletion candidate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanupCandidate {
    pub category: CleanupCategory,
    pub path: String,
    pub bytes: u64,
    /// Age in seconds: `now - last_modified`.
    pub age_secs: u64,
    /// Last-used in seconds ago (atime-equivalent; for Docker the
    /// daemon's last-used timestamp).
    pub last_used_secs_ago: u64,
    /// True iff the candidate is a directory (so the applier picks
    /// `remove_dir_all` over `remove_file`). Docker candidates are
    /// always `false`.
    pub is_dir: bool,
}

/// One path that matched a protected rule and is NOT a candidate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtectedHit {
    pub reason: ProtectedReason,
    pub path: String,
}

/// Closed report shape for one cleanup invocation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildCacheCleanupReport {
    pub mode: CleanupMode,
    pub candidates: Vec<CleanupCandidate>,
    pub deleted: Vec<CleanupCandidate>,
    pub preserved_protected: Vec<ProtectedHit>,
    pub bytes_reclaimed: u64,
    pub evidence_path: String,
}

/// Per-invocation policy bounds (PRD §3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanupPolicy {
    /// Root of the per-lane scratch dirs (e.g. `<workspace>/scratch`).
    pub scratch_dirs_root: PathBuf,
    /// Scratch entries older than this are eligible.
    pub scratch_max_age_secs: u64,
    /// Path of the worker's cargo target dir.
    pub cargo_target_dir: PathBuf,
    /// Total cargo target bound; LRU trim beyond.
    pub cargo_target_max_bytes: u64,
    /// Docker dangling+build-cache bound; LRU trim beyond.
    pub docker_max_bytes: u64,
}

/// Per-invocation environmental context (PRD §3 protected rules).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanupContext {
    /// `now` in unix seconds. Used to compute `age_secs`.
    pub now_unix_secs: u64,
    /// Paths of every in-flight `JobRow.worktree_path`. A candidate
    /// is protected if any of these is an ancestor of (or equal to)
    /// the candidate.
    pub in_flight_worktree_paths: Vec<PathBuf>,
    /// Worker state DB directory (the parent of the SQLite file).
    pub worker_state_db_dir: PathBuf,
    /// NFS share root.
    pub nfs_share_root: PathBuf,
    /// Operator-configured `hardening.cleanup.protected_paths`.
    pub operator_protected_paths: Vec<PathBuf>,
    /// The worker binary path (e.g. `/usr/local/bin/overmind-worker`).
    pub worker_binary_path: PathBuf,
}

/// File metadata the planner needs about one filesystem entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryMetadata {
    pub bytes: u64,
    /// Last-modified, in seconds since unix epoch.
    pub modified_unix_secs: u64,
    /// Last-used (atime-equivalent), in seconds since unix epoch.
    pub last_used_unix_secs: u64,
    pub is_dir: bool,
}

/// Filesystem seam for the planner + applier. Production wires a
/// `RealFilesystem` adapter; tests use `FakeFilesystem`.
pub trait CleanupFilesystem {
    fn list_dir(&self, dir: &Path) -> Vec<PathBuf>;
    fn metadata(&self, path: &Path) -> Option<EntryMetadata>;
    fn remove_dir_all(&self, path: &Path) -> Result<(), String>;
    fn remove_file(&self, path: &Path) -> Result<(), String>;
}

/// One Docker artifact (dangling image or build-cache entry).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockerArtifact {
    pub id: String,
    pub bytes: u64,
    pub last_used_unix_secs: u64,
    pub kind: CleanupCategory,
}

/// Docker seam — `docker_max_bytes` LRU trim.
pub trait DockerCleanup {
    fn list_dangling_images(&self) -> Vec<DockerArtifact>;
    fn list_build_cache_entries(&self) -> Vec<DockerArtifact>;
    /// Prune by id. Returns `(deleted_ids, bytes_reclaimed)`. Best-
    /// effort: ids the daemon rejected are omitted from `deleted_ids`.
    fn prune(&self, ids: &[String]) -> (Vec<String>, u64);
}

fn path_str(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Return the first matching protected reason if the candidate path
/// either CONTAINS a protected root (deleting the candidate would
/// delete the protected path) or IS contained by a protected root
/// (the candidate is part of the protected subtree). The check is
/// bidirectional so a leaf-named candidate cannot bypass an
/// ancestor-named protected root and vice versa.
fn classify_protection(candidate: &Path, context: &CleanupContext) -> Option<ProtectedReason> {
    let collides = |root: &Path| {
        candidate == root || candidate.starts_with(root) || root.starts_with(candidate)
    };
    if context.in_flight_worktree_paths.iter().any(|p| collides(p)) {
        return Some(ProtectedReason::InFlightLane);
    }
    if collides(&context.worker_state_db_dir) {
        return Some(ProtectedReason::WorkerStateDb);
    }
    if collides(&context.nfs_share_root) {
        return Some(ProtectedReason::NfsShareRoot);
    }
    if context.operator_protected_paths.iter().any(|p| collides(p)) {
        return Some(ProtectedReason::OperatorConfigured);
    }
    if collides(&context.worker_binary_path) {
        return Some(ProtectedReason::WorkerBinary);
    }
    None
}

fn scratch_candidates(
    policy: &CleanupPolicy,
    context: &CleanupContext,
    fs: &dyn CleanupFilesystem,
    out_candidates: &mut Vec<CleanupCandidate>,
    out_protected: &mut Vec<ProtectedHit>,
) {
    let entries = fs.list_dir(&policy.scratch_dirs_root);
    for entry in entries {
        if let Some(reason) = classify_protection(&entry, context) {
            out_protected.push(ProtectedHit {
                reason,
                path: path_str(&entry),
            });
            continue;
        }
        let Some(meta) = fs.metadata(&entry) else {
            continue;
        };
        let age = context
            .now_unix_secs
            .saturating_sub(meta.modified_unix_secs);
        if age > policy.scratch_max_age_secs {
            out_candidates.push(CleanupCandidate {
                category: CleanupCategory::LaneScratch,
                path: path_str(&entry),
                bytes: meta.bytes,
                age_secs: age,
                last_used_secs_ago: context
                    .now_unix_secs
                    .saturating_sub(meta.last_used_unix_secs),
                is_dir: meta.is_dir,
            });
        }
    }
}

fn cargo_target_candidates(
    policy: &CleanupPolicy,
    context: &CleanupContext,
    fs: &dyn CleanupFilesystem,
    out_candidates: &mut Vec<CleanupCandidate>,
    out_protected: &mut Vec<ProtectedHit>,
) {
    let entries = fs.list_dir(&policy.cargo_target_dir);
    let mut unprotected = Vec::new();
    // Total includes BOTH protected and unprotected entries so the
    // surplus calculation reflects actual disk pressure. Protected
    // entries cannot be deleted, but their bytes still count against
    // the budget (otherwise a single huge protected entry would hide
    // genuine pressure on the unprotected entries).
    let mut total_bytes: u64 = 0;
    for entry in entries {
        let Some(meta) = fs.metadata(&entry) else {
            continue;
        };
        total_bytes = total_bytes.saturating_add(meta.bytes);
        if let Some(reason) = classify_protection(&entry, context) {
            out_protected.push(ProtectedHit {
                reason,
                path: path_str(&entry),
            });
            continue;
        }
        unprotected.push((entry, meta));
    }
    if total_bytes <= policy.cargo_target_max_bytes {
        return;
    }
    // LRU: oldest last_used first.
    unprotected.sort_by_key(|(_, m)| m.last_used_unix_secs);
    let mut surplus = total_bytes.saturating_sub(policy.cargo_target_max_bytes);
    for (entry, meta) in unprotected.into_iter() {
        if surplus == 0 {
            break;
        }
        out_candidates.push(CleanupCandidate {
            category: CleanupCategory::CargoTarget,
            path: path_str(&entry),
            bytes: meta.bytes,
            age_secs: context
                .now_unix_secs
                .saturating_sub(meta.modified_unix_secs),
            last_used_secs_ago: context
                .now_unix_secs
                .saturating_sub(meta.last_used_unix_secs),
            is_dir: meta.is_dir,
        });
        surplus = surplus.saturating_sub(meta.bytes);
    }
}

fn docker_candidates(
    policy: &CleanupPolicy,
    context: &CleanupContext,
    docker: &dyn DockerCleanup,
    out_candidates: &mut Vec<CleanupCandidate>,
) {
    let mut all: Vec<DockerArtifact> = docker.list_dangling_images();
    all.extend(docker.list_build_cache_entries());
    let total: u64 = all.iter().map(|a| a.bytes).sum();
    if total <= policy.docker_max_bytes {
        return;
    }
    all.sort_by_key(|a| a.last_used_unix_secs);
    let mut surplus = total.saturating_sub(policy.docker_max_bytes);
    for art in all.into_iter() {
        if surplus == 0 {
            break;
        }
        out_candidates.push(CleanupCandidate {
            category: art.kind,
            path: art.id.clone(),
            bytes: art.bytes,
            age_secs: context
                .now_unix_secs
                .saturating_sub(art.last_used_unix_secs),
            last_used_secs_ago: context
                .now_unix_secs
                .saturating_sub(art.last_used_unix_secs),
            is_dir: false,
        });
        surplus = surplus.saturating_sub(art.bytes);
    }
}

/// Plan a cleanup. Pure: never touches the real filesystem or daemon.
pub fn plan_cleanup(
    policy: &CleanupPolicy,
    context: &CleanupContext,
    fs: &dyn CleanupFilesystem,
    docker: &dyn DockerCleanup,
) -> BuildCacheCleanupReport {
    let mut candidates: Vec<CleanupCandidate> = Vec::new();
    let mut preserved_protected: Vec<ProtectedHit> = Vec::new();
    scratch_candidates(
        policy,
        context,
        fs,
        &mut candidates,
        &mut preserved_protected,
    );
    cargo_target_candidates(
        policy,
        context,
        fs,
        &mut candidates,
        &mut preserved_protected,
    );
    docker_candidates(policy, context, docker, &mut candidates);
    BuildCacheCleanupReport {
        mode: CleanupMode::DryRun,
        candidates,
        deleted: Vec::new(),
        preserved_protected,
        bytes_reclaimed: 0,
        evidence_path: String::new(),
    }
}

/// Apply a cleanup: plan, then perform the deletions. Returns the
/// report with `mode=Apply`, `deleted` filled, `bytes_reclaimed` set.
pub fn apply_cleanup(
    policy: &CleanupPolicy,
    context: &CleanupContext,
    fs: &dyn CleanupFilesystem,
    docker: &dyn DockerCleanup,
) -> BuildCacheCleanupReport {
    let mut report = plan_cleanup(policy, context, fs, docker);
    report.mode = CleanupMode::Apply;

    // Partition: docker ids vs filesystem paths.
    let mut docker_ids: Vec<String> = Vec::new();
    let mut docker_lookup: Vec<(String, CleanupCandidate)> = Vec::new();
    let mut fs_candidates: Vec<CleanupCandidate> = Vec::new();
    for c in report.candidates.iter().cloned() {
        match c.category {
            CleanupCategory::DockerDangling | CleanupCategory::DockerBuildCache => {
                docker_ids.push(c.path.clone());
                docker_lookup.push((c.path.clone(), c));
            }
            _ => fs_candidates.push(c),
        }
    }

    // Filesystem deletions; pick remove_dir_all vs remove_file by
    // the planner's recorded is_dir.
    for c in fs_candidates.into_iter() {
        let p = Path::new(&c.path);
        let res = if c.is_dir {
            fs.remove_dir_all(p)
        } else {
            fs.remove_file(p)
        };
        if res.is_ok() {
            report.bytes_reclaimed = report.bytes_reclaimed.saturating_add(c.bytes);
            report.deleted.push(c);
        }
    }
    // Docker deletions.
    let (deleted_ids, docker_bytes) = docker.prune(&docker_ids);
    report.bytes_reclaimed = report.bytes_reclaimed.saturating_add(docker_bytes);
    for id in deleted_ids {
        if let Some((_, c)) = docker_lookup.iter().find(|(k, _)| k == &id) {
            report.deleted.push(c.clone());
        }
    }
    report
}

/// Fake `CleanupFilesystem` + `DockerCleanup` impls for tests +
/// integration tests in this crate AND in downstream slices that
/// reuse the seam (e.g. #101's disk-pressure guard).
pub mod fake {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    /// In-memory `CleanupFilesystem` for tests.
    #[derive(Default)]
    pub struct FakeFilesystem {
        pub listings: HashMap<PathBuf, Vec<PathBuf>>,
        pub entries: HashMap<PathBuf, EntryMetadata>,
        pub remove_failures: Vec<PathBuf>,
        pub removed: Mutex<Vec<PathBuf>>,
    }

    impl FakeFilesystem {
        pub fn with_listing(mut self, dir: PathBuf, entries: Vec<PathBuf>) -> Self {
            self.listings.insert(dir, entries);
            self
        }
        pub fn with_entry(mut self, p: PathBuf, m: EntryMetadata) -> Self {
            self.entries.insert(p, m);
            self
        }
        pub fn with_remove_failure(mut self, p: PathBuf) -> Self {
            self.remove_failures.push(p);
            self
        }
    }

    impl CleanupFilesystem for FakeFilesystem {
        fn list_dir(&self, dir: &Path) -> Vec<PathBuf> {
            self.listings.get(dir).cloned().unwrap_or_default()
        }
        fn metadata(&self, path: &Path) -> Option<EntryMetadata> {
            self.entries.get(path).cloned()
        }
        fn remove_dir_all(&self, path: &Path) -> Result<(), String> {
            if self.remove_failures.iter().any(|p| p == path) {
                return Err(format!("forced remove failure: {}", path.display()));
            }
            self.removed.lock().unwrap().push(path.to_path_buf());
            Ok(())
        }
        fn remove_file(&self, path: &Path) -> Result<(), String> {
            self.remove_dir_all(path)
        }
    }

    /// In-memory `DockerCleanup` for tests.
    #[derive(Default)]
    pub struct FakeDocker {
        pub dangling: Vec<DockerArtifact>,
        pub build_cache: Vec<DockerArtifact>,
        pub prune_failures: Vec<String>,
        pub pruned: Mutex<Vec<String>>,
    }

    impl DockerCleanup for FakeDocker {
        fn list_dangling_images(&self) -> Vec<DockerArtifact> {
            self.dangling.clone()
        }
        fn list_build_cache_entries(&self) -> Vec<DockerArtifact> {
            self.build_cache.clone()
        }
        fn prune(&self, ids: &[String]) -> (Vec<String>, u64) {
            let mut bytes: u64 = 0;
            let mut deleted: Vec<String> = Vec::new();
            for id in ids {
                if self.prune_failures.contains(id) {
                    continue;
                }
                let from_d = self.dangling.iter().find(|a| &a.id == id).map(|a| a.bytes);
                let from_b = self
                    .build_cache
                    .iter()
                    .find(|a| &a.id == id)
                    .map(|a| a.bytes);
                if let Some(b) = from_d.or(from_b) {
                    bytes = bytes.saturating_add(b);
                    deleted.push(id.clone());
                    self.pruned.lock().unwrap().push(id.clone());
                }
            }
            (deleted, bytes)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::*;
    use super::*;
    use std::path::PathBuf;

    fn ctx(now: u64, in_flight: Vec<PathBuf>) -> CleanupContext {
        CleanupContext {
            now_unix_secs: now,
            in_flight_worktree_paths: in_flight,
            worker_state_db_dir: PathBuf::from("/var/lib/overmind/state"),
            nfs_share_root: PathBuf::from("/mnt/overmind-nfs"),
            operator_protected_paths: vec![],
            worker_binary_path: PathBuf::from("/usr/local/bin/overmind-worker"),
        }
    }

    fn policy() -> CleanupPolicy {
        CleanupPolicy {
            scratch_dirs_root: PathBuf::from("/work/scratch"),
            scratch_max_age_secs: 3600,
            cargo_target_dir: PathBuf::from("/work/target"),
            cargo_target_max_bytes: 1000,
            docker_max_bytes: 1000,
        }
    }

    fn meta(bytes: u64, modified: u64, last_used: u64) -> EntryMetadata {
        EntryMetadata {
            bytes,
            modified_unix_secs: modified,
            last_used_unix_secs: last_used,
            is_dir: true,
        }
    }

    #[test]
    fn empty_scratch_dir_yields_empty_report() {
        let fs = FakeFilesystem::default();
        let dk = FakeDocker::default();
        let report = plan_cleanup(&policy(), &ctx(100_000, vec![]), &fs, &dk);
        assert_eq!(report.mode, CleanupMode::DryRun);
        assert!(report.candidates.is_empty());
        assert!(report.preserved_protected.is_empty());
        assert_eq!(report.bytes_reclaimed, 0);
    }

    #[test]
    fn scratch_old_eligible_young_skipped() {
        let old = PathBuf::from("/work/scratch/old");
        let young = PathBuf::from("/work/scratch/young");
        let fs = FakeFilesystem::default()
            .with_listing(
                PathBuf::from("/work/scratch"),
                vec![old.clone(), young.clone()],
            )
            .with_entry(old.clone(), meta(100, 50, 50))
            .with_entry(young.clone(), meta(200, 99_999, 99_999));
        let dk = FakeDocker::default();
        let report = plan_cleanup(&policy(), &ctx(100_000, vec![]), &fs, &dk);
        assert_eq!(report.candidates.len(), 1);
        assert_eq!(report.candidates[0].path, old.to_string_lossy());
        assert_eq!(report.candidates[0].category, CleanupCategory::LaneScratch);
        assert_eq!(report.candidates[0].bytes, 100);
        assert_eq!(report.candidates[0].age_secs, 99_950);
    }

    #[test]
    fn in_flight_worktree_protected_even_if_old() {
        let inflight = PathBuf::from("/work/scratch/inflight");
        let fs = FakeFilesystem::default()
            .with_listing(PathBuf::from("/work/scratch"), vec![inflight.clone()])
            .with_entry(inflight.clone(), meta(100, 50, 50));
        let dk = FakeDocker::default();
        let report = plan_cleanup(&policy(), &ctx(100_000, vec![inflight.clone()]), &fs, &dk);
        assert!(report.candidates.is_empty());
        assert_eq!(report.preserved_protected.len(), 1);
        assert_eq!(
            report.preserved_protected[0].reason,
            ProtectedReason::InFlightLane
        );
        assert_eq!(
            report.preserved_protected[0].path,
            inflight.to_string_lossy()
        );
    }

    #[test]
    fn candidate_that_contains_protected_path_is_protected() {
        // A candidate `/work/scratch/old` containing an
        // operator-protected `/work/scratch/old/sensitive` must NOT
        // be a deletion candidate — `remove_dir_all` on the parent
        // would wipe the protected subdir.
        let candidate = PathBuf::from("/work/scratch/old");
        let fs = FakeFilesystem::default()
            .with_listing(PathBuf::from("/work/scratch"), vec![candidate.clone()])
            .with_entry(candidate.clone(), meta(100, 50, 50));
        let dk = FakeDocker::default();
        let mut c = ctx(100_000, vec![]);
        c.operator_protected_paths = vec![PathBuf::from("/work/scratch/old/sensitive")];
        let report = plan_cleanup(&policy(), &c, &fs, &dk);
        assert!(report.candidates.is_empty());
        assert_eq!(
            report.preserved_protected[0].reason,
            ProtectedReason::OperatorConfigured
        );
    }

    #[test]
    fn nfs_share_root_protected() {
        let path = PathBuf::from("/mnt/overmind-nfs/foo");
        let fs = FakeFilesystem::default()
            .with_listing(PathBuf::from("/work/scratch"), vec![path.clone()])
            .with_entry(path.clone(), meta(100, 50, 50));
        let dk = FakeDocker::default();
        let report = plan_cleanup(&policy(), &ctx(100_000, vec![]), &fs, &dk);
        assert!(report.candidates.is_empty());
        assert_eq!(
            report.preserved_protected[0].reason,
            ProtectedReason::NfsShareRoot
        );
    }

    #[test]
    fn cargo_target_under_budget_yields_no_candidates() {
        let a = PathBuf::from("/work/target/a");
        let fs = FakeFilesystem::default()
            .with_listing(PathBuf::from("/work/target"), vec![a.clone()])
            .with_entry(a.clone(), meta(500, 100, 100));
        let dk = FakeDocker::default();
        let report = plan_cleanup(&policy(), &ctx(100_000, vec![]), &fs, &dk);
        assert!(report.candidates.is_empty());
    }

    #[test]
    fn cargo_target_over_budget_trims_lru() {
        let new = PathBuf::from("/work/target/new");
        let mid = PathBuf::from("/work/target/mid");
        let old = PathBuf::from("/work/target/old");
        let fs = FakeFilesystem::default()
            .with_listing(
                PathBuf::from("/work/target"),
                vec![new.clone(), mid.clone(), old.clone()],
            )
            .with_entry(new.clone(), meta(600, 99_000, 99_000))
            .with_entry(mid.clone(), meta(600, 90_000, 90_000))
            .with_entry(old.clone(), meta(600, 50_000, 50_000));
        let dk = FakeDocker::default();
        // total=1800, budget=1000 → surplus=800 → trim oldest 2
        // (old=600, then mid=600 covers remaining 200).
        let report = plan_cleanup(&policy(), &ctx(100_000, vec![]), &fs, &dk);
        let paths: Vec<&str> = report.candidates.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(paths, vec![old.to_string_lossy(), mid.to_string_lossy()]);
        for c in &report.candidates {
            assert_eq!(c.category, CleanupCategory::CargoTarget);
        }
    }

    #[test]
    fn docker_under_budget_yields_no_candidates() {
        let fs = FakeFilesystem::default();
        let dk = FakeDocker {
            dangling: vec![DockerArtifact {
                id: "img1".into(),
                bytes: 500,
                last_used_unix_secs: 50,
                kind: CleanupCategory::DockerDangling,
            }],
            ..Default::default()
        };
        let report = plan_cleanup(&policy(), &ctx(100_000, vec![]), &fs, &dk);
        assert!(report.candidates.is_empty());
    }

    #[test]
    fn docker_over_budget_trims_oldest() {
        let fs = FakeFilesystem::default();
        let dk = FakeDocker {
            dangling: vec![
                DockerArtifact {
                    id: "new".into(),
                    bytes: 600,
                    last_used_unix_secs: 99_000,
                    kind: CleanupCategory::DockerDangling,
                },
                DockerArtifact {
                    id: "old".into(),
                    bytes: 600,
                    last_used_unix_secs: 50_000,
                    kind: CleanupCategory::DockerDangling,
                },
            ],
            ..Default::default()
        };
        let report = plan_cleanup(&policy(), &ctx(100_000, vec![]), &fs, &dk);
        assert_eq!(report.candidates.len(), 1);
        assert_eq!(report.candidates[0].path, "old");
        assert_eq!(
            report.candidates[0].category,
            CleanupCategory::DockerDangling
        );
    }

    #[test]
    fn apply_cleanup_filesystem_path_records_deleted_bytes() {
        let old = PathBuf::from("/work/scratch/old");
        let fs = FakeFilesystem::default()
            .with_listing(PathBuf::from("/work/scratch"), vec![old.clone()])
            .with_entry(old.clone(), meta(100, 50, 50));
        let dk = FakeDocker::default();
        let report = apply_cleanup(&policy(), &ctx(100_000, vec![]), &fs, &dk);
        assert_eq!(report.mode, CleanupMode::Apply);
        assert_eq!(report.deleted.len(), 1);
        assert_eq!(report.bytes_reclaimed, 100);
        assert_eq!(fs.removed.lock().unwrap().len(), 1);
    }

    #[test]
    fn apply_cleanup_remove_failure_excludes_from_deleted() {
        let old = PathBuf::from("/work/scratch/old");
        let fs = FakeFilesystem::default()
            .with_listing(PathBuf::from("/work/scratch"), vec![old.clone()])
            .with_entry(old.clone(), meta(100, 50, 50))
            .with_remove_failure(old.clone());
        let dk = FakeDocker::default();
        let report = apply_cleanup(&policy(), &ctx(100_000, vec![]), &fs, &dk);
        assert_eq!(report.candidates.len(), 1);
        assert!(report.deleted.is_empty());
        assert_eq!(report.bytes_reclaimed, 0);
    }

    #[test]
    fn apply_cleanup_docker_path_uses_prune_bytes() {
        let fs = FakeFilesystem::default();
        let dk = FakeDocker {
            dangling: vec![
                DockerArtifact {
                    id: "new".into(),
                    bytes: 600,
                    last_used_unix_secs: 99_000,
                    kind: CleanupCategory::DockerDangling,
                },
                DockerArtifact {
                    id: "old".into(),
                    bytes: 600,
                    last_used_unix_secs: 50_000,
                    kind: CleanupCategory::DockerDangling,
                },
            ],
            ..Default::default()
        };
        let report = apply_cleanup(&policy(), &ctx(100_000, vec![]), &fs, &dk);
        assert_eq!(report.deleted.len(), 1);
        assert_eq!(report.deleted[0].path, "old");
        assert_eq!(report.bytes_reclaimed, 600);
        assert_eq!(dk.pruned.lock().unwrap().len(), 1);
    }

    #[test]
    fn report_serializes_with_snake_case_modes_and_categories() {
        let report = BuildCacheCleanupReport {
            mode: CleanupMode::DryRun,
            candidates: vec![CleanupCandidate {
                category: CleanupCategory::LaneScratch,
                path: "/x".into(),
                bytes: 1,
                age_secs: 2,
                last_used_secs_ago: 3,
                is_dir: true,
            }],
            deleted: vec![],
            preserved_protected: vec![ProtectedHit {
                reason: ProtectedReason::InFlightLane,
                path: "/y".into(),
            }],
            bytes_reclaimed: 0,
            evidence_path: String::new(),
        };
        let j: serde_json::Value = serde_json::to_value(&report).unwrap();
        assert_eq!(j["mode"], "dry_run");
        assert_eq!(j["candidates"][0]["category"], "lane_scratch");
        assert_eq!(j["preserved_protected"][0]["reason"], "in_flight_lane");
    }
}
