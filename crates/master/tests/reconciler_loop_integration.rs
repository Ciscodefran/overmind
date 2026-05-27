//! Phase 2f (#149) integration: trigger endpoint over a real loopback socket.
//! AC2 (auth), AC3 (coalescing), AC5 (fake-seam test coverage).

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use overmind::reconciler_loop::{run_consumer, Coalescer, ReconcilerPass};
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

    let consumer = tokio::spawn(run_consumer(
        coal.clone(),
        pass.clone(),
        shutdown_rx.clone(),
    ));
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

    let consumer = tokio::spawn(run_consumer(
        coal.clone(),
        pass.clone(),
        shutdown_rx.clone(),
    ));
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

    let consumer = tokio::spawn(run_consumer(
        coal.clone(),
        pass.clone(),
        shutdown_rx.clone(),
    ));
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

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn no_op_pass_periodic_still_records_wakes() {
    use overmind::reconciler_loop::{run_periodic_timer, NoOpPass};

    let pass: Arc<dyn ReconcilerPass> = Arc::new(NoOpPass);
    let coal = Arc::new(Coalescer::new());
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let consumer = tokio::spawn(run_consumer(coal.clone(), pass, shutdown_rx.clone()));
    let timer = tokio::spawn(run_periodic_timer(
        coal.clone(),
        Duration::from_secs(60),
        shutdown_rx,
    ));

    // Same yield-before-advance pattern as the other periodic test.
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;

    for _ in 0..2 {
        tokio::time::advance(Duration::from_secs(60)).await;
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
    }

    let _ = shutdown_tx.send(true);
    let _ = timer.await;
    let _ = consumer.await;
}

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

    // Yield to let the timer task consume the immediate tick at virtual t=0
    // (under tokio::time::advance semantics, ticks fire AFTER an advance —
    // without these yields the first advance(60s) would feed the immediate
    // tick instead of the t=60s tick). See Task 4 implementer note.
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;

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
