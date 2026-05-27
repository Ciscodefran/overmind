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
        if name.trim().eq_ignore_ascii_case(SECRET_HEADER) {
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
        HandleOutcome::BadSecret => b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n",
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
    // TCP is stream-oriented; one read() may return a partial request if the
    // client splits headers across packets. Loop until we see the end-of-headers
    // CRLF-CRLF or hit MAX_REQUEST_BYTES (which then classifies as Malformed).
    let mut buf: Vec<u8> = Vec::with_capacity(1024);
    let mut tmp = [0u8; 512];
    loop {
        let read_n =
            match tokio::time::timeout(std::time::Duration::from_secs(5), stream.read(&mut tmp))
                .await
            {
                Ok(Ok(n)) if n > 0 => n,
                _ => {
                    let _ = stream
                        .write_all(response_for(&HandleOutcome::Malformed))
                        .await;
                    return;
                }
            };
        buf.extend_from_slice(&tmp[..read_n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
        if buf.len() >= MAX_REQUEST_BYTES {
            break;
        }
    }
    let outcome = classify_request(&buf, &expected_secret);

    match outcome {
        HandleOutcome::Accepted => coal.notify(WakeKind::Trigger),
        HandleOutcome::BadSecret => {
            // Audit the rejection without waking. Build the same
            // ReconcilerAuditEvent the consumer uses so the operator audit
            // schema stays single-sourced.
            let ev = crate::reconciler_loop::ReconcilerAuditEvent {
                kind: WakeKind::TriggerBadSecret,
                at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                pass_id: None,
                outcome: None,
            };
            if let Ok(line) = serde_json::to_string(&ev) {
                tracing::warn!(target: "overmind::reconciler", "{line}");
            }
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
