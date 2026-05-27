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
            heartbeat: None,
            reconciler: None,
        },
        workers: vec![],
        accounts: vec![],
        token_cooldown: Default::default(),
        retry_policy: Default::default(),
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

#[test]
fn tracer_build_context_exists_in_repo() {
    // Lock in the slice-6 file layout so a future move/rename gets
    // caught here rather than at install-time.
    let dockerfile = std::path::Path::new("../../docker/tracer/Dockerfile");
    assert!(dockerfile.is_file(), "missing: {}", dockerfile.display());

    let body = std::fs::read_to_string(dockerfile).expect("read Dockerfile");
    assert!(
        body.contains("FROM alpine:3"),
        "Dockerfile must FROM alpine:3"
    );
    assert!(
        body.contains("COPY print-marker.sh /usr/local/bin/tracer"),
        "Dockerfile must COPY the script to /usr/local/bin/tracer"
    );
    assert!(
        body.contains("CMD [\"tracer\"]"),
        "Dockerfile must CMD [\"tracer\"]"
    );

    let script = std::path::Path::new("../../docker/tracer/print-marker.sh");
    assert!(script.is_file(), "missing: {}", script.display());
    let script_body = std::fs::read_to_string(script).expect("read print-marker.sh");
    assert!(script_body.contains("set -eu"), "script must `set -eu`");
    assert!(
        script_body.contains("OVERMIND_MARKER_PATH"),
        "script must honour OVERMIND_MARKER_PATH"
    );
    assert!(
        script_body.contains("/mnt/overmind/test-marker.txt"),
        "script must default to /mnt/overmind/test-marker.txt"
    );
}
