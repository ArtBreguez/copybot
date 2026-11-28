//! Liveness listener for hosted deployments.
//!
//! Opt-in: the engine starts it only when `HEALTH_PORT` is set. It binds every interface so a
//! platform health check can reach it, and it serves exactly one thing, `GET /health`. Every
//! other path, including every dashboard route, answers 404 here. The dashboard itself stays
//! on 127.0.0.1 and is never reachable through this port.
//!
//! `/health` is liveness only: it says the process is up and its runtime is answering. It
//! reports no engine state, so exposing it to the internet discloses nothing.
//!
//! That is also its limit: it stays 200 while the runtime accepts connections, even if an
//! engine worker task has died or the feed has stalled, so a platform that restarts on a failed
//! check restarts a crashed process but never a wedged engine. Reporting non-200 when an engine
//! heartbeat (last ledger write, last block) goes stale would need a shared timestamp the engine
//! updates; nothing does yet.
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// The whole request head must fit in this many bytes or the connection is dropped.
const MAX_HEAD_BYTES: usize = 4096;
/// A client that has not finished its request head by now is dropped.
const READ_DEADLINE: Duration = Duration::from_secs(5);
const MAX_CONNS: usize = 64;

const OK: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 3\r\n\
Cache-Control: no-store\r\nConnection: close\r\n\r\nok\n";
const NOT_FOUND: &[u8] = b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
const METHOD_NOT_ALLOWED: &[u8] =
    b"HTTP/1.1 405 Method Not Allowed\r\nAllow: GET\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
const BAD_REQUEST: &[u8] = b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

/// The full HTTP response for a request line such as `GET /health HTTP/1.1`.
pub fn response_for(request_line: &str) -> &'static [u8] {
    let mut parts = request_line.split(' ');
    let (method, target, version) = (parts.next(), parts.next(), parts.next());
    let well_formed = parts.next().is_none()
        && matches!(version, Some(v) if v.starts_with("HTTP/1."))
        && matches!(method, Some(m) if !m.is_empty())
        && matches!(target, Some(t) if t.starts_with('/'));
    if !well_formed {
        return BAD_REQUEST;
    }
    match (method, target) {
        (Some("GET"), Some("/health")) => OK,
        (Some(_), Some("/health")) => METHOD_NOT_ALLOWED,
        _ => NOT_FOUND,
    }
}

fn head_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

async fn handle(mut sock: TcpStream) {
    let mut buf = Vec::with_capacity(512);
    let mut chunk = [0u8; 512];
    let read = async {
        loop {
            if let Some(end) = head_end(&buf) {
                return Some(end);
            }
            if buf.len() >= MAX_HEAD_BYTES {
                return None;
            }
            match sock.read(&mut chunk).await {
                Ok(0) | Err(_) => return None,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
    };
    let reply = match tokio::time::timeout(READ_DEADLINE, read).await {
        Ok(Some(end)) => {
            let line_end = buf.windows(2).position(|w| w == b"\r\n").unwrap_or(end);
            match std::str::from_utf8(&buf[..line_end]) {
                Ok(line) => response_for(line),
                Err(_) => BAD_REQUEST,
            }
        }
        // Oversized, closed early or too slow: say nothing.
        Ok(None) | Err(_) => return,
    };
    let _ = sock.write_all(reply).await;
    let _ = sock.shutdown().await;
}

/// Serve `/health` on an already-bound listener. Never returns.
pub async fn serve_on(listener: TcpListener) {
    let limit = Arc::new(tokio::sync::Semaphore::new(MAX_CONNS));
    loop {
        let (sock, _) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        let Ok(permit) = limit.clone().try_acquire_owned() else {
            drop(sock);
            continue;
        };
        tokio::spawn(async move {
            handle(sock).await;
            drop(permit);
        });
    }
}

/// Bind `0.0.0.0:{port}` and serve `/health`. Returns only if the bind fails.
pub async fn serve(port: u16) -> std::io::Result<()> {
    let listener = TcpListener::bind(("0.0.0.0", port)).await?;
    serve_on(listener).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(response: &[u8]) -> String {
        String::from_utf8_lossy(response).into_owned()
    }

    #[test]
    fn only_get_health_is_ok() {
        assert!(text(response_for("GET /health HTTP/1.1")).starts_with("HTTP/1.1 200"));
        assert!(text(response_for("GET /health HTTP/1.0")).starts_with("HTTP/1.1 200"));
    }

    #[test]
    fn every_other_path_is_404_including_the_dashboard_routes() {
        for target in [
            "/", "/pool", "/pool2", "/index", "/api/status", "/api/trades?lane=all", "/health/",
            "/health?x=1", "/HEALTH", "/healthz", "/health/../api/status", "//health", "/../pool",
        ] {
            let line = format!("GET {target} HTTP/1.1");
            assert!(text(response_for(&line)).starts_with("HTTP/1.1 404"), "{target}");
        }
        assert!(text(response_for("POST /api/status HTTP/1.1")).starts_with("HTTP/1.1 404"));
    }

    #[test]
    fn a_non_get_method_on_health_is_405() {
        for method in ["POST", "PUT", "DELETE", "HEAD", "OPTIONS", "get"] {
            let line = format!("{method} /health HTTP/1.1");
            assert!(text(response_for(&line)).starts_with("HTTP/1.1 405"), "{method}");
        }
    }

    #[test]
    fn a_malformed_request_line_is_400() {
        for line in [
            "", "GET", "GET /health", "GET /health HTTP/1.1 extra", "GET health HTTP/1.1",
            "GET /health SPDY/3", " GET /health HTTP/1.1", "GET  /health HTTP/1.1",
        ] {
            assert!(text(response_for(line)).starts_with("HTTP/1.1 400"), "{line:?}");
        }
    }

    async fn ask(addr: std::net::SocketAddr, raw: &[u8]) -> Vec<u8> {
        let mut conn = TcpStream::connect(addr).await.unwrap();
        let _ = conn.write_all(raw).await;
        let mut out = Vec::new();
        let _ = conn.read_to_end(&mut out).await;
        out
    }

    #[tokio::test]
    async fn the_listener_answers_health_and_nothing_else_over_a_real_socket() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(serve_on(listener));

        let ok = text(&ask(addr, b"GET /health HTTP/1.1\r\nHost: x\r\n\r\n").await);
        assert!(ok.starts_with("HTTP/1.1 200 OK"), "{ok}");
        assert!(ok.ends_with("\r\n\r\nok\n"), "{ok}");

        for path in ["/api/status", "/pool", "/", "/api/trades?lane=all"] {
            let raw = format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n");
            let got = text(&ask(addr, raw.as_bytes()).await);
            assert!(got.starts_with("HTTP/1.1 404"), "{path}: {got}");
            assert!(!got.contains("ok\n"), "{path} must not look healthy");
        }
        let got = text(&ask(addr, b"POST /health HTTP/1.1\r\nHost: x\r\n\r\n").await);
        assert!(got.starts_with("HTTP/1.1 405"), "{got}");
        let got = text(&ask(addr, b"not http at all\r\n\r\n").await);
        assert!(got.starts_with("HTTP/1.1 400"), "{got}");

        // A head that never ends is dropped without a reply instead of buffered forever.
        let oversized = vec![b'a'; MAX_HEAD_BYTES * 2];
        let got = ask(addr, &oversized).await;
        assert!(!text(&got).contains("200 OK"), "an oversized head must not be answered");

        // Requests are still served afterwards.
        let ok = text(&ask(addr, b"GET /health HTTP/1.1\r\n\r\n").await);
        assert!(ok.starts_with("HTTP/1.1 200 OK"));
        server.abort();
    }
}
