//! Master configuration loader — PRD §15.1 (Phase 1 subset).
//!
//! Only the `master` and `workers` sections are recognized in Phase 1.
//! See `docs/superpowers/specs/2026-05-13-phase-1-slice-3-yaml-config.md`.

use serde::{Deserialize, Serialize};

/// Compile-time default path used by the `--config` CLI flag and shown in
/// `--help`.
pub const DEFAULT_CONFIG_PATH: &str = "/etc/overmind/config.yaml";

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MasterConfig {
    pub master: MasterSection,
    pub workers: Vec<WorkerEntry>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MasterSection {
    pub bind_addr: String,
    pub rabbitmq_url: String,
    pub database_url: String,
    pub docker_registry: String,
    pub nfs_export: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerEntry {
    pub id: String,
    pub host: String,
    pub ssh_user: String,
    pub os: WorkerOs,
    pub max_lanes: u32,
    pub enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkerOs {
    Ubuntu,
    Macos,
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
}
