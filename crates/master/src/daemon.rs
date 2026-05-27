//! Master daemon runtime — owns the `overmind master` lifecycle
//! (registry startup, AMQP connect, heartbeat ingestor/reaper startup,
//! supervision, graceful shutdown, registry cleanup, failure policy).
//!
//! The CLI shell (`main.rs`) keeps only argument parsing, config-load
//! failure presentation, and mapping the [`DaemonOutcome`] to a process
//! exit code. See Issue 26.

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::config::MasterConfig;

/// The result of one Master daemon run. The CLI maps this to a process
/// exit code; `code()` is the single, unit-testable mapping.
///
/// - `Clean` — SIGTERM/SIGINT graceful shutdown → exit 0.
/// - `Failed` — any startup error (docker/registry/AMQP/channel/state),
///   tokio runtime build failure, or the heartbeat ingestor exiting
///   unexpectedly → exit 1 (systemd `Restart=on-failure` restarts us).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonOutcome {
    Clean,
    Failed,
}

impl DaemonOutcome {
    /// Process exit code for this outcome. Bad-config (exit 2) never
    /// reaches here — it is handled in the CLI before the daemon runs.
    pub fn code(&self) -> u8 {
        match self {
            DaemonOutcome::Clean => 0,
            DaemonOutcome::Failed => 1,
        }
    }
}

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_signal(_sig: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

fn install_signal_handlers() {
    // SAFETY: handle_signal only stores to a static AtomicBool (async-signal-safe); it is extern "C", does not unwind, and does not allocate.
    unsafe {
        libc::signal(
            libc::SIGTERM,
            handle_signal as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGINT,
            handle_signal as *const () as libc::sighandler_t,
        );
    }
}

/// Run the Master daemon to completion. Installs signal handlers, builds
/// the current-thread tokio runtime, and drives the full lifecycle.
/// Returns a [`DaemonOutcome`]; the CLI maps it to the process exit code.
/// Takes ownership of `cfg` (the lifecycle future moves it).
pub fn run(cfg: MasterConfig) -> DaemonOutcome {
    let hb_cfg = cfg.heartbeat_settings();

    // `run` is a public entry point; clear the process-global signal
    // atomic so a fresh daemon run never inherits a STOP set by a
    // previous run in the same process (no-op for the single
    // `overmind master` call, defensive for library/test callers).
    STOP.store(false, Ordering::Relaxed);

    install_signal_handlers();

    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("[overmind master] tokio runtime build failed: {e}");
            return DaemonOutcome::Failed;
        }
    };

    rt.block_on(async move {
        let docker = match bollard::Docker::connect_with_unix_defaults() {
            Ok(d) => d,
            Err(e) => {
                tracing::error!("docker engine unreachable on startup: {e:#}");
                return DaemonOutcome::Failed;
            }
        };
        if let Err(e) = crate::registry::ensure_running(&docker).await {
            tracing::error!("ensuring overmind-registry: {e:#}");
            return DaemonOutcome::Failed;
        }

        let client = match crate::amqp::AmqpClient::connect(&cfg.master.rabbitmq_url).await {
            Ok(c) => c,
            Err(e) => {
                tracing::error!("connecting to broker: {e:#}");
                crate::registry::stop_and_remove(&docker).await;
                return DaemonOutcome::Failed;
            }
        };
        let hb_ingest = match crate::job_transport::HeartbeatIngestChannel::open(&client).await {
            Ok(c) => c,
            Err(e) => {
                tracing::error!("opening ingestor channel: {e:#}");
                crate::registry::stop_and_remove(&docker).await;
                return DaemonOutcome::Failed;
            }
        };

        let store = match crate::state::StateStore::open(&cfg.master.database_url).await {
            Ok(s) => s,
            Err(e) => {
                tracing::error!("opening state DB: {e:#}");
                crate::registry::stop_and_remove(&docker).await;
                return DaemonOutcome::Failed;
            }
        };

        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);

        // Bridge the C-signal-driven STOP atomic onto the watch channel
        // so async tasks can observe shutdown via `changed().await`.
        let shutdown_tx_for_bridge = shutdown_tx.clone();
        tokio::spawn(async move {
            while !STOP.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let _ = shutdown_tx_for_bridge.send(true);
        });

        let ingestor_handle = tokio::spawn(hb_ingest.run(store.clone(), shutdown_rx.clone()));
        let reaper_handle = tokio::spawn(crate::heartbeat::run_reaper(
            store.clone(),
            Duration::from_secs(hb_cfg.reaper_interval_seconds),
            hb_cfg.stale_threshold_seconds,
            shutdown_rx.clone(),
        ));

        // Phase 2f (#149) Reconciler Loop wiring. The periodic timer +
        // trigger endpoint are spawned unconditionally; when
        // `master.reconciler.repo_path` is unset (or unresolvable) the
        // pass itself is a no-op so wakes are still coalesced and
        // audit-recorded. The endpoint binds only when the configured
        // secret-env variable is set and non-empty.
        let reconciler_cfg = cfg.reconciler_settings();
        let secret = std::env::var(&reconciler_cfg.trigger_secret_env).ok();
        let coalescer = std::sync::Arc::new(crate::reconciler_loop::Coalescer::new());

        let pass: std::sync::Arc<dyn crate::reconciler_loop::ReconcilerPass> =
            match &reconciler_cfg.repo_path {
                Some(path) => match crate::workpad::GhWorkpadStore::from_repo_path(path) {
                    Ok(w) => {
                        let repo = w.slug().to_string();
                        std::sync::Arc::new(crate::reconciler_loop::DispatchOncePass {
                            cfg: cfg.clone(),
                            state: store.clone(),
                            repo,
                            repo_path: path.clone(),
                        })
                    }
                    Err(e) => {
                        tracing::warn!(
                            "reconciler.repo_path slug resolution failed ({e:#}); pass disabled"
                        );
                        std::sync::Arc::new(crate::reconciler_loop::NoOpPass)
                    }
                },
                None => {
                    tracing::warn!(
                        "reconciler.repo_path not set; pass disabled (periodic + endpoint still active)"
                    );
                    std::sync::Arc::new(crate::reconciler_loop::NoOpPass)
                }
            };

        let consumer_handle = tokio::spawn(crate::reconciler_loop::run_consumer(
            coalescer.clone(),
            pass,
            shutdown_rx.clone(),
        ));
        let timer_handle = tokio::spawn(crate::reconciler_loop::run_periodic_timer(
            coalescer.clone(),
            Duration::from_secs(reconciler_cfg.interval_seconds),
            shutdown_rx.clone(),
        ));
        let endpoint_handle = match secret {
            Some(sec) if !sec.is_empty() => {
                let bind = cfg.master.bind_addr.clone();
                Some(tokio::spawn(crate::trigger_endpoint::run_endpoint(
                    bind,
                    std::sync::Arc::new(sec),
                    coalescer.clone(),
                    shutdown_rx.clone(),
                )))
            }
            _ => {
                tracing::warn!(
                    "{} not set — POST /reconcile endpoint disabled; periodic safety-net still active",
                    reconciler_cfg.trigger_secret_env
                );
                None
            }
        };

        eprintln!(
            "[overmind master] heartbeat ingestor + reaper started (interval={}s, threshold={}s); idling until SIGTERM",
            hb_cfg.reaper_interval_seconds, hb_cfg.stale_threshold_seconds
        );
        let _ = io::stderr().flush();

        // Idle until SIGTERM OR the ingestor exits prematurely. If the
        // ingestor returns before shutdown is signaled (broker disconnect,
        // consumer stream None/Err) the daemon would otherwise keep
        // running with no observability into worker liveness — every
        // worker would silently go stale forever. Exit non-zero so
        // systemd's `Restart=on-failure` (already set in
        // overmind.service) restarts the whole master and re-runs the
        // AMQP+state bootstrap path.
        let mut ingestor_failed = false;
        loop {
            if STOP.load(Ordering::Relaxed) {
                break;
            }
            if ingestor_handle.is_finished() {
                tracing::error!(
                    "heartbeat ingestor exited unexpectedly (broker disconnect?); failing daemon for systemd restart"
                );
                ingestor_failed = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(1000)).await;
        }
        let _ = shutdown_tx.send(true);

        eprintln!("[overmind master] received shutdown signal, awaiting tasks");
        let _ = tokio::time::timeout(Duration::from_secs(5), ingestor_handle).await;
        let _ = tokio::time::timeout(Duration::from_secs(5), reaper_handle).await;
        let _ = tokio::time::timeout(Duration::from_secs(5), consumer_handle).await;
        let _ = tokio::time::timeout(Duration::from_secs(5), timer_handle).await;
        if let Some(h) = endpoint_handle {
            let _ = tokio::time::timeout(Duration::from_secs(5), h).await;
        }

        eprintln!("[overmind master] stopping overmind-registry");
        crate::registry::stop_and_remove(&docker).await;
        if ingestor_failed {
            eprintln!("[overmind master] exiting non-zero (ingestor failure) — systemd will restart");
            let _ = io::stderr().flush();
            DaemonOutcome::Failed
        } else {
            eprintln!("[overmind master] clean exit");
            let _ = io::stderr().flush();
            DaemonOutcome::Clean
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_outcome_maps_to_zero() {
        assert_eq!(DaemonOutcome::Clean.code(), 0);
    }

    #[test]
    fn failed_outcome_maps_to_one() {
        assert_eq!(DaemonOutcome::Failed.code(), 1);
    }
}
