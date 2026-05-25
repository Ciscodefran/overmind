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
    /// `.overmind/evidence/resource_limit_failure/<container_id>.json`
    /// path the lane runtime wrote, or empty when not yet persisted.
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

/// Build the `HostConfig` for a lane container.
///
/// `Some(limits)` applies the PRD §2 baseline: `cpu_quota`, `cpu_period`,
/// `memory`, `pids_limit`, and a `Tmpfs` mount keyed by `tmpfs_mount`
/// with `size=<tmpfs_size_bytes>` (Docker's tmpfs option syntax). The
/// hardened path leaves `auto_remove` UNSET (daemon default `false`) so
/// the lane runtime can perform a post-exit `inspect_container` to read
/// `OOMKilled` BEFORE explicitly removing the container; an
/// `auto_remove=true` snapshot inspected before exit always reports
/// `oom_killed=false`. `LaneContainer::run_in_ubuntu_with_limits`
/// preserves ephemerality by issuing an explicit
/// `remove_container(force=true)` after inspect.
///
/// `None` returns the byte-identical pre-#99 `HostConfig`
/// (`auto_remove=true` only), preserving AC3.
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
        // `auto_remove` deliberately UNSET so the lane runtime can
        // inspect the post-exit state for OOMKilled before removing.
        cpu_quota: Some(l.cpu_quota_us),
        cpu_period: Some(l.cpu_period_us),
        // Saturating cast from `u64` to bollard's `i64` `Memory` field.
        // PRD default 4 GiB is well below `i64::MAX`; an out-of-range
        // value pins to `i64::MAX` rather than wrapping to a negative
        // (which Docker would interpret as "unlimited" or reject).
        memory: Some(i64::try_from(l.memory_bytes).unwrap_or(i64::MAX)),
        pids_limit: Some(l.pids_max),
        tmpfs: Some(tmpfs),
        ..Default::default()
    }
}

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
/// Pure: takes the inspected state, exit code, configured limits, and
/// container id; never touches the filesystem and never touches Docker.
/// The lane runtime is responsible for writing the JSON evidence at the
/// returned `evidence_path` (or filling it in after).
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
mod tests {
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

    #[test]
    fn limit_kind_wire_strings_are_lowercase() {
        assert_eq!(LimitKind::Cpu.as_wire_str(), "cpu");
        assert_eq!(LimitKind::Memory.as_wire_str(), "memory");
        assert_eq!(LimitKind::Pids.as_wire_str(), "pids");
        assert_eq!(LimitKind::Tmpfs.as_wire_str(), "tmpfs");
    }

    #[test]
    fn limit_kind_serde_round_trips_via_wire_string() {
        let raw = serde_json::to_string(&LimitKind::Memory).unwrap();
        assert_eq!(raw, "\"memory\"");
        let back: LimitKind = serde_json::from_str(&raw).unwrap();
        assert_eq!(back, LimitKind::Memory);
    }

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

    #[test]
    fn build_host_config_none_returns_byte_identical_pre_99() {
        let h = build_host_config(None);
        assert_eq!(h.auto_remove, Some(true));
        assert!(h.cpu_quota.is_none());
        assert!(h.cpu_period.is_none());
        assert!(h.memory.is_none());
        assert!(h.pids_limit.is_none());
        assert!(h.tmpfs.is_none());
    }

    #[test]
    fn build_host_config_default_limits_yield_prd_baseline() {
        let h = build_host_config(Some(&LaneResourceLimits::default()));
        // Hardened path: auto_remove UNSET so the lane runtime can
        // inspect post-exit OOMKilled before explicit removal.
        assert!(h.auto_remove.is_none());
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
    fn build_host_config_custom_tmpfs_mount_is_honored() {
        let l = LaneResourceLimits {
            tmpfs_mount: "/work-tmp".to_string(),
            tmpfs_size_bytes: 1024,
            ..LaneResourceLimits::default()
        };
        let h = build_host_config(Some(&l));
        let tmpfs = h.tmpfs.expect("tmpfs present");
        assert_eq!(tmpfs.get("/work-tmp"), Some(&"size=1024".to_string()));
        assert!(!tmpfs.contains_key("/tmp"));
    }

    fn st(oom_killed: bool, error: &str) -> ClassifierState {
        ClassifierState {
            oom_killed,
            error: error.to_string(),
        }
    }

    #[test]
    fn classifier_oom_killed_yields_memory_evidence() {
        let limits = LaneResourceLimits::default();
        let e = classify_resource_limit_failure(&st(true, ""), 137, &limits, "c1")
            .expect("memory evidence");
        assert_eq!(e.limit_kind, LimitKind::Memory);
        assert_eq!(e.observed, "OOMKilled");
        assert_eq!(e.configured, "memory_bytes=4294967296");
        assert_eq!(e.container_id, "c1");
    }

    #[test]
    fn classifier_pids_limit_error_yields_pids_evidence() {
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
    fn classifier_enospc_yields_tmpfs_evidence() {
        let limits = LaneResourceLimits::default();
        let e =
            classify_resource_limit_failure(&st(false, "write: ENOSPC on tmpfs"), 1, &limits, "c3")
                .expect("tmpfs evidence");
        assert_eq!(e.limit_kind, LimitKind::Tmpfs);
        assert_eq!(e.configured, "tmpfs_mount=/tmp tmpfs_size_bytes=536870912");
    }

    #[test]
    fn classifier_clean_exit_yields_no_evidence() {
        let limits = LaneResourceLimits::default();
        assert!(classify_resource_limit_failure(&st(false, ""), 0, &limits, "ok").is_none());
    }

    #[test]
    fn classifier_unknown_error_yields_no_evidence() {
        let limits = LaneResourceLimits::default();
        assert!(
            classify_resource_limit_failure(&st(false, "no such image"), 127, &limits, "u")
                .is_none()
        );
    }

    #[test]
    fn classifier_oom_takes_precedence_over_other_errors() {
        let limits = LaneResourceLimits::default();
        let e = classify_resource_limit_failure(&st(true, "ENOSPC on tmpfs"), 137, &limits, "c")
            .expect("memory evidence");
        assert_eq!(e.limit_kind, LimitKind::Memory);
    }
}
