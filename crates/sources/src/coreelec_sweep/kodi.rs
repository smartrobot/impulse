//! Minimal Kodi / CoreELEC JSON-RPC HTTP client and embedded HTTP/1.1 WAV
//! server (supports `HEAD`, `GET`, and `Range` requests for FFmpeg/ActiveAE).
//!
//! Implemented directly over `tokio::net` so `avrcal-sources` needs no extra
//! HTTP client/server crates.

use serde_json::{Value, json};
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, watch};
use tokio::time::timeout;

pub const DEFAULT_KODI_PORT: u16 = 8080;
const HTTP_TIMEOUT: Duration = Duration::from_secs(5);
const OPEN_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone)]
pub struct KodiConfig {
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
}

impl KodiConfig {
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self { host: host.into(), port, username: None, password: None }
    }
}

#[derive(Debug, Error)]
pub enum KodiError {
    #[error("connection to {addr} failed: {source}")]
    Connect { addr: String, source: io::Error },
    #[error("timed out talking to {0}")]
    Timeout(String),
    #[error("HTTP {status} from Kodi: {body}")]
    Http { status: u16, body: String },
    #[error("Kodi JSON-RPC error: {0}")]
    Rpc(String),
    #[error("invalid response from Kodi: {0}")]
    Protocol(String),
}

#[derive(Debug, Clone)]
pub struct PlayerProgress {
    /// Elapsed playback time reported by Kodi, in seconds.
    pub time_seconds: f64,
    /// Total item duration reported by Kodi, in seconds.
    pub total_seconds: f64,
    /// Playback speed (`1` = playing, `0` = paused).
    pub speed: i64,
}

/// Thin JSON-RPC 2.0 client over Kodi's HTTP `/jsonrpc` endpoint.
#[derive(Debug, Clone)]
pub struct KodiClient {
    cfg: KodiConfig,
}

impl KodiClient {
    pub fn new(cfg: KodiConfig) -> Self {
        Self { cfg }
    }

    pub fn host(&self) -> &str {
        &self.cfg.host
    }

    pub fn port(&self) -> u16 {
        self.cfg.port
    }

    /// `JSONRPC.Ping` -> expects `"pong"`.
    pub async fn ping(&self) -> Result<String, KodiError> {
        let res = self.rpc("JSONRPC.Ping", json!({})).await?;
        let pong = res.as_str().unwrap_or("ok").to_string();
        Ok(pong)
    }

    /// Read Kodi's friendly name/version if available (best-effort for logs).
    pub async fn application_info(&self) -> Result<String, KodiError> {
        let res = self
            .rpc("Application.GetProperties", json!({"properties": ["name", "version"]}))
            .await?;
        let name = res["name"].as_str().unwrap_or("Kodi");
        let maj = res["version"]["major"].as_u64();
        let min = res["version"]["minor"].as_u64();
        Ok(match (maj, min) {
            (Some(a), Some(b)) => format!("{name} {a}.{b}"),
            _ => name.to_string(),
        })
    }

    /// Start playing `url` via `Player.Open`.
    pub async fn open_url(&self, url: &str) -> Result<(), KodiError> {
        let _ = self.rpc_with_timeout("Player.Open", json!({"item": {"file": url}}), OPEN_TIMEOUT).await?;
        Ok(())
    }

    /// Active player IDs (audio is typically `0`, video `1`).
    pub async fn active_players(&self) -> Result<Vec<i64>, KodiError> {
        let res = self.rpc("Player.GetActivePlayers", json!({})).await?;
        let ids = res
            .as_array()
            .map(|arr| arr.iter().filter_map(|p| p["playerid"].as_i64()).collect())
            .unwrap_or_default();
        Ok(ids)
    }

    /// Query playback time, total duration, and speed for `player_id`.
    pub async fn player_progress(&self, player_id: i64) -> Result<PlayerProgress, KodiError> {
        let res = self
            .rpc(
                "Player.GetProperties",
                json!({
                    "playerid": player_id,
                    "properties": ["time", "totaltime", "speed"]
                }),
            )
            .await?;
        Ok(PlayerProgress {
            time_seconds: kodi_time_seconds(&res["time"]),
            total_seconds: kodi_time_seconds(&res["totaltime"]),
            speed: res["speed"].as_i64().unwrap_or(1),
        })
    }

    /// Stop `player_id`.
    pub async fn stop(&self, player_id: i64) -> Result<(), KodiError> {
        let _ = self.rpc("Player.Stop", json!({"playerid": player_id})).await?;
        Ok(())
    }

    async fn rpc(&self, method: &str, params: Value) -> Result<Value, KodiError> {
        self.rpc_with_timeout(method, params, HTTP_TIMEOUT).await
    }

    async fn rpc_with_timeout(&self, method: &str, params: Value, rpc_timeout: Duration) -> Result<Value, KodiError> {
        let addr = format!("{}:{}", self.cfg.host.trim(), self.cfg.port);
        let payload = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params,
        }))
        .map_err(|e| KodiError::Protocol(e.to_string()))?;

        let mut req = format!(
            "POST /jsonrpc HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
            payload.len()
        );
        if let Some(auth) = self.basic_auth_header() {
            req.push_str(&format!("Authorization: Basic {auth}\r\n"));
        }
        req.push_str("\r\n");

        let mut stream = timeout(rpc_timeout, TcpStream::connect(&addr))
            .await
            .map_err(|_| KodiError::Timeout(addr.clone()))?
            .map_err(|source| KodiError::Connect { addr: addr.clone(), source })?;

        timeout(rpc_timeout, async {
            stream.write_all(req.as_bytes()).await?;
            stream.write_all(&payload).await?;
            stream.flush().await
        })
        .await
        .map_err(|_| KodiError::Timeout(addr.clone()))?
        .map_err(|source| KodiError::Connect { addr: addr.clone(), source })?;

        let mut raw = Vec::new();
        timeout(rpc_timeout, stream.read_to_end(&mut raw))
            .await
            .map_err(|_| KodiError::Timeout(addr.clone()))?
            .map_err(|source| KodiError::Connect { addr: addr.clone(), source })?;

        let (status, body) = parse_http_response(&raw)?;
        if status == 401 {
            return Err(KodiError::Http {
                status,
                body: "authentication required (check Kodi web-server username/password)".into(),
            });
        }
        if !(200..300).contains(&status) {
            return Err(KodiError::Http {
                status,
                body: String::from_utf8_lossy(&body).trim().to_string(),
            });
        }

        let v: Value = serde_json::from_slice(&body)
            .map_err(|e| KodiError::Protocol(format!("bad JSON ({e}): {}", String::from_utf8_lossy(&body))))?;
        if let Some(err) = v.get("error") {
            let msg = err["message"].as_str().map(str::to_string).unwrap_or_else(|| err.to_string());
            return Err(KodiError::Rpc(msg));
        }
        v.get("result")
            .cloned()
            .ok_or_else(|| KodiError::Protocol("JSON-RPC reply missing result".into()))
    }

    fn basic_auth_header(&self) -> Option<String> {
        let user = self.cfg.username.as_deref().unwrap_or("");
        let pass = self.cfg.password.as_deref().unwrap_or("");
        if user.is_empty() && pass.is_empty() {
            return None;
        }
        Some(base64_encode(format!("{user}:{pass}").as_bytes()))
    }
}

fn kodi_time_seconds(v: &Value) -> f64 {
    let h = v["hours"].as_f64().unwrap_or(0.0);
    let m = v["minutes"].as_f64().unwrap_or(0.0);
    let s = v["seconds"].as_f64().unwrap_or(0.0);
    let ms = v["milliseconds"].as_f64().unwrap_or(0.0);
    h * 3600.0 + m * 60.0 + s + ms / 1000.0
}

fn parse_http_response(raw: &[u8]) -> Result<(u16, Vec<u8>), KodiError> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| KodiError::Protocol("incomplete HTTP response".into()))?;
    let head = std::str::from_utf8(&raw[..split])
        .map_err(|_| KodiError::Protocol("non-UTF-8 HTTP header".into()))?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next().ok_or_else(|| KodiError::Protocol("missing HTTP status line".into()))?;
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| KodiError::Protocol(format!("bad HTTP status line {status_line:?}")))?;

    let mut chunked = false;
    for line in lines {
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("transfer-encoding")
            && v.to_ascii_lowercase().contains("chunked")
        {
            chunked = true;
        }
    }
    let body_raw = &raw[split + 4..];
    let body = if chunked { decode_chunked(body_raw)? } else { body_raw.to_vec() };
    Ok((status, body))
}

fn decode_chunked(mut data: &[u8]) -> Result<Vec<u8>, KodiError> {
    let mut out = Vec::new();
    loop {
        let pos = data
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| KodiError::Protocol("truncated chunked response".into()))?;
        let len_hex = std::str::from_utf8(&data[..pos])
            .map_err(|_| KodiError::Protocol("bad chunk size".into()))?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let len = usize::from_str_radix(len_hex, 16)
            .map_err(|_| KodiError::Protocol(format!("bad chunk size {len_hex:?}")))?;
        data = &data[pos + 2..];
        if len == 0 {
            break;
        }
        if data.len() < len + 2 {
            return Err(KodiError::Protocol("truncated chunk body".into()));
        }
        out.extend_from_slice(&data[..len]);
        data = &data[len + 2..];
    }
    Ok(out)
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(n & 63) as usize] as char } else { '=' });
    }
    out
}

/// Find the local IP address that routes toward `kodi_host:kodi_port`.
/// Uses a non-transmitting UDP `connect` so the OS routing table chooses the
/// exact interface reachable by CoreELEC.
pub fn local_ip_for(kodi_host: &str, kodi_port: u16) -> io::Result<IpAddr> {
    if let Ok(ip) = kodi_host.parse::<IpAddr>() {
        if ip.is_loopback() {
            return Ok(ip);
        }
        let bind = if ip.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
        let sock = UdpSocket::bind(bind)?;
        sock.connect(SocketAddr::new(ip, kodi_port))?;
        return Ok(sock.local_addr()?.ip());
    }
    let sock = UdpSocket::bind("0.0.0.0:0")?;
    if sock.connect((kodi_host, kodi_port)).is_ok() {
        return Ok(sock.local_addr()?.ip());
    }
    Ok(IpAddr::V4(Ipv4Addr::LOCALHOST))
}

/// Embedded HTTP/1.1 server that serves one in-memory WAV at `/sweep.wav`.
/// Supports `HEAD`, `GET`, and byte `Range` requests (`206 Partial Content`).
pub struct WavServer {
    url: String,
    shutdown: Option<oneshot::Sender<()>>,
    handle: Option<tokio::task::JoinHandle<()>>,
}

impl WavServer {
    /// Start serving `wav_bytes` at `/sweep.wav` on an ephemeral port reachable from `kodi_host`.
    pub async fn start(
        kodi_host: &str,
        kodi_port: u16,
        wav_bytes: Arc<Vec<u8>>,
    ) -> io::Result<(Self, String, watch::Receiver<bool>)> {
        Self::start_media(kodi_host, kodi_port, wav_bytes, "sweep.wav", "audio/wav").await
    }

    /// Start serving arbitrary in-memory media (`sweep.wav` or `sweep.mka`) on an
    /// ephemeral port reachable from `kodi_host`.
    pub async fn start_media(
        kodi_host: &str,
        kodi_port: u16,
        media_bytes: Arc<Vec<u8>>,
        filename: &str,
        content_type: &str,
    ) -> io::Result<(Self, String, watch::Receiver<bool>)> {
        let local_ip = local_ip_for(kodi_host, kodi_port)?;
        let bind_ip = if local_ip.is_loopback() {
            local_ip
        } else if local_ip.is_ipv6() {
            IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED)
        } else {
            IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        };
        let listener = TcpListener::bind(SocketAddr::new(bind_ip, 0)).await?;
        let port = listener.local_addr()?.port();
        let host_fmt = match local_ip {
            IpAddr::V6(v6) => format!("[{v6}]"),
            IpAddr::V4(v4) => v4.to_string(),
        };
        let route = format!("/{}", filename.trim_start_matches('/'));
        let url = format!("http://{host_fmt}:{port}{route}");
        let route_arc: Arc<str> = Arc::from(route);
        let ct_arc: Arc<str> = Arc::from(content_type);

        let (started_tx, started_rx) = watch::channel(false);
        let (stop_tx, mut stop_rx) = oneshot::channel::<()>();

        let handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else { break };
                        let data = Arc::clone(&media_bytes);
                        let expected_route = Arc::clone(&route_arc);
                        let ct = Arc::clone(&ct_arc);
                        let started = started_tx.clone();
                        tokio::spawn(async move {
                            let _ = handle_http_client(stream, data, expected_route, ct, started).await;
                        });
                    }
                }
            }
        });

        Ok((
            Self { url: url.clone(), shutdown: Some(stop_tx), handle: Some(handle) },
            url,
            started_rx,
        ))
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub async fn stop(mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(h) = self.handle.take() {
            let _ = h.await;
        }
    }
}

impl Drop for WavServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(h) = self.handle.take() {
            h.abort();
        }
    }
}

async fn handle_http_client(
    mut stream: TcpStream,
    data: Arc<Vec<u8>>,
    expected_route: Arc<str>,
    content_type: Arc<str>,
    started_tx: watch::Sender<bool>,
) -> io::Result<()> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    loop {
        let n = match timeout(Duration::from_secs(5), stream.read(&mut chunk)).await {
            Ok(Ok(0)) => return Ok(()),
            Ok(Ok(n)) => n,
            _ => return Ok(()),
        };
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() > 16_384 {
            break;
        }
    }
    let req_text = String::from_utf8_lossy(&buf);
    let mut lines = req_text.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");

    if !path.starts_with(expected_route.as_ref()) {
        let resp = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        stream.write_all(resp.as_bytes()).await?;
        return Ok(());
    }
    if method != "GET" && method != "HEAD" {
        let resp = "HTTP/1.1 405 Method Not Allowed\r\nAllow: GET, HEAD\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        stream.write_all(resp.as_bytes()).await?;
        return Ok(());
    }

    let range_header = lines.find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim().eq_ignore_ascii_case("range").then(|| v.trim().to_string())
    });

    let total = data.len();
    let (status_line, start, end, extra_headers) = match range_header.as_deref().and_then(|h| parse_range(h, total)) {
        Some((s, e)) => (
            "HTTP/1.1 206 Partial Content",
            s,
            e,
            format!("Content-Range: bytes {s}-{e}/{total}\r\n"),
        ),
        None if range_header.is_some() => {
            let resp = format!(
                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            stream.write_all(resp.as_bytes()).await?;
            return Ok(());
        }
        None => ("HTTP/1.1 200 OK", 0, total.saturating_sub(1), String::new()),
    };

    let content_len = if total == 0 { 0 } else { end - start + 1 };
    let header = format!(
        "{status_line}\r\nContent-Type: {content_type}\r\nAccept-Ranges: bytes\r\n{extra_headers}Content-Length: {content_len}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(header.as_bytes()).await?;

    if method == "GET" && content_len > 0 {
        // Flip started_tx when the actual audio data (or full GET) starts streaming.
        // FFmpeg sometimes does a tiny header probe first (e.g. bytes=0-65535); we
        // only care about marking playback requested once audio bytes start flowing,
        // and any GET is within a few hundred ms of playback anyway.
        let _ = started_tx.send(true);
        stream.write_all(&data[start..=end]).await?;
    }
    stream.flush().await
}

fn parse_range(header: &str, total: usize) -> Option<(usize, usize)> {
    if total == 0 {
        return None;
    }
    let spec = header.strip_prefix("bytes=")?.split(',').next()?.trim();
    let (a, b) = spec.split_once('-')?;
    if a.is_empty() {
        let suffix: usize = b.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = total.saturating_sub(suffix);
        return Some((start, total - 1));
    }
    let start: usize = a.parse().ok()?;
    if start >= total {
        return None;
    }
    let end = if b.is_empty() {
        total - 1
    } else {
        b.parse::<usize>().ok()?.min(total - 1)
    };
    (start <= end).then_some((start, end))
}
