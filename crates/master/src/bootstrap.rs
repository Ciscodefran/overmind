//! Master-side SSH worker bootstrap — spec §3 D1-D16.
//!
//! See `docs/superpowers/specs/2026-05-13-phase-1-slice-4-ssh-worker-bootstrap.md`.

use crate::config::WorkerOs;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// All errors `run_bootstrap` can yield. Each variant maps to a stderr line
/// and an exit code in §12 of the spec.
#[derive(Debug)]
pub enum BootstrapError {
    UnknownWorker {
        id: String,
        config_path: PathBuf,
    },
    DisabledWorker {
        id: String,
        config_path: PathBuf,
    },
    NonUbuntuConfig {
        id: String,
        os: WorkerOs,
        config_path: PathBuf,
    },
    SshIdentityMissing {
        path: PathBuf,
    },
    SshIdentityUnreadable {
        path: PathBuf,
        source: std::io::Error,
    },
    SshIdentityResolutionFailed {
        reason: String,
    },
    MasterWorkerBinaryMissing {
        path: PathBuf,
    },
    ScpFailure {
        exit_code: Option<i32>,
        stderr: String,
    },
    SshFailure {
        ssh_user: String,
        host: String,
        exit_code: Option<i32>,
        stderr: String,
    },
    RemoteStepFailure {
        worker_id: String,
        last_step: Option<String>,
        exit_code: Option<i32>,
    },
    UnitTemplate(String),
    AmqpUrlInvalid {
        reason: String,
    },
    /// Slice 5: `master.nfs_host` is required for `bootstrap-worker`
    /// because the bash payload renders `<nfs_host>:/srv/overmind` into
    /// the worker's `/etc/fstab`. We surface this as a runtime error
    /// (not a schema error) so commands that don't need NFS — `status`,
    /// plain `submit-test-job` — still load existing configs cleanly.
    MissingNfsHost {
        config_path: PathBuf,
    },
    WorkerNotReady {
        worker_id: String,
        deadline_secs: u64,
        last_error: Option<String>,
    },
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
            BootstrapError::AmqpUrlInvalid { reason } => {
                write!(f, "master.rabbitmq_url contains characters unsafe for systemd EnvironmentFile: {reason}")
            }
            BootstrapError::UnitTemplate(msg) => write!(f, "unit template error: {msg}"),
            BootstrapError::MissingNfsHost { config_path } => write!(
                f,
                "master.nfs_host must be set in {} for bootstrap-worker (Slice 5: rendered into the worker's /etc/fstab as <nfs_host>:/srv/overmind)",
                config_path.display()
            ),
            BootstrapError::WorkerNotReady { worker_id, deadline_secs, last_error } => {
                match last_error {
                    Some(reason) => write!(
                        f,
                        "bootstrap reported active but worker '{worker_id}' did not register a consumer within {deadline_secs}s (last error: {reason}); see journalctl on the worker for details"
                    ),
                    None => write!(
                        f,
                        "bootstrap reported active but worker '{worker_id}' did not register a consumer within {deadline_secs}s; see journalctl on the worker for details"
                    ),
                }
            }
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

/// Marker token the template uses for substitution.
const WORKER_ID_MARKER: &str = "__OVERMIND_WORKER_ID__";

/// Render the vendored unit template. Substitutes
/// `__OVERMIND_WORKER_ID__`. Returns Err if any `__OVERMIND_*__` token
/// remains in the output. The AMQP URL no longer enters the unit
/// (Issue #14); it lives in `/etc/overmind/worker.env` instead.
pub fn render_unit_template(worker_id: &str) -> Result<String, BootstrapError> {
    render_unit_template_from(UNIT_TEMPLATE, worker_id)
}

/// Inner helper used by the rendering function and by tests that need to
/// feed a synthetic template (to exercise the leftover-token detector).
fn render_unit_template_from(template: &str, worker_id: &str) -> Result<String, BootstrapError> {
    let rendered = template.replace(WORKER_ID_MARKER, worker_id);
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

/// Maximum character count of a `last_error` string surfaced through
/// `BootstrapError::WorkerNotReady`. Characters, not bytes — see `format_short`.
const FORMAT_SHORT_MAX_CHARS: usize = 200;

/// Squash an error chain into a single short line for operator display.
///
/// Hand-rolled (no `truncate_to_chars` crate) and char-boundary safe:
/// lapin error text or locale-rendered OS messages can include non-ASCII
/// chars, and a byte-index slice `&s[..N]` would panic when N lands mid
/// codepoint. `chars().take(N)` rebuilds the prefix one codepoint at a
/// time, which is correct for any UTF-8 input.
fn format_short(e: impl std::fmt::Display) -> String {
    let s = e.to_string();
    if s.chars().count() > FORMAT_SHORT_MAX_CHARS {
        let head: String = s.chars().take(FORMAT_SHORT_MAX_CHARS).collect();
        format!("{head}…")
    } else {
        s
    }
}

/// Wall-clock budget for `wait_for_consumer` when called from
/// `run_bootstrap_inner`. Tests pass an explicit `Duration` instead
/// of relying on this constant.
const READINESS_DEADLINE: Duration = Duration::from_secs(15);

/// Sleep between probe attempts. Fast enough that the happy idempotent
/// re-run path completes in a single round-trip (well under the AC's
/// 1-2 s wall-clock budget); slow enough that a 15 s deadline produces
/// at most ~30 broker connections.
const READINESS_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// One probe attempt. Returns Ok(()) iff the broker reports
/// `consumer_count >= 1` for the per-worker queue. Any failure
/// (connect refused, channel error, NOT_FOUND, consumer_count=0)
/// is bubbled as `Err`; the caller decides whether to retry.
///
/// All failure conditions — including queue-not-found — are flattened
/// to Err so the poll loop in `wait_for_consumer` can treat them
/// uniformly.
async fn probe_once(amqp_url: &str, worker_id: &str) -> anyhow::Result<()> {
    let count = crate::amqp::passive_consumer_count(amqp_url, worker_id).await?;
    if count >= 1 {
        Ok(())
    } else {
        anyhow::bail!("consumer_count=0")
    }
}

/// Poll the broker until the per-worker consumer is registered or
/// `deadline` elapses. Each `probe_once` is bounded by the remaining
/// deadline via `tokio::time::timeout`, so a black-holed TCP path
/// (slow SYN retries, 60-180s on Linux) cannot extend the wall-clock
/// budget past `deadline`.
///
/// Returns `Err(BootstrapError::WorkerNotReady { .. })` on timeout,
/// carrying the most recent probe error in `last_error` for operator
/// diagnostics. See spec §4 D3 for the loop shape.
pub async fn wait_for_consumer(
    amqp_url: &str,
    worker_id: &str,
    deadline: Duration,
) -> Result<(), BootstrapError> {
    let deadline_at = Instant::now() + deadline;
    let mut last_err: Option<String> = None;

    loop {
        let remaining = deadline_at.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(BootstrapError::WorkerNotReady {
                worker_id: worker_id.to_string(),
                deadline_secs: deadline.as_secs(),
                last_error: last_err,
            });
        }

        match tokio::time::timeout(remaining, probe_once(amqp_url, worker_id)).await {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(e)) => last_err = Some(format_short(format!("{e:#}"))),
            Err(_elapsed) => {
                last_err = Some(format_short(format!(
                    "probe timed out after {}ms (full attempt budget consumed)",
                    remaining.as_millis()
                )));
            }
        }

        // Sleep, but never past the global deadline — otherwise a
        // 14.9 s sleep at iteration 30 would push us past the
        // operator-facing 15 s budget.
        let sleep_for = std::cmp::min(
            READINESS_POLL_INTERVAL,
            deadline_at.saturating_duration_since(Instant::now()),
        );
        if sleep_for.is_zero() {
            continue;
        }
        tokio::time::sleep(sleep_for).await;
    }
}

/// Render the contents of `/etc/overmind/worker.env` for a given AMQP
/// URL. Output: `"OVERMIND_MASTER_AMQP=<url>\n"` (trailing newline so
/// systemd's `EnvironmentFile=` parser sees a complete line).
///
/// Returns `BootstrapError::AmqpUrlInvalid` if the URL contains
/// characters unsafe for systemd's `EnvironmentFile=` parser — see
/// `validate_amqp_url_for_envfile` for the exact char list.
pub fn render_env_file(master_amqp: &str) -> Result<String, BootstrapError> {
    validate_amqp_url_for_envfile(master_amqp)?;
    Ok(format!("OVERMIND_MASTER_AMQP={master_amqp}\n"))
}

/// Reject URLs containing characters that would break systemd's
/// `EnvironmentFile=` parser or open quote-injection in the rendered
/// env file.
///
/// Forbidden: `\n`, `\r`, `\0`, `"`, `'`, `\`. RFC 3986-compliant
/// AMQP URLs do not contain any of these, so this is a tight,
/// defensive check rather than a parser.
///
/// Returns the first violation found; subsequent ones surface on
/// re-validation. Per `systemd.exec(5)`, the chars `$`, `=`, `#`,
/// and `;` are deliberately allowed: `EnvironmentFile=` does NOT
/// expand `$`, the FIRST `=` is the var/value separator, and `#`/`;`
/// are comment markers only at line start (the value never starts
/// a line).
pub fn validate_amqp_url_for_envfile(url: &str) -> Result<(), BootstrapError> {
    // char_indices() yields the byte offset of the start of each char.
    for (byte_idx, ch) in url.char_indices() {
        let reason = match ch {
            '\n' => Some(format!("newline (0x0a) at byte offset {byte_idx}")),
            '\r' => Some(format!("carriage return (0x0d) at byte offset {byte_idx}")),
            '\0' => Some(format!("null byte (0x00) at byte offset {byte_idx}")),
            '"' => Some(format!("double-quote at byte offset {byte_idx}")),
            '\'' => Some(format!("single-quote at byte offset {byte_idx}")),
            '\\' => Some(format!("backslash at byte offset {byte_idx}")),
            _ => None,
        };
        if let Some(r) = reason {
            return Err(BootstrapError::AmqpUrlInvalid { reason: r });
        }
    }
    Ok(())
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
        Err(source) => Err(BootstrapError::SshIdentityUnreadable {
            path: candidate,
            source,
        }),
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
/// missing-binary.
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
    let worker = match cfg.require_bootstrap_worker(worker_id) {
        Ok(w) => w,
        Err(crate::config::BootstrapCapabilityError::Unknown { .. }) => {
            return Err(BootstrapError::UnknownWorker {
                id: worker_id.to_string(),
                config_path: config_path.to_path_buf(),
            });
        }
        Err(crate::config::BootstrapCapabilityError::Disabled { .. }) => {
            return Err(BootstrapError::DisabledWorker {
                id: worker_id.to_string(),
                config_path: config_path.to_path_buf(),
            });
        }
        Err(crate::config::BootstrapCapabilityError::NonUbuntu { os, .. }) => {
            return Err(BootstrapError::NonUbuntuConfig {
                id: worker_id.to_string(),
                os,
                config_path: config_path.to_path_buf(),
            });
        }
    };
    // Slice 5: nfs_host is required at `bootstrap-worker` time (it
    // renders into the worker's /etc/fstab). Resolve here so the fast-
    // fail happens before any SSH/scp. The "is a usable nfs_host"
    // invariant lives in the config capability.
    let nfs_host = cfg
        .configured_nfs_host()
        .ok_or_else(|| BootstrapError::MissingNfsHost {
            config_path: config_path.to_path_buf(),
        })?
        .to_string();
    let docker_registry = cfg.master.docker_registry.as_str();
    let identity = resolve_ssh_identity(ssh_identity)?;
    let bin_path = PathBuf::from(MASTER_WORKER_BIN);
    if !bin_path.exists() {
        return Err(BootstrapError::MasterWorkerBinaryMissing { path: bin_path });
    }

    // 1. Render + validate the env file in memory (Issue #14 — URL no
    // longer flows through the systemd unit). render_env_file returns
    // BootstrapError::AmqpUrlInvalid if the URL has chars unsafe for
    // EnvironmentFile=, fast-failing before any SSH attempt.
    let env_text = render_env_file(&cfg.master.rabbitmq_url)?;
    let env_sha = sha256_hex(env_text.as_bytes());

    // 2. Render the unit in memory (worker-id only).
    let unit_text = render_unit_template(worker_id)?;
    let unit_sha = sha256_hex(unit_text.as_bytes());

    // 3. sha256 the binary. Async read avoids blocking the tokio
    // current-thread executor; the binary is small (~10 MB) but the
    // principle still holds.
    let bin_bytes = tokio::fs::read(&bin_path).await?;
    let bin_sha = sha256_hex(&bin_bytes);

    // 4. Write the rendered unit and env file to local temp files so
    // scp can transfer them. NamedTempFile defaults to mode 0600.
    use std::io::Write as _;
    let mut unit_tmp = tempfile::NamedTempFile::new()?;
    unit_tmp.write_all(unit_text.as_bytes())?;
    unit_tmp.flush()?;
    let mut env_tmp = tempfile::NamedTempFile::new()?;
    env_tmp.write_all(env_text.as_bytes())?;
    env_tmp.flush()?;

    // 5. Make a private remote tmpdir via `mktemp -d` on the worker.
    let remote_tmpdir = make_remote_tmpdir(&identity, &worker.ssh_user, &worker.host).await?;
    let remote_bin_path = format!("{remote_tmpdir}/overmind-worker");
    let remote_unit_path = format!("{remote_tmpdir}/overmind-worker.service");
    let remote_env_path = format!("{remote_tmpdir}/worker.env");

    // 6. Three scp transfers.
    scp_file(
        &identity,
        &bin_path,
        &worker.ssh_user,
        &worker.host,
        &remote_bin_path,
    )
    .await?;
    scp_file(
        &identity,
        unit_tmp.path(),
        &worker.ssh_user,
        &worker.host,
        &remote_unit_path,
    )
    .await?;
    scp_file(
        &identity,
        env_tmp.path(),
        &worker.ssh_user,
        &worker.host,
        &remote_env_path,
    )
    .await?;

    // 7. ssh + pipe the bash script. Seven positional args now (added
    // docker_registry at position 7 for Slice 6, on top of slice 5's
    // nfs_host at position 6).
    let script_text = include_str!("../../../scripts/worker-bootstrap.sh");
    let exit = run_remote_script(
        &identity,
        &worker.ssh_user,
        &worker.host,
        script_text,
        &[
            worker_id,
            &bin_sha,
            &unit_sha,
            &env_sha,
            &remote_tmpdir,
            &nfs_host,
            &docker_registry,
        ],
    )
    .await?;

    // Slice 4 follow-up (Issue #15): block until the worker has
    // registered as a consumer of its per-worker queue, so a `bootstrap
    // OK` summary genuinely means "ready to accept jobs" rather than
    // "systemd unit is active". `run_remote_script` only returns Ok on
    // success, so reaching this line means scp + remote bash succeeded
    // — the probe is the last gate before exit 0.
    wait_for_consumer(&cfg.master.rabbitmq_url, worker_id, READINESS_DEADLINE).await?;

    Ok(exit)
}

/// Allocate a private temporary directory on the worker via `mktemp -d`
/// and return its absolute path. The directory is mode 0700 owned by the
/// SSH user, so the master can scp the binary and rendered unit into it
/// without exposing predictable `/tmp/...` paths to symlink TOCTOU
/// attacks from other local users on the worker.
async fn make_remote_tmpdir(
    identity: &Path,
    ssh_user: &str,
    host: &str,
) -> Result<String, BootstrapError> {
    let mut cmd = tokio::process::Command::new("ssh");
    cmd.arg("-i")
        .arg(identity)
        .arg("-o")
        .arg("BatchMode=yes")
        .arg("-o")
        .arg("StrictHostKeyChecking=accept-new")
        .arg("-o")
        .arg("ConnectTimeout=10")
        .arg(format!("{ssh_user}@{host}"))
        .arg("mktemp -d -t overmind-bootstrap.XXXXXX");
    let out = cmd.output().await?;
    if !out.status.success() {
        return Err(BootstrapError::SshFailure {
            ssh_user: ssh_user.to_string(),
            host: host.to_string(),
            exit_code: out.status.code(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        });
    }
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if path.is_empty() || !path.starts_with('/') {
        return Err(BootstrapError::SshFailure {
            ssh_user: ssh_user.to_string(),
            host: host.to_string(),
            exit_code: out.status.code(),
            stderr: format!("mktemp returned unexpected path: {path:?}"),
        });
    }
    Ok(path)
}

/// Compute `sha256(bytes)` and return its lowercase hex encoding.
fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    let mut hasher = sha2::Sha256::new();
    hasher.update(bytes);
    let out = hasher.finalize();
    let mut hex = String::with_capacity(out.len() * 2);
    for b in out.iter() {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

async fn scp_file(
    identity: &Path,
    local: &Path,
    ssh_user: &str,
    host: &str,
    remote_path: &str,
) -> Result<(), BootstrapError> {
    let mut cmd = tokio::process::Command::new("scp");
    cmd.arg("-i")
        .arg(identity)
        .arg("-o")
        .arg("BatchMode=yes")
        .arg("-o")
        .arg("StrictHostKeyChecking=accept-new")
        .arg("-o")
        .arg("ConnectTimeout=10")
        .arg(local)
        .arg(format!("{ssh_user}@{host}:{remote_path}"));
    let out = cmd.output().await?;
    if !out.status.success() {
        return Err(BootstrapError::ScpFailure {
            exit_code: out.status.code(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        });
    }
    Ok(())
}

/// Scan captured stderr lines (typically streamed from `worker-bootstrap.sh`)
/// for the last line beginning with `[STEP] ` and return the text after the
/// prefix. Returns `None` when no `[STEP]` line is present.
fn find_last_step(captured: &[String]) -> Option<String> {
    captured
        .iter()
        .rev()
        .find(|l| l.starts_with("[STEP] "))
        .map(|l| l.trim_start_matches("[STEP] ").to_string())
}

async fn run_remote_script(
    identity: &Path,
    ssh_user: &str,
    host: &str,
    script_text: &str,
    positional: &[&str],
) -> Result<ExitCode, BootstrapError> {
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

    let mut cmd = tokio::process::Command::new("ssh");
    cmd.arg("-i")
        .arg(identity)
        .arg("-o")
        .arg("BatchMode=yes")
        .arg("-o")
        .arg("StrictHostKeyChecking=accept-new")
        .arg("-o")
        .arg("ConnectTimeout=10")
        .arg("-o")
        .arg("ServerAliveInterval=30")
        .arg(format!("{ssh_user}@{host}"))
        .arg("bash")
        .arg("-s")
        .arg("--");
    for arg in positional {
        cmd.arg(arg);
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(BootstrapError::from)?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    stdin.write_all(script_text.as_bytes()).await?;
    drop(stdin);

    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");

    // Forward stdout verbatim to the master's own stdout. Required for the
    // bash script's step-11 `bootstrap OK worker=...` summary to reach the
    // operator and the E2E harness's stdout assertions.
    let stdout_task = tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            println!("{line}");
        }
    });

    // Stream stderr line-by-line to our own stderr AND keep at most ONE
    // captured line — the most recent `[STEP] ` line — so a misbehaving
    // remote script that floods stderr cannot grow this Vec without
    // bound. `find_last_step` still consumes a slice for testability.
    let stderr_task = tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        let mut captured = Vec::<String>::new();
        while let Ok(Some(line)) = lines.next_line().await {
            eprintln!("{line}");
            if line.starts_with("[STEP] ") {
                captured.clear();
                captured.push(line);
            }
        }
        captured
    });

    let status = child.wait().await?;
    let _ = stdout_task.await;
    let captured = stderr_task.await.unwrap_or_default();

    if status.success() {
        return Ok(ExitCode::from(0));
    }
    let last_step = find_last_step(&captured);
    Err(BootstrapError::RemoteStepFailure {
        worker_id: positional.first().copied().unwrap_or("?").to_string(),
        last_step,
        exit_code: status.code(),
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
    fn render_unit_template_substitutes_worker_id() {
        // The credential-leak invariants (no --master-amqp, no amqp://, has
        // EnvironmentFile=) are exercised by the integration-tests drift-guard
        // `rendered_unit_contains_no_amqp_url` in tests/bootstrap.rs.
        let out = render_unit_template("worker-01").unwrap();
        assert!(
            !out.contains("__OVERMIND_WORKER_ID__"),
            "marker leaked: {out}"
        );
        assert!(
            out.contains("--id worker-01"),
            "missing worker id substitution: {out}"
        );
    }

    #[test]
    fn render_unit_template_rejects_unsubstituted_marker() {
        let template = "Foo=__OVERMIND_WORKER_ID__\nBar=__OVERMIND_LEFTOVER__\n";
        let err = render_unit_template_from(template, "wid").unwrap_err();
        let s = format!("{err}");
        assert!(s.contains("__OVERMIND_LEFTOVER__"), "{s}");
    }

    #[test]
    fn render_unit_template_matches_vendored_file() {
        let want = include_str!("../tests/fixtures/overmind-worker.rendered");
        let got = render_unit_template("worker-test").unwrap();
        assert_eq!(got, want, "rendered output drifted from golden fixture");
    }

    #[test]
    fn find_last_step_picks_most_recent_step_line() {
        let lines = vec![
            "[STEP] 02 apt-install".to_string(),
            "[INFO] 02 apt-install: installing: docker.io".to_string(),
            "[STEP] 05 install-worker-binary".to_string(),
            "[ERR] 05 install-worker-binary: scp'd binary missing at /tmp/x".to_string(),
        ];
        let got = find_last_step(&lines);
        assert_eq!(got.as_deref(), Some("05 install-worker-binary"));
    }

    #[test]
    fn find_last_step_returns_none_when_no_step_lines() {
        let lines = vec![
            "[INFO] random info".to_string(),
            "[ERR] something failed".to_string(),
        ];
        assert!(find_last_step(&lines).is_none());
    }

    #[test]
    fn find_last_step_ignores_non_step_prefixes() {
        let lines = vec![
            "[STEP] 00 preflight".to_string(),
            "[SKIP] 02 apt-install: all packages present".to_string(),
            "[INFO] 04 var-overmind-layout: done".to_string(),
        ];
        assert_eq!(find_last_step(&lines).as_deref(), Some("00 preflight"));
    }

    #[test]
    fn render_env_file_emits_canonical_line() {
        assert_eq!(
            render_env_file("amqp://localhost:5672").unwrap(),
            "OVERMIND_MASTER_AMQP=amqp://localhost:5672\n"
        );
    }

    #[test]
    fn render_env_file_emits_canonical_line_for_credential_url() {
        assert_eq!(
            render_env_file("amqp://user:pass@host:5672/vhost").unwrap(),
            "OVERMIND_MASTER_AMQP=amqp://user:pass@host:5672/vhost\n"
        );
    }

    #[test]
    fn render_env_file_rejects_invalid_url() {
        let err = render_env_file("amqp://h\n").unwrap_err();
        assert!(matches!(err, BootstrapError::AmqpUrlInvalid { .. }));
    }

    #[test]
    fn validate_amqp_url_for_envfile_accepts_typical_url() {
        assert!(validate_amqp_url_for_envfile("amqp://localhost:5672").is_ok());
    }

    #[test]
    fn validate_amqp_url_for_envfile_accepts_credential_url() {
        assert!(validate_amqp_url_for_envfile("amqp://u:p@host:5672/%2fvhost").is_ok());
    }

    #[test]
    fn validate_amqp_url_for_envfile_rejects_newline() {
        let err = validate_amqp_url_for_envfile("amqp://h\n").unwrap_err();
        match err {
            BootstrapError::AmqpUrlInvalid { reason } => {
                assert!(
                    reason.contains("newline") || reason.contains("0x0a"),
                    "{reason}"
                );
            }
            other => panic!("expected AmqpUrlInvalid, got {other:?}"),
        }
    }

    #[test]
    fn validate_amqp_url_for_envfile_rejects_carriage_return() {
        assert!(matches!(
            validate_amqp_url_for_envfile("amqp://h\r"),
            Err(BootstrapError::AmqpUrlInvalid { .. })
        ));
    }

    #[test]
    fn validate_amqp_url_for_envfile_rejects_null() {
        assert!(matches!(
            validate_amqp_url_for_envfile("amqp://h\0"),
            Err(BootstrapError::AmqpUrlInvalid { .. })
        ));
    }

    #[test]
    fn validate_amqp_url_for_envfile_rejects_double_quote() {
        assert!(matches!(
            validate_amqp_url_for_envfile("amqp://h\""),
            Err(BootstrapError::AmqpUrlInvalid { .. })
        ));
    }

    #[test]
    fn validate_amqp_url_for_envfile_rejects_single_quote() {
        assert!(matches!(
            validate_amqp_url_for_envfile("amqp://h'"),
            Err(BootstrapError::AmqpUrlInvalid { .. })
        ));
    }

    #[test]
    fn validate_amqp_url_for_envfile_rejects_backslash() {
        assert!(matches!(
            validate_amqp_url_for_envfile("amqp://h\\"),
            Err(BootstrapError::AmqpUrlInvalid { .. })
        ));
    }

    #[test]
    fn worker_not_ready_display_includes_deadline_and_last_error() {
        let e = BootstrapError::WorkerNotReady {
            worker_id: "wid-01".into(),
            deadline_secs: 15,
            last_error: Some("conn refused".into()),
        };
        let s = format!("{e}");
        assert!(s.contains("wid-01"), "{s}");
        assert!(s.contains("15s"), "{s}");
        assert!(s.contains("conn refused"), "{s}");
        assert!(s.contains("journalctl"), "{s}");
    }

    #[test]
    fn worker_not_ready_display_handles_none_last_error() {
        let e = BootstrapError::WorkerNotReady {
            worker_id: "wid-01".into(),
            deadline_secs: 15,
            last_error: None,
        };
        let s = format!("{e}");
        assert!(s.contains("wid-01"), "{s}");
        assert!(s.contains("15s"), "{s}");
        assert!(
            !s.contains("(last error:"),
            "must omit parenthetical when None: {s}"
        );
        assert!(s.contains("journalctl"), "{s}");
    }

    #[test]
    fn format_short_truncates_long_messages() {
        let s = "a".repeat(300);
        let out = format_short(s);
        assert_eq!(
            out.chars().count(),
            201,
            "expected 200 chars + ellipsis, got {} chars: {out:?}",
            out.chars().count()
        );
        assert!(out.ends_with('…'), "{out}");
    }

    #[test]
    fn format_short_passes_through_short_messages() {
        let s = "a".repeat(100);
        let out = format_short(&s);
        assert_eq!(out, s);
    }

    #[test]
    fn format_short_does_not_panic_on_multibyte_boundary() {
        // 250 multi-byte chars (heart character is 3 bytes in UTF-8). The naive
        // `&s[..200]` slice would land mid-codepoint and panic. char_indices /
        // chars().take avoid that.
        let s = "❤".repeat(250);
        let out = format_short(&s);
        assert_eq!(out.chars().count(), 201);
        assert!(out.ends_with('…'));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn wait_for_consumer_times_out_against_unreachable_broker() {
        // Port 1 on loopback triggers ECONNREFUSED immediately on
        // Linux/macOS. If running in a network namespace that drops
        // SYNs silently, this test would time out via the per-attempt
        // tokio::time::timeout (covered by the sibling #[ignore]'d
        // wait_for_consumer_honors_deadline_when_connect_hangs).
        let start = std::time::Instant::now();
        let err = wait_for_consumer(
            "amqp://127.0.0.1:1",
            "wid-test",
            std::time::Duration::from_secs(2),
        )
        .await
        .unwrap_err();
        let elapsed = start.elapsed();
        assert!(
            elapsed >= std::time::Duration::from_millis(1900),
            "should not return early; elapsed={elapsed:?}"
        );
        assert!(
            elapsed < std::time::Duration::from_secs(3),
            "should return shortly after deadline; elapsed={elapsed:?}"
        );
        match err {
            BootstrapError::WorkerNotReady {
                worker_id,
                deadline_secs,
                last_error,
            } => {
                assert_eq!(worker_id, "wid-test");
                assert_eq!(deadline_secs, 2);
                assert!(last_error.is_some(), "last_error should be populated");
                assert!(!last_error.unwrap().is_empty());
            }
            other => panic!("expected WorkerNotReady, got {other:?}"),
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn wait_for_consumer_does_not_leak_userinfo_in_last_error() {
        // Regression guard for the same credential-leak class Issue #14
        // closed: AmqpClient::connect's with_context line is the AMQP-
        // side site that holds the raw URL. If it leaks, the operator
        // sees the password in `tracing::error!("{e:#}")` whenever the
        // probe fails. The fix lives in amqp::AmqpClient::connect.
        let err = wait_for_consumer(
            "amqp://leakuser:s3cret-do-not-leak@127.0.0.1:1",
            "wid-redact",
            std::time::Duration::from_secs(2),
        )
        .await
        .unwrap_err();
        let last = match err {
            BootstrapError::WorkerNotReady { last_error, .. } => last_error.unwrap_or_default(),
            other => panic!("expected WorkerNotReady, got {other:?}"),
        };
        assert!(
            !last.contains("s3cret-do-not-leak"),
            "password leaked into last_error: {last}"
        );
        assert!(
            !last.contains("leakuser:"),
            "userinfo username:password leaked into last_error: {last}"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    #[ignore = "requires kernel-level TCP black-hole; run locally to confirm per-attempt timeout"]
    async fn wait_for_consumer_honors_deadline_when_connect_hangs() {
        let start = std::time::Instant::now();
        let err = wait_for_consumer(
            "amqp://10.255.255.1:5672",
            "wid-blackhole",
            std::time::Duration::from_secs(2),
        )
        .await
        .unwrap_err();
        let elapsed = start.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(3),
            "must respect 2s deadline even when connect hangs; elapsed={elapsed:?}"
        );
        assert!(matches!(err, BootstrapError::WorkerNotReady { .. }));
    }
}
