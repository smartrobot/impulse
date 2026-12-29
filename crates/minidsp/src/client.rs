//! Minimal async HTTP/1.1 client for `minidsp-rs` (`minidspd`, default port `5380`).
//!
//! Talks directly over `tokio::net::TcpStream` with zero extra HTTP client crates.

use crate::types::{ConfigUpdate, DEFAULT_PORT, DeviceProfile, DeviceStatus, DeviceSummary, ProbedDevice};
use std::io;
use std::time::Duration;
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum MiniDspError {
    #[error("connection to {addr} failed: {source}")]
    Connect { addr: String, source: io::Error },
    #[error("timed out talking to minidsp-rs at {0}")]
    Timeout(String),
    #[error("HTTP {status} from minidsp-rs at {addr}: {body}")]
    Http { addr: String, status: u16, body: String },
    #[error("invalid response from minidsp-rs: {0}")]
    Protocol(String),
    #[error("safety guard blocked MiniDSP write: {0}")]
    SafetyBlocked(String),
}

/// Connection parameters for one `minidsp-rs` HTTP server (which may host 1 or more USB MiniDSPs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MiniDspClient {
    pub host: String,
    pub port: u16,
    pub timeout: Duration,
}

impl MiniDspClient {
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into().trim().to_string(),
            port: if port == 0 { DEFAULT_PORT } else { port },
            timeout: DEFAULT_TIMEOUT,
        }
    }

    pub fn addr(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    /// `GET /devices` — list every MiniDSP connected to this `minidsp-rs` host.
    pub async fn list_devices(&self) -> Result<Vec<DeviceSummary>, MiniDspError> {
        let body = self.request("GET", "/devices", None).await?;
        serde_json::from_str(&body).map_err(|e| MiniDspError::Protocol(format!("parsing /devices: {e}")))
    }

    /// `GET /devices/{device_index}` — read live master status and input/output RMS meters.
    pub async fn status(&self, device_index: usize) -> Result<DeviceStatus, MiniDspError> {
        let path = format!("/devices/{device_index}");
        let body = self.request("GET", &path, None).await?;
        serde_json::from_str(&body).map_err(|e| MiniDspError::Protocol(format!("parsing {path}: {e}")))
    }

    /// `POST /devices/{device_index}/config` — apply a partial JSON config update.
    pub async fn apply_config(&self, device_index: usize, cfg: &ConfigUpdate) -> Result<(), MiniDspError> {
        let path = format!("/devices/{device_index}/config");
        let payload = serde_json::to_string(cfg)
            .map_err(|e| MiniDspError::Protocol(format!("serializing config update: {e}")))?;
        let _ = self.request("POST", &path, Some(&payload)).await?;
        Ok(())
    }

    /// Probe every MiniDSP attached to this host (100% read-only).
    pub async fn probe_all(&self) -> Result<Vec<ProbedDevice>, MiniDspError> {
        let summaries = self.list_devices().await?;
        let mut out = Vec::with_capacity(summaries.len());
        for (idx, summary) in summaries.into_iter().enumerate() {
            let status = self.status(idx).await?;
            let profile = DeviceProfile::infer(&summary.product_name, Some(&status));
            out.push(ProbedDevice {
                host: self.host.clone(),
                port: self.port,
                device_index: idx,
                summary,
                status,
                profile,
            });
        }
        Ok(out)
    }

    async fn request(&self, method: &str, path: &str, body: Option<&str>) -> Result<String, MiniDspError> {
        let addr = self.addr();
        let fut = async {
            let mut stream = TcpStream::connect((self.host.as_str(), self.port))
                .await
                .map_err(|source| MiniDspError::Connect { addr: addr.clone(), source })?;

            let req = match body {
                Some(json) => format!(
                    "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}",
                    json.len()
                ),
                None => format!(
                    "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
                ),
            };
            stream
                .write_all(req.as_bytes())
                .await
                .map_err(|source| MiniDspError::Connect { addr: addr.clone(), source })?;

            let mut raw = Vec::new();
            stream
                .take(MAX_RESPONSE_BYTES as u64)
                .read_to_end(&mut raw)
                .await
                .map_err(|source| MiniDspError::Connect { addr: addr.clone(), source })?;

            parse_http_response(&addr, &raw)
        };

        timeout(self.timeout, fut)
            .await
            .map_err(|_| MiniDspError::Timeout(addr))?
    }
}

fn parse_http_response(addr: &str, raw: &[u8]) -> Result<String, MiniDspError> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| MiniDspError::Protocol("malformed HTTP response (missing header terminator)".into()))?;
    let head = std::str::from_utf8(&raw[..split])
        .map_err(|_| MiniDspError::Protocol("non-UTF-8 HTTP headers".into()))?;
    let mut lines = head.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| MiniDspError::Protocol("empty HTTP status line".into()))?;
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| MiniDspError::Protocol(format!("bad HTTP status line: {status_line:?}")))?;

    let is_chunked = lines.any(|l| {
        l.split_once(':')
            .is_some_and(|(k, v)| k.trim().eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked"))
    });
    let raw_body = &raw[split + 4..];
    let decoded = if is_chunked { decode_chunked(raw_body)? } else { raw_body.to_vec() };
    let text = String::from_utf8_lossy(&decoded).into_owned();
    if !(200..300).contains(&status) {
        return Err(MiniDspError::Http { addr: addr.to_string(), status, body: text });
    }
    Ok(text)
}

fn decode_chunked(mut src: &[u8]) -> Result<Vec<u8>, MiniDspError> {
    let mut out = Vec::new();
    while let Some(crlf) = src.windows(2).position(|w| w == b"\r\n") {
        let size_str = std::str::from_utf8(&src[..crlf])
            .map_err(|_| MiniDspError::Protocol("bad chunk size encoding".into()))?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let len = usize::from_str_radix(size_str, 16)
            .map_err(|_| MiniDspError::Protocol(format!("invalid chunk size {size_str:?}")))?;
        src = &src[crlf + 2..];
        if len == 0 {
            break;
        }
        if src.len() < len {
            return Err(MiniDspError::Protocol("truncated chunked body".into()));
        }
        out.extend_from_slice(&src[..len]);
        src = &src[len..];
        if src.starts_with(b"\r\n") {
            src = &src[2..];
        }
    }
    Ok(out)
}
