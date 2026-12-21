//! Post-EQ verification measurement source via CoreELEC / Kodi.
//!
//! Plays a lossless 48 kHz 24-bit `WAVEFORMATEXTENSIBLE` multichannel log-sweep
//! WAV through CoreELEC's Kodi JSON-RPC HTTP API (`Player.Open`) served from an
//! embedded HTTP/1.1 server, while recording on the PC's USB microphone.
//!
//! Unlike [`crate::receiver_sweep`], this source **never modifies** any setting
//! on the AVR — active Audyssey or Dirac filters, crossovers, trims, speaker
//! presets, and master volume remain completely untouched so the measured
//! impulse responses reflect the real post-EQ system in the room.

pub mod discovery;
pub mod kodi;
pub mod layout;
pub mod truehd;
pub mod wav;

use crate::avr_raw::{self, RawBypassOptions};
use crate::{Cancel, ChannelStatus, Event, PositionReport, Source, SourceError};
use avrcal_capture::{CaptureConfig, Recorder, Recording};
use avrcal_denon::{Denon, mv_from_db};
use avrcal_measurement::MeasurementSet;
use avrcal_measurement_dsp::{AnalysisConfig, AnalysisReport, CaptureInput, Speaker, analyze, write_analysis};
use crate::receiver_sweep::capture_folder::{CaptureMeta, build_measurement_set, capture_input, write_capture_folder};
use crate::receiver_sweep::level;
use crate::receiver_sweep::session::{EventLog, Outcome, Snapshot, SweepInfo as SessionSweepInfo};
use crate::receiver_sweep::set::channel_code;
use crate::receiver_sweep::{LevelStep, MAX_LEVEL_DB, check_level};
use kodi::{KodiClient, KodiConfig, WavServer};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use wav::{Layout, SweepPlan, build_level_probe_wav, build_sweep_wav_with_gains, check_levels, default_sweep_info};

/// Why the CoreELEC sweep is being taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoreelecMode {
    /// Raw room measurement: automatically bypasses AVR EQ, bass management,
    /// and channel trims before sweeping and restores them afterward.
    Raw,
    /// Post-EQ verification: measures the active calibration exactly as played
    /// and never alters any setting on the AVR.
    #[default]
    PostEq,
}

/// What [`CoreelecSweep`] measures with.
#[derive(Debug, Clone)]
pub struct CoreelecSweepConfig {
    pub mode: CoreelecMode,
    pub kodi: KodiConfig,
    pub layout: Layout,
    /// Digital level of main channels in the generated WAV (dBFS, e.g. -12.0).
    pub sweep_level_dbfs: f64,
    /// Extra digital attenuation on the LFE channel (dB, e.g. -10.0).
    pub lfe_offset_db: f64,
    /// AVR IP: required for [`CoreelecMode::Raw`] (bass/EQ bypass & restore),
    /// optional read-only metadata snapshot for [`CoreelecMode::PostEq`].
    pub receiver_host: Option<IpAddr>,
    pub capture: CaptureConfig,
    /// UMIK-1 calibration file, applied when building the set.
    pub calibration: Option<PathBuf>,
    /// Calibration filter length in samples (default 8192).
    pub cal_taps: usize,
    /// Capture folders are written to `work_dir/pos{N}`.
    pub work_dir: PathBuf,
    /// Optional directory containing pre-encoded Dolby TrueHD Atmos single-speaker
    /// `.mlp`/`.thd` clips (`silence.mlp`, `FL.mlp`, ..., `TFL.mlp`, `FWL.mlp`, ...).
    /// When set together with `atmos_speakers`, IMPULSE dynamically splices a
    /// lossless TrueHD Atmos `.mka` stream matching the exact AVR speaker layout.
    pub atmos_clip_dir: Option<PathBuf>,
    /// Explicit speaker codes in sweep emission order for TrueHD Atmos playback
    /// (e.g. `["FL","C","FR","SRA","SBR","SBL","SLA","TFL","TFR","TRL","TRR","SW1"]`).
    pub atmos_speakers: Option<Vec<String>>,
}

/// Session timing knobs (defaults tuned for real CoreELEC + HDMI; shortened in tests).
#[derive(Debug, Clone)]
pub struct PlaybackTimings {
    pub pre_roll: Duration,
    pub tail: Duration,
    pub start_timeout: Duration,
    pub poll_interval: Duration,
    pub extra_deadline: Duration,
}

impl Default for PlaybackTimings {
    fn default() -> Self {
        Self {
            pre_roll: Duration::from_millis(500),
            tail: Duration::from_millis(1200),
            start_timeout: Duration::from_secs(12),
            poll_interval: Duration::from_millis(250),
            extra_deadline: Duration::from_secs(25),
        }
    }
}

/// Analysis config for CoreELEC captures: widens the first-impulse search
/// window to tolerate Kodi buffering + HDMI handshake jitter while staying
/// strictly under one slot stride (6.0 s).
pub fn analysis_config() -> AnalysisConfig {
    let mut cfg = AnalysisConfig::default();
    cfg.drift.first_search_seconds = 5.5;
    cfg.timing.first_search_seconds = (-0.5, 5.5);
    cfg
}

/// Read-only snapshot of AVR state (preset, EQ mode, master volume) via Denon
/// telnet queries. Sends ONLY `?` query commands and never changes AVR state.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ReceiverReadOnlyMeta {
    pub host: String,
    pub preset: Option<String>,
    pub dirac: Option<String>,
    pub multeq: Option<String>,
    pub dyneq: Option<String>,
    pub master_volume_db: Option<f64>,
    pub master_volume_raw: Option<String>,
}

pub async fn query_receiver_readonly(host: IpAddr) -> ReceiverReadOnlyMeta {
    let mut meta = ReceiverReadOnlyMeta { host: host.to_string(), ..Default::default() };
    let mut d = Denon::new(host.to_string());
    d.quiet = Duration::from_millis(250);
    d.max_wait = Duration::from_secs(1);

    if let Ok(mv) = d.master_volume().await {
        meta.master_volume_db = avrcal_denon::db_from_mv(&mv);
        meta.master_volume_raw = Some(mv);
    }
    if let Ok(line) = d.query_line("SPPR ?", "SPPR").await {
        meta.preset = Some(line);
    }
    if let Ok(line) = d.query_line("PSDIRAC ?", "PSDIRAC").await {
        meta.dirac = Some(line);
    }
    if let Ok(line) = d.query_line("PSMULTEQ: ?", "PSMULTEQ:").await {
        meta.multeq = Some(line);
    }
    if let Ok(line) = d.query_line("PSDYNEQ ?", "PSDYNEQ").await {
        meta.dyneq = Some(line);
    }
    meta
}

/// Run one CoreELEC sweep playback against an already-running `Recorder`.
/// Split out so tests can drive the full Kodi + HTTP WAV server + recorder
/// pipeline with a synthetic microphone backend.
pub async fn run_playback(
    kodi: &KodiClient,
    plan: &SweepPlan,
    recorder: &Recorder,
    timings: &PlaybackTimings,
    rx_meta: Option<&ReceiverReadOnlyMeta>,
    on_event: &mut (dyn FnMut(Event) + Send),
    mut cancel: Cancel,
) -> (Outcome, EventLog) {
    let mut log = EventLog::new();
    let snapshot = build_snapshot(kodi, plan, rx_meta);

    log.push(
        "stimulus_gain_set",
        recorder.frames(),
        json!({ "gains": plan.stimulus_gains_db }),
    );
    if let Some(m) = rx_meta {
        log.push("receiver_readonly_meta", recorder.frames(), serde_json::to_value(m).unwrap_or(Value::Null));
    }

    let wav_arc = Arc::new(plan.wav_bytes.clone());
    let (server, url, mut wav_started_rx) = match WavServer::start_media(
        kodi.host(),
        kodi.port(),
        wav_arc,
        &plan.media_filename,
        &plan.content_type,
    )
    .await
    {
        Ok(s) => s,
        Err(e) => {
            return (
                Outcome {
                    status: "failed".into(),
                    error: Some(format!("local HTTP WAV server failed: {e}")),
                    receiver_restored: None,
                    restoration_error: None,
                    snapshot: Some(snapshot),
                    final_progress: 0.0,
                    probe_windows: Vec::new(),
                },
                log,
            );
        }
    };

    on_event(Event::Log { line: format!("serving sweep at {url}") });

    // Pre-roll so noise floor before playback is clean.
    if let Err(err_status) = wait_with_levels(timings.pre_roll, recorder, on_event, &mut cancel).await {
        server.stop().await;
        return (
            Outcome {
                status: err_status.0,
                error: err_status.1,
                receiver_restored: None,
                restoration_error: None,
                snapshot: Some(snapshot),
                final_progress: 0.0,
                probe_windows: Vec::new(),
            },
            log,
        );
    }

    let open_frame = recorder.frames();
    log.push("kodi_player_open", open_frame, json!({ "url": url }));
    if let Err(e) = kodi.open_url(&url).await {
        server.stop().await;
        return (
            Outcome {
                status: "failed".into(),
                error: Some(format!("Kodi Player.Open: {e}")),
                receiver_restored: None,
                restoration_error: None,
                snapshot: Some(snapshot),
                final_progress: 0.0,
                probe_windows: Vec::new(),
            },
            log,
        );
    }

    let start_instant = Instant::now();
    let deadline = start_instant + Duration::from_secs_f64(plan.duration_seconds()) + timings.extra_deadline;
    let mut playback_logged = false;
    let mut playback_t0: Option<Instant> = None;
    let mut saw_player = false;
    let mut active_player_id: Option<i64> = None;
    let mut last_slot: Option<usize> = None;
    let mut last_progress_frac = 0.0f32;
    let mut last_player_time = 0.0f64;

    let mut level_tick = tokio::time::interval(Duration::from_millis(100));
    let mut poll_tick = tokio::time::interval(timings.poll_interval);

    let loop_result: Result<(), (String, Option<String>)> = loop {
        if let Err(e) = recorder.check() {
            stop_kodi_best_effort(kodi, active_player_id).await;
            break Err(("failed".into(), Some(format!("microphone: {e}"))));
        }
        if *cancel.borrow() {
            stop_kodi_best_effort(kodi, active_player_id).await;
            break Err(("cancelled".into(), None));
        }
        if Instant::now() > deadline {
            stop_kodi_best_effort(kodi, active_player_id).await;
            break Err(("failed".into(), Some("timed out waiting for CoreELEC playback to finish".into())));
        }

        // Log `playback_requested` as soon as Kodi starts reading `/sweep.wav`.
        if !playback_logged && *wav_started_rx.borrow() {
            let f = recorder.frames();
            log.push("http_get_started", f, json!({}));
            log.push(
                "playback_requested",
                f + plan.lead_silence_frames as u64,
                json!({ "lead_silence_frames": plan.lead_silence_frames }),
            );
            playback_logged = true;
            playback_t0 = Some(Instant::now());
        }

        tokio::select! {
            _ = wav_started_rx.changed(), if !playback_logged => {
                if *wav_started_rx.borrow() {
                    let f = recorder.frames();
                    log.push("http_get_started", f, json!({}));
                    log.push(
                        "playback_requested",
                        f + plan.lead_silence_frames as u64,
                        json!({ "lead_silence_frames": plan.lead_silence_frames }),
                    );
                    playback_logged = true;
                    playback_t0 = Some(Instant::now());
                }
            }
            _ = level_tick.tick() => {
                on_event(Event::Level { peak_dbfs: recorder.peak_dbfs() });
            }
            _ = poll_tick.tick() => {
                match kodi.active_players().await {
                    Ok(players) => {
                        if let Some(&pid) = players.first() {
                            if !saw_player {
                                saw_player = true;
                                active_player_id = Some(pid);
                                on_event(Event::Log { line: format!("CoreELEC player {pid} started") });
                                if !playback_logged {
                                    let f = open_frame;
                                    log.push(
                                        "playback_requested",
                                        f + plan.lead_silence_frames as u64,
                                        json!({ "lead_silence_frames": plan.lead_silence_frames, "fallback": "open_frame" }),
                                    );
                                    playback_logged = true;
                                    playback_t0 = Some(Instant::now());
                                }
                            }
                            if let Ok(prog) = kodi.player_progress(pid).await {
                                last_player_time = prog.time_seconds;
                                let dur = if prog.total_seconds > 0.0 { prog.total_seconds } else { plan.duration_seconds() };
                                if dur > 0.0 {
                                    last_progress_frac = (prog.time_seconds / dur).clamp(0.0, 1.0) as f32;
                                }
                                let t = if prog.time_seconds > 0.0 {
                                    prog.time_seconds
                                } else {
                                    playback_t0.map(|t0| t0.elapsed().as_secs_f64()).unwrap_or(0.0)
                                };
                                if let Some((idx, name)) = plan.slot_at_seconds(t)
                                    && last_slot != Some(idx)
                                {
                                    last_slot = Some(idx);
                                    let ch = channel_code(name).unwrap_or_else(|| name.to_string());
                                    on_event(Event::Progress { channel: ch, step: idx + 1 });
                                }
                            }
                        } else if saw_player {
                            // Player finished.
                            last_progress_frac = 1.0;
                            log.push(
                                "playback_finished",
                                recorder.frames(),
                                json!({ "last_player_time_s": last_player_time }),
                            );
                            break Ok(());
                        } else if start_instant.elapsed() > timings.start_timeout {
                            break Err((
                                "failed".into(),
                                Some(format!(
                                    "CoreELEC did not start playing within {} s (check that CoreELEC can reach {url})",
                                    timings.start_timeout.as_secs()
                                )),
                            ));
                        }
                    }
                    Err(e) => {
                        log.push("kodi_poll_warn", recorder.frames(), json!({ "error": e.to_string() }));
                    }
                }
            }
            _ = crate::cancelled(&mut cancel) => {
                stop_kodi_best_effort(kodi, active_player_id).await;
                break Err(("cancelled".into(), None));
            }
        }
    };

    if let Err((status, error)) = loop_result {
        server.stop().await;
        return (
            Outcome {
                status,
                error,
                receiver_restored: None,
                restoration_error: None,
                snapshot: Some(snapshot),
                final_progress: last_progress_frac,
                probe_windows: Vec::new(),
            },
            log,
        );
    }

    // Record room decay tail after playback finishes.
    if let Err((status, error)) = wait_with_levels(timings.tail, recorder, on_event, &mut cancel).await {
        server.stop().await;
        return (
            Outcome {
                status,
                error,
                receiver_restored: None,
                restoration_error: None,
                snapshot: Some(snapshot),
                final_progress: last_progress_frac,
                probe_windows: Vec::new(),
            },
            log,
        );
    }

    server.stop().await;
    (
        Outcome {
            status: "captured".into(),
            error: None,
            receiver_restored: None,
            restoration_error: None,
            snapshot: Some(snapshot),
            final_progress: 1.0,
            probe_windows: Vec::new(),
        },
        log,
    )
}

async fn stop_kodi_best_effort(kodi: &KodiClient, known_pid: Option<i64>) {
    if let Some(pid) = known_pid {
        let _ = kodi.stop(pid).await;
        return;
    }
    if let Ok(ids) = kodi.active_players().await {
        for pid in ids {
            let _ = kodi.stop(pid).await;
        }
    }
}

async fn wait_with_levels(
    d: Duration,
    recorder: &Recorder,
    on_event: &mut (dyn FnMut(Event) + Send),
    cancel: &mut Cancel,
) -> Result<(), (String, Option<String>)> {
    let until = tokio::time::Instant::now() + d;
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    loop {
        if let Err(e) = recorder.check() {
            return Err(("failed".into(), Some(format!("microphone: {e}"))));
        }
        if *cancel.borrow() {
            return Err(("cancelled".into(), None));
        }
        if tokio::time::Instant::now() >= until {
            return Ok(());
        }
        tokio::select! {
            _ = tokio::time::sleep_until(until) => return Ok(()),
            _ = tick.tick() => on_event(Event::Level { peak_dbfs: recorder.peak_dbfs() }),
            _ = crate::cancelled(cancel) => return Err(("cancelled".into(), None)),
        }
    }
}

fn build_snapshot(kodi: &KodiClient, plan: &SweepPlan, rx_meta: Option<&ReceiverReadOnlyMeta>) -> Snapshot {
    let mode = match rx_meta {
        Some(m) => format!(
            "post-eq preset={} dirac={} multeq={} dyneq={}",
            m.preset.as_deref().unwrap_or("?"),
            m.dirac.as_deref().unwrap_or("?"),
            m.multeq.as_deref().unwrap_or("?"),
            m.dyneq.as_deref().unwrap_or("?"),
        ),
        None => "post-eq (CoreELEC HDMI PCM)".into(),
    };
    Snapshot {
        device: format!("CoreELEC ({}:{})", kodi.host(), kodi.port()),
        manufacturer: "CoreELEC/Kodi".into(),
        num_speakers: plan.speakers.len() as i32,
        speakers: plan.speakers.clone(),
        mode,
        speaker_gain_db: rx_meta.and_then(|m| m.master_volume_db).unwrap_or(0.0),
        gain_limits: (-80.0, 18.0, 0.5),
        physical_mv: rx_meta.and_then(|m| m.master_volume_raw.clone()),
        sweep: SessionSweepInfo {
            variant: 0,
            samplerate: plan.sweep.samplerate as f32,
            start_freq: plan.sweep.start_freq as f32,
            end_freq: plan.sweep.end_freq as f32,
            length: plan.sweep.length as i32,
            silence: plan.sweep.silence as i32,
            num_periods: 1,
        },
    }
}

/// Save the capture folder, analyse it with CoreELEC's widened search window,
/// and return the `PositionReport` + optional `AnalysisReport`.
pub fn finish_position(
    position: u32,
    folder: &Path,
    meta: &CaptureMeta,
    outcome: &Outcome,
    log: &EventLog,
    recording: &Recording,
) -> (PositionReport, Option<AnalysisReport>) {
    let mut report = PositionReport {
        position,
        channels: Vec::new(),
        warnings: recording.summary.errors.clone(),
        failed: None,
        receiver_restored: outcome.receiver_restored,
        peak_dbfs: Some(recording.summary.peak_dbfs),
    };
    if let Some(e) = &outcome.restoration_error {
        report.warnings.push(format!("restore: {e}"));
    }
    if let Err(e) = write_capture_folder(folder, meta, outcome, log, recording) {
        report.failed = Some(format!("saving the capture to {} failed: {e}", folder.display()));
        return (report, None);
    }
    match capture_input(outcome, log, recording).and_then(|input| analyse_coreelec_into(folder, &input)) {
        Ok(a) => {
            report.channels = a
                .report
                .impulse_responses
                .iter()
                .filter_map(|ir| channel_code(&ir.name))
                .map(|id| ChannelStatus { id, measured: true, note: None })
                .collect();
            (report, Some(a.report))
        }
        Err(e) => {
            report.failed = Some(match (&outcome.error, outcome.status.as_str()) {
                (Some(err), status) => format!("{status}: {err}"),
                (None, "captured") => e,
                (None, status) => status.to_string(),
            });
            (report, None)
        }
    }
}

fn analyse_coreelec_into(folder: &Path, input: &CaptureInput) -> Result<avrcal_measurement_dsp::CaptureAnalysis, String> {
    match analyze(input, &analysis_config()) {
        Ok(result) => {
            let _ = write_analysis(folder, &result).map_err(|e| format!("writing analysis: {e}"))?;
            Ok(result)
        }
        Err(e) => {
            let _ = std::fs::write(
                folder.join("analysis-error.json"),
                serde_json::to_string_pretty(&json!({"error": e.to_string()})).unwrap(),
            );
            Err(e.to_string())
        }
    }
}

/// CoreELEC / Kodi multichannel sweep recorded with a USB mic, as a [`Source`].
pub struct CoreelecSweep {
    cfg: CoreelecSweepConfig,
    reports: BTreeMap<u32, AnalysisReport>,
    rx_meta: Option<ReceiverReadOnlyMeta>,
    /// Target AVR master volume chosen by the auto level check (`None` = leave AVR MV untouched).
    level_db: Option<f64>,
    /// Per-speaker digital trims `(speaker_index, dB)` chosen by the auto level check (LPCM WAV).
    stimulus_gains: Vec<(i32, f64)>,
    /// Raw AVR state held across level check and all positions in [`CoreelecMode::Raw`],
    /// restored once on [`Self::restore_raw`] / [`Source::close`].
    saved_raw: Option<avr_raw::RawAvrSaved>,
}

struct CoreelecSweepRun {
    outcome: Outcome,
    log: EventLog,
    recording: Recording,
    meta: CaptureMeta,
}

impl CoreelecSweep {
    pub fn new(cfg: CoreelecSweepConfig) -> Result<Self, String> {
        check_levels(cfg.sweep_level_dbfs, cfg.lfe_offset_db)?;
        if cfg.kodi.host.trim().is_empty() {
            return Err("CoreELEC host is empty".into());
        }
        if cfg.kodi.port == 0 {
            return Err("CoreELEC port must be non-zero".into());
        }
        if cfg.mode == CoreelecMode::Raw && cfg.receiver_host.is_none() {
            return Err("raw CoreELEC measurement requires a receiver IP to bypass and restore bass management and EQ".into());
        }
        Ok(Self {
            cfg,
            reports: BTreeMap::new(),
            rx_meta: None,
            level_db: None,
            stimulus_gains: Vec::new(),
            saved_raw: None,
        })
    }

    /// Take any held raw AVR state so a caller can run [`avr_raw::restore`] in the background.
    pub fn take_raw_restore(&mut self) -> Option<(IpAddr, avr_raw::RawAvrSaved)> {
        let ip = self.cfg.receiver_host?;
        self.saved_raw.take().map(|saved| (ip, saved))
    }

    /// Restore any raw AVR state held across the session (Raw mode only).
    pub async fn restore_raw(&mut self) -> Result<(), SourceError> {
        if let Some((ip, saved)) = self.take_raw_restore() {
            let denon = Denon::new(ip.to_string());
            avr_raw::restore(&denon, &saved).await.map_err(failed)?;
        }
        Ok(())
    }

    /// True when a network AVR IP is configured so auto level check can adjust `MV`.
    pub fn has_receiver(&self) -> bool {
        self.cfg.receiver_host.is_some()
    }

    /// True when this session uses pre-encoded TrueHD Atmos clips instead of generated LPCM WAV.
    pub fn is_atmos(&self) -> bool {
        self.cfg.atmos_clip_dir.is_some() && self.cfg.atmos_speakers.as_ref().is_some_and(|s| !s.is_empty())
    }

    /// Capture folder of a position.
    pub fn capture_folder(&self, position: u32) -> PathBuf {
        self.cfg.work_dir.join(format!("pos{position}"))
    }

    /// Channels that will be measured for the configured layout (or Atmos speaker list).
    pub fn channels(&self) -> Vec<String> {
        if let Some(spks) = &self.cfg.atmos_speakers
            && !spks.is_empty()
            && self.cfg.atmos_clip_dir.is_some()
        {
            return spks.clone();
        }
        self.cfg.layout.channel_codes()
    }

    /// Apply the volume and per-speaker trims chosen by the auto level check.
    pub fn set_level(&mut self, level_db: f64, gains: Vec<(i32, f64)>) -> Result<(), SourceError> {
        check_level(level_db).map_err(failed)?;
        if let Some((i, g)) = gains.iter().find(|(_, g)| !(level::MIN_STIMULUS_GAIN_DB..=0.0).contains(g)) {
            return Err(failed(format!(
                "stimulus gain {g} dB for speaker {i}: must be {}..0 dB",
                level::MIN_STIMULUS_GAIN_DB
            )));
        }
        self.level_db = Some(level_db);
        self.stimulus_gains = if self.is_atmos() { Vec::new() } else { gains };
        Ok(())
    }

    /// Measure positions at whatever volume the AVR is currently set to (no `MV` override).
    pub fn use_current_volume(&mut self) {
        self.level_db = None;
        self.stimulus_gains.clear();
    }

    /// Run a fast 1- or 2-channel level-check probe (Center if present else Front Left,
    /// plus Subwoofer if present) at `level_db` with `gains`, restoring the receiver's
    /// volume (and bass/EQ in Raw mode) afterward, then compute the measurement MV and
    /// any subwoofer digital trim in a single pass.
    pub async fn level_step(
        &mut self,
        step: u32,
        level_db: f64,
        gains: &[(i32, f64)],
        on_event: &mut (dyn FnMut(Event) + Send),
        cancel: Cancel,
    ) -> Result<LevelStep, SourceError> {
        check_level(level_db).map_err(failed)?;
        let is_atmos = self.is_atmos();
        let effective_gains: &[(i32, f64)] = if is_atmos { &[] } else { gains };

        let (probe_plan, real_indices) = if let (Some(clip_dir), Some(spks)) = (&self.cfg.atmos_clip_dir, &self.cfg.atmos_speakers)
            && !spks.is_empty()
        {
            on_event(Event::Log {
                line: format!("building fast TrueHD Atmos level probe from {}", clip_dir.display()),
            });
            truehd::build_atmos_level_probe_plan(clip_dir, spks).map_err(failed)?
        } else {
            build_level_probe_wav(
                self.cfg.layout,
                self.cfg.sweep_level_dbfs,
                self.cfg.lfe_offset_db,
                effective_gains,
            )
            .map_err(failed)?
        };

        let slot_names = probe_plan.slot_names.clone();
        let sub_probe_slot = probe_plan
            .speakers
            .iter()
            .position(|name| name.starts_with("Subwoofer") || name == "LFE");
        let num_probe_slots = probe_plan.speakers.len();

        let CoreelecSweepRun { outcome, log, recording, meta } =
            self.run_sweep_with_plan(probe_plan, Some(level_db), on_event, cancel).await?;

        let folder = self.cfg.work_dir.join(format!("level{step}"));
        let _ = write_capture_folder(&folder, &meta, &outcome, &log, &recording);
        let mut result = LevelStep {
            level_db,
            stimulus_gains: effective_gains.to_vec(),
            slot_names,
            slot_peaks: Vec::new(),
            plan: None,
            receiver_restored: outcome.receiver_restored,
            failed: None,
            capture: folder.display().to_string(),
        };
        let input = match capture_input(&outcome, &log, &recording) {
            Ok(i) => i,
            Err(e) => {
                result.failed = Some(outcome.error.clone().unwrap_or(e));
                return Ok(result);
            }
        };
        match avrcal_measurement_dsp::slot_peaks(
            &input.samples,
            input.sample_rate,
            input.trigger_frame as f64,
            &input.sweep,
            num_probe_slots,
            &analysis_config().drift,
        ) {
            Ok(p) => {
                result.plan = Some(level::plan_probe_level(
                    level_db,
                    effective_gains,
                    &p,
                    &real_indices,
                    sub_probe_slot,
                    MAX_LEVEL_DB,
                    !is_atmos,
                ));
                result.slot_peaks = p;
            }
            Err(e) => result.failed = Some(e.to_string()),
        }
        Ok(result)
    }

    async fn run_sweep(
        &mut self,
        level_override: Option<f64>,
        gains: &[(i32, f64)],
        on_event: &mut (dyn FnMut(Event) + Send),
        cancel: Cancel,
    ) -> Result<CoreelecSweepRun, SourceError> {
        let plan = if let (Some(clip_dir), Some(spks)) = (&self.cfg.atmos_clip_dir, &self.cfg.atmos_speakers)
            && !spks.is_empty()
        {
            on_event(Event::Log {
                line: format!("splicing lossless TrueHD Atmos .mka for {} speakers from {}", spks.len(), clip_dir.display()),
            });
            truehd::build_atmos_sweep_plan(clip_dir, spks).map_err(failed)?
        } else {
            build_sweep_wav_with_gains(
                self.cfg.layout,
                default_sweep_info(),
                self.cfg.sweep_level_dbfs,
                self.cfg.lfe_offset_db,
                gains,
            )
            .map_err(failed)?
        };
        self.run_sweep_with_plan(plan, level_override, on_event, cancel).await
    }

    async fn run_sweep_with_plan(
        &mut self,
        plan: SweepPlan,
        level_override: Option<f64>,
        on_event: &mut (dyn FnMut(Event) + Send),
        cancel: Cancel,
    ) -> Result<CoreelecSweepRun, SourceError> {
        if *cancel.borrow() {
            return Err(SourceError::Cancelled);
        }
        let kodi = KodiClient::new(self.cfg.kodi.clone());
        let pong = kodi.ping().await.map_err(|e| failed(format!("CoreELEC unreachable: {e}")))?;
        let app_info = kodi.application_info().await.unwrap_or_else(|_| pong);
        on_event(Event::Log { line: format!("CoreELEC {} ({}:{})", app_info, kodi.host(), kodi.port()) });

        let rx_meta = match self.cfg.receiver_host {
            Some(ip) => {
                let m = query_receiver_readonly(ip).await;
                on_event(Event::Log {
                    line: format!(
                        "AVR (read-only) {}: preset={} dirac={} multeq={} mv={}",
                        ip,
                        m.preset.as_deref().unwrap_or("?"),
                        m.dirac.as_deref().unwrap_or("?"),
                        m.multeq.as_deref().unwrap_or("?"),
                        m.master_volume_db.map(|v| format!("{v:.1} dB")).unwrap_or_else(|| "?".into()),
                    ),
                });
                self.rx_meta = Some(m.clone());
                Some(m)
            }
            None => None,
        };

        let recorder = Recorder::start(&self.cfg.capture).map_err(|e| failed(format!("microphone: {e}")))?;

        // Set AVR master volume if requested (saving original MV to always restore after playback).
        let mv_guard = if let (Some(ip), Some(target_db)) = (self.cfg.receiver_host, level_override) {
            let target_mv = mv_from_db(target_db)
                .ok_or_else(|| failed(format!("invalid AVR volume {target_db} dB (0.5 dB steps, -80..+18 dB)")))?;
            let denon = Denon::new(ip.to_string());
            let saved_mv = denon
                .master_volume()
                .await
                .map_err(|e| failed(format!("AVR {ip}: reading master volume before sweep: {e}")))?;
            on_event(Event::Log { line: format!("AVR {ip}: setting master volume to {target_db:.1} dB (MV{target_mv})") });
            if let Err(e) = denon.set_master_volume_verified(&target_mv).await {
                let _ = denon.set_master_volume_verified(&saved_mv).await;
                return Err(failed(format!("AVR {ip}: setting master volume {target_db:.1} dB: {e}")));
            }
            Some((denon, saved_mv))
        } else {
            None
        };

        // Raw mode: prepare AVR EQ, DSP, bass management, trims & speaker distances ONCE and
        // keep them held across level check + all positions until `restore_raw()` / `close()`.
        if self.cfg.mode == CoreelecMode::Raw && self.saved_raw.is_none() {
            let ip = self.cfg.receiver_host.ok_or_else(|| failed("no receiver IP for raw capture"))?;
            let denon = Denon::new(ip.to_string());
            on_event(Event::Log {
                line: format!("AVR {ip}: preparing raw state (held until session ends)"),
            });
            let opts = RawBypassOptions { force_direct_sound_mode: true, disable_dirac_telnet: true };
            match avr_raw::prepare(&denon, opts, |line| on_event(Event::Log { line })).await {
                Ok(saved) => self.saved_raw = Some(saved),
                Err(e) => {
                    if let Some((d, saved_mv)) = &mv_guard {
                        let _ = d.set_master_volume_verified(saved_mv).await;
                    }
                    return Err(failed(e));
                }
            }
        }

        let (mut outcome, log) = run_playback(
            &kodi,
            &plan,
            &recorder,
            &PlaybackTimings::default(),
            rx_meta.as_ref(),
            on_event,
            cancel,
        )
        .await;
        let recording = recorder.stop();

        let mut restore_errs = Vec::new();
        let mut touched_avr = false;
        if let Some((denon, saved_mv)) = mv_guard {
            touched_avr = true;
            on_event(Event::Log { line: format!("AVR: restoring master volume (MV{saved_mv})") });
            if let Err(e) = denon.set_master_volume_verified(&saved_mv).await {
                restore_errs.push(format!("master volume MV{saved_mv}: {e}"));
            }
        }
        if touched_avr {
            if restore_errs.is_empty() {
                outcome.receiver_restored = Some(true);
            } else {
                outcome.receiver_restored = Some(false);
                outcome.restoration_error = Some(restore_errs.join("; "));
            }
        }

        if outcome.status == "cancelled" {
            return Err(SourceError::Cancelled);
        }

        let mode_label = match self.cfg.mode {
            CoreelecMode::Raw => "raw",
            CoreelecMode::PostEq => "post-EQ",
        };
        let meta = CaptureMeta {
            host: format!("{}:{}", kodi.host(), kodi.port()),
            dirac_address: String::new(),
            name: Some(app_info),
            model: Some(format!("CoreELEC {mode_label} {:?}", self.cfg.layout)),
            level_db: level_override
                .or_else(|| rx_meta.as_ref().and_then(|m| m.master_volume_db))
                .unwrap_or(self.cfg.sweep_level_dbfs),
            tool: concat!("avrcal-sources ", env!("CARGO_PKG_VERSION")).into(),
        };

        Ok(CoreelecSweepRun { outcome, log, recording, meta })
    }

    /// Forget a position (its capture folder stays on disk).
    pub fn remove_position(&mut self, position: u32) {
        self.reports.remove(&position);
    }
}

fn failed(e: impl std::fmt::Display) -> SourceError {
    SourceError::Failed(e.to_string())
}

impl Source for CoreelecSweep {
    async fn measure_position(
        &mut self,
        position: u32,
        on_event: &mut (dyn FnMut(Event) + Send),
        cancel: Cancel,
    ) -> Result<PositionReport, SourceError> {
        let level_db = self.level_db;
        let gains = self.stimulus_gains.clone();
        let CoreelecSweepRun { outcome, log, recording, meta } =
            self.run_sweep(level_db, &gains, on_event, cancel).await?;

        let folder = self.capture_folder(position);
        let (report, analysis) = finish_position(position, &folder, &meta, &outcome, &log, &recording);
        on_event(Event::Log { line: format!("capture at {}", folder.display()) });
        self.reports.remove(&position);
        if let Some(a) = analysis {
            self.reports.insert(position, a);
        }
        Ok(report)
    }

    fn measurement_set(&self) -> Result<MeasurementSet, SourceError> {
        let pairs: Vec<(u32, &AnalysisReport)> = self.reports.iter().map(|(p, r)| (*p, r)).collect();
        let extra = json!({
            "source": match self.cfg.mode {
                CoreelecMode::Raw => "coreelec_raw",
                CoreelecMode::PostEq => "coreelec_post_eq",
            },
            "mode": self.cfg.mode,
            "kodi_host": self.cfg.kodi.host,
            "kodi_port": self.cfg.kodi.port,
            "layout": self.cfg.layout,
            "sweep_level_dbfs": self.cfg.sweep_level_dbfs,
            "lfe_offset_db": self.cfg.lfe_offset_db,
            "receiver_readonly": self.rx_meta,
            "captures": self.reports.keys().map(|p| self.capture_folder(*p).display().to_string()).collect::<Vec<_>>(),
        });
        build_measurement_set(&pairs, self.cfg.calibration.as_deref(), self.cfg.cal_taps, extra).map_err(failed)
    }

    async fn close(mut self) -> Result<(), SourceError> {
        self.restore_raw().await
    }
}

/// Convert speaker names to `Speaker` list (helper for tests/callers).
pub fn speakers_of(plan: &SweepPlan) -> Vec<Speaker> {
    plan.speakers.iter().map(|name| Speaker { name: name.clone() }).collect()
}
