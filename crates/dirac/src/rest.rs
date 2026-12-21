//! The receiver's Dirac REST API (advertised `X_rest_api`, port 8090 on the
//! X3800H). Minimal HTTP/1.1 over TCP; JSON bodies.
//!
//! Observed (DIRAC_PROTOCOL.md §7, DIRAC_WRITES_RESEARCH.md):
//! - `GET /api/active-slot` → `{"index":-1,"is_trial":false,"trial_state":"N/A"}`
//! - `GET /api/list-slots` → `null` when empty, else an array
//! - `GET /api/filtering` → `{"enabled":0}`
//! - `PUT /api/active-slot?index=-1` → 200: clears the selection. The gRPC
//!   `SetActiveSlot(-1)` rejects the same index (INVALID_ARGUMENT), and a
//!   stale active index can survive deleting the slot.

use serde_json::Value;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

#[derive(Debug, thiserror::Error)]
pub enum RestError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("timed out")]
    Timeout,
    #[error("HTTP {status} for {method} {path}: {body}")]
    Status { method: String, path: String, status: u16, body: String },
    #[error("malformed response: {0}")]
    Malformed(String),
}

#[derive(Debug, Clone)]
pub struct DiracRest {
    pub host: String,
    pub port: u16,
    pub timeout: Duration,
}

impl DiracRest {
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self { host: host.into(), port, timeout: Duration::from_secs(8) }
    }

    /// Send one request; returns (status, body).
    pub async fn request(&self, method: &str, path: &str) -> Result<(u16, String), RestError> {
        let fut = async {
            let mut s = TcpStream::connect((self.host.as_str(), self.port)).await?;
            let req = format!(
                "{method} {path} HTTP/1.1\r\nHost: {}:{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                self.host, self.port
            );
            s.write_all(req.as_bytes()).await?;
            let mut raw = Vec::new();
            s.take(1 << 20).read_to_end(&mut raw).await?;
            Ok::<_, RestError>(raw)
        };
        let raw = tokio::time::timeout(self.timeout, fut).await.map_err(|_| RestError::Timeout)??;
        let text = String::from_utf8_lossy(&raw).into_owned();
        let (head, body) = text.split_once("\r\n\r\n").ok_or_else(|| RestError::Malformed("no header end".into()))?;
        let status: u16 = head
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| RestError::Malformed(head.lines().next().unwrap_or("").into()))?;
        let chunked = head.lines().any(|l| l.to_ascii_lowercase().starts_with("transfer-encoding:") && l.to_ascii_lowercase().contains("chunked"));
        let body = if chunked { dechunk(body) } else { body.to_string() };
        Ok((status, body))
    }

    async fn json(&self, path: &str) -> Result<Value, RestError> {
        let (status, body) = self.request("GET", path).await?;
        if status != 200 {
            return Err(RestError::Status { method: "GET".into(), path: path.into(), status, body });
        }
        serde_json::from_str(body.trim()).map_err(|e| RestError::Malformed(format!("{path}: {e}")))
    }

    /// `GET /api/active-slot`: the selected slot index (-1 = none).
    pub async fn active_slot(&self) -> Result<i64, RestError> {
        let v = self.json("/api/active-slot").await?;
        v["index"].as_i64().ok_or_else(|| RestError::Malformed(format!("active-slot: {v}")))
    }

    /// `GET /api/filtering`: whether filtering is enabled.
    pub async fn filtering(&self) -> Result<bool, RestError> {
        let v = self.json("/api/filtering").await?;
        v["enabled"].as_i64().map(|e| e != 0).ok_or_else(|| RestError::Malformed(format!("filtering: {v}")))
    }

    /// `GET /api/list-slots`: `None` when the receiver reports `null`.
    pub async fn list_slots(&self) -> Result<Option<Value>, RestError> {
        let v = self.json("/api/list-slots").await?;
        Ok(if v.is_null() { None } else { Some(v) })
    }

    /// `PUT /api/active-slot?index=-1`: clear the selection.
    pub async fn clear_active_slot(&self) -> Result<(), RestError> {
        let path = "/api/active-slot?index=-1";
        let (status, body) = self.request("PUT", path).await?;
        if status != 200 {
            return Err(RestError::Status { method: "PUT".into(), path: path.into(), status, body });
        }
        Ok(())
    }
}

fn dechunk(body: &str) -> String {
    let mut out = String::new();
    let mut rest = body;
    while let Some((size, tail)) = rest.split_once("\r\n") {
        let Ok(n) = usize::from_str_radix(size.trim(), 16) else { break };
        if n == 0 || tail.len() < n {
            break;
        }
        out.push_str(&tail[..n]);
        rest = tail[n..].trim_start_matches("\r\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn serve(reply: &'static str) -> (u16, tokio::task::JoinHandle<String>) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let h = tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut buf = vec![0u8; 2048];
            let n = s.read(&mut buf).await.unwrap();
            s.write_all(reply.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&buf[..n]).into_owned()
        });
        (port, h)
    }

    #[tokio::test]
    async fn clear_active_slot_sends_put() {
        let (port, h) = serve("HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n").await;
        DiracRest::new("127.0.0.1", port).clear_active_slot().await.unwrap();
        assert!(h.await.unwrap().starts_with("PUT /api/active-slot?index=-1 HTTP/1.1\r\n"));
    }

    #[tokio::test]
    async fn reads_active_slot_and_null_slot_list() {
        let (port, _) = serve("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"index\":-1,\"is_trial\":false,\"trial_state\":\"N/A\"}").await;
        assert_eq!(DiracRest::new("127.0.0.1", port).active_slot().await.unwrap(), -1);
        let (port, _) = serve("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nnull\r\n0\r\n\r\n").await;
        assert_eq!(DiracRest::new("127.0.0.1", port).list_slots().await.unwrap(), None);
    }

    #[tokio::test]
    async fn non_200_is_an_error() {
        let (port, _) = serve("HTTP/1.1 400 Bad Request\r\n\r\nbad").await;
        assert!(matches!(DiracRest::new("127.0.0.1", port).clear_active_slot().await, Err(RestError::Status { status: 400, .. })));
    }
}
