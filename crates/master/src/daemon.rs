//! Master daemon runtime — owns the `overmind master` lifecycle
//! (registry startup, AMQP connect, heartbeat ingestor/reaper startup,
//! supervision, graceful shutdown, registry cleanup, failure policy).
//!
//! The CLI shell (`main.rs`) keeps only argument parsing, config-load
//! failure presentation, and mapping the [`DaemonOutcome`] to a process
//! exit code. See Issue 26.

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
