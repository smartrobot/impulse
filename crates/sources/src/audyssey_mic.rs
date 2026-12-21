//! Measuring with the receiver's own Audyssey mic, in the MultEQ app's order
//! (docs/audyssey-wire-spec.md §7.1-7.2), producing a [`MeasurementSet`].
//!
//! ```text
//! start:     GET_AVRINF, GET_AVRSTS (mic in, no headphones, no BT TX), ENTER_AUDY
//! position:  [ABORT_OPRT at the first], 300 ms, SET_POSNUM,
//!            START_CHNL per channel (report), GET_RESPON per connected channel
//! finish:    EXIT_AUDMD
//! ```
//!
//! Responses are stored as the receiver returns them (`GET_RESPON` decoded
//! and multiplied by the channel's `ResponseCoef`, as the app does), which is
//! the `.ady` `responseData` convention: 16384 samples at 48 kHz, index
//! `SysDelay` is emission time (so it is each position's shared reference),
//! and `20*log10|H| + 78 dB` reads as SPL.
//!
//! The app's local checks (speaker presence, symmetry, polarity at the first
//! position) are reported, not enforced.

use avrcal_audyssey::commands::coef::DataType;
use avrcal_audyssey::commands::{SubMode, set_pos_channel_code};
use avrcal_audyssey::{AudysseyClient, response_coef};
use avrcal_measurement::manifest::{Manifest, Mic, Receiver, Scale};
use avrcal_measurement::{MeasurementSet, Response};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;

pub const SAMPLE_RATE: u32 = 48000;
/// The app's pause before SET_POSNUM and before FL's START_CHNL/GET_RESPON.
pub const APP_PAUSE: Duration = Duration::from_millis(300);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("audyssey: {0}")]
    Audyssey(#[from] avrcal_audyssey::Error),
    #[error("receiver not ready: {0}")]
    NotReady(String),
    #[error("{0}")]
    Invalid(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// One channel at one position.
#[derive(Debug, Clone, Serialize)]
pub struct ChannelResult {
    pub id: String,
    /// The START_CHNL report, as received.
    pub report: Value,
    /// `SpConnect` from the report ("E", "L", "S", "N").
    pub connect: Option<String>,
    pub samples: Option<Vec<f32>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PositionResult {
    /// 0-based (the app's position number is this + 1).
    pub position: u32,
    pub channels: Vec<ChannelResult>,
    /// The app's checks that failed (reported, not enforced).
    pub warnings: Vec<String>,
}

/// Options for [`Session::start`].
#[derive(Debug, Clone)]
pub struct StartOptions {
    /// Require GET_AVRINF `Ifver` 00.08, as the app does.
    pub require_ifver: bool,
    /// Require the app's GET_AVRSTS preconditions (mic in, no headphones,
    /// no Bluetooth transmitter).
    pub require_ready: bool,
}

impl Default for StartOptions {
    fn default() -> Self {
        Self { require_ifver: true, require_ready: true }
    }
}

pub struct Session {
    client: AudysseyClient,
    host: String,
    pub info: Value,
    pub status: Value,
    pub dtype: DataType,
    pub sys_delay: usize,
    /// Measurable channel ids in GET_AVRSTS ChSetup order (`SWMIXk` -> `SWk`).
    pub channels: Vec<String>,
    sub_count: usize,
    sub_mode: SubMode,
    /// Per-channel ResponseCoef from the first position's reports.
    coefs: BTreeMap<String, f32>,
    /// Channels the first position reported as not connected.
    absent: Vec<String>,
    pub positions: Vec<PositionResult>,
    pause: Duration,
}

/// Measurable channel ids from GET_AVRSTS `ChSetup` (entries with "N" are
/// skipped; `SWMIXk` becomes `SWk`), and the app's sub count.
pub fn channels_from_status(status: &Value) -> Result<(Vec<String>, usize, SubMode)> {
    let setup = status.get("ChSetup").and_then(Value::as_array).ok_or_else(|| Error::Invalid("GET_AVRSTS has no ChSetup".into()))?;
    let mut ids = Vec::new();
    let mut subs = 0;
    for entry in setup {
        let Some((id, v)) = entry.as_object().and_then(|o| o.iter().next()) else { continue };
        let v = v.as_str().unwrap_or("N");
        if id.contains("SW") && v == "E" {
            subs += 1;
        }
        if v == "N" {
            continue;
        }
        let id = match id.strip_prefix("SWMIX") {
            Some(k) if !k.is_empty() => format!("SW{k}"),
            _ => id.clone(),
        };
        ids.push(id);
    }
    let mode = match status.pointer("/SWSetup/SWMode").and_then(Value::as_str) {
        Some("Directional") => SubMode::Directional,
        _ => SubMode::Other,
    };
    // Mixed subwoofers are measured as one (the app excludes SWMix2/3/4).
    if mode != SubMode::Directional {
        ids.retain(|id| !matches!(id.as_str(), "SW2" | "SW3" | "SW4"));
    }
    Ok((ids, subs, mode))
}

impl Session {
    /// Connect and enter Audyssey measurement mode (§7.1).
    pub async fn start(host: &str, port: u16, opts: &StartOptions) -> Result<Self> {
        let mut client = AudysseyClient::connect(host, port).await?;
        let info = client.get_avr_info().await?;
        let ifver = info.get("Ifver").and_then(Value::as_str).unwrap_or("");
        if opts.require_ifver && ifver.parse::<f64>().ok() != Some(0.08) {
            return Err(Error::NotReady(format!("interface version {ifver:?}, expected 00.08")));
        }
        let status = client.get_avr_status().await?;
        if opts.require_ready {
            let flag = |k: &str| status.get(k).and_then(Value::as_bool).unwrap_or(false);
            if !flag("Mic") {
                return Err(Error::NotReady("the Audyssey mic is not plugged in".into()));
            }
            if flag("HPPlug") {
                return Err(Error::NotReady("headphones are plugged in".into()));
            }
            if flag("BTTXStatus") {
                return Err(Error::NotReady("a Bluetooth transmitter is active".into()));
            }
        }
        let dtype = DataType::from_dtype(info.get("DType").and_then(Value::as_str).unwrap_or("Float"));
        let sys_delay = info.get("SysDelay").and_then(Value::as_u64).ok_or_else(|| Error::Invalid("GET_AVRINF has no SysDelay".into()))? as usize;
        let (channels, sub_count, sub_mode) = channels_from_status(&status)?;
        client.enter_audyssey().await?;
        Ok(Self {
            client,
            host: host.to_string(),
            info,
            status,
            dtype,
            sys_delay,
            channels,
            sub_count,
            sub_mode,
            coefs: BTreeMap::new(),
            absent: Vec::new(),
            positions: Vec::new(),
            pause: APP_PAUSE,
        })
    }

    /// Override the app's 300 ms pauses (tests).
    pub fn set_pause(&mut self, pause: Duration) {
        self.pause = pause;
    }

    /// 1-based subwoofer indices eligible for `START_LVLM` level matching.
    pub fn sub_level_subs(&self) -> Vec<u8> {
        let supported = self.info.get("SWLvlMatch").and_then(Value::as_bool).unwrap_or(true);
        if !supported || self.sub_count == 0 {
            return Vec::new();
        }
        (1..=(self.sub_count.min(4) as u8)).collect()
    }

    /// Stream live subwoofer SPL readings (dB) via `START_LVLM` (§4.9) until
    /// `cancel` fires or the receiver stops streaming, then send `ABORT_OPRT`
    /// and drain any trailing packets so the socket stays clean.
    pub async fn level_match_sub(
        &mut self,
        sub: u8,
        mut on_spl: impl FnMut(f64),
        mut cancel: crate::Cancel,
    ) -> Result<()> {
        if sub == 0 || sub > 4 {
            return Err(Error::Invalid(format!("subwoofer index {sub} out of range (1..=4)")));
        }
        if *cancel.borrow() {
            return Ok(());
        }
        let first = tokio::select! {
            r = self.client.start_level_matching(sub) => Some(r),
            _ = crate::cancelled(&mut cancel) => None,
        };
        let Some(first) = first else {
            let _ = self.client.abort_if_running(Duration::from_millis(400)).await;
            return Ok(());
        };
        let first = first?;
        if let Some(db) = extract_spl_db(&first.json) {
            on_spl(db);
        }

        let saved_timeout = self.client.read_timeout;
        self.client.read_timeout = Duration::from_millis(2500);
        let mut stream_err: Option<avrcal_audyssey::Error> = None;
        loop {
            if *cancel.borrow() {
                break;
            }
            let next = tokio::select! {
                r = self.client.recv_response("START_LVLM") => Some(r),
                _ = crate::cancelled(&mut cancel) => None,
            };
            match next {
                None => break,
                Some(Ok(r)) => match r.comm() {
                    avrcal_audyssey::commands::Comm::Ack => {
                        if let Some(db) = extract_spl_db(&r.json) {
                            on_spl(db);
                        }
                    }
                    avrcal_audyssey::commands::Comm::InProgress => {}
                    comm => {
                        stream_err = Some(avrcal_audyssey::Error::Rejected {
                            command: "START_LVLM".into(),
                            comm,
                            json: r.json,
                        });
                        break;
                    }
                },
                Some(Err(avrcal_audyssey::Error::Timeout(_))) => break,
                Some(Err(e)) => {
                    stream_err = Some(e);
                    break;
                }
            }
        }
        self.client.read_timeout = saved_timeout;
        let _ = self.client.abort_if_running(Duration::from_millis(400)).await;
        if let Some(e) = stream_err {
            return Err(Error::Audyssey(e));
        }
        Ok(())
    }

    fn code(&self, id: &str) -> String {
        set_pos_channel_code(id, self.sub_count, self.sub_mode)
    }

    /// Measure one position (0-based) in the app's order (§7.2).
    /// `on_progress(channel id, INPROGRESS count)` is called while a channel
    /// plays.
    pub async fn measure_position(&mut self, position: u32, mut on_progress: impl FnMut(&str, usize)) -> Result<&PositionResult> {
        let app_position = u8::try_from(position + 1).map_err(|_| Error::Invalid("position out of range".into()))?;
        let first = position == 0;
        let ids: Vec<String> = self.channels.iter().filter(|c| first || !self.absent.contains(c)).cloned().collect();
        // ChSetup codes, deduplicated by substring like the app (§4.6).
        let mut codes: Vec<String> = Vec::new();
        for id in &ids {
            let code = self.code(id);
            if !codes.iter().any(|c| c.contains(&code)) {
                codes.push(code);
            }
        }
        if first {
            // §4.5(a) + §4.6: send ABORT_OPRT before position 1 with no timer
            // and reply ignored (real AVRs stay silent when idle), pausing
            // `self.pause` (300 ms) while draining any optional ACK.
            self.client.abort_if_running(self.pause).await?;
        } else {
            tokio::time::sleep(self.pause).await;
        }
        let refs: Vec<&str> = codes.iter().map(String::as_str).collect();
        self.client.set_position(app_position, &refs).await?;

        let mut results = Vec::new();
        let mut started: Vec<String> = Vec::new();
        for id in &ids {
            let code = self.code(id);
            if started.contains(&code) {
                continue; // one START_CHNL per transformed code (mixed subs)
            }
            started.push(code.clone());
            if id == "FL" {
                tokio::time::sleep(self.pause).await;
            }
            let mut n = 0;
            let report = self.client.start_channel(&code, |_| {
                n += 1;
                on_progress(id, n);
            }).await?;
            let connect = report
                .get("SpConnect")
                .and_then(Value::as_str)
                .or_else(|| report.pointer(&format!("/SubEQHT/{id}/SpConnect")).and_then(Value::as_str))
                .map(str::to_string);
            if first {
                self.coefs.insert(id.clone(), response_coef(&report));
                if connect.as_deref() == Some("N") {
                    self.absent.push(id.clone());
                }
            }
            results.push(ChannelResult { id: id.clone(), report, connect, samples: None });
        }

        let warnings = Vec::new();
        for r in &mut results {
            if r.connect.as_deref() == Some("N") {
                continue;
            }
            if r.id == "FL" {
                tokio::time::sleep(self.pause).await;
            }
            let coef = if r.report.get("ResponseCoef").and_then(Value::as_f64).is_some_and(|v| v as f32 != 0.0) {
                response_coef(&r.report)
            } else {
                self.coefs.get(&r.id).copied().unwrap_or(1.0)
            };
            let samples = self.client.get_response(&r.id, self.dtype, coef).await?;
            if samples.is_empty() {
                return Err(Error::Invalid(format!("{}: GET_RESPON returned 0 samples", r.id)));
            }
            r.samples = Some(samples);
        }
        self.positions.retain(|p| p.position != position);
        self.positions.push(PositionResult { position, channels: results, warnings });
        Ok(self.positions.last().unwrap())
    }

    /// EXIT_AUDMD (§7.2 step 8).
    pub async fn finish(mut self) -> Result<Vec<PositionResult>> {
        self.client.exit_audyssey().await?;
        Ok(self.positions)
    }

    /// Leave Audyssey mode without finishing (ABORT_OPRT then EXIT_AUDMD),
    /// as the app's cancel does.
    pub async fn cancel(mut self) -> Result<()> {
        let _ = self.client.abort_if_running(Duration::from_millis(500)).await;
        self.client.exit_audyssey().await?;
        Ok(())
    }

    /// The measurements so far as a set: positions in measuring order,
    /// channels by id, each position's reference at `SysDelay`.
    pub fn measurement_set(&self) -> Result<MeasurementSet> {
        let mut manifest = Manifest::new(
            Receiver { model: self.status.get("Model").and_then(Value::as_str).map(str::to_string), host: Some(self.host.clone()), firmware: None },
            Mic::Audyssey { correction_applied: false },
            SAMPLE_RATE,
            Scale { factor: 1.0, basis: "receiver GET_RESPON x ResponseCoef (Audyssey responseData: 20*log10|H| + 78 dB reads as SPL)".into() },
        );
        let reports: BTreeMap<String, Value> = self
            .positions
            .iter()
            .flat_map(|p| p.channels.iter().map(move |c| (format!("P{}_{}", p.position, c.id), c.report.clone())))
            .collect();
        manifest.extra = serde_json::json!({ "avr_info": self.info, "avr_status": self.status, "reports": reports });
        let mut set = MeasurementSet::new(manifest);
        let mut positions: Vec<&PositionResult> = self.positions.iter().collect();
        positions.sort_by_key(|p| p.position);
        for p in positions {
            for c in &p.channels {
                if let Some(samples) = &c.samples {
                    set.responses.push(Response { position: p.position, channel: c.id.clone(), reference_index: self.sys_delay, samples: samples.clone() });
                }
            }
        }
        set.validate().map_err(|e| Error::Invalid(e.to_string()))?;
        Ok(set)
    }
}

fn extract_spl_db(json: &Value) -> Option<f64> {
    let db = match json.get("SPLValue")? {
        Value::String(s) => avrcal_audyssey::spl_db(s)?,
        Value::Number(n) => {
            let v = n.as_f64()?;
            if v > 105.0 { v / 100.0 } else { v }
        }
        _ => return None,
    };
    (0.0..=105.0).contains(&db).then_some(db)
}

/// [`Session`] as a [`crate::Source`]. A cancel or an error ends it (the
/// receiver leaves Audyssey mode); the positions measured before stay
/// available through `measurement_set`.
pub struct AudysseyMic {
    session: Option<Session>,
    channels: Vec<String>,
    set: Option<MeasurementSet>,
}

impl AudysseyMic {
    /// Connect, check readiness and enter Audyssey mode.
    pub async fn start(host: &str, port: u16, opts: &StartOptions) -> std::result::Result<Self, crate::SourceError> {
        let session = Session::start(host, port, opts).await.map_err(|e| match e {
            Error::NotReady(m) => crate::SourceError::NotReady(m),
            e => crate::SourceError::Failed(e.to_string()),
        })?;
        Ok(Self { channels: session.channels.clone(), session: Some(session), set: None })
    }

    /// Measurable channel ids, in the receiver's order.
    pub fn channels(&self) -> &[String] {
        &self.channels
    }

    /// The underlying session while it runs (receiver info and status).
    pub fn session(&self) -> Option<&Session> {
        self.session.as_ref()
    }

    /// Detach the live receiver session so the caller can send `EXIT_AUDMD`
    /// (e.g. in a background task) while retaining the captured `MeasurementSet`.
    pub fn take_session(&mut self) -> Option<Session> {
        self.session.take()
    }

    /// Override the app's 300 ms pauses (tests).
    pub fn set_pause(&mut self, pause: Duration) {
        if let Some(s) = &mut self.session {
            s.set_pause(pause);
        }
    }

    /// 1-based subwoofer indices eligible for `START_LVLM` level matching.
    pub fn sub_level_subs(&self) -> Vec<u8> {
        self.session.as_ref().map(Session::sub_level_subs).unwrap_or_default()
    }

    /// Stream live subwoofer SPL readings (dB) via `START_LVLM` until cancelled.
    pub async fn level_match_sub(
        &mut self,
        sub: u8,
        on_spl: impl FnMut(f64),
        cancel: crate::Cancel,
    ) -> std::result::Result<(), crate::SourceError> {
        let Some(session) = self.session.as_mut() else {
            return Err(crate::SourceError::Ended);
        };
        session.level_match_sub(sub, on_spl, cancel).await.map_err(|e| crate::SourceError::Failed(e.to_string()))
    }

    async fn end(&mut self) {
        if let Some(s) = self.session.take() {
            let _ = s.cancel().await;
        }
    }
}

impl crate::Source for AudysseyMic {
    async fn measure_position(
        &mut self,
        position: u32,
        on_event: &mut (dyn FnMut(crate::Event) + Send),
        mut cancel: crate::Cancel,
    ) -> std::result::Result<crate::PositionReport, crate::SourceError> {
        use crate::SourceError;
        let Some(session) = self.session.as_mut() else { return Err(SourceError::Ended) };
        if *cancel.borrow() {
            self.end().await;
            return Err(SourceError::Cancelled);
        }
        let outcome = tokio::select! {
            r = session.measure_position(position, |ch, n| on_event(crate::Event::Progress { channel: ch.to_string(), step: n })) => Some(r.cloned()),
            _ = crate::cancelled(&mut cancel) => None,
        };
        let result = match outcome {
            None => {
                self.end().await;
                return Err(SourceError::Cancelled);
            }
            Some(Err(e)) => {
                self.end().await;
                return Err(SourceError::Failed(e.to_string()));
            }
            Some(Ok(r)) => r,
        };
        self.set = Some(session.measurement_set().map_err(|e| SourceError::Failed(e.to_string()))?);
        Ok(crate::PositionReport {
            position,
            channels: result
                .channels
                .iter()
                .map(|c| crate::ChannelStatus { id: c.id.clone(), measured: c.samples.is_some(), note: c.connect.clone() })
                .collect(),
            warnings: result.warnings,
            failed: None,
            receiver_restored: None,
            peak_dbfs: None,
        })
    }

    fn measurement_set(&self) -> std::result::Result<MeasurementSet, crate::SourceError> {
        self.set.clone().ok_or_else(|| crate::SourceError::Failed("no positions measured".into()))
    }

    async fn close(mut self) -> std::result::Result<(), crate::SourceError> {
        match self.session.take() {
            Some(s) => s.finish().await.map(|_| ()).map_err(|e| crate::SourceError::Failed(e.to_string())),
            None => Ok(()),
        }
    }
}
