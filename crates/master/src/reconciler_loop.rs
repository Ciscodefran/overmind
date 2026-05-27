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
}
