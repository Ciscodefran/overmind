//! Integration tests for `bootstrap` helpers that need real filesystem
//! state. The pure-function tests live in
//! `crates/master/src/bootstrap.rs#[cfg(test)] mod tests`.

use std::io::Write as _;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use overmind::bootstrap::{resolve_ssh_identity, BootstrapError};
use tempfile::NamedTempFile;

#[test]
fn resolve_ssh_identity_uses_flag_when_set() {
    let f = NamedTempFile::new().expect("tmp");
    let path = f.path().to_path_buf();
    let got = resolve_ssh_identity(Some(&path)).expect("should resolve");
    assert_eq!(got, path);
}

#[test]
fn resolve_ssh_identity_errors_when_flag_path_missing() {
    let bogus = PathBuf::from("/tmp/overmind-slice4-no-such-file");
    let _ = std::fs::remove_file(&bogus);
    let err = resolve_ssh_identity(Some(&bogus)).unwrap_err();
    match err {
        BootstrapError::SshIdentityMissing { path } => assert_eq!(path, bogus),
        other => panic!("expected SshIdentityMissing, got {other:?}"),
    }
}

#[test]
fn resolve_ssh_identity_errors_when_flag_path_unreadable() {
    let mut f = NamedTempFile::new().expect("tmp");
    writeln!(f, "fake-key").expect("write");
    let path = f.path().to_path_buf();
    let mut perms = std::fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o000);
    std::fs::set_permissions(&path, perms).expect("chmod");
    let result = resolve_ssh_identity(Some(&path));
    let mut perms = std::fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o600);
    std::fs::set_permissions(&path, perms).ok();
    match result {
        Err(BootstrapError::SshIdentityUnreadable { path: p, .. }) => assert_eq!(p, path),
        Ok(_) => eprintln!("note: skipping unreadable assertion (caller can read 0o000 files)"),
        Err(other) => panic!("expected SshIdentityUnreadable or Ok, got {other:?}"),
    }
}

#[test]
fn script_does_not_embed_systemd_unit() {
    // The bash script must NOT contain the unit body — the master renders
    // the vendored systemd/overmind-worker.service and scp's it. A future
    // edit re-introducing a heredoc would fail this test on every
    // `cargo test`, not just under opt-in E2E.
    let script = include_str!("../../../scripts/worker-bootstrap.sh");
    let forbidden_markers = [
        "ExecStart=/usr/local/bin/overmind-worker",
        "__OVERMIND_WORKER_ID__",
        "__OVERMIND_MASTER_AMQP__",
        "OVERMIND_MASTER_AMQP=",
        "WantedBy=multi-user.target",
    ];
    for marker in forbidden_markers {
        assert!(
            !script.contains(marker),
            "worker-bootstrap.sh must not embed systemd unit text; found marker '{marker}'.\n\
             The unit lives in systemd/overmind-worker.service and is rendered by the master.\n\
             See spec §3 D6, §9, §13.4."
        );
    }
}

#[test]
fn script_does_not_redirect_into_a_local_unit_file() {
    // Lexical guard against the obvious "rewrite locally" anti-pattern.
    let script = include_str!("../../../scripts/worker-bootstrap.sh");
    let bad_patterns = [
        "cat > /etc/systemd/system/overmind-worker.service",
        "cat >overmind-worker.service",
    ];
    for pat in bad_patterns {
        assert!(
            !script.contains(pat),
            "worker-bootstrap.sh must not render overmind-worker.service locally; \
             found '{pat}'. The master renders and scp's it (spec §3 D6)."
        );
    }
}

/// Slice 5: the bash payload MUST get the nfs_host as a runtime
/// positional, never bake any specific host into the script. This guard
/// keeps the bash side host-agnostic and the operator's config single-
/// source-of-truth.
#[test]
fn script_does_not_embed_nfs_host() {
    let script = include_str!("../../../scripts/worker-bootstrap.sh");
    // Sentinels that would only appear if a specific host got baked in.
    for bad in ["master.tailnet", "100.64.0.1", "overmind-master.private"] {
        assert!(
            !script.contains(bad),
            "scripts/worker-bootstrap.sh must not embed host '{bad}'"
        );
    }
    // The script must reference the positional via the bash variable.
    assert!(
        script.contains("NFS_HOST"),
        "scripts/worker-bootstrap.sh must reference $NFS_HOST"
    );
}

#[test]
fn worker_bootstrap_script_advertises_seven_positional_args() {
    // Slice 6: positional count goes 6 → 7 with DOCKER_REGISTRY at slot 7.
    // Locks the script's preflight + positional assignments against silent drift.
    let body = std::fs::read_to_string("../../scripts/worker-bootstrap.sh")
        .expect("read worker-bootstrap.sh");
    assert!(
        body.contains("if [[ $# -ne 7 ]]; then"),
        "script must require exactly 7 positional args"
    );
    assert!(
        body.contains("DOCKER_REGISTRY=\"$7\""),
        "script must assign DOCKER_REGISTRY=\"$7\""
    );
    assert!(
        body.contains("DOCKER_REGISTRY")
            && body.contains("for arg_name in WORKER_ID EXPECTED_BIN_SHA EXPECTED_UNIT_SHA EXPECTED_ENV_SHA REMOTE_TMPDIR NFS_HOST DOCKER_REGISTRY;"),
        "DOCKER_REGISTRY must be in the non-empty preflight loop"
    );
}

#[test]
fn worker_bootstrap_has_daemon_json_step() {
    let body = std::fs::read_to_string("../../scripts/worker-bootstrap.sh")
        .expect("read worker-bootstrap.sh");
    assert!(
        body.contains("step_03_7_docker_daemon_json()"),
        "missing step_03_7_docker_daemon_json"
    );
    assert!(
        body.contains("DOCKER_DAEMON_JSON=/etc/docker/daemon.json"),
        "missing DOCKER_DAEMON_JSON constant"
    );
    // jq must be the merge mechanism — preserves operator config.
    assert!(
        body.contains("jq --arg r \"$DOCKER_REGISTRY\""),
        "step must invoke jq with DOCKER_REGISTRY"
    );
    // SHA comparison must drive the restart decision.
    assert!(
        body.contains("sha256sum"),
        "step must use sha256sum for idempotency"
    );
    // Restart only on diff.
    assert!(
        body.contains("systemctl restart docker.service"),
        "step must restart docker.service on change"
    );
    // Codex PR review high finding #2: the jq expression must MERGE
    // with the existing array, not replace it. Workers that already
    // trust another internal registry must keep that trust after
    // bootstrap; re-runs must be idempotent (unique de-dupes).
    assert!(
        body.contains("(.\"insecure-registries\" // []) + [$r] | unique"),
        "step must merge into existing insecure-registries and de-dup, not replace"
    );
    // And the replace-style assignment must be GONE.
    assert!(
        !body.contains("\"insecure-registries\" = [$r]"),
        "the replace-style `[$r]` assignment was a clobber bug; it must not return"
    );
}

/// Slice 6: the call to `run_remote_script` must pass
/// `cfg.master.docker_registry` as the 7th positional, immediately after
/// `nfs_host`. Drift here would silently leave workers without an
/// insecure-registries entry in `/etc/docker/daemon.json` and break the
/// happy-path e2e.
#[test]
fn run_bootstrap_passes_docker_registry_after_nfs_host() {
    let src = include_str!("../src/bootstrap.rs");
    // Locate the `run_remote_script` invocation by its known prefix.
    let call_idx = src
        .find("run_remote_script(")
        .expect("run_remote_script call present");
    // Slice off enough following text to capture the positional array.
    let tail = &src[call_idx..call_idx + 2000];
    // The docker_registry positional must appear inside this region and
    // after the nfs_host positional. Match on the array-element tokens
    // (`<name>,`) so the assertion tracks positional ordering, not the
    // borrow syntax of any single argument.
    let nfs_pos = tail
        .find("nfs_host,")
        .expect("nfs_host positional present in slice");
    let reg_pos = tail
        .find("docker_registry,")
        .expect("docker_registry positional present in slice");
    assert!(
        nfs_pos < reg_pos,
        "docker_registry must appear AFTER nfs_host in the positional slice (nfs={nfs_pos}, reg={reg_pos})"
    );
}

#[test]
fn worker_bootstrap_runs_daemon_json_step_in_main() {
    let body = std::fs::read_to_string("../../scripts/worker-bootstrap.sh")
        .expect("read worker-bootstrap.sh");
    // The main() body has each step on its own line in invocation order.
    // step_03_7 must appear after step_03_docker_group and before
    // step_03_5_fstab_mount so the new docker.service restart precedes
    // any NFS mount work.
    let main_pos = body.find("\nmain() {").expect("main() exists");
    let main_body = &body[main_pos..];
    let group = main_body
        .find("step_03_docker_group")
        .expect("step_03_docker_group called in main");
    let daemon = main_body
        .find("step_03_7_docker_daemon_json")
        .expect("step_03_7_docker_daemon_json called in main");
    let fstab = main_body
        .find("step_03_5_fstab_mount")
        .expect("step_03_5_fstab_mount called in main");
    assert!(
        group < daemon && daemon < fstab,
        "ordering must be: docker_group < daemon_json < fstab_mount (group={group}, daemon={daemon}, fstab={fstab})"
    );
}

#[test]
fn rendered_unit_contains_no_amqp_url() {
    let rendered = overmind::bootstrap::render_unit_template("worker-test").unwrap();
    assert!(
        !rendered.contains("amqp://"),
        "rendered unit must not contain any AMQP URL substring: {rendered}"
    );
    assert!(
        rendered.contains("EnvironmentFile=/etc/overmind/worker.env"),
        "rendered unit must reference the env file: {rendered}"
    );
    assert!(
        !rendered.contains("--master-amqp"),
        "rendered unit must not have --master-amqp on ExecStart=: {rendered}"
    );
}
