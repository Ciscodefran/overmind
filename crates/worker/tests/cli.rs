use std::process::Command;

fn bin() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_BIN_EXE_overmind-worker"))
}

#[test]
fn no_args_exits_nonzero_and_mentions_id() {
    let out = Command::new(bin()).output().unwrap();
    assert!(
        !out.status.success(),
        "expected non-zero exit when --id missing, got {:?}",
        out.status
    );
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        combined.contains("--id"),
        "expected output to mention --id, got: {combined}"
    );
}

#[test]
fn help_flag_lists_id_and_master_amqp() {
    let out = Command::new(bin()).arg("--help").output().unwrap();
    assert!(out.status.success(), "--help should exit 0");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.contains("--id"),
        "--help should mention --id, got: {stdout}"
    );
    assert!(
        stdout.contains("--master-amqp"),
        "--help should mention --master-amqp, got: {stdout}"
    );
}

#[test]
fn id_flag_without_value_exits_nonzero() {
    let out = Command::new(bin()).arg("--id").output().unwrap();
    assert!(
        !out.status.success(),
        "expected non-zero exit when --id has no value"
    );
}
