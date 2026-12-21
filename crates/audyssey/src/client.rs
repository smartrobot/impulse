//! Async TCP client. Primitives are raw (send exactly this packet, read the
//! next packet); the command helpers build the exact parameters and
//! follow its read patterns, but never retry, sleep or reorder on their own.
//!
//! ## Dirty connections
//! The protocol has no request id: replies are matched only by command name.
//! If a helper stops before reading its final reply (timeout, malformed data,
//! a dropped future such as an interrupted call), a late reply can arrive and
//! would be taken as the answer to the next command of the same name. The
//! client therefore marks itself *dirty* and refuses further helpers with
//! [`Error::Dirty`]. `abort()` and `exit_audyssey()` stay allowed: their
//! replies are matched by their own names, so stale traffic is skipped (and
//! recorded, see [`AudysseyClient::take_skipped`]). Reconnecting is the clean
//! recovery; [`AudysseyClient::clear_dirty`] is the explicit override.
//! A NACK (`Rejected`) is a complete exchange and does not make it dirty.
//! Raw primitives never check or set the flag.

use crate::commands::{self, coef, name, Comm};
use crate::packet::{Framer, Packet, PacketError, MAX_PARAMS};
use serde_json::Value;
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

pub const DEFAULT_PORT: u16 = 1256;
/// START_CHNL: calibration idle timer, reset on every received packet (§3).
/// Raised to 20 s to accommodate repeated chirp retries on noisy rooms / subs.
pub const START_CHNL_IDLE: Duration = Duration::from_secs(20);
/// GET_RESPON: limit for the whole multi-packet read (§4.8).
/// There is no per-packet limit inside it.
pub const GET_RESPON_TOTAL: Duration = Duration::from_secs(20);
/// Skipped packets kept for inspection.
const SKIPPED_KEEP: usize = 256;

#[derive(Debug, Error)]
pub enum Error {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("packet: {0}")]
    Packet(#[from] PacketError),
    #[error("no packet within {0:?}")]
    Timeout(Duration),
    #[error("connection closed by receiver")]
    Closed,
    #[error("{command}: response is not JSON: {raw:?}")]
    NotJson { command: String, raw: Vec<u8> },
    #[error("{command}: {comm:?}")]
    Rejected { command: String, comm: Comm, json: Value },
    #[error("{0}")]
    Protocol(String),
    #[error("connection is dirty ({0}); reconnect, or abort()/exit_audyssey() then clear_dirty()")]
    Dirty(String),
    #[error("{0}")]
    Invalid(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// A decoded response: the packet and its JSON parameters.
#[derive(Debug, Clone)]
pub struct Response {
    pub packet: Packet,
    pub json: Value,
}

impl Response {
    pub fn comm(&self) -> Comm {
        Comm::of(&self.json)
    }
}

/// One frame on the wire, when the traffic log is enabled.
#[derive(Debug, Clone)]
pub struct TrafficEntry {
    /// Time since the connection was opened.
    pub elapsed: Duration,
    /// True for client→receiver.
    pub sent: bool,
    pub bytes: Vec<u8>,
}

pub struct AudysseyClient {
    stream: TcpStream,
    framer: Framer,
    /// Per-packet read deadline (default 10 s).
    pub read_timeout: Duration,
    opened: Instant,
    /// Command whose helper has started but not finished.
    pending: Option<String>,
    dirty: Option<String>,
    skipped: VecDeque<Packet>,
    traffic: Option<Vec<TrafficEntry>>,
}

impl AudysseyClient {
    pub async fn connect(host: &str, port: u16) -> Result<Self> {
        let stream = timeout(Duration::from_secs(5), TcpStream::connect((host, port)))
            .await
            .map_err(|_| Error::Timeout(Duration::from_secs(5)))??;
        stream.set_nodelay(true)?;
        Ok(Self {
            stream,
            framer: Framer::default(),
            read_timeout: Duration::from_secs(10),
            opened: Instant::now(),
            pending: None,
            dirty: None,
            skipped: VecDeque::new(),
            traffic: None,
        })
    }

    // ---- connection state -------------------------------------------------

    /// Why the connection is dirty, if it is (an interrupted helper counts).
    pub fn dirty_reason(&self) -> Option<String> {
        self.dirty.clone().or_else(|| self.pending.as_ref().map(|c| format!("{c} was interrupted")))
    }

    pub fn mark_dirty(&mut self, reason: impl Into<String>) {
        self.dirty = Some(reason.into());
    }

    /// Accept the risk of stale replies and allow helpers again.
    pub fn clear_dirty(&mut self) {
        self.dirty = None;
        self.pending = None;
    }

    /// Packets skipped by name-matching reads since the last call.
    pub fn take_skipped(&mut self) -> Vec<Packet> {
        self.skipped.drain(..).collect()
    }

    /// Start recording every frame sent and received.
    pub fn enable_traffic_log(&mut self) {
        self.traffic.get_or_insert_with(Vec::new);
    }

    /// Recorded frames since the last call (empty if logging is off).
    pub fn take_traffic(&mut self) -> Vec<TrafficEntry> {
        self.traffic.as_mut().map(std::mem::take).unwrap_or_default()
    }

    fn log(&mut self, sent: bool, bytes: &[u8]) {
        let elapsed = self.opened.elapsed();
        if let Some(t) = self.traffic.as_mut() {
            t.push(TrafficEntry { elapsed, sent, bytes: bytes.to_vec() });
        }
    }

    /// Start a helper. Refuses while dirty, except for abort and exit.
    pub fn begin(&mut self, command: &str) -> Result<()> {
        if let Some(prev) = self.pending.take() {
            self.dirty.get_or_insert(format!("{prev} was interrupted"));
        }
        if let Some(reason) = &self.dirty {
            if command != name::ABORT_OPRT && command != name::EXIT_AUDMD {
                return Err(Error::Dirty(reason.clone()));
            }
        }
        self.pending = Some(command.to_string());
        Ok(())
    }

    /// Finish a helper: a complete exchange (Ok or Rejected) leaves the
    /// connection clean; anything else marks it dirty.
    pub fn end<T>(&mut self, result: Result<T>) -> Result<T> {
        let command = self.pending.take().unwrap_or_default();
        match &result {
            Ok(_) | Err(Error::Rejected { .. }) | Err(Error::Invalid(_)) => {}
            Err(e) => self.dirty = Some(format!("{command}: {e}")),
        }
        result
    }

    // ---- raw primitives -------------------------------------------------

    /// Send one packet as given.
    pub async fn send_packet(&mut self, packet: &Packet) -> Result<()> {
        let bytes = packet.encode()?;
        self.stream.write_all(&bytes).await?;
        self.log(true, &bytes);
        Ok(())
    }

    /// Send arbitrary bytes (no validation).
    pub async fn send_bytes(&mut self, bytes: &[u8]) -> Result<()> {
        self.stream.write_all(bytes).await?;
        self.log(true, bytes);
        Ok(())
    }

    /// Next packet from the receiver, framed by its size field. Bytes that
    /// cannot start a packet are dropped and reported as `Desync`.
    pub async fn recv_packet(&mut self) -> Result<Packet> {
        let deadline = self.read_timeout;
        loop {
            if let Some(frame) = self.framer.next_frame()? {
                self.log(false, &frame);
                return Ok(Packet::decode(&frame)?);
            }
            let mut buf = [0u8; 4096];
            let n = timeout(deadline, self.stream.read(&mut buf)).await.map_err(|_| Error::Timeout(deadline))??;
            if n == 0 {
                return Err(Error::Closed);
            }
            self.framer.push(&buf[..n]);
        }
    }

    /// Discard anything already buffered or arriving within `quiet`.
    /// Returns what was dropped. Note the receiver can stay silent ~11 s
    /// before a late reply, so a short drain does not make a connection clean.
    pub async fn drain(&mut self, quiet: Duration) -> Result<Vec<Packet>> {
        let saved = self.read_timeout;
        self.read_timeout = quiet;
        let mut dropped = Vec::new();
        let result = loop {
            match self.recv_packet().await {
                Ok(p) => dropped.push(p),
                Err(Error::Timeout(_)) => break Ok(dropped),
                Err(e) => break Err(e),
            }
        };
        self.read_timeout = saved;
        result
    }

    /// Next response named `command`; other packets are skipped (and kept,
    /// see [`Self::take_skipped`]).
    pub async fn recv_response(&mut self, command: &str) -> Result<Response> {
        loop {
            let packet = self.recv_packet().await?;
            if packet.command == "ERROR" {
                let json = serde_json::from_slice(&packet.params).unwrap_or(Value::Null);
                return Err(Error::Rejected {
                    command: command.into(),
                    comm: Comm::of(&json),
                    json,
                });
            }
            if packet.command != command {
                if self.skipped.len() == SKIPPED_KEEP {
                    self.skipped.pop_front();
                }
                self.skipped.push_back(packet);
                continue;
            }
            let json = serde_json::from_slice(&packet.params)
                .map_err(|_| Error::NotJson { command: command.into(), raw: packet.params.clone() })?;
            return Ok(Response { packet, json });
        }
    }

    /// Send `command` with `params`, return the first response to it.
    pub async fn request(&mut self, command: &str, params: &[u8]) -> Result<Response> {
        self.send_packet(&Packet::request(command, params.to_vec())).await?;
        self.recv_response(command).await
    }

    /// Send once, then read responses until one is not INPROGRESS. Every
    /// response (including INPROGRESS) is passed to `on_response`.
    pub async fn request_until_final(
        &mut self,
        command: &str,
        params: &[u8],
        mut on_response: impl FnMut(&Response),
    ) -> Result<Response> {
        self.send_packet(&Packet::request(command, params.to_vec())).await?;
        loop {
            let r = self.recv_response(command).await?;
            on_response(&r);
            if r.comm().is_final() {
                return Ok(r);
            }
        }
    }

    // ---- commands -------------------------------------------------------

    /// GET_AVRINF (§4.1). Returns the receiver's JSON as-is.
    pub async fn get_avr_info(&mut self) -> Result<Value> {
        self.begin(name::GET_AVRINF)?;
        let r = self.request(name::GET_AVRINF, commands::GET_AVRINF_QUERY.as_bytes()).await.map(|r| r.json);
        self.end(r)
    }

    /// GET_AVRSTS (§4.2). Returns the receiver's JSON as-is.
    pub async fn get_avr_status(&mut self) -> Result<Value> {
        self.begin(name::GET_AVRSTS)?;
        let r = self.request(name::GET_AVRSTS, commands::GET_AVRSTS_QUERY.as_bytes()).await.map(|r| r.json);
        self.end(r)
    }

    /// ENTER_AUDY (§4.3).
    pub async fn enter_audyssey(&mut self) -> Result<Response> {
        self.ack(name::ENTER_AUDY, b"").await
    }

    /// EXIT_AUDMD (§4.4). Allowed on a dirty connection.
    pub async fn exit_audyssey(&mut self) -> Result<Response> {
        self.ack(name::EXIT_AUDMD, b"").await
    }

    /// ABORT_OPRT (§4.5). Allowed on a dirty connection.
    pub async fn abort(&mut self) -> Result<Response> {
        self.ack(name::ABORT_OPRT, b"").await
    }

    /// ABORT_OPRT fire-and-forget (§4.5a): used before position 1 `SET_POSNUM`
    /// (no timer, reply ignored — real Denon/Marantz AVRs do not reply when no
    /// calibration operation is running) and on cancel. Drains any optional ACK
    /// received within `wait` without failing or marking the connection dirty.
    pub async fn abort_if_running(&mut self, wait: Duration) -> Result<()> {
        self.send_packet(&Packet::request(name::ABORT_OPRT, Vec::new())).await?;
        let _ = self.drain(wait).await;
        Ok(())
    }

    /// SET_POSNUM (§4.6) with the codes sent as given (see
    /// [`commands::set_posnum_app`] for the channel-id transform and dedupe).
    pub async fn set_position(&mut self, position: u8, channel_codes: &[&str]) -> Result<Response> {
        self.ack(name::SET_POSNUM, commands::set_posnum(position, channel_codes).as_bytes()).await
    }

    /// START_CHNL (§4.7): one request, INPROGRESS until the ACK carrying the
    /// channel report (NACK → `Rejected`). Uses an 11 s idle limit
    /// between packets (at least `read_timeout`).
    pub async fn start_channel(&mut self, code: &str, on_progress: impl FnMut(&Response)) -> Result<Value> {
        self.begin(name::START_CHNL)?;
        let saved = self.read_timeout;
        self.read_timeout = saved.max(START_CHNL_IDLE);
        let r = self.request_until_final(name::START_CHNL, commands::start_chnl(code).as_bytes(), on_progress).await;
        self.read_timeout = saved;
        let r = r.and_then(|r| Self::require_ack(name::START_CHNL, r)).map(|r| r.json);
        self.end(r)
    }

    /// GET_RESPON (§4.8): multi-packet reply reassembled by `cur_seq * 512`.
    /// Returns exactly the bytes received (no stale tail). A JSON status
    /// reply (NACK etc.) is returned as `Rejected`, INPROGRESS is skipped.
    /// The whole read must finish within [`GET_RESPON_TOTAL`];
    /// there is no separate per-packet limit.
    pub async fn get_response_raw(&mut self, id: &str) -> Result<Vec<u8>> {
        self.get_response_raw_within(id, GET_RESPON_TOTAL).await
    }

    /// [`Self::get_response_raw`] with an explicit total deadline.
    pub async fn get_response_raw_within(&mut self, id: &str, total: Duration) -> Result<Vec<u8>> {
        self.begin(name::GET_RESPON)?;
        let saved = self.read_timeout;
        self.read_timeout = total;
        let r = timeout(total, self.get_response_inner(id)).await.unwrap_or(Err(Error::Timeout(total)));
        self.read_timeout = saved;
        self.end(r)
    }

    async fn get_response_inner(&mut self, id: &str) -> Result<Vec<u8>> {
        self.send_packet(&Packet::request(name::GET_RESPON, commands::get_respon(id).into_bytes())).await?;
        let mut parts: Vec<Option<Vec<u8>>> = Vec::new();
        loop {
            let p = self.recv_packet().await?;
            if p.command != name::GET_RESPON {
                if self.skipped.len() == SKIPPED_KEEP {
                    self.skipped.pop_front();
                }
                self.skipped.push_back(p);
                continue;
            }
            // Sample data is binary; a JSON object with Comm is a status reply.
            if let Some(json) = p.json().filter(|j| j.get("Comm").is_some()) {
                match Comm::of(&json) {
                    Comm::InProgress => continue,
                    comm => return Err(Error::Rejected { command: name::GET_RESPON.into(), comm, json }),
                }
            }
            if parts.is_empty() {
                parts = vec![None; p.last_seq as usize + 1];
            }
            if p.last_seq as usize + 1 != parts.len() {
                return Err(Error::Protocol(format!("GET_RESPON last_seq changed to {}", p.last_seq)));
            }
            let slot = parts
                .get_mut(p.cur_seq as usize)
                .ok_or_else(|| Error::Protocol(format!("GET_RESPON cur_seq {} > last_seq", p.cur_seq)))?;
            if slot.is_some() {
                return Err(Error::Protocol(format!("GET_RESPON duplicate cur_seq {}", p.cur_seq)));
            }
            *slot = Some(p.params);
            if parts.iter().all(Option::is_some) {
                break;
            }
        }
        let mut out = Vec::with_capacity(parts.len() * MAX_PARAMS);
        for (k, part) in parts.into_iter().enumerate() {
            let part = part.unwrap();
            if out.len() != k * MAX_PARAMS {
                return Err(Error::Protocol(format!("GET_RESPON packet {k} not at offset {}", k * MAX_PARAMS)));
            }
            out.extend_from_slice(&part);
        }
        Ok(out)
    }

    /// GET_RESPON decoded with [`decode_response`].
    pub async fn get_response(&mut self, id: &str, dtype: coef::DataType, response_coef: f32) -> Result<Vec<f32>> {
        decode_response(&self.get_response_raw(id).await?, dtype, response_coef)
    }

    /// START_LVLM (§4.9): the first final response (ACK with `SPLValue`;
    /// NACK → `Rejected`). Further `START_LVLM` packets keep arriving: read
    /// them with [`Self::recv_response`] and stop with [`Self::abort`].
    pub async fn start_level_matching(&mut self, sub: u8) -> Result<Response> {
        self.ack(name::START_LVLM, commands::start_lvlm(sub).as_bytes()).await
    }

    /// SET_SETDAT (§4.10): each chunk is a separate request awaiting ACK.
    pub async fn set_setting_data(&mut self, chunks: &[String]) -> Result<()> {
        for c in chunks {
            self.ack(name::SET_SETDAT, c.as_bytes()).await?;
        }
        Ok(())
    }

    /// SET_DISFIL (§4.11).
    pub async fn set_display_filter(
        &mut self,
        eq: commands::EqType,
        id: &str,
        fil: &[i32],
        disp: &[i32],
    ) -> Result<Response> {
        self.ack(name::SET_DISFIL, commands::set_disfil(eq, id, fil, disp).as_bytes()).await
    }

    /// INIT_COEFS (§4.12): INPROGRESS loop until ACK.
    pub async fn init_coefficients(&mut self, on_progress: impl FnMut(&Response)) -> Result<Response> {
        self.ack_with(name::INIT_COEFS, b"", on_progress).await
    }

    /// SET_COEFDT (§4.13): send chunks in order, each after the previous ACK.
    pub async fn send_coefficients(&mut self, chunks: &[coef::Chunk]) -> Result<()> {
        self.begin(name::SET_COEFDT)?;
        let r = self.send_coefficients_inner(chunks).await;
        self.end(r)
    }

    async fn send_coefficients_inner(&mut self, chunks: &[coef::Chunk]) -> Result<()> {
        for c in chunks {
            let p = Packet::request(name::SET_COEFDT, c.params.clone()).with_seq(c.cur_seq, c.last_seq);
            self.send_packet(&p).await?;
            loop {
                let r = self.recv_response(name::SET_COEFDT).await?;
                match r.comm() {
                    Comm::InProgress => continue,
                    Comm::Ack => break,
                    comm => return Err(Error::Rejected { command: name::SET_COEFDT.into(), comm, json: r.json }),
                }
            }
        }
        Ok(())
    }

    /// FINZ_COEFS (§4.14): INPROGRESS about every 500 ms until ACK.
    pub async fn finalize_coefficients(&mut self, on_progress: impl FnMut(&Response)) -> Result<Response> {
        self.ack_with(name::FINZ_COEFS, b"", on_progress).await
    }

    async fn ack(&mut self, command: &str, params: &[u8]) -> Result<Response> {
        self.ack_with(command, params, |_| {}).await
    }

    async fn ack_with(&mut self, command: &str, params: &[u8], on_response: impl FnMut(&Response)) -> Result<Response> {
        self.begin(command)?;
        let r = self.request_until_final(command, params, on_response).await;
        let r = r.and_then(|r| Self::require_ack(command, r));
        self.end(r)
    }

    pub fn require_ack(command: &str, r: Response) -> Result<Response> {
        match r.comm() {
            Comm::Ack => Ok(r),
            comm => Err(Error::Rejected { command: command.into(), comm, json: r.json }),
        }
    }
}

/// Decode GET_RESPON bytes (§4.8): Float → `f32_le * coef` in float;
/// Fixed* → `(float)((raw' / 2147483647.0d) * coef)` in double, where raw'
/// is the i32 LE value with negatives incremented (never validated on
/// hardware). Errors unless the byte count is a whole number of samples.
pub fn decode_response(raw: &[u8], dtype: coef::DataType, response_coef: f32) -> Result<Vec<f32>> {
    if raw.len() % 4 != 0 {
        return Err(Error::Protocol(format!("GET_RESPON: {} bytes is not a whole number of samples", raw.len())));
    }
    Ok(raw
        .chunks_exact(4)
        .map(|b| {
            let b = [b[0], b[1], b[2], b[3]];
            match dtype {
                coef::DataType::Float => f32::from_le_bytes(b) * response_coef,
                coef::DataType::Fixed => {
                    let v = i32::from_le_bytes(b);
                    let v = if v < 0 { v + 1 } else { v };
                    ((v as f64 / 2147483647.0) * response_coef as f64) as f32
                }
            }
        })
        .collect())
}

/// `ResponseCoef` from a START_CHNL report. Missing or 0 means 1.0.
pub fn response_coef(report: &Value) -> f32 {
    match report.get("ResponseCoef").and_then(Value::as_f64) {
        Some(v) if v as f32 != 0.0 => v as f32,
        _ => 1.0,
    }
}

/// START_LVLM `SPLValue` → dB: the value is a hex
/// integer in hundredths of a dB (§4.9).
pub fn spl_db(spl_value: &str) -> Option<f64> {
    i64::from_str_radix(spl_value, 16).ok().map(|v| v as f64 / 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn resp(command: &str, params: &[u8], cur: u8, last: u8) -> Vec<u8> {
        let mut name = command.as_bytes().to_vec();
        name.resize(10, 0);
        let size = 1 + 2 + 2 + 10 + 1 + 2 + params.len() + 1;
        let mut p = vec![b'R'];
        p.extend_from_slice(&(size as u16).to_be_bytes());
        p.extend_from_slice(&[cur, last]);
        p.extend_from_slice(&name);
        p.push(0);
        p.extend_from_slice(&(params.len() as u16).to_be_bytes());
        p.extend_from_slice(params);
        p.push(crate::packet::checksum(&p));
        p
    }

    /// Accepts one connection; for each scripted step reads one request,
    /// waits `delay`, then writes the replies.
    async fn fake(steps: Vec<(Duration, Vec<Vec<u8>>)>, hold: Duration) -> u16 {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            for (delay, replies) in steps {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf).await;
                tokio::time::sleep(delay).await;
                for r in replies {
                    if s.write_all(&r).await.is_err() {
                        return;
                    }
                }
            }
            tokio::time::sleep(hold).await;
        });
        port
    }

    fn now(replies: Vec<Vec<u8>>) -> Vec<(Duration, Vec<Vec<u8>>)> {
        vec![(Duration::ZERO, replies)]
    }

    #[tokio::test]
    async fn get_respon_nack_is_rejected_not_data() {
        let port = fake(now(vec![resp("GET_RESPON", br#"{"Comm":"NACK"}"#, 0, 0)]), Duration::from_secs(1)).await;
        let mut c = AudysseyClient::connect("127.0.0.1", port).await.unwrap();
        assert!(matches!(c.get_response_raw("FL").await, Err(Error::Rejected { comm: Comm::Nack(None), .. })));
        assert!(c.dirty_reason().is_none(), "a NACK is a complete exchange");
    }

    #[tokio::test]
    async fn get_respon_skips_inprogress_then_reads_data() {
        let data: Vec<u8> = (0..8u32).flat_map(|i| (i as f32).to_le_bytes()).collect();
        let port = fake(
            now(vec![resp("GET_RESPON", br#"{"Comm":"INPROGRESS"}"#, 0, 0), resp("GET_RESPON", &data, 0, 0)]),
            Duration::from_secs(1),
        )
        .await;
        let mut c = AudysseyClient::connect("127.0.0.1", port).await.unwrap();
        let v = c.get_response("FL", coef::DataType::Float, 2.0).await.unwrap();
        assert_eq!(v, (0..8).map(|i| i as f32 * 2.0).collect::<Vec<_>>());
    }

    #[tokio::test]
    async fn get_respon_total_deadline_marks_dirty() {
        // First of two packets arrives, the second never does.
        let port = fake(now(vec![resp("GET_RESPON", &[0; 512], 0, 1)]), Duration::from_secs(5)).await;
        let mut c = AudysseyClient::connect("127.0.0.1", port).await.unwrap();
        let r = c.get_response_raw_within("FL", Duration::from_millis(300)).await;
        assert!(matches!(r, Err(Error::Timeout(_))));
        assert!(matches!(c.get_avr_info().await, Err(Error::Dirty(_))));
    }

    #[tokio::test]
    async fn get_respon_gap_longer_than_read_timeout_is_fine_within_total() {
        let port = fake(
            vec![(Duration::from_millis(400), vec![resp("GET_RESPON", &[0; 8], 0, 0)])],
            Duration::from_secs(1),
        )
        .await;
        let mut c = AudysseyClient::connect("127.0.0.1", port).await.unwrap();
        c.read_timeout = Duration::from_millis(100);
        let r = c.get_response_raw_within("FL", Duration::from_secs(2)).await.unwrap();
        assert_eq!(r.len(), 8);
    }

    #[tokio::test]
    async fn late_reply_is_not_taken_by_next_command() {
        // START_CHNL FL times out; its report arrives later. The client must
        // refuse the next START_CHNL instead of returning FL's report as C's.
        let fl_report = resp("START_CHNL", br#"{"Comm":"ACK","Distance":350}"#, 0, 0);
        let port = fake(vec![(Duration::from_millis(300), vec![fl_report])], Duration::from_secs(2)).await;
        let mut c = AudysseyClient::connect("127.0.0.1", port).await.unwrap();
        c.read_timeout = Duration::from_millis(100);
        // Bypass the 11 s floor by using the generic helper path.
        c.begin(name::START_CHNL).unwrap();
        let r = c.request_until_final(name::START_CHNL, b"{}", |_| {}).await;
        let r = c.end(r);
        assert!(matches!(r, Err(Error::Timeout(_))));
        assert!(matches!(c.start_channel("C", |_| {}).await, Err(Error::Dirty(_))));
        // abort stays allowed, and skips the stale START_CHNL report.
        let port2 = fake(
            now(vec![resp("START_CHNL", br#"{"Comm":"ACK"}"#, 0, 0), resp("ABORT_OPRT", br#"{"Comm":"ACK"}"#, 0, 0)]),
            Duration::from_secs(1),
        )
        .await;
        let mut c2 = AudysseyClient::connect("127.0.0.1", port2).await.unwrap();
        c2.mark_dirty("test");
        c2.abort().await.unwrap();
        assert_eq!(c2.take_skipped().len(), 1);
    }

    #[tokio::test]
    async fn dropped_future_marks_dirty() {
        let port = fake(vec![(Duration::from_secs(5), vec![])], Duration::from_secs(1)).await;
        let mut c = AudysseyClient::connect("127.0.0.1", port).await.unwrap();
        let _ = tokio::time::timeout(Duration::from_millis(100), c.get_avr_status()).await;
        assert!(c.dirty_reason().unwrap().contains("GET_AVRSTS"));
        assert!(matches!(c.get_avr_info().await, Err(Error::Dirty(_))));
        c.clear_dirty();
        assert!(c.dirty_reason().is_none());
    }

    #[tokio::test]
    async fn level_matching_nack_raises() {
        let port = fake(
            now(vec![resp("START_LVLM", br#"{"Comm":"NACK","NackStatus":"Mic_Off"}"#, 0, 0)]),
            Duration::from_secs(1),
        )
        .await;
        let mut c = AudysseyClient::connect("127.0.0.1", port).await.unwrap();
        let r = c.start_level_matching(1).await;
        assert!(matches!(r, Err(Error::Rejected { comm: Comm::Nack(Some(ref s)), .. }) if s == "Mic_Off"));
    }

    #[tokio::test]
    async fn traffic_log_records_both_directions() {
        let port = fake(now(vec![resp("GET_AVRINF", br#"{"Ifver":"00.08"}"#, 0, 0)]), Duration::from_secs(1)).await;
        let mut c = AudysseyClient::connect("127.0.0.1", port).await.unwrap();
        c.enable_traffic_log();
        c.get_avr_info().await.unwrap();
        let t = c.take_traffic();
        assert_eq!(t.iter().map(|e| e.sent).collect::<Vec<_>>(), vec![true, false]);
    }

    #[test]
    fn decoding_and_helpers() {
        assert!(decode_response(&[0; 6], coef::DataType::Float, 1.0).is_err());
        let fixed = (-1i32).to_le_bytes();
        assert_eq!(decode_response(&fixed, coef::DataType::Fixed, 1.0).unwrap(), vec![0.0]);
        let half = (1i32 << 30).to_le_bytes();
        assert_eq!(decode_response(&half, coef::DataType::Fixed, 1.0).unwrap(), vec![((1u64 << 30) as f64 / 2147483647.0) as f32]);
        assert_eq!(response_coef(&serde_json::json!({"ResponseCoef": 0.5})), 0.5);
        assert_eq!(response_coef(&serde_json::json!({"ResponseCoef": 0})), 1.0);
        assert_eq!(response_coef(&serde_json::json!({})), 1.0);
        assert_eq!(spl_db("1F40"), Some(80.0));
    }
}
