//! Slice 6: focused integration tests for the tracer module's
//! error-path behaviour. The happy path (real `docker build`/`push`)
//! is exercised by scripts/test/slice6_e2e.sh.

use overmind::config::{MasterConfig, MasterSection};
use overmind::tracer;

fn cfg(registry: &str) -> MasterConfig {
    MasterConfig {
        master: MasterSection {
            bind_addr: "0.0.0.0:8080".to_string(),
            rabbitmq_url: "amqp://localhost:5672".to_string(),
            database_url: "sqlite:///var/overmind/state.db".to_string(),
            docker_registry: registry.to_string(),
            nfs_export: "/srv/overmind".to_string(),
            nfs_host: Some("localhost".to_string()),
        },
        workers: vec![],
    }
}

#[test]
fn build_and_push_errors_when_dockerfile_missing() {
    let c = cfg("localhost:5000");
    let dir = tempfile::tempdir().expect("tempdir");
    // tempdir has no Dockerfile in it.
    let err = tracer::build_and_push(&c, dir.path()).expect_err("must fail without Dockerfile");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("Dockerfile not found"),
        "expected 'Dockerfile not found' in error message, got: {msg}"
    );
}
