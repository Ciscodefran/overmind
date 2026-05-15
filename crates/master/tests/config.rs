//! Integration tests for the public config API. Mirrors the AC-mandated
//! cases from spec §13.2 to catch public-API regressions.

use std::io::Write;

use overmind::config::{self, ConfigError, MasterConfig};
use tempfile::NamedTempFile;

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

fn write_tmp_yaml(body: &str) -> NamedTempFile {
    let mut f = NamedTempFile::new().expect("tmp file");
    f.write_all(body.as_bytes()).expect("write");
    f
}

#[test]
fn minimal_valid_round_trips_through_public_api() {
    let f = write_tmp_yaml(MINIMAL_VALID);
    let cfg: MasterConfig = config::load_from_path(f.path()).expect("load");
    assert_eq!(cfg.workers.len(), 1);
}

#[test]
fn missing_required_field_surfaces_as_parse_error() {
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
    let err = config::load_from_path(f.path()).unwrap_err();
    assert!(matches!(err, ConfigError::Parse(_, _)));
}

#[test]
fn duplicate_worker_id_surfaces_as_validate_error() {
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
    let err = config::load_from_path(f.path()).unwrap_err();
    match err {
        ConfigError::Validate(msg, _) => {
            assert!(
                msg.contains("duplicate worker id 'worker-01'"),
                "got: {msg}"
            )
        }
        other => panic!("expected Validate, got {other:?}"),
    }
}

#[test]
fn unknown_top_level_field_surfaces_as_parse_error() {
    let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers: []
policies:
  grace_window_seconds: 120
"#;
    let f = write_tmp_yaml(body);
    let err = config::load_from_path(f.path()).unwrap_err();
    match err {
        ConfigError::Parse(inner, _) => {
            assert!(inner.to_string().contains("policies"), "got: {inner}")
        }
        other => panic!("expected Parse, got {other:?}"),
    }
}

#[test]
fn find_worker_round_trips_via_public_api() {
    let f = write_tmp_yaml(MINIMAL_VALID);
    let cfg = config::load_from_path(f.path()).expect("load");
    assert_eq!(
        cfg.find_worker("worker-01").map(|w| w.host.as_str()),
        Some("localhost")
    );
    assert!(cfg.find_worker("ghost").is_none());
}

#[test]
fn whitespace_docker_registry_rejected_at_validate() {
    // Whitespace-only docker_registry must be rejected by validate() because
    // step_11_5_build_tracer would otherwise produce an invalid image tag
    // like "/overmind/tracer:latest".
    let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "   "
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers: []
"#;
    let f = write_tmp_yaml(body);
    let err = config::load_from_path(f.path()).unwrap_err();
    let msg = format!("{err}");
    assert!(
        msg.contains("master.docker_registry is empty"),
        "expected docker_registry empty error, got: {msg}"
    );
}

#[test]
fn config_without_heartbeat_section_parses_with_defaults() {
    // Pre-Slice-7 configs continue to load. The HeartbeatConfig
    // defaults (10/30/5) are applied at use-site, not deserialization.
    let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/lib/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers: []
"#;
    let tmp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(tmp.path(), body).unwrap();
    let cfg = overmind::config::load_from_path(tmp.path()).expect("parse OK");
    assert!(
        cfg.master.heartbeat.is_none(),
        "absent subsection stays None"
    );
}

#[test]
fn config_with_heartbeat_section_parses() {
    let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/lib/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
  heartbeat:
    interval_seconds: 7
    stale_threshold_seconds: 21
    reaper_interval_seconds: 3
workers: []
"#;
    let tmp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(tmp.path(), body).unwrap();
    let cfg = overmind::config::load_from_path(tmp.path()).expect("parse OK");
    let hb = cfg.master.heartbeat.expect("subsection present");
    assert_eq!(hb.interval_seconds, 7);
    assert_eq!(hb.stale_threshold_seconds, 21);
    assert_eq!(hb.reaper_interval_seconds, 3);
}

#[test]
fn heartbeat_invalid_when_interval_exceeds_threshold() {
    let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/lib/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
  heartbeat:
    interval_seconds: 60
    stale_threshold_seconds: 30
    reaper_interval_seconds: 5
workers: []
"#;
    let tmp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(tmp.path(), body).unwrap();
    let err = overmind::config::load_from_path(tmp.path()).unwrap_err();
    let msg = format!("{err}");
    assert!(
        msg.contains("interval_seconds") && msg.contains("stale_threshold_seconds"),
        "expected interval > threshold rejection, got: {msg}"
    );
}

#[test]
fn heartbeat_invalid_when_reaper_zero() {
    let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/lib/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
  heartbeat:
    interval_seconds: 10
    stale_threshold_seconds: 30
    reaper_interval_seconds: 0
workers: []
"#;
    let tmp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(tmp.path(), body).unwrap();
    let err = overmind::config::load_from_path(tmp.path()).unwrap_err();
    let msg = format!("{err}");
    assert!(
        msg.contains("reaper_interval_seconds"),
        "expected reaper=0 rejection, got: {msg}"
    );
}

#[test]
fn heartbeat_invalid_when_interval_zero() {
    let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/lib/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
  heartbeat:
    interval_seconds: 0
    stale_threshold_seconds: 30
    reaper_interval_seconds: 5
workers: []
"#;
    let tmp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(tmp.path(), body).unwrap();
    let err = overmind::config::load_from_path(tmp.path()).unwrap_err();
    let msg = format!("{err}");
    assert!(
        msg.contains("master.heartbeat.interval_seconds"),
        "expected interval=0 rejection, got: {msg}"
    );
}

#[test]
fn heartbeat_invalid_when_stale_threshold_zero() {
    let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/lib/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
  heartbeat:
    interval_seconds: 10
    stale_threshold_seconds: 0
    reaper_interval_seconds: 5
workers: []
"#;
    let tmp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(tmp.path(), body).unwrap();
    let err = overmind::config::load_from_path(tmp.path()).unwrap_err();
    let msg = format!("{err}");
    assert!(
        msg.contains("master.heartbeat.stale_threshold_seconds"),
        "expected stale_threshold=0 rejection, got: {msg}"
    );
}

#[test]
fn worker_id_with_dot_is_rejected() {
    let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/lib/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers:
  - id: rack.1
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
"#;
    let tmp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(tmp.path(), body).unwrap();
    let err = overmind::config::load_from_path(tmp.path()).unwrap_err();
    let msg = format!("{err}");
    assert!(
        msg.contains("workers[0].id") && msg.contains("rack.1"),
        "expected dotted-id rejection, got: {msg}"
    );
}

#[test]
fn worker_id_with_amqp_wildcard_is_rejected() {
    let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/lib/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers:
  - id: worker#1
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
"#;
    let tmp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(tmp.path(), body).unwrap();
    let err = overmind::config::load_from_path(tmp.path()).unwrap_err();
    let msg = format!("{err}");
    assert!(msg.contains("worker#1"), "got: {msg}");
}

#[test]
fn worker_id_with_underscore_and_dash_is_accepted() {
    let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/lib/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers:
  - id: worker_01-rack-a
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
"#;
    let tmp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(tmp.path(), body).unwrap();
    overmind::config::load_from_path(tmp.path()).expect("dash + underscore are allowed");
}

#[test]
fn heartbeat_defaults_via_partial_subsection() {
    // Just `heartbeat: {}` should produce a HeartbeatConfig with all
    // three serde(default)-d fields populated, and validation accepts.
    let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/lib/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
  heartbeat: {}
workers: []
"#;
    let tmp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(tmp.path(), body).unwrap();
    let cfg = overmind::config::load_from_path(tmp.path()).expect("parse OK");
    let hb = cfg.master.heartbeat.expect("subsection present");
    assert_eq!(hb.interval_seconds, 10);
    assert_eq!(hb.stale_threshold_seconds, 30);
    assert_eq!(hb.reaper_interval_seconds, 5);
}
