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
