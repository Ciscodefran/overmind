# ADR-0001: Phase 2d Ubuntu Hardening

- Status: Accepted
- Date: 2026-05-25
- Drivers: Issue #44 (parent PRD), Issue #98 (this design pass), Phase 2 roadmap (`Brainstorming.md` §Phase 2d)

## Context

Phase 2a–2c shipped the single-account → multi-account → recovery/pending
pipeline. The Phase 2d slice is the LAST pre-Phase-3 hardening pass and
must lock the Ubuntu-only minimum that keeps the cluster usable under
sustained operation without expanding the platform surface.

Three forces shape this decision:

1. **Platform expansion is the biggest scope-creep risk in Phase 2.** The
   Brainstorming roadmap originally listed "macOS bootstrap fork" as a 2d
   deliverable; the parent issue #44 and #98 explicitly remove macOS from
   Phase 2 scope. This ADR ratifies that change.
2. **Resource isolation is currently empty.** `crates/master/src/lane.rs`
   `LaneContainer::run_in_ubuntu` ships with `HostConfig { auto_remove:
   Some(true), .. Default::default() }` — no CPU, memory, pids, or tmpfs
   limits. A noisy lane today can starve every other lane on the worker.
3. **Disk pressure is the only operator-visible failure we cannot
   measure today.** Workers accumulate worktree state + Docker build
   layers + cargo target dirs; without a documented cleanup policy and
   a dispatch guard, lanes will silently fail after long runs.

## Decisions

- **D1: Ubuntu 24.04 is the only supported worker OS for Phase 2.**
  macOS support is not deferred-with-a-flag; it is OUT OF SCOPE and any
  PR introducing a macOS code path before Phase 4 must be rejected.
  Rationale: every Phase 2 worker invariant (`bollard`, cgroupv2 paths,
  `df --output=avail`, `findmnt`, `/sys/fs/cgroup`) targets Linux; a
  parallel Darwin branch doubles the test matrix for zero MVP value.
- **D2: Lane containers run with a minimum closed set of resource
  limits.** Operators MAY raise the defaults via config (a later slice);
  Phase 2d only ships the closed shape + the defaults. Defaults (per
  `LaneResourceLimits`): `cpu_quota_us = 200_000`, `cpu_period_us =
  100_000` (=2 CPUs), `memory_bytes = 4 * 1024 * 1024 * 1024` (=4 GiB),
  `pids_max = 1024`, `tmpfs_size_bytes = 512 * 1024 * 1024` (=512 MiB
  mounted at `/tmp`). Failure to APPLY these limits is fail-closed
  (lane never starts; loud stderr `lane resource limits not applied`);
  failure CAUSED BY a limit (OOMKilled / pids-exhausted / tmpfs ENOSPC)
  is surfaced via the closed `ResourceLimitFailureEvidence` record.
- **D3: Disk + build-cache cleanup is governed by a closed policy with
  must-not-delete protected paths.** Eligible: per-lane scratch dirs
  older than the configured age, the cargo target dir under the worker
  workspace, Docker dangling images/build cache. Protected (NEVER
  deleted): every path containing an in-flight `JobRow.worktree_path`,
  the worker state DB directory, the NFS share root, and any path
  listed in the worker config's `protected_paths`. LRU + age+size
  policy is deterministic in tests (a `FakeFilesystem` seam mirrors the
  Phase-2c reconciliation-test substrate).
- **D4: Dispatch consults a disk-pressure guard before starting a new
  lane.** The guard reads free space on the worker workspace partition;
  if below the configured threshold it MAY invoke the D3 cleanup once;
  if still below threshold the dispatch action becomes
  `HoldNoCleanup`/`HoldAfterCleanup` with `DiskPressureGuardEvidence`
  recorded on the Workpad. In-flight lanes are NEVER killed by this
  guard. The guard is a READ + optional-cleanup gate, not a reaper.
- **D5: Container startup overhead is measured by an opt-in harness; no
  production warm-pool behavior is implemented in Phase 2d.** The
  harness writes `StartupMeasurementRun` JSON evidence under a
  dedicated path so #103's ADR addendum can decide whether a warm pool
  is worth a Phase 4 implementation issue. The harness MUST be opt-in
  and never alter dispatch.
- **D6: Warm pool feasibility is a HITL decision pass (#103) that
  consumes #102's evidence.** This ADR commits to the *criteria*: a
  warm pool is recommended only if the harness shows ≥30s P50 cold
  startup AND the warm path saves ≥15s on the same image AND the
  pre-warmed container does not violate D2's resource isolation. If
  any criterion fails, the recommendation is "defer to Phase 4 or
  reject". #103 amends this ADR with the measured numbers.
- **D7: Phase 4 operations features remain explicitly out of scope.**
  Web dashboard, lane TUI/peek/reply/attach, Prometheus metrics,
  bidirectional Telegram commands, GPU opt-in, master self-update, and
  the productionized warm pool itself stay deferred. Any PR adding
  these in Phase 2d must be rejected.

## Consequences

- (+) Implementation slices #99-#104 have stable contract names
  (`LaneResourceLimits`, `BuildCacheCleanupReport`,
  `DiskPressureGuardEvidence`, `StartupMeasurementRun`) and explicit
  AC × decision mapping; no slice needs to re-litigate scope.
- (+) The cluster has a real failure-mode contract for resource limits
  and disk pressure — operators get evidence on the Workpad rather
  than a silent stall.
- (-) Worker config grows by one block (`hardening.*`). The Phase 2a
  config substrate (`crates/master/src/config.rs`) absorbs this as an
  additive section; existing configs must continue to load.
- (-) The first ADR establishes a new repo convention; future PRDs
  will need to remember to publish ADRs for cross-slice decisions.
- (n) Implementation choice of cgroupv2 vs cgroupv1 is settled by D1
  (Ubuntu 24.04 ⇒ cgroupv2 only).

## Cross-references

- PRD: `docs/superpowers/specs/2026-05-25-phase-2d-ubuntu-hardening.md`
- CONTEXT term(s): `Phase 2d Ubuntu Hardening`
- Implementation slices: #99 (resource isolation), #100 (cleanup
  policy), #101 (disk pressure guard), #102 (startup measurement),
  #103 (warm pool feasibility decision), #104 (acceptance smoke)
- Brainstorming: `Brainstorming.md` §Phase 2d (corrected by #98 to
  remove the macOS bootstrap bullet)

## Warm Pool Decision Addendum (Issue #103)

- Date: 2026-05-26
- Driver: Issue #103 (HITL warm-pool feasibility decision)
- Status: Accepted (amends D6 with the disposition; D6 itself is unchanged)

### Disposition

Disposition: defer-to-phase-4.

The Phase 2d slice ships the closed measurement substrate (#102
`StartupMeasurementRun` + `MeasurementSummary`) but no operator has yet
published a measurement run against real Ubuntu workers carrying
production agent commands. Without real numbers, the D6 criteria
(cold P50 ≥ 30s AND `cold_p50 - warm_p50` ≥ 15s AND no §2 resource
isolation regression) cannot be evaluated. Promoting the warm pool to
Phase 4 now would commit to a feature whose value is undemonstrated.

### Criteria evaluation

D6 reproduced for clarity:

- cold P50 ≥ 30_000 ms (the cold path is slow enough that operators
  feel it)
- `cold_p50 - warm_p50` ≥ 15_000 ms (the warm path saves real time)
- The pre-warmed container does not violate §2 resource isolation
  (no shared cgroup, no shared tmpfs, no shared pids namespace)

Current evaluation: indeterminate. The harness's
`StartupMeasurementRun` evidence has not been collected against the
production agent commands on the cluster's actual Ubuntu workers; the
harness is opt-in and shipped as substrate only. Future operator-
driven runs MUST persist their JSON evidence under
`.overmind/evidence/startup_measurement_run/` so a follow-up
addendum can record the actual measured numbers and finalize the
decision.

### Measurement substrate

The decision substrate is the #102 harness:

- Module: `crates/master/src/startup_measurement.rs`
- Closed record: `StartupMeasurementRun { kind, run_id, host, image,
  command, sample_count, cold_ms, warm_ms, summary, evidence_path }`
- Summary fields used by D6: `cold_p50_ms`, `warm_p50_ms`,
  `delta_p50_ms`
- Aggregator: `compute_summary` (pure; percentile by ceil-index
  method)
- Test seam: `fake::FakeStartupRunner`
- CLI opt-in gate (planned follow-up): `OVERMIND_STARTUP_MEASURE=1
  overmind measure-startup --samples N --image ubuntu:24.04
  --command "<agent command>"`

#103 does not collect measurements itself; it ratifies that the
substrate is sufficient to drive the decision once real numbers exist.

### Operational risk analysis

Even with favorable D6 numbers, a Phase 4 warm pool carries non-
trivial cost:

- Complexity: warm-pool lifecycle (pre-spawn, idle reaper,
  replenishment) introduces a new state machine that must reconcile
  with #99 `LaneResourceLimits` and #101 disk-pressure holds.
- Resource isolation: a pool of idle containers consumes the per-
  lane CPU/memory/pids/tmpfs reservations even when not running a
  job — D2's defaults would need to be split between pool-size and
  per-lane.
- Operational: stale pre-warmed containers (image drift, secret
  rotation, cgroupv2 setting changes) require an additional
  invalidation seam.
- Security: a pool that survives across jobs widens the blast
  radius of any privilege-escalation defect inside the container.

These risks justify deferring the decision until measurement
evidence proves the latency win is worth the complexity.

### Phase 2d non-implementation

This addendum explicitly confirms: no productionized warm pool is
implemented in Phase 2d. The lane runtime
(`crates/master/src/lane.rs`) spawns one ephemeral container per
stage as before; no warm pool, no pre-spawn loop, no shared container
reuse. Any PR introducing pool behavior before Phase 4 must be
rejected.

### Promotion path

If a future operator-driven measurement run satisfies all three D6
criteria, the next addendum to ADR-0001 should:

1. Record the measured P50/P95/delta numbers verbatim from a
   `StartupMeasurementRun` JSON.
2. Change `Disposition: defer-to-phase-4` to
   `Disposition: promote-to-phase-4`.
3. Reference the Phase 4 implementation issue created for the
   warm-pool feature.

## Phase 2e Slice 1 — Cluster Skill Bundle (Issue #116) Addendum

**Disposition:** Issue #116 lands the pure Cluster Skill Bundle core only (manifest closed shape, canonical bytes, deterministic SHA-256 bundle hash, symlink/path-escape rejection, typed `BundleValidationFailure`). Dispatch wiring (`invalid_skill_bundle`), claim-time pin, container mount, attestation in Stage Output / Workpad / PR Body Evidence, and the end-to-end smoke land in #117..#122.

**Why split here:** keeps the hash contract reviewable in isolation, lets #117 build the persisted-issue-body preflight on top of a frozen `OutputFamily::IssueDependencyGraphV1` wire string, and lets #118+ rely on a stable `BundleHash` wire form (`sha256:<hex64>`) without re-litigating canonical-bytes design.

**Out of scope for #116:** any change to the dispatcher, Workpad State, Reason Code, Dispatch Verdict, or PR Body Evidence; any I/O outside the bundle filesystem trait seam; any cross-repo / repo-override behavior.

## Phase 2e Slice 1 — Graph-Producing Preflight (Issue #117) Addendum

**Disposition:** Issue #117 lands the pure persisted-issue-body classifier only (`GraphProducingClassification`, `RequiredOutputFamiliesParseError`, `classify_issue_body`). Dispatch wiring lands in #120; bundle pinning + container mount + attestation in #118/#119/#121; smoke in #122.

**Why split here:** keeps the body grammar reviewable in isolation, freezes the `## Required Output Families` heading + strict bullet shape for #114 (Strict to-issues Dependency Contract) to reuse, and lets #120 build the `invalid_skill_bundle` preflight on top of a stable `Result<GraphProducingClassification, RequiredOutputFamiliesParseError>` shape.

**Out of scope for #117:** any dispatcher, Workpad State, Reason Code, or Dispatch Verdict change; any GitHub API read of comments / labels / title; any natural-language inference; any container or bundle wiring; cross-repo dependency parsing.

## Phase 2e Slice 1 — Claim-Time Bundle Pin (Issue #118) Addendum

**Disposition:** Issue #118 lands the durable pin substrate (`BundlePinRecord`, `SkillBundleArtifact`, `render_skill_bundle_artifact_bytes`, DB migration v9 `cluster_skill_bundle_pins`, `StateStore::persist_bundle_pin` / `load_bundle_pin`, `BundlePinArtifactWriter` trait + `FakeBundlePinArtifactWriter`). Dispatch wiring (the master calls `persist_bundle_pin` + writes the artifact at claim time) lands in #120 together with the `invalid_skill_bundle` block. Container mount lands in #119; attestation rendering in #121; smoke in #122.

**Why split here:** keeps the DB row shape + artifact JSON shape reviewable in isolation, freezes the wire form of `cluster_skill_bundle_pins` columns and the artifact byte layout for #121's Stage Output / Workpad / PR Body Evidence wiring, and lets #119/#120 build on a stable persistence contract without re-litigating durable shape.

**Out of scope for #118:** any mutation of `claim.rs`, dispatch, Workpad State, Reason Code, Dispatch Verdict, or PR Body Evidence; any GitHub or container interaction; any mutation of the `jobs` table (additive `cluster_skill_bundle_pins` only).

## Phase 2e Slice 1 — Selected-Hash Read-Only Mount (Issue #119) Addendum

**Disposition:** Issue #119 lands the pure mount substrate (`BundleMountSpec`, `resolve_publish_path`, `build_bundle_mount`, `apply_bundle_mount_to_host_config`, the `CONTAINER_BUNDLE_MOUNT_PATH` / `PUBLISH_PATH_PREFIX` constants). Dispatch / `lane.rs` wiring (calling `apply_bundle_mount_to_host_config` inside `build_host_config` for graph-producing jobs) lands in #120 together with the `invalid_skill_bundle` block.

**Why split here:** keeps the bollard `Mount` shape and the publish-path layout reviewable in isolation, freezes the read-only-bind invariant for #122's smoke, and lets #120 build on a stable `HostConfig` projection without re-litigating mount placement.

**Out of scope for #119:** any `lane.rs` mutation, any Docker API call, any filesystem I/O, any `current` pointer or repo-override behavior, any change to Workpad / Reason Code / Dispatch Verdict / PR Body Evidence.

## Phase 2e Slice 1 — invalid_skill_bundle Dispatch Block (Issue #120) Addendum

**Disposition:** Issue #120 lands the pure preflight composition (`evaluate_skill_bundle_preflight`, `SkillBundlePreflightOutcome`, `SkillBundleValidation`, the `INVALID_SKILL_BUNDLE_REASON` constant). Dispatch wiring (the master calls `evaluate_skill_bundle_preflight` at claim time, persists `BundlePinRecord` on `Allow`, writes a `Blocked` Workpad with `invalid_skill_bundle` on a Blocked outcome, and applies the #119 mount only on `Allow`) lands in #122 smoke. Attestation rendering for the `Allow` path lands in #121.

**Why split here:** keeps the decision logic + operator-facing detail rendering reviewable in isolation, freezes the single Reason Code wire string (`invalid_skill_bundle`) for #121's PR Body / Workpad / Stage Output renderers, and lets #122's smoke build on a stable preflight Result shape without re-litigating Reason Code splits.

**Out of scope for #120:** any dispatch / `claim.rs` mutation, any Workpad State / new Reason Code (other than `invalid_skill_bundle` itself) / Dispatch Verdict change, any PR Body Evidence change, any container or filesystem interaction.

## Phase 2e Slice 1 — Bundle Attestation Rendering (Issue #121) Addendum

**Disposition:** Issue #121 lands the pure rendering substrate (`BundleAttestationProjections`, `attestation_for_pin`, `render_stage_output_evidence_line`, `render_workpad_short_text`, `render_workpad_json`, `render_pr_body_section_markdown`). The actual wiring into `stage.rs` (Stage Output evidence append), `workpad.rs` (body + JSON field), and `pr_lifecycle.rs` (PR Body section append) lands in #122 smoke.

**Why split here:** keeps the four wire forms reviewable in isolation, freezes the evidence-line / workpad-short-text / workpad-json / PR-body-markdown shapes for #122 to wire additively, and avoids touching the frozen Stage Output schema or the #88 8-section PR Body shape in this PR.

**Out of scope for #121:** any `stage.rs` / `workpad.rs` / `pr_lifecycle.rs` mutation, any Stage Output schema change, any PR Body Evidence section reordering, any change to Workpad State / Reason Code / Dispatch Verdict, any filesystem or GitHub interaction.

## Phase 2e Slice 1 — End-to-End Smoke (Issue #122) Addendum

**Disposition:** Issue #122 lands the acceptance smoke that composes #116..#121 end-to-end via their public fake seams. The smoke does NOT mutate `claim.rs` / `dispatch.rs` / `lane.rs`. With #122 merged, **Phase 2e Slice 1 (Cluster Skill Bundle + Attestation) is complete**: the cluster-only Cluster Skill Bundle contract, the graph-producing preflight, the claim-time pin + artifact, the read-only selected-hash mount, the single `invalid_skill_bundle` Reason Code, and the four operator-facing attestation projections are all locked.

**Why split here:** keeping #122 as a pure acceptance slice mirrors the Phase 2d #104 discipline — the production wiring (the master actually calls these substrates at dispatch time) is a separate Phase 2e Slice 2+ effort that builds on the now-frozen substrates without re-litigating any wire string.

**Out of scope for #122:** any production wiring of the substrates into `claim.rs` / `dispatch.rs` / `lane.rs`, any change to Stage Output / Workpad / PR Body schemas, any new Reason Code beyond `invalid_skill_bundle`, any GitHub or Docker interaction.

## Phase 2e Slice 2 — Dependency Block Parser and Graph Classifier (Issue #130) Addendum

**Disposition:** Issue #130 opens Phase 2e Slice 2 (Dependency-Aware Issue Scheduling) by landing the pure parser + in-memory graph classifier substrate that #131..#135 will compose. The new module `crates/master/src/dependency_graph.rs` exposes `parse_dependency_block` (returns `DependencyBlockParseOutcome::Root` / `Blockers` / `Malformed`) and `classify_dependency_graph` (returns per-issue `IssueDependencyClassification::Root` / `HasBlockers` / `InvalidLocal` / `UntrustedUpstream`), plus the closed `DependencyReasonCode` vocabulary from PRD #114 with all 10 wire strings frozen at module-load time.

**Why split here:** mirroring the Phase 2e Slice 1 discipline (`#116..#122` each landed a single self-contained substrate before the acceptance composite), #130 lands the parser/graph layer with full unit-test coverage but ZERO GitHub I/O, ZERO label mutation, and ZERO dispatch wiring. The persisted source seam (#132), label decision engine (#131), GitHub label reconciliation + Dependency Attention note (#133), dispatch preflight (#134), and reconciliation triggers + opt-in smoke (#135) all build on the now-frozen `DependencyReasonCode` strings and the `IssueDependencyClassification` shape without re-litigating either.

**Out of scope for #130:** any GitHub source seam, any label or comment write, any change to Stage Output / Workpad / PR Body schemas, any change to `dispatch.rs` (`CandidateDisposition::DependencyUnresolved` stays the defensive/fallback branch per PRD #114), any closed-blocker resolution (`open` / `completed` / `not_planned` / `duplicate` is #131+#132), any cross-repo readability check (that is #132 via the new GitHub source seam).

## Phase 2e Slice 2 — Dependency Label Decision Engine (Issue #131) Addendum

**Disposition:** Issue #131 lands the pure label-decision engine in `crates/master/src/dependency_label_decision.rs`. The new module consumes #130's `IssueDependencyClassification`, an externally-supplied `BlockerClosureState` per blocker, the `afk-slice` marker, and the issue's current label set; it emits a closed `IssueLabelDecision` plus a deterministic `Vec<LabelOperation>` covering ONLY the three master-owned labels (`ready-for-agent`, `dependency-blocked`, `dependency-attention`). The five reason codes not surfaced by the parser layer (`missing_dependency_ref`, `unreadable_dependency_ref`, `not_planned_dependency`, `ambiguous_duplicate_dependency`, `untrusted_upstream_graph`) all gain emit-sites here, and `not_afk_slice` stays a classification with no managed-label operation per PRD #114.

**Why split here:** mirroring #130's discipline, #131 keeps the engine pure (no GitHub I/O, no comment writes, no dispatch wiring). #132 will own the persisted-issue source seam + `BlockerClosureState` derivation from real GitHub state; #133 will own the GitHub-facing label reconciliation + Dependency Attention note; #134 wires the engine into dispatch preflight; #135 provides the CLI + smoke. Splitting the decision logic from the I/O layer lets the precedence/idempotency/stale-label rules be unit-tested exhaustively without any fake-GitHub seam.

**Out of scope for #131:** any GitHub fetch, any label apply, any comment write, any change to Stage Output / Workpad / PR Body schemas, any change to `dispatch.rs`. Sweeping stale managed labels off non-`afk-slice` issues is also out of scope here — `IgnoredNonAfk` produces zero ops by design.

## Phase 2e Slice 2 — Persisted Dependency Validation and Cache (Issue #132) Addendum

**Disposition:** Issue #132 lands the `IssueSource` seam (`crates/master/src/dependency_source.rs`: trait + closed-enum `IssueLifecycleState`/`IssueStateReason`/`IssueFetchError`, `PersistedIssue` shape, production `GhIssueSource` + in-file `FakeIssueSource`), the migration-v10 `dependency_resolution_cache` table, the sha256 body-hash function, the closure-state derivation `derive_blocker_closure_state`, the cache upsert/load/staleness helpers, and the validation entrypoint `validate_persisted_dependency_graph` that re-reads every issue via the source, runs #130's parser/graph + #131's label decision engine, and writes one audit row per validated issue. The cache is AUDIT-ONLY; `is_cache_row_stale` fail-closes on unparseable timestamps. Per-issue fetch errors translate to `MissingRef` / `UnreadableRef` rather than propagating as anyhow errors; the PRD's "do not roll back already-created issues" discipline is honored by writing each successful row outside a single transaction.

**Why split here:** the source seam is the load-bearing dependency for every later slice. Splitting it from the label-application layer (#133) keeps the SQLite + gh wiring testable via the fake source without requiring a real `gh` binary in CI. The duplicate-target resolution (`ClosedDuplicateResolved` / `ClosedDuplicateStillOpen`) is exercisable through the fake source but the production `GhIssueSource` always leaves `duplicate_of = None`, so DUPLICATE always falls through to `ClosedDuplicateAmbiguous` in v1 — operators see the safe / actionable attention rather than a silent resolution. Resolving the duplicate target by comment scraping is post-v1.

**Out of scope for #132:** GitHub label apply (#133); GitHub comment write (#133); dispatch preflight wiring (#134); CLI / smoke (#135); rolling back already-created issues on partial validation failure (explicit PRD non-goal); cross-repo write surfaces (PRD: not v1).

## Phase 2e Slice 2 — Label Reconciliation + Attention Note (Issue #133) Addendum

**Disposition:** Issue #133 lands the GitHub-facing label and attention-note layer. The new `crates/master/src/dependency_reconciliation.rs` exposes the `LabelApplier` + `AttentionNoteWriter` traits (with both production `gh` shells and in-file fakes), the pure `compose_attention_note` renderer, the `apply_dependency_resolution` reconciler, and the `validate_and_reconcile_after_create` post-create entrypoint. Triage/type/operator labels are NEVER mutated; only the three master-owned labels (`ready-for-agent` / `dependency-blocked` / `dependency-attention`) are touched. Normal `ready` / `blocked` transitions emit zero comments; only `attention` rows upsert exactly one `## Dependency Attention` note per issue per call, edited in place via `gh issue comment --edit-last` for idempotency.

**Why split here:** the reconciliation layer needs to be testable end-to-end via fakes (no real gh) before the dispatch preflight in #134 can rely on it. Splitting `apply_dependency_resolution` from `validate_persisted_dependency_graph` lets #134 invoke EITHER the full chain OR just the validate-cache step. The CLI summary surface is also kept here so #135 only adds the wiring.

**Out of scope for #133:** dispatch preflight wiring (#134); CLI command + opt-in OVERMIND_E2E smoke (#135); editing comments authored by other accounts (master-only); closing or locking other comments; cleaning up older attention notes that pre-date this slice (operator-driven).

## Phase 2e Slice 2 — Dependency Preflight Before Dispatch (Issue #134) Addendum

**Disposition:** Issue #134 wires #132 + #133 into the dispatcher's frontend without touching `dispatch.rs`. The new `crates/master/src/dependency_preflight.rs` exposes `OpenAfkSliceLister` (production `GhOpenAfkSliceLister` + `FakeOpenAfkSliceLister`) and the `run_dispatch_preflight` entrypoint. The preflight enumerates the repo's open `afk-slice` issues, drives the validate+reconcile chain, and returns the summary; the existing label-driven dispatcher consumes the corrected `ready-for-agent` labels with no source change. `CandidateDisposition::DependencyUnresolved` stays the defensive/fallback branch.

**Why split here:** keeping the dispatcher byte-unchanged honors the PRD's "dependency-aware scheduling stays label-driven; the dependency preflight reconciles labels before the existing dispatch candidate listing runs" rule. The preflight's input/output contract is small enough that the smoke harness in #135 can compose it end-to-end without a Phase 2e Slice 3 substrate. Per-issue label-apply / note-write failures stay tolerated inside #133's failure counter; only infra-level failures (lister down, DB unavailable, source seam down) propagate as `Err`, so the production dispatcher's caller can fail-closed and skip `dispatch-once` for the cycle.

**Out of scope for #134:** any change to `dispatch.rs` / `claim.rs` / `lane.rs` / `worker_recovery.rs`; any new SQLite migration; any CLI verb (#135); the opt-in OVERMIND_E2E smoke (#135).

## Phase 2e Slice 2 — Reconciliation Triggers + Smoke Harness (Issue #135) Closing Addendum

**Disposition:** Issue #135 closes Phase 2e Slice 2 (Dependency-Aware Ready Queue, #130..#135). It lands the in-Rust acceptance smoke `crates/master/src/dependency_smoke.rs` with six tests composing the five implementation slices via their fakes, the `reconcile_for_issue_event` and `reconcile_for_periodic_sweep` trampolines in `dependency_preflight.rs`, the `overmind reconcile-dependencies <repo>` CLI verb (the SOLE `main.rs` touch in Phase 2e Slice 2), and the OVERMIND_E2E-gated `scripts/test/slice135_e2e.sh` shell that chains `slice122_e2e`. With #135 merged, **Phase 2e Slice 2 (Dependency-Aware Ready Queue) is complete**: persisted strict `## Blocked by` parsing + graph classification, the closed `DependencyReasonCode` vocabulary, the master-owned label decision engine, the migration-v10 dependency resolution cache, the GitHub-facing label reconciliation + sanitized `## Dependency Attention` note upsert, the dispatch preflight that runs before `dispatch-once`, and the manual + event + sweep + smoke surfaces are all locked.

**Why split here:** keeping #135 as a pure closing slice mirrors the Phase 2e Slice 1 #122 discipline — the production wiring (the master actually calls `run_dispatch_preflight` ahead of every `dispatch-once` cycle, plus webhook + cron callers wire the trampolines) is a future operational task that builds on the now-frozen Slice-2 substrates without re-litigating any wire string, label name, or reason code.

**Out of scope for #135:** any change to `dispatch.rs` / `claim.rs` / `lane.rs` / `worker_recovery.rs` (the dispatcher itself stays label-driven and byte-unchanged); any new SQLite migration (schema stays at v10 from #132); resolving DUPLICATE blockers by comment scraping (post-v1); cross-repo write surfaces (PRD: not v1); production webhook + cron harness wiring (operational, post-Slice-2).
