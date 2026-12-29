//! The receiver plays its log sweeps (every speaker, then a front-left
//! repeat), started through DiracIO with the receiver restored afterwards; a
//! USB mic records the whole sequence; `avrcal-measurement-dsp` aligns the
//! clocks, deconvolves and windows the impulse responses.
//!
//! - [`session`]: the measurement transaction with guaranteed restoration.
//! - [`capture_folder`]: the saved capture (audio, events, summary) and the
//!   steps from capture to analysis to measurement set.
//! - [`folder`]: loading older (v1) capture folders.
//! - [`set`]: analysed captures to a `MeasurementSet` (speaker names to
//!   channel codes).

pub mod bass;
pub mod capture_folder;
pub mod level;
pub mod folder;
pub mod session;
pub mod set;

use crate::{Cancel, ChannelStatus, Event, PositionReport, Source, SourceError};
use avrcal_capture::{CaptureConfig, Recorder};
use avrcal_denon::Denon;
use avrcal_dirac::DiracClient;
use avrcal_measurement::MeasurementSet;
use avrcal_measurement_dsp::AnalysisReport;
use capture_folder::{CaptureMeta, analyse_into, build_measurement_set, capture_input, write_capture_folder};
use session::{EventLog, SessionConfig, measure};
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

/// What [`ReceiverSweep`] measures with.
#[derive(Debug, Clone)]
pub struct ReceiverSweepConfig {
    /// Receiver IP; its DiracIO port is rediscovered for every position
    /// (it changes when the receiver restarts).
    pub host: IpAddr,
    /// Sweep volume (receiver master volume) in dB, see [`check_level`].
    pub level_db: f64,
    pub capture: CaptureConfig,
    /// UMIK-1 calibration file, applied when building the set.
    pub calibration: Option<PathBuf>,
    /// Calibration filter length in samples (the CLI default is 8192).
    pub cal_taps: usize,
    /// Capture folders are written to `work_dir/pos{N}`.
    pub work_dir: PathBuf,
    /// Per-speaker stimulus gains, `(speaker index, dB)` (from the level check).
    pub stimulus_gains: Vec<(i32, f64)>,
}

/// Measured level deviation and applied gain for one soloed MiniDSP output.
#[derive(Debug, Clone, PartialEq, serde::Serialize, ts_rs::TS)]
pub struct MiniDspLevelAdjustment {
    pub unit_id: String,
    pub unit_name: String,
    /// 0-based MiniDSP output index.
    pub output_index: usize,
    /// Channel label (e.g. `"SW1"`, `"SW2"`, `"FL_HF"`).
    pub label: String,
    /// AVR source channel feeding this output (e.g. `"SW1"`, `"FL"`).
    pub source_channel: String,
    /// Measured peak (dBFS) during the level probe.
    pub peak_dbfs: f64,
    /// Deviation (dB) relative to the main reference speaker (positive = louder than reference).
    pub deviation_db: f64,
    /// Output gain (dB) applied to this output on MiniDSP hardware (spare preset) or digitally.
    pub applied_gain_db: f64,
    /// True when `applied_gain_db` was written directly to the MiniDSP output.
    pub written_to_hardware: bool,
    /// 1-based MiniDSP preset slot when `written_to_hardware` is true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<u8>,
}

/// One run of the level check.
#[derive(Debug, Clone, serde::Serialize)]
pub struct LevelStep {
    pub level_db: f64,
    pub stimulus_gains: Vec<(i32, f64)>,
    /// Speaker names in slot order (the repeat is the last slot).
    pub slot_names: Vec<String>,
    /// Peak (dBFS) in each slot.
    pub slot_peaks: Vec<f64>,
    /// The next run, or done; `None` when the sweep did not complete.
    pub plan: Option<level::LevelPlan>,
    pub receiver_restored: Option<bool>,
    /// Why the run did not give slot peaks.
    pub failed: Option<String>,
    /// Where the capture was saved.
    pub capture: String,
    /// Per-output level deviations and gains for soloed MiniDSP outputs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub minidsp_levels: Vec<MiniDspLevelAdjustment>,
}

/// What one sweep session produced.
struct SweepRun {
    outcome: session::Outcome,
    log: EventLog,
    recording: avrcal_capture::Recording,
    meta: CaptureMeta,
}

/// Quietest sweep volume (receiver master volume, dB).
pub const MIN_LEVEL_DB: f64 = -80.0;
/// Loudest sweep volume accepted: a sanity limit. Measure at the volume you
/// usually listen at (bass balance depends on it), which is normally lower.
pub const MAX_LEVEL_DB: f64 = -10.0;

/// The sweep volume must be MIN_LEVEL_DB..=MAX_LEVEL_DB in 0.5 dB steps.
pub fn check_level(level_db: f64) -> Result<(), String> {
    if (MIN_LEVEL_DB..=MAX_LEVEL_DB).contains(&level_db) && (level_db * 2.0).fract() == 0.0 {
        Ok(())
    } else {
        Err(format!("level {level_db} dB: must be {MIN_LEVEL_DB}..{MAX_LEVEL_DB} in 0.5 dB steps"))
    }
}

/// What follows a sweep session: save the capture folder, analyse it, and
/// report. Never fails: a capture that cannot be saved or analysed is a
/// failed position, and the receiver's restore result is always reported.
pub fn finish_position(
    position: u32,
    folder: &std::path::Path,
    meta: &CaptureMeta,
    outcome: &session::Outcome,
    log: &EventLog,
    recording: &avrcal_capture::Recording,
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
    match capture_input(outcome, log, recording).and_then(|input| analyse_into(folder, &input)) {
        Ok((a, _)) => {
            report.channels = a
                .report
                .impulse_responses
                .iter()
                .filter_map(|ir| set::channel_code(&ir.name))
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

/// The receiver's sweep recorded with a USB mic, as a [`Source`].
pub struct ReceiverSweep {
    cfg: ReceiverSweepConfig,
    reports: BTreeMap<u32, AnalysisReport>,
    /// Raw AVR state prepared once for the entire session (held across pink-noise
    /// level check and all positions so we don't pay ~30 s of teardown/setup per step),
    /// restored cleanly on [`Self::restore_raw`] / [`Source::close`].
    saved_raw: Option<crate::avr_raw::RawAvrSaved>,
}

impl ReceiverSweep {
    pub fn new(cfg: ReceiverSweepConfig) -> Self {
        Self { cfg, reports: BTreeMap::new(), saved_raw: None }
    }

    /// Capture folder of a position.
    pub fn capture_folder(&self, position: u32) -> PathBuf {
        self.cfg.work_dir.join(format!("pos{position}"))
    }

    /// Receiver IP address.
    pub fn host(&self) -> IpAddr {
        self.cfg.host
    }

    /// Prepare raw AVR settings (room EQ, dynamic DSP, bass management, trims & distances)
    /// once per session, holding them across the pink-noise check and all positions.
    async fn ensure_raw_prepared(&mut self, on_event: &mut (dyn FnMut(Event) + Send)) -> Result<(), SourceError> {
        if self.saved_raw.is_some() {
            return Ok(());
        }
        let denon = Denon::new(self.cfg.host.to_string());
        on_event(Event::Log {
            line: format!("AVR {}: preparing raw measurement state (held until session ends)", self.cfg.host),
        });
        let opts = crate::avr_raw::RawBypassOptions { force_direct_sound_mode: false, disable_dirac_telnet: false };
        let saved = crate::avr_raw::prepare(&denon, opts, |line| on_event(Event::Log { line }))
            .await
            .map_err(failed)?;
        self.saved_raw = Some(saved);
        Ok(())
    }

    /// Take any held raw AVR state so a caller can run [`crate::avr_raw::restore`] in the background.
    pub fn take_raw_restore(&mut self) -> Option<(IpAddr, crate::avr_raw::RawAvrSaved)> {
        self.saved_raw.take().map(|saved| (self.cfg.host, saved))
    }

    /// Restore the AVR raw settings saved by [`Self::ensure_raw_prepared`], if held.
    pub async fn restore_raw(&mut self) -> Result<(), SourceError> {
        if let Some((host, saved)) = self.take_raw_restore() {
            let denon = Denon::new(host.to_string());
            crate::avr_raw::restore(&denon, &saved).await.map_err(failed)?;
        }
        Ok(())
    }

    /// Discover the receiver, start the mic, run one Dirac session at
    /// `level_db` with `gains`, and stop the mic.
    async fn run_session(
        &mut self,
        level_db: f64,
        gains: &[(i32, f64)],
        pink_probe_duration: Option<Duration>,
        on_event: &mut (dyn FnMut(Event) + Send),
        cancel: Cancel,
    ) -> Result<SweepRun, SourceError> {
        let host = self.cfg.host;
        check_level(level_db).map_err(failed)?;
        if *cancel.borrow() {
            return Err(SourceError::Cancelled);
        }
        let found = avrcal_discovery::discover(&avrcal_discovery::Options::for_host(host))
            .await
            .map_err(|e| failed(format!("discovery: {e}")))?;
        let rx = found.into_iter().next().ok_or_else(|| failed(format!("no receiver answered discovery at {host}")))?;
        let addr = rx.dirac_address().ok_or_else(|| failed(format!("{host} advertises no DiracIO port")))?;
        let dirac = DiracClient::connect(&addr).await.map_err(|e| failed(format!("{addr}: {e}")))?;
        let denon = Denon::new(host.to_string());
        on_event(Event::Log { line: format!("receiver {} ({addr})", rx.name.as_deref().unwrap_or("?")) });

        // Prepare Denon raw settings ONCE and keep them held across pink noise + all positions.
        self.ensure_raw_prepared(on_event).await?;

        // The microphone is delivering before the receiver is touched.
        let recorder = Recorder::start(&self.cfg.capture).map_err(|e| failed(format!("microphone: {e}")))?;
        let session = SessionConfig {
            level_db,
            stimulus_gains: gains.to_vec(),
            clean_bass: false, // managed at the session level by ReceiverSweep::saved_raw
            pink_probe_duration,
            ..SessionConfig::default()
        };
        if pink_probe_duration.is_some() {
            on_event(Event::Log { line: format!("Dirac pink-noise level check at {level_db} dB (Center/FL + Sub)") });
            on_event(Event::Progress { channel: "Pink noise".into(), step: 1 });
        }
        let mut log = EventLog::new();
        let outcome = {
            let fut = measure(&dirac, Some(&denon), &recorder, &session, &mut log, cancel);
            tokio::pin!(fut);
            let mut tick = tokio::time::interval(Duration::from_millis(100));
            loop {
                tokio::select! {
                    o = &mut fut => break o,
                    _ = tick.tick() => on_event(Event::Level { peak_dbfs: recorder.peak_dbfs() }),
                }
            }
        };
        let recording = recorder.stop();

        let meta = CaptureMeta {
            host: host.to_string(),
            dirac_address: addr,
            name: rx.name.clone(),
            model: rx.model.clone(),
            level_db,
            tool: concat!("avrcal-sources ", env!("CARGO_PKG_VERSION")).into(),
        };
        Ok(SweepRun { outcome, log, recording, meta })
    }

    async fn run_sweep(
        &mut self,
        level_db: f64,
        gains: &[(i32, f64)],
        on_event: &mut (dyn FnMut(Event) + Send),
        cancel: Cancel,
    ) -> Result<SweepRun, SourceError> {
        self.run_session(level_db, gains, None, on_event, cancel).await
    }

    /// Fast 1-pass pink-noise level check on Center (or FL) and Subwoofer (if present):
    /// plays ~2.5 s of DiracIO pink noise per probe speaker at `level_db` and settles in one
    /// pass via [`level::plan_probe_level`]. Falls back cleanly to a single-pass sweep probe
    /// if a receiver does not support `PinkNoiseStimulus`.
    pub async fn level_step(
        &mut self,
        step: u32,
        level_db: f64,
        gains: &[(i32, f64)],
        on_event: &mut (dyn FnMut(Event) + Send),
        cancel: Cancel,
    ) -> Result<LevelStep, SourceError> {
        // Measured live on Denon X3800H DiracIO: PinkNoiseStimulus is generated ~12.2 dB quieter
        // than LogSweepStimulus on both mains and subwoofers (-57.7 vs -45.5 dBFS on Center;
        // -45.2 vs -33.0 dBFS on Subwoofer 1 at the same MV).
        const PINK_TO_SWEEP_MARGIN_DB: f64 = 12.2;

        let SweepRun { outcome, log, recording, meta } =
            self.run_session(level_db, gains, Some(Duration::from_millis(2500)), on_event, cancel.clone()).await?;
        let folder = self.cfg.work_dir.join(format!("level{step}"));
        let _ = write_capture_folder(&folder, &meta, &outcome, &log, &recording);

        // If the receiver reports pink noise unsupported, fall back to a 1-pass sweep probe.
        if outcome.status != "captured"
            && outcome
                .error
                .as_deref()
                .is_some_and(|e| e.contains("not implemented") || e.contains("unavailable"))
        {
            on_event(Event::Log {
                line: "Receiver does not implement DiracIO pink noise; falling back to 1-pass sweep check".into(),
            });
            return self.level_step_sweep_fallback(step, level_db, gains, on_event, cancel).await;
        }

        let probe_names: Vec<String> = outcome.probe_windows.iter().map(|w| w.speaker_name.clone()).collect();
        let probe_indices: Vec<usize> = outcome.probe_windows.iter().map(|w| w.speaker_index).collect();
        let sub_probe_slot = outcome.probe_windows.iter().position(|w| w.is_sub);

        let mut result = LevelStep {
            level_db,
            stimulus_gains: gains.to_vec(),
            slot_names: if probe_names.is_empty() {
                outcome.snapshot.as_ref().map(|s| s.speakers.clone()).unwrap_or_default()
            } else {
                probe_names
            },
            slot_peaks: Vec::new(),
            plan: None,
            receiver_restored: outcome.receiver_restored,
            failed: None,
            capture: folder.display().to_string(),
            minidsp_levels: Vec::new(),
        };

        if outcome.status != "captured" || outcome.probe_windows.is_empty() {
            result.failed = Some(outcome.error.clone().unwrap_or_else(|| format!("pink-noise probe {}", outcome.status)));
            return Ok(result);
        }

        if let Some(err) = level::dead_mic_error(recording.summary.peak_dbfs, &recording.summary.stream.device) {
            result.failed = Some(err);
            return Ok(result);
        }
        let rate = recording.summary.stream.rate.max(1) as f64;
        // DiracIO StartStimuli has ~0.85 s startup silence before pink noise begins.
        let settle = (0.90 * rate).round() as usize;
        let mut peaks = Vec::with_capacity(outcome.probe_windows.len());
        for w in &outcome.probe_windows {
            let s0 = (w.start_frame as usize).saturating_add(settle).min(recording.samples.len());
            let s1 = (w.end_frame as usize).min(recording.samples.len());
            let slice = if s1 > s0 { &recording.samples[s0..s1] } else { &recording.samples[..] };
            let peak = slice.iter().fold(0.0f32, |m, &v| m.max(v.abs())) as f64;
            let dbfs = if peak > 1e-6 { 20.0 * peak.log10() } else { -120.0 };
            peaks.push((dbfs + PINK_TO_SWEEP_MARGIN_DB).min(0.0));
        }
        result.plan = Some(level::plan_probe_level(
            level_db,
            gains,
            &peaks,
            &probe_indices,
            sub_probe_slot,
            MAX_LEVEL_DB,
            true,
        ));
        result.slot_peaks = peaks;
        Ok(result)
    }

    async fn level_step_sweep_fallback(
        &mut self,
        step: u32,
        level_db: f64,
        gains: &[(i32, f64)],
        on_event: &mut (dyn FnMut(Event) + Send),
        cancel: Cancel,
    ) -> Result<LevelStep, SourceError> {
        let SweepRun { outcome, log, recording, meta } = self.run_sweep(level_db, gains, on_event, cancel).await?;
        let folder = self.cfg.work_dir.join(format!("level{step}-sweep"));
        let _ = write_capture_folder(&folder, &meta, &outcome, &log, &recording);
        let names: Vec<String> = outcome.snapshot.as_ref().map(|s| s.speakers.clone()).unwrap_or_default();
        let mut slot_names = names.clone();
        if let Some(first) = names.first() {
            slot_names.push(format!("{first} repeat"));
        }
        let mut result = LevelStep {
            level_db,
            stimulus_gains: gains.to_vec(),
            slot_names,
            slot_peaks: Vec::new(),
            plan: None,
            receiver_restored: outcome.receiver_restored,
            failed: None,
            capture: folder.display().to_string(),
            minidsp_levels: Vec::new(),
        };
        if let Some(err) = level::dead_mic_error(recording.summary.peak_dbfs, &recording.summary.stream.device) {
            result.failed = Some(err);
            return Ok(result);
        }
        let input = match capture_input(&outcome, &log, &recording) {
            Ok(i) => i,
            Err(e) => {
                result.failed = Some(outcome.error.clone().unwrap_or(e));
                return Ok(result);
            }
        };
        match avrcal_measurement_dsp::slot_peaks(&input.samples, input.sample_rate, input.trigger_frame as f64, &input.sweep, names.len() + 1, &avrcal_measurement_dsp::DriftConfig::default()) {
            Ok(p) => {
                let main_idx = names.iter().position(|n| n.eq_ignore_ascii_case("Center")).unwrap_or(0);
                let sub_idx = names.iter().enumerate().find(|(i, n)| *i != main_idx && n.to_ascii_lowercase().contains("sub")).map(|(i, _)| i);
                let mut probe_peaks = vec![p.get(main_idx).copied().unwrap_or(-96.0)];
                let mut probe_indices = vec![main_idx];
                let sub_slot = sub_idx.and_then(|si| {
                    p.get(si).copied().map(|pk| {
                        probe_peaks.push(pk);
                        probe_indices.push(si);
                        1usize
                    })
                });
                result.plan = Some(level::plan_probe_level(level_db, gains, &probe_peaks, &probe_indices, sub_slot, MAX_LEVEL_DB, true));
                result.slot_peaks = p;
            }
            Err(e) => result.failed = Some(e.to_string()),
        }
        Ok(result)
    }

    /// Measure positions at this volume and with these stimulus gains (from
    /// the level check).
    pub fn set_level(&mut self, level_db: f64, gains: Vec<(i32, f64)>) -> Result<(), SourceError> {
        check_level(level_db).map_err(failed)?;
        if let Some((i, g)) = gains.iter().find(|(_, g)| !(level::MIN_STIMULUS_GAIN_DB..=0.0).contains(g)) {
            return Err(failed(format!("stimulus gain {g} dB for speaker {i}: must be {}..0 dB", level::MIN_STIMULUS_GAIN_DB)));
        }
        self.cfg.level_db = level_db;
        self.cfg.stimulus_gains = gains;
        Ok(())
    }

    /// Forget a position (its capture folder stays on disk).
    pub fn remove_position(&mut self, position: u32) {
        self.reports.remove(&position);
    }
}

fn failed(e: impl std::fmt::Display) -> SourceError {
    SourceError::Failed(e.to_string())
}

impl Source for ReceiverSweep {
    async fn measure_position(
        &mut self,
        position: u32,
        on_event: &mut (dyn FnMut(Event) + Send),
        cancel: Cancel,
    ) -> Result<PositionReport, SourceError> {
        let run = self.run_sweep(self.cfg.level_db, &self.cfg.stimulus_gains.clone(), on_event, cancel).await?;
        let SweepRun { outcome, log, recording, meta } = run;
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
        let extra = serde_json::json!({
            "captures": self.reports.keys().map(|p| self.capture_folder(*p).display().to_string()).collect::<Vec<_>>()
        });
        build_measurement_set(&pairs, self.cfg.calibration.as_deref(), self.cfg.cal_taps, extra).map_err(failed)
    }

    async fn close(mut self) -> Result<(), SourceError> {
        self.restore_raw().await
    }
}
