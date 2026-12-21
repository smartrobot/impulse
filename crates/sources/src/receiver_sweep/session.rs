//! The measurement transaction (port of audyssy/session.py `capture`).
//!
//! Order, all verified by read-back where the receiver allows it:
//! 1. Read device info, operation mode, speaker gain, gain limits, speakers,
//!    sweep metadata, and (Denon) the physical master volume `MV`.
//!    Refuse if a measurement or streaming session is already active.
//! 2. Require the microphone recorder to be running *before* anything on the
//!    receiver changes: a mic failure must never cause an unrecorded sweep.
//! 3. Physical `MV` to "00", Dirac gain to its minimum, then `MV` to the
//!    requested level.
//! 4. Measurement mode on (read back), notify MEASUREMENT_MODE_ENTERED.
//! 5. PrepareStimuli (log sweep), Dirac gain to the level (read back).
//! 6. Pre-roll; set and verify `MV` again; StartStimuli; consume Progress
//!    until 1.0 while checking the recorder, and `MV` at the first progress
//!    message and about once a second (abort if it changed). Tail.
//! 7. Always (success, error, cancellation): notify MEASUREMENT_MODE_EXITED,
//!    restore the operation mode and wait for its read-back, only then restore
//!    the Dirac gain (with retries: the receiver applies it after leaving
//!    measurement mode), then the physical `MV`.

use crate::avr_raw::{self, RawAvrSaved, RawBypassOptions};
use avrcal_capture::Recorder;
use avrcal_denon::Denon;
use avrcal_dirac::proto::{
    ClientChangeType, ClientNotificationInfo, Gain, Index, OperationMode, StimuliGain, StimuliPrepare, StimuliStart, StimuliType,
    Stimulus, Variant, Void,
};
use avrcal_dirac::{DiracClient, DiracError};
use serde::Serialize;
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::sync::{mpsc, watch};
use tokio_stream::StreamExt;

#[derive(Debug, Error)]
pub enum SessionError {
    #[error("dirac: {0}")]
    Dirac(#[from] DiracError),
    #[error("denon: {0}")]
    Denon(String),
    #[error("microphone: {0}")]
    Capture(String),
    #[error("refused: {0}")]
    Refused(String),
    #[error("{0}")]
    Failed(String),
    #[error("cancelled")]
    Cancelled,
}

/// What to measure.
#[derive(Debug, Clone)]
pub struct SessionConfig {
    /// Receiver output level in dB (see `receiver_sweep::check_level`).
    pub level_db: f64,
    /// What the receiver plays: the log sweep for measurements; pink noise
    /// for a level check.
    pub stimulus: StimuliType,
    /// Stimulus variant (`GetLogSweepInfo` variant for the log sweep;
    /// X3800H: 0 = 10 Hz-24 kHz 5 s, 1 = 10-300 Hz 0.5 s).
    pub sweep_variant: i32,
    /// Requested speaker indices (the X3800H plays every channel plus a
    /// front-left repeat regardless; see ALIGNMENT.md).
    pub speakers: Vec<i32>,
    pub pre_roll: Duration,
    pub tail: Duration,
    /// Deadline for the whole StartStimuli stream.
    pub stream_deadline: Duration,
    /// Send the MEASUREMENT_MODE_ENTERED/EXITED notifications.
    pub notify: bool,
    /// Switch the receiver's bass management off for the measurement (every
    /// speaker full band, subwoofer LFE only, LFE low-pass at its top) and
    /// restore it after, so each slot is that speaker alone (Denon telnet).
    pub clean_bass: bool,
    /// Switch Dirac's own filtering, gain and delay off while measuring
    /// (restored after), so no existing correction is measured through.
    pub bypass_dirac: bool,
    /// Per-speaker stimulus gain for this measurement, `(speaker index, dB)`
    /// within the receiver's stimulus gain range (X3800H: -12..0 dB), e.g. to
    /// keep a hot subwoofer from clipping the mic. Restored after.
    pub stimulus_gains: Vec<(i32, f64)>,
    /// When `Some(dur)`, run a fast pink-noise level probe on Center (or FL)
    /// and Subwoofer (if present), playing each speaker for `dur` inside one
    /// measurement-mode transaction and recording their sample ranges in
    /// [`Outcome::probe_windows`].
    pub pink_probe_duration: Option<Duration>,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            level_db: -60.0,
            stimulus: StimuliType::LogSweepStimulus,
            sweep_variant: 0,
            speakers: vec![0],
            pre_roll: Duration::from_secs(2),
            tail: Duration::from_millis(1500),
            stream_deadline: Duration::from_secs(75),
            notify: true,
            clean_bass: true,
            bypass_dirac: true,
            stimulus_gains: Vec::new(),
            pink_probe_duration: None,
        }
    }
}

/// One line of `events.jsonl`.
#[derive(Debug, Clone, Serialize)]
pub struct Event {
    pub event: String,
    pub elapsed_seconds: f64,
    /// Recorder frame count when the event was logged (the capture clock).
    pub capture_frame: u64,
    #[serde(flatten)]
    pub data: Value,
}

pub struct EventLog {
    start: Instant,
    pub events: Vec<Event>,
}

impl EventLog {
    pub fn new() -> Self {
        Self { start: Instant::now(), events: Vec::new() }
    }

    fn log(&mut self, recorder: &Recorder, event: &str, data: Value) {
        self.events.push(Event {
            event: event.into(),
            elapsed_seconds: self.start.elapsed().as_secs_f64(),
            capture_frame: recorder.frames(),
            data,
        });
    }

    /// Add an event recorded elsewhere (a saved log, a test).
    pub fn push(&mut self, event: &str, capture_frame: u64, data: Value) {
        self.events.push(Event {
            event: event.into(),
            elapsed_seconds: self.start.elapsed().as_secs_f64(),
            capture_frame,
            data,
        });
    }

    pub fn to_jsonl(&self) -> String {
        self.events.iter().map(|e| serde_json::to_string(e).unwrap() + "\n").collect()
    }
}

impl Default for EventLog {
    fn default() -> Self {
        Self::new()
    }
}

/// Receiver state before the session.
#[derive(Debug, Clone, Serialize)]
pub struct Snapshot {
    pub device: String,
    pub manufacturer: String,
    pub num_speakers: i32,
    pub speakers: Vec<String>,
    pub mode: String,
    pub speaker_gain_db: f64,
    pub gain_limits: (f64, f64, f64),
    pub physical_mv: Option<String>,
    /// LogSweepInfo: samplerate, start/end Hz, length, silence (samples).
    pub sweep: SweepInfo,
}

#[derive(Debug, Clone, Serialize)]
pub struct SweepInfo {
    pub variant: i32,
    pub samplerate: f32,
    pub start_freq: f32,
    pub end_freq: f32,
    pub length: i32,
    pub silence: i32,
    pub num_periods: i32,
}

/// Recorded frame range for one speaker during a pink-noise level probe.
#[derive(Debug, Clone, Serialize)]
pub struct ProbeWindow {
    pub speaker_index: usize,
    pub speaker_name: String,
    pub is_sub: bool,
    pub start_frame: u64,
    pub end_frame: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Outcome {
    /// "captured", "failed" or "cancelled".
    pub status: String,
    pub error: Option<String>,
    /// None when the receiver was never changed.
    pub receiver_restored: Option<bool>,
    pub restoration_error: Option<String>,
    pub snapshot: Option<Snapshot>,
    pub final_progress: f32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub probe_windows: Vec<ProbeWindow>,
}

fn mode_str(m: &OperationMode) -> String {
    format!(
        "gain={} delay={} filtering={} measure={} streaming={}",
        m.gain_enabled, m.delay_enabled, m.filtering_enabled, m.measure_enabled, m.streaming_enabled
    )
}

fn denon_err(e: avrcal_denon::Error) -> SessionError {
    SessionError::Denon(e.to_string())
}

/// Wait `d` while checking the recorder and cancellation.
async fn wait_checked(d: Duration, recorder: &Recorder, cancel: &mut watch::Receiver<bool>) -> Result<(), SessionError> {
    let until = tokio::time::Instant::now() + d;
    while tokio::time::Instant::now() < until {
        recorder.check().map_err(|e| SessionError::Capture(e.to_string()))?;
        if *cancel.borrow() {
            return Err(SessionError::Cancelled);
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(50)) => {}
            _ = cancel.changed() => {}
        }
    }
    Ok(())
}

/// Run one measurement. The recorder must already be running. Restoration
/// always runs if anything on the receiver was changed; its result is in
/// the outcome. Send `true` on `cancel` to stop early (restore still runs).
pub async fn measure(
    dirac: &DiracClient,
    denon: Option<&Denon>,
    recorder: &Recorder,
    cfg: &SessionConfig,
    log: &mut EventLog,
    mut cancel: watch::Receiver<bool>,
) -> Outcome {
    let mut outcome = Outcome {
        status: "starting".into(),
        error: None,
        receiver_restored: None,
        restoration_error: None,
        snapshot: None,
        final_progress: 0.0,
        probe_windows: Vec::new(),
    };
    let mut saved: Option<(OperationMode, Gain, Option<String>)> = None;
    let mut saved_raw: Option<RawAvrSaved> = None;
    let mut saved_stimuli: Vec<StimuliGain> = Vec::new();
    let mut changed = false;
    let mut notify_tx: Option<mpsc::UnboundedSender<ClientNotificationInfo>> = None;
    let mut notify_task: Option<tokio::task::JoinHandle<Vec<String>>> = None;

    let run = run_session(
        dirac,
        denon,
        recorder,
        cfg,
        log,
        &mut cancel,
        &mut outcome,
        &mut saved,
        &mut saved_raw,
        &mut saved_stimuli,
        &mut changed,
        &mut notify_tx,
        &mut notify_task,
    )
    .await;
    match run {
        Ok(()) => outcome.status = "captured".into(),
        Err(SessionError::Cancelled) => {
            outcome.status = "cancelled".into();
            outcome.error = Some("cancelled; partial recording retained".into());
            log.log(recorder, "cancelled", json!({}));
        }
        Err(e) => {
            outcome.status = "failed".into();
            outcome.error = Some(e.to_string());
            log.log(recorder, "failed", json!({"error": e.to_string()}));
        }
    }

    if changed {
        if let Some(tx) = &notify_tx {
            let _ = tx.send(ClientNotificationInfo { changes: vec![ClientChangeType::MeasurementModeExited as i32] });
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let (mode, gain, mv) = saved.clone().expect("state saved before any change");
        let mut errors = Vec::new();
        // Stimulus gains first, while the receiver may still be in measurement mode.
        if !saved_stimuli.is_empty() {
            match set_stimulus_gains(dirac, &saved_stimuli).await {
                Ok(()) => log.log(recorder, "stimulus_gain_restored", json!({"gains": saved_stimuli.iter().map(|g| (g.index, g.gain)).collect::<Vec<_>>()})),
                Err(e) => errors.push(e.to_string()),
            }
        }
        if let Err(e) = restore(dirac, denon, &mode, &gain, mv.as_deref(), recorder, log).await {
            errors.push(e.to_string());
        }
        // Raw AVR settings (distances, bass management, trims, Audyssey/DSP) are restored even if Dirac restore failed.
        if let (Some(raw), Some(d)) = (&saved_raw, denon) {
            match avr_raw::restore(d, raw).await {
                Ok(()) => log.log(recorder, "bass_management_restored", json!({"settings": raw.bass, "ps_restored": raw.ps_restores.len(), "distances_restored": raw.distances.is_some()})),
                Err(e) => errors.push(e),
            }
        }
        if errors.is_empty() {
            outcome.receiver_restored = Some(true);
        } else {
            let e = errors.join("; ");
            outcome.receiver_restored = Some(false);
            outcome.restoration_error = Some(e.clone());
            outcome.status = "failed".into();
            log.log(recorder, "restoration_failed", json!({"error": e}));
        }
    }
    drop(notify_tx);
    if let Some(mut t) = notify_task {
        match tokio::time::timeout(Duration::from_millis(350), &mut t).await {
            Ok(Ok(lines)) => {
                for l in lines {
                    log.log(recorder, "notification", json!({"data": l}));
                }
            }
            Ok(Err(_)) => log.log(recorder, "notifications_unfinished", json!({})),
            Err(_) => {
                // Abort the task so its tonic gRPC Notifications stream is dropped and
                // sends HTTP/2 RST_STREAM immediately; otherwise the receiver rejects
                // the next session with "ResourceExhausted client already connected"
                // and drops MV to MV00 when StartStimuli begins.
                t.abort();
                let _ = t.await;
                tokio::time::sleep(Duration::from_millis(150)).await;
                log.log(recorder, "notifications_unfinished", json!({"aborted": true}));
            }
        }
    }
    outcome
}

#[allow(clippy::too_many_arguments)]
async fn run_session(
    dirac: &DiracClient,
    denon: Option<&Denon>,
    recorder: &Recorder,
    cfg: &SessionConfig,
    log: &mut EventLog,
    cancel: &mut watch::Receiver<bool>,
    outcome: &mut Outcome,
    saved: &mut Option<(OperationMode, Gain, Option<String>)>,
    saved_raw: &mut Option<RawAvrSaved>,
    saved_stimuli: &mut Vec<StimuliGain>,
    changed: &mut bool,
    notify_tx: &mut Option<mpsc::UnboundedSender<ClientNotificationInfo>>,
    notify_task: &mut Option<tokio::task::JoinHandle<Vec<String>>>,
) -> Result<(), SessionError> {
    super::check_level(cfg.level_db).map_err(SessionError::Refused)?;
    let mut c = dirac.clone();
    // 1. Snapshot.
    let info = c.get_device_info(Void {}).await?;
    let physical = if info.manufacturer.eq_ignore_ascii_case("denon") {
        let d = denon.ok_or_else(|| SessionError::Refused("Denon receiver but no telnet control given".into()))?;
        Some(d.master_volume().await.map_err(denon_err)?)
    } else {
        None
    };
    let mode = c.get_operation_mode(Void {}).await?;
    let gain = c.get_speaker_gain(Void {}).await?;
    if mode.measure_enabled || mode.streaming_enabled {
        return Err(SessionError::Refused("the receiver already has an active measurement or streaming session".into()));
    }
    let limits = c.get_speaker_gain_info(Void {}).await?;
    if cfg.level_db < limits.min_value || cfg.level_db > limits.max_value {
        return Err(SessionError::Refused(format!(
            "level {} dB outside the receiver's {}..{} dB",
            cfg.level_db, limits.min_value, limits.max_value
        )));
    }
    let mut speakers = Vec::new();
    for i in 0..info.num_speakers {
        speakers.push(c.get_speaker_info(Index { i }).await?.name);
    }
    let sweep = c.get_log_sweep_info(Variant { v: cfg.sweep_variant }).await?;
    // A failed Dirac export can leave the sweep engine at 32 kHz until a HEOS
    // module reboot (DIRAC_WRITES_RESEARCH.md); do not measure in that state.
    let engine = c.get_log_sweep_info(Variant { v: 0 }).await?.samplerate;
    if engine != 48000.0 {
        return Err(SessionError::Refused(format!(
            "the receiver's sweep engine reports {engine} Hz, expected 48000 Hz; it needs recovery (HEOS reboot) first"
        )));
    }
    *saved = Some((mode.clone(), gain.clone(), physical.clone()));
    let snapshot = Snapshot {
        device: info.model_name.clone(),
        manufacturer: info.manufacturer.clone(),
        num_speakers: info.num_speakers,
        speakers,
        mode: mode_str(&mode),
        speaker_gain_db: gain.gain,
        gain_limits: (limits.min_value, limits.step_size, limits.max_value),
        physical_mv: physical.clone(),
        sweep: SweepInfo {
            variant: sweep.variant,
            samplerate: sweep.samplerate,
            start_freq: sweep.start_freq,
            end_freq: sweep.end_freq,
            length: sweep.length,
            silence: sweep.silence,
            num_periods: sweep.num_periods,
        },
    };
    log.log(recorder, "snapshot", serde_json::to_value(&snapshot).unwrap());
    outcome.snapshot = Some(snapshot);

    // 2. Microphone first.
    if recorder.frames() == 0 {
        return Err(SessionError::Capture("recorder has delivered no samples; refusing to change the receiver".into()));
    }
    recorder.check().map_err(|e| SessionError::Capture(e.to_string()))?;
    log.log(recorder, "capture_ready", json!({}));
    if *cancel.borrow() {
        return Err(SessionError::Cancelled);
    }

    // From here on a timed-out setter may still have taken effect.
    *changed = true;
    if cfg.notify {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut c2 = dirac.clone();
        *notify_tx = Some(tx);
        *notify_task = Some(tokio::spawn(async move {
            let mut lines = Vec::new();
            match c2.notifications(tokio_stream::wrappers::UnboundedReceiverStream::new(rx)).await {
                Ok(mut s) => {
                    while let Some(item) = s.next().await {
                        match item {
                            Ok(n) => lines.push(format!("{n:?}")),
                            Err(e) => {
                                lines.push(format!("closed: {:?} {}", e.code(), e.message()));
                                break;
                            }
                        }
                    }
                }
                Err(e) => lines.push(format!("not started: {e}")),
            }
            lines
        }));
    }

    // 3. Full Denon raw bypass (Audyssey, Dialog Enhancer, Loudness Mgmt, dynamic DSP,
    //    CV trims, bass management, SSLEV trims, and port-11080 speaker distances) saved
    //    and verified before sweeping, always restored afterward.
    if cfg.clean_bass
        && let Some(d) = denon.filter(|_| physical.is_some())
    {
        let opts = RawBypassOptions { force_direct_sound_mode: false, disable_dirac_telnet: false };
        let mut raw_logs = Vec::new();
        let raw = avr_raw::prepare(d, opts, |line| raw_logs.push(line))
            .await
            .map_err(SessionError::Denon)?;
        for line in raw_logs {
            log.log(recorder, "avr_raw_prepare", json!({"line": line}));
        }
        log.log(
            recorder,
            "bass_management_off",
            json!({
                "saved": raw.bass,
                "ps_disabled": raw.ps_restores.iter().map(|(orig, _)| orig).collect::<Vec<_>>(),
                "distances_zeroed": raw.distances.is_some(),
            }),
        );
        *saved_raw = Some(raw);
    }

    // Levels.
    let target_mv = match physical {
        Some(_) => Some(avrcal_denon::mv_from_db(cfg.level_db).ok_or_else(|| SessionError::Refused("no MV for level".into()))?),
        None => None,
    };
    if let Some(d) = denon.filter(|_| physical.is_some()) {
        d.set_master_volume_verified("00").await.map_err(denon_err)?;
    }
    c.set_speaker_gain(Gain { gain: limits.min_value }).await?;
    if let (Some(d), Some(mv)) = (denon.filter(|_| physical.is_some()), &target_mv) {
        d.set_master_volume_verified(mv).await.map_err(denon_err)?;
        log.log(recorder, "physical_volume_before_measurement", json!({"mv": mv}));
    }

    // 4. Measurement mode.
    let mut test_mode = mode.clone();
    test_mode.measure_enabled = true;
    if cfg.bypass_dirac {
        test_mode.filtering_enabled = false;
        test_mode.gain_enabled = false;
        test_mode.delay_enabled = false;
    }
    c.set_operation_mode(test_mode).await?;
    if !c.get_operation_mode(Void {}).await?.measure_enabled {
        return Err(SessionError::Failed("the receiver did not enter measurement mode".into()));
    }
    log.log(recorder, "measurement_mode_entered", json!({}));
    if let Some(tx) = notify_tx.as_ref() {
        let _ = tx.send(ClientNotificationInfo { changes: vec![ClientChangeType::MeasurementModeEntered as i32] });
        wait_checked(Duration::from_millis(500), recorder, cancel).await?;
    }

    // Per-speaker stimulus gains (saved first, so a partial write is restored).
    if !cfg.stimulus_gains.is_empty() {
        let limits = c.get_stimuli_gain_info(Void {}).await?;
        for &(i, g) in &cfg.stimulus_gains {
            if g < limits.min_value || g > limits.max_value {
                return Err(SessionError::Refused(format!(
                    "stimulus gain {g} dB for speaker {i} outside the receiver's {}..{} dB",
                    limits.min_value, limits.max_value
                )));
            }
        }
        for &(i, _) in &cfg.stimulus_gains {
            saved_stimuli.push(read_stimulus_gain(&c, i).await?);
        }
        let wanted: Vec<StimuliGain> = cfg.stimulus_gains.iter().map(|&(index, gain)| StimuliGain { index, gain }).collect();
        set_stimulus_gains(&c, &wanted).await?;
        log.log(recorder, "stimulus_gain_set", json!({"gains": cfg.stimulus_gains, "saved": saved_stimuli.iter().map(|g| (g.index, g.gain)).collect::<Vec<_>>()}));
    }

    // 5. Fast pink-noise level probe path (Center/FL + optional SW1, ~2 s each).
    if let Some(probe_dur) = cfg.pink_probe_duration {
        let spk_names = outcome
            .snapshot
            .as_ref()
            .map(|s| s.speakers.clone())
            .unwrap_or_default();
        if spk_names.is_empty() {
            return Err(SessionError::Failed("receiver reported no speakers for pink-noise probe".into()));
        }
        let is_sub_name = |name: &str| {
            let lower = name.to_ascii_lowercase();
            lower.contains("sub") || lower == "lfe" || lower.starts_with("sw")
        };
        let main_idx = spk_names
            .iter()
            .position(|n| n.eq_ignore_ascii_case("Center"))
            .or_else(|| spk_names.iter().position(|n| !is_sub_name(n)))
            .unwrap_or(0);
        let sub_idx = spk_names
            .iter()
            .enumerate()
            .find(|(i, n)| *i != main_idx && is_sub_name(n))
            .map(|(i, _)| i);
        let mut targets: Vec<(usize, bool)> = vec![(main_idx, is_sub_name(&spk_names[main_idx]))];
        if let Some(si) = sub_idx {
            targets.push((si, true));
        }

        c.set_speaker_gain(Gain { gain: cfg.level_db }).await?;
        tokio::time::sleep(Duration::from_millis(250)).await;
        let applied = c.get_speaker_gain(Void {}).await?.gain;
        if (applied - cfg.level_db).abs() > 0.01 {
            return Err(SessionError::Failed(format!(
                "output level read back {applied} dB, wanted {} dB; playback not started",
                cfg.level_db
            )));
        }
        wait_checked(cfg.pre_roll.min(Duration::from_millis(500)), recorder, cancel).await?;
        if let (Some(d), Some(mv)) = (denon.filter(|_| physical.is_some()), &target_mv) {
            d.set_master_volume_verified(mv).await.map_err(denon_err)?;
            log.log(recorder, "physical_volume_verified", json!({"mv": mv}));
        }

        for (slot_i, &(spk_idx, is_sub)) in targets.iter().enumerate() {
            let spk_name = spk_names[spk_idx].clone();
            // Prepare pink noise for this single speaker (retry briefly if previous stream is still releasing).
            let mut prep_err = None;
            for attempt in 0..4 {
                match c
                    .prepare_stimuli(StimuliPrepare {
                        stimulus: Some(Stimulus {
                            r#type: StimuliType::PinkNoiseStimulus as i32,
                            variant: 0,
                            supports_override: false,
                            info: None,
                        }),
                        speaker_idxs: vec![spk_idx as i32],
                        stream_recording: false,
                        speaker_offsets: Vec::new(),
                        loop_mode: false,
                    })
                    .await
                {
                    Ok(_) => {
                        prep_err = None;
                        break;
                    }
                    Err(e) if attempt < 3 && !e.is_unsupported() => {
                        prep_err = Some(e);
                        wait_checked(Duration::from_millis(400), recorder, cancel).await?;
                    }
                    Err(e) => {
                        prep_err = Some(e);
                        break;
                    }
                }
            }
            if let Some(e) = prep_err {
                return Err(SessionError::Dirac(e));
            }

            let start_frame = recorder.frames();
            log.log(recorder, "pink_probe_started", json!({"speaker_index": spk_idx, "speaker": spk_name}));
            let mut streaming = c.clone().with_stream_deadline(Some(probe_dur + Duration::from_secs(5)));
            let mut stream = streaming.start_stimuli(StimuliStart { start_time: 0 }).await?;
            let until = tokio::time::Instant::now() + probe_dur;
            loop {
                tokio::select! {
                    item = stream.next() => {
                        match item {
                            Some(Ok(p)) => {
                                outcome.final_progress = p.progress;
                                recorder.check().map_err(|e| SessionError::Capture(e.to_string()))?;
                            }
                            Some(Err(s)) => {
                                return Err(SessionError::Dirac(DiracError::from_status("StartStimuli", s)));
                            }
                            None => break,
                        }
                    }
                    _ = tokio::time::sleep_until(until) => break,
                    _ = cancel.changed() => {
                        if *cancel.borrow() { return Err(SessionError::Cancelled); }
                    }
                    _ = tokio::time::sleep(Duration::from_millis(100)) => {
                        recorder.check().map_err(|e| SessionError::Capture(e.to_string()))?;
                    }
                }
            }
            drop(stream);
            let end_frame = recorder.frames();
            log.log(recorder, "pink_probe_finished", json!({"speaker_index": spk_idx, "speaker": spk_name, "start_frame": start_frame, "end_frame": end_frame}));
            outcome.probe_windows.push(ProbeWindow {
                speaker_index: spk_idx,
                speaker_name: spk_name,
                is_sub,
                start_frame,
                end_frame,
            });
            if slot_i + 1 < targets.len() {
                wait_checked(Duration::from_millis(450), recorder, cancel).await?;
            }
        }
        outcome.final_progress = 1.0;
        log.log(recorder, "playback_completed", json!({"mode": "pink_probe"}));
        return Ok(());
    }

    // 5. Stimulus and level (full log sweep).
    c.prepare_stimuli(StimuliPrepare {
        stimulus: Some(Stimulus {
            r#type: cfg.stimulus as i32,
            variant: cfg.sweep_variant,
            supports_override: false,
            info: None,
        }),
        speaker_idxs: cfg.speakers.clone(),
        stream_recording: false,
        speaker_offsets: Vec::new(),
        loop_mode: false,
    })
    .await?;
    c.set_speaker_gain(Gain { gain: cfg.level_db }).await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let applied = c.get_speaker_gain(Void {}).await?.gain;
    if (applied - cfg.level_db).abs() > 0.01 {
        return Err(SessionError::Failed(format!(
            "output level read back {applied} dB, wanted {} dB; playback not started",
            cfg.level_db
        )));
    }

    // 6. Pre-roll, then set and verify the physical level again: entering
    //    measurement mode can change it (DIRAC_PROTOCOL.md §3, step 7).
    wait_checked(cfg.pre_roll, recorder, cancel).await?;
    if let (Some(d), Some(mv)) = (denon.filter(|_| physical.is_some()), &target_mv) {
        d.set_master_volume_verified(mv).await.map_err(denon_err)?;
        log.log(recorder, "physical_volume_verified", json!({"mv": mv}));
    }
    log.log(recorder, "playback_requested", json!({}));
    let mut streaming = c.clone().with_stream_deadline(Some(cfg.stream_deadline));
    let mut stream = streaming.start_stimuli(StimuliStart { start_time: 0 }).await?;
    // Check MV at the first progress message, then about once a second.
    let mut last_mv_check: Option<Instant> = None;
    let deadline = tokio::time::Instant::now() + cfg.stream_deadline;
    loop {
        let next = tokio::select! {
            item = stream.next() => item,
            _ = tokio::time::sleep_until(deadline) => {
                return Err(SessionError::Failed(format!("sweep did not finish within {:?}", cfg.stream_deadline)));
            }
            _ = cancel.changed() => {
                if *cancel.borrow() { return Err(SessionError::Cancelled); }
                continue;
            }
            _ = tokio::time::sleep(Duration::from_millis(100)) => {
                recorder.check().map_err(|e| SessionError::Capture(e.to_string()))?;
                continue;
            }
        };
        let Some(item) = next else { break };
        let progress = item.map_err(|s| SessionError::Dirac(DiracError::from_status("StartStimuli", s)))?;
        recorder.check().map_err(|e| SessionError::Capture(e.to_string()))?;
        outcome.final_progress = progress.progress;
        log.log(recorder, "playback_progress", json!({"progress": progress.progress, "message": progress.message}));
        if let (Some(d), Some(mv)) = (denon.filter(|_| physical.is_some()), &target_mv) {
            if last_mv_check.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
                require_mv(d, mv).await?;
                last_mv_check = Some(Instant::now());
                log.log(recorder, "physical_volume_during_playback", json!({"mv": mv}));
            }
        }
    }
    if outcome.final_progress < 0.999 {
        return Err(SessionError::Failed(format!(
            "the receiver ended the sweep at {:.1}% without completing",
            outcome.final_progress * 100.0
        )));
    }
    log.log(recorder, "playback_completed", json!({}));
    wait_checked(cfg.tail, recorder, cancel).await
}

/// GetStimuliGain, retried: the X3800H occasionally fails it with an
/// internal error ("basic_string::_M_construct null not valid") and answers
/// the next call normally.
async fn read_stimulus_gain(dirac: &DiracClient, i: i32) -> Result<StimuliGain, SessionError> {
    let mut c = dirac.clone();
    let mut last = None;
    for attempt in 0..3 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        match c.get_stimuli_gain(Index { i }).await {
            Ok(g) => return Ok(g),
            Err(e) => last = Some(e),
        }
    }
    Err(last.expect("three attempts").into())
}

/// Set stimulus gains and check each by reading it back.
async fn set_stimulus_gains(dirac: &DiracClient, gains: &[StimuliGain]) -> Result<(), SessionError> {
    let mut c = dirac.clone();
    for g in gains {
        c.set_stimuli_gain(g.clone()).await?;
        let back = read_stimulus_gain(&c, g.index).await?;
        if (back.gain - g.gain).abs() > 0.01 {
            return Err(SessionError::Failed(format!(
                "stimulus gain for speaker {} is {} dB after setting {} dB",
                g.index, back.gain, g.gain
            )));
        }
    }
    Ok(())
}

async fn require_mv(d: &Denon, expected: &str) -> Result<(), SessionError> {
    let actual = d.master_volume().await.map_err(denon_err)?;
    if actual != expected {
        return Err(SessionError::Failed(format!(
            "physical master volume changed to MV{actual} (expected MV{expected}); capture invalid"
        )));
    }
    Ok(())
}

/// Restore mode first and wait for its read-back; only then the Dirac gain
/// (retried: it is applied after the receiver leaves measurement mode); then
/// the physical volume. Mirrors `restore_receiver` in audyssy/session.py.
async fn restore(
    dirac: &DiracClient,
    denon: Option<&Denon>,
    mode: &OperationMode,
    gain: &Gain,
    mv: Option<&str>,
    recorder: &Recorder,
    log: &mut EventLog,
) -> Result<(), SessionError> {
    let mut c = dirac.clone();
    c.set_operation_mode(mode.clone()).await?;
    let mut ok = false;
    for _ in 0..12 {
        tokio::time::sleep(Duration::from_millis(250)).await;
        if c.get_operation_mode(Void {}).await? == *mode {
            ok = true;
            break;
        }
    }
    if !ok {
        return Err(SessionError::Failed("operation mode did not read back as restored; volume left low".into()));
    }
    let mut gain_ok = false;
    for _ in 0..8 {
        c.set_speaker_gain(gain.clone()).await?;
        tokio::time::sleep(Duration::from_millis(500)).await;
        if (c.get_speaker_gain(Void {}).await?.gain - gain.gain).abs() < 0.01 {
            gain_ok = true;
            break;
        }
    }
    if !gain_ok {
        return Err(SessionError::Failed("Dirac speaker gain did not read back as restored; check the receiver".into()));
    }
    if let (Some(d), Some(mv)) = (denon, mv) {
        d.set_master_volume_verified(mv).await.map_err(denon_err)?;
    }
    log.log(recorder, "receiver_restored", json!({"mode": mode_str(mode), "gain_db": gain.gain, "mv": mv}));
    Ok(())
}
