use std::process::Command;

fn bin() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_BIN_EXE_overmind"))
}

#[test]
fn version_flag_prints_version_and_exits_zero() {
    let out = Command::new(bin()).arg("--version").output().unwrap();
    assert!(out.status.success(), "expected exit 0, got {:?}", out.status);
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
    assert!(String::from_utf8(out.stdout).unwrap().starts_with("overmind "));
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
