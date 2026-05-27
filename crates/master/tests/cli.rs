use std::io::Write as _;
use std::process::Command;
use std::time::Instant;

use tempfile::NamedTempFile;

fn write_tmp_config(body: &str) -> NamedTempFile {
    let mut f = NamedTempFile::new().expect("tmp file");
    f.write_all(body.as_bytes()).expect("write");
    f
}

const MINIMAL_CONFIG: &str = r#"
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

fn bin() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_BIN_EXE_overmind"))
}

#[test]
fn version_flag_prints_version_and_exits_zero() {
    let out = Command::new(bin()).arg("--version").output().unwrap();
    assert!(
        out.status.success(),
        "expected exit 0, got {:?}",
        out.status
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.starts_with("overmind "),
        "stdout did not start with 'overmind ': {stdout:?}"
    );
}

#[test]
fn short_version_flag_works() {
    let out = Command::new(bin()).arg("-V").output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8(out.stdout)
        .unwrap()
        .starts_with("overmind "));
}

#[test]
fn help_flag_exits_zero_with_nonempty_stdout() {
    let out = Command::new(bin()).arg("--help").output().unwrap();
    assert!(out.status.success());
    assert!(!out.stdout.is_empty(), "help should print to stdout");
}

#[test]
fn short_help_flag_works() {
    let out = Command::new(bin()).arg("-h").output().unwrap();
    assert!(out.status.success());
    assert!(!out.stdout.is_empty());
}

#[test]
fn no_args_prints_help_and_exits_zero() {
    let out = Command::new(bin()).output().unwrap();
    assert!(out.status.success());
    assert!(!out.stdout.is_empty());
}

#[test]
fn master_responds_to_sigterm_within_thirty_seconds() {
    use std::process::Stdio;
    use std::thread;
    use std::time::{Duration, Instant};

    // Since Slice 6, `overmind master` brings up the registry sidecar on
    // startup. That requires both the Docker engine *and*
    // /var/lib/overmind/registry to be present (install.sh step 03).
    // Gate on OVERMIND_DOCKER_TESTS so vanilla `cargo test` stays green;
    // the e2e harness (Task 19) exercises the full lifecycle instead.
    if std::env::var("OVERMIND_DOCKER_TESTS").is_err() {
        return;
    }

    let mut child = Command::new(bin())
        .arg("master")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn overmind master");

    // Give the child a tick to install signal handlers.
    thread::sleep(Duration::from_millis(500));

    let pid = child.id() as i32;
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }

    let start = Instant::now();
    loop {
        match child.try_wait().expect("try_wait") {
            Some(status) => {
                assert!(status.success(), "expected clean exit, got {status:?}");
                return;
            }
            None => {
                if start.elapsed() > Duration::from_secs(30) {
                    let _ = child.kill();
                    panic!("overmind master did not exit within 30s of SIGTERM");
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

#[test]
fn master_exits_2_on_missing_config() {
    // Slice 7: run_master() now loads the config up-front (it needs
    // rabbitmq_url + database_url + heartbeat.*). A bad/missing config
    // must short-circuit with exit 2 BEFORE any tokio runtime or
    // Docker/AMQP/SQLite work happens.
    let tmp = tempfile::TempDir::new().unwrap();
    let bogus = tmp.path().join("does-not-exist.yaml");
    let out = Command::new(bin())
        .arg("--config")
        .arg(&bogus)
        .arg("master")
        .output()
        .expect("spawn overmind master");
    assert_eq!(
        out.status.code(),
        Some(2),
        "expected exit 2 for missing config, got {:?}; stderr={}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(bogus.to_str().unwrap()),
        "stderr should name the missing config path, got: {stderr}"
    );
}

#[test]
fn unknown_subcommand_exits_two_with_error_on_stderr() {
    let out = Command::new(bin()).arg("bogus").output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "expected exit 2 for unknown subcommand, got {:?}",
        out.status
    );
    let stderr = String::from_utf8(out.stderr).unwrap();
    // clap derive emits "unrecognized subcommand 'bogus'".
    assert!(
        stderr.contains("unrecognized subcommand"),
        "stderr should mention 'unrecognized subcommand', got: {stderr:?}"
    );
    assert!(
        stderr.contains("bogus"),
        "stderr should mention the bad subcommand name, got: {stderr:?}"
    );
}

#[test]
fn submit_test_job_without_worker_id_exits_two() {
    let out = Command::new(bin()).arg("submit-test-job").output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "expected exit 2 when worker-id missing, got {:?}",
        out.status
    );
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("worker-id") || stderr.contains("usage"),
        "stderr should mention worker-id or usage, got: {stderr:?}"
    );
}

#[test]
fn submit_test_job_with_extra_arg_exits_two() {
    let out = Command::new(bin())
        .args(["submit-test-job", "worker-01", "extra"])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "expected exit 2 when extra positional arg, got {:?}",
        out.status
    );
    let stderr = String::from_utf8(out.stderr).unwrap();
    // clap derive emits "unexpected argument 'extra' found".
    assert!(
        stderr.contains("unexpected argument") || stderr.contains("worker-id"),
        "stderr should mention extra-arg failure, got: {stderr:?}"
    );
}

#[test]
fn help_mentions_submit_test_job() {
    let out = Command::new(bin()).arg("--help").output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.contains("submit-test-job"),
        "--help should list submit-test-job, got: {stdout:?}"
    );
}

#[test]
fn dry_run_merge_help_mentions_policy_config_flag() {
    // (#89) The new observation-only CLI verb `dry-run-merge` must be
    // discoverable via `--help`, and its subcommand help must surface
    // the optional `--policy-config` flag — absent → policy_missing
    // verdict (the typical Phase-2 path).
    let top = Command::new(bin()).arg("--help").output().unwrap();
    assert!(top.status.success());
    let top_out = String::from_utf8(top.stdout).unwrap();
    assert!(
        top_out.contains("dry-run-merge"),
        "--help should list dry-run-merge, got: {top_out:?}"
    );
    let sub = Command::new(bin())
        .args(["dry-run-merge", "--help"])
        .output()
        .unwrap();
    assert!(sub.status.success());
    let sub_out = String::from_utf8(sub.stdout).unwrap();
    assert!(
        sub_out.contains("--policy-config"),
        "dry-run-merge --help should list --policy-config, got: {sub_out:?}"
    );
}

#[test]
fn config_show_prints_yaml_and_exits_0() {
    // Slice 7 (D21/D46): pre-Slice-7 `status` dumped the parsed config as
    // YAML; that behaviour was moved to `config show`. `status` itself now
    // queries the state DB.
    let f = write_tmp_config(MINIMAL_CONFIG);
    let out = Command::new(bin())
        .args(["--config", f.path().to_str().unwrap(), "config-show"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "expected exit 0, got {:?}; stderr={}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.contains("worker-01"),
        "stdout did not contain worker-01: {stdout}"
    );
    assert!(
        stdout.contains("rabbitmq_url"),
        "stdout did not look like YAML: {stdout}"
    );
}

#[test]
fn status_missing_file_exits_2() {
    let path = "/tmp/overmind-status-missing-9b8c-1234.yaml";
    let out = Command::new(bin())
        .args(["--config", path, "status"])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "expected exit 2, got {:?}",
        out.status
    );
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains(path),
        "stderr should mention path, got: {stderr}"
    );
    assert!(
        stderr.contains("failed to read") || stderr.contains("No such file"),
        "stderr should describe the io error, got: {stderr}"
    );
}

#[test]
fn status_malformed_yaml_exits_2() {
    let f = write_tmp_config("not: valid: yaml::\n  - [oops");
    let out = Command::new(bin())
        .args(["--config", f.path().to_str().unwrap(), "status"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("failed to parse"),
        "stderr should describe parse error, got: {stderr}"
    );
}

#[test]
fn help_mentions_config() {
    let out = Command::new(bin()).arg("--help").output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.contains("--config"),
        "--help should list --config, got: {stdout}"
    );
}

#[test]
fn submit_test_job_unknown_worker_id_exits_2_fast() {
    // Slice 8 (D14): CLI-layer exit-2 gate runs before the async runtime.
    // Pre-Slice-8 this test asserted exit 1; the new gate canonicalises
    // unknown/disabled-worker rejection to exit 2.
    let f = write_tmp_config(MINIMAL_CONFIG);
    let start = Instant::now();
    let out = Command::new(bin())
        .args([
            "--config",
            f.path().to_str().unwrap(),
            "submit-test-job",
            "ghost",
        ])
        .output()
        .unwrap();
    let elapsed = start.elapsed();
    assert_eq!(
        out.status.code(),
        Some(2),
        "expected exit 2, got {:?}; stderr={}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        elapsed.as_secs_f64() < 1.0,
        "expected fast-fail under 1s (no AMQP attempt), took {:?}",
        elapsed
    );
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("unknown worker-id 'ghost'"),
        "stderr should name the missing worker, got: {stderr}"
    );
    assert!(
        stderr.contains(f.path().to_str().unwrap()),
        "stderr should name the config path, got: {stderr}"
    );
}

#[test]
fn submit_test_job_disabled_worker_exits_2_fast() {
    // Slice 8 (D14): CLI-layer exit-2 gate runs before the async runtime.
    // Pre-Slice-8 this test asserted exit 1.
    let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers:
  - id: ghost
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: false
"#;
    let f = write_tmp_config(body);
    let start = Instant::now();
    let out = Command::new(bin())
        .args([
            "--config",
            f.path().to_str().unwrap(),
            "submit-test-job",
            "ghost",
        ])
        .output()
        .unwrap();
    let elapsed = start.elapsed();
    assert_eq!(out.status.code(), Some(2));
    assert!(
        elapsed.as_secs_f64() < 1.0,
        "expected fast-fail under 1s (no AMQP attempt), took {:?}",
        elapsed
    );
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("worker 'ghost' is disabled"),
        "stderr should report the disabled worker, got: {stderr}"
    );
}

#[test]
fn submit_test_job_ignores_master_amqp_env_var() {
    // Regression test for the silent-divergence failure mode that drove
    // the env-override removal. The config points at a port nothing is
    // listening on; the env var points at a poison URL. The connect
    // attempt MUST target the config URL.
    //
    // Slice 8: assertions are default-on and the NFS pre-dispatch read
    // would fail before AMQP. Opt out of all three so this stays a
    // pure AMQP-routing regression test. The verify renderer prints to
    // stdout, so we scan the combined output (the URL leaks via
    // `submit:` error line in render_one).
    let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://127.0.0.1:1"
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
    let f = write_tmp_config(body);
    let out = Command::new(bin())
        .env(
            "OVERMIND_MASTER_AMQP",
            "amqp://poison-broker-must-not-be-used:5672",
        )
        .args([
            "--config",
            f.path().to_str().unwrap(),
            "submit-test-job",
            "worker-01",
            "--no-assert-heartbeat",
            "--no-assert-nfs",
            "--no-assert-registry",
        ])
        .output()
        .unwrap();
    assert_ne!(out.status.code(), Some(0));
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        combined.contains("127.0.0.1:1"),
        "output should reveal the config URL was used, got: {combined}"
    );
    assert!(
        !combined.contains("poison-broker-must-not-be-used"),
        "output leaked the env var URL — env override is still active: {combined}"
    );
}

#[test]
fn bootstrap_worker_unknown_id_exits_1_fast() {
    let f = write_tmp_config(MINIMAL_CONFIG);
    let start = Instant::now();
    let out = Command::new(bin())
        .args([
            "--config",
            f.path().to_str().unwrap(),
            "bootstrap-worker",
            "ghost",
        ])
        .output()
        .unwrap();
    let elapsed = start.elapsed();
    assert_eq!(
        out.status.code(),
        Some(1),
        "expected exit 1, got {:?}; stderr={}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        elapsed.as_secs_f64() < 1.0,
        "expected fast-fail under 1s (no SSH attempt), took {:?}",
        elapsed
    );
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("unknown worker-id 'ghost'"),
        "stderr should name the missing worker, got: {stderr}"
    );
    assert!(
        stderr.contains(f.path().to_str().unwrap()),
        "stderr should name the config path, got: {stderr}"
    );
}

#[test]
fn bootstrap_worker_disabled_exits_1_fast() {
    let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers:
  - id: ghost
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: false
"#;
    let f = write_tmp_config(body);
    let start = Instant::now();
    let out = Command::new(bin())
        .args([
            "--config",
            f.path().to_str().unwrap(),
            "bootstrap-worker",
            "ghost",
        ])
        .output()
        .unwrap();
    let elapsed = start.elapsed();
    assert_eq!(out.status.code(), Some(1));
    assert!(elapsed.as_secs_f64() < 1.0, "took {:?}", elapsed);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("worker 'ghost' is disabled"),
        "stderr should mark worker disabled, got: {stderr}"
    );
}

#[test]
fn bootstrap_worker_non_ubuntu_exits_1_fast() {
    let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers:
  - id: mac-01
    host: localhost
    ssh_user: overmind
    os: macos
    max_lanes: 1
    enabled: true
"#;
    let f = write_tmp_config(body);
    let start = Instant::now();
    let out = Command::new(bin())
        .args([
            "--config",
            f.path().to_str().unwrap(),
            "bootstrap-worker",
            "mac-01",
        ])
        .output()
        .unwrap();
    let elapsed = start.elapsed();
    assert_eq!(out.status.code(), Some(1));
    assert!(elapsed.as_secs_f64() < 1.0, "took {:?}", elapsed);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("Slice 4 supports Ubuntu only"),
        "stderr should mention Slice 4 Ubuntu-only scope, got: {stderr}"
    );
}

#[test]
fn bootstrap_worker_missing_nfs_host_fails_fast() {
    // Slice 5: an existing pre-Slice-5 config (no nfs_host) should load
    // cleanly for status/submit-test-job, but bootstrap-worker must
    // fast-fail with a clear "set master.nfs_host" message before any
    // SSH attempt.
    let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
workers:
  - id: ubuntu-01
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
"#;
    let f = write_tmp_config(body);
    let start = Instant::now();
    let out = Command::new(bin())
        .args([
            "--config",
            f.path().to_str().unwrap(),
            "bootstrap-worker",
            "ubuntu-01",
        ])
        .output()
        .unwrap();
    let elapsed = start.elapsed();
    assert_eq!(out.status.code(), Some(1));
    assert!(elapsed.as_secs_f64() < 2.0, "fast-fail took {:?}", elapsed);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("master.nfs_host must be set"),
        "expected master.nfs_host hint, got: {stderr}"
    );
}

#[test]
fn bootstrap_worker_missing_config_exits_2() {
    let path = "/tmp/overmind-slice4-does-not-exist.yaml";
    let _ = std::fs::remove_file(path);
    let out = Command::new(bin())
        .args(["--config", path, "bootstrap-worker", "worker-01"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains(path),
        "stderr should name the missing path, got: {stderr}"
    );
}

#[test]
fn bootstrap_worker_help_mentions_ssh_identity() {
    let out = Command::new(bin())
        .args(["bootstrap-worker", "--help"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "expected exit 0, got {:?}",
        out.status
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.contains("--ssh-identity"),
        "bootstrap-worker --help should mention --ssh-identity, got: {stdout}"
    );
}

// ===== Slice 5: reset-nfs-marker =====

#[test]
fn reset_nfs_marker_writes_marker_to_nfs_export() {
    use std::fs;
    let tmp = tempfile::tempdir().expect("tempdir");
    let export_dir = tmp.path().join("srv-overmind");
    fs::create_dir(&export_dir).expect("mkdir");

    let cfg_path = tmp.path().join("overmind.yaml");
    fs::write(
        &cfg_path,
        format!(
            r#"master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "{}"
  nfs_host: "localhost"
workers: []
"#,
            export_dir.display()
        ),
    )
    .expect("write cfg");

    let bin = env!("CARGO_BIN_EXE_overmind");
    let out = std::process::Command::new(bin)
        .arg("--config")
        .arg(&cfg_path)
        .arg("reset-nfs-marker")
        .env("OVERMIND_SKIP_PERMS", "1")
        .output()
        .expect("spawn");

    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let marker_path = export_dir.join("test-marker.txt");
    let body = fs::read_to_string(&marker_path).expect("marker exists");
    assert!(body.starts_with("overmind-master-"), "got: {body:?}");
}

#[test]
fn reset_nfs_marker_unknown_config_exits_2() {
    let bin = env!("CARGO_BIN_EXE_overmind");
    let out = std::process::Command::new(bin)
        .arg("--config")
        .arg("/this/path/does/not/exist.yaml")
        .arg("reset-nfs-marker")
        .output()
        .expect("spawn");
    assert!(!out.status.success());
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("failed to read"), "stderr: {stderr}");
}

// ===== Slice 5 (updated for Slice 8): submit-test-job NFS check =====
// The old `--assert-nfs` opt-in flag was replaced by default-on with
// `--no-assert-nfs` opt-out. These tests retain the slice-5 invariants
// (unknown-worker rejection, marker-missing preflight) under the new
// CLI surface.

#[test]
fn submit_test_job_unknown_worker_with_nfs_default_on_exits_2() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let cfg_path = tmp.path().join("overmind.yaml");
    std::fs::write(
        &cfg_path,
        r#"master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers: []
"#,
    )
    .expect("write cfg");

    let bin = env!("CARGO_BIN_EXE_overmind");
    let out = std::process::Command::new(bin)
        .arg("--config")
        .arg(&cfg_path)
        .arg("submit-test-job")
        .arg("ghost-worker")
        .output()
        .expect("spawn");
    // Slice 8 D14: unknown worker now exits 2 at the CLI gate.
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("ghost-worker"), "stderr: {stderr}");
}

#[test]
fn submit_test_job_missing_local_marker_fails_with_nfs_default_on() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let export_dir = tmp.path().join("srv-overmind-empty");
    std::fs::create_dir(&export_dir).expect("mkdir");
    let cfg_path = tmp.path().join("overmind.yaml");
    std::fs::write(
        &cfg_path,
        format!(
            r#"master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "{}"
  nfs_host: "localhost"
workers:
  - id: worker-01
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
"#,
            export_dir.display()
        ),
    )
    .expect("write cfg");

    let bin = env!("CARGO_BIN_EXE_overmind");
    let out = std::process::Command::new(bin)
        .arg("--config")
        .arg(&cfg_path)
        .arg("submit-test-job")
        .arg("worker-01")
        // No RabbitMQ here. NFS is default-on in Slice 8, so the
        // pre-dispatch marker read fails BEFORE AMQP and the report
        // surfaces "pre-dispatch marker read failed" via render_one.
        .output()
        .expect("spawn");
    assert_eq!(out.status.code(), Some(1));
    // render_one prints to stdout (the FAIL block) but the marker path
    // appears in the "pre-dispatch marker read failed" line.
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        combined.contains("test-marker.txt") || combined.contains("pre-dispatch marker"),
        "expected master-side preflight error mentioning marker, got: {combined}"
    );
}

// ===== Slice 6: build-tracer =====

#[test]
fn build_tracer_help_documents_context_flag() {
    let out = Command::new(bin())
        .args(["build-tracer", "--help"])
        .output()
        .expect("invoke");
    assert!(
        out.status.success(),
        "exit: {:?}\nstderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    let body = String::from_utf8(out.stdout).expect("utf8");
    assert!(
        body.contains("--context"),
        "expected --context in help, got: {body}"
    );
}

#[test]
fn build_tracer_without_config_returns_exit_2() {
    // The CLI's --config default is /etc/overmind/config.yaml. On a CI
    // box that path doesn't exist, so loading it must fail with the
    // usage-error exit code (2). We point at a deliberately missing
    // file so behaviour is identical wherever the test runs.
    let dir = tempfile::tempdir().expect("tempdir");
    let cfg = dir.path().join("does-not-exist.yaml");
    let out = Command::new(bin())
        .args(["--config", cfg.to_str().expect("utf8 path"), "build-tracer"])
        .output()
        .expect("invoke");
    assert_eq!(
        out.status.code(),
        Some(2),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn install_sh_service_dirs_includes_registry_path() {
    let body = std::fs::read_to_string("../../scripts/install.sh").expect("read install.sh");
    assert!(
        body.contains("/var/lib/overmind/registry"),
        "install.sh must create /var/lib/overmind/registry"
    );
    // Lock that it's inside the SERVICE_DIRS array (not just a comment).
    let svc_idx = body.find("SERVICE_DIRS=(").expect("SERVICE_DIRS array");
    let close_idx = body[svc_idx..].find(')').expect("closing paren");
    let block = &body[svc_idx..svc_idx + close_idx];
    assert!(
        block.contains("/var/lib/overmind/registry"),
        "/var/lib/overmind/registry must be inside SERVICE_DIRS"
    );
}

#[test]
fn install_sh_step_10_5_default_config_exists() {
    let body = std::fs::read_to_string("../../scripts/install.sh").expect("read install.sh");
    assert!(
        body.contains("step_10_5_default_config()"),
        "missing step_10_5_default_config"
    );
    assert!(
        body.contains("DEFAULT_CONFIG_DST=/etc/overmind/config.yaml"),
        "missing DEFAULT_CONFIG_DST constant"
    );
    // is-done = file exists, so operator edits aren't clobbered.
    assert!(
        body.contains(r#"is_done_10_5() { [[ -f "$DEFAULT_CONFIG_DST" ]]; }"#),
        "is_done_10_5 must short-circuit when config exists"
    );
    // root:overmind 0640 — daemon-readable, world-not-readable (rabbitmq url
    // may carry credentials).
    assert!(
        body.contains(r#"install -m 0640 -o root -g overmind"#),
        "default config must be installed with mode 0640 root:overmind"
    );
    // Required fields the master daemon will read at runtime:
    for needle in [
        r#"bind_addr: "0.0.0.0:8080""#,
        r#"nfs_export: "/srv/overmind""#,
        r#"rabbitmq_url: "amqp://localhost:5672""#,
        r#"database_url: "sqlite:///var/lib/overmind/state.db""#,
        r#"docker_registry: "localhost:5000""#,
        r#"nfs_host: "localhost""#,
        "workers: []",
    ] {
        assert!(
            body.contains(needle),
            "default config heredoc must contain `{needle}`"
        );
    }
}

#[test]
fn install_sh_step_10_5_runs_between_install_unit_and_start_service() {
    let body = std::fs::read_to_string("../../scripts/install.sh").expect("read install.sh");
    let main_pos = body.find("\nmain() {").expect("main() exists");
    let main_body = &body[main_pos..];
    let unit = main_body.find("install-unit").expect("step 10 in main");
    let cfg = main_body.find("default-config").expect("step 10.5 in main");
    let start = main_body.find("start-service").expect("step 11 in main");
    assert!(
        unit < cfg && cfg < start,
        "ordering must be: install-unit < default-config < start-service (unit={unit}, cfg={cfg}, start={start})"
    );
}

#[test]
fn install_sh_step_11_5_build_tracer_exists() {
    let body = std::fs::read_to_string("../../scripts/install.sh").expect("read install.sh");
    assert!(
        body.contains("step_11_5_build_tracer()"),
        "missing step_11_5_build_tracer"
    );
    // Always-run semantics (docker build is cheap when cached).
    assert!(
        body.contains("is_done_11_5() { return 1; }"),
        "is_done_11_5 must always return 1 (always-run)"
    );
    // Readiness poll.
    assert!(
        body.contains("http://localhost:5000/v2/_catalog"),
        "step must poll /v2/_catalog"
    );
    // Build invoked as overmind user.
    assert!(
        body.contains("sudo -u overmind env") && body.contains("build-tracer"),
        "step must run `overmind build-tracer` as the overmind user"
    );
    // Catalog sanity check.
    assert!(
        body.contains(r#""overmind/tracer""#),
        "step must verify the catalog lists overmind/tracer"
    );
}

#[test]
fn install_sh_step_11_5_runs_between_start_service_and_finalize() {
    let body = std::fs::read_to_string("../../scripts/install.sh").expect("read install.sh");
    let main_pos = body.find("\nmain() {").expect("main() exists");
    let main_body = &body[main_pos..];
    let start = main_body.find("start-service").expect("step 11 in main");
    let build = main_body.find("build-tracer").expect("step 11.5 in main");
    let finalize = main_body.find("finalize").expect("step 12 in main");
    assert!(
        start < build && build < finalize,
        "ordering must be: start-service < build-tracer < finalize"
    );
}

#[test]
fn overmind_service_requires_docker_service() {
    let body =
        std::fs::read_to_string("../../systemd/overmind.service").expect("read overmind.service");
    let requires_line = body
        .lines()
        .find(|l| l.starts_with("Requires="))
        .expect("Requires= directive present");
    assert!(
        requires_line.contains("docker.service"),
        "Requires= must list docker.service; got: {requires_line}"
    );
    // After= keeps docker.service for ordering — slice 5 already had this.
    let after_line = body
        .lines()
        .find(|l| l.starts_with("After="))
        .expect("After= directive present");
    assert!(
        after_line.contains("docker.service"),
        "After= must keep docker.service for ordering; got: {after_line}"
    );
}

#[test]
fn install_sh_finalize_banner_documents_registry() {
    let body = std::fs::read_to_string("../../scripts/install.sh").expect("read install.sh");
    assert!(
        body.contains("Private registry:"),
        "finalize banner must include 'Private registry:' section"
    );
    assert!(
        body.contains("/v2/_catalog"),
        "finalize banner must point operators at the verification curl"
    );
    assert!(
        body.contains("private overlay network's ACL"),
        "finalize banner must mention operator network ACL responsibility"
    );
}

#[test]
fn overmind_service_pins_umask_0027() {
    let unit = include_str!("../../../systemd/overmind.service");
    assert!(
        unit.lines().any(|l| l.trim() == "UMask=0027"),
        "systemd/overmind.service must set UMask=0027 (D38). Current unit:\n{unit}"
    );
}

// ===== Slice 8: verify-phase-1 + submit-test-job --no-assert-* flags =====

#[test]
fn verify_phase_1_help_text_mentions_exit_criterion() {
    let cfg = write_tmp_config(MINIMAL_CONFIG);
    let out = Command::new(bin())
        .args([
            "--config",
            cfg.path().to_str().unwrap(),
            "verify-phase-1",
            "--help",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "exit: {:?}, stderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let lower = stdout.to_lowercase();
    assert!(
        lower.contains("phase 1") || lower.contains("verify"),
        "help text should mention Phase 1 / verify; got:\n{stdout}"
    );
}

#[test]
fn submit_test_job_unknown_worker_exits_2() {
    let cfg = write_tmp_config(MINIMAL_CONFIG);
    let out = Command::new(bin())
        .args([
            "--config",
            cfg.path().to_str().unwrap(),
            "submit-test-job",
            "nonexistent-worker",
        ])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "expected exit 2 for unknown worker; got status {:?}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("unknown worker-id"), "stderr: {stderr}");
}

#[test]
fn verify_phase_1_unknown_worker_exits_2() {
    let cfg = write_tmp_config(MINIMAL_CONFIG);
    let out = Command::new(bin())
        .args([
            "--config",
            cfg.path().to_str().unwrap(),
            "verify-phase-1",
            "ghost",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("unknown worker-id"), "stderr: {stderr}");
}

#[test]
fn verify_phase_1_disabled_worker_exits_2() {
    let cfg = write_tmp_config(
        r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///tmp/state.db"
  docker_registry: "master.tailnet:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers:
  - id: worker-01
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: false
"#,
    );
    let out = Command::new(bin())
        .args([
            "--config",
            cfg.path().to_str().unwrap(),
            "verify-phase-1",
            "worker-01",
        ])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "expected exit 2 for disabled worker; got status {:?}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("is disabled"), "stderr: {stderr}");
}

#[test]
fn verify_phase_1_empty_cluster_exits_2() {
    let empty_cfg = write_tmp_config(
        r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///tmp/state.db"
  docker_registry: "master.tailnet:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers: []
"#,
    );
    let out = Command::new(bin())
        .args([
            "--config",
            empty_cfg.path().to_str().unwrap(),
            "verify-phase-1",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("no enabled workers"), "stderr: {stderr}");
}

#[test]
fn sync_accounts_cli_syncs_and_reports_counts() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("state.db");
    let cfg = dir.path().join("c.yaml");
    std::fs::write(
        &cfg,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{}\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\naccounts:\n  - account_id: acct-a\n    alias: Alpha\n    group: team-a\n    provider: claude\n    credential_ref: env:ACCT_A\n    enabled: true\n    weight: 1\n",
            db.display()
        ),
    )
    .unwrap();
    let out = Command::new(bin())
        .arg("--config")
        .arg(&cfg)
        .arg("sync-accounts")
        .output()
        .expect("spawn overmind sync-accounts");
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("created=1"), "stdout: {stdout}");
}

// ===== Issue 60 Task 8: cooldown-clear CLI verb =====

/// cooldown-clear over a pre-seeded active cooldown prints a sanitized
/// "cleared" line and exits 0.
#[test]
fn cooldown_clear_cleared_exits_0_with_cleared_line() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("state.db");
    let cfg_path = dir.path().join("c.yaml");
    let db_url = format!("sqlite://{}", db.display());

    // Write config with the temp DB path and one account.
    std::fs::write(
        &cfg_path,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{db}\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\n  nfs_host: \"localhost\"\nworkers: []\naccounts:\n  - account_id: seed-acct\n    alias: Seed\n    group: team-seed\n    provider: claude\n    credential_ref: env:SEED\n    enabled: true\n    weight: 1\n",
            db = db.display(),
        ),
    )
    .unwrap();

    // Seed the DB: open a StateStore, sync the account, record a cooldown.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let store = overmind::state::StateStore::open(&db_url).await.unwrap();
        store
            .sync_accounts(
                &[overmind::accounts::AccountSnapshotInput {
                    account_id: "seed-acct".to_string(),
                    alias: "Seed".to_string(),
                    group: "team-seed".to_string(),
                    provider: "claude".to_string(),
                    credential_ref: "env:SEED".to_string(),
                    enabled: true,
                    weight: 1,
                    max_concurrent_leases: 1,
                }],
                overmind::accounts::AuditActorKind::Master,
                "2026-05-18T00:00:00Z",
            )
            .await
            .unwrap();
        store
            .record_cooldown(
                &overmind::token_classifier::CooldownRecordInput {
                    account_id: "seed-acct".to_string(),
                    provider: "claude".to_string(),
                    classifier_reason: "rate_limited".to_string(),
                    confidence: "high".to_string(),
                    source: "http_status".to_string(),
                    stage_attempt_id: None,
                    cooldown_started_at: "2026-05-18T00:00:00Z".to_string(),
                    // far-future until so it is still active at clear time
                    cooldown_until: "2099-01-01T00:00:00Z".to_string(),
                    clamp_evidence: None,
                },
                None,
                "2026-05-18T00:00:00Z",
            )
            .await
            .unwrap();
    });

    // Invoke the CLI: cooldown-clear --account seed-acct
    let out = Command::new(bin())
        .arg("--config")
        .arg(&cfg_path)
        .arg("cooldown-clear")
        .arg("--account")
        .arg("seed-acct")
        .output()
        .expect("spawn overmind cooldown-clear");

    assert!(
        out.status.success(),
        "expected exit 0; stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.contains("cleared"),
        "stdout should contain 'cleared'; got: {stdout:?}"
    );
}

/// cooldown-clear when no active cooldown exists prints "no active cooldown"
/// and exits 0.
#[test]
fn cooldown_clear_no_active_cooldown_exits_0() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("state.db");
    let cfg_path = dir.path().join("c.yaml");
    let db_url = format!("sqlite://{}", db.display());

    std::fs::write(
        &cfg_path,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{db}\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\n  nfs_host: \"localhost\"\nworkers: []\naccounts:\n  - account_id: no-cd-acct\n    alias: NoCooldown\n    group: team-x\n    provider: claude\n    credential_ref: env:TOK\n    enabled: true\n    weight: 1\n",
            db = db.display(),
        ),
    )
    .unwrap();

    // Seed the DB: sync account but record NO cooldown.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let store = overmind::state::StateStore::open(&db_url).await.unwrap();
        store
            .sync_accounts(
                &[overmind::accounts::AccountSnapshotInput {
                    account_id: "no-cd-acct".to_string(),
                    alias: "NoCooldown".to_string(),
                    group: "team-x".to_string(),
                    provider: "claude".to_string(),
                    credential_ref: "env:TOK".to_string(),
                    enabled: true,
                    weight: 1,
                    max_concurrent_leases: 1,
                }],
                overmind::accounts::AuditActorKind::Master,
                "2026-05-18T00:00:00Z",
            )
            .await
            .unwrap();
    });

    let out = Command::new(bin())
        .arg("--config")
        .arg(&cfg_path)
        .arg("cooldown-clear")
        .arg("--account")
        .arg("no-cd-acct")
        .output()
        .expect("spawn overmind cooldown-clear");

    assert!(
        out.status.success(),
        "expected exit 0; stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.contains("no active cooldown"),
        "stdout should contain 'no active cooldown'; got: {stdout:?}"
    );
}

// ===== Issue 61 Task 7: select-account diagnostic CLI verb =====

/// select-account over a two-account inventory prints the sanitized
/// selection summary (alias/group only — never the raw account_id) and
/// exits 0.
#[test]
fn select_account_cli_prints_summary_and_exits_0() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("state.db");
    let cfg_path = dir.path().join("c.yaml");
    let db_url = format!("sqlite://{}", db.display());

    std::fs::write(
        &cfg_path,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{db}\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\n  nfs_host: \"localhost\"\nworkers: []\naccounts:\n  - account_id: acct-a\n    alias: Alpha\n    group: team-a\n    provider: claude\n    credential_ref: env:ACCT_A\n    enabled: true\n    weight: 1\n  - account_id: acct-b\n    alias: Bravo\n    group: team-b\n    provider: claude\n    credential_ref: env:ACCT_B\n    enabled: true\n    weight: 1\n",
            db = db.display(),
        ),
    )
    .unwrap();

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let store = overmind::state::StateStore::open(&db_url).await.unwrap();
        store
            .sync_accounts(
                &[
                    overmind::accounts::AccountSnapshotInput {
                        account_id: "acct-a".to_string(),
                        alias: "Alpha".to_string(),
                        group: "team-a".to_string(),
                        provider: "claude".to_string(),
                        credential_ref: "env:ACCT_A".to_string(),
                        enabled: true,
                        weight: 1,
                        max_concurrent_leases: 1,
                    },
                    overmind::accounts::AccountSnapshotInput {
                        account_id: "acct-b".to_string(),
                        alias: "Bravo".to_string(),
                        group: "team-b".to_string(),
                        provider: "claude".to_string(),
                        credential_ref: "env:ACCT_B".to_string(),
                        enabled: true,
                        weight: 1,
                        max_concurrent_leases: 1,
                    },
                ],
                overmind::accounts::AuditActorKind::Master,
                "2026-05-18T00:00:00Z",
            )
            .await
            .unwrap();
    });

    let out = Command::new(bin())
        .arg("--config")
        .arg(&cfg_path)
        .arg("select-account")
        .arg("--issue")
        .arg("61")
        .arg("--stage")
        .arg("execute")
        .output()
        .expect("spawn overmind select-account");

    assert!(
        out.status.success(),
        "expected exit 0; stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    // sanitize_selection_summary emits: selected= eligible= excluded= policy= diversity=
    assert!(
        stdout.contains("policy="),
        "stdout should contain 'policy='; got: {stdout:?}"
    );
    assert!(
        stdout.contains("eligible="),
        "stdout should contain 'eligible='; got: {stdout:?}"
    );
    assert!(
        stdout.contains("diversity="),
        "stdout should contain 'diversity='; got: {stdout:?}"
    );
    // The raw account_id must NEVER reach stdout — alias/group only.
    assert!(
        !stdout.contains("acct-a"),
        "stdout must not expose raw account_id acct-a; got: {stdout:?}"
    );
    assert!(
        !stdout.contains("acct-b"),
        "stdout must not expose raw account_id acct-b; got: {stdout:?}"
    );
}

/// select-account with the only account disabled yields a sanitized
/// no-selection summary (selected=none) and still exits 0.
#[test]
fn select_account_cli_no_eligible_exits_0() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("state.db");
    let cfg_path = dir.path().join("c.yaml");
    let db_url = format!("sqlite://{}", db.display());

    std::fs::write(
        &cfg_path,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{db}\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\n  nfs_host: \"localhost\"\nworkers: []\naccounts:\n  - account_id: off-acct\n    alias: Offline\n    group: team-off\n    provider: claude\n    credential_ref: env:OFF\n    enabled: false\n    weight: 1\n",
            db = db.display(),
        ),
    )
    .unwrap();

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let store = overmind::state::StateStore::open(&db_url).await.unwrap();
        store
            .sync_accounts(
                &[overmind::accounts::AccountSnapshotInput {
                    account_id: "off-acct".to_string(),
                    alias: "Offline".to_string(),
                    group: "team-off".to_string(),
                    provider: "claude".to_string(),
                    credential_ref: "env:OFF".to_string(),
                    enabled: false,
                    weight: 1,
                    max_concurrent_leases: 1,
                }],
                overmind::accounts::AuditActorKind::Master,
                "2026-05-18T00:00:00Z",
            )
            .await
            .unwrap();
    });

    let out = Command::new(bin())
        .arg("--config")
        .arg(&cfg_path)
        .arg("select-account")
        .arg("--issue")
        .arg("61")
        .arg("--stage")
        .arg("execute")
        .output()
        .expect("spawn overmind select-account");

    assert!(
        out.status.success(),
        "expected exit 0; stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.contains("selected=none"),
        "stdout should contain 'selected=none'; got: {stdout:?}"
    );
    assert!(
        !stdout.contains("off-acct"),
        "stdout must not expose raw account_id off-acct; got: {stdout:?}"
    );
}

/// `dispatch-once` runs ONE deterministic parallel-dispatch round over a
/// fake `gh` (slug + two ready candidates), prints the sanitized dispatch
/// summary, and exits 0 — never leaking a raw account_id to stdout.
#[test]
fn dispatch_once_cli_prints_summary_and_exits_0() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("state.db");
    let cfg_path = dir.path().join("c.yaml");
    let db_url = format!("sqlite://{}", db.display());

    std::fs::write(
        &cfg_path,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{db}\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\n  nfs_host: \"localhost\"\nworkers:\n  - id: worker-01\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 2\n    enabled: true\naccounts:\n  - account_id: acct-a\n    alias: Alpha\n    group: team-a\n    provider: claude\n    credential_ref: env:ACCT_A\n    enabled: true\n    weight: 1\n  - account_id: acct-b\n    alias: Bravo\n    group: team-b\n    provider: claude\n    credential_ref: env:ACCT_B\n    enabled: true\n    weight: 1\n",
            db = db.display(),
        ),
    )
    .unwrap();

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let store = overmind::state::StateStore::open(&db_url).await.unwrap();
        store
            .sync_accounts(
                &[
                    overmind::accounts::AccountSnapshotInput {
                        account_id: "acct-a".to_string(),
                        alias: "Alpha".to_string(),
                        group: "team-a".to_string(),
                        provider: "claude".to_string(),
                        credential_ref: "env:ACCT_A".to_string(),
                        enabled: true,
                        weight: 1,
                        max_concurrent_leases: 1,
                    },
                    overmind::accounts::AccountSnapshotInput {
                        account_id: "acct-b".to_string(),
                        alias: "Bravo".to_string(),
                        group: "team-b".to_string(),
                        provider: "claude".to_string(),
                        credential_ref: "env:ACCT_B".to_string(),
                        enabled: true,
                        weight: 1,
                        max_concurrent_leases: 1,
                    },
                ],
                overmind::accounts::AuditActorKind::Master,
                "2026-05-19T00:00:00Z",
            )
            .await
            .unwrap();
    });

    // Fake `gh`, first on PATH: `repo view` -> slug; `issue list
    // --label ready-for-agent ... --jq .[].number` -> two issue
    // numbers; anything else -> exit 0. (Mirrors slice51_e2e.sh.)
    let bin_dir = dir.path().join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let gh_path = bin_dir.join("gh");
    std::fs::write(
        &gh_path,
        r#"#!/usr/bin/env bash
set -euo pipefail
if [[ "${1:-}" == "repo" && "${2:-}" == "view" ]]; then
  echo "Ciscodefran/overmind"; exit 0
fi
if [[ "${1:-}" == "issue" && "${2:-}" == "list" ]]; then
  # The #145 dependency-reconcile preflight scans labels with --json (no
  # --jq) and JSON-decodes the result -> return an empty JSON array.
  # The #62 ready-candidate query uses --jq .[].number -> return numbers.
  if [[ "$*" == *"--jq"* ]]; then printf '501\n502\n'; else printf '[]'; fi
  exit 0
fi
exit 0
"#,
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perm = std::fs::metadata(&gh_path).unwrap().permissions();
        perm.set_mode(0o755);
        std::fs::set_permissions(&gh_path, perm).unwrap();
    }
    let repo_dir = dir.path().join("repo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    let orig_path = std::env::var("PATH").unwrap_or_default();
    let new_path = format!("{}:{}", bin_dir.display(), orig_path);

    let out = Command::new(bin())
        .env("PATH", &new_path)
        .arg("--config")
        .arg(&cfg_path)
        .arg("dispatch-once")
        .arg("--repo-path")
        .arg(&repo_dir)
        .output()
        .expect("spawn overmind dispatch-once");

    assert!(
        out.status.success(),
        "expected exit 0; stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    // sanitize_dispatch_summary emits: started= skipped= no_eligible=
    // queued= lane_capacity= in_flight_before= started:[...]
    assert!(
        stdout.contains("started="),
        "stdout should contain 'started='; got: {stdout:?}"
    );
    assert!(
        stdout.contains("queued="),
        "stdout should contain 'queued='; got: {stdout:?}"
    );
    assert!(
        stdout.contains("lane_capacity="),
        "stdout should contain 'lane_capacity='; got: {stdout:?}"
    );
    // The raw account_id must NEVER reach stdout — alias/group only.
    assert!(
        !stdout.contains("acct-a"),
        "stdout must not expose raw account_id acct-a; got: {stdout:?}"
    );
    assert!(
        !stdout.contains("acct-b"),
        "stdout must not expose raw account_id acct-b; got: {stdout:?}"
    );
}

// ===== Issue 64 Task 3: manual account CLI verbs =====

fn seed_one_account_cfg(dir: &std::path::Path, account_id: &str) -> std::path::PathBuf {
    let db = dir.join("state.db");
    let cfg_path = dir.join("c.yaml");
    let db_url = format!("sqlite://{}", db.display());
    std::fs::write(
        &cfg_path,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{db}\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\n  nfs_host: \"localhost\"\nworkers: []\naccounts:\n  - account_id: {account_id}\n    alias: Seed\n    group: team-seed\n    provider: claude\n    credential_ref: env:SEED\n    enabled: true\n    weight: 1\n",
            db = db.display(),
        ),
    )
    .unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let aid = account_id.to_string();
    rt.block_on(async move {
        let store = overmind::state::StateStore::open(&db_url).await.unwrap();
        store
            .sync_accounts(
                &[overmind::accounts::AccountSnapshotInput {
                    account_id: aid,
                    alias: "Seed".to_string(),
                    group: "team-seed".to_string(),
                    provider: "claude".to_string(),
                    credential_ref: "env:SEED".to_string(),
                    enabled: true,
                    weight: 1,
                    max_concurrent_leases: 1,
                }],
                overmind::accounts::AuditActorKind::Master,
                "2026-05-19T00:00:00Z",
            )
            .await
            .unwrap();
    });
    cfg_path
}

#[test]
fn account_disable_then_enable_exit_0_with_lines() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = seed_one_account_cfg(dir.path(), "seed-acct");

    let out = Command::new(bin())
        .arg("--config")
        .arg(&cfg_path)
        .arg("account-disable")
        .arg("--account")
        .arg("seed-acct")
        .output()
        .expect("spawn overmind account-disable");
    assert!(
        out.status.success(),
        "expected exit 0; stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let s = String::from_utf8(out.stdout).unwrap();
    assert!(s.contains("disabled"), "stdout: {s:?}");

    let out2 = Command::new(bin())
        .arg("--config")
        .arg(&cfg_path)
        .arg("account-enable")
        .arg("--account")
        .arg("seed-acct")
        .output()
        .expect("spawn overmind account-enable");
    assert!(out2.status.success());
    let s2 = String::from_utf8(out2.stdout).unwrap();
    assert!(s2.contains("enabled"), "stdout: {s2:?}");
}

#[test]
fn account_disable_idempotent_unchanged_exits_0() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = seed_one_account_cfg(dir.path(), "seed-acct");
    // enable on an already-enabled account -> Unchanged, exit 0.
    let out = Command::new(bin())
        .arg("--config")
        .arg(&cfg_path)
        .arg("account-enable")
        .arg("--account")
        .arg("seed-acct")
        .output()
        .expect("spawn overmind account-enable");
    assert!(out.status.success());
    let s = String::from_utf8(out.stdout).unwrap();
    assert!(s.contains("unchanged"), "stdout: {s:?}");
}

#[test]
fn account_reset_health_exits_0() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = seed_one_account_cfg(dir.path(), "seed-acct");
    let out = Command::new(bin())
        .arg("--config")
        .arg(&cfg_path)
        .arg("account-reset-health")
        .arg("--account")
        .arg("seed-acct")
        .output()
        .expect("spawn overmind account-reset-health");
    assert!(
        out.status.success(),
        "expected exit 0; stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let s = String::from_utf8(out.stdout).unwrap();
    assert!(s.contains("reset-health"), "stdout: {s:?}");
}

// ===== Issue 72 Task 6: reconcile-dispatch CLI exit-code tests =====

/// Install a fake `gh` first on PATH: `repo view` → a slug, `pr list` →
/// `[]`, anything else → exit 0. Returns (shim_bin_dir, repo_dir).
/// Mirrors crates/master/tests/cli.rs:1538-1564 (proven in the
/// dispatch-once CLI test).
fn install_fake_gh(dir: &std::path::Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let bin_dir = dir.join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let gh_path = bin_dir.join("gh");
    std::fs::write(
        &gh_path,
        r#"#!/usr/bin/env bash
set -euo pipefail
if [[ "${1:-}" == "repo" && "${2:-}" == "view" ]]; then
  echo "Ciscodefran/overmind"; exit 0
fi
if [[ "${1:-}" == "pr" && "${2:-}" == "list" ]]; then
  echo '[]'; exit 0
fi
exit 0
"#,
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perm = std::fs::metadata(&gh_path).unwrap().permissions();
        perm.set_mode(0o755);
        std::fs::set_permissions(&gh_path, perm).unwrap();
    }
    let repo_dir = dir.join("repo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    (bin_dir, repo_dir)
}

#[test]
fn reconcile_dispatch_infra_error_on_missing_db_exits_1() {
    // DB open error (parent path is a file, so create_dir_all fails) ⇒
    // infra error ⇒ exit 1 (mirrors select-account / dispatch-once
    // infra-failure convention). The DB error fires BEFORE
    // GhWorkpadStore::from_repo_path is ever reached (no fake gh needed).
    let tmp = tempfile::tempdir().unwrap();
    // Create a FILE at "nope" so that StateStore::open's create_dir_all
    // fails with EEXIST (the path exists as a file, not a directory).
    std::fs::write(tmp.path().join("nope"), b"not-a-dir").unwrap();
    let cfg = tmp.path().join("cfg.yaml");
    std::fs::write(
        &cfg,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{}/nope/state.db\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\n  nfs_host: \"localhost\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\n",
            tmp.path().display()
        ),
    )
    .unwrap();
    // No fake gh needed: the DB-open infra error fires (exit 1)
    // BEFORE GhWorkpadStore::from_repo_path is ever reached.
    let out = std::process::Command::new(bin())
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "reconcile-dispatch",
            "--issue",
            "1",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "DB open error ⇒ infra exit 1");
}

#[test]
fn reconcile_dispatch_clean_issue_exits_0() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("state.db");
    let cfg = tmp.path().join("cfg.yaml");
    std::fs::write(
        &cfg,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{}\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\n  nfs_host: \"localhost\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\n",
            db.display()
        ),
    )
    .unwrap();
    // Pre-create + migrate the DB so it is a clean store with no jobs
    // (open() runs migrations); a never-claimed issue ⇒ Proceed ⇒ exit 0.
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let url = format!("sqlite://{}", db.display());
        overmind::state::StateStore::open(&url).await.unwrap();
    });
    // Patch 4: fake `gh` (repo view → slug, pr list → []) first on PATH
    // so GhWorkpadStore::from_repo_path succeeds in a remote-less tmp.
    let (bin_dir, repo_dir) = install_fake_gh(tmp.path());
    let orig_path = std::env::var("PATH").unwrap_or_default();
    let new_path = format!("{}:{}", bin_dir.display(), orig_path);
    let out = std::process::Command::new(bin())
        .env("PATH", &new_path)
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "reconcile-dispatch",
            "--issue",
            "12345",
            "--repo-path",
            repo_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "clean issue ⇒ Proceed ⇒ exit 0");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("proceed"), "prints the decision: {stdout}");
}

#[test]
fn reconcile_dispatch_gated_issue_exits_2() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("state.db");
    let cfg = tmp.path().join("cfg.yaml");
    std::fs::write(
        &cfg,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{}\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\n  nfs_host: \"localhost\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\n",
            db.display()
        ),
    )
    .unwrap();
    // Seed an `executing` prior job for issue 999 ⇒ Blocked ⇒ exit 2.
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let url = format!("sqlite://{}", db.display());
        let store = overmind::state::StateStore::open(&url).await.unwrap();
        store
            .claim_job(&overmind::state::JobRow {
                job_id: "job-999".into(),
                attempt_id: "job-999-1".into(),
                issue_number: 999,
                state: "executing".into(),
                workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
                workflow_hash: "deadbeef".into(),
                account: "acct-seed".into(),
                lane: "lane-0".into(),
                stage: "execute".into(),
                workpad_comment_id: "1009".into(),
                created_at: "2026-05-19T00:00:00.000Z".into(),
                updated_at: "2026-05-19T00:00:00.000Z".into(),
                worktree_path: None,
                container_id: None,
                stage_output_path: None,
                branch_name: Some("overmind/issue-999".into()),
                pr_number: None,
                pr_url: None,
                last_heartbeat_at: None,
            })
            .await
            .unwrap();
    });
    // Patch 4: fake `gh` (repo view → slug, pr list → []) first on PATH
    // so GhWorkpadStore::from_repo_path succeeds in a remote-less tmp.
    let (bin_dir, repo_dir) = install_fake_gh(tmp.path());
    let orig_path = std::env::var("PATH").unwrap_or_default();
    let new_path = format!("{}:{}", bin_dir.display(), orig_path);
    let out = std::process::Command::new(bin())
        .env("PATH", &new_path)
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "reconcile-dispatch",
            "--issue",
            "999",
            "--repo-path",
            repo_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "gated decision ⇒ exit 2");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("blocked"),
        "prints the gating decision: {stderr}"
    );
}

// ---------------------------------------------------------------------------
// Issue 73 Task 6: `recover-restart` CLI verb. Mirrors the reconcile-dispatch
// CLI idiom (cfg YAML + StateStore::open seed + install_fake_gh PATH shim +
// bin()). The verb runs a reconciliation pass over every non-terminal job
// BEFORE normal dispatch and APPLIES the safe durable next state. Exit 0
// clean, 2 on needs-attention OR bad config, 1 on runtime/DB/slug infra.
// ---------------------------------------------------------------------------

#[test]
fn recover_restart_infra_error_on_missing_db_exits_1() {
    // DB open error (parent path is a file, so create_dir_all fails) ⇒
    // infra error ⇒ exit 1, mirroring reconcile-dispatch. The DB-open
    // failure fires BEFORE GhWorkpadStore::from_repo_path is reached, so
    // no fake gh is needed.
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("nope"), b"not-a-dir").unwrap();
    let cfg = tmp.path().join("cfg.yaml");
    std::fs::write(
        &cfg,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{}/nope/state.db\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\n  nfs_host: \"localhost\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\n",
            tmp.path().display()
        ),
    )
    .unwrap();
    let out = std::process::Command::new(bin())
        .args(["--config", cfg.to_str().unwrap(), "recover-restart"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "DB open error ⇒ infra exit 1");
}

#[test]
fn recover_restart_clean_pass_exits_0() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("state.db");
    let cfg = tmp.path().join("cfg.yaml");
    std::fs::write(
        &cfg,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{}\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\n  nfs_host: \"localhost\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\n",
            db.display()
        ),
    )
    .unwrap();
    // Pre-create + migrate the DB so it is a clean store with no
    // non-terminal jobs (open() runs migrations); a clean job set ⇒
    // zero needs-attention ⇒ exit 0.
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let url = format!("sqlite://{}", db.display());
        overmind::state::StateStore::open(&url).await.unwrap();
    });
    let (bin_dir, repo_dir) = install_fake_gh(tmp.path());
    let orig_path = std::env::var("PATH").unwrap_or_default();
    let new_path = format!("{}:{}", bin_dir.display(), orig_path);
    let out = std::process::Command::new(bin())
        .env("PATH", &new_path)
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "recover-restart",
            "--repo-path",
            repo_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "clean job set ⇒ zero needs-attention ⇒ exit 0"
    );
}

#[test]
fn recover_restart_needs_attention_exits_2() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("state.db");
    let cfg = tmp.path().join("cfg.yaml");
    std::fs::write(
        &cfg,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{}\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\n  nfs_host: \"localhost\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\n",
            db.display()
        ),
    )
    .unwrap();
    // Seed an `executing` prior job for issue 991 ⇒ #72 Blocked ⇒ #73
    // LeaveAsIs but needs_attention++ ⇒ CLI exit 2.
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let url = format!("sqlite://{}", db.display());
        let store = overmind::state::StateStore::open(&url).await.unwrap();
        store
            .claim_job(&overmind::state::JobRow {
                job_id: "job-991".into(),
                attempt_id: "job-991-1".into(),
                issue_number: 991,
                state: "executing".into(),
                workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
                workflow_hash: "deadbeef".into(),
                account: "acct-seed".into(),
                lane: "lane-0".into(),
                stage: "execute".into(),
                workpad_comment_id: "1009".into(),
                created_at: "2026-05-19T00:00:00.000Z".into(),
                updated_at: "2026-05-19T00:00:00.000Z".into(),
                worktree_path: None,
                container_id: None,
                stage_output_path: None,
                branch_name: Some("overmind/issue-991".into()),
                pr_number: None,
                pr_url: None,
                last_heartbeat_at: None,
            })
            .await
            .unwrap();
    });
    let (bin_dir, repo_dir) = install_fake_gh(tmp.path());
    let orig_path = std::env::var("PATH").unwrap_or_default();
    let new_path = format!("{}:{}", bin_dir.display(), orig_path);
    let out = std::process::Command::new(bin())
        .env("PATH", &new_path)
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "recover-restart",
            "--repo-path",
            repo_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "executing job ⇒ #72 Blocked ⇒ #73 needs-attention ⇒ exit 2"
    );
}

// ---------------------------------------------------------------------------
// Issue 74 Task 6: `recover-workers` CLI verb. Mirrors the recover-restart
// CLI idiom (cfg YAML + StateStore::open seed + install_fake_gh PATH shim +
// bin()). The verb runs a lane-liveness recovery pass over every
// non-terminal job. Exit 0 clean, 2 on needs-attention OR bad config, 1 on
// runtime/DB/slug infra. The #73 recover-restart + #72 reconcile-dispatch
// verbs MUST be unchanged (shared main.rs regression guard).
// ---------------------------------------------------------------------------

#[test]
fn recover_workers_infra_error_on_missing_db_exits_1() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("nope"), b"not-a-dir").unwrap();
    let cfg = tmp.path().join("cfg.yaml");
    std::fs::write(
        &cfg,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{}/nope/state.db\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\n  nfs_host: \"localhost\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\n",
            tmp.path().display()
        ),
    )
    .unwrap();
    let out = std::process::Command::new(bin())
        .args(["--config", cfg.to_str().unwrap(), "recover-workers"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "DB open error => infra exit 1");
}

#[test]
fn recover_workers_clean_pass_exits_0() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("state.db");
    let cfg = tmp.path().join("cfg.yaml");
    std::fs::write(
        &cfg,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{}\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\n  nfs_host: \"localhost\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\n",
            db.display()
        ),
    )
    .unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let url = format!("sqlite://{}", db.display());
        overmind::state::StateStore::open(&url).await.unwrap();
    });
    let (bin_dir, repo_dir) = install_fake_gh(tmp.path());
    let orig_path = std::env::var("PATH").unwrap_or_default();
    let new_path = format!("{}:{}", bin_dir.display(), orig_path);
    let out = std::process::Command::new(bin())
        .env("PATH", &new_path)
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "recover-workers",
            "--repo-path",
            repo_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "clean (no non-terminal jobs) => zero needs-attention => exit 0"
    );
}

#[test]
fn recover_workers_needs_attention_exits_2() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("state.db");
    let cfg = tmp.path().join("cfg.yaml");
    std::fs::write(
        &cfg,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{}\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\n  nfs_host: \"localhost\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\n",
            db.display()
        ),
    )
    .unwrap();
    // An `executing` job with NO heartbeat/lease/worktree => lost worker
    // no-evidence => AttachNeeded => needs_attention => CLI exit 2.
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let url = format!("sqlite://{}", db.display());
        let store = overmind::state::StateStore::open(&url).await.unwrap();
        store
            .claim_job(&overmind::state::JobRow {
                job_id: "job-994".into(),
                attempt_id: "job-994-1".into(),
                issue_number: 994,
                state: "executing".into(),
                workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
                workflow_hash: "deadbeef".into(),
                account: "acct-seed".into(),
                lane: "lane-0".into(),
                stage: "execute".into(),
                workpad_comment_id: "1009".into(),
                created_at: "2026-05-19T00:00:00.000Z".into(),
                updated_at: "2026-05-19T00:00:00.000Z".into(),
                worktree_path: None,
                container_id: None,
                stage_output_path: None,
                branch_name: Some("overmind/issue-994".into()),
                pr_number: None,
                pr_url: None,
                last_heartbeat_at: None,
            })
            .await
            .unwrap();
    });
    let (bin_dir, repo_dir) = install_fake_gh(tmp.path());
    let orig_path = std::env::var("PATH").unwrap_or_default();
    let new_path = format!("{}:{}", bin_dir.display(), orig_path);
    let out = std::process::Command::new(bin())
        .env("PATH", &new_path)
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "recover-workers",
            "--repo-path",
            repo_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "lost-worker no-evidence => AttachNeeded needs-attention => exit 2"
    );
}

#[test]
fn recover_workers_bad_config_exits_2() {
    // A missing config file => config-class error => exit 2 (codebase
    // config-class exit-2 convention, same as recover-restart).
    let out = std::process::Command::new(bin())
        .args(["--config", "/no/such/cfg.yaml", "recover-workers"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "bad config => exit 2");
}

#[test]
fn verify_stage_outputs_infra_error_on_missing_db_exits_1() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("nope"), b"not-a-dir").unwrap();
    let cfg = tmp.path().join("cfg.yaml");
    std::fs::write(
        &cfg,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{}/nope/state.db\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\n  nfs_host: \"localhost\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\n",
            tmp.path().display()
        ),
    )
    .unwrap();
    let out = std::process::Command::new(bin())
        .args(["--config", cfg.to_str().unwrap(), "verify-stage-outputs"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "DB open error => infra exit 1");
}

#[test]
fn verify_stage_outputs_clean_pass_exits_0() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("state.db");
    let cfg = tmp.path().join("cfg.yaml");
    std::fs::write(
        &cfg,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{}\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\n  nfs_host: \"localhost\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\n",
            db.display()
        ),
    )
    .unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let url = format!("sqlite://{}", db.display());
        overmind::state::StateStore::open(&url).await.unwrap();
    });
    let (bin_dir, repo_dir) = install_fake_gh(tmp.path());
    let orig_path = std::env::var("PATH").unwrap_or_default();
    let new_path = format!("{}:{}", bin_dir.display(), orig_path);
    let out = std::process::Command::new(bin())
        .env("PATH", &new_path)
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "verify-stage-outputs",
            "--repo-path",
            repo_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "clean (no non-terminal jobs) => zero needs-attention => exit 0"
    );
}

#[test]
fn verify_stage_outputs_needs_attention_exits_2() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("state.db");
    let cfg = tmp.path().join("cfg.yaml");
    std::fs::write(
        &cfg,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{}\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\n  nfs_host: \"localhost\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\n",
            db.display()
        ),
    )
    .unwrap();
    // An `executing` job with NO stage_output_path => Missing =>
    // needs_attention => CLI exit 2.
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let url = format!("sqlite://{}", db.display());
        let store = overmind::state::StateStore::open(&url).await.unwrap();
        store
            .claim_job(&overmind::state::JobRow {
                job_id: "job-993".into(),
                attempt_id: "job-993-1".into(),
                issue_number: 993,
                state: "executing".into(),
                workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
                workflow_hash: "deadbeef".into(),
                account: "acct-seed".into(),
                lane: "lane-0".into(),
                stage: "execute".into(),
                workpad_comment_id: "1009".into(),
                created_at: "2026-05-19T00:00:00.000Z".into(),
                updated_at: "2026-05-19T00:00:00.000Z".into(),
                worktree_path: None,
                container_id: None,
                stage_output_path: None,
                branch_name: Some("overmind/issue-993".into()),
                pr_number: None,
                pr_url: None,
                last_heartbeat_at: None,
            })
            .await
            .unwrap();
    });
    let (bin_dir, repo_dir) = install_fake_gh(tmp.path());
    let orig_path = std::env::var("PATH").unwrap_or_default();
    let new_path = format!("{}:{}", bin_dir.display(), orig_path);
    let out = std::process::Command::new(bin())
        .env("PATH", &new_path)
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "verify-stage-outputs",
            "--repo-path",
            repo_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "missing stage output => needs-attention => exit 2"
    );
}

#[test]
fn verify_stage_outputs_bad_config_exits_2() {
    let out = std::process::Command::new(bin())
        .args(["--config", "/no/such/cfg.yaml", "verify-stage-outputs"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "bad config => exit 2");
}

#[test]
fn render_pending_attach_infra_error_on_missing_db_exits_1() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("nope"), b"not-a-dir").unwrap();
    let cfg = tmp.path().join("cfg.yaml");
    std::fs::write(
        &cfg,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{}/nope/state.db\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\n  nfs_host: \"localhost\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\n",
            tmp.path().display()
        ),
    )
    .unwrap();
    let out = std::process::Command::new(bin())
        .args(["--config", cfg.to_str().unwrap(), "render-pending-attach"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "DB open error => infra exit 1");
}

#[test]
fn render_pending_attach_clean_pass_exits_0() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("state.db");
    let cfg = tmp.path().join("cfg.yaml");
    std::fs::write(
        &cfg,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{}\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\n  nfs_host: \"localhost\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\n",
            db.display()
        ),
    )
    .unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let url = format!("sqlite://{}", db.display());
        overmind::state::StateStore::open(&url).await.unwrap();
    });
    let (bin_dir, repo_dir) = install_fake_gh(tmp.path());
    let orig_path = std::env::var("PATH").unwrap_or_default();
    let new_path = format!("{}:{}", bin_dir.display(), orig_path);
    let out = std::process::Command::new(bin())
        .env("PATH", &new_path)
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "render-pending-attach",
            "--repo-path",
            repo_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "clean (no non-terminal jobs) => zero needs-attention => exit 0"
    );
}

#[test]
fn render_pending_attach_needs_attention_exits_2() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("state.db");
    let cfg = tmp.path().join("cfg.yaml");
    std::fs::write(
        &cfg,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{}\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\n  nfs_host: \"localhost\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\n",
            db.display()
        ),
    )
    .unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let url = format!("sqlite://{}", db.display());
        let store = overmind::state::StateStore::open(&url).await.unwrap();
        store
            .claim_job(&overmind::state::JobRow {
                job_id: "job-994".into(),
                attempt_id: "job-994-1".into(),
                issue_number: 994,
                state: "blocked".into(),
                workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
                workflow_hash: "deadbeef".into(),
                account: "acct-seed".into(),
                lane: "lane-0".into(),
                stage: "execute".into(),
                workpad_comment_id: "1009".into(),
                created_at: "2026-05-19T00:00:00.000Z".into(),
                updated_at: "2026-05-19T00:00:00.000Z".into(),
                worktree_path: None,
                container_id: None,
                stage_output_path: None,
                branch_name: Some("overmind/issue-994".into()),
                pr_number: None,
                pr_url: None,
                last_heartbeat_at: None,
            })
            .await
            .unwrap();
        store
            .upsert_reconciliation_state(&overmind::state::ReconciliationStateRow {
                job_id: "job-994".into(),
                attempt_id: "job-994-1".into(),
                issue_number: 994,
                claim_state: overmind::reconciliation::JobClaimState::Active,
                lane_state: overmind::reconciliation::LaneState::AttachNeeded,
                decision: overmind::reconciliation::ReconciliationDecision::PendingAttach,
                recovery_action: overmind::reconciliation::RecoveryAction::AttachManually,
                stage: "execute".into(),
                stage_attempt_id: Some("sa-1".into()),
                lease_id: None,
                cooldown_id: None,
                workpad_comment_id: Some("1009".into()),
                branch_name: Some("overmind/issue-994".into()),
                pr_number: None,
                pr_url: None,
                worktree_path: None,
                container_id: None,
                session_id: None,
                reconciled_at: "2026-05-19T00:01:00.000Z".into(),
                created_at: "2026-05-19T00:00:00.000Z".into(),
                updated_at: "2026-05-19T00:01:00.000Z".into(),
            })
            .await
            .unwrap();
    });
    let (bin_dir, repo_dir) = install_fake_gh(tmp.path());
    let orig_path = std::env::var("PATH").unwrap_or_default();
    let new_path = format!("{}:{}", bin_dir.display(), orig_path);
    let out = std::process::Command::new(bin())
        .env("PATH", &new_path)
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "render-pending-attach",
            "--repo-path",
            repo_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "a pending-attach job (degraded against fake gh) => needs-attention => exit 2"
    );
}

#[test]
fn render_pending_attach_bad_config_exits_2() {
    let out = std::process::Command::new(bin())
        .args(["--config", "/no/such/cfg.yaml", "render-pending-attach"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "bad config => exit 2");
}
