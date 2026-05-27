//! Phase 2f (#149) Reconciler Loop — periodic + trigger-driven master-owned
//! safety-net pass. Coalescing primitive + audit event shape live here;
//! HTTP I/O is the sibling `trigger_endpoint` module's job.

use serde::{Deserialize, Serialize};

/// Why the loop woke up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WakeKind {
    Periodic,
    Trigger,
    TriggerBadSecret,
    TriggerCoalesced,
}

impl WakeKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            WakeKind::Periodic => "periodic",
            WakeKind::Trigger => "trigger",
            WakeKind::TriggerBadSecret => "trigger-bad-secret",
            WakeKind::TriggerCoalesced => "trigger-coalesced",
        }
    }
}

/// One operator-readable audit line for a wake or pass completion.
/// Rendered as a single JSON line via `tracing::info!` so operators can
/// `journalctl -u overmind-master | grep reconciler`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReconcilerAuditEvent {
    pub kind: WakeKind,
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pass_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
}

/// The actual reconcile work the loop drives. Trait-injected so unit/integration
/// tests can fake the pass; the daemon wires it to a function that calls
/// `dispatch::dispatch_once_reconciled`.
#[async_trait::async_trait]
pub trait ReconcilerPass: Send + Sync + 'static {
    /// Run one full reconcile pass. Must be idempotent (the loop may call it
    /// twice in a row if a trigger arrives just after a periodic wake).
    /// Returns a short operator-safe outcome string ("ok", "no-op", or an
    /// error category) that becomes `ReconcilerAuditEvent.outcome`.
    async fn run_once(&self) -> String;
}

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::sync::Mutex;
use tokio::sync::{watch, Notify};

/// Single-flight wake signal. `notify()` is cheap and idempotent: if a pass is
/// already running OR a wake is already queued, additional calls collapse.
/// Backed by `tokio::sync::Notify` whose `notify_one` already implements
/// "at most one pending permit", which is exactly the coalescing semantics
/// the AC asks for.
pub struct Coalescer {
    notify: Notify,
    pending: AtomicBool,
    last_kind: Mutex<WakeKind>,
}

impl Coalescer {
    pub fn new() -> Self {
        Self {
            notify: Notify::new(),
            pending: AtomicBool::new(false),
            last_kind: Mutex::new(WakeKind::Periodic),
        }
    }

    /// Signal a wake. If a wake is already pending OR a pass is running, this
    /// is a no-op aside from updating the "last wake kind" stamp used by audit.
    pub fn notify(&self, kind: WakeKind) {
        {
            let mut guard = self.last_kind.lock().unwrap();
            *guard = kind;
        }
        // CAS false→true; only the first transition arms a Notify permit.
        if self
            .pending
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            self.notify.notify_one();
        }
    }

    fn take_kind(&self) -> WakeKind {
        let guard = self.last_kind.lock().unwrap();
        *guard
    }
}

impl Default for Coalescer {
    fn default() -> Self {
        Self::new()
    }
}

/// Drive `pass.run_once()` each time `Coalescer::notify` fires; exits on
/// `shutdown_rx.changed() == true`. Idempotent: safe to call `notify` from
/// many tasks; safe to call `run_consumer` exactly once per `Coalescer`.
pub async fn run_consumer<P: ReconcilerPass + ?Sized>(
    coal: Arc<Coalescer>,
    pass: Arc<P>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    loop {
        tokio::select! {
            _ = coal.notify.notified() => {
                // Snapshot the wake kind BEFORE releasing `pending` so a
                // concurrent notify() racing in can't overwrite last_kind
                // before this iteration audits it. Then release `pending`
                // so a notify arriving mid-pass re-arms the next iteration
                // (= one follow-up pass).
                let kind = coal.take_kind();
                coal.pending.store(false, Ordering::Release);
                let started_at = chrono::Utc::now()
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                let outcome = pass.run_once().await;
                let ev = ReconcilerAuditEvent {
                    kind,
                    at: started_at,
                    pass_id: None,
                    outcome: Some(outcome),
                };
                emit_audit(&ev);
            }
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    return;
                }
            }
        }
    }
}

/// Periodic safety-net timer: every `interval` ticks, notify the coalescer.
/// Exits on shutdown. Uses `tokio::time::interval` so the test can drive it
/// deterministically via `tokio::time::advance` under `start_paused`.
pub async fn run_periodic_timer(
    coal: Arc<Coalescer>,
    interval: std::time::Duration,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut ticker = tokio::time::interval(interval);
    // Skip the immediate tick `interval` fires on first poll; the daemon's
    // periodic pass is a *safety net*, not "always run once on boot".
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    ticker.tick().await; // consume the immediate tick

    loop {
        tokio::select! {
            _ = ticker.tick() => {
                coal.notify(WakeKind::Periodic);
            }
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    return;
                }
            }
        }
    }
}

/// Production `ReconcilerPass` adapter: calls `dispatch_once_reconciled`
/// against the daemon's real GitHub-backed seams. Wired by `daemon::run`
/// only when `master.reconciler.repo_path` is configured. Outcome string
/// is "ok" or "error:dispatch_once" — operator-safe; the actual error
/// detail goes to the tracing log.
pub struct DispatchOncePass {
    pub cfg: crate::config::MasterConfig,
    pub state: crate::state::StateStore,
    pub repo: String,
    pub repo_path: std::path::PathBuf,
}

#[async_trait::async_trait]
impl ReconcilerPass for DispatchOncePass {
    async fn run_once(&self) -> String {
        let workpad = match crate::workpad::GhWorkpadStore::from_repo_path(&self.repo_path) {
            Ok(w) => w,
            Err(e) => {
                tracing::warn!(target: "overmind::reconciler", "workpad resolve failed: {e:#}");
                return "error:workpad_resolve".to_string();
            }
        };
        let gh = crate::reconcile_guard::GhBoundedPrLookup {
            repo: self.repo.clone(),
        };
        let source = crate::dispatch::GhReadyCandidateSource {
            repo: self.repo.clone(),
        };
        let now = crate::protocol::now_rfc3339();
        match crate::dispatch::dispatch_once_reconciled(
            &self.cfg,
            &self.state,
            &source,
            &workpad,
            &gh,
            &now,
        )
        .await
        {
            Ok(_) => "ok".to_string(),
            Err(e) => {
                tracing::warn!(target: "overmind::reconciler", "pass failed: {e:#}");
                "error:dispatch_once".to_string()
            }
        }
    }
}

/// Stand-in `ReconcilerPass` for when the daemon has no `repo_path`
/// configured: periodic and trigger wakes still record audit, the pass
/// itself is a no-op. Real wiring lives in `DispatchOncePass`.
pub struct NoOpPass;

#[async_trait::async_trait]
impl ReconcilerPass for NoOpPass {
    async fn run_once(&self) -> String {
        "no-op".to_string()
    }
}

fn emit_audit(ev: &ReconcilerAuditEvent) {
    match serde_json::to_string(ev) {
        Ok(line) => tracing::info!(target: "overmind::reconciler", "{line}"),
        Err(e) => tracing::warn!(target: "overmind::reconciler", "audit serialize failed: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_event_serializes_minimal() {
        let ev = ReconcilerAuditEvent {
            kind: WakeKind::Periodic,
            at: "2026-05-27T00:00:00.000Z".into(),
            pass_id: None,
            outcome: Some("ok".into()),
        };
        let s = serde_json::to_string(&ev).unwrap();
        assert!(s.contains("\"kind\":\"periodic\""));
        assert!(s.contains("\"outcome\":\"ok\""));
        assert!(!s.contains("pass_id"));
    }

    #[test]
    fn wake_kinds_have_stable_strings() {
        assert_eq!(WakeKind::Periodic.as_str(), "periodic");
        assert_eq!(WakeKind::Trigger.as_str(), "trigger");
        assert_eq!(WakeKind::TriggerBadSecret.as_str(), "trigger-bad-secret");
        assert_eq!(WakeKind::TriggerCoalesced.as_str(), "trigger-coalesced");
    }

    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    struct CountingPass {
        counter: Arc<AtomicU32>,
        delay: Duration,
    }

    #[async_trait::async_trait]
    impl ReconcilerPass for CountingPass {
        async fn run_once(&self) -> String {
            // Bump on entry so a sibling task can observe "in flight".
            self.counter.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(self.delay).await;
            "ok".into()
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn consumer_runs_one_pass_per_notification_when_idle() {
        let counter = Arc::new(AtomicU32::new(0));
        let pass = Arc::new(CountingPass {
            counter: counter.clone(),
            delay: Duration::from_millis(0),
        });
        let coal = Arc::new(Coalescer::new());

        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let handle = tokio::spawn(run_consumer(coal.clone(), pass.clone(), shutdown_rx));

        for _ in 0..3 {
            coal.notify(WakeKind::Trigger);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let _ = shutdown_tx.send(true);
        let _ = handle.await;

        assert_eq!(counter.load(Ordering::SeqCst), 3);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn coalesces_overlapping_notifies_into_at_most_one_followup_pass() {
        let counter = Arc::new(AtomicU32::new(0));
        let pass = Arc::new(CountingPass {
            counter: counter.clone(),
            delay: Duration::from_millis(80),
        });
        let coal = Arc::new(Coalescer::new());

        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let handle = tokio::spawn(run_consumer(coal.clone(), pass.clone(), shutdown_rx));

        // Kick off pass #1.
        coal.notify(WakeKind::Trigger);
        // While #1 is sleeping, fire a burst — these must collapse into ONE follow-up.
        tokio::time::sleep(Duration::from_millis(10)).await;
        for _ in 0..10 {
            coal.notify(WakeKind::Trigger);
        }

        // Wait long enough for #1 + 1 collapsed follow-up to finish.
        tokio::time::sleep(Duration::from_millis(250)).await;
        let _ = shutdown_tx.send(true);
        let _ = handle.await;

        let final_count = counter.load(Ordering::SeqCst);
        assert_eq!(
            final_count, 2,
            "expected exactly 2 passes (initial + one collapsed follow-up), got {final_count}"
        );
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn periodic_timer_fires_on_interval() {
        let counter = Arc::new(AtomicU32::new(0));
        let pass = Arc::new(CountingPass {
            counter: counter.clone(),
            delay: Duration::from_millis(0),
        });
        let coal = Arc::new(Coalescer::new());

        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let consumer = tokio::spawn(run_consumer(
            coal.clone(),
            pass.clone(),
            shutdown_rx.clone(),
        ));
        let timer = tokio::spawn(run_periodic_timer(
            coal.clone(),
            Duration::from_secs(60),
            shutdown_rx,
        ));

        // Let both spawned tasks get their first poll at virtual t=0 so the
        // timer consumes its immediate tick before any advance. Without this
        // `tokio::time::advance` runs first and the immediate tick is consumed
        // at t=60s, eating one of the three intervals we drive below.
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;

        // Advance virtual time across THREE intervals.
        for _ in 0..3 {
            tokio::time::advance(Duration::from_secs(60)).await;
            // Let the consumer drain.
            tokio::task::yield_now().await;
            tokio::task::yield_now().await;
        }
        let _ = shutdown_tx.send(true);
        let _ = timer.await;
        let _ = consumer.await;

        let got = counter.load(Ordering::SeqCst);
        assert!(
            got >= 3,
            "expected at least 3 periodic passes after 3*interval advances, got {got}"
        );
    }
}
