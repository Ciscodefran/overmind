# Disk + Build-Cache Cleanup Policy (Issue #100)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task.

**Goal:** Implement PRD §3's closed cleanup policy as a pure deterministic planner + applier + FakeFilesystem seam. Identify eligible scratch / cargo-target / docker candidates, honor protected paths (in-flight `JobRow.worktree_path` ancestors, worker state DB dir, NFS share root, configured protected_paths), enforce LRU + age + size bounds deterministically, and emit `BuildCacheCleanupReport` in DryRun or Apply mode.

**Architecture:** New `crates/master/src/disk_build_cache_cleanup.rs` owning closed types (`CleanupMode`, `CleanupCandidate`, `CleanupCategory`, `ProtectedHit`, `ProtectedReason`, `BuildCacheCleanupReport`, `CleanupPolicy`, `CleanupContext`) + pure planner `plan_cleanup(policy, context, fs) -> BuildCacheCleanupReport` + `apply_cleanup(...)` that performs deletions through the FS trait. A `CleanupFilesystem` trait + `FakeFilesystem` impl drives all unit tests; production wires the trait to a `RealFilesystem` adapter using `std::fs`. Docker cleanup is abstracted behind a `DockerCleanup` trait with a fake; #100 ships the trait + fake; production wiring lives in a later config slice.

**Tech Stack:** Rust, `serde` for the report record, async not needed (cleanup is sync from the master's perspective at the boundary; production lane already swaps to tokio::fs at the call site).

---

## File Structure

**Create:**
- `crates/master/src/disk_build_cache_cleanup.rs` — types, traits, planner, applier, all unit tests
- `crates/master/tests/disk_build_cache_cleanup_integration.rs` — integration test wiring the planner through a full fake fs scenario

**Modify:**
- `crates/master/src/lib.rs` — `pub mod disk_build_cache_cleanup;`
- `crates/master/tests/docs.rs` — append docs-guard test pinning PRD §3 to the module's closed symbol names

**Locked contract names (#101/#104 grep):**
- `CleanupMode { DryRun, Apply }` (closed; wire `dry_run`/`apply`)
- `CleanupCategory { LaneScratch, CargoTarget, DockerDangling, DockerBuildCache }` (closed)
- `ProtectedReason { InFlightLane, WorkerStateDb, NfsShareRoot, OperatorConfigured, WorkerBinary }` (closed)
- `CleanupCandidate { category, path, bytes, age_secs, last_used_secs_ago }`
- `ProtectedHit { reason, path }`
- `BuildCacheCleanupReport { mode, candidates, deleted, preserved_protected, bytes_reclaimed, evidence_path }`
- `CleanupPolicy { scratch_max_age_secs, cargo_target_max_bytes, docker_max_bytes }` (per-PRD bounds)
- `CleanupContext { now_unix_secs, in_flight_worktree_paths, worker_state_db_dir, nfs_share_root, operator_protected_paths, worker_binary_path }`
- `trait CleanupFilesystem` — `list_dir`, `metadata`, `remove_dir_all`, `remove_file`
- `trait DockerCleanup` — `list_dangling_images() -> Vec<DockerArtifact>`, `list_build_cache_entries() -> Vec<DockerArtifact>`, `prune(ids: &[String]) -> u64` (returns bytes reclaimed)
- `plan_cleanup(policy: &CleanupPolicy, context: &CleanupContext, fs: &dyn CleanupFilesystem, docker: &dyn DockerCleanup) -> BuildCacheCleanupReport` (DryRun, pure)
- `apply_cleanup(...) -> BuildCacheCleanupReport` (delegates to plan_cleanup, then performs deletions)

**Non-goals:**
- No production `RealFilesystem` adapter — #101 will wire it (the dispatch guard needs it too).
- No config-file schema landing (later slice).
- No Workpad evidence rendering (later slice — #101 adds the dispatch-time evidence).
- No new Workpad State / Reason Code / Dispatch Verdict.

---

### Task 1: Docs-guard test pinning PRD §3 to #100 module symbols

Append to `crates/master/tests/docs.rs`:

```rust
#[test]
fn phase_2d_prd_section_3_names_100_module_symbols() {
    let s = std::fs::read_to_string(
        "../../docs/superpowers/specs/2026-05-25-phase-2d-ubuntu-hardening.md",
    )
    .expect("PRD readable");
    let start = s
        .find("## §3 Disk and Build-Cache Cleanup Policy")
        .expect("PRD §3 heading must exist");
    let rest = &s[start..];
    let end_offset = rest[1..]
        .find("\n## §")
        .map(|i| i + 1)
        .unwrap_or(rest.len());
    let section = &rest[..end_offset];
    for anchor in [
        "BuildCacheCleanupReport",
        "CleanupMode",
        "DryRun",
        "Apply",
        "scratch_max_age_secs",
        "cargo_target_max_bytes",
        "docker_max_bytes",
        "FakeFilesystem",
        "protected_paths",
    ] {
        assert!(
            section.contains(anchor),
            "PRD §3 must name {anchor:?}; section:\n{section}"
        );
    }
}
```

Commit: `Issue 100: docs — guard PRD §3 names #100 module symbols`

### Task 2: Module skeleton with closed types + trait + Default

Create `crates/master/src/disk_build_cache_cleanup.rs` with the closed types listed above, `CleanupFilesystem` and `DockerCleanup` traits, and a `FakeFilesystem` + `FakeDocker` test impl. Tests so far: type construction round-trips and serde of the report.

### Task 3: `plan_cleanup` for lane scratch dirs

- For each entry in `policy.scratch_dirs_root` directory listing, ask `fs.metadata(path)` for `modified_secs_ago` and `size_bytes`.
- An entry is eligible IFF `age_secs > policy.scratch_max_age_secs` AND no `context.in_flight_worktree_paths` is an ancestor of (or equal to) the entry path AND no `context.operator_protected_paths` is an ancestor.
- Eligible entries emit `CleanupCandidate { category: LaneScratch, .. }`.
- Protected hits emit `ProtectedHit { reason: InFlightLane | OperatorConfigured | WorkerStateDb | NfsShareRoot | WorkerBinary }`.
- Unit tests on a `FakeFilesystem` cover: empty dir (no-op), one eligible, one protected (in-flight), one too-young (age below threshold), mixed.

### Task 4: `plan_cleanup` for cargo target LRU

- `policy.cargo_target_dir` listed via `fs.list_dir`; each entry inspected for `size_bytes` + `last_used_secs_ago` (from `fs.metadata`).
- Sort entries by `last_used_secs_ago` DESC (oldest first); accumulate `size_bytes` until under `policy.cargo_target_max_bytes`; emit candidates for the LRU tail. Protected ancestry check identical to Task 3.
- Unit tests: under-budget → no candidates; over-budget → LRU candidates; protected entry skipped even if old.

### Task 5: `plan_cleanup` for Docker dangling + build cache

- `docker.list_dangling_images()` + `docker.list_build_cache_entries()` → list of `DockerArtifact { id, bytes, last_used_secs_ago, kind: DockerDangling | DockerBuildCache }`.
- Sort by `last_used_secs_ago` DESC; accumulate until under `policy.docker_max_bytes`; emit candidates.
- Unit tests: empty docker → empty candidates; under budget → empty; over budget → trim oldest.

### Task 6: `apply_cleanup` performs deletions, returns updated report

- `apply_cleanup` calls `plan_cleanup` once to get the candidate list, then for each candidate calls `fs.remove_dir_all` / `fs.remove_file` (scratch + cargo) or `docker.prune(&[id])` (docker). `bytes_reclaimed` is the sum of successfully deleted candidate `bytes`.
- `deleted` field is filled; `mode` becomes `Apply`; `evidence_path` is left as-set by caller (planner default empty).
- Unit tests: a failing `remove_dir_all` (returned `Err`) is logged in the candidate but not in `deleted` and `bytes_reclaimed` excludes it; protected paths still never reach `apply`.

### Task 7: Integration test through full FakeFilesystem scenario

`crates/master/tests/disk_build_cache_cleanup_integration.rs`:
- Build a `FakeFilesystem` with: a scratch dir holding 3 entries (one old eligible, one young, one protected by in-flight); a cargo target dir with 5 entries summing to 10 GiB; a `FakeDocker` with 3 dangling images.
- Run `plan_cleanup` (DryRun); assert candidates + protected hits.
- Run `apply_cleanup`; assert filesystem state, returned `deleted`, `bytes_reclaimed` sums.

### Task 8: Workspace + clippy + fmt + final review

`cargo test --workspace --no-fail-fast`, `cargo clippy -p overmind --all-targets -- -D warnings`, `cargo fmt --all -- --check`.

---

## Self-Review

| AC | Coverage |
| --- | --- |
| AC1 Cleanup identifies eligible paths via PRD policy | Tasks 3-5 |
| AC2 Dry-run/report mode shows what would be deleted and why | `plan_cleanup` returns the full report with candidates + protected hits |
| AC3 Protected paths and active lanes never deleted | Tasks 3-6 protected-ancestry filter, asserted by integration test |
| AC4 LRU/age/size deterministic in tests | Tasks 3-5 + unit tests |
| AC5 FakeFilesystem tests cover candidates, protected, empty | Tasks 2-6 unit tests + Task 7 integration |

No CONTEXT.md change — #98's umbrella term already names `BuildCacheCleanupReport`. Docs-guard pins PRD §3 contract names.
