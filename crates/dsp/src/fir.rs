//! FIR synthesis from frequency-domain curves, FFT convolution, and regularized deconvolution.

use crate::error::{DspError, Result};
use crate::fft::{irfft, next_power_of_two, rfft};
use crate::grid::{DB_FLOOR_AMPLITUDE, db_to_amplitude, db_to_power, interpolate_log_freq};
use crate::phase::minimum_phase_spectrum;
use crate::window::{WindowKind, taper_weight};
use rustfft::num_complex::Complex64;
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

/// Phase mode used when synthesizing a time-domain FIR filter from a frequency-domain curve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum FirPhaseMode {
    /// Causal minimum-phase FIR via the real cepstrum.
    MinPhase,
    /// Zero-phase shifted to `taps / 2` (symmetric linear-phase FIR).
    LinearPhase,
    /// Preserve the explicit `(mag_db, phase_deg)` complex spectrum (shifted to `center_tap` if requested).
    Complex,
}

/// Convolution output length mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum ConvolveMode {
    /// Full linear convolution (`a.len() + b.len() - 1`).
    Full,
    /// Same length as `a` (starting at index 0 — standard causal FIR application).
    Causal,
    /// Centered slice of length `a.len()` (matches centered linear-phase kernels).
    Same,
}

/// Synthesize a time-domain FIR filter of length `taps` from a frequency-domain curve.
///
/// - `freqs_hz` must be strictly ascending positive frequencies.
/// - `phase_deg` is only required for [`FirPhaseMode::Complex`].
/// - `window` optionally tapers the truncated FIR edges (`Hann`, `Blackman`, `Tukey25`, or `Rectangular`).
#[allow(clippy::too_many_arguments)]
pub fn synthesize_fir(
    freqs_hz: &[f64],
    mag_db: &[f64],
    phase_deg: Option<&[f64]>,
    sample_rate: f64,
    taps: usize,
    mode: FirPhaseMode,
    window: Option<WindowKind>,
) -> Result<Vec<f64>> {
    if freqs_hz.len() != mag_db.len() || freqs_hz.is_empty() {
        return Err(DspError::InvalidInput("freqs_hz and mag_db must be non-empty and equal length".into()));
    }
    if !(sample_rate > 0.0 && sample_rate.is_finite()) {
        return Err(DspError::InvalidInput("sample_rate must be positive".into()));
    }
    if taps < 2 {
        return Err(DspError::InvalidInput(format!("taps must be >= 2, got {taps}")));
    }
    if matches!(mode, FirPhaseMode::Complex) {
        let p = phase_deg.ok_or_else(|| DspError::InvalidInput("phase_deg is required for complex FIR mode".into()))?;
        if p.len() != freqs_hz.len() {
            return Err(DspError::InvalidInput("phase_deg must match freqs_hz length".into()));
        }
    }

    // Use a dense working FFT (at least 4x taps, min 4096) so cepstrum/time aliasing is negligible.
    let fft_len = next_power_of_two((taps * 4).max(4096));
    let half = fft_len / 2 + 1;
    let bin_hz = sample_rate / fft_len as f64;

    // Query frequencies for bins 1..half (bin 0 = DC clamped to first curve point).
    let mut query = Vec::with_capacity(half - 1);
    for k in 1..half {
        query.push(k as f64 * bin_hz);
    }
    let interp_db = interpolate_log_freq(freqs_hz, mag_db, &query)?;
    let mut mags = Vec::with_capacity(half);
    mags.push(db_to_amplitude(mag_db[0]));
    for db in interp_db {
        mags.push(db_to_amplitude(db));
    }

    let full_ir = match mode {
        FirPhaseMode::MinPhase => {
            let spec = minimum_phase_spectrum(&mags, fft_len)?;
            irfft(&spec, fft_len)?
        }
        FirPhaseMode::LinearPhase => {
            let delay = (taps - 1) as f64 * 0.5;
            let mut spec = Vec::with_capacity(half);
            for (k, &m) in mags.iter().enumerate() {
                if k == 0 {
                    spec.push(Complex64::new(m, 0.0));
                } else if k == fft_len / 2 {
                    spec.push(Complex64::new(m * (PI * delay).cos(), 0.0));
                } else {
                    let angle = -2.0 * PI * k as f64 * delay / fft_len as f64;
                    spec.push(Complex64::new(m * angle.cos(), m * angle.sin()));
                }
            }
            irfft(&spec, fft_len)?
        }
        FirPhaseMode::Complex => {
            let phase = phase_deg.unwrap();
            let cos_in: Vec<f64> = phase.iter().map(|d| d.to_radians().cos()).collect();
            let sin_in: Vec<f64> = phase.iter().map(|d| d.to_radians().sin()).collect();
            let cos_q = interpolate_log_freq(freqs_hz, &cos_in, &query)?;
            let sin_q = interpolate_log_freq(freqs_hz, &sin_in, &query)?;
            let mut spec = Vec::with_capacity(half);
            spec.push(Complex64::new(mags[0], 0.0));
            for k in 1..half {
                let rad = sin_q[k - 1].atan2(cos_q[k - 1]);
                let m = mags[k];
                if k == fft_len / 2 {
                    spec.push(Complex64::new(m * rad.cos(), 0.0));
                } else {
                    spec.push(Complex64::new(m * rad.cos(), m * rad.sin()));
                }
            }
            irfft(&spec, fft_len)?
        }
    };

    let mut fir = full_ir[..taps].to_vec();
    let win = window.unwrap_or(WindowKind::Hann);
    if !matches!(win, WindowKind::Rectangular) {
        match mode {
            FirPhaseMode::MinPhase | FirPhaseMode::Complex => {
                // One-sided right-edge taper preserving sample 0..end without attenuating the causal onset.
                for (i, sample) in fir.iter_mut().enumerate() {
                    let u = 1.0 - (i as f64 / (taps - 1) as f64);
                    *sample *= taper_weight(win, u);
                }
            }
            FirPhaseMode::LinearPhase => {
                // Symmetric window around the center tap.
                let half_span = (taps - 1) as f64 * 0.5;
                for (i, sample) in fir.iter_mut().enumerate() {
                    let dist = (i as f64 - half_span).abs() / half_span.max(1.0);
                    let u = (1.0 - dist).clamp(0.0, 1.0);
                    *sample *= taper_weight(win, u);
                }
            }
        }
    }
    Ok(fir)
}

/// Fast FFT linear convolution of `a` and `b`.
pub fn convolve(a: &[f64], b: &[f64], mode: ConvolveMode) -> Result<Vec<f64>> {
    if a.is_empty() || b.is_empty() {
        return Err(DspError::InvalidInput("convolution inputs must be non-empty".into()));
    }
    let full_len = a.len() + b.len() - 1;
    let n = next_power_of_two(full_len.max(2));
    let sa = rfft(a, n)?;
    let sb = rfft(b, n)?;
    let prod: Vec<Complex64> = sa.into_iter().zip(sb).map(|(x, y)| x * y).collect();
    let full = irfft(&prod, n)?;

    Ok(match mode {
        ConvolveMode::Full => full[..full_len].to_vec(),
        ConvolveMode::Causal => full[..a.len()].to_vec(),
        ConvolveMode::Same => {
            let start = (b.len() - 1) / 2;
            full[start..start + a.len()].to_vec()
        }
    })
}

/// Frequency-domain Tikhonov-regularized deconvolution: `H = (S * conj(R)) / (|R|^2 + reg)`.
pub fn deconvolve_regularized(
    signal: &[f64],
    reference: &[f64],
    reg_db: f64,
    fft_len: Option<usize>,
) -> Result<Vec<f64>> {
    if signal.is_empty() || reference.is_empty() {
        return Err(DspError::InvalidInput("signal and reference must be non-empty".into()));
    }
    let n = fft_len.unwrap_or_else(|| next_power_of_two(signal.len().max(reference.len()).max(2)));
    let s = rfft(signal, n)?;
    let r = rfft(reference, n)?;
    let reg_sq = db_to_power(reg_db).max(DB_FLOOR_AMPLITUDE * DB_FLOOR_AMPLITUDE);
    let out_spec: Vec<Complex64> = s
        .into_iter()
        .zip(r)
        .map(|(cs, cr)| (cs * cr.conj()) / (cr.norm_sqr() + reg_sq))
        .collect();
    irfft(&out_spec, n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::biquad::{FilterKind, cascade_response, rbj_biquad};
    use crate::fft::impulse_frequency_response;
    use crate::grid::log_frequency_grid;

    #[test]
    fn synthesize_min_phase_fir_matches_peq_magnitude() {
        let freqs = log_frequency_grid(20.0, 20000.0, 48.0).unwrap();
        let bq = rbj_biquad(FilterKind::Peaking { freq_hz: 1000.0, q: 1.5, gain_db: -6.0 }, 48000.0).unwrap();
        let (target_db, _) = cascade_response(&[bq], &freqs, 48000.0).unwrap();

        let fir = synthesize_fir(&freqs, &target_db, None, 48000.0, 2048, FirPhaseMode::MinPhase, Some(WindowKind::Tukey25)).unwrap();
        assert_eq!(fir.len(), 2048);

        let fr = impulse_frequency_response(&fir, 48000.0, Some(8192), Some((20.0, 20000.0, 48.0))).unwrap();
        let idx_1k = fr.freqs_hz.iter().position(|&f| f >= 1000.0).unwrap();
        assert!((fr.mag_db[idx_1k] - (-6.0)).abs() < 0.15, "got {} dB at 1kHz", fr.mag_db[idx_1k]);
    }

    #[test]
    fn convolve_and_deconvolve_roundtrip() {
        let a = [1.0, 0.5, -0.25, 0.0, 0.0, 0.0, 0.0, 0.0];
        let b = [1.0, -0.5];
        let y = convolve(&a, &b, ConvolveMode::Full).unwrap();
        assert!((y[0] - 1.0).abs() < 1e-12);
        assert!((y[1] - 0.0).abs() < 1e-12);
        assert!((y[2] - (-0.5)).abs() < 1e-12);
        assert!((y[3] - 0.125).abs() < 1e-12);

        let back = deconvolve_regularized(&y, &b, -120.0, Some(64)).unwrap();
        for i in 0..3 {
            assert!((back[i] - a[i]).abs() < 1e-4, "idx {i}: {} vs {}", back[i], a[i]);
        }
    }
}
