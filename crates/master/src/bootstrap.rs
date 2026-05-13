//! Master-side SSH worker bootstrap — spec §3 D1-D16.
//!
//! See `docs/superpowers/specs/2026-05-13-phase-1-slice-4-ssh-worker-bootstrap.md`.

use crate::config::WorkerOs;
use std::fmt;
use std::path::{Path, PathBuf};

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

/// The vendored systemd unit template (single source of truth — spec §3 D6).
const UNIT_TEMPLATE: &str = include_str!("../../../systemd/overmind-worker.service");

/// Marker tokens the template uses for substitution.
const WORKER_ID_MARKER: &str = "__OVERMIND_WORKER_ID__";
const MASTER_AMQP_MARKER: &str = "__OVERMIND_MASTER_AMQP__";

/// Render the vendored unit template. Substitutes `__OVERMIND_WORKER_ID__`
/// and `__OVERMIND_MASTER_AMQP__`, percent-escapes the AMQP URL (`%` →
/// `%%`) so systemd does not interpret encoded URL components like
/// `/%2f` as unit specifiers. Returns Err if any `__OVERMIND_*__` token
/// remains in the output.
pub fn render_unit_template(worker_id: &str, master_amqp: &str) -> Result<String, BootstrapError> {
    render_unit_template_from(UNIT_TEMPLATE, worker_id, master_amqp)
}

/// Inner helper used by the rendering function and by tests that need to
/// feed a synthetic template (to exercise the leftover-token detector).
fn render_unit_template_from(
    template: &str,
    worker_id: &str,
    master_amqp: &str,
) -> Result<String, BootstrapError> {
    let escaped_amqp = master_amqp.replace('%', "%%");
    let rendered = template
        .replace(WORKER_ID_MARKER, worker_id)
        .replace(MASTER_AMQP_MARKER, &escaped_amqp);
    if let Some(remaining) = find_overmind_marker(&rendered) {
        return Err(BootstrapError::UnitTemplate(format!(
            "unsubstituted marker '{remaining}' in rendered unit"
        )));
    }
    Ok(rendered)
}

/// Scan `text` for any remaining `__OVERMIND_*__` token. Returns the token
/// surrounding string slice if found.
fn find_overmind_marker(text: &str) -> Option<String> {
    let needle = "__OVERMIND_";
    let start = text.find(needle)?;
    let tail = &text[start..];
    let after_prefix = &tail["__OVERMIND_".len()..];
    let end = after_prefix.find("__")?;
    Some(tail[..("__OVERMIND_".len() + end + 2)].to_string())
}

/// Resolve the SSH private key path. Precedence: explicit flag > the
/// `overmind` system user's `~/.ssh/id_ed25519` (located via `getent
/// passwd overmind`). Verifies the resolved path is readable by the
/// calling process.
pub fn resolve_ssh_identity(flag: Option<&Path>) -> Result<PathBuf, BootstrapError> {
    let candidate = match flag {
        Some(p) => p.to_path_buf(),
        None => default_ssh_identity()?,
    };
    if !candidate.exists() {
        return Err(BootstrapError::SshIdentityMissing { path: candidate });
    }
    match std::fs::File::open(&candidate) {
        Ok(_) => Ok(candidate),
        Err(source) => Err(BootstrapError::SshIdentityUnreadable { path: candidate, source }),
    }
}

/// Shell out to `getent passwd overmind` to locate the home directory of
/// the `overmind` system user, then return `<home>/.ssh/id_ed25519`.
fn default_ssh_identity() -> Result<PathBuf, BootstrapError> {
    let out = std::process::Command::new("getent")
        .args(["passwd", "overmind"])
        .output()
        .map_err(|e| BootstrapError::SshIdentityResolutionFailed {
            reason: format!("getent invocation failed: {e}"),
        })?;
    if !out.status.success() {
        return Err(BootstrapError::SshIdentityResolutionFailed {
            reason: format!(
                "getent passwd overmind exited with {:?}; stderr: {}",
                out.status.code(),
                String::from_utf8_lossy(&out.stderr).trim_end()
            ),
        });
    }
    // passwd format: name:passwd:uid:gid:gecos:home:shell
    let line = String::from_utf8_lossy(&out.stdout);
    let home = line
        .split(':')
        .nth(5)
        .ok_or_else(|| BootstrapError::SshIdentityResolutionFailed {
            reason: format!("malformed passwd line: {line:?}"),
        })?
        .trim()
        .to_string();
    if home.is_empty() {
        return Err(BootstrapError::SshIdentityResolutionFailed {
            reason: format!("overmind user has empty home dir: {line:?}"),
        });
    }
    Ok(PathBuf::from(home).join(".ssh").join("id_ed25519"))
}

use crate::config::MasterConfig;
use std::process::ExitCode;

/// Path to the master-side overmind-worker binary that we scp to the
/// worker. Hardcoded for Slice 4; a future slice can make it configurable.
pub const MASTER_WORKER_BIN: &str = "/usr/local/bin/overmind-worker";

/// Master-side entry point for `overmind bootstrap-worker <id>`. Returns
/// the `ExitCode` `main()` should propagate. Master-side fast-fail (no
/// SSH attempt) for unknown / disabled / non-Ubuntu / missing-identity /
/// missing-binary. The actual SSH/scp orchestration is wired in Task 12.
pub async fn run_bootstrap(
    cfg: &MasterConfig,
    worker_id: &str,
    config_path: &Path,
    ssh_identity: Option<&Path>,
) -> ExitCode {
    match run_bootstrap_inner(cfg, worker_id, config_path, ssh_identity).await {
        Ok(code) => code,
        Err(e) => {
            tracing::error!("{e}");
            ExitCode::from(1)
        }
    }
}

async fn run_bootstrap_inner(
    cfg: &MasterConfig,
    worker_id: &str,
    config_path: &Path,
    ssh_identity: Option<&Path>,
) -> Result<ExitCode, BootstrapError> {
    let worker = match cfg.find_worker(worker_id) {
        None => {
            return Err(BootstrapError::UnknownWorker {
                id: worker_id.to_string(),
                config_path: config_path.to_path_buf(),
            });
        }
        Some(w) => w,
    };
    if !worker.enabled {
        return Err(BootstrapError::DisabledWorker {
            id: worker_id.to_string(),
            config_path: config_path.to_path_buf(),
        });
    }
    if worker.os != crate::config::WorkerOs::Ubuntu {
        return Err(BootstrapError::NonUbuntuConfig {
            id: worker_id.to_string(),
            os: worker.os,
            config_path: config_path.to_path_buf(),
        });
    }
    let _identity = resolve_ssh_identity(ssh_identity)?;
    let bin_path = PathBuf::from(MASTER_WORKER_BIN);
    if !bin_path.exists() {
        return Err(BootstrapError::MasterWorkerBinaryMissing { path: bin_path });
    }
    // SSH/scp orchestration is wired in Task 12. For now, return error
    // for the path that reaches this point so the CLI compiles and the
    // fast-fail tests assert their exit codes correctly. Operators who
    // reach this branch will see a follow-up "not yet implemented" line.
    let _ = worker;
    Err(BootstrapError::SshIdentityResolutionFailed {
        reason: "bootstrap-worker SSH/scp orchestration is wired in Task 12 of the Slice 4 plan; this build does not yet execute remote steps".to_string(),
    })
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

    #[test]
    fn render_unit_template_substitutes_placeholders() {
        let out = render_unit_template("worker-01", "amqp://m:5672").unwrap();
        assert!(!out.contains("__OVERMIND_WORKER_ID__"), "marker leaked: {out}");
        assert!(!out.contains("__OVERMIND_MASTER_AMQP__"), "marker leaked: {out}");
        assert!(out.contains("--id worker-01"), "missing worker id substitution: {out}");
        assert!(out.contains("--master-amqp amqp://m:5672"), "missing amqp substitution: {out}");
    }

    #[test]
    fn render_unit_template_rejects_unsubstituted_marker() {
        let template = "Foo=__OVERMIND_WORKER_ID__\nBar=__OVERMIND_LEFTOVER__\n";
        let err = render_unit_template_from(template, "wid", "url").unwrap_err();
        let s = format!("{err}");
        assert!(s.contains("__OVERMIND_LEFTOVER__"), "{s}");
    }

    #[test]
    fn render_unit_template_escapes_percent_in_amqp() {
        let out = render_unit_template("worker-01", "amqp://u:p@h:5672/%2f").unwrap();
        assert!(
            out.contains("--master-amqp amqp://u:p@h:5672/%%2f"),
            "expected %%2f (systemd-escaped), got: {out}"
        );
        let execstart = out.lines().find(|l| l.starts_with("ExecStart=")).unwrap();
        for w in execstart.as_bytes().windows(2) {
            if w[0] == b'%' && w[1].is_ascii_alphabetic() {
                panic!("unescaped systemd specifier '%{}' in: {execstart}", w[1] as char);
            }
        }
    }

    #[test]
    fn render_unit_template_passes_through_amqp_without_percent_unchanged() {
        let out = render_unit_template("worker-01", "amqp://localhost:5672").unwrap();
        assert!(
            out.contains("--master-amqp amqp://localhost:5672"),
            "expected literal pass-through, got: {out}"
        );
    }

    #[test]
    fn render_unit_template_matches_vendored_file() {
        let want = include_str!("../tests/fixtures/overmind-worker.rendered");
        let got = render_unit_template("worker-test", "amqp://broker:5672").unwrap();
        assert_eq!(got, want, "rendered output drifted from golden fixture");
    }
}
