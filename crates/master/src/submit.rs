//! Master-side `submit-test-job` flow — spec §6.

use crate::amqp::{
    channel_has_unroutable_returns, declare_reply_queue, publish_job_mandatory, AmqpClient,
};
use crate::config::MasterConfig;
use crate::protocol::{Job, JobResult, JobStatus};
use anyhow::{anyhow, Context, Result};
use chrono::{SecondsFormat, Utc};
use futures_util::StreamExt;
use lapin::options::{BasicAckOptions, BasicConsumeOptions};
use lapin::types::FieldTable;
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

/// Default command run inside the busybox container when the operator
/// does not override `OVERMIND_TEST_CMD`.
pub const DEFAULT_CMD: &[&str] = &["echo", "hello"];
/// Default image for the tracer flow. Resolves from the master's
/// configured registry. Slice 6: replaces the hard-coded
/// `busybox:latest` const so workers pull from `<docker_registry>`
/// instead of Docker Hub. Tests in `crates/master/tests/protocol.rs`
/// keep `"busybox:latest"` as a test fixture (they only exercise
/// wire encoding/decoding); the slice-6 production path is exercised
/// by `default_image_uses_configured_registry` below.
pub fn default_image(cfg: &MasterConfig) -> String {
    format!("{}/overmind/tracer:latest", cfg.master.docker_registry)
}
/// Wall-clock budget for the submit operation, matched to the AMQP
/// per-message expiration in `publish_job_mandatory`.
pub const SUBMIT_TIMEOUT: Duration = Duration::from_secs(30);
/// Test-only env that overrides the default cmd. Documented in spec §6
/// step 7 and §12. Not advertised in `--help`. **Ignored** when
/// `--assert-nfs` is set — see `ASSERT_NFS_TEST_CMD_ENV` for the
/// corresponding override on the assertion path.
pub const TEST_CMD_ENV: &str = "OVERMIND_TEST_CMD";

/// Slice 5 (Codex r3 medium): a *separate* test-only escape hatch for
/// the `--assert-nfs` path. The plain `OVERMIND_TEST_CMD` deliberately
/// does NOT apply to `--assert-nfs` — otherwise an operator with that
/// env in their shell could pass `--assert-nfs` without the container
/// ever reading `/mnt/overmind/test-marker.txt`, defeating the AC.
/// This second env name is deliberate (no operator has it set), and is
/// only used by `slice5_e2e.sh` Case 3 to force a long-running container
/// so the in-flight watchdog has time to fire.
pub const ASSERT_NFS_TEST_CMD_ENV: &str = "OVERMIND_ASSERT_NFS_TEST_CMD";

/// Parse `OVERMIND_TEST_CMD` (a JSON array of strings) into an owned
/// `Vec<String>`. Returns `Ok(None)` when the env is unset or empty,
/// `Ok(Some(_))` when it parses cleanly, and `Err(_)` on malformed
/// input.
pub fn parse_cmd_env(raw: Option<&str>) -> Result<Option<Vec<String>>, String> {
    match raw {
        None => Ok(None),
        Some(s) if s.trim().is_empty() => Ok(None),
        Some(s) => {
            let v: Vec<String> = serde_json::from_str(s)
                .map_err(|e| format!("OVERMIND_TEST_CMD is not a JSON array of strings: {e}"))?;
            if v.is_empty() {
                return Err("OVERMIND_TEST_CMD must contain at least one argument".to_string());
            }
            Ok(Some(v))
        }
    }
}

/// Resolve the effective cmd: env override if present, otherwise the
/// hard-coded default.
pub fn effective_cmd(env_value: Option<&str>) -> Result<Vec<String>, String> {
    match parse_cmd_env(env_value)? {
        Some(v) => Ok(v),
        None => Ok(DEFAULT_CMD.iter().map(|s| (*s).to_string()).collect()),
    }
}

/// Slice 5 (Codex r3): resolve the cmd vector with the assert-nfs-aware
/// precedence rules.
///
/// When `assert_nfs == true`:
/// 1. If `OVERMIND_ASSERT_NFS_TEST_CMD` is set and non-empty → use it
///    (slice5_e2e Case 3 long-runner escape hatch).
/// 2. Else → always `["cat", "/mnt/overmind/test-marker.txt"]`.
///
/// `OVERMIND_TEST_CMD` is **deliberately ignored** on the assert path:
/// otherwise an operator with that env in their shell could pass
/// `--assert-nfs` without the container ever touching
/// `/mnt/overmind/test-marker.txt`, defeating the AC.
///
/// When `assert_nfs == false`:
/// 1. If `OVERMIND_TEST_CMD` is set and non-empty → use it.
/// 2. Else → `DEFAULT_CMD` (`echo hello`).
pub fn select_cmd(
    assert_nfs: bool,
    test_cmd_env: Option<&str>,
    assert_nfs_test_cmd_env: Option<&str>,
) -> Result<Vec<String>, String> {
    if assert_nfs {
        match parse_cmd_env(assert_nfs_test_cmd_env)? {
            Some(v) => Ok(v),
            None => Ok(vec![
                "cat".to_string(),
                "/mnt/overmind/test-marker.txt".to_string(),
            ]),
        }
    } else {
        effective_cmd(test_cmd_env)
    }
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Master-side flow. Returns the ExitCode that `main()` should
/// propagate. `config_path` is included in unknown/disabled error
/// messages so stderr names the file at fault.
pub async fn submit_test_job(
    cfg: &MasterConfig,
    worker_id: &str,
    config_path: &std::path::Path,
    assert_nfs: bool,
) -> ExitCode {
    // Pre-AMQP fast-fail: unknown / disabled worker → exit 1 without any
    // broker connection. Spec §8 step 3. Decision delegated to the
    // config capability; wording/exit kept identical here.
    match cfg.require_enabled_worker(worker_id) {
        Ok(_) => {}
        Err(crate::config::WorkerCapabilityError::Unknown { .. }) => {
            tracing::error!(
                "unknown worker-id '{worker_id}' in {}",
                config_path.display()
            );
            return ExitCode::from(1);
        }
        Err(crate::config::WorkerCapabilityError::Disabled { .. }) => {
            tracing::error!(
                "worker '{worker_id}' is disabled in {}",
                config_path.display()
            );
            return ExitCode::from(1);
        }
    }

    let local_marker = if assert_nfs {
        match crate::nfs::read_local_marker(cfg) {
            Ok(s) => Some(s),
            Err(e) => {
                // Phrase this as "marker missing" so the user-facing AC
                // ("clear marker-missing error") surfaces uniformly
                // whether the master fast-fails here or the worker
                // preflight does. The path is named in both forms.
                if e.kind() == std::io::ErrorKind::NotFound {
                    tracing::error!(
                        "marker missing: {}; run install.sh step 06.7 or 'overmind reset-nfs-marker'",
                        crate::nfs::marker_path(cfg).display()
                    );
                } else {
                    tracing::error!(
                        "marker missing: {} ({e}); run install.sh step 06.7 or 'overmind reset-nfs-marker'",
                        crate::nfs::marker_path(cfg).display()
                    );
                }
                return ExitCode::from(1);
            }
        }
    } else {
        None
    };

    match submit_test_job_inner(
        worker_id,
        &cfg.master.rabbitmq_url,
        &default_image(cfg),
        assert_nfs,
        local_marker.as_deref(),
    )
    .await
    {
        Ok(code) => code,
        Err(e) => {
            tracing::error!("submit failed: {e:#}");
            ExitCode::from(1)
        }
    }
}

/// Legacy submit path used by `submit-test-job`. Thin wrapper around
/// [`submit_test_job_inner_raw`] that interprets the parsed `JobResult`
/// (status branching + optional NFS marker diff) and produces the
/// `ExitCode` the outer `submit_test_job` returns. Slice 8 keeps this
/// path byte-identical for slice 2/5 callers.
async fn submit_test_job_inner(
    worker_id: &str,
    amqp_url: &str,
    image: &str,
    assert_nfs: bool,
    local_marker: Option<&str>,
) -> Result<ExitCode> {
    let start = Instant::now();
    match submit_test_job_inner_raw(worker_id, amqp_url, image, assert_nfs).await {
        Ok(result) => Ok(interpret_legacy_result(
            result,
            worker_id,
            start,
            assert_nfs,
            local_marker,
        )),
        Err(e) => {
            tracing::error!("submit failed: {e:#}");
            Ok(ExitCode::from(1))
        }
    }
}

/// Raw submit primitive used by both the legacy `submit-test-job`
/// command (via [`submit_test_job_inner`]) and the slice-8
/// `verify-phase-1` orchestrator. Performs the AMQP round trip:
/// connect → declare reply queue → publish → consume → match
/// correlation-id → deserialise [`JobResult`].
///
/// Errors are returned for AMQP-level failures the caller cannot
/// distinguish via the `JobResult` payload:
/// * publish timed out (`SUBMIT_TIMEOUT`),
/// * publish was unroutable (no queue for `worker_id`),
/// * the reply consumer stream ended or yielded an error,
/// * a matched-correlation reply body failed to deserialise.
///
/// Wrong-correlation deliveries are ACKed and the select loop
/// continues — matching the slice-2 behaviour.
pub async fn submit_test_job_inner_raw(
    worker_id: &str,
    amqp_url: &str,
    image: &str,
    assert_nfs: bool,
) -> Result<JobResult> {
    let job_id = Uuid::new_v4().to_string();

    let test_cmd = std::env::var(TEST_CMD_ENV).ok();
    let assert_nfs_test_cmd = std::env::var(ASSERT_NFS_TEST_CMD_ENV).ok();
    let cmd = select_cmd(
        assert_nfs,
        test_cmd.as_deref(),
        assert_nfs_test_cmd.as_deref(),
    )
    .map_err(|e| anyhow!(e))?;

    let client = AmqpClient::connect(amqp_url).await?;
    // `open_channel` enables publisher confirms — required for the
    // mandatory-returns detection we do after publishing.
    let channel = client.open_channel().await?;

    let reply_queue = declare_reply_queue(&channel, &job_id).await?;

    // Start consuming the reply queue *before* publishing so we cannot
    // miss a fast reply.
    let mut reply_consumer = channel
        .basic_consume(
            &reply_queue,
            &format!("submit-{job_id}"),
            BasicConsumeOptions::default(),
            FieldTable::default(),
        )
        .await
        .with_context(|| format!("consuming reply queue {reply_queue}"))?;

    let submitted_at = crate::protocol::now_rfc3339();
    let deadline_at = Utc::now()
        .checked_add_signed(chrono::Duration::from_std(SUBMIT_TIMEOUT)?)
        .ok_or_else(|| anyhow!("deadline overflow"))?
        .to_rfc3339_opts(SecondsFormat::Millis, true);

    let job = Job {
        job_id: job_id.clone(),
        worker_id: worker_id.to_string(),
        image: image.to_string(),
        cmd,
        submitted_at,
        deadline_at,
        timeout_ms: SUBMIT_TIMEOUT.as_millis() as u64,
        assert_nfs,
    };
    let payload = serde_json::to_vec(&job).context("serializing job payload")?;

    let deadline = Instant::now() + SUBMIT_TIMEOUT;

    publish_job_mandatory(
        &channel,
        worker_id,
        &payload,
        &job_id,
        &reply_queue,
        SUBMIT_TIMEOUT.as_millis() as u64,
        now_unix_secs(),
    )
    .await?;

    // Drain publisher confirms once. Because confirms were enabled on
    // the channel and this is the only publish in flight, a non-empty
    // returns list means the broker bounced the message as unroutable.
    if channel_has_unroutable_returns(&channel).await? {
        return Err(anyhow!("unroutable: no queue for {worker_id}"));
    }
    tracing::info!("job {job_id} dispatched to {worker_id}");

    let result = loop {
        tokio::select! {
            biased;
            maybe_delivery = reply_consumer.next() => {
                let delivery = match maybe_delivery {
                    Some(Ok(d)) => d,
                    Some(Err(e)) => {
                        return Err(anyhow!("reply consumer error: {e}"));
                    }
                    None => {
                        return Err(anyhow!("reply consumer stream ended unexpectedly"));
                    }
                };
                let correlation_ok = delivery
                    .properties
                    .correlation_id()
                    .as_ref()
                    .map(|s| s.as_str() == job_id)
                    .unwrap_or(false);
                if !correlation_ok {
                    tracing::warn!(
                        "ignoring reply with mismatched correlation-id (expected {job_id}, got {:?})",
                        delivery.properties.correlation_id()
                    );
                    if let Err(e) = delivery.ack(BasicAckOptions::default()).await {
                        tracing::warn!("ack failed for wrong-correlation delivery: {e}");
                    }
                    continue;
                }
                if let Err(e) = delivery.ack(BasicAckOptions::default()).await {
                    tracing::warn!("ack failed for matched delivery {job_id}: {e}");
                }
                match serde_json::from_slice::<JobResult>(&delivery.data) {
                    Ok(r) => break r,
                    Err(e) => {
                        return Err(anyhow!("job {job_id} got unparseable reply: {e}"));
                    }
                }
            }
            _ = tokio::time::sleep_until(deadline.into()) => {
                return Err(anyhow!(
                    "timed out after {}s waiting for worker-{worker_id}",
                    SUBMIT_TIMEOUT.as_secs()
                ));
            }
        }
    };

    drop(reply_consumer);
    drop(channel);
    drop(client);
    Ok(result)
}

/// Slice 2/5 interpretation layer: maps a parsed [`JobResult`] to the
/// `ExitCode` that the legacy `submit-test-job` command returns. When
/// `assert_nfs` is set, the marker-compare path is taken (slice 5);
/// otherwise the plain status/exit-code branching from slice 2 applies.
fn interpret_legacy_result(
    result: JobResult,
    worker_id: &str,
    start: Instant,
    assert_nfs: bool,
    local_marker: Option<&str>,
) -> ExitCode {
    if assert_nfs {
        let expected = local_marker.expect("local_marker present when assert_nfs=true");
        return diff_marker(result, start, expected);
    }

    let elapsed_ms = start.elapsed().as_millis();
    let job_id = &result.job_id;
    match result.status {
        JobStatus::Success => match result.exit_code {
            Some(0) => {
                tracing::info!("job {job_id} done exit=0 in {elapsed_ms}ms");
                ExitCode::from(0)
            }
            Some(n) => {
                tracing::info!("job {job_id} done exit={n} in {elapsed_ms}ms");
                ExitCode::from(1)
            }
            None => {
                tracing::error!(
                    "job {job_id} success reply missing exit_code (worker {worker_id})"
                );
                ExitCode::from(1)
            }
        },
        JobStatus::Failure => {
            tracing::error!(
                "job {job_id} failed: {} in {elapsed_ms}ms",
                result.error.as_deref().unwrap_or("<no error>")
            );
            ExitCode::from(1)
        }
        JobStatus::Expired => {
            tracing::error!("job {job_id} expired before execution in {elapsed_ms}ms");
            ExitCode::from(1)
        }
    }
}

fn diff_marker(result: JobResult, start: Instant, expected: &str) -> ExitCode {
    let elapsed_ms = start.elapsed().as_millis();
    let job_id = &result.job_id;
    match result.status {
        JobStatus::Success => match (result.exit_code, result.tracer_stdout.as_deref()) {
            (Some(0), Some(got)) => {
                if got.trim() == expected.trim() {
                    tracing::info!(
                        "job {job_id} NFS marker matched ({}) in {elapsed_ms}ms",
                        short(expected.trim())
                    );
                    ExitCode::from(0)
                } else {
                    tracing::error!(
                        "job {job_id} NFS marker mismatch (expected={} got={}) in {elapsed_ms}ms",
                        short(expected.trim()),
                        short(got.trim())
                    );
                    ExitCode::from(1)
                }
            }
            (Some(0), None) => {
                tracing::error!(
                    "job {job_id} NFS assertion failed: worker did not return tracer_stdout (old worker?)"
                );
                ExitCode::from(1)
            }
            (Some(n), _) => {
                tracing::error!(
                    "job {job_id} NFS assertion failed: cat exited code={n} in {elapsed_ms}ms"
                );
                ExitCode::from(1)
            }
            (None, _) => {
                tracing::error!(
                    "job {job_id} NFS assertion failed: success reply missing exit_code"
                );
                ExitCode::from(1)
            }
        },
        JobStatus::Failure => {
            tracing::error!(
                "job {job_id} NFS assertion failed: worker reported {}",
                result.error.as_deref().unwrap_or("<no error>")
            );
            ExitCode::from(1)
        }
        JobStatus::Expired => {
            tracing::error!("job {job_id} expired before execution in {elapsed_ms}ms");
            ExitCode::from(1)
        }
    }
}

/// Short, char-boundary-safe truncation for log lines. 60 chars is
/// plenty for a marker like "overmind-master-1700000000".
fn short(s: &str) -> String {
    const N: usize = 60;
    if s.chars().count() <= N {
        return s.to_string();
    }
    let cut: String = s.chars().take(N).collect();
    format!("{cut}…")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{MasterConfig, MasterSection};

    fn cfg(registry: &str) -> MasterConfig {
        MasterConfig {
            master: MasterSection {
                bind_addr: "0.0.0.0:8080".to_string(),
                rabbitmq_url: "amqp://localhost:5672".to_string(),
                database_url: "sqlite:///var/overmind/state.db".to_string(),
                docker_registry: registry.to_string(),
                nfs_export: "/srv/overmind".to_string(),
                nfs_host: Some("localhost".to_string()),
                heartbeat: None,
            },
            workers: vec![],
        }
    }

    #[test]
    fn default_image_uses_configured_registry() {
        let c = cfg("master.tailnet:5000");
        assert_eq!(
            default_image(&c),
            "master.tailnet:5000/overmind/tracer:latest"
        );
    }

    #[test]
    fn default_image_localhost_smoke() {
        let c = cfg("localhost:5000");
        assert_eq!(default_image(&c), "localhost:5000/overmind/tracer:latest");
    }

    #[test]
    fn unset_env_returns_none() {
        assert_eq!(parse_cmd_env(None).unwrap(), None);
    }

    #[test]
    fn whitespace_only_env_returns_none() {
        assert_eq!(parse_cmd_env(Some("   ")).unwrap(), None);
    }

    #[test]
    fn valid_json_array_parses() {
        let got = parse_cmd_env(Some(r#"["sleep","10"]"#)).unwrap();
        assert_eq!(got, Some(vec!["sleep".to_string(), "10".to_string()]));
    }

    #[test]
    fn empty_array_is_rejected() {
        let err = parse_cmd_env(Some("[]")).unwrap_err();
        assert!(err.contains("at least one"), "got: {err}");
    }

    #[test]
    fn non_array_is_rejected() {
        let err = parse_cmd_env(Some("\"echo hello\"")).unwrap_err();
        assert!(err.contains("OVERMIND_TEST_CMD"), "got: {err}");
    }

    #[test]
    fn effective_cmd_defaults_when_unset() {
        assert_eq!(effective_cmd(None).unwrap(), vec!["echo", "hello"]);
    }

    #[test]
    fn effective_cmd_uses_override_when_set() {
        let got = effective_cmd(Some(r#"["sleep","5"]"#)).unwrap();
        assert_eq!(got, vec!["sleep", "5"]);
    }

    // ===== Slice 5 (Codex r3): select_cmd precedence =====

    #[test]
    fn select_cmd_assert_nfs_default_is_marker_read() {
        let cmd = select_cmd(true, None, None).unwrap();
        assert_eq!(cmd, vec!["cat", "/mnt/overmind/test-marker.txt"]);
    }

    #[test]
    fn select_cmd_assert_nfs_ignores_test_cmd_env_even_when_set() {
        // The plain OVERMIND_TEST_CMD MUST NOT subvert the marker read.
        // An operator with that env in their shell could otherwise pass
        // --assert-nfs without the container ever touching the NFS
        // mount — the AC ("master verifies marker content via the
        // container's NFS read") would silently pass for the wrong
        // reason.
        let cmd = select_cmd(true, Some(r#"["sleep","100"]"#), None).unwrap();
        assert_eq!(
            cmd,
            vec!["cat", "/mnt/overmind/test-marker.txt"],
            "OVERMIND_TEST_CMD must NOT override the --assert-nfs marker read"
        );
    }

    #[test]
    fn select_cmd_assert_nfs_honors_assert_nfs_test_cmd_env() {
        // The dedicated escape hatch IS honored — slice5_e2e Case 3
        // uses this to force a long-runner so the in-flight watchdog
        // has time to fire.
        let cmd = select_cmd(
            true,
            Some(r#"["should","be","ignored"]"#),
            Some(r#"["sh","-c","while true; do :; done"]"#),
        )
        .unwrap();
        assert_eq!(cmd, vec!["sh", "-c", "while true; do :; done"]);
    }

    #[test]
    fn select_cmd_non_assert_honors_test_cmd_env() {
        let cmd = select_cmd(false, Some(r#"["echo","x"]"#), None).unwrap();
        assert_eq!(cmd, vec!["echo", "x"]);
    }

    #[test]
    fn select_cmd_non_assert_default_is_echo_hello() {
        let cmd = select_cmd(false, None, None).unwrap();
        assert_eq!(cmd, vec!["echo", "hello"]);
    }

    #[test]
    fn select_cmd_non_assert_ignores_assert_nfs_test_cmd_env() {
        // The dedicated assert-nfs env should never leak into the
        // non-assert path.
        let cmd = select_cmd(false, None, Some(r#"["should","not","apply"]"#)).unwrap();
        assert_eq!(cmd, vec!["echo", "hello"]);
    }
}
