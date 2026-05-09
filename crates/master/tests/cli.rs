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
