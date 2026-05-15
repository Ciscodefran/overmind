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
            assert!(msg.contains("duplicate worker id 'worker-01'"), "got: {msg}")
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
    assert_eq!(cfg.find_worker("worker-01").map(|w| w.host.as_str()), Some("localhost"));
    assert!(cfg.find_worker("ghost").is_none());
}

#[test]
fn empty_docker_registry_rejected_with_slice6_message() {
    // Slice 6 repurposes docker_registry semantically (host:port reachable
    // from workers). The validation must still reject empty/whitespace
    // bodies because step_11_5_build_tracer would otherwise produce an
    // invalid image tag like "/overmind/tracer:latest".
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
    let tmp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(tmp.path(), body).unwrap();
    let err = overmind::config::load_from_path(tmp.path()).unwrap_err();
    let msg = format!("{err}");
    assert!(
        msg.contains("master.docker_registry is empty"),
        "expected docker_registry empty error, got: {msg}"
    );
}
