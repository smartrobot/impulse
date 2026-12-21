//! The analysis chain: clock drift from the deconvolved first impulse and its
//! repeat, clock correction, a check that the corrected repeat lands on the
//! schedule, channel timing, impulse responses. Each stage runs only if the
//! previous one passed.

use serde::{Deserialize, Serialize};

use super::clock::{ClockCorrection, ResamplerConfig, correct_clock};
use super::drift::{DriftConfig, ImpulseDrift, impulse_drift};
use super::error::{AnalysisError, Result};
use super::impulse::{ImpulseResponse, IrWindow, extract_impulse_responses};
use super::reference::SweepInfo;
use super::timing::{ChannelTiming, Speaker, TimingConfig, channel_timing, deconvolve};

/// Everything the analysis needs; no file or JSON coupling.
#[derive(Debug, Clone)]
pub struct CaptureInput {
    /// Mono capture.
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    /// Capture frame at which playback was requested (`capture_frame_snapshot`).
    pub trigger_frame: u64,
    pub sweep: SweepInfo,
    /// Configured speakers in emission order; the front-left repeat follows them.
    pub speakers: Vec<Speaker>,
    /// Receiver stimulus gain per speaker, `(speaker index, dB)`, as played;
    /// a speaker not listed played at 0 dB. Each impulse response has its
    /// speaker's gain taken back out, so a test signal turned down at the
    /// receiver does not make the speaker look quieter.
    pub stimulus_gains_db: Vec<(i32, f64)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalysisConfig {
    pub drift: DriftConfig,
    pub resampler: ResamplerConfig,
    /// Largest distance, in samples, of the corrected repeat from its
    /// scheduled position.
    pub max_corrected_residual_samples: f64,
    pub timing: TimingConfig,
    pub ir_window: IrWindow,
}

impl Default for AnalysisConfig {
    fn default() -> Self {
        Self {
            drift: DriftConfig::default(),
            resampler: ResamplerConfig::default(),
            max_corrected_residual_samples: 0.25,
            timing: TimingConfig::default(),
            ir_window: IrWindow::default(),
        }
    }
}

/// Serializable result of a full analysis.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalysisReport {
    /// Drift measured on the raw capture.
    pub drift: ImpulseDrift,
    pub clock_correction: ClockCorrection,
    /// The same measurement on the corrected capture: its gap must match the
    /// schedule.
    pub corrected_drift: ImpulseDrift,
    pub channel_timing: ChannelTiming,
    pub impulse_responses: Vec<ImpulseResponse>,
    pub full_channel_alignment_verified: bool,
    pub limitations: Vec<String>,
}

/// Full analysis, with the corrected capture kept for export.
#[derive(Debug, Clone)]
pub struct CaptureAnalysis {
    pub report: AnalysisReport,
    /// Clock-corrected capture (float32, as written to WAV).
    pub corrected: Vec<f32>,
}

/// Run the whole chain. Fails at the first stage that does not pass.
pub fn analyze(input: &CaptureInput, cfg: &AnalysisConfig) -> Result<CaptureAnalysis> {
    input.sweep.validate()?;
    if input.speakers.is_empty() {
        return Err(AnalysisError::InvalidInput("no speakers configured".into()));
    }
    let raw: Vec<f64> = input.samples.iter().map(|&v| v as f64).collect();
    let slots = input.speakers.len() + 1;
    let trigger = input.trigger_frame as f64;
    let drift = impulse_drift(&deconvolve(&raw, input.sample_rate, &input.sweep)?, trigger, &input.sweep, slots, &cfg.drift)?;
    let corrected = correct_clock(&raw, input.sample_rate, drift.drift_ppm, &cfg.resampler)?;
    drop(raw);
    // The analysis reads the corrected capture back as float32 (as written to WAV).
    let corrected32: Vec<f32> = corrected.samples.iter().map(|&v| v as f32).collect();
    let info = corrected.info;
    drop(corrected.samples);
    let as64: Vec<f64> = corrected32.iter().map(|&v| v as f64).collect();
    let deconvolution = deconvolve(&as64, input.sample_rate, &input.sweep)?;
    drop(as64);
    let trigger_corrected = trigger / (1.0 + drift.drift_ppm / 1e6);
    let corrected_drift = impulse_drift(&deconvolution, trigger_corrected, &input.sweep, slots, &cfg.drift)?;
    let residual = corrected_drift.measured_gap_frames - corrected_drift.nominal_gap_frames;
    if residual.abs() > cfg.max_corrected_residual_samples {
        return Err(AnalysisError::CorrectedCheckFailed {
            reason: format!(
                "after correcting {:.3} ppm the repeat lands {residual:+.3} samples from its scheduled position (limit {})",
                drift.drift_ppm, cfg.max_corrected_residual_samples
            ),
            checks: Vec::new(),
        });
    }
    let timing = channel_timing(&deconvolution, trigger_corrected, &input.sweep, &input.speakers, &cfg.timing)?;
    let mut impulse_responses = extract_impulse_responses(&deconvolution, &timing, &cfg.ir_window)?;
    // The repeat slot (after the last speaker) is the first speaker again.
    for ir in &mut impulse_responses {
        let speaker = (ir.slot % input.speakers.len()) as i32;
        if let Some(&(_, g)) = input.stimulus_gains_db.iter().find(|(i, _)| *i == speaker) {
            let k = 10f64.powf(-g / 20.0);
            ir.samples.iter_mut().for_each(|v| *v = (*v as f64 * k) as f32);
            ir.stimulus_gain_db = g;
        }
    }
    Ok(CaptureAnalysis {
        report: AnalysisReport {
            drift,
            clock_correction: info,
            corrected_drift,
            channel_timing: timing,
            impulse_responses,
            full_channel_alignment_verified: false,
            limitations: vec![
                "Clock drift assumes the receiver's slot schedule (sweep length + gap, in its own samples) is exact.".into(),
                "The exponential sweep is reconstructed from metadata; the receiver's exact excitation is unverified."
                    .into(),
                "Dominant response peaks can be reflections; they are not guaranteed direct arrivals.".into(),
                "Impulse responses are scaled to a full-scale unit-gain sweep (with any receiver stimulus gain taken back out), not to SPL or microphone calibration."
                    .into(),
            ],
        },
        corrected: corrected32,
    })
}
