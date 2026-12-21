//! Clock drift from the deconvolved first-speaker impulse and its repeat.
//!
//! The receiver plays every speaker's sweep one fixed stride apart (sweep
//! length + gap, in its own samples) and repeats the first speaker in the
//! last slot. Its start time is not reliable (about 1.2 s after the request
//! on an AVR-X3800H), so nothing here depends on it: the first impulse is
//! found in the data, the repeat is expected `(slots - 1)` strides later, and
//! the only thing that moves it is the ppm difference between the receiver's
//! clock and the mic's.
//!
//! The delay between the two impulses is the maximum-likelihood delay: the
//! `d` maximising `Re sum X(f) exp(j 2 pi f d)` over a band, with `X` the
//! cross-spectrum of the two impulse windows. Deconvolution concentrates
//! each sweep into one impulse (high SNR); comparing whole windows instead
//! of single peaks is not fooled by reflections; and the clock error's
//! slight smearing of each impulse is identical in both, so it cancels.

use realfft::RealFftPlanner;
use rustfft::num_complex::Complex;
use serde::{Deserialize, Serialize};

use super::error::{AnalysisError, Result};
use super::reference::SweepInfo;
use super::timing::Deconvolution;

/// Windows, band and limits of [`impulse_drift`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DriftConfig {
    /// The first impulse is searched this long after the trigger (the
    /// receiver's start latency plus the sound's travel time), and never
    /// more than one slot stride.
    pub first_search_seconds: f64,
    /// The repeat is searched this far either side of its expected position.
    pub repeat_search_seconds: f64,
    /// Impulse window before and after its peak.
    pub window_seconds: (f64, f64),
    /// Band used for the delay and the spectral comparison.
    pub band_hz: (f64, f64),
    /// Normalised correlation of the two impulses required.
    pub min_correlation: f64,
    /// Largest accepted clock drift.
    pub max_drift_ppm: f64,
}

impl Default for DriftConfig {
    fn default() -> Self {
        Self {
            first_search_seconds: 4.0,
            repeat_search_seconds: 0.05,
            window_seconds: (0.005, 0.06),
            band_hz: (200.0, 10000.0),
            min_correlation: 0.8,
            max_drift_ppm: 2000.0,
        }
    }
}

/// Result of [`impulse_drift`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImpulseDrift {
    /// Index of the first impulse in the deconvolved response.
    pub first_impulse_index: usize,
    /// Index of the repeat's peak.
    pub repeat_impulse_index: usize,
    /// Measured first-to-repeat gap, frames (sub-sample).
    pub measured_gap_frames: f64,
    /// The gap the schedule defines, frames at the capture rate.
    pub nominal_gap_frames: f64,
    /// `(measured / nominal - 1) * 1e6`: positive when the capture clock is
    /// slow relative to the receiver's (the gap reads longer).
    pub drift_ppm: f64,
    /// Normalised correlation of the two impulses at the fitted delay.
    pub correlation: f64,
    /// First impulse peak over the deconvolved noise before playback, dB.
    pub impulse_snr_db: f64,
    /// RMS magnitude difference of the two impulses over the band, dB,
    /// weighted by their energy: how repeatable the measurement was.
    pub spectral_mismatch_db: f64,
}

fn argmax_abs(x: &[f64]) -> usize {
    let mut best = 0;
    let mut v = f64::MIN;
    for (i, &s) in x.iter().enumerate() {
        if s.abs() > v {
            v = s.abs();
            best = i;
        }
    }
    best
}

/// Golden-section maximisation of `f` on `[lo, hi]`.
fn golden_max(f: impl Fn(f64) -> f64, mut lo: f64, mut hi: f64, tol: f64) -> f64 {
    let g = (5f64.sqrt() - 1.0) / 2.0;
    let mut c = hi - g * (hi - lo);
    let mut d = lo + g * (hi - lo);
    let (mut fc, mut fd) = (f(c), f(d));
    while hi - lo > tol {
        if fc > fd {
            hi = d;
            d = c;
            fd = fc;
            c = hi - g * (hi - lo);
            fc = f(c);
        } else {
            lo = c;
            c = d;
            fc = fd;
            d = lo + g * (hi - lo);
            fd = f(d);
        }
    }
    (lo + hi) / 2.0
}

/// Delay of `w1` relative to `w0` in samples (maximum-likelihood, see the
/// module docs), the normalised correlation there, and the spectral mismatch.
fn ml_delay(w0: &[f64], w1: &[f64], rate: f64, band: (f64, f64)) -> (f64, f64, f64) {
    let n = (w0.len().max(w1.len()) * 4).next_power_of_two();
    let mut planner = RealFftPlanner::<f64>::new();
    let fwd = planner.plan_fft_forward(n);
    let inv = planner.plan_fft_inverse(n);
    let spectrum = |w: &[f64]| {
        let mut buf = vec![0.0; n];
        buf[..w.len()].copy_from_slice(w);
        let mut out = fwd.make_output_vec();
        fwd.process(&mut buf, &mut out).expect("FFT sizes match");
        out
    };
    let (a, b) = (spectrum(w0), spectrum(w1));
    let cross: Vec<Complex<f64>> = a.iter().zip(&b).map(|(x, y)| y * x.conj()).collect();
    // Coarse delay: the circular cross-correlation's peak.
    let mut spec = cross.clone();
    let mut corr = vec![0.0; n];
    inv.process(&mut spec, &mut corr).expect("FFT sizes match");
    let k = corr.iter().enumerate().fold((0, f64::MIN), |m, (i, &v)| if v > m.1 { (i, v) } else { m }).0;
    let coarse = if k < n / 2 { k as f64 } else { k as f64 - n as f64 };
    let bins: Vec<(f64, Complex<f64>, f64, f64)> = (0..cross.len())
        .map(|i| (i as f64 * rate / n as f64, i))
        .filter(|(f, _)| *f >= band.0 && *f <= band.1)
        .map(|(f, i)| (f, cross[i], a[i].norm(), b[i].norm()))
        .collect();
    let score = |d: f64| -> f64 {
        bins.iter()
            .map(|(f, x, _, _)| {
                let ph = 2.0 * std::f64::consts::PI * f * d / rate;
                x.re * ph.cos() - x.im * ph.sin()
            })
            .sum()
    };
    let d = golden_max(score, coarse - 1.0, coarse + 1.0, 1e-6);
    let e0: f64 = bins.iter().map(|(_, _, m0, _)| m0 * m0).sum();
    let e1: f64 = bins.iter().map(|(_, _, _, m1)| m1 * m1).sum();
    let correlation = if e0 > 0.0 && e1 > 0.0 { score(d) / (e0 * e1).sqrt() } else { 0.0 };
    let (mut wsum, mut acc) = (0.0, 0.0);
    for (_, _, m0, m1) in &bins {
        if *m0 > 0.0 && *m1 > 0.0 {
            let w = m0 * m1;
            let diff = 20.0 * (m1 / m0).log10();
            wsum += w;
            acc += w * diff * diff;
        }
    }
    let mismatch = if wsum > 0.0 { (acc / wsum).sqrt() } else { f64::INFINITY };
    (d, correlation, mismatch)
}

/// Index of the first impulse in a deconvolved capture: the largest value
/// within `first_search_seconds` (and under one slot stride) after the
/// trigger's impulse position.
pub fn first_impulse(deconvolution: &Deconvolution, trigger_frame: f64, sweep: &SweepInfo, cfg: &DriftConfig) -> Result<usize> {
    let h = &deconvolution.response;
    let rate = deconvolution.sample_rate as f64;
    let lo = (trigger_frame.max(0.0) as usize) + deconvolution.sweep_len - 1;
    // Never reach into the next slot, or a later speaker could be taken for the first.
    let search = (cfg.first_search_seconds * rate).min(0.95 * sweep.slot_stride_seconds() * rate);
    let hi = lo + search as usize;
    if hi > h.len() {
        return Err(AnalysisError::WindowOutsideRecording { what: "first impulse search".into(), start: lo as i64, end: hi as i64, len: h.len() });
    }
    Ok(lo + argmax_abs(&h[lo..hi]))
}

/// Peak (dBFS) of the raw capture in each of `slots` slots. The slots are
/// placed from the first impulse found in the data (the receiver's start
/// time is not reliable), one schedule stride apart.
pub fn slot_peaks(samples: &[f32], sample_rate: u32, trigger_frame: f64, sweep: &SweepInfo, slots: usize, cfg: &DriftConfig) -> Result<Vec<f64>> {
    let x: Vec<f64> = samples.iter().map(|&v| v as f64).collect();
    let dec = super::timing::deconvolve(&x, sample_rate, sweep)?;
    let first = first_impulse(&dec, trigger_frame, sweep, cfg)?;
    // The sweep of the first slot began about here (impulse = start + sweep_len - 1;
    // back off 10 ms for the sound's travel time and the window edge).
    let start = (first + 1).saturating_sub(dec.sweep_len + (0.01 * sample_rate as f64) as usize);
    let stride = sweep.slot_stride_seconds() * sample_rate as f64;
    Ok((0..slots)
        .map(|k| {
            let a = (start as f64 + k as f64 * stride) as usize;
            let b = ((start as f64 + (k + 1) as f64 * stride) as usize).min(samples.len());
            let peak = samples.get(a..b).map_or(0.0, |w| w.iter().fold(0.0f32, |m, v| m.max(v.abs())));
            20.0 * (peak.max(1e-12) as f64).log10()
        })
        .collect())
}

/// Clock drift from a deconvolved capture: the first impulse after
/// `trigger_frame`, its repeat `slots - 1` strides later, their
/// maximum-likelihood delay, and the gap against the schedule.
pub fn impulse_drift(
    deconvolution: &Deconvolution,
    trigger_frame: f64,
    sweep: &SweepInfo,
    slots: usize,
    cfg: &DriftConfig,
) -> Result<ImpulseDrift> {
    sweep.validate()?;
    if slots < 2 {
        return Err(AnalysisError::InvalidInput("the schedule needs the first slot and its repeat".into()));
    }
    let h = &deconvolution.response;
    let rate = deconvolution.sample_rate as f64;
    let outside = |what: &str, start: i64, end: i64| AnalysisError::WindowOutsideRecording {
        what: what.into(),
        start,
        end,
        len: h.len(),
    };
    // An impulse for a sweep starting at frame f lands at f + sweep_len - 1.
    let first = first_impulse(deconvolution, trigger_frame, sweep, cfg)?;
    let nominal_gap = (slots - 1) as f64 * sweep.slot_stride_seconds() * rate;
    let r = (cfg.repeat_search_seconds * rate) as usize;
    let expected = first + nominal_gap.round() as usize;
    if expected + r >= h.len() || expected < r {
        return Err(outside("repeat impulse search", expected as i64 - r as i64, (expected + r) as i64));
    }
    let repeat = expected - r + argmax_abs(&h[expected - r..expected + r]);
    let (pre, post) = ((cfg.window_seconds.0 * rate) as usize, (cfg.window_seconds.1 * rate) as usize);
    if first < pre || repeat + post > h.len() {
        return Err(outside("impulse windows", first as i64 - pre as i64, (repeat + post) as i64));
    }
    let w0 = &h[first - pre..first + post];
    let w1 = &h[repeat - pre..repeat + post];
    let (delay, correlation, spectral_mismatch_db) = ml_delay(w0, w1, rate, cfg.band_hz);
    if correlation < cfg.min_correlation {
        return Err(AnalysisError::WeakCorrelation {
            what: "first impulse vs its repeat".into(),
            correlation,
            minimum: cfg.min_correlation,
        });
    }
    let measured_gap = (repeat - first) as f64 + delay;
    let drift_ppm = (measured_gap / nominal_gap - 1.0) * 1e6;
    if drift_ppm.abs() > cfg.max_drift_ppm {
        return Err(AnalysisError::DriftOutOfBounds { drift_ppm, limit_ppm: cfg.max_drift_ppm });
    }
    let noise_end = (trigger_frame.max(0.0) as usize + deconvolution.sweep_len - 1).min(first.saturating_sub(pre));
    let noise_start = deconvolution.sweep_len.min(noise_end);
    let noise = if noise_end > noise_start {
        (h[noise_start..noise_end].iter().map(|v| v * v).sum::<f64>() / (noise_end - noise_start) as f64).sqrt()
    } else {
        0.0
    };
    let impulse_snr_db = if noise > 0.0 { 20.0 * (h[first].abs() / noise).log10() } else { f64::INFINITY };
    Ok(ImpulseDrift {
        first_impulse_index: first,
        repeat_impulse_index: repeat,
        measured_gap_frames: measured_gap,
        nominal_gap_frames: nominal_gap,
        drift_ppm,
        correlation,
        impulse_snr_db,
        spectral_mismatch_db,
    })
}
