//! Whole-capture clock correction and the held-out re-check (port of
//! `audyssy/correction.py`).
//!
//! The capture is resampled once, as a whole, so that corrected frame `n`
//! samples the raw capture at position `n * (1 + ppm / 1e6)`. No per-speaker
//! shift, normalization or peak alignment is applied.
//!
//! The resampler is rubato's asynchronous sinc resampler. Its whole-clip
//! helper trims an integer startup delay, which leaves the output up to about
//! one sample off the ideal mapping. The mapping is therefore measured with a
//! calibration tone through the identical configuration, the integer part is
//! removed by padding, and the remaining constant offset is reported (and
//! required to stay below [`ResamplerConfig::max_offset_samples`]).

use rubato::audioadapter::Adapter;
use rubato::audioadapter_buffers::direct::SequentialSliceOfVecs;
use rubato::{Async, FixedAsync, Resampler, SincInterpolationParameters, SincInterpolationType, WindowFunction};
use serde::{Deserialize, Serialize};

use super::dsp::{bandpass_zero_phase, py_int, round_half_even};
use super::error::{AnalysisError, Result};
use super::reference::{ReferenceCheck, find_repeated_reference};

/// rubato sinc resampler settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResamplerConfig {
    pub sinc_len: usize,
    pub oversampling_factor: usize,
    pub chunk_size: usize,
    /// Largest accepted residual constant offset of the corrected timebase.
    pub max_offset_samples: f64,
}

impl Default for ResamplerConfig {
    fn default() -> Self {
        Self { sinc_len: 256, oversampling_factor: 1024, chunk_size: 8192, max_offset_samples: 0.01 }
    }
}

/// The clock-corrected capture.
#[derive(Debug, Clone)]
pub struct CorrectedCapture {
    pub samples: Vec<f64>,
    pub info: ClockCorrection,
}

/// Metadata of the correction (serializable part of [`CorrectedCapture`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClockCorrection {
    pub resampler: String,
    pub sinc_len: usize,
    pub oversampling_factor: usize,
    /// Relative cutoff of the anti-aliasing filter (1.0 = Nyquist).
    pub cutoff_relative_to_nyquist: f64,
    pub input_frames: usize,
    pub output_frames: usize,
    pub sample_rate: u32,
    pub drift_ppm: f64,
    pub input_frames_per_output_frame: f64,
    /// Measured constant offset that remains: corrected frame `n` samples raw
    /// position `n * scale + timebase_offset_samples`.
    pub timebase_offset_samples: f64,
    pub per_channel_peak_alignment_applied: bool,
}

/// Resample the whole capture so that output frame `n` samples input position
/// `n * (1 + drift_ppm / 1e6)` (`correction.correct_clock`).
pub fn correct_clock(samples: &[f64], sample_rate: u32, drift_ppm: f64, cfg: &ResamplerConfig) -> Result<CorrectedCapture> {
    if samples.is_empty() || !samples.iter().all(|v| v.is_finite()) || sample_rate == 0 {
        return Err(AnalysisError::InvalidInput(
            "clock correction requires finite, nonempty mono audio and a sample rate".into(),
        ));
    }
    if !drift_ppm.is_finite() || drift_ppm.abs() > 2000.0 {
        return Err(AnalysisError::DriftOutOfBounds { drift_ppm, limit_ppm: 2000.0 });
    }
    let scale = 1.0 + drift_ppm / 1e6;
    let mut resampler = make_resampler(scale, cfg)?;
    let cutoff = resampler.cutoff().unwrap_or(f32::NAN) as f64;

    // Calibrate the raw mapping out[n] <-> in[n * scale + d0], then choose
    // `pad` leading zeros and `skip` leading outputs so that
    // skip * scale + d0 - pad ~ 0. The integer part goes into `pad`; the
    // fraction is cancelled by skip * (scale - 1), which steps in increments
    // of |scale - 1| (so the residual is at most |scale - 1| / 2).
    let d0 = measure_offset(&mut resampler, scale, Shift { pad: 0, skip: 0 })?;
    let shift = choose_shift(d0, scale)?;
    let residual = measure_offset(&mut resampler, scale, shift)?;
    if residual.is_nan() || residual.abs() > cfg.max_offset_samples {
        return Err(AnalysisError::Resampler(format!(
            "timebase offset {residual:.5} samples after calibration exceeds {} samples",
            cfg.max_offset_samples
        )));
    }
    let output_frames = (samples.len() as f64 / scale).round() as usize;
    let out = run(&mut resampler, samples, shift, output_frames)?;
    Ok(CorrectedCapture {
        samples: out,
        info: ClockCorrection {
            resampler: "rubato 5 Async sinc, BlackmanHarris2 window, cubic interpolation".into(),
            sinc_len: cfg.sinc_len,
            oversampling_factor: cfg.oversampling_factor,
            cutoff_relative_to_nyquist: cutoff,
            input_frames: samples.len(),
            output_frames,
            sample_rate,
            drift_ppm,
            input_frames_per_output_frame: scale,
            timebase_offset_samples: residual,
            per_channel_peak_alignment_applied: false,
        },
    })
}

fn make_resampler(scale: f64, cfg: &ResamplerConfig) -> Result<Async<f64>> {
    let params = SincInterpolationParameters::new(cfg.sinc_len, WindowFunction::BlackmanHarris2)
        .oversampling_factor(cfg.oversampling_factor)
        .interpolation(SincInterpolationType::Cubic);
    Async::<f64>::new_sinc(1.0 / scale, 1.0, &params, cfg.chunk_size, 1, FixedAsync::Input)
        .map_err(|e| AnalysisError::Resampler(e.to_string()))
}

/// Leading zeros fed to the resampler and leading outputs dropped.
#[derive(Debug, Clone, Copy)]
struct Shift {
    pad: usize,
    skip: usize,
}

/// Largest number of leading outputs dropped to cancel the fractional offset.
const MAX_SKIP: usize = 480_000;

fn choose_shift(d0: f64, scale: f64) -> Result<Shift> {
    let eps = scale - 1.0;
    let target = (-d0).rem_euclid(1.0);
    let skip = if eps > 0.0 {
        (target / eps).round()
    } else if eps < 0.0 {
        ((target - 1.0) / eps).round()
    } else {
        0.0
    };
    let skip = if skip.is_finite() && skip >= 0.0 && skip <= MAX_SKIP as f64 { skip as usize } else { 0 };
    let pad = (skip as f64 * scale + d0).round();
    if pad < 0.0 {
        return Err(AnalysisError::Resampler(format!("unexpected resampler offset {d0:.4} samples")));
    }
    Ok(Shift { pad: pad as usize, skip })
}

/// Resample `x` preceded by `shift.pad` zeros (and followed by enough zeros to
/// flush the filter) and keep `out_len` frames after dropping `shift.skip`.
fn run(r: &mut Async<f64>, x: &[f64], shift: Shift, out_len: usize) -> Result<Vec<f64>> {
    const TAIL: usize = 4096;
    let mut padded = Vec::with_capacity(x.len() + shift.pad + TAIL);
    padded.resize(shift.pad, 0.0);
    padded.extend_from_slice(x);
    padded.resize(padded.len() + TAIL, 0.0);
    let n = padded.len();
    let input = vec![padded];
    let adapter = SequentialSliceOfVecs::new(&input, 1, n).map_err(|e| AnalysisError::Resampler(e.to_string()))?;
    let out = r.process_all(&adapter, n, None).map_err(|e| AnalysisError::Resampler(e.to_string()))?;
    if out.frames() < shift.skip + out_len {
        return Err(AnalysisError::Resampler(format!(
            "resampler produced {} frames, {} needed",
            out.frames(),
            shift.skip + out_len
        )));
    }
    Ok((shift.skip..shift.skip + out_len).map(|i| out.read_sample(0, i).unwrap_or(0.0)).collect())
}

/// Measure `d` in `out[n] = in[n * scale + d]` with a calibration tone, by
/// a least-squares sine fit over the middle of the output.
fn measure_offset(r: &mut Async<f64>, scale: f64, shift: Shift) -> Result<f64> {
    let w = 2.0 * std::f64::consts::PI * 0.0213; // ~1 kHz at 48 kHz, well inside the passband
    let n = 60_000;
    let tone: Vec<f64> = (0..n).map(|i| (w * i as f64).sin()).collect();
    let out_len = (n as f64 / scale) as usize;
    let y = run(r, &tone, shift, out_len)?;
    // Least-squares fit y ~ a sin(ph) + b cos(ph) (exact normal equations, so
    // the non-integer number of periods does not bias the phase).
    let (mut ss, mut sc, mut cc, mut ys, mut yc) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (k, &v) in y.iter().enumerate().take(out_len - 5000).skip(5000) {
        let (sn, cs) = (w * k as f64 * scale).sin_cos();
        ss += sn * sn;
        sc += sn * cs;
        cc += cs * cs;
        ys += v * sn;
        yc += v * cs;
    }
    let det = ss * cc - sc * sc;
    let a = (ys * cc - yc * sc) / det;
    let b = (yc * ss - ys * sc) / det;
    Ok(b.atan2(a) / w)
}

/// One held-out re-check in the corrected domain (`clock-correction.json` `reference_checks`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CorrectedReferenceCheck {
    pub first_frame: u64,
    pub repeat_frame: f64,
    pub residual_samples: f64,
    pub correlation: f64,
    pub used_for_clock_estimate: bool,
}

/// Outcome of a passed corrected re-check.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CorrectedCheck {
    pub reference_checks: Vec<CorrectedReferenceCheck>,
    pub held_out_template_count: usize,
    pub assumed_reference_separation_seconds: f64,
}

/// Thresholds of the re-check; `Default` is `correction.py`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecheckConfig {
    /// Original matches with at least this correlation are re-checked.
    pub include_correlation: f64,
    /// A re-check match must reach this correlation (else an error).
    pub minimum_correlation: f64,
    /// Matches at or above this were used for the clock estimate.
    pub strong_correlation: f64,
    pub search_before_seconds: f64,
    pub search_after_seconds: f64,
    pub max_residual_samples: f64,
    pub min_checks: usize,
    pub band_hz: (f64, f64),
}

impl Default for RecheckConfig {
    fn default() -> Self {
        Self {
            include_correlation: 0.9,
            minimum_correlation: 0.85,
            strong_correlation: 0.98,
            search_before_seconds: 0.02,
            search_after_seconds: 0.52,
            max_residual_samples: 1.0,
            min_checks: 3,
            band_hz: (200.0, 10000.0),
        }
    }
}

/// Re-find every reasonably correlated template in the corrected capture at
/// exactly the assumed separation, including held-out templates that did not
/// enter the clock estimate (`correction.correct_capture`).
pub fn recheck_corrected(corrected: &[f64], reference: &ReferenceCheck, cfg: &RecheckConfig) -> Result<CorrectedCheck> {
    let rate = reference.sample_rate as f64;
    let scale = reference.input_frames_per_output_frame();
    let filtered = bandpass_zero_phase(corrected, rate, cfg.band_hz.0, cfg.band_hz.1)?;
    let expected = reference.assumed_separation_seconds * rate;
    let template_len = (reference.sample_rate / 2) as usize;
    let mut checks = Vec::new();
    for original in &reference.matches {
        if original.correlation < cfg.include_correlation {
            continue;
        }
        let first = round_half_even(original.template_start_frame as f64 / scale) as i64;
        let second = first as f64 + expected;
        let lo = py_int(second - cfg.search_before_seconds * rate);
        let hi = py_int(second + cfg.search_after_seconds * rate);
        if first < 0 || first as usize + template_len > filtered.len() || lo < 0 || hi as usize > filtered.len() {
            return Err(AnalysisError::WindowOutsideRecording {
                what: format!("corrected re-check of the template at frame {}", original.template_start_frame),
                start: lo,
                end: hi,
                len: filtered.len(),
            });
        }
        let template = &filtered[first as usize..first as usize + template_len];
        let m = find_repeated_reference(&filtered, template, lo as usize, hi as usize, cfg.minimum_correlation)
            .map_err(|e| match e {
                AnalysisError::WeakCorrelation { correlation, minimum, .. } => AnalysisError::WeakCorrelation {
                    what: format!("corrected re-check of the template at frame {}", original.template_start_frame),
                    correlation,
                    minimum,
                },
                other => other,
            })?;
        checks.push(CorrectedReferenceCheck {
            first_frame: first as u64,
            repeat_frame: m.capture_frame,
            residual_samples: m.capture_frame - second,
            correlation: m.normalized_correlation,
            used_for_clock_estimate: original.correlation >= cfg.strong_correlation,
        });
    }
    let holdouts = checks.iter().filter(|c| !c.used_for_clock_estimate).count();
    let reason = if checks.len() < cfg.min_checks {
        Some(format!("{} re-checks, {} required", checks.len(), cfg.min_checks))
    } else if holdouts == 0 {
        Some("no held-out template to validate the correction".to_string())
    } else {
        checks
            .iter()
            .find(|c| c.residual_samples.is_nan() || c.residual_samples.abs() > cfg.max_residual_samples)
            .map(|bad| {
                format!(
                    "template at corrected frame {} is off by {:.3} samples (limit {})",
                    bad.first_frame, bad.residual_samples, cfg.max_residual_samples
                )
            })
    };
    if let Some(reason) = reason {
        return Err(AnalysisError::CorrectedCheckFailed { reason, checks });
    }
    Ok(CorrectedCheck {
        reference_checks: checks,
        held_out_template_count: holdouts,
        assumed_reference_separation_seconds: expected / rate,
    })
}
