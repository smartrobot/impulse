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

use crate::avr_control::{AvrBackend, AvrBrand};
use crate::avr_raw::{self, RawBypassOptions};
use crate::{Cancel, ChannelStatus, Event, PositionReport, Source, SourceError};
use avrcal_capture::{CaptureConfig, Recorder, Recording};
use avrcal_denon::Denon;
use avrcal_measurement::MeasurementSet;
use avrcal_measurement_dsp::{
    AnalysisConfig, AnalysisReport, CaptureInput, Speaker, analyze, analyze_with_known_drift, write_analysis,
};
use avrcal_minidsp::{
    MiniDspUnitConfig, SavedMiniDspUnit, build_level_check_mute_updates, build_main_pass_mute_updates,
    build_solo_mute_updates, build_solo_plan, build_unmute_measured_updates, normalize_source_channel,
    prepare_units as prepare_minidsp_units, restore_units as restore_minidsp_units,
};
use crate::receiver_sweep::capture_folder::{CaptureMeta, build_measurement_set, capture_input, write_capture_folder};
use crate::receiver_sweep::level;
use crate::receiver_sweep::session::{EventLog, Outcome, Snapshot, SweepInfo as SessionSweepInfo};
use crate::receiver_sweep::set::channel_code;
use crate::receiver_sweep::{LevelStep, MAX_LEVEL_DB, MiniDspLevelAdjustment, check_level};
use kodi::{KodiClient, KodiConfig, WavServer};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use wav::{
    Layout, SweepPlan, build_level_probe_wav, build_single_channel_probe_wav, build_solo_sweep_wav,
    build_sweep_wav_excluding, check_levels, default_sweep_info, pick_reference_channel,
};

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
    /// AVR IP: optional for both [`CoreelecMode::Raw`] (enables automated
    /// EQ/bass bypass & restore on supported brands; omit for manual AVR mode)
    /// and [`CoreelecMode::PostEq`] (read-only metadata snapshot & auto volume).
    pub receiver_host: Option<IpAddr>,
    /// AVR brand family controlling which network automation driver is used.
    pub avr_brand: AvrBrand,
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
    /// Optional 1..N external MiniDSP processors (`minidsp-rs` HTTP API) mapped
    /// into the signal chain (subs, fronts, surrounds, active multi-way, etc.).
    pub minidsp_units: Vec<MiniDspUnitConfig>,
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
            extra_deadline: Duration::from_secs(45),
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

    // Clear any speaker highlight from a prior pass while Kodi opens and buffers.
    on_event(Event::Progress { channel: String::new(), step: 0 });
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
    let mut saw_player = false;
    let mut active_player_id: Option<i64> = None;
    let mut last_slot: Option<usize> = None;
    let mut last_progress_frac = 0.0f32;
    let mut last_player_time = 0.0f64;
    let mut prev_advancing_time = 0.0f64;
    let mut wav_start_estimates: Vec<i64> = Vec::new();
    let sample_rate_f64 = plan.sweep.samplerate.max(1.0);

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
                                }
                            }
                            if let Ok(prog) = kodi.player_progress(pid).await {
                                let poll_frame = recorder.frames();
                                last_player_time = prog.time_seconds;
                                if prog.time_seconds >= 0.5 && prog.time_seconds > prev_advancing_time + 0.05 {
                                    let est = poll_frame as i64 - (prog.time_seconds * sample_rate_f64).round() as i64;
                                    wav_start_estimates.push(est);
                                    prev_advancing_time = prog.time_seconds;
                                }
                                let dur = if prog.total_seconds > 0.0 { prog.total_seconds } else { plan.duration_seconds() };
                                if dur > 0.0 {
                                    last_progress_frac = (prog.time_seconds / dur).clamp(0.0, 1.0) as f32;
                                }
                                // Only animate once Kodi's player clock is advancing (never during startup buffering).
                                if prog.time_seconds > 0.0
                                    && let Some((idx, name)) = plan.slot_at_seconds(prog.time_seconds)
                                    && last_slot != Some(idx)
                                {
                                    last_slot = Some(idx);
                                    let base_name = name.strip_suffix(" repeat").unwrap_or(name);
                                    let ch = channel_code(base_name).unwrap_or_else(|| base_name.to_string());
                                    on_event(Event::Progress { channel: ch, step: idx + 1 });
                                }
                            }
                        } else if saw_player {
                            // Player finished — clear active speaker highlight cleanly.
                            on_event(Event::Progress { channel: String::new(), step: 0 });
                            last_progress_frac = 1.0;
                            let finish_frame = recorder.frames();
                            if !wav_start_estimates.is_empty() {
                                wav_start_estimates.sort_unstable();
                                let med_start = wav_start_estimates[wav_start_estimates.len() / 2];
                                let backoff = ((0.25 * plan.sweep.slot_stride_seconds()).min(1.5) * sample_rate_f64).round() as i64;
                                let calibrated = (med_start + plan.lead_silence_frames as i64 - backoff).max(0) as u64;
                                if let Some(ev) = log.events.iter_mut().find(|e| e.event == "playback_requested")
                                    && calibrated > ev.capture_frame
                                {
                                    let http_trigger = ev.capture_frame;
                                    ev.capture_frame = calibrated;
                                    if let Some(obj) = ev.data.as_object_mut() {
                                        obj.insert("player_clock_calibrated".into(), json!(true));
                                        obj.insert("http_trigger_frame".into(), json!(http_trigger));
                                        obj.insert("median_wav_start_frame".into(), json!(med_start));
                                        obj.insert("clock_samples".into(), json!(wav_start_estimates.len()));
                                    }
                                    on_event(Event::Log {
                                        line: format!(
                                            "Kodi playback started +{:.1} s after HTTP fetch (calibrated trigger)",
                                            (calibrated - http_trigger) as f64 / sample_rate_f64
                                        ),
                                    });
                                }
                            }
                            log.push(
                                "playback_finished",
                                finish_frame,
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

/// Save a 2-slot MiniDSP solo capture folder and analyse it using the main
/// pass's already-measured clock drift (`known_drift_ppm`).
fn finish_solo_position(
    position: u32,
    folder: &Path,
    meta: &CaptureMeta,
    outcome: &Outcome,
    log: &EventLog,
    recording: &Recording,
    known_drift_ppm: f64,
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
    let analysed = capture_input(outcome, log, recording).and_then(|input| {
        match analyze_with_known_drift(&input, known_drift_ppm, &analysis_config()) {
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
    });
    match analysed {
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
    /// Saved MiniDSP presets/mutes held across the session and always restored on close.
    saved_minidsp: Vec<SavedMiniDspUnit>,
    /// Per-solo-output MiniDSP Master Volume `(sweep_master_vol_db, comp_delta_vs_orig_db)`
    /// chosen during level check. Applied per solo pass and restored to original Master Volume
    /// when finished; `comp_delta_vs_orig_db` is removed during deconvolution so measured IRs
    /// reflect true everyday sensitivity at the user's original Master Volume.
    solo_master_vols: BTreeMap<(String, usize), (f64, f64)>,
    /// Per-solo-output hardware output gains (dB) written to MiniDSP spare presets during level check,
    /// keyed by `(unit_id, output_index)`. Compensated in `stimulus_gains_db` during deconvolution.
    solo_hw_gains: BTreeMap<(String, usize), f64>,
    /// Per-solo-output digital WAV trims (dB) fallback when Master Volume cannot be adjusted.
    solo_digital_gains: BTreeMap<(String, usize), f64>,
    /// Latest per-output MiniDSP level check deviations & applied gains for UI/manifest reporting.
    minidsp_levels: Vec<MiniDspLevelAdjustment>,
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
        // Validate MiniDSP safety policies upfront before starting any session.
        for unit in &cfg.minidsp_units {
            avrcal_minidsp::build_raw_prep_update(unit).map_err(|e| e.to_string())?;
        }
        Ok(Self {
            cfg,
            reports: BTreeMap::new(),
            rx_meta: None,
            level_db: None,
            stimulus_gains: Vec::new(),
            saved_raw: None,
            saved_minidsp: Vec::new(),
            solo_master_vols: BTreeMap::new(),
            solo_hw_gains: BTreeMap::new(),
            solo_digital_gains: BTreeMap::new(),
            minidsp_levels: Vec::new(),
        })
    }

    /// Latest per-output MiniDSP level deviations and applied gains from the level check.
    pub fn minidsp_levels(&self) -> &[MiniDspLevelAdjustment] {
        &self.minidsp_levels
    }

    /// Active AVR network control backend (automated for Denon/Marantz with IP,
    /// manual for other brands or when no receiver IP is configured).
    pub fn avr_backend(&self) -> AvrBackend {
        AvrBackend::from_config(self.cfg.avr_brand, self.cfg.receiver_host)
    }

    /// Take any held raw AVR state so a caller can run [`avr_raw::restore`] in the background.
    pub fn take_raw_restore(&mut self) -> Option<(IpAddr, avr_raw::RawAvrSaved)> {
        let ip = self.cfg.receiver_host?;
        self.saved_raw.take().map(|saved| (ip, saved))
    }

    /// Take any held MiniDSP saved state for background preset & mute restoration.
    pub fn take_minidsp_restore(&mut self) -> Vec<SavedMiniDspUnit> {
        std::mem::take(&mut self.saved_minidsp)
    }

    /// Restore any raw AVR state and MiniDSP presets/mutes held across the session.
    pub async fn restore_raw(&mut self) -> Result<(), SourceError> {
        let mut errs = Vec::new();
        if let Some((ip, saved)) = self.take_raw_restore() {
            let denon = Denon::new(ip.to_string());
            if let Err(e) = avr_raw::restore(&denon, &saved).await {
                errs.push(e);
            }
        }
        let minidsps = self.take_minidsp_restore();
        if !minidsps.is_empty()
            && let Err(e) = restore_minidsp_units(&minidsps).await
        {
            errs.push(format!("MiniDSP restore: {e}"));
        }
        if errs.is_empty() { Ok(()) } else { Err(failed(errs.join("; "))) }
    }

    /// True when the configured AVR supports automated network volume control
    /// (enabling the automatic level-check step).
    pub fn has_receiver(&self) -> bool {
        self.avr_backend().capabilities().auto_volume
    }

    /// True when this session uses pre-encoded TrueHD Atmos clips instead of generated LPCM WAV.
    pub fn is_atmos(&self) -> bool {
        self.cfg.atmos_clip_dir.is_some() && self.cfg.atmos_speakers.as_ref().is_some_and(|s| !s.is_empty())
    }

    /// Capture folder of a position.
    pub fn capture_folder(&self, position: u32) -> PathBuf {
        self.cfg.work_dir.join(format!("pos{position}"))
    }

    /// Channels that will be measured for the configured layout (or Atmos speaker list),
    /// expanding any AVR/HDMI source channel that fans out to multiple MiniDSP outputs.
    pub fn channels(&self) -> Vec<String> {
        let base = if let Some(spks) = &self.cfg.atmos_speakers
            && !spks.is_empty()
            && self.cfg.atmos_clip_dir.is_some()
        {
            spks.clone()
        } else {
            self.cfg.layout.channel_codes()
        };
        if self.cfg.minidsp_units.is_empty() {
            return base;
        }
        let solo = build_solo_plan(&self.cfg.minidsp_units);
        if solo.solo_targets.is_empty() {
            return base;
        }
        let mut out: Vec<String> = base
            .into_iter()
            .filter(|c| !solo.soloed_source_channels.contains(&normalize_source_channel(c)))
            .collect();
        for t in solo.solo_targets {
            if !out.contains(&t.label) {
                out.push(t.label);
            }
        }
        out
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

    /// Run a fast level-check probe at `level_db` with `gains`, restoring the receiver's
    /// volume afterward, then compute the measurement MV and any per-output gains.
    ///
    /// When MiniDSP solo targets are configured (e.g. dual subs `SW1`/`SW2` or active
    /// multi-way drivers), probes the main reference speaker and **every soloed MiniDSP
    /// output individually**, reports each output's peak & volume deviation relative to
    /// the reference speaker, and sets the hardware output gain directly on the MiniDSP
    /// spare preset (or applies a per-output digital trim when keeping the active preset).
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
        let solo_plan = build_solo_plan(&self.cfg.minidsp_units);

        if !solo_plan.solo_targets.is_empty() {
            return self
                .level_step_with_minidsp_solos(step, level_db, effective_gains, &solo_plan, on_event, cancel)
                .await;
        }

        // Prepare MiniDSPs and mute any unmeasured outputs (e.g. bass shakers) before level check.
        if !self.cfg.minidsp_units.is_empty() {
            if self.saved_minidsp.is_empty() {
                self.saved_minidsp = prepare_minidsp_units(&self.cfg.minidsp_units, |line| {
                    on_event(Event::Log { line });
                })
                .await
                .map_err(failed)?;
            }
            let level_mutes = build_level_check_mute_updates(&self.cfg.minidsp_units);
            self.apply_minidsp_mutes(&level_mutes).await?;
        }

        // Prepare raw AVR state ONCE before locking master volume.
        let avr = self.avr_backend();
        if self.cfg.mode == CoreelecMode::Raw && self.saved_raw.is_none() {
            let opts = RawBypassOptions { force_direct_sound_mode: true, disable_dirac_telnet: true };
            match avr.prepare_raw(opts, |line| on_event(Event::Log { line })).await {
                Ok(Some((_ip, saved))) => self.saved_raw = Some(saved),
                Ok(None) => {}
                Err(e) => return Err(failed(e)),
            }
        }

        // Hold ONE AVR master-volume guard across any clip/noise-floor retries so
        // volume steps directly to each new level without bouncing back and forth.
        let mut cur_level = level_db;
        let mut cur_gains: Vec<(i32, f64)> = effective_gains.to_vec();
        let mv_guard = avr
            .set_master_volume(cur_level, |line| on_event(Event::Log { line }))
            .await
            .map_err(failed)?;

        let mut prev_level: Option<f64> = None;
        let mut prev_loudest: Option<f64> = None;
        let folder = self.cfg.work_dir.join(format!("level{step}"));

        for attempt in 0..4u32 {
            let (probe_plan, real_indices) = if let (Some(clip_dir), Some(spks)) = (&self.cfg.atmos_clip_dir, &self.cfg.atmos_speakers)
                && !spks.is_empty()
            {
                on_event(Event::Log {
                    line: format!("building fast TrueHD Atmos level probe from {}", clip_dir.display()),
                });
                match truehd::build_atmos_level_probe_plan(clip_dir, spks) {
                    Ok(p) => p,
                    Err(e) => {
                        let _ = restore_mv_guard(mv_guard, on_event).await;
                        return Err(failed(e));
                    }
                }
            } else {
                match build_level_probe_wav(
                    self.cfg.layout,
                    self.cfg.sweep_level_dbfs,
                    self.cfg.lfe_offset_db,
                    &cur_gains,
                ) {
                    Ok(p) => p,
                    Err(e) => {
                        let _ = restore_mv_guard(mv_guard, on_event).await;
                        return Err(failed(e));
                    }
                }
            };

            let slot_names = probe_plan.slot_names.clone();
            let sub_probe_slot = probe_plan
                .speakers
                .iter()
                .position(|name| name.starts_with("Subwoofer") || name == "LFE");
            let num_probe_slots = probe_plan.speakers.len();

            let run = match self
                .run_sweep_with_plan(probe_plan, None, on_event, cancel.clone())
                .await
            {
                Ok(r) => r,
                Err(e) => {
                    let _ = restore_mv_guard(mv_guard, on_event).await;
                    return Err(e);
                }
            };
            let CoreelecSweepRun { outcome, log, recording, meta } = run;
            let run_folder = if attempt == 0 { folder.clone() } else { folder.join(format!("try{}", attempt + 1)) };
            let _ = write_capture_folder(&run_folder, &meta, &outcome, &log, &recording);

            let mut result = LevelStep {
                level_db: cur_level,
                stimulus_gains: cur_gains.clone(),
                slot_names,
                slot_peaks: Vec::new(),
                plan: None,
                receiver_restored: None,
                failed: None,
                capture: run_folder.display().to_string(),
                minidsp_levels: Vec::new(),
            };

            if let Some(err) = level::dead_mic_error(recording.summary.peak_dbfs, &recording.summary.stream.device) {
                result.receiver_restored = restore_mv_guard(mv_guard, on_event).await;
                result.failed = Some(err);
                return Ok(result);
            }
            let input = match capture_input(&outcome, &log, &recording) {
                Ok(i) => i,
                Err(e) => {
                    result.receiver_restored = restore_mv_guard(mv_guard, on_event).await;
                    result.failed = Some(outcome.error.clone().unwrap_or(e));
                    return Ok(result);
                }
            };
            let p = match avrcal_measurement_dsp::slot_peaks(
                &input.samples,
                input.sample_rate,
                input.trigger_frame as f64,
                &input.sweep,
                num_probe_slots,
                &analysis_config().drift,
            ) {
                Ok(p) => p,
                Err(e) => {
                    result.receiver_restored = restore_mv_guard(mv_guard, on_event).await;
                    result.failed = Some(e.to_string());
                    return Ok(result);
                }
            };
            let loudest = p.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            if let Some(err) = level::dead_mic_error(loudest, &recording.summary.stream.device) {
                result.receiver_restored = restore_mv_guard(mv_guard, on_event).await;
                result.slot_peaks = p;
                result.failed = Some(err);
                return Ok(result);
            }
            if let (Some(pl), Some(pp)) = (prev_level, prev_loudest)
                && cur_level >= pl + 6.0
                && loudest < pp + 2.5
            {
                result.receiver_restored = restore_mv_guard(mv_guard, on_event).await;
                result.slot_peaks = p;
                result.failed = Some(format!(
                    "Microphone level did not increase when receiver volume was raised ({pl} dB to {cur_level} dB; peak {loudest:.1} dBFS). Check that the right microphone and AVR input are active."
                ));
                return Ok(result);
            }

            let plan = level::plan_probe_level(
                cur_level,
                &cur_gains,
                &p,
                &real_indices,
                sub_probe_slot,
                MAX_LEVEL_DB,
                !is_atmos,
            );
            if plan.done || attempt == 3 {
                result.receiver_restored = restore_mv_guard(mv_guard, on_event).await;
                result.slot_peaks = p;
                result.plan = Some(plan);
                return Ok(result);
            }

            on_event(Event::Log { line: format!("Level probe retry: {}", plan.reason) });
            prev_level = Some(cur_level);
            prev_loudest = Some(loudest);
            if (plan.level_db - cur_level).abs() >= 0.25
                && let Some(guard) = &mv_guard
                && let Err(e) = guard.update_volume(plan.level_db, |line| on_event(Event::Log { line })).await
            {
                let _ = restore_mv_guard(mv_guard, on_event).await;
                return Err(failed(e));
            }
            cur_level = plan.level_db;
            cur_gains = plan.stimulus_gains;
        }
        unreachable!("level_step loop always returns by attempt 3")
    }

    async fn level_step_with_minidsp_solos(
        &mut self,
        step: u32,
        level_db: f64,
        effective_gains: &[(i32, f64)],
        solo_plan: &avrcal_minidsp::SoloPlan,
        on_event: &mut (dyn FnMut(Event) + Send),
        cancel: Cancel,
    ) -> Result<LevelStep, SourceError> {
        let is_atmos = self.is_atmos();
        let folder = self.cfg.work_dir.join(format!("level{step}"));

        // Prepare MiniDSPs (switches to spare preset if configured) and mute all soloed/unmeasured outputs
        // before probing the unsplit main reference speaker.
        if self.saved_minidsp.is_empty() {
            self.saved_minidsp = prepare_minidsp_units(&self.cfg.minidsp_units, |line| {
                on_event(Event::Log { line });
            })
            .await
            .map_err(failed)?;
        }
        let main_mutes = build_main_pass_mute_updates(&self.cfg.minidsp_units, &solo_plan.soloed_source_channels);
        self.apply_minidsp_mutes(&main_mutes).await?;

        let all_codes = if let Some(spks) = &self.cfg.atmos_speakers
            && !spks.is_empty()
            && self.cfg.atmos_clip_dir.is_some()
        {
            spks.clone()
        } else {
            self.cfg.layout.channel_codes()
        };
        // Prefer Center if unsplit, otherwise fall back to the main reference channel.
        let ref_code = if all_codes.iter().any(|c| normalize_source_channel(c) == "C")
            && !solo_plan.soloed_source_channels.iter().any(|c| c == "C")
        {
            "C".to_string()
        } else {
            pick_reference_channel(&all_codes, &solo_plan.soloed_source_channels)
        };
        let ref_label = truehd::speaker_name_for_code(&ref_code);

        let layout = self.cfg.layout;
        let sweep_level_dbfs = self.cfg.sweep_level_dbfs;
        let lfe_offset_db = self.cfg.lfe_offset_db;
        let atmos_clip_dir = self.cfg.atmos_clip_dir.clone();
        let build_probe = |source_code: &str, label: &str| -> Result<SweepPlan, SourceError> {
            if let Some(clip_dir) = &atmos_clip_dir
                && is_atmos
            {
                truehd::build_atmos_single_channel_probe_plan(clip_dir, source_code, label).map_err(failed)
            } else {
                build_single_channel_probe_wav(
                    layout,
                    sweep_level_dbfs,
                    lfe_offset_db,
                    effective_gains,
                    source_code,
                    label,
                )
                .map_err(failed)
            }
        };

        let mut slot_names = vec![ref_label.clone()];
        for t in &solo_plan.solo_targets {
            slot_names.push(t.label.clone());
        }

        let mut result = LevelStep {
            level_db,
            stimulus_gains: effective_gains.to_vec(),
            slot_names,
            slot_peaks: Vec::new(),
            plan: None,
            receiver_restored: None,
            failed: None,
            capture: folder.display().to_string(),
            minidsp_levels: Vec::new(),
        };

        let extract_single_peak = |run: &CoreelecSweepRun, sub_folder: &Path| -> Result<f64, String> {
            let _ = write_capture_folder(sub_folder, &run.meta, &run.outcome, &run.log, &run.recording);
            let input = capture_input(&run.outcome, &run.log, &run.recording)
                .map_err(|e| run.outcome.error.clone().unwrap_or(e))?;
            let peaks = avrcal_measurement_dsp::slot_peaks(
                &input.samples,
                input.sample_rate,
                input.trigger_frame as f64,
                &input.sweep,
                1,
                &analysis_config().drift,
            )
            .map_err(|e| e.to_string())?;
            peaks.first().copied().ok_or_else(|| "probe returned no peak".to_string())
        };

        // Prepare raw AVR state ONCE before setting master volume so sound-mode/EQ toggles
        // happen before volume is locked.
        let avr = self.avr_backend();
        if self.cfg.mode == CoreelecMode::Raw && self.saved_raw.is_none() {
            let opts = RawBypassOptions { force_direct_sound_mode: true, disable_dirac_telnet: true };
            match avr.prepare_raw(opts, |line| on_event(Event::Log { line })).await {
                Ok(Some((_ip, saved))) => self.saved_raw = Some(saved),
                Ok(None) => {}
                Err(e) => {
                    self.unmute_measured_minidsp_outputs().await;
                    return Err(failed(e));
                }
            }
        }

        // Hold ONE AVR master-volume guard across the entire level check (including any
        // clip/noise-floor retries AND all solo subwoofer probes) so we never bounce volume.
        let mut cur_level = level_db;
        let mv_guard = avr
            .set_master_volume(cur_level, |line| on_event(Event::Log { line }))
            .await
            .map_err(failed)?;

        // 1. Probe unsplit reference speaker (e.g. Center or FL), stepping volume directly
        //    within the same VolumeGuard if the first reading clips or sits near the noise floor.
        let mut prev_level: Option<f64> = None;
        let mut prev_peak: Option<f64> = None;
        let main_peak = {
            let mut settled_peak = -96.0f64;
            for attempt in 0..4u32 {
                on_event(Event::Log { line: format!("Level probe: {ref_label} (reference at {cur_level} dB)") });
                let main_probe_plan = match build_probe(&ref_code, &ref_label) {
                    Ok(p) => p,
                    Err(e) => {
                        let _ = restore_mv_guard(mv_guard, on_event).await;
                        self.unmute_measured_minidsp_outputs().await;
                        return Err(e);
                    }
                };
                let main_run = match self
                    .run_sweep_with_plan(main_probe_plan, None, on_event, cancel.clone())
                    .await
                {
                    Ok(r) => r,
                    Err(e) => {
                        let _ = restore_mv_guard(mv_guard, on_event).await;
                        self.unmute_measured_minidsp_outputs().await;
                        return Err(e);
                    }
                };
                let ref_dir = if attempt == 0 { folder.join("ref") } else { folder.join(format!("ref_try{}", attempt + 1)) };
                let peak = match extract_single_peak(&main_run, &ref_dir) {
                    Ok(p) => p,
                    Err(e) => {
                        result.receiver_restored = restore_mv_guard(mv_guard, on_event).await;
                        self.unmute_measured_minidsp_outputs().await;
                        result.failed = Some(format!("{ref_label}: {e}"));
                        return Ok(result);
                    }
                };

                // Abort immediately if the capture device recorded digital silence (wrong/muted/unplugged mic).
                if let Some(err) = level::dead_mic_error(
                    main_run.recording.summary.peak_dbfs.min(peak),
                    &main_run.recording.summary.stream.device,
                ) {
                    result.receiver_restored = restore_mv_guard(mv_guard, on_event).await;
                    self.unmute_measured_minidsp_outputs().await;
                    result.level_db = cur_level;
                    result.slot_peaks = vec![peak];
                    result.slot_names = vec![ref_label];
                    result.failed = Some(err);
                    return Ok(result);
                }

                // Abort immediately if raising AVR volume did not increase the mic reading.
                if let (Some(pl), Some(pp)) = (prev_level, prev_peak)
                    && cur_level >= pl + 6.0
                    && peak < pp + 2.5
                {
                    result.receiver_restored = restore_mv_guard(mv_guard, on_event).await;
                    self.unmute_measured_minidsp_outputs().await;
                    result.level_db = cur_level;
                    result.slot_peaks = vec![peak];
                    result.slot_names = vec![ref_label.clone()];
                    result.failed = Some(format!(
                        "Microphone level did not increase when receiver volume was raised ({pl} dB to {cur_level} dB; {ref_label} peak {peak:.1} dBFS). Check that the right microphone and AVR input are active."
                    ));
                    return Ok(result);
                }

                // Step directly within the same VolumeGuard if clipping or near noise floor.
                let retry_next = if peak >= level::PROBE_CLIP_GUARD_DBFS && attempt < 3 {
                    let step_db = level::half_db((level::TARGET_PEAK_DBFS - peak).max(-level::MAX_STEP_DOWN_DB));
                    let next = (cur_level + step_db).clamp(-80.0, MAX_LEVEL_DB);
                    ((next - cur_level).abs() >= 0.25).then_some((
                        next,
                        format!("reference peak {peak:.1} dBFS near clipping; stepping {step_db:+} dB to {next} dB"),
                    ))
                } else if peak <= level::PROBE_NOISE_FLOOR_DBFS && cur_level < MAX_LEVEL_DB && attempt < 3 {
                    let next = (cur_level + 12.0).clamp(-80.0, MAX_LEVEL_DB);
                    ((next - cur_level).abs() >= 0.25).then_some((
                        next,
                        format!("reference peak {peak:.1} dBFS near noise floor; stepping up to {next} dB"),
                    ))
                } else {
                    None
                };

                if let Some((next, reason)) = retry_next {
                    on_event(Event::Log { line: format!("Level probe retry: {reason}") });
                    prev_level = Some(cur_level);
                    prev_peak = Some(peak);
                    if let Some(guard) = &mv_guard
                        && let Err(e) = guard.update_volume(next, |line| on_event(Event::Log { line })).await
                    {
                        let _ = restore_mv_guard(mv_guard, on_event).await;
                        self.unmute_measured_minidsp_outputs().await;
                        return Err(failed(e));
                    }
                    cur_level = next;
                    continue;
                }

                settled_peak = peak;
                break;
            }
            settled_peak
        };

        // Compute target AVR master volume from Center/reference ONCE and lock AVR there
        // before probing each soloed MiniDSP output (never touching AVR MV for the subs).
        let mv_step = level::half_db((level::TARGET_PEAK_DBFS - main_peak).max(-level::MAX_STEP_DOWN_DB));
        let target_mv = (cur_level + mv_step).clamp(-80.0, MAX_LEVEL_DB);
        let ref_at_target = main_peak + (target_mv - cur_level);
        if (target_mv - cur_level).abs() >= 0.25
            && let Some(guard) = &mv_guard
            && let Err(e) = guard.update_volume(target_mv, |line| on_event(Event::Log { line })).await
        {
            let _ = restore_mv_guard(mv_guard, on_event).await;
            self.unmute_measured_minidsp_outputs().await;
            return Err(failed(e));
        }
        result.level_db = target_mv;
        let mut peaks = vec![ref_at_target];

        // 2. Probe each soloed MiniDSP output individually at the fixed AVR `target_mv`.
        let total_solos = solo_plan.solo_targets.len();
        for (idx, target) in solo_plan.solo_targets.iter().enumerate() {
            if *cancel.borrow() {
                let _ = restore_mv_guard(mv_guard, on_event).await;
                self.unmute_measured_minidsp_outputs().await;
                return Err(SourceError::Cancelled);
            }
            let mut solo_mutes = build_solo_mute_updates(&self.cfg.minidsp_units, target);
            let probe_mvol = self.start_master_vol_for(&target.unit_id);
            if let Some((_, cfg)) = solo_mutes.iter_mut().find(|(id, _)| id == &target.unit_id) {
                cfg.master_status = Some(avrcal_minidsp::MasterStatus {
                    volume: Some(probe_mvol as f32),
                    ..Default::default()
                });
            }
            if let Err(e) = self.apply_minidsp_mutes(&solo_mutes).await {
                let _ = restore_mv_guard(mv_guard, on_event).await;
                self.restore_minidsp_master_volumes().await;
                self.unmute_measured_minidsp_outputs().await;
                return Err(e);
            }
            let unit_name = self
                .cfg
                .minidsp_units
                .iter()
                .find(|u| u.id == target.unit_id)
                .map(|u| u.name.as_str())
                .unwrap_or(target.unit_id.as_str());
            on_event(Event::Log {
                line: format!(
                    "MiniDSP level probe {}/{}: {} (Out {} active on {}, Master {probe_mvol:+.1} dB, AVR fixed at {target_mv} dB)",
                    idx + 1,
                    total_solos,
                    target.label,
                    target.output_index + 1,
                    unit_name,
                ),
            });
            let solo_probe = match build_probe(&target.source_channel, &target.label) {
                Ok(p) => p,
                Err(e) => {
                    let _ = restore_mv_guard(mv_guard, on_event).await;
                    self.restore_minidsp_master_volumes().await;
                    self.unmute_measured_minidsp_outputs().await;
                    return Err(e);
                }
            };
            let solo_run = match self
                .run_sweep_with_plan(solo_probe, None, on_event, cancel.clone())
                .await
            {
                Ok(r) => r,
                Err(e) => {
                    let _ = restore_mv_guard(mv_guard, on_event).await;
                    self.restore_minidsp_master_volumes().await;
                    self.unmute_measured_minidsp_outputs().await;
                    return Err(e);
                }
            };
            let safe_slug: String = target
                .label
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect();
            let solo_peak = match extract_single_peak(&solo_run, &folder.join(format!("solo_{safe_slug}"))) {
                Ok(p) => p,
                Err(e) => {
                    result.receiver_restored = restore_mv_guard(mv_guard, on_event).await;
                    self.restore_minidsp_master_volumes().await;
                    self.unmute_measured_minidsp_outputs().await;
                    result.failed = Some(format!("{}: {e}", target.label));
                    return Ok(result);
                }
            };
            if let Some(err) = level::dead_mic_error(
                solo_run.recording.summary.peak_dbfs.min(solo_peak),
                &solo_run.recording.summary.stream.device,
            ) {
                result.receiver_restored = restore_mv_guard(mv_guard, on_event).await;
                self.restore_minidsp_master_volumes().await;
                self.unmute_measured_minidsp_outputs().await;
                result.failed = Some(format!("{}: {err}", target.label));
                return Ok(result);
            }
            peaks.push(solo_peak);
        }

        // Restore AVR master volume ONCE after all probes complete.
        result.receiver_restored = restore_mv_guard(mv_guard, on_event).await;
        result.slot_peaks = peaks.clone();

        // Compute per-output deviations vs the reference speaker (at target_mv) and
        // level-match each soloed output non-destructively via MiniDSP Master Volume
        // (`-127.5..=0.0 dB`, always restored to original Master Volume after sweeping).
        // When using a dedicated spare preset, any additional boost beyond 0.0 dB Master
        // Volume is applied via the spare preset's output gain (`<= +12 dB`).
        self.solo_master_vols.clear();
        self.solo_hw_gains.clear();
        self.solo_digital_gains.clear();
        let mut adjustments = Vec::with_capacity(solo_plan.solo_targets.len());
        let mut hw_updates_by_unit: BTreeMap<String, Vec<avrcal_minidsp::OutputUpdate>> = BTreeMap::new();
        let mut summary_parts = Vec::with_capacity(solo_plan.solo_targets.len());

        for (i, target) in solo_plan.solo_targets.iter().enumerate() {
            let peak = peaks[i + 1];
            let deviation_db = peak - ref_at_target;
            let unit = self.cfg.minidsp_units.iter().find(|u| u.id == target.unit_id);
            let unit_name = unit.map(|u| u.name.clone()).unwrap_or_else(|| target.unit_id.clone());
            let can_write_hw = unit.is_some_and(|u| {
                u.safety.raw_prep_mode == avrcal_minidsp::RawPrepMode::PrepareDedicatedPreset
                    && u.safety.target_preset.is_some()
                    && u.safety.confirm_overwrite_preset
            });
            let preset = unit.and_then(|u| u.safety.target_preset.map(|p| p + 1));
            let base_gain = unit
                .and_then(|u| u.outputs.iter().find(|o| o.output_index == target.output_index))
                .map(|o| (o.gain_db as f64).clamp(-72.0, 12.0))
                .unwrap_or(0.0);

            let start_mvol = self.start_master_vol_for(&target.unit_id);
            let orig_mvol = self.orig_master_vol_for(&target.unit_id);
            let needed_delta = level::TARGET_PEAK_DBFS - peak;
            let target_mvol = level::half_db(start_mvol + needed_delta).clamp(-127.5, 0.0);
            let mvol_step = target_mvol - start_mvol;
            let rem_delta = needed_delta - mvol_step;
            // Deconvolution compensates relative to the user's everyday `orig_mvol` so
            // measured IRs preserve exact true system sensitivity.
            let mvol_comp = target_mvol - orig_mvol;
            self.solo_master_vols
                .insert((target.unit_id.clone(), target.output_index), (target_mvol, mvol_comp));

            let mut extra_out_gain_note = String::new();
            let mut total_sweep_gain = target_mvol;
            if can_write_hw && rem_delta.abs() >= 0.5 {
                let target_hw_gain = level::half_db(base_gain + rem_delta).clamp(-72.0, level::MINIDSP_LEVEL_MAX_GAIN_DB);
                let actual_hw_delta = target_hw_gain - base_gain;
                if actual_hw_delta.abs() >= 0.5 {
                    self.solo_hw_gains
                        .insert((target.unit_id.clone(), target.output_index), actual_hw_delta);
                    hw_updates_by_unit
                        .entry(target.unit_id.clone())
                        .or_default()
                        .push(avrcal_minidsp::OutputUpdate {
                            index: target.output_index,
                            gain: Some(target_hw_gain as f32),
                            ..Default::default()
                        });
                    total_sweep_gain = target_mvol + actual_hw_delta;
                    extra_out_gain_note = format!(" + Out {} {target_hw_gain:+.1} dB on Preset {}", target.output_index + 1, preset.unwrap_or(1));
                }
            }

            on_event(Event::Log {
                line: format!(
                    "MiniDSP {unit_name}: {} (Out {}) peak {peak:.1} dBFS ({deviation_db:+.1} dB vs {ref_label}) -> sweep at Master {target_mvol:+.1} dB{extra_out_gain_note} (restores to {orig_mvol:+.1} dB)",
                    target.label,
                    target.output_index + 1,
                ),
            });
            summary_parts.push(format!("{} {deviation_db:+.1} dB -> Master {target_mvol:+.1} dB", target.label));

            adjustments.push(MiniDspLevelAdjustment {
                unit_id: target.unit_id.clone(),
                unit_name,
                output_index: target.output_index,
                label: target.label.clone(),
                source_channel: target.source_channel.clone(),
                peak_dbfs: peak,
                deviation_db,
                applied_gain_db: total_sweep_gain,
                written_to_hardware: true,
                preset: if !extra_out_gain_note.is_empty() { preset } else { None },
            });
        }

        // Apply any spare-preset output gains, then restore everyday MiniDSP Master Volume & unmute
        // until the user starts Measure Position 1.
        let hw_updates: Vec<(String, avrcal_minidsp::ConfigUpdate)> = hw_updates_by_unit
            .into_iter()
            .map(|(uid, outputs)| {
                (uid, avrcal_minidsp::ConfigUpdate { master_status: None, inputs: Vec::new(), outputs })
            })
            .collect();
        if !hw_updates.is_empty() {
            self.apply_minidsp_mutes(&hw_updates).await?;
        }
        self.restore_minidsp_master_volumes().await;
        self.unmute_measured_minidsp_outputs().await;

        self.minidsp_levels = adjustments.clone();
        result.minidsp_levels = adjustments;
        result.plan = Some(level::LevelPlan {
            level_db: target_mv,
            stimulus_gains: effective_gains.to_vec(),
            done: true,
            reason: format!(
                "AVR {target_mv} dB ({ref_label} ~{ref_at_target:.1} dBFS); {}",
                summary_parts.join(", ")
            ),
        });
        Ok(result)
    }

    async fn run_sweep(
        &mut self,
        level_override: Option<f64>,
        gains: &[(i32, f64)],
        excluded_source_channels: &[String],
        on_event: &mut (dyn FnMut(Event) + Send),
        cancel: Cancel,
    ) -> Result<CoreelecSweepRun, SourceError> {
        let plan = if let (Some(clip_dir), Some(spks)) = (&self.cfg.atmos_clip_dir, &self.cfg.atmos_speakers)
            && !spks.is_empty()
        {
            let excluded_norm: Vec<String> = excluded_source_channels
                .iter()
                .map(|c| normalize_source_channel(c))
                .collect();
            let ref_code = pick_reference_channel(spks, &excluded_norm);
            let mut filtered: Vec<String> = spks
                .iter()
                .filter(|code| {
                    let norm = normalize_source_channel(code);
                    norm == ref_code || !excluded_norm.contains(&norm)
                })
                .cloned()
                .collect();
            if let Some(pos) = filtered.iter().position(|c| normalize_source_channel(c) == ref_code)
                && pos != 0
            {
                let ref_entry = filtered.remove(pos);
                filtered.insert(0, ref_entry);
            }
            on_event(Event::Log {
                line: format!(
                    "splicing lossless TrueHD Atmos .mka for {} speakers from {}",
                    filtered.len(),
                    clip_dir.display()
                ),
            });
            truehd::build_atmos_sweep_plan(clip_dir, &filtered).map_err(failed)?
        } else {
            build_sweep_wav_excluding(
                self.cfg.layout,
                default_sweep_info(),
                self.cfg.sweep_level_dbfs,
                self.cfg.lfe_offset_db,
                gains,
                excluded_source_channels,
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
        let app_info = kodi.application_info().await.unwrap_or(pong);
        on_event(Event::Log { line: format!("CoreELEC {} ({}:{})", app_info, kodi.host(), kodi.port()) });

        let avr = self.avr_backend();
        let rx_meta = match avr.query_readonly().await {
            Some(m) => {
                on_event(Event::Log {
                    line: format!(
                        "AVR (read-only) {}: preset={} dirac={} multeq={} mv={}",
                        m.host,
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

        // Raw mode: prepare AVR EQ, DSP, bass management, trims & speaker distances ONCE
        // (when supported by the AVR driver) and keep them held across level check + all
        // positions until `restore_raw()` / `close()`. Run BEFORE opening the mic recorder
        // so setup time (~20 s) cannot accidentally clip the recording.
        if self.cfg.mode == CoreelecMode::Raw && self.saved_raw.is_none() {
            let opts = RawBypassOptions { force_direct_sound_mode: true, disable_dirac_telnet: true };
            match avr.prepare_raw(opts, |line| on_event(Event::Log { line })).await {
                Ok(Some((_ip, saved))) => self.saved_raw = Some(saved),
                Ok(None) => {}
                Err(e) => return Err(failed(e)),
            }
        }

        // Prepare configured MiniDSP units once per session (saving original presets).
        if !self.cfg.minidsp_units.is_empty() && self.saved_minidsp.is_empty() {
            self.saved_minidsp = prepare_minidsp_units(&self.cfg.minidsp_units, |line| {
                on_event(Event::Log { line });
            })
            .await
            .map_err(failed)?;
        }

        // Set AVR master volume if supported & requested (saving original MV to always restore after playback).
        let mv_guard = if let Some(target_db) = level_override {
            avr.set_master_volume(target_db, |line| on_event(Event::Log { line }))
                .await
                .map_err(failed)?
        } else {
            None
        };

        let recorder = match Recorder::start(&self.cfg.capture) {
            Ok(r) => r,
            Err(e) => {
                if let Some(guard) = mv_guard {
                    let _ = guard.restore().await;
                }
                return Err(failed(format!("microphone: {e}")));
            }
        };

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
        if let Some(guard) = mv_guard {
            touched_avr = true;
            on_event(Event::Log { line: format!("AVR: restoring master volume ({})", guard.saved_label()) });
            if let Err(e) = guard.restore().await {
                restore_errs.push(e);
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

    /// Apply a list of `(unit_id, ConfigUpdate)` mute updates across configured MiniDSPs
    /// and wait briefly for USB HID mute commands to settle before playback.
    async fn apply_minidsp_mutes(&self, updates: &[(String, avrcal_minidsp::ConfigUpdate)]) -> Result<(), SourceError> {
        let mut applied = false;
        for (unit_id, cfg) in updates {
            if let Some(unit) = self.cfg.minidsp_units.iter().find(|u| &u.id == unit_id) {
                unit.client()
                    .apply_config(unit.device_index, cfg)
                    .await
                    .map_err(|e| failed(format!("MiniDSP {}: {e}", unit.name)))?;
                applied = true;
            }
        }
        if applied {
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        Ok(())
    }

    async fn unmute_measured_minidsp_outputs(&self) {
        if self.cfg.minidsp_units.is_empty() {
            return;
        }
        let unmute = build_unmute_measured_updates(&self.cfg.minidsp_units);
        let _ = self.apply_minidsp_mutes(&unmute).await;
    }

    fn orig_master_vol_for(&self, unit_id: &str) -> f64 {
        self.saved_minidsp
            .iter()
            .find(|s| s.unit.id == unit_id)
            .and_then(|s| s.original_volume.map(f64::from))
            .unwrap_or_else(|| self.start_master_vol_for(unit_id))
    }

    fn start_master_vol_for(&self, unit_id: &str) -> f64 {
        self.cfg
            .minidsp_units
            .iter()
            .find(|u| u.id == unit_id)
            .and_then(|u| u.master_volume_db.filter(|v| v.is_finite()).map(|v| (v as f64).clamp(-127.5, 0.0)))
            .or_else(|| {
                self.saved_minidsp
                    .iter()
                    .find(|s| s.unit.id == unit_id)
                    .and_then(|s| s.original_volume.map(f64::from))
            })
            .unwrap_or(0.0)
    }

    async fn restore_minidsp_master_volumes(&self) {
        let mut updates = Vec::new();
        for s in &self.saved_minidsp {
            if let Some(orig_v) = s.original_volume {
                updates.push((
                    s.unit.id.clone(),
                    avrcal_minidsp::ConfigUpdate {
                        master_status: Some(avrcal_minidsp::MasterStatus {
                            volume: Some(orig_v),
                            ..Default::default()
                        }),
                        inputs: Vec::new(),
                        outputs: Vec::new(),
                    },
                ));
            }
        }
        if !updates.is_empty() {
            let _ = self.apply_minidsp_mutes(&updates).await;
        }
    }

    /// Forget a position (its capture folder stays on disk).
    pub fn remove_position(&mut self, position: u32) {
        self.reports.remove(&position);
    }
}

async fn restore_mv_guard(
    guard: Option<crate::avr_control::VolumeGuard>,
    on_event: &mut (dyn FnMut(Event) + Send),
) -> Option<bool> {
    if let Some(g) = guard {
        on_event(Event::Log { line: format!("AVR: restoring master volume ({})", g.saved_label()) });
        match g.restore().await {
            Ok(()) => Some(true),
            Err(e) => {
                on_event(Event::Log { line: format!("AVR restore error: {e}") });
                Some(false)
            }
        }
    } else {
        None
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
        let solo_plan = build_solo_plan(&self.cfg.minidsp_units);

        // Prepare MiniDSPs before setting main-pass mutes (keeps shakers & soloed outputs quiet).
        if !self.cfg.minidsp_units.is_empty() && self.saved_minidsp.is_empty() {
            self.saved_minidsp = prepare_minidsp_units(&self.cfg.minidsp_units, |line| {
                on_event(Event::Log { line });
            })
            .await
            .map_err(failed)?;
        }
        if !self.cfg.minidsp_units.is_empty() {
            let main_mutes = build_main_pass_mute_updates(&self.cfg.minidsp_units, &solo_plan.soloed_source_channels);
            self.apply_minidsp_mutes(&main_mutes).await?;
            if !solo_plan.solo_targets.is_empty() {
                let solo_names: Vec<&str> = solo_plan.solo_targets.iter().map(|t| t.label.as_str()).collect();
                on_event(Event::Log {
                    line: format!(
                        "MiniDSP: muted soloed outputs ({}) during main pass; will solo each individually after main speakers",
                        solo_names.join(", ")
                    ),
                });
            }
        }

        // Prepare raw AVR state ONCE before setting master volume (if not already held from level check).
        let avr = self.avr_backend();
        if self.cfg.mode == CoreelecMode::Raw && self.saved_raw.is_none() {
            let opts = RawBypassOptions { force_direct_sound_mode: true, disable_dirac_telnet: true };
            match avr.prepare_raw(opts, |line| on_event(Event::Log { line })).await {
                Ok(Some((_ip, saved))) => self.saved_raw = Some(saved),
                Ok(None) => {}
                Err(e) => {
                    self.unmute_measured_minidsp_outputs().await;
                    return Err(failed(e));
                }
            }
        }

        // Hold ONE AVR master-volume guard across the main pass AND all MiniDSP solo passes
        // so the receiver volume is set once per position and restored once at the end.
        let mv_guard = if let Some(target_db) = level_db {
            match avr.set_master_volume(target_db, |line| on_event(Event::Log { line })).await {
                Ok(g) => g,
                Err(e) => {
                    self.unmute_measured_minidsp_outputs().await;
                    return Err(failed(e));
                }
            }
        } else {
            None
        };

        let main_run = match self
            .run_sweep(None, &gains, &solo_plan.soloed_source_channels, on_event, cancel.clone())
            .await
        {
            Ok(run) => run,
            Err(e) => {
                let _ = restore_mv_guard(mv_guard, on_event).await;
                self.unmute_measured_minidsp_outputs().await;
                return Err(e);
            }
        };
        let CoreelecSweepRun { outcome, log, recording, meta } = main_run;

        let folder = self.capture_folder(position);
        let (mut report, mut analysis) = finish_position(position, &folder, &meta, &outcome, &log, &recording);
        on_event(Event::Log { line: format!("capture at {}", folder.display()) });

        // Run per-output MiniDSP solo passes (e.g., SW1..SW4 across 1+ MiniDSPs, or active multi-way drivers)
        // and splice their clock-locked impulse responses into the main position analysis.
        if let Some(main_analysis) = analysis.as_mut()
            && !solo_plan.solo_targets.is_empty()
        {
            // Drop any remaining muted soloed source channels from main pass while preserving trailing repeat slot.
            let repeat_ir = main_analysis.impulse_responses.pop();
            main_analysis.impulse_responses.retain(|ir| {
                let code = channel_code(&ir.name).map(|c| normalize_source_channel(&c));
                !code.is_some_and(|c| solo_plan.soloed_source_channels.contains(&c))
            });

            let all_codes = if let Some(spks) = &self.cfg.atmos_speakers
                && !spks.is_empty()
                && self.cfg.atmos_clip_dir.is_some()
            {
                spks.clone()
            } else {
                self.cfg.layout.channel_codes()
            };
            let main_ref_code = pick_reference_channel(&all_codes, &solo_plan.soloed_source_channels);

            let main_drift_ppm = main_analysis.drift.drift_ppm;
            let total_solos = solo_plan.solo_targets.len();
            let mut solo_failure: Option<String> = None;

            for (solo_idx, target) in solo_plan.solo_targets.iter().enumerate() {
                if *cancel.borrow() {
                    let _ = restore_mv_guard(mv_guard, on_event).await;
                    self.restore_minidsp_master_volumes().await;
                    self.unmute_measured_minidsp_outputs().await;
                    return Err(SourceError::Cancelled);
                }
                let solo_key = (target.unit_id.clone(), target.output_index);
                let solo_mvol_entry = self.solo_master_vols.get(&solo_key).copied();
                let mut solo_mutes = build_solo_mute_updates(&self.cfg.minidsp_units, target);
                if let Some((target_mvol, _)) = solo_mvol_entry
                    && let Some((_, cfg)) = solo_mutes.iter_mut().find(|(id, _)| id == &target.unit_id)
                {
                    cfg.master_status = Some(avrcal_minidsp::MasterStatus {
                        volume: Some(target_mvol as f32),
                        ..Default::default()
                    });
                }
                if let Err(e) = self.apply_minidsp_mutes(&solo_mutes).await {
                    let _ = restore_mv_guard(mv_guard, on_event).await;
                    self.restore_minidsp_master_volumes().await;
                    self.unmute_measured_minidsp_outputs().await;
                    return Err(e);
                }
                let unit_name = self
                    .cfg
                    .minidsp_units
                    .iter()
                    .find(|u| u.id == target.unit_id)
                    .map(|u| u.name.as_str())
                    .unwrap_or(target.unit_id.as_str());
                let ref_code: &str = if target.source_channel == main_ref_code {
                    if main_ref_code == "FL" { "FR" } else { "FL" }
                } else {
                    main_ref_code.as_str()
                };
                let mvol_log = solo_mvol_entry
                    .map(|(v, _)| format!(", Master {v:+.1} dB"))
                    .unwrap_or_default();
                on_event(Event::Log {
                    line: format!(
                        "MiniDSP solo {}/{}: {} ({ref_code} timing ref -> {} via Out {} on {}{mvol_log}, clock {main_drift_ppm:+.1} ppm)",
                        solo_idx + 1,
                        total_solos,
                        target.label,
                        target.label,
                        target.output_index + 1,
                        unit_name,
                    ),
                });

                let solo_digital_trim = self.solo_digital_gains.get(&solo_key).copied().unwrap_or(0.0);
                let solo_hw_gain = self.solo_hw_gains.get(&solo_key).copied().unwrap_or(0.0);
                let solo_mvol_comp = solo_mvol_entry.map(|(_, c)| c).unwrap_or(0.0);

                let mut solo_gains = gains.clone();
                if solo_digital_trim != 0.0
                    && let Some(target_idx) = self.cfg.layout.speakers().iter().position(|(_, name, is_lfe)| {
                        (*is_lfe && target.source_channel == "SW1")
                            || channel_code(name).as_deref() == Some(target.source_channel.as_str())
                    })
                {
                    solo_gains.retain(|(k, _)| *k != target_idx as i32);
                    solo_gains.push((target_idx as i32, solo_digital_trim));
                }

                let solo_plan_media = if let Some(clip_dir) = &self.cfg.atmos_clip_dir
                    && self.is_atmos()
                {
                    truehd::build_atmos_solo_plan(clip_dir, ref_code, &target.source_channel, &target.label)
                        .map_err(failed)
                } else {
                    build_solo_sweep_wav(
                        self.cfg.layout,
                        default_sweep_info(),
                        self.cfg.sweep_level_dbfs,
                        self.cfg.lfe_offset_db,
                        &solo_gains,
                        ref_code,
                        &target.source_channel,
                        &target.label,
                    )
                    .map_err(failed)
                };
                let mut solo_plan_media = match solo_plan_media {
                    Ok(p) => p,
                    Err(e) => {
                        let _ = restore_mv_guard(mv_guard, on_event).await;
                        self.restore_minidsp_master_volumes().await;
                        self.unmute_measured_minidsp_outputs().await;
                        return Err(e);
                    }
                };
                // Account for any temporary MiniDSP Master Volume or spare-preset output gain
                // applied for level matching so deconvolution restores true everyday sensitivity.
                let total_hw_comp = solo_mvol_comp + solo_hw_gain;
                if total_hw_comp != 0.0
                    && let Some((_, g)) = solo_plan_media.stimulus_gains_db.iter_mut().find(|(k, _)| *k == 1)
                {
                    *g += total_hw_comp;
                }

                let solo_run = match self
                    .run_sweep_with_plan(solo_plan_media, None, on_event, cancel.clone())
                    .await
                {
                    Ok(run) => run,
                    Err(e) => {
                        let _ = restore_mv_guard(mv_guard, on_event).await;
                        self.restore_minidsp_master_volumes().await;
                        self.unmute_measured_minidsp_outputs().await;
                        return Err(e);
                    }
                };
                let safe_slug: String = target
                    .label
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                    .collect();
                let solo_folder = folder.join(format!("solo_{safe_slug}"));
                let (solo_rep, solo_analysis) = finish_solo_position(
                    position,
                    &solo_folder,
                    &solo_run.meta,
                    &solo_run.outcome,
                    &solo_run.log,
                    &solo_run.recording,
                    main_drift_ppm,
                );
                if let Some(err) = solo_rep.failed {
                    solo_failure = Some(format!("MiniDSP solo {} failed: {err}", target.label));
                    break;
                }
                let Some(sa) = solo_analysis.filter(|sa| sa.impulse_responses.len() >= 2) else {
                    solo_failure = Some(format!("MiniDSP solo {} produced no usable impulse response", target.label));
                    break;
                };

                let mut irs = sa.impulse_responses.into_iter();
                let solo_ref_ir = irs.next().unwrap();
                let mut ir = irs.next().unwrap();
                // Align the solo target onto the main pass's shared reference grid.
                if let Some(main_ref_ir) = main_analysis
                    .impulse_responses
                    .iter()
                    .find(|m| channel_code(&m.name).as_deref() == Some(ref_code))
                {
                    let shift = main_ref_ir.grid_index_in_window as isize
                        - solo_ref_ir.grid_index_in_window as isize;
                    ir.grid_index_in_window =
                        (ir.grid_index_in_window as isize + shift).max(0) as usize;
                }
                ir.name = format!("Custom:{}", target.label);
                main_analysis.impulse_responses.push(ir);
            }

            if let Some(err) = solo_failure {
                report.failed = Some(err);
                analysis = None;
            } else {
                if let Some(rep) = repeat_ir {
                    main_analysis.impulse_responses.push(rep);
                }

                // Refresh PositionReport channels from merged IR list (excluding trailing repeat).
                let n_spk = main_analysis.impulse_responses.len().saturating_sub(1);
                report.channels = main_analysis.impulse_responses[..n_spk]
                    .iter()
                    .filter_map(|ir| channel_code(&ir.name))
                    .map(|id| ChannelStatus { id, measured: true, note: None })
                    .collect();
            }
        }

        // Restore AVR master volume ONCE, restore MiniDSP original Master Volume,
        // and unmute only measured MiniDSP outputs.
        if let Some(restored) = restore_mv_guard(mv_guard, on_event).await {
            report.receiver_restored = Some(restored);
        }
        self.restore_minidsp_master_volumes().await;
        self.unmute_measured_minidsp_outputs().await;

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
            "avr_brand": self.cfg.avr_brand,
            "avr_auto_control": self.has_receiver(),
            "minidsp_units": self.cfg.minidsp_units,
            "minidsp_levels": self.minidsp_levels,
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
