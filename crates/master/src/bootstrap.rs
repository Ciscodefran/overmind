//! Master-side SSH worker bootstrap — spec §3 D1-D16.
//!
//! See `docs/superpowers/specs/2026-05-13-phase-1-slice-4-ssh-worker-bootstrap.md`.

use crate::config::WorkerOs;
use std::fmt;
use std::path::PathBuf;

/// All errors `run_bootstrap` can yield. Each variant maps to a stderr line
/// and an exit code in §12 of the spec.
#[derive(Debug)]
pub enum BootstrapError {
    UnknownWorker { id: String, config_path: PathBuf },
    DisabledWorker { id: String, config_path: PathBuf },
    NonUbuntuConfig { id: String, os: WorkerOs, config_path: PathBuf },
    SshIdentityMissing { path: PathBuf },
    SshIdentityUnreadable { path: PathBuf, source: std::io::Error },
    SshIdentityResolutionFailed { reason: String },
    MasterWorkerBinaryMissing { path: PathBuf },
    ScpFailure { exit_code: Option<i32>, stderr: String },
    SshFailure { ssh_user: String, host: String, exit_code: Option<i32>, stderr: String },
    RemoteStepFailure { worker_id: String, last_step: Option<String>, exit_code: Option<i32> },
    UnitTemplate(String),
    Io(std::io::Error),
}

impl fmt::Display for BootstrapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BootstrapError::UnknownWorker { id, config_path } => {
                write!(f, "unknown worker-id '{id}' in {}", config_path.display())
            }
            BootstrapError::DisabledWorker { id, config_path } => {
                write!(f, "worker '{id}' is disabled in {}", config_path.display())
            }
            BootstrapError::NonUbuntuConfig { id, os, config_path } => {
                write!(
                    f,
                    "worker '{id}' os={os:?}; Slice 4 supports Ubuntu only ({})",
                    config_path.display()
                )
            }
            BootstrapError::SshIdentityMissing { path } => {
                write!(f, "ssh identity '{}' missing", path.display())
            }
            BootstrapError::SshIdentityUnreadable { path, source } => {
                write!(f, "ssh identity '{}' unreadable: {source}", path.display())
            }
            BootstrapError::SshIdentityResolutionFailed { reason } => {
                write!(f, "could not resolve ssh identity: {reason}")
            }
            BootstrapError::MasterWorkerBinaryMissing { path } => {
                write!(f, "master overmind-worker binary at {} is missing", path.display())
            }
            BootstrapError::ScpFailure { exit_code, stderr } => {
                write!(f, "scp failed (exit {exit_code:?}): {}", stderr.trim_end())
            }
            BootstrapError::SshFailure { ssh_user, host, exit_code, stderr } => {
                write!(
                    f,
                    "ssh to {ssh_user}@{host} failed (exit {exit_code:?}): {}",
                    stderr.trim_end()
                )
            }
            BootstrapError::RemoteStepFailure { worker_id, last_step, exit_code } => {
                write!(
                    f,
                    "bootstrap failed for worker '{worker_id}' at step '{}': remote exit {exit_code:?}",
                    last_step.as_deref().unwrap_or("<unknown>")
                )
            }
            BootstrapError::UnitTemplate(msg) => write!(f, "unit template error: {msg}"),
            BootstrapError::Io(e) => write!(f, "io error: {e}"),
        }
    }
}

impl std::error::Error for BootstrapError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            BootstrapError::SshIdentityUnreadable { source, .. } => Some(source),
            BootstrapError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for BootstrapError {
    fn from(e: std::io::Error) -> Self {
        BootstrapError::Io(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn unknown_worker_display_names_the_id_and_path() {
        let e = BootstrapError::UnknownWorker {
            id: "ghost".into(),
            config_path: PathBuf::from("/etc/overmind/config.yaml"),
        };
        let s = format!("{e}");
        assert!(s.contains("unknown worker-id 'ghost'"), "{s}");
        assert!(s.contains("/etc/overmind/config.yaml"), "{s}");
    }

    #[test]
    fn disabled_worker_display_names_the_id_and_path() {
        let e = BootstrapError::DisabledWorker {
            id: "ghost".into(),
            config_path: PathBuf::from("/etc/overmind/config.yaml"),
        };
        let s = format!("{e}");
        assert!(s.contains("worker 'ghost' is disabled"), "{s}");
        assert!(s.contains("/etc/overmind/config.yaml"), "{s}");
    }

    #[test]
    fn non_ubuntu_display_mentions_slice_4_scope() {
        let e = BootstrapError::NonUbuntuConfig {
            id: "mac-01".into(),
            os: WorkerOs::Macos,
            config_path: PathBuf::from("/tmp/cfg.yaml"),
        };
        let s = format!("{e}");
        assert!(s.contains("Slice 4 supports Ubuntu only"), "{s}");
        assert!(s.contains("mac-01"), "{s}");
    }
}
