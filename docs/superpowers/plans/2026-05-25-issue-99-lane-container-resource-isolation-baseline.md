# Lane Container Resource Isolation Baseline (Issue #99)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Apply the Phase 2d PRD §2 `LaneResourceLimits` baseline (CPU, memory, pids, tmpfs) on every `LaneContainer::run_in_ubuntu` invocation, and ship the `ResourceLimitFailureEvidence` classifier so a lane container killed by its limits leaves operator-visible JSON evidence. Existing callers see no surface change; an opt-out path preserves the byte-identical pre-#99 `HostConfig` for tests and the future config slice.

**Architecture:** Add a new submodule `crates/master/src/lane_resource_isolation.rs` that owns the closed `LaneResourceLimits` shape (with `Default` matching PRD defaults), the closed `LimitKind` enum, the closed `ResourceLimitFailureEvidence` record, a pure `classify_resource_limit_failure` function, and a pure `build_host_config(limits: Option<&LaneResourceLimits>) -> HostConfig` builder. `LaneContainer::run_in_ubuntu` becomes a thin wrapper over a new `run_in_ubuntu_with_limits(stage_id, command, limits: Option<LaneResourceLimits>)` API; the no-arg form delegates with `Some(LaneResourceLimits::default())` (hardened by default — AC2 / AC1), and the explicit `None` form preserves the byte-identical pre-#99 `HostConfig { auto_remove: Some(true), .. Default::default() }` (AC3).

`build_host_config` is purely-data and unit-testable; the docker-loop path stays opt-in (`OVERMIND_DOCKER_TESTS=1`). The classifier consumes a struct-equivalent of `bollard::models::ContainerState` so its tests never hit Docker.

**Tech Stack:** Rust, `bollard 0.17` (HostConfig fields `cpu_quota`, `cpu_period`, `memory`, `pids_limit`, `tmpfs: HashMap<String,String>`, `auto_remove`), `serde_json` for evidence serialization, existing `crates/master/tests/docs.rs` docs-guard convention.

---

## File Structure

**Create:**
- `crates/master/src/lane_resource_isolation.rs` — closed types + pure builder + pure classifier + unit tests
- `crates/master/tests/lane_resource_isolation_integration.rs` — integration test wiring the classifier through a synthetic `LaneContainerOutcome` (no Docker)

**Modify:**
- `crates/master/src/lib.rs` — `pub mod lane_resource_isolation;`
- `crates/master/src/lane.rs` — `LaneContainerOutcome` gains `resource_limit_failure: Option<ResourceLimitFailureEvidence>`; `run_in_ubuntu` delegates to a new `run_in_ubuntu_with_limits(stage_id, command, limits: Option<LaneResourceLimits>)`; the `build_host_config` builder replaces the inline `HostConfig` literal; the classifier fires on the container-inspect state captured BEFORE auto-remove via a `start_container` → `inspect_container` → `wait_container` sequence (the existing `wait_container` already runs after start; we add an inspect before the wait resolves with `OOMKilled`).
- `crates/master/tests/docs.rs` — append a guard test that PRD §2 mentions `LaneResourceLimits` `build_host_config` `classify_resource_limit_failure` so the slice ↔ PRD link is anchored.

**Anchors locked here for downstream slices (#100/#101/#104 grep these):**
- `LaneResourceLimits` (struct, public)
- `LaneResourceLimits::default()` (PRD defaults: `cpu_quota_us=200_000`, `cpu_period_us=100_000`, `memory_bytes=4*1024*1024*1024`, `pids_max=1024`, `tmpfs_size_bytes=512*1024*1024`, `tmpfs_mount="/tmp"`)
- `LimitKind { Cpu, Memory, Pids, Tmpfs }` (closed enum; wire `cpu`/`memory`/`pids`/`tmpfs`)
- `ResourceLimitFailureEvidence` (struct: `kind: &'static str = "resource_limit_failure"`, `limit_kind`, `observed`, `configured`, `container_id`, `evidence_path`)
- `classify_resource_limit_failure(state: &ClassifierState, exit_code: i64, limits: &LaneResourceLimits, container_id: &str) -> Option<ResourceLimitFailureEvidence>`
- `build_host_config(limits: Option<&LaneResourceLimits>) -> bollard::models::HostConfig`
- `LaneContainer::run_in_ubuntu_with_limits(stage_id: &str, command: &str, limits: Option<LaneResourceLimits>) -> Result<LaneContainerOutcome>`
- `LaneContainerOutcome { container_id, exit_code, resource_limit_failure: Option<ResourceLimitFailureEvidence> }` (additive — existing destructure sites need an extra field or `..`)

**Important non-goals:**
- No config-file wiring (`hardening.lane_resource_limits` schema landing is a later slice; #99 ships the public API only).
- No real-OOM integration test (kept opt-in / future); #99 ships the classifier + the wired evidence path + unit tests with synthetic states.
- No new Workpad State / Reason Code / Dispatch Verdict.
- No CONTEXT.md change — the existing `**Phase 2d Ubuntu Hardening**` term already names `LaneResourceLimits` and `ResourceLimitFailureEvidence`; this slice tightens the docs-guard test in `tests/docs.rs` only.

---

### Task 1: RED — docs-guard test pinning PRD §2 → #99 module anchors

**Files:**
- Modify: `crates/master/tests/docs.rs` — append a new test

- [ ] **Step 1: Append the guard test**

Append at the END of `crates/master/tests/docs.rs`:

```rust
#[test]
fn phase_2d_prd_section_2_names_99_module_symbols() {
    // (#99) The Phase 2d PRD §2 names the closed contract shapes that
    // the #99 implementation slice must export. This guard pins the
    // module-symbol cross-reference so a future doc edit does not
    // silently rename a public symbol.
    let s = std::fs::read_to_string(
        "../../docs/superpowers/specs/2026-05-25-phase-2d-ubuntu-hardening.md",
    )
    .expect("Phase 2d PRD must be readable");
    // The §2 block — from heading to next "## §" heading.
    let start = s
        .find("## §2 Lane Resource Isolation Baseline")
        .expect("PRD §2 heading must exist");
    let rest = &s[start..];
    let end_offset = rest[1..]
        .find("\n## §")
        .map(|i| i + 1)
        .unwrap_or(rest.len());
    let section = &rest[..end_offset];
    for anchor in [
        "LaneResourceLimits",
        "ResourceLimitFailureEvidence",
        "LimitKind",
        "cpu_quota_us",
        "cpu_period_us",
        "memory_bytes",
        "pids_max",
        "tmpfs_size_bytes",
        "tmpfs_mount",
    ] {
        assert!(
            section.contains(anchor),
            "PRD §2 must name {anchor:?}; section:\n{section}"
        );
    }
}
```

- [ ] **Step 2: Run to verify it PASSES already**

Run: `cargo test -p overmind --test docs phase_2d_prd_section_2_names_99_module_symbols 2>&1 | tail -5`

Expected: PASS (the #98 PRD already contains these names).

- [ ] **Step 3: Commit**

```bash
git add crates/master/tests/docs.rs
git commit -m "Issue 99: docs — guard PRD §2 names #99 module symbols"
```

---

### Task 2: RED — `LaneResourceLimits` shape + `Default` impl

**Files:**
- Create: `crates/master/src/lane_resource_isolation.rs`
- Modify: `crates/master/src/lib.rs` — `pub mod lane_resource_isolation;`

- [ ] **Step 1: Add the module skeleton with the failing unit tests**

Create `crates/master/src/lane_resource_isolation.rs`:

```rust
//! Phase 2d (#99) lane container resource isolation baseline.
//!
//! PRD: `docs/superpowers/specs/2026-05-25-phase-2d-ubuntu-hardening.md` §2
//! ADR: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md` D2

use bollard::models::HostConfig;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Closed CPU/memory/pids/tmpfs baseline applied at
/// `LaneContainer::run_in_ubuntu` create time.
///
/// Defaults reflect PRD §2 (2 CPUs, 4 GiB, 1024 pids, 512 MiB tmpfs at
/// `/tmp`). Operators MAY raise these via a later config slice; #99
/// ships the closed shape + the defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaneResourceLimits {
    pub cpu_quota_us: i64,
    pub cpu_period_us: i64,
    pub memory_bytes: u64,
    pub pids_max: i64,
    pub tmpfs_size_bytes: u64,
    pub tmpfs_mount: String,
}

impl Default for LaneResourceLimits {
    fn default() -> Self {
        Self {
            cpu_quota_us: 200_000,
            cpu_period_us: 100_000,
            memory_bytes: 4 * 1024 * 1024 * 1024,
            pids_max: 1024,
            tmpfs_size_bytes: 512 * 1024 * 1024,
            tmpfs_mount: "/tmp".to_string(),
        }
    }
}

#[cfg(test)]
mod limits_tests {
    use super::*;

    #[test]
    fn default_matches_prd_defaults() {
        let d = LaneResourceLimits::default();
        assert_eq!(d.cpu_quota_us, 200_000);
        assert_eq!(d.cpu_period_us, 100_000);
        assert_eq!(d.memory_bytes, 4 * 1024 * 1024 * 1024);
        assert_eq!(d.pids_max, 1024);
        assert_eq!(d.tmpfs_size_bytes, 512 * 1024 * 1024);
        assert_eq!(d.tmpfs_mount, "/tmp");
    }
}
```

Add to `crates/master/src/lib.rs` (at the end of the module list):

```rust
pub mod lane_resource_isolation;
```

- [ ] **Step 2: Run unit tests to verify GREEN**

Run: `cargo test -p overmind --lib lane_resource_isolation 2>&1 | tail -8`

Expected: 1 passed.

- [ ] **Step 3: Commit**

```bash
git add crates/master/src/lane_resource_isolation.rs crates/master/src/lib.rs
git commit -m "Issue 99: lane_resource_isolation — LaneResourceLimits + PRD defaults"
```

---

### Task 3: `LimitKind` closed enum + wire strings

**Files:**
- Modify: `crates/master/src/lane_resource_isolation.rs`

- [ ] **Step 1: Append the enum + failing test**

Append AFTER the `limits_tests` module:

```rust
/// Closed enum mapping a resource-limit failure to its kind.
/// Wire strings are the lowercase variant names (operator-visible).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LimitKind {
    Cpu,
    Memory,
    Pids,
    Tmpfs,
}

impl LimitKind {
    pub fn as_wire_str(self) -> &'static str {
        match self {
            LimitKind::Cpu => "cpu",
            LimitKind::Memory => "memory",
            LimitKind::Pids => "pids",
            LimitKind::Tmpfs => "tmpfs",
        }
    }
}

#[cfg(test)]
mod limit_kind_tests {
    use super::*;

    #[test]
    fn wire_strings_are_lowercase_variants() {
        assert_eq!(LimitKind::Cpu.as_wire_str(), "cpu");
        assert_eq!(LimitKind::Memory.as_wire_str(), "memory");
        assert_eq!(LimitKind::Pids.as_wire_str(), "pids");
        assert_eq!(LimitKind::Tmpfs.as_wire_str(), "tmpfs");
    }

    #[test]
    fn serde_round_trips_via_wire_string() {
        let raw = serde_json::to_string(&LimitKind::Memory).unwrap();
        assert_eq!(raw, "\"memory\"");
        let back: LimitKind = serde_json::from_str(&raw).unwrap();
        assert_eq!(back, LimitKind::Memory);
    }
}
```

- [ ] **Step 2: Run + commit**

```bash
cargo test -p overmind --lib lane_resource_isolation 2>&1 | tail -8
git add crates/master/src/lane_resource_isolation.rs
git commit -m "Issue 99: lane_resource_isolation — LimitKind closed enum + wire strings"
```

Expected: 3 passed.

---

### Task 4: `ResourceLimitFailureEvidence` struct

**Files:**
- Modify: `crates/master/src/lane_resource_isolation.rs`

- [ ] **Step 1: Append the struct + failing test**

Append AFTER the `limit_kind_tests` module:

```rust
/// Closed evidence record for a lane container killed by one of the
/// PRD §2 resource limits. Serialized to a JSON file at
/// `evidence_path` and surfaced as a Workpad bullet (the Workpad
/// rendering is owned by the lane runtime; #99 only emits the data).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceLimitFailureEvidence {
    /// Closed wire-string discriminator; always `"resource_limit_failure"`.
    pub kind: &'static str,
    pub limit_kind: LimitKind,
    /// Free-text observation (e.g. `"OOMKilled"`, `"pids exhausted"`,
    /// `"ENOSPC on tmpfs"`). Bounded by the classifier.
    pub observed: String,
    /// Serialized configured limit (e.g. `"memory_bytes=4294967296"`).
    pub configured: String,
    pub container_id: String,
    /// `.overmind/evidence/resource_limit_failure/<run_id>.json` path
    /// the lane runtime wrote, or empty when not yet persisted.
    pub evidence_path: String,
}

pub const RESOURCE_LIMIT_FAILURE_KIND: &str = "resource_limit_failure";

impl ResourceLimitFailureEvidence {
    pub fn new(
        limit_kind: LimitKind,
        observed: impl Into<String>,
        configured: impl Into<String>,
        container_id: impl Into<String>,
        evidence_path: impl Into<String>,
    ) -> Self {
        Self {
            kind: RESOURCE_LIMIT_FAILURE_KIND,
            limit_kind,
            observed: observed.into(),
            configured: configured.into(),
            container_id: container_id.into(),
            evidence_path: evidence_path.into(),
        }
    }
}

#[cfg(test)]
mod evidence_tests {
    use super::*;

    #[test]
    fn evidence_kind_is_resource_limit_failure() {
        let e = ResourceLimitFailureEvidence::new(
            LimitKind::Memory,
            "OOMKilled",
            "memory_bytes=4294967296",
            "abc123",
            ".overmind/evidence/resource_limit_failure/r1.json",
        );
        assert_eq!(e.kind, "resource_limit_failure");
        assert_eq!(e.kind, RESOURCE_LIMIT_FAILURE_KIND);
    }

    #[test]
    fn evidence_serializes_with_lowercase_limit_kind() {
        let e = ResourceLimitFailureEvidence::new(
            LimitKind::Pids,
            "pids exhausted",
            "pids_max=1024",
            "cid",
            "p.json",
        );
        let j: serde_json::Value = serde_json::to_value(&e).unwrap();
        assert_eq!(j["kind"], "resource_limit_failure");
        assert_eq!(j["limit_kind"], "pids");
        assert_eq!(j["container_id"], "cid");
    }
}
```

- [ ] **Step 2: Run + commit**

```bash
cargo test -p overmind --lib lane_resource_isolation 2>&1 | tail -8
git add crates/master/src/lane_resource_isolation.rs
git commit -m "Issue 99: lane_resource_isolation — ResourceLimitFailureEvidence record"
```

Expected: 5 passed.

---

### Task 5: Pure `build_host_config` builder

**Files:**
- Modify: `crates/master/src/lane_resource_isolation.rs`

- [ ] **Step 1: Append the builder + failing tests**

Append AFTER the `evidence_tests` module:

```rust
/// Build the `HostConfig` for a lane container.
///
/// `Some(limits)` applies the PRD §2 baseline: `cpu_quota`, `cpu_period`,
/// `memory`, `pids_limit`, and a `Tmpfs` mount keyed by `tmpfs_mount`
/// with `size=<tmpfs_size_bytes>` (Docker's tmpfs option syntax).
/// `auto_remove` is always `true` (preserving #47's ephemeral-container
/// behavior).
///
/// `None` returns the byte-identical pre-#99 `HostConfig` (auto_remove
/// only), preserving AC3.
pub fn build_host_config(limits: Option<&LaneResourceLimits>) -> HostConfig {
    let Some(l) = limits else {
        return HostConfig {
            auto_remove: Some(true),
            ..Default::default()
        };
    };
    let mut tmpfs = HashMap::new();
    tmpfs.insert(
        l.tmpfs_mount.clone(),
        format!("size={}", l.tmpfs_size_bytes),
    );
    HostConfig {
        auto_remove: Some(true),
        cpu_quota: Some(l.cpu_quota_us),
        cpu_period: Some(l.cpu_period_us),
        // bollard `memory` is i64 — cast safely from u64 (PRD default
        // 4 GiB << i64::MAX).
        memory: Some(l.memory_bytes as i64),
        pids_limit: Some(l.pids_max),
        tmpfs: Some(tmpfs),
        ..Default::default()
    }
}

#[cfg(test)]
mod build_host_config_tests {
    use super::*;

    #[test]
    fn none_returns_byte_identical_pre_99_host_config() {
        let h = build_host_config(None);
        assert_eq!(h.auto_remove, Some(true));
        assert!(h.cpu_quota.is_none());
        assert!(h.cpu_period.is_none());
        assert!(h.memory.is_none());
        assert!(h.pids_limit.is_none());
        assert!(h.tmpfs.is_none());
    }

    #[test]
    fn default_limits_yield_prd_baseline() {
        let h = build_host_config(Some(&LaneResourceLimits::default()));
        assert_eq!(h.auto_remove, Some(true));
        assert_eq!(h.cpu_quota, Some(200_000));
        assert_eq!(h.cpu_period, Some(100_000));
        assert_eq!(h.memory, Some(4 * 1024 * 1024 * 1024_i64));
        assert_eq!(h.pids_limit, Some(1024));
        let tmpfs = h.tmpfs.expect("tmpfs present");
        assert_eq!(
            tmpfs.get("/tmp"),
            Some(&format!("size={}", 512 * 1024 * 1024_u64))
        );
    }

    #[test]
    fn custom_tmpfs_mount_is_honored() {
        let mut l = LaneResourceLimits::default();
        l.tmpfs_mount = "/work-tmp".to_string();
        l.tmpfs_size_bytes = 1024;
        let h = build_host_config(Some(&l));
        let tmpfs = h.tmpfs.expect("tmpfs present");
        assert_eq!(tmpfs.get("/work-tmp"), Some(&"size=1024".to_string()));
        assert!(tmpfs.get("/tmp").is_none());
    }
}
```

- [ ] **Step 2: Run + commit**

```bash
cargo test -p overmind --lib lane_resource_isolation 2>&1 | tail -10
git add crates/master/src/lane_resource_isolation.rs
git commit -m "Issue 99: lane_resource_isolation — build_host_config (PRD baseline + None fallback)"
```

Expected: 8 passed.

---

### Task 6: Pure `classify_resource_limit_failure`

**Files:**
- Modify: `crates/master/src/lane_resource_isolation.rs`

The classifier consumes a small struct mirroring the fields of
`bollard::models::ContainerState` it cares about. This keeps the
classifier pure and Docker-free in tests.

- [ ] **Step 1: Append the classifier + failing tests**

Append AFTER the `build_host_config_tests` module:

```rust
/// The slice of `bollard::models::ContainerState` the classifier needs.
/// The lane runtime builds it from a post-exit `inspect_container`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassifierState {
    pub oom_killed: bool,
    /// Free-text error from `ContainerState.Error` (e.g. `"OCI runtime
    /// create failed: pids limit reached"`, or the container stderr's
    /// final ENOSPC line).
    pub error: String,
}

/// Map a post-exit container state to a `ResourceLimitFailureEvidence`
/// if the exit was caused by one of the PRD §2 limits.
///
/// Pure: takes the inspected state + exit code + the configured limits
/// + the container id; never touches the filesystem and never touches
/// Docker. The lane runtime is responsible for writing the JSON
/// evidence at the returned `evidence_path` (or filling it in after).
pub fn classify_resource_limit_failure(
    state: &ClassifierState,
    exit_code: i64,
    limits: &LaneResourceLimits,
    container_id: &str,
) -> Option<ResourceLimitFailureEvidence> {
    if state.oom_killed {
        return Some(ResourceLimitFailureEvidence::new(
            LimitKind::Memory,
            "OOMKilled",
            format!("memory_bytes={}", limits.memory_bytes),
            container_id,
            String::new(),
        ));
    }
    let err = state.error.to_ascii_lowercase();
    if err.contains("pids limit") || err.contains("resource temporarily unavailable") {
        return Some(ResourceLimitFailureEvidence::new(
            LimitKind::Pids,
            state.error.clone(),
            format!("pids_max={}", limits.pids_max),
            container_id,
            String::new(),
        ));
    }
    if err.contains("enospc") || err.contains("no space left") {
        return Some(ResourceLimitFailureEvidence::new(
            LimitKind::Tmpfs,
            state.error.clone(),
            format!(
                "tmpfs_mount={} tmpfs_size_bytes={}",
                limits.tmpfs_mount, limits.tmpfs_size_bytes
            ),
            container_id,
            String::new(),
        ));
    }
    // CPU starvation does NOT auto-kill; #99 does not invent a
    // heuristic. CPU evidence is reserved for a later slice that
    // observes cpu_acct/cgroupv2 stats. The variant exists for
    // forward-compatibility.
    let _ = exit_code;
    let _ = LimitKind::Cpu;
    None
}

#[cfg(test)]
mod classifier_tests {
    use super::*;

    fn st(oom_killed: bool, error: &str) -> ClassifierState {
        ClassifierState {
            oom_killed,
            error: error.to_string(),
        }
    }

    #[test]
    fn oom_killed_yields_memory_evidence() {
        let limits = LaneResourceLimits::default();
        let e = classify_resource_limit_failure(&st(true, ""), 137, &limits, "c1")
            .expect("memory evidence");
        assert_eq!(e.limit_kind, LimitKind::Memory);
        assert_eq!(e.observed, "OOMKilled");
        assert_eq!(e.configured, "memory_bytes=4294967296");
        assert_eq!(e.container_id, "c1");
    }

    #[test]
    fn pids_limit_error_yields_pids_evidence() {
        let limits = LaneResourceLimits::default();
        let e = classify_resource_limit_failure(
            &st(false, "OCI runtime create failed: pids limit reached"),
            1,
            &limits,
            "c2",
        )
        .expect("pids evidence");
        assert_eq!(e.limit_kind, LimitKind::Pids);
        assert_eq!(e.configured, "pids_max=1024");
    }

    #[test]
    fn enospc_yields_tmpfs_evidence() {
        let limits = LaneResourceLimits::default();
        let e = classify_resource_limit_failure(
            &st(false, "write: ENOSPC on tmpfs"),
            1,
            &limits,
            "c3",
        )
        .expect("tmpfs evidence");
        assert_eq!(e.limit_kind, LimitKind::Tmpfs);
        assert_eq!(e.configured, "tmpfs_mount=/tmp tmpfs_size_bytes=536870912");
    }

    #[test]
    fn clean_exit_yields_no_evidence() {
        let limits = LaneResourceLimits::default();
        assert!(classify_resource_limit_failure(&st(false, ""), 0, &limits, "ok").is_none());
    }

    #[test]
    fn unknown_error_yields_no_evidence() {
        let limits = LaneResourceLimits::default();
        assert!(classify_resource_limit_failure(
            &st(false, "no such image"),
            127,
            &limits,
            "u"
        )
        .is_none());
    }

    #[test]
    fn oom_takes_precedence_over_other_errors() {
        let limits = LaneResourceLimits::default();
        let e = classify_resource_limit_failure(
            &st(true, "ENOSPC on tmpfs"),
            137,
            &limits,
            "c",
        )
        .expect("memory evidence");
        assert_eq!(e.limit_kind, LimitKind::Memory);
    }
}
```

- [ ] **Step 2: Run + commit**

```bash
cargo test -p overmind --lib lane_resource_isolation 2>&1 | tail -10
git add crates/master/src/lane_resource_isolation.rs
git commit -m "Issue 99: lane_resource_isolation — classify_resource_limit_failure (mem/pids/tmpfs)"
```

Expected: 14 passed.

---

### Task 7: Wire `LaneContainer` to apply limits + classify failure

**Files:**
- Modify: `crates/master/src/lane.rs`

- [ ] **Step 1: Add the new types to `LaneContainerOutcome` and a new method**

Read `crates/master/src/lane.rs` around the existing `LaneContainerOutcome` (line 432-436) and `run_in_ubuntu` (line 486-529). Replace:

`old_string`:
```rust
/// The outcome of one container run: the id (persisted as the durable
/// `container_id`) + the exit code.
#[derive(Debug, Clone)]
pub struct LaneContainerOutcome {
    pub container_id: String,
    pub exit_code: i64,
}
```

`new_string`:
```rust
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
```

- [ ] **Step 2: Replace `run_in_ubuntu` body to delegate to a new `run_in_ubuntu_with_limits`**

In `crates/master/src/lane.rs`, replace the existing `run_in_ubuntu` body (lines 486-529 area). Use Edit:

`old_string` (the entire existing method, byte-for-byte):
```rust
    pub async fn run_in_ubuntu(
        &self,
        _stage_id: &str,
        command: &str,
    ) -> Result<LaneContainerOutcome> {
        self.ensure_image().await?;
        let config = Config::<String> {
            image: Some(LANE_IMAGE.to_string()),
            cmd: Some(vec![
                "sh".to_string(),
                "-c".to_string(),
                command.to_string(),
            ]),
            host_config: Some(HostConfig {
                auto_remove: Some(true),
                ..Default::default()
            }),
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
        Ok(LaneContainerOutcome {
            container_id,
            exit_code: msg.status_code,
        })
    }
```

`new_string`:
```rust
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
    /// in the CURRENT working directory's `.overmind/` tree (the lane
    /// worktree owns the cwd).
    pub async fn run_in_ubuntu_with_limits(
        &self,
        _stage_id: &str,
        command: &str,
        limits: Option<crate::lane_resource_isolation::LaneResourceLimits>,
    ) -> Result<LaneContainerOutcome> {
        self.ensure_image().await?;
        let host_config =
            crate::lane_resource_isolation::build_host_config(limits.as_ref());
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
        // Inspect BEFORE the wait resolves so `auto_remove=true` does
        // not race the inspect.
        let inspect = self
            .client
            .inspect_container(&container_id, None::<bollard::container::InspectContainerOptions>)
            .await
            .ok();
        let msg = wait_stream
            .next()
            .await
            .context("wait_container stream closed before a result")?
            .context("waiting for lane container exit")?;
        let resource_limit_failure = match (limits.as_ref(), inspect.as_ref()) {
            (Some(l), Some(c)) => {
                let state = c.state.as_ref();
                let oom_killed = state
                    .and_then(|s| s.oom_killed)
                    .unwrap_or(false);
                let error = state
                    .and_then(|s| s.error.clone())
                    .unwrap_or_default();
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
                    let dir = std::path::PathBuf::from(
                        ".overmind/evidence/resource_limit_failure",
                    );
                    let _ = std::fs::create_dir_all(&dir);
                    let path = dir.join(format!("{}.json", container_id));
                    let body = serde_json::to_string_pretty(&*ev).unwrap_or_default();
                    let _ = std::fs::write(&path, &body);
                    ev.evidence_path = path.to_string_lossy().into_owned();
                }
                e
            }
            _ => None,
        };
        Ok(LaneContainerOutcome {
            container_id,
            exit_code: msg.status_code,
            resource_limit_failure,
        })
    }
```

- [ ] **Step 3: Update the existing lane_tests `LaneContainerOutcome` destructure if any**

Run: `grep -n "LaneContainerOutcome\s*{" crates/master/src/lane.rs crates/master/src/plan_gate.rs crates/master/tests/`

If any callers destructure `LaneContainerOutcome { container_id, exit_code }`, add `, ..` (rest-pattern) or update them to include `resource_limit_failure`.

The lane_tests assertion is `assert_eq!(outcome.exit_code, 0)` — field access, unaffected.

- [ ] **Step 4: Run the workspace build + tests**

```bash
cargo build -p overmind 2>&1 | tail -15
cargo test -p overmind --lib 2>&1 | tail -10
```

Expected: build succeeds; no test regressions.

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/lane.rs
git commit -m "Issue 99: lane.rs — hardened-by-default run_in_ubuntu + run_in_ubuntu_with_limits + classify"
```

---

### Task 8: Integration test — wire the classifier through `LaneContainerOutcome`

**Files:**
- Create: `crates/master/tests/lane_resource_isolation_integration.rs`

- [ ] **Step 1: Write the integration test**

Create `crates/master/tests/lane_resource_isolation_integration.rs`:

```rust
//! Phase 2d (#99) integration test wiring the resource-isolation
//! classifier through a synthetic outcome. Does NOT spawn Docker —
//! the contract is asserted purely on the public lane_resource_isolation
//! API and the `LaneContainerOutcome` shape.

use overmind::lane_resource_isolation::{
    build_host_config, classify_resource_limit_failure, ClassifierState,
    LaneResourceLimits, LimitKind, RESOURCE_LIMIT_FAILURE_KIND,
};

#[test]
fn build_host_config_default_limits_carries_prd_baseline() {
    let h = build_host_config(Some(&LaneResourceLimits::default()));
    assert_eq!(h.cpu_quota, Some(200_000));
    assert_eq!(h.cpu_period, Some(100_000));
    assert_eq!(h.memory, Some(4 * 1024 * 1024 * 1024_i64));
    assert_eq!(h.pids_limit, Some(1024));
    let tmpfs = h.tmpfs.expect("tmpfs present");
    assert_eq!(
        tmpfs.get("/tmp"),
        Some(&format!("size={}", 512 * 1024 * 1024_u64))
    );
}

#[test]
fn build_host_config_none_is_byte_identical_pre_99() {
    let h = build_host_config(None);
    assert_eq!(h.auto_remove, Some(true));
    assert!(h.cpu_quota.is_none());
    assert!(h.memory.is_none());
    assert!(h.pids_limit.is_none());
    assert!(h.tmpfs.is_none());
}

#[test]
fn classifier_picks_memory_then_pids_then_tmpfs() {
    let limits = LaneResourceLimits::default();
    let oom = classify_resource_limit_failure(
        &ClassifierState {
            oom_killed: true,
            error: String::new(),
        },
        137,
        &limits,
        "c-oom",
    )
    .expect("memory evidence");
    assert_eq!(oom.limit_kind, LimitKind::Memory);
    assert_eq!(oom.kind, RESOURCE_LIMIT_FAILURE_KIND);

    let pids = classify_resource_limit_failure(
        &ClassifierState {
            oom_killed: false,
            error: "OCI runtime: pids limit reached".to_string(),
        },
        1,
        &limits,
        "c-pids",
    )
    .expect("pids evidence");
    assert_eq!(pids.limit_kind, LimitKind::Pids);

    let tmpfs = classify_resource_limit_failure(
        &ClassifierState {
            oom_killed: false,
            error: "write: ENOSPC on tmpfs".to_string(),
        },
        1,
        &limits,
        "c-tmpfs",
    )
    .expect("tmpfs evidence");
    assert_eq!(tmpfs.limit_kind, LimitKind::Tmpfs);
    assert!(tmpfs
        .configured
        .contains("tmpfs_size_bytes=536870912"));
}

#[test]
fn classifier_returns_none_on_clean_exit() {
    let limits = LaneResourceLimits::default();
    assert!(classify_resource_limit_failure(
        &ClassifierState {
            oom_killed: false,
            error: String::new()
        },
        0,
        &limits,
        "ok"
    )
    .is_none());
}
```

- [ ] **Step 2: Run + commit**

```bash
cargo test -p overmind --test lane_resource_isolation_integration 2>&1 | tail -10
git add crates/master/tests/lane_resource_isolation_integration.rs
git commit -m "Issue 99: integration test — wire classifier + HostConfig builder"
```

Expected: 4 passed.

---

### Task 9: Full workspace test + final integration

- [ ] **Step 1: Run workspace tests**

Run: `cargo test --workspace --no-fail-fast 2>&1 | tail -8`

Expected: baseline 960 → 960 + (1 docs guard from Task 1) + (~13 lane_resource_isolation unit tests) + (4 integration tests) = roughly 978 passed, 0 failed, 1 ignored. The exact count matters less than: no test regresses and no production code path other than `LaneContainer` changes.

- [ ] **Step 2: Run clippy + format**

```bash
cargo clippy -p overmind --all-targets -- -D warnings 2>&1 | tail -10
cargo fmt --all -- --check 2>&1 | tail -5
```

Expected: no clippy warnings, no fmt diffs (run `cargo fmt --all` to auto-fix if necessary).

- [ ] **Step 3: Sanity-check the diff**

```bash
git diff --stat origin/main..HEAD
```

Expected: changes ONLY in `crates/master/src/lane.rs`, `crates/master/src/lib.rs`, the new `lane_resource_isolation.rs`, the new integration test, and the docs.rs guard.

- [ ] **Step 4: No-op commit if anything was deferred (otherwise skip)**

`git status` should be clean.

---

## Self-Review

**1. Spec coverage:**

| #99 AC                                                                                | Plan task                                          |
| ------------------------------------------------------------------------------------- | -------------------------------------------------- |
| AC1 Lane container startup applies CPU/memory/pids/tmpfs                              | Tasks 2-5 (`LaneResourceLimits` + `build_host_config`), Task 7 (`run_in_ubuntu` defaults to applied) |
| AC2 Resource-limit failures classified/surfaced with operator-visible evidence         | Tasks 3-4-6 (`LimitKind` + `ResourceLimitFailureEvidence` + classifier), Task 7 (wire + persist) |
| AC3 Existing lane behavior unchanged when hardening disabled/unavailable                | Task 5 (`build_host_config(None)` byte-identical), Task 7 (`run_in_ubuntu_with_limits(None)` path) |
| AC4 Unit/integration tests cover generated container options + failure evidence path   | Tasks 2-6 unit tests, Task 8 integration test     |
| AC5 Documentation names Ubuntu-only assumptions, avoids macOS expansion                 | Task 1 (PRD §2 grep guard; the PRD already locks Ubuntu-only per #98) |

**2. Placeholder scan:** no TBDs, no "implement later"; every code block is complete.

**3. Type consistency:** the closed names are identical across all references — `LaneResourceLimits`, `LimitKind` (`Cpu`/`Memory`/`Pids`/`Tmpfs`), `ResourceLimitFailureEvidence`, `RESOURCE_LIMIT_FAILURE_KIND`, `ClassifierState`, `build_host_config`, `classify_resource_limit_failure`, `run_in_ubuntu_with_limits`. The `LaneContainerOutcome` field name `resource_limit_failure` matches across the lane.rs change + the integration test.

**4. Bollard-shape verification:** `HostConfig` fields used (`cpu_quota: i64`, `cpu_period: i64`, `memory: i64`, `pids_limit: i64`, `tmpfs: HashMap<String,String>`, `auto_remove: bool`) all exist on bollard 0.17 (verified by reading the stub at `~/.cargo/registry/src/.../bollard-stubs-1.45.0-rc.26.0.1/src/models.rs`). The `ContainerState.oom_killed: Option<bool>` and `ContainerState.error: Option<String>` are used via `inspect_container`.
