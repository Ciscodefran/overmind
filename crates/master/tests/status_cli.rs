//! Slice 7: `overmind status` queries the state DB and prints the
//! workers table.
//!
//! Uses `std::process::Command` rather than `assert_cmd` to match the
//! existing test infrastructure (the master crate doesn't pull in
//! assert_cmd / predicates).

use std::process::Command;
use std::time::Duration;

use tempfile::TempDir;

fn bin() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_BIN_EXE_overmind"))
}

fn write_config(tmp: &TempDir, db_path: &std::path::Path) -> std::path::PathBuf {
    let cfg = tmp.path().join("config.yaml");
    let body = format!(
        r#"master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite://{}"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers: []
"#,
        db_path.display()
    );
    std::fs::write(&cfg, body).unwrap();
    cfg
}

/// Like `child.wait_timeout`, but only using std. Returns Some(output)
/// on completion, None if the timeout fired (and the child is killed).
fn run_with_timeout(mut cmd: Command, timeout: Duration) -> std::process::Output {
    use std::io::Read as _;
    use std::process::Stdio;
    use std::thread;
    use std::time::Instant;

    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn overmind");

    let start = Instant::now();
    loop {
        match child.try_wait().expect("try_wait") {
            Some(status) => {
                let mut stdout = Vec::new();
                let mut stderr = Vec::new();
                if let Some(mut s) = child.stdout.take() {
                    let _ = s.read_to_end(&mut stdout);
                }
                if let Some(mut s) = child.stderr.take() {
                    let _ = s.read_to_end(&mut stderr);
                }
                return std::process::Output {
                    status,
                    stdout,
                    stderr,
                };
            }
            None => {
                if start.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("overmind status did not exit within {timeout:?}");
                }
                thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

#[test]
fn status_exits_2_when_db_missing() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("never-created.db");
    let cfg = write_config(&tmp, &db_path);

    let mut cmd = Command::new(bin());
    cmd.arg("--config").arg(&cfg).arg("status");
    let out = run_with_timeout(cmd, Duration::from_secs(3));

    assert_eq!(
        out.status.code(),
        Some(2),
        "expected exit 2, got {:?}; stderr={}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("does not exist"),
        "stderr should mention DB does not exist, got: {stderr}"
    );
    assert!(
        stderr.contains("overmind master"),
        "stderr should hint at 'overmind master', got: {stderr}"
    );

    assert!(
        !db_path.exists(),
        "status MUST NOT create the DB file (D49 read-only contract)"
    );
}

#[test]
fn status_prints_empty_table_marker_when_db_exists_but_empty() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("state.db");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let url = format!("sqlite://{}", db_path.display());
        let _s = overmind::state::StateStore::open(&url).await.unwrap();
    });
    let cfg = write_config(&tmp, &db_path);

    let mut cmd = Command::new(bin());
    cmd.arg("--config").arg(&cfg).arg("status");
    let out = run_with_timeout(cmd, Duration::from_secs(3));

    assert!(
        out.status.success(),
        "expected success, got {:?}; stderr={}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("(no workers have reported yet)"),
        "stdout should show empty-table marker, got: {stdout}"
    );
}

#[test]
fn status_json_emits_array_when_db_empty() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("state.db");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let url = format!("sqlite://{}", db_path.display());
        let _s = overmind::state::StateStore::open(&url).await.unwrap();
    });
    let cfg = write_config(&tmp, &db_path);

    let mut cmd = Command::new(bin());
    cmd.arg("--config").arg(&cfg).arg("status").arg("--json");
    let out = run_with_timeout(cmd, Duration::from_secs(3));

    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    let trimmed = stdout.trim();
    assert_eq!(
        trimmed, "[]",
        "expected `[]` for empty DB, got: {trimmed:?}"
    );
}

#[test]
fn status_json_renders_seeded_row() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("state.db");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let url = format!("sqlite://{}", db_path.display());
        let s = overmind::state::StateStore::open(&url).await.unwrap();
        s.upsert_worker(
            "worker-01",
            r#"{"lanes":[{"id":0,"state":"working","job_id":"j1"}],"host":{"cpu_pct":12.4,"mem_used_gb":3.1,"disk_free_gb":84.0},"ts":"2026-05-15T10:00:00.000Z"}"#,
            "2026-05-15T10:00:00.000Z",
        )
        .await
        .unwrap();
    });
    let cfg = write_config(&tmp, &db_path);

    let mut cmd = Command::new(bin());
    cmd.arg("--config").arg(&cfg).arg("status").arg("--json");
    let out = run_with_timeout(cmd, Duration::from_secs(3));

    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.contains("worker-01"),
        "JSON should include worker-01, got: {stdout}"
    );
    assert!(
        stdout.contains("\"stale\":false"),
        "JSON should include stale flag, got: {stdout}"
    );
    assert!(
        stdout.contains("\"cpu_pct\":12.4"),
        "JSON should include host metric cpu_pct, got: {stdout}"
    );
}
