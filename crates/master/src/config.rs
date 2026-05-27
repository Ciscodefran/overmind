//! Master configuration loader — PRD §15.1 (Phase 1 subset).
//!
//! Only the `master` and `workers` sections are recognized in Phase 1.
//! See `docs/superpowers/specs/2026-05-13-phase-1-slice-3-yaml-config.md`.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};

/// Compile-time default path used by the `--config` CLI flag and shown in
/// `--help`.
pub const DEFAULT_CONFIG_PATH: &str = "/etc/overmind/config.yaml";

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MasterConfig {
    pub master: MasterSection,
    pub workers: Vec<WorkerEntry>,
    #[serde(default)]
    pub accounts: Vec<AccountEntry>,
    #[serde(default)]
    pub token_cooldown: TokenCooldownConfig,
    #[serde(default)]
    pub retry_policy: RetryPolicy,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MasterSection {
    pub bind_addr: String,
    pub rabbitmq_url: String,
    pub database_url: String,
    /// host:port of the Docker registry workers should pull from. As of
    /// Slice 6 this is the master's private-network reachable host:port
    /// (e.g. `master.tailnet:5000`). The single-host default
    /// `localhost:5000` keeps the install.sh smoke flow working on a
    /// freshly installed master. Empty/whitespace rejected by `validate()`.
    pub docker_registry: String,
    pub nfs_export: String,

    /// Slice 5: master's NFS host as workers should mount it. Optional
    /// at the schema level so existing pre-Slice-5 configs continue to
    /// load for commands that don't need it (`status`, plain
    /// `submit-test-job`). Commands that DO need it (`bootstrap-worker`,
    /// any future NFS-aware path) are responsible for failing with a
    /// clear error when this is `None` or whitespace-only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nfs_host: Option<String>,

    /// Slice 7: heartbeat cadence + stale-detection knobs.
    ///
    /// All three fields are individually `serde(default)`, so a partial
    /// subsection (e.g. `heartbeat: { interval_seconds: 7 }`) merges
    /// against the defaults `(10, 30, 5)`. The whole subsection is
    /// `Option`, so pre-Slice-7 configs continue to load.
    ///
    /// `validate()` enforces:
    ///   - 0 < interval_seconds <= stale_threshold_seconds
    ///   - 0 < reaper_interval_seconds <= stale_threshold_seconds
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heartbeat: Option<HeartbeatConfig>,

    /// Phase 2f (#149): Reconciler Loop cadence and trigger-secret env binding.
    ///
    /// Whole subsection is `Option`, so existing configs continue to load.
    /// `validate()` enforces `interval_seconds > 0`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reconciler: Option<ReconcilerConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerEntry {
    pub id: String,
    pub host: String,
    pub ssh_user: String,
    pub os: WorkerOs,
    pub max_lanes: u32,
    pub enabled: bool,
}

/// Phase 2b (#59) operator-owned account inventory entry. Derive mirrors
/// `WorkerEntry`. `account_id` is an internal stable slug NEVER rendered
/// to GitHub; `alias`/`group` are sanitized display snapshots;
/// `credential_ref` is a *reference* (env:NAME / file:/path / token-name),
/// never an inline secret. Validated by `validate()` via `accounts::`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AccountEntry {
    pub account_id: String,
    pub alias: String,
    pub group: String,
    pub provider: String,
    pub credential_ref: String,
    pub enabled: bool,
    pub weight: u32,
    #[serde(default = "default_max_concurrent_leases")]
    pub max_concurrent_leases: u32,
}

fn default_max_concurrent_leases() -> u32 {
    1
}

/// Phase 2b (#60) operator-owned token-exhaustion cooldown policy.
/// All fields are `serde(default)` so a config without this section
/// uses the built-in 2h / 1min / 24h defaults. Validated by `validate()`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TokenCooldownConfig {
    #[serde(default = "default_cooldown_seconds")]
    pub default_cooldown_seconds: u64,
    #[serde(default = "default_min_cooldown_seconds")]
    pub min_cooldown_seconds: u64,
    #[serde(default = "default_max_cooldown_seconds")]
    pub max_cooldown_seconds: u64,
}

impl Default for TokenCooldownConfig {
    fn default() -> Self {
        Self {
            default_cooldown_seconds: 7200,
            min_cooldown_seconds: 60,
            max_cooldown_seconds: 86400,
        }
    }
}

fn default_cooldown_seconds() -> u64 {
    7200
}
fn default_min_cooldown_seconds() -> u64 {
    60
}
fn default_max_cooldown_seconds() -> u64 {
    86400
}

/// Phase 2b (#63) operator-owned Execute-handoff retry caps. All fields
/// are `serde(default)` so a config without this section uses the
/// built-in caps (3 stage attempts / 6 job attempts). Validated by
/// `validate()`. Mirrors `TokenCooldownConfig` (optional, defaulted —
/// existing configs byte-compatibly still parse).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RetryPolicy {
    #[serde(default = "default_stage_max_attempts")]
    pub stage_max_attempts: u32,
    #[serde(default = "default_job_max_attempts")]
    pub job_max_attempts: u32,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            stage_max_attempts: default_stage_max_attempts(),
            job_max_attempts: default_job_max_attempts(),
        }
    }
}

fn default_stage_max_attempts() -> u32 {
    3
}
fn default_job_max_attempts() -> u32 {
    6
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkerOs {
    Ubuntu,
    Macos,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HeartbeatConfig {
    #[serde(default = "default_interval_seconds")]
    pub interval_seconds: u64,
    #[serde(default = "default_stale_threshold_seconds")]
    pub stale_threshold_seconds: u64,
    #[serde(default = "default_reaper_interval_seconds")]
    pub reaper_interval_seconds: u64,
}

impl Default for HeartbeatConfig {
    fn default() -> Self {
        Self {
            interval_seconds: default_interval_seconds(),
            stale_threshold_seconds: default_stale_threshold_seconds(),
            reaper_interval_seconds: default_reaper_interval_seconds(),
        }
    }
}

fn default_interval_seconds() -> u64 {
    10
}
fn default_stale_threshold_seconds() -> u64 {
    30
}
fn default_reaper_interval_seconds() -> u64 {
    5
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReconcilerConfig {
    #[serde(default = "default_reconciler_interval_seconds")]
    pub interval_seconds: u64,
    #[serde(default = "default_trigger_secret_env")]
    pub trigger_secret_env: String,
    /// Phase 2f (#149) Task 8: filesystem path to the operator's repo
    /// checkout that the daemon-side reconciler pass should dispatch
    /// against. `Option` because the existing `overmind master` daemon
    /// has historically known nothing about a repo path — when `None`,
    /// the periodic timer + trigger endpoint are still spawned (wakes
    /// are coalesced and audit-recorded) but the pass itself is a
    /// no-op. When `Some`, the daemon constructs the real GitHub-backed
    /// seams (workpad, ready-candidate source, bounded PR lookup) and
    /// drives `dispatch_once_reconciled` against them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_path: Option<PathBuf>,
}

impl Default for ReconcilerConfig {
    fn default() -> Self {
        Self {
            interval_seconds: default_reconciler_interval_seconds(),
            trigger_secret_env: default_trigger_secret_env(),
            repo_path: None,
        }
    }
}

fn default_reconciler_interval_seconds() -> u64 {
    60
}
fn default_trigger_secret_env() -> String {
    "OVERMIND_TRIGGER_SECRET".to_string()
}

#[derive(Debug)]
pub enum ConfigError {
    Io(std::io::Error, PathBuf),
    Parse(serde_yml::Error, PathBuf),
    Validate(String, PathBuf),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Io(e, p) => {
                write!(f, "error: failed to read {}: {e}", p.display())
            }
            ConfigError::Parse(e, p) => {
                write!(f, "error: failed to parse {}: {e}", p.display())
            }
            ConfigError::Validate(msg, p) => {
                write!(f, "error: invalid config {}: {msg}", p.display())
            }
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ConfigError::Io(e, _) => Some(e),
            ConfigError::Parse(e, _) => Some(e),
            ConfigError::Validate(_, _) => None,
        }
    }
}

/// Why an "enabled Worker" capability query failed. Carries the queried
/// id so callers can render their own existing operator-facing wording
/// (each command path keeps a different prefix/channel/exit code).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerCapabilityError {
    Unknown { id: String },
    Disabled { id: String },
}

impl fmt::Display for WorkerCapabilityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown { id } => write!(f, "unknown worker id '{id}'"),
            Self::Disabled { id } => write!(f, "worker '{id}' is disabled"),
        }
    }
}
impl std::error::Error for WorkerCapabilityError {}

/// Why a "bootstrap-capable Worker" capability query failed. Bootstrap
/// additionally requires the Worker to be Ubuntu. Callers map this 1:1
/// to their existing `BootstrapError` variants (wording unchanged).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BootstrapCapabilityError {
    Unknown { id: String },
    Disabled { id: String },
    NonUbuntu { id: String, os: WorkerOs },
}

impl fmt::Display for BootstrapCapabilityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown { id } => write!(f, "unknown worker id '{id}'"),
            Self::Disabled { id } => write!(f, "worker '{id}' is disabled"),
            Self::NonUbuntu { id, os } => {
                write!(f, "worker '{id}' has non-Ubuntu OS ({os:?})")
            }
        }
    }
}
impl std::error::Error for BootstrapCapabilityError {}

impl From<WorkerCapabilityError> for BootstrapCapabilityError {
    fn from(e: WorkerCapabilityError) -> Self {
        match e {
            WorkerCapabilityError::Unknown { id } => BootstrapCapabilityError::Unknown { id },
            WorkerCapabilityError::Disabled { id } => BootstrapCapabilityError::Disabled { id },
        }
    }
}

/// Read and parse the master config at `path`. Does NOT run `validate()`;
/// callers compose the two steps. `load_from_path` is the convenience
/// wrapper that does both and is what `main.rs` calls.
pub fn read_from_path(path: &Path) -> Result<MasterConfig, ConfigError> {
    let bytes = std::fs::read(path).map_err(|e| ConfigError::Io(e, path.to_path_buf()))?;
    let cfg: MasterConfig =
        serde_yml::from_slice(&bytes).map_err(|e| ConfigError::Parse(e, path.to_path_buf()))?;
    Ok(cfg)
}

/// Read, parse, and validate the master config at `path`. This is the
/// entry point used by the CLI.
pub fn load_from_path(path: &Path) -> Result<MasterConfig, ConfigError> {
    let cfg = read_from_path(path)?;
    validate(&cfg, path)?;
    Ok(cfg)
}

/// Post-deserialize validation. See spec §12.
pub fn validate(cfg: &MasterConfig, path: &Path) -> Result<(), ConfigError> {
    let to_err = |msg: String| ConfigError::Validate(msg, path.to_path_buf());

    let master_fields = [
        ("bind_addr", &cfg.master.bind_addr),
        ("rabbitmq_url", &cfg.master.rabbitmq_url),
        ("database_url", &cfg.master.database_url),
        ("docker_registry", &cfg.master.docker_registry),
        ("nfs_export", &cfg.master.nfs_export),
    ];
    for (name, value) in master_fields {
        if value.trim().is_empty() {
            return Err(to_err(format!("master.{name} is empty")));
        }
    }
    // `nfs_host` is schema-optional, but when the operator DID specify
    // it, we still reject the obvious "empty/whitespace" footgun at
    // load time so bootstrap-worker doesn't later read a useless value.
    if let Some(ref h) = cfg.master.nfs_host {
        if h.trim().is_empty() {
            return Err(to_err("master.nfs_host is empty".to_string()));
        }
    }

    if let Some(ref hb) = cfg.master.heartbeat {
        if hb.interval_seconds == 0 {
            return Err(to_err("master.heartbeat.interval_seconds is 0".to_string()));
        }
        if hb.stale_threshold_seconds == 0 {
            return Err(to_err(
                "master.heartbeat.stale_threshold_seconds is 0".to_string(),
            ));
        }
        if hb.reaper_interval_seconds == 0 {
            return Err(to_err(
                "master.heartbeat.reaper_interval_seconds is 0".to_string(),
            ));
        }
        if hb.interval_seconds > hb.stale_threshold_seconds {
            return Err(to_err(format!(
                "master.heartbeat.interval_seconds ({}) > stale_threshold_seconds ({})",
                hb.interval_seconds, hb.stale_threshold_seconds,
            )));
        }
        if hb.reaper_interval_seconds > hb.stale_threshold_seconds {
            return Err(to_err(format!(
                "master.heartbeat.reaper_interval_seconds ({}) > stale_threshold_seconds ({})",
                hb.reaper_interval_seconds, hb.stale_threshold_seconds,
            )));
        }
    }

    if let Some(ref r) = cfg.master.reconciler {
        if r.interval_seconds == 0 {
            return Err(to_err(
                "master.reconciler.interval_seconds must be > 0".to_string(),
            ));
        }
        if r.trigger_secret_env.trim().is_empty() {
            return Err(to_err(
                "master.reconciler.trigger_secret_env must not be empty".to_string(),
            ));
        }
    }

    let mut seen = std::collections::HashSet::<&str>::new();
    for (idx, w) in cfg.workers.iter().enumerate() {
        if w.id.trim().is_empty() {
            return Err(to_err(format!("workers[{idx}].id is empty")));
        }
        // AMQP topic routing requires worker IDs free of '.', '#', '*', and
        // whitespace — a worker with id `rack.1` would publish on
        // `worker.rack.1.state` (4 segments), which never matches the
        // 3-segment `worker.*.state` binding. Restrict to a safe grammar
        // that also works for filenames / queue names / log lines. See D51.
        if !w
            .id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err(to_err(format!(
                "workers[{}].id {:?} contains characters outside [A-Za-z0-9_-]; \
                 AMQP topic routing requires worker IDs free of '.', '#', '*', and whitespace",
                idx, w.id
            )));
        }
        if w.host.trim().is_empty() {
            return Err(to_err(format!("workers[{idx}].host is empty")));
        }
        if w.ssh_user.trim().is_empty() {
            return Err(to_err(format!("workers[{idx}].ssh_user is empty")));
        }
        if w.max_lanes == 0 {
            return Err(to_err(format!("workers[{idx}] '{}' has max_lanes=0", w.id)));
        }
        if !seen.insert(w.id.as_str()) {
            return Err(to_err(format!("duplicate worker id '{}'", w.id)));
        }
    }
    // Phase 2b (#59) account inventory. Rules live ONCE in `accounts::`
    // (shared with `state::sync_accounts`). `account_id`/`alias` dups are
    // checked case-insensitively across the whole inventory.
    {
        use crate::accounts;
        for (idx, a) in cfg.accounts.iter().enumerate() {
            let ctx = |m: String| to_err(format!("accounts[{idx}]: {m}"));
            accounts::validate_account_id(&a.account_id).map_err(ctx)?;
            accounts::validate_alias(&a.alias).map_err(ctx)?;
            accounts::validate_group(&a.group).map_err(ctx)?;
            accounts::validate_credential_ref(&a.credential_ref).map_err(ctx)?;
            accounts::validate_weight(a.weight).map_err(ctx)?;
            accounts::validate_max_concurrent_leases(a.max_concurrent_leases).map_err(ctx)?;
            if a.provider.trim().is_empty() {
                return Err(to_err(format!("accounts[{idx}]: provider is empty")));
            }
        }
        let ids: Vec<String> = cfg.accounts.iter().map(|a| a.account_id.clone()).collect();
        if let Some(dup) = accounts::find_duplicate_account_id(&ids) {
            return Err(to_err(format!("duplicate account_id '{dup}'")));
        }
        let aliases: Vec<String> = cfg.accounts.iter().map(|a| a.alias.clone()).collect();
        if let Some(dup) = accounts::find_duplicate_alias(&aliases) {
            return Err(to_err(format!("duplicate account alias '{dup}'")));
        }
    }
    {
        let tc = &cfg.token_cooldown;
        if tc.min_cooldown_seconds == 0
            || tc.default_cooldown_seconds == 0
            || tc.max_cooldown_seconds == 0
        {
            return Err(to_err("token_cooldown.* seconds must be > 0".to_string()));
        }
        if tc.min_cooldown_seconds > tc.max_cooldown_seconds {
            return Err(to_err(format!(
                "token_cooldown.min_cooldown_seconds ({}) > max_cooldown_seconds ({})",
                tc.min_cooldown_seconds, tc.max_cooldown_seconds
            )));
        }
        if tc.default_cooldown_seconds < tc.min_cooldown_seconds
            || tc.default_cooldown_seconds > tc.max_cooldown_seconds
        {
            return Err(to_err(format!(
                "token_cooldown.default_cooldown_seconds ({}) outside [{}, {}]",
                tc.default_cooldown_seconds, tc.min_cooldown_seconds, tc.max_cooldown_seconds
            )));
        }
    }
    {
        let rp = &cfg.retry_policy;
        if rp.stage_max_attempts == 0 || rp.job_max_attempts == 0 {
            return Err(to_err("retry_policy.* attempts must be >= 1".to_string()));
        }
        if rp.stage_max_attempts > rp.job_max_attempts {
            return Err(to_err(format!(
                "retry_policy.stage_max_attempts ({}) > job_max_attempts ({})",
                rp.stage_max_attempts, rp.job_max_attempts
            )));
        }
    }
    Ok(())
}

impl MasterConfig {
    pub fn find_worker(&self, id: &str) -> Option<&WorkerEntry> {
        self.workers.iter().find(|w| w.id == id)
    }

    /// Capability: resolve an *enabled* Worker by id. Single source of
    /// truth for "what an enabled Worker is" (present AND `enabled`).
    /// Callers map the typed error to their existing presentation.
    pub fn require_enabled_worker(&self, id: &str) -> Result<&WorkerEntry, WorkerCapabilityError> {
        match self.find_worker(id) {
            None => Err(WorkerCapabilityError::Unknown { id: id.to_string() }),
            Some(w) if !w.enabled => Err(WorkerCapabilityError::Disabled { id: id.to_string() }),
            Some(w) => Ok(w),
        }
    }

    /// Capability: ids of every enabled Worker, config order preserved.
    /// This is `verify-phase-1`'s default target set.
    pub fn enabled_worker_ids(&self) -> Vec<String> {
        self.workers
            .iter()
            .filter(|w| w.enabled)
            .map(|w| w.id.clone())
            .collect()
    }

    /// Capability: the configured NFS host the way 'bootstrap-worker' needs it.
    /// 'Some' only when set AND not whitespace-only; the raw stored string is
    /// returned. Returns 'Option' (not require_/Result) because the single
    /// caller maps 'None' to its own BootstrapError::MissingNfsHost wording.
    pub fn configured_nfs_host(&self) -> Option<&str> {
        match self.master.nfs_host.as_deref() {
            Some(h) if !h.trim().is_empty() => Some(h),
            _ => None,
        }
    }

    /// Capability: heartbeat cadence/threshold knobs with Slice-7
    /// defaults applied. Replaces the `unwrap_or_default()` /
    /// `map(..).unwrap_or(30)` patterns scattered across callers.
    pub fn heartbeat_settings(&self) -> HeartbeatConfig {
        self.master.heartbeat.clone().unwrap_or_default()
    }

    /// Capability: reconciler cadence/secret-env knobs with Phase 2f
    /// (#149) defaults applied. Replaces ad-hoc `.unwrap_or_default()`
    /// at callers (daemon startup).
    pub fn reconciler_settings(&self) -> ReconcilerConfig {
        self.master.reconciler.clone().unwrap_or_default()
    }

    /// Capability: resolve a *bootstrap-capable* Worker — present,
    /// enabled, and Ubuntu (Slice 4 supports Ubuntu only). Reuses
    /// `require_enabled_worker` so "enabled Worker" stays single-sourced.
    pub fn require_bootstrap_worker(
        &self,
        id: &str,
    ) -> Result<&WorkerEntry, BootstrapCapabilityError> {
        let w = self.require_enabled_worker(id)?;
        if w.os != WorkerOs::Ubuntu {
            return Err(BootstrapCapabilityError::NonUbuntu {
                id: id.to_string(),
                os: w.os,
            });
        }
        Ok(w)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL_VALID: &str = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"

workers:
  - id: worker-01
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
"#;

    #[test]
    fn minimal_valid_config_parses() {
        let cfg: MasterConfig = serde_yml::from_str(MINIMAL_VALID).expect("parse minimal");
        assert_eq!(cfg.master.rabbitmq_url, "amqp://localhost:5672");
        assert_eq!(cfg.workers.len(), 1);
        assert_eq!(cfg.workers[0].id, "worker-01");
        assert_eq!(cfg.workers[0].os, WorkerOs::Ubuntu);
        assert_eq!(cfg.workers[0].max_lanes, 1);
        assert!(cfg.workers[0].enabled);
    }

    const UNKNOWN_TOP_LEVEL: &str = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers: []
notifications:
  telegram: {}
"#;

    const UNKNOWN_MASTER_FIELD: &str = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
  bogus_field: "x"
workers: []
"#;

    const UNKNOWN_WORKER_FIELD_LANE_RESOURCES: &str = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers:
  - id: worker-01
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
    lane_resources:
      cpus: "2"
"#;

    #[test]
    fn unknown_top_level_field_rejected() {
        let err = serde_yml::from_str::<MasterConfig>(UNKNOWN_TOP_LEVEL).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("notifications"),
            "expected error mentioning 'notifications', got: {msg}"
        );
    }

    #[test]
    fn unknown_master_field_rejected() {
        let err = serde_yml::from_str::<MasterConfig>(UNKNOWN_MASTER_FIELD).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("bogus_field"),
            "expected error mentioning 'bogus_field', got: {msg}"
        );
    }

    #[test]
    fn unknown_worker_field_rejected() {
        let err =
            serde_yml::from_str::<MasterConfig>(UNKNOWN_WORKER_FIELD_LANE_RESOURCES).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("lane_resources"),
            "expected error mentioning 'lane_resources', got: {msg}"
        );
    }

    #[test]
    fn os_ubuntu_and_macos_both_accepted() {
        let yaml = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers:
  - id: worker-01
    host: a
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
  - id: worker-02
    host: b
    ssh_user: overmind
    os: macos
    max_lanes: 1
    enabled: true
"#;
        let cfg: MasterConfig = serde_yml::from_str(yaml).expect("parse");
        assert_eq!(cfg.workers[0].os, WorkerOs::Ubuntu);
        assert_eq!(cfg.workers[1].os, WorkerOs::Macos);
    }

    #[test]
    fn unknown_os_variant_rejected() {
        let yaml = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers:
  - id: worker-01
    host: localhost
    ssh_user: overmind
    os: freebsd
    max_lanes: 1
    enabled: true
"#;
        let err = serde_yml::from_str::<MasterConfig>(yaml).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("freebsd") || msg.contains("variant"),
            "expected error mentioning 'freebsd' or 'variant', got: {msg}"
        );
    }

    use std::io::Write;
    use tempfile::NamedTempFile;

    fn write_tmp_yaml(body: &str) -> NamedTempFile {
        let mut f = NamedTempFile::new().expect("tmp file");
        f.write_all(body.as_bytes()).expect("write");
        f
    }

    #[test]
    fn load_missing_file_returns_io_error() {
        let path = std::path::Path::new("/tmp/overmind-config-does-not-exist.yaml.does-not-exist");
        let err = load_from_path(path).unwrap_err();
        match err {
            ConfigError::Io(_, p) => assert_eq!(p, path),
            other => panic!("expected Io, got {other:?}"),
        }
    }

    #[test]
    fn load_malformed_yaml_returns_parse_error() {
        let f = write_tmp_yaml("not: valid: yaml::\n  - [oops");
        let err = load_from_path(f.path()).unwrap_err();
        match err {
            ConfigError::Parse(_, p) => assert_eq!(p, f.path()),
            other => panic!("expected Parse, got {other:?}"),
        }
    }

    #[test]
    fn load_missing_required_field_returns_parse_error() {
        // rabbitmq_url is missing
        let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers: []
"#;
        let f = write_tmp_yaml(body);
        let err = load_from_path(f.path()).unwrap_err();
        match err {
            ConfigError::Parse(inner, _) => {
                assert!(
                    inner.to_string().contains("rabbitmq_url"),
                    "expected missing-field error mentioning 'rabbitmq_url', got: {inner}"
                );
            }
            other => panic!("expected Parse, got {other:?}"),
        }
    }

    #[test]
    fn duplicate_worker_id_rejected() {
        let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers:
  - id: worker-01
    host: a
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
  - id: worker-01
    host: b
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
"#;
        let f = write_tmp_yaml(body);
        let err = load_from_path(f.path()).unwrap_err();
        match err {
            ConfigError::Validate(msg, p) => {
                assert_eq!(p, f.path());
                assert!(
                    msg.contains("duplicate worker id 'worker-01'"),
                    "expected duplicate-id message, got: {msg}"
                );
            }
            other => panic!("expected Validate, got {other:?}"),
        }
    }

    fn body_with_master_field(field: &str, value: &str) -> String {
        // Replace the named master field's value with `value`.
        let mut out = String::from(
            r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers:
  - id: worker-01
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
"#,
        );
        // crude but sufficient: replace `field: "<old>"` with `field: "<value>"`.
        let needle_prefix = format!("  {field}: \"");
        let start = out
            .find(&needle_prefix)
            .unwrap_or_else(|| panic!("field '{field}' not found in template"));
        let value_start = start + needle_prefix.len();
        let value_end = out[value_start..].find('"').unwrap() + value_start;
        out.replace_range(value_start..value_end, value);
        out
    }

    #[test]
    fn empty_master_rabbitmq_url_rejected() {
        let body = body_with_master_field("rabbitmq_url", "");
        let f = write_tmp_yaml(&body);
        let err = load_from_path(f.path()).unwrap_err();
        match err {
            ConfigError::Validate(msg, _) => {
                assert!(msg.contains("master.rabbitmq_url is empty"), "got: {msg}")
            }
            other => panic!("expected Validate, got {other:?}"),
        }
    }

    #[test]
    fn empty_master_bind_addr_rejected() {
        let body = body_with_master_field("bind_addr", "");
        let f = write_tmp_yaml(&body);
        let err = load_from_path(f.path()).unwrap_err();
        match err {
            ConfigError::Validate(msg, _) => {
                assert!(msg.contains("master.bind_addr is empty"), "got: {msg}")
            }
            other => panic!("expected Validate, got {other:?}"),
        }
    }

    #[test]
    fn whitespace_only_master_field_rejected() {
        let body = body_with_master_field("rabbitmq_url", "   ");
        let f = write_tmp_yaml(&body);
        let err = load_from_path(f.path()).unwrap_err();
        match err {
            ConfigError::Validate(msg, _) => {
                assert!(msg.contains("master.rabbitmq_url is empty"), "got: {msg}")
            }
            other => panic!("expected Validate, got {other:?}"),
        }
    }

    #[test]
    fn empty_worker_id_rejected() {
        let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers:
  - id: ""
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
"#;
        let f = write_tmp_yaml(body);
        let err = load_from_path(f.path()).unwrap_err();
        match err {
            ConfigError::Validate(msg, _) => {
                assert!(msg.contains("workers[0].id is empty"), "got: {msg}")
            }
            other => panic!("expected Validate, got {other:?}"),
        }
    }

    #[test]
    fn empty_worker_host_rejected() {
        let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers:
  - id: worker-01
    host: ""
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
"#;
        let f = write_tmp_yaml(body);
        let err = load_from_path(f.path()).unwrap_err();
        match err {
            ConfigError::Validate(msg, _) => {
                assert!(msg.contains("workers[0].host is empty"), "got: {msg}")
            }
            other => panic!("expected Validate, got {other:?}"),
        }
    }

    #[test]
    fn empty_worker_ssh_user_rejected() {
        let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers:
  - id: worker-01
    host: localhost
    ssh_user: ""
    os: ubuntu
    max_lanes: 1
    enabled: true
"#;
        let f = write_tmp_yaml(body);
        let err = load_from_path(f.path()).unwrap_err();
        match err {
            ConfigError::Validate(msg, _) => {
                assert!(msg.contains("workers[0].ssh_user is empty"), "got: {msg}")
            }
            other => panic!("expected Validate, got {other:?}"),
        }
    }

    #[test]
    fn max_lanes_zero_rejected() {
        let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers:
  - id: worker-01
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: 0
    enabled: true
"#;
        let f = write_tmp_yaml(body);
        let err = load_from_path(f.path()).unwrap_err();
        match err {
            ConfigError::Validate(msg, _) => assert!(
                msg.contains("workers[0] 'worker-01' has max_lanes=0"),
                "got: {msg}"
            ),
            other => panic!("expected Validate, got {other:?}"),
        }
    }

    #[test]
    fn find_worker_returns_some_for_present_id() {
        let cfg: MasterConfig = serde_yml::from_str(MINIMAL_VALID).expect("parse");
        let w = cfg.find_worker("worker-01").expect("worker-01 present");
        assert_eq!(w.host, "localhost");
    }

    #[test]
    fn find_worker_returns_none_for_absent_id() {
        let cfg: MasterConfig = serde_yml::from_str(MINIMAL_VALID).expect("parse");
        assert!(cfg.find_worker("ghost").is_none());
    }

    #[test]
    fn enabled_false_worker_passes_validation() {
        let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers:
  - id: worker-01
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: false
"#;
        let f = write_tmp_yaml(body);
        let cfg = load_from_path(f.path()).expect("disabled workers are valid");
        assert!(!cfg.workers[0].enabled);
    }

    #[test]
    fn nfs_host_missing_field_parses_to_none() {
        // Pre-Slice-5 configs do not have `nfs_host`. They MUST continue
        // to load for commands that don't need it (`status`, plain
        // `submit-test-job`). `bootstrap-worker` owns the
        // "must-be-set" check at runtime (see crates/master/src/bootstrap.rs
        // `BootstrapError::MissingNfsHost`).
        let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
workers: []
"#;
        let f = write_tmp_yaml(body);
        let cfg = load_from_path(f.path()).expect("pre-Slice-5 config must load");
        assert!(
            cfg.master.nfs_host.is_none(),
            "expected nfs_host: None, got {:?}",
            cfg.master.nfs_host
        );
    }

    #[test]
    fn empty_master_nfs_host_rejected() {
        let body = body_with_master_field("nfs_host", "");
        let f = write_tmp_yaml(&body);
        let err = load_from_path(f.path()).unwrap_err();
        match err {
            ConfigError::Validate(msg, _) => {
                assert!(msg.contains("master.nfs_host is empty"), "got: {msg}")
            }
            other => panic!("expected Validate, got {other:?}"),
        }
    }

    #[test]
    fn whitespace_only_master_nfs_host_rejected() {
        let body = body_with_master_field("nfs_host", "   ");
        let f = write_tmp_yaml(&body);
        let err = load_from_path(f.path()).unwrap_err();
        match err {
            ConfigError::Validate(msg, _) => {
                assert!(msg.contains("master.nfs_host is empty"), "got: {msg}")
            }
            other => panic!("expected Validate, got {other:?}"),
        }
    }

    fn parse_cfg(yaml: &str) -> MasterConfig {
        serde_yml::from_str(yaml).expect("parse cfg fixture")
    }

    const TWO_WORKERS_ONE_DISABLED: &str = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers:
  - id: worker-on
    host: a
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
  - id: worker-off
    host: b
    ssh_user: overmind
    os: macos
    max_lanes: 1
    enabled: false
"#;

    #[test]
    fn require_enabled_worker_unknown() {
        let cfg = parse_cfg(TWO_WORKERS_ONE_DISABLED);
        assert_eq!(
            cfg.require_enabled_worker("nope"),
            Err(WorkerCapabilityError::Unknown {
                id: "nope".to_string()
            })
        );
    }

    #[test]
    fn require_enabled_worker_disabled() {
        let cfg = parse_cfg(TWO_WORKERS_ONE_DISABLED);
        assert_eq!(
            cfg.require_enabled_worker("worker-off"),
            Err(WorkerCapabilityError::Disabled {
                id: "worker-off".to_string()
            })
        );
    }

    #[test]
    fn require_enabled_worker_ok() {
        let cfg = parse_cfg(TWO_WORKERS_ONE_DISABLED);
        let w = cfg.require_enabled_worker("worker-on").expect("enabled");
        assert_eq!(w.id, "worker-on");
    }

    #[test]
    fn enabled_worker_ids_filters_disabled() {
        let cfg = parse_cfg(TWO_WORKERS_ONE_DISABLED);
        assert_eq!(cfg.enabled_worker_ids(), vec!["worker-on".to_string()]);
    }

    const NO_NFS_HOST: &str = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
workers: []
"#;

    const WITH_PARTIAL_HEARTBEAT: &str = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "nfs.example"
  heartbeat:
    interval_seconds: 7
workers: []
"#;

    #[test]
    fn configured_nfs_host_missing_is_none() {
        let cfg = parse_cfg(NO_NFS_HOST);
        assert_eq!(cfg.configured_nfs_host(), None);
    }

    #[test]
    fn configured_nfs_host_present_is_some_raw() {
        let cfg = parse_cfg(WITH_PARTIAL_HEARTBEAT);
        assert_eq!(cfg.configured_nfs_host(), Some("nfs.example"));
    }

    #[test]
    fn heartbeat_settings_defaults_when_absent() {
        let cfg = parse_cfg(NO_NFS_HOST);
        let hb = cfg.heartbeat_settings();
        assert_eq!(hb.interval_seconds, 10);
        assert_eq!(hb.stale_threshold_seconds, 30);
        assert_eq!(hb.reaper_interval_seconds, 5);
    }

    #[test]
    fn heartbeat_settings_merges_partial_with_defaults() {
        let cfg = parse_cfg(WITH_PARTIAL_HEARTBEAT);
        let hb = cfg.heartbeat_settings();
        assert_eq!(hb.interval_seconds, 7);
        assert_eq!(hb.stale_threshold_seconds, 30);
        assert_eq!(hb.reaper_interval_seconds, 5);
    }

    const RECONCILER_FULL: &str = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
  reconciler:
    interval_seconds: 30
    trigger_secret_env: "MY_SECRET"
workers: []
"#;

    #[test]
    fn reconciler_settings_defaults_when_absent() {
        let cfg: MasterConfig = serde_yml::from_str(MINIMAL_VALID).expect("parse");
        let r = cfg.reconciler_settings();
        assert_eq!(r.interval_seconds, 60);
        assert_eq!(r.trigger_secret_env, "OVERMIND_TRIGGER_SECRET");
    }

    #[test]
    fn reconciler_settings_uses_explicit_values() {
        let cfg: MasterConfig = serde_yml::from_str(RECONCILER_FULL).expect("parse");
        let r = cfg.reconciler_settings();
        assert_eq!(r.interval_seconds, 30);
        assert_eq!(r.trigger_secret_env, "MY_SECRET");
    }

    #[test]
    fn reconciler_repo_path_parses_when_set() {
        let yaml = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
  reconciler:
    repo_path: "/srv/repos/overmind"
workers: []
"#;
        let cfg: MasterConfig = serde_yml::from_str(yaml).expect("parse");
        let r = cfg.reconciler_settings();
        assert_eq!(r.repo_path, Some(PathBuf::from("/srv/repos/overmind")));
        // Other fields still defaulted.
        assert_eq!(r.interval_seconds, 60);
        assert_eq!(r.trigger_secret_env, "OVERMIND_TRIGGER_SECRET");
    }

    #[test]
    fn reconciler_repo_path_absent_is_none() {
        let cfg: MasterConfig = serde_yml::from_str(MINIMAL_VALID).expect("parse");
        assert_eq!(cfg.reconciler_settings().repo_path, None);
    }

    #[test]
    fn reconciler_interval_zero_rejected() {
        let bad = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
  reconciler:
    interval_seconds: 0
workers: []
"#;
        let cfg: MasterConfig = serde_yml::from_str(bad).expect("parse");
        let err = validate(&cfg, std::path::Path::new("test")).unwrap_err();
        assert!(format!("{err:?}").contains("reconciler.interval_seconds"));
    }

    const BOOTSTRAP_FIXTURE: &str = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers:
  - id: ubuntu-on
    host: a
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
  - id: ubuntu-off
    host: b
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: false
  - id: mac-on
    host: c
    ssh_user: overmind
    os: macos
    max_lanes: 1
    enabled: true
"#;

    #[test]
    fn require_bootstrap_worker_unknown() {
        let cfg = parse_cfg(BOOTSTRAP_FIXTURE);
        assert_eq!(
            cfg.require_bootstrap_worker("ghost"),
            Err(BootstrapCapabilityError::Unknown {
                id: "ghost".to_string()
            })
        );
    }

    #[test]
    fn require_bootstrap_worker_disabled() {
        let cfg = parse_cfg(BOOTSTRAP_FIXTURE);
        assert_eq!(
            cfg.require_bootstrap_worker("ubuntu-off"),
            Err(BootstrapCapabilityError::Disabled {
                id: "ubuntu-off".to_string()
            })
        );
    }

    #[test]
    fn require_bootstrap_worker_non_ubuntu() {
        let cfg = parse_cfg(BOOTSTRAP_FIXTURE);
        assert_eq!(
            cfg.require_bootstrap_worker("mac-on"),
            Err(BootstrapCapabilityError::NonUbuntu {
                id: "mac-on".to_string(),
                os: WorkerOs::Macos,
            })
        );
    }

    #[test]
    fn require_bootstrap_worker_ok() {
        let cfg = parse_cfg(BOOTSTRAP_FIXTURE);
        let w = cfg
            .require_bootstrap_worker("ubuntu-on")
            .expect("bootstrap ok");
        assert_eq!(w.id, "ubuntu-on");
        assert_eq!(w.os, WorkerOs::Ubuntu);
    }

    const ALL_DISABLED: &str = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers:
  - id: only-worker
    host: a
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: false
"#;

    #[test]
    fn enabled_worker_ids_empty_when_all_disabled() {
        let cfg = parse_cfg(ALL_DISABLED);
        assert!(cfg.enabled_worker_ids().is_empty());
    }

    fn account_yaml(extra: &str) -> String {
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite:///tmp/s.db\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\naccounts:\n{extra}"
        )
    }

    #[test]
    fn accounts_section_is_optional_default_empty() {
        // A config with NO accounts: key still parses (pre-2b configs).
        let yaml = "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite:///tmp/s.db\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\n";
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.yaml");
        std::fs::write(&p, yaml).unwrap();
        let cfg = super::load_from_path(&p).expect("loads without accounts");
        assert!(cfg.accounts.is_empty());
    }

    #[test]
    fn valid_accounts_load_and_default_max_concurrent_leases() {
        let yaml = account_yaml(
            "  - account_id: acct-a\n    alias: \"Alpha Pool\"\n    group: team-alpha\n    provider: claude\n    credential_ref: env:ACCT_A\n    enabled: true\n    weight: 3\n",
        );
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.yaml");
        std::fs::write(&p, yaml).unwrap();
        let cfg = super::load_from_path(&p).expect("valid accounts load");
        assert_eq!(cfg.accounts.len(), 1);
        assert_eq!(cfg.accounts[0].account_id, "acct-a");
        assert_eq!(cfg.accounts[0].max_concurrent_leases, 1); // serde default
    }

    #[test]
    fn invalid_accounts_are_rejected() {
        let cases = [
            // credential-like account_id
            "  - account_id: \"sk-ant-credentialvalue000000000000000000000000\"\n    alias: A\n    group: g\n    provider: claude\n    credential_ref: env:X\n    enabled: true\n    weight: 1\n",
            // email-shaped alias
            "  - account_id: acct-a\n    alias: ops@example.com\n    group: g\n    provider: claude\n    credential_ref: env:X\n    enabled: true\n    weight: 1\n",
            // inline-secret-looking credential_ref
            "  - account_id: acct-a\n    alias: A\n    group: g\n    provider: claude\n    credential_ref: \"ghp_0123456789abcdef0123456789abcdef\"\n    enabled: true\n    weight: 1\n",
            // weight 0
            "  - account_id: acct-a\n    alias: A\n    group: g\n    provider: claude\n    credential_ref: env:X\n    enabled: true\n    weight: 0\n",
            // max_concurrent_leases 0
            "  - account_id: acct-a\n    alias: A\n    group: g\n    provider: claude\n    credential_ref: env:X\n    enabled: true\n    weight: 1\n    max_concurrent_leases: 0\n",
        ];
        for (i, body) in cases.iter().enumerate() {
            let dir = tempfile::tempdir().unwrap();
            let p = dir.path().join("c.yaml");
            std::fs::write(&p, account_yaml(body)).unwrap();
            assert!(
                super::load_from_path(&p).is_err(),
                "case {i} should be rejected"
            );
        }
    }

    #[test]
    fn duplicate_account_id_and_alias_rejected() {
        let dup_id = account_yaml(
            "  - account_id: acct-a\n    alias: A1\n    group: g\n    provider: claude\n    credential_ref: env:X\n    enabled: true\n    weight: 1\n  - account_id: ACCT-A\n    alias: A2\n    group: g\n    provider: claude\n    credential_ref: env:Y\n    enabled: true\n    weight: 1\n",
        );
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.yaml");
        std::fs::write(&p, dup_id).unwrap();
        assert!(
            super::load_from_path(&p).is_err(),
            "dup account_id rejected"
        );
    }

    #[test]
    fn token_cooldown_defaults_when_absent() {
        let yaml = "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite:///tmp/s.db\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\n";
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.yaml");
        std::fs::write(&p, yaml).unwrap();
        let cfg = super::load_from_path(&p).expect("loads without token_cooldown");
        assert_eq!(cfg.token_cooldown.default_cooldown_seconds, 7200);
        assert_eq!(cfg.token_cooldown.min_cooldown_seconds, 60);
        assert_eq!(cfg.token_cooldown.max_cooldown_seconds, 86400);
    }

    #[test]
    fn token_cooldown_invalid_rejected() {
        let bad = "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite:///tmp/s.db\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\ntoken_cooldown:\n  default_cooldown_seconds: 30\n  min_cooldown_seconds: 60\n  max_cooldown_seconds: 86400\n";
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.yaml");
        std::fs::write(&p, bad).unwrap();
        assert!(
            super::load_from_path(&p).is_err(),
            "default<min must be rejected"
        );
    }

    #[test]
    fn retry_policy_defaults_when_absent() {
        let yaml = "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite:///tmp/s.db\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\n";
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.yaml");
        std::fs::write(&p, yaml).unwrap();
        let cfg = super::load_from_path(&p).expect("loads without retry_policy");
        assert_eq!(cfg.retry_policy.stage_max_attempts, 3);
        assert_eq!(cfg.retry_policy.job_max_attempts, 6);
    }

    #[test]
    fn retry_policy_invalid_rejected() {
        let bad = "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite:///tmp/s.db\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\nretry_policy:\n  stage_max_attempts: 10\n  job_max_attempts: 2\n";
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.yaml");
        std::fs::write(&p, bad).unwrap();
        let err = super::load_from_path(&p).expect_err("stage>job must reject");
        assert!(
            format!("{err}").contains("retry_policy.stage_max_attempts"),
            "{err}"
        );
    }
}
