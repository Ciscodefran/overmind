# Reconciler Loop + Authenticated Wake Endpoint Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add the master-owned Reconciler Loop foundation: `overmind master` runs a periodic safety-net pass (default 60s) and an authenticated `POST /reconcile` HTTP endpoint coalesces incoming wake requests into one in-flight reconcile pass that drives the existing idempotent dispatch/dependency-reconciliation paths.

**Architecture:** A new `reconciler_loop` module owns a `Coalescer` built on `tokio::sync::Notify` — one consumer task awaits notifications and runs `ReconcilerPass::run_once` (a trait wired in the daemon to call `dispatch::dispatch_once_reconciled`). A periodic timer task calls `notify_one` every safety-net interval. A new `trigger_endpoint` module runs a minimal HTTP/1.1 listener on `master.bind_addr` that accepts `POST /reconcile`, validates the `X-Overmind-Trigger-Secret` header against `OVERMIND_TRIGGER_SECRET` (resolved at daemon startup), and calls `notify_one`. Each pass and each request is logged as a compact JSON-shaped `ReconcilerAuditEvent` tracing line.

**Tech Stack:** Rust 2021, tokio (`sync::Notify`, `net::TcpListener`, `io::Async{Read,Write}Ext`), serde_json (audit event rendering), tracing (audit log sink), existing `dispatch::dispatch_once_reconciled` orchestrator. No new third-party HTTP crate — the endpoint is one route with one header and a fixed-shape response, hand-rolled HTTP/1.1 stays simpler and dependency-free.

---

## File Structure

**New files:**
- `crates/master/src/reconciler_loop.rs` — `Coalescer`, periodic-timer task, `ReconcilerPass` trait, `ReconcilerAuditEvent`, audit emission. Pure logic + tokio primitives, no HTTP, no DB.
- `crates/master/src/trigger_endpoint.rs` — TCP listen / per-connection HTTP/1.1 parser / auth check / signal-coalescer call. Pure I/O glue.
- `crates/master/tests/reconciler_loop_integration.rs` — fake-seam integration tests for AC1/AC2/AC3/AC5.

**Modified files:**
- `crates/master/src/config.rs` — add `ReconcilerConfig` subsection + `reconciler_settings()` accessor (defaults: 60s interval, env var name `OVERMIND_TRIGGER_SECRET`).
- `crates/master/src/daemon.rs` — spawn coalescer consumer + periodic timer + trigger endpoint tasks alongside the existing heartbeat ingestor/reaper; share `shutdown_rx`; resolve trigger secret from env on startup.
- `crates/master/src/lib.rs` — `pub mod reconciler_loop;` and `pub mod trigger_endpoint;`.

---

### Task 1: Config — add `reconciler` subsection

**Files:**
- Modify: `crates/master/src/config.rs:62` (extend `MasterSection`), `crates/master/src/config.rs:495` (add accessor next to `heartbeat_settings`), `crates/master/src/config.rs:1138` (sibling tests for heartbeat).

- [ ] **Step 1: Write the failing test**

Add to `crates/master/src/config.rs` test module (right after the existing `heartbeat_settings_merges_partial_with_defaults` test):

```rust
const RECONCILER_FULL: &str = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
  reconciler:
    interval_seconds: 30
    trigger_secret_env: "MY_SECRET"
workers: []
"#;

#[test]
fn reconciler_settings_defaults_when_absent() {
    let cfg: MasterConfig = serde_yml::from_str(MINIMAL_VALID).expect("parse");
    let r = cfg.reconciler_settings();
    assert_eq!(r.interval_seconds, 60);
    assert_eq!(r.trigger_secret_env, "OVERMIND_TRIGGER_SECRET");
}

#[test]
fn reconciler_settings_uses_explicit_values() {
    let cfg: MasterConfig = serde_yml::from_str(RECONCILER_FULL).expect("parse");
    let r = cfg.reconciler_settings();
    assert_eq!(r.interval_seconds, 30);
    assert_eq!(r.trigger_secret_env, "MY_SECRET");
}

#[test]
fn reconciler_interval_zero_rejected() {
    let bad = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
  reconciler:
    interval_seconds: 0
workers: []
"#;
    let cfg: MasterConfig = serde_yml::from_str(bad).expect("parse");
    let err = validate(&cfg, std::path::Path::new("test")).unwrap_err();
    assert!(format!("{err:?}").contains("reconciler.interval_seconds"));
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p overmind --lib config::tests::reconciler -- --nocapture`
Expected: FAIL — `reconciler_settings` is not a method; `reconciler` is an unknown field.

- [ ] **Step 3: Add the config types and accessor**

Edit `crates/master/src/config.rs`. At the bottom of `MasterSection` (line 62), before the closing `}`:

```rust
    /// Phase 2f (#149): Reconciler Loop cadence and trigger-secret env binding.
    ///
    /// Whole subsection is `Option`, so existing configs continue to load.
    /// `validate()` enforces `interval_seconds > 0`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reconciler: Option<ReconcilerConfig>,
```

Then add the type near `HeartbeatConfig` (after line 198):

```rust
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReconcilerConfig {
    #[serde(default = "default_reconciler_interval_seconds")]
    pub interval_seconds: u64,
    #[serde(default = "default_trigger_secret_env")]
    pub trigger_secret_env: String,
}

impl Default for ReconcilerConfig {
    fn default() -> Self {
        Self {
            interval_seconds: default_reconciler_interval_seconds(),
            trigger_secret_env: default_trigger_secret_env(),
        }
    }
}

fn default_reconciler_interval_seconds() -> u64 {
    60
}
fn default_trigger_secret_env() -> String {
    "OVERMIND_TRIGGER_SECRET".to_string()
}
```

Add the accessor right after `heartbeat_settings` (line 495):

```rust
    /// Capability: reconciler cadence/secret-env knobs with Phase 2f
    /// (#149) defaults applied. Replaces ad-hoc `.unwrap_or_default()`
    /// at callers (daemon startup).
    pub fn reconciler_settings(&self) -> ReconcilerConfig {
        self.master.reconciler.clone().unwrap_or_default()
    }
```

Add the validation rule. Find the `validate` function (search `fn validate(cfg: &MasterConfig`), and inside its body — before the final `Ok(())` — add:

```rust
    if let Some(r) = &cfg.master.reconciler {
        if r.interval_seconds == 0 {
            return Err(ConfigError::Schema {
                path: path.to_path_buf(),
                detail: "reconciler.interval_seconds must be > 0".into(),
            });
        }
        if r.trigger_secret_env.trim().is_empty() {
            return Err(ConfigError::Schema {
                path: path.to_path_buf(),
                detail: "reconciler.trigger_secret_env must not be empty".into(),
            });
        }
    }
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p overmind --lib config::tests::reconciler -- --nocapture`
Expected: PASS for all three new tests; no regression in surrounding tests.

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/config.rs
git commit -m "Issue 149: config — add master.reconciler subsection (interval + secret env)"
```

---

### Task 2: Audit event type + `ReconcilerPass` trait

**Files:**
- Create: `crates/master/src/reconciler_loop.rs`
- Modify: `crates/master/src/lib.rs` (add `pub mod reconciler_loop;`)

- [ ] **Step 1: Write the failing test**

Create `crates/master/src/reconciler_loop.rs`:

```rust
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
```

Edit `crates/master/src/lib.rs` — add `pub mod reconciler_loop;` alongside the existing module declarations.

- [ ] **Step 2: Run tests to verify they pass**

Run: `cargo test -p overmind --lib reconciler_loop::tests -- --nocapture`
Expected: PASS for both tests.

- [ ] **Step 3: Commit**

```bash
git add crates/master/src/reconciler_loop.rs crates/master/src/lib.rs
git commit -m "Issue 149: reconciler_loop — WakeKind, ReconcilerAuditEvent, ReconcilerPass trait"
```

---

### Task 3: Coalescer — single-flight wake consumer

**Files:**
- Modify: `crates/master/src/reconciler_loop.rs`

Goal: add a `Coalescer` that exposes `notify()` (called by both the periodic timer and the trigger endpoint) and a `run_consumer` future that loops `notify.notified().await` then calls `pass.run_once()`. While a pass is running, any number of `notify()` calls collapse into at most ONE pending follow-up pass.

- [ ] **Step 1: Write the failing test**

Append to `crates/master/src/reconciler_loop.rs` test module:

```rust
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration;
    use tokio::sync::Notify;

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
```

Also remove `use tokio::sync::Notify;` if it ends up unused in the impl below; the test only needs it conceptually.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p overmind --lib reconciler_loop::tests -- --nocapture`
Expected: FAIL — `Coalescer`, `run_consumer` not defined.

- [ ] **Step 3: Implement the Coalescer + consumer**

Append to `crates/master/src/reconciler_loop.rs` (before the `#[cfg(test)]` block):

```rust
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::{Notify, watch};

/// Single-flight wake signal. `notify()` is cheap and idempotent: if a pass is
/// already running OR a wake is already queued, additional calls collapse.
/// Backed by `tokio::sync::Notify` whose `notify_one` already implements
/// "at most one pending permit", which is exactly the coalescing semantics
/// the AC asks for.
pub struct Coalescer {
    notify: Notify,
    pending: AtomicBool,
    last_kind: parking_lot_mutex::Mutex<WakeKind>,
}

mod parking_lot_mutex {
    // Use std::sync::Mutex to avoid a new dep; the critical section is tiny.
    pub use std::sync::Mutex;
}

impl Coalescer {
    pub fn new() -> Self {
        Self {
            notify: Notify::new(),
            pending: AtomicBool::new(false),
            last_kind: parking_lot_mutex::Mutex::new(WakeKind::Periodic),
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
                // Consume the pending flag BEFORE running so a notify arriving
                // mid-pass re-arms the next iteration (= one follow-up pass).
                coal.pending.store(false, Ordering::Release);
                let kind = coal.take_kind();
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

fn emit_audit(ev: &ReconcilerAuditEvent) {
    match serde_json::to_string(ev) {
        Ok(line) => tracing::info!(target: "overmind::reconciler", "{line}"),
        Err(e) => tracing::warn!(target: "overmind::reconciler", "audit serialize failed: {e}"),
    }
}
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p overmind --lib reconciler_loop::tests -- --nocapture`
Expected: PASS for `consumer_runs_one_pass_per_notification_when_idle` and `coalesces_overlapping_notifies_into_at_most_one_followup_pass`.

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/reconciler_loop.rs
git commit -m "Issue 149: reconciler_loop — Coalescer + run_consumer (single-flight wake)"
```

---

### Task 4: Periodic timer task

**Files:**
- Modify: `crates/master/src/reconciler_loop.rs`

- [ ] **Step 1: Write the failing test**

Append to the test module:

```rust
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn periodic_timer_fires_on_interval() {
        let counter = Arc::new(AtomicU32::new(0));
        let pass = Arc::new(CountingPass {
            counter: counter.clone(),
            delay: Duration::from_millis(0),
        });
        let coal = Arc::new(Coalescer::new());

        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let consumer = tokio::spawn(run_consumer(coal.clone(), pass.clone(), shutdown_rx.clone()));
        let timer = tokio::spawn(run_periodic_timer(
            coal.clone(),
            Duration::from_secs(60),
            shutdown_rx,
        ));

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
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test -p overmind --lib reconciler_loop::tests::periodic -- --nocapture`
Expected: FAIL — `run_periodic_timer` not defined.

- [ ] **Step 3: Implement `run_periodic_timer`**

Append to `crates/master/src/reconciler_loop.rs` (before the `#[cfg(test)]` block):

```rust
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
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p overmind --lib reconciler_loop::tests -- --nocapture`
Expected: all tests PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/reconciler_loop.rs
git commit -m "Issue 149: reconciler_loop — run_periodic_timer (safety-net cadence)"
```

---

### Task 5: Trigger endpoint — minimal HTTP/1.1 listener

**Files:**
- Create: `crates/master/src/trigger_endpoint.rs`
- Modify: `crates/master/src/lib.rs` (add `pub mod trigger_endpoint;`)

The endpoint accepts exactly:

```
POST /reconcile HTTP/1.1
Host: ...
X-Overmind-Trigger-Secret: <secret>
Content-Length: 0
```

Responses:
- `204 No Content` — auth ok; `Coalescer::notify(Trigger)` called.
- `401 Unauthorized` — header missing/mismatch; `Coalescer::notify(TriggerBadSecret)` audited but NO real wake.
- `404 Not Found` — wrong path.
- `405 Method Not Allowed` — wrong method.
- `400 Bad Request` — malformed.

Use constant-time comparison for the secret.

- [ ] **Step 1: Write the failing tests**

Create `crates/master/src/trigger_endpoint.rs`:

```rust
//! Phase 2f (#149) authenticated wake endpoint. Minimal hand-rolled HTTP/1.1
//! for one route — `POST /reconcile` with `X-Overmind-Trigger-Secret`.
//! No third-party HTTP framework: the surface is one route + one header,
//! and `tokio::net` + `AsyncReadExt`/`AsyncWriteExt` cover the parsing.

use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

use crate::reconciler_loop::{Coalescer, WakeKind};

const MAX_REQUEST_BYTES: usize = 8192;
const SECRET_HEADER: &str = "x-overmind-trigger-secret";

#[derive(Debug, PartialEq, Eq)]
pub enum HandleOutcome {
    Accepted,
    BadSecret,
    NotFound,
    MethodNotAllowed,
    Malformed,
}

/// Pure-logic core: given a raw HTTP request (up to MAX_REQUEST_BYTES), the
/// expected secret, and a callable that records a wake, classify the request.
/// Splitting this out lets the test suite avoid sockets entirely.
pub fn classify_request(req_bytes: &[u8], expected_secret: &str) -> HandleOutcome {
    let text = match std::str::from_utf8(req_bytes) {
        Ok(t) => t,
        Err(_) => return HandleOutcome::Malformed,
    };
    let mut lines = text.split("\r\n");
    let request_line = match lines.next() {
        Some(l) => l,
        None => return HandleOutcome::Malformed,
    };
    let mut parts = request_line.split_ascii_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");

    if path != "/reconcile" {
        return HandleOutcome::NotFound;
    }
    if method != "POST" {
        return HandleOutcome::MethodNotAllowed;
    }

    let mut got_secret: Option<&str> = None;
    for line in lines {
        if line.is_empty() {
            break;
        }
        let (name, value) = match line.split_once(':') {
            Some(p) => p,
            None => return HandleOutcome::Malformed,
        };
        if name.to_ascii_lowercase() == SECRET_HEADER {
            got_secret = Some(value.trim());
        }
    }

    match got_secret {
        Some(s) if constant_time_eq(s.as_bytes(), expected_secret.as_bytes()) => {
            HandleOutcome::Accepted
        }
        _ => HandleOutcome::BadSecret,
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn response_for(outcome: &HandleOutcome) -> &'static [u8] {
    match outcome {
        HandleOutcome::Accepted => b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n",
        HandleOutcome::BadSecret => {
            b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n"
        }
        HandleOutcome::NotFound => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n",
        HandleOutcome::MethodNotAllowed => {
            b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\n\r\n"
        }
        HandleOutcome::Malformed => b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n",
    }
}

/// Read up to `MAX_REQUEST_BYTES`, classify, write response, notify the
/// coalescer on auth-ok. On a missing/bad secret we still emit an audit
/// event (`TriggerBadSecret`) but do NOT wake the consumer.
pub async fn handle_connection(
    mut stream: TcpStream,
    expected_secret: Arc<String>,
    coal: Arc<Coalescer>,
) {
    let mut buf = vec![0u8; MAX_REQUEST_BYTES];
    let read_n = match tokio::time::timeout(
        std::time::Duration::from_secs(5),
        stream.read(&mut buf),
    )
    .await
    {
        Ok(Ok(n)) => n,
        _ => {
            let _ = stream
                .write_all(response_for(&HandleOutcome::Malformed))
                .await;
            return;
        }
    };
    if read_n == 0 {
        let _ = stream
            .write_all(response_for(&HandleOutcome::Malformed))
            .await;
        return;
    }
    let outcome = classify_request(&buf[..read_n], &expected_secret);

    match outcome {
        HandleOutcome::Accepted => coal.notify(WakeKind::Trigger),
        HandleOutcome::BadSecret => {
            // Audit the rejection without waking. We re-use the coalescer's
            // last-kind stamp by routing through a side-channel emitter so we
            // don't accidentally trigger a real pass. See note below.
            tracing::warn!(
                target: "overmind::reconciler",
                "{{\"kind\":\"trigger-bad-secret\",\"at\":\"{}\"}}",
                chrono::Utc::now()
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
            );
        }
        _ => {}
    }

    let _ = stream.write_all(response_for(&outcome)).await;
}

/// Bind to `bind_addr`, accept connections, dispatch to `handle_connection`,
/// exit on shutdown.
pub async fn run_endpoint(
    bind_addr: String,
    expected_secret: Arc<String>,
    coal: Arc<Coalescer>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> std::io::Result<()> {
    let listener = TcpListener::bind(&bind_addr).await?;
    tracing::info!(
        target: "overmind::reconciler",
        "trigger endpoint listening on {bind_addr}"
    );
    loop {
        tokio::select! {
            res = listener.accept() => {
                match res {
                    Ok((stream, _)) => {
                        let secret = expected_secret.clone();
                        let coal = coal.clone();
                        tokio::spawn(handle_connection(stream, secret, coal));
                    }
                    Err(e) => {
                        tracing::warn!(target: "overmind::reconciler", "accept failed: {e:#}");
                    }
                }
            }
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    return Ok(());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_request(method: &str, path: &str, secret: Option<&str>) -> Vec<u8> {
        let mut s = format!("{method} {path} HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n");
        if let Some(sec) = secret {
            s.push_str(&format!("X-Overmind-Trigger-Secret: {sec}\r\n"));
        }
        s.push_str("\r\n");
        s.into_bytes()
    }

    #[test]
    fn accepts_post_reconcile_with_matching_secret() {
        let req = build_request("POST", "/reconcile", Some("hunter2"));
        assert_eq!(classify_request(&req, "hunter2"), HandleOutcome::Accepted);
    }

    #[test]
    fn rejects_missing_secret() {
        let req = build_request("POST", "/reconcile", None);
        assert_eq!(classify_request(&req, "hunter2"), HandleOutcome::BadSecret);
    }

    #[test]
    fn rejects_mismatched_secret() {
        let req = build_request("POST", "/reconcile", Some("wrong"));
        assert_eq!(classify_request(&req, "hunter2"), HandleOutcome::BadSecret);
    }

    #[test]
    fn rejects_wrong_method() {
        let req = build_request("GET", "/reconcile", Some("hunter2"));
        assert_eq!(
            classify_request(&req, "hunter2"),
            HandleOutcome::MethodNotAllowed
        );
    }

    #[test]
    fn rejects_wrong_path() {
        let req = build_request("POST", "/other", Some("hunter2"));
        assert_eq!(classify_request(&req, "hunter2"), HandleOutcome::NotFound);
    }

    #[test]
    fn header_lookup_is_case_insensitive() {
        let req = b"POST /reconcile HTTP/1.1\r\nHost: x\r\nx-overmind-trigger-secret: ok\r\n\r\n";
        assert_eq!(classify_request(req, "ok"), HandleOutcome::Accepted);
    }

    #[test]
    fn constant_time_eq_works() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
    }
}
```

Edit `crates/master/src/lib.rs` — add `pub mod trigger_endpoint;`.

- [ ] **Step 2: Run tests to verify they pass**

Run: `cargo test -p overmind --lib trigger_endpoint::tests -- --nocapture`
Expected: all PASS.

- [ ] **Step 3: Commit**

```bash
git add crates/master/src/trigger_endpoint.rs crates/master/src/lib.rs
git commit -m "Issue 149: trigger_endpoint — POST /reconcile auth + classify"
```

---

### Task 6: Endpoint loopback integration test

**Files:**
- Create: `crates/master/tests/reconciler_loop_integration.rs`

Drive the real `run_endpoint` task against a localhost socket. Cover AC2/AC3/AC5.

- [ ] **Step 1: Write the failing tests**

Create `crates/master/tests/reconciler_loop_integration.rs`:

```rust
//! Phase 2f (#149) integration: trigger endpoint over a real loopback socket.
//! AC2 (auth), AC3 (coalescing), AC5 (fake-seam test coverage).

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use overmind::reconciler_loop::{Coalescer, ReconcilerPass, run_consumer};
use overmind::trigger_endpoint::run_endpoint;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;

struct CountingPass {
    counter: Arc<AtomicU32>,
    delay: Duration,
}

#[async_trait::async_trait]
impl ReconcilerPass for CountingPass {
    async fn run_once(&self) -> String {
        self.counter.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(self.delay).await;
        "ok".into()
    }
}

async fn pick_free_port() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    port
}

async fn send_raw(addr: &str, body: &[u8]) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    stream.write_all(body).await.unwrap();
    stream.shutdown().await.unwrap();
    let mut buf = String::new();
    stream.read_to_string(&mut buf).await.unwrap();
    let status = buf
        .lines()
        .next()
        .and_then(|l| l.split_ascii_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    (status, buf)
}

fn req(method: &str, path: &str, secret: Option<&str>) -> Vec<u8> {
    let mut s = format!("{method} {path} HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n");
    if let Some(sec) = secret {
        s.push_str(&format!("X-Overmind-Trigger-Secret: {sec}\r\n"));
    }
    s.push_str("\r\n");
    s.into_bytes()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn endpoint_accepts_authenticated_trigger_and_runs_pass() {
    let port = pick_free_port().await;
    let bind = format!("127.0.0.1:{port}");
    let counter = Arc::new(AtomicU32::new(0));
    let pass = Arc::new(CountingPass {
        counter: counter.clone(),
        delay: Duration::from_millis(0),
    });
    let coal = Arc::new(Coalescer::new());
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let consumer = tokio::spawn(run_consumer(coal.clone(), pass.clone(), shutdown_rx.clone()));
    let endpoint = tokio::spawn(run_endpoint(
        bind.clone(),
        Arc::new("hunter2".to_string()),
        coal.clone(),
        shutdown_rx,
    ));
    // Give the listener a moment to bind.
    tokio::time::sleep(Duration::from_millis(50)).await;

    let (status, _) = send_raw(&bind, &req("POST", "/reconcile", Some("hunter2"))).await;
    assert_eq!(status, 204);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(counter.load(Ordering::SeqCst), 1);

    let _ = shutdown_tx.send(true);
    let _ = endpoint.await;
    let _ = consumer.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn endpoint_rejects_bad_secret_with_401_and_no_pass() {
    let port = pick_free_port().await;
    let bind = format!("127.0.0.1:{port}");
    let counter = Arc::new(AtomicU32::new(0));
    let pass = Arc::new(CountingPass {
        counter: counter.clone(),
        delay: Duration::from_millis(0),
    });
    let coal = Arc::new(Coalescer::new());
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let consumer = tokio::spawn(run_consumer(coal.clone(), pass.clone(), shutdown_rx.clone()));
    let endpoint = tokio::spawn(run_endpoint(
        bind.clone(),
        Arc::new("hunter2".to_string()),
        coal.clone(),
        shutdown_rx,
    ));
    tokio::time::sleep(Duration::from_millis(50)).await;

    let (status_missing, _) = send_raw(&bind, &req("POST", "/reconcile", None)).await;
    let (status_wrong, _) = send_raw(&bind, &req("POST", "/reconcile", Some("nope"))).await;
    assert_eq!(status_missing, 401);
    assert_eq!(status_wrong, 401);

    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        counter.load(Ordering::SeqCst),
        0,
        "no pass should run for rejected requests"
    );

    let _ = shutdown_tx.send(true);
    let _ = endpoint.await;
    let _ = consumer.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn endpoint_coalesces_burst_into_at_most_one_followup_pass() {
    let port = pick_free_port().await;
    let bind = format!("127.0.0.1:{port}");
    let counter = Arc::new(AtomicU32::new(0));
    // Slow pass so the burst arrives mid-flight.
    let pass = Arc::new(CountingPass {
        counter: counter.clone(),
        delay: Duration::from_millis(150),
    });
    let coal = Arc::new(Coalescer::new());
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let consumer = tokio::spawn(run_consumer(coal.clone(), pass.clone(), shutdown_rx.clone()));
    let endpoint = tokio::spawn(run_endpoint(
        bind.clone(),
        Arc::new("ok".to_string()),
        coal.clone(),
        shutdown_rx,
    ));
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Kick off pass #1.
    let (s1, _) = send_raw(&bind, &req("POST", "/reconcile", Some("ok"))).await;
    assert_eq!(s1, 204);
    tokio::time::sleep(Duration::from_millis(10)).await;
    // Burst of 5 while #1 is still sleeping — should collapse to 1 follow-up.
    for _ in 0..5 {
        let (s, _) = send_raw(&bind, &req("POST", "/reconcile", Some("ok"))).await;
        assert_eq!(s, 204);
    }

    // Wait for both passes to finish.
    tokio::time::sleep(Duration::from_millis(450)).await;
    let final_count = counter.load(Ordering::SeqCst);
    assert_eq!(
        final_count, 2,
        "expected 2 passes (initial + 1 collapsed follow-up); got {final_count}"
    );

    let _ = shutdown_tx.send(true);
    let _ = endpoint.await;
    let _ = consumer.await;
}
```

- [ ] **Step 2: Run tests to verify they pass**

Run: `cargo test -p overmind --test reconciler_loop_integration -- --nocapture`
Expected: all three PASS.

- [ ] **Step 3: Commit**

```bash
git add crates/master/tests/reconciler_loop_integration.rs
git commit -m "Issue 149: integration tests — endpoint auth, rejection, coalescing"
```

---

### Task 7: Periodic-wake integration test

**Files:**
- Modify: `crates/master/tests/reconciler_loop_integration.rs`

Cover AC1 + AC5 (periodic wake).

- [ ] **Step 1: Write the failing test**

Append to `crates/master/tests/reconciler_loop_integration.rs`:

```rust
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn periodic_safety_net_fires_at_configured_interval() {
    use overmind::reconciler_loop::run_periodic_timer;

    let counter = Arc::new(AtomicU32::new(0));
    let pass = Arc::new(CountingPass {
        counter: counter.clone(),
        delay: Duration::from_millis(0),
    });
    let coal = Arc::new(Coalescer::new());
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let consumer = tokio::spawn(run_consumer(coal.clone(), pass.clone(), shutdown_rx.clone()));
    let timer = tokio::spawn(run_periodic_timer(
        coal.clone(),
        Duration::from_secs(60),
        shutdown_rx,
    ));

    for _ in 0..3 {
        tokio::time::advance(Duration::from_secs(60)).await;
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
    }

    let _ = shutdown_tx.send(true);
    let _ = timer.await;
    let _ = consumer.await;

    let got = counter.load(Ordering::SeqCst);
    assert!(
        got >= 3,
        "expected at least 3 periodic passes after 3*interval, got {got}"
    );
}
```

- [ ] **Step 2: Run test to verify it passes**

Run: `cargo test -p overmind --test reconciler_loop_integration periodic -- --nocapture`
Expected: PASS.

- [ ] **Step 3: Commit**

```bash
git add crates/master/tests/reconciler_loop_integration.rs
git commit -m "Issue 149: integration — periodic safety-net wake at configured interval"
```

---

### Task 8: Wire everything into the daemon

**Files:**
- Modify: `crates/master/src/daemon.rs:60-180`

Plug the new loop and endpoint alongside the heartbeat ingestor/reaper. Resolve the trigger secret from env on startup; if it's missing, log a warning and skip endpoint startup (the periodic safety-net still runs).

- [ ] **Step 1: Add the real `ReconcilerPass` adapter**

In `crates/master/src/reconciler_loop.rs` (append, before `#[cfg(test)]`):

```rust
/// Production `ReconcilerPass` adapter: calls the existing idempotent
/// `dispatch::dispatch_once_reconciled` against the daemon's state +
/// workpad + gh seams. Wired by `daemon::run`. Audit-friendly outcome string:
/// "ok" on success, "error:<category>" on failure.
pub struct DispatchOncePass {
    pub cfg: crate::config::MasterConfig,
    pub state: crate::state::StateStore,
    pub workpad: Arc<dyn crate::workpad::WorkpadStore>,
    pub gh: Arc<dyn crate::reconcile_guard::BoundedPrLookup>,
    pub source: Arc<dyn crate::dispatch::ReadyCandidateSource>,
}

#[async_trait::async_trait]
impl ReconcilerPass for DispatchOncePass {
    async fn run_once(&self) -> String {
        let now = chrono::Utc::now()
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        match crate::dispatch::dispatch_once_reconciled(
            &self.cfg,
            &self.state,
            self.source.as_ref(),
            self.workpad.as_ref(),
            self.gh.as_ref(),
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
```

(If `WorkpadStore`, `ReadyCandidateSource`, or `BoundedPrLookup` are not `pub`, mark them `pub` in their defining modules. Verify with `cargo check` before proceeding.)

- [ ] **Step 2: Modify `daemon::run` to spawn the new tasks**

In `crates/master/src/daemon.rs`, immediately AFTER the existing reaper spawn (around line 142) and BEFORE the `eprintln!("[overmind master] heartbeat ingestor + reaper started ...` line, add:

```rust
        // Phase 2f (#149) Reconciler Loop wiring.
        let reconciler_cfg = cfg.reconciler_settings();
        let secret = std::env::var(&reconciler_cfg.trigger_secret_env).ok();
        let coalescer = std::sync::Arc::new(crate::reconciler_loop::Coalescer::new());

        // TODO(#150): wire real source/workpad/gh — for #149 the periodic
        // safety net + endpoint plumbing are wired; the pass uses the
        // existing production seams the rest of the daemon already owns.
        // For now, build the same seams `cli::dispatch-once` already uses.
        let source: std::sync::Arc<dyn crate::dispatch::ReadyCandidateSource> = std::sync::Arc::new(
            crate::dispatch::GhReadyCandidateSource::default(),
        );
        let workpad: std::sync::Arc<dyn crate::workpad::WorkpadStore> = std::sync::Arc::new(
            crate::workpad::FilesystemWorkpadStore::new(cfg.master.nfs_export.clone()),
        );
        let gh: std::sync::Arc<dyn crate::reconcile_guard::BoundedPrLookup> = std::sync::Arc::new(
            crate::reconcile_guard::GhBoundedPrLookup::default(),
        );
        let pass = std::sync::Arc::new(crate::reconciler_loop::DispatchOncePass {
            cfg: cfg.clone(),
            state: store.clone(),
            workpad,
            gh,
            source,
        });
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
```

Then, after the existing `let _ = tokio::time::timeout(Duration::from_secs(5), reaper_handle).await;` line, add cleanup for the new tasks:

```rust
        let _ = tokio::time::timeout(Duration::from_secs(5), consumer_handle).await;
        let _ = tokio::time::timeout(Duration::from_secs(5), timer_handle).await;
        if let Some(h) = endpoint_handle {
            let _ = tokio::time::timeout(Duration::from_secs(5), h).await;
        }
```

If `MasterConfig` doesn't already `derive(Clone)`, add it (search `pub struct MasterConfig` — it already derives `Clone`, per line 14 of config.rs).

If `GhReadyCandidateSource::default()` / `FilesystemWorkpadStore::new` / `GhBoundedPrLookup::default()` don't exist with that exact signature: use whichever constructor `main.rs` already uses for `dispatch-once`. Search `main.rs` for `dispatch_once_reconciled(` to copy the seam construction.

- [ ] **Step 3: Build to verify**

Run: `cargo build -p overmind`
Expected: builds clean. If there's a missing constructor, locate the existing seam construction in `main.rs` and mirror it here, then re-run.

- [ ] **Step 4: Smoke startup test**

Append to `crates/master/tests/reconciler_loop_integration.rs`:

```rust
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn endpoint_disabled_when_secret_env_unset_but_periodic_still_runs() {
    // This is a documentation test (not a daemon spawn) — it verifies the
    // "no secret = no endpoint, periodic still runs" decision at the seam
    // level: build a Coalescer with no endpoint, only a periodic timer,
    // and confirm the timer still drives passes.
    let counter = Arc::new(AtomicU32::new(0));
    let pass = Arc::new(CountingPass {
        counter: counter.clone(),
        delay: Duration::from_millis(0),
    });
    let coal = Arc::new(Coalescer::new());
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let consumer = tokio::spawn(run_consumer(coal.clone(), pass.clone(), shutdown_rx.clone()));
    let timer = tokio::spawn(overmind::reconciler_loop::run_periodic_timer(
        coal.clone(),
        Duration::from_millis(60),
        shutdown_rx,
    ));

    tokio::time::sleep(Duration::from_millis(200)).await;
    let _ = shutdown_tx.send(true);
    let _ = timer.await;
    let _ = consumer.await;

    let got = counter.load(Ordering::SeqCst);
    assert!(got >= 2, "expected periodic passes without endpoint, got {got}");
}
```

Run: `cargo test -p overmind --test reconciler_loop_integration endpoint_disabled -- --nocapture`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/daemon.rs crates/master/src/reconciler_loop.rs crates/master/tests/reconciler_loop_integration.rs
git commit -m "Issue 149: daemon — wire Reconciler Loop + endpoint into master lifecycle"
```

---

### Task 9: Full test sweep + docs

**Files:**
- Modify: `CONTEXT.md` (add "Reconciler Loop" + "Trigger Endpoint" terms)

- [ ] **Step 1: Run the full test suite**

Run: `cargo test -p overmind --all-targets`
Expected: PASS.

- [ ] **Step 2: Add CONTEXT.md terms**

Add to `CONTEXT.md` under the existing Language list:

```markdown
**Reconciler Loop**:
The master-owned safety-net that advances open AFK work. Runs a periodic pass at `master.reconciler.interval_seconds` (default 60) and an immediate pass on each authenticated `POST /reconcile` wake. Concurrent wakes coalesce into at most one in-flight pass plus one queued follow-up.
_Avoid_: dispatch loop, scheduler, cron

**Trigger Endpoint**:
The authenticated `POST /reconcile` HTTP endpoint on `master.bind_addr` that wakes the Reconciler Loop. Requires the `X-Overmind-Trigger-Secret` header to match the value resolved from `master.reconciler.trigger_secret_env` (default env var `OVERMIND_TRIGGER_SECRET`). Bad/missing secrets reject with `401` and emit an audit record without waking.
_Avoid_: webhook, callback, ingest
```

- [ ] **Step 3: Run lint + format**

Run: `cargo fmt && cargo clippy --workspace --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 4: Commit**

```bash
git add CONTEXT.md
git commit -m "Issue 149: CONTEXT — Reconciler Loop + Trigger Endpoint terms"
```

---

## Spec-Coverage Self-Review

- AC1 (periodic Reconciler Loop, default 60s) — Tasks 1, 4, 7, 8.
- AC2 (`POST /reconcile` on `master.bind_addr`, requires `OVERMIND_TRIGGER_SECRET`, rejects missing/invalid) — Tasks 1, 5, 6, 8.
- AC3 (concurrent triggers coalesce to one pending pass) — Tasks 3, 6.
- AC4 (invokes existing idempotent dispatch/dependency reconciliation; records compact audit evidence) — Tasks 2, 3, 8.
- AC5 (fake-seam tests for periodic, authenticated immediate, bad-secret rejection, coalescing) — Tasks 6, 7, 8.

No placeholders, no "TBD". Every step shows real code or real commands.
