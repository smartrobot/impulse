//! Acoustic time, phase, correlation, and decay analysis building blocks:
//! - FFT cross-correlation with sub-sample lag estimation
//! - Step response
//! - Hilbert analytic envelope & Energy Time Curve (ETC)
//! - Schroeder reverse-integrated Energy Decay Curve (EDC) & EDT / T20 / T30
//! - Phase unwrapping & group delay
//! - Cumulative Spectral Decay (CSD / Waterfall) slices

use crate::error::{DspError, Result};
use crate::fft::{fft_in_place, ifft_in_place, irfft, next_power_of_two, rfft};
use crate::grid::{DB_FLOOR_AMPLITUDE, amplitude_to_db, power_to_db};
use crate::window::{WindowKind, peak_index, taper_weight};
use rustfft::num_complex::Complex64;
use serde::{Deserialize, Serialize};

/// Result of an FFT cross-correlation between two signals.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
pub struct CrossCorrelationResult {
    /// Integer lag in samples where `b` best aligns with `a` (positive => `b` arrives later than `a`).
    pub lag_samples: isize,
    /// Parabolically interpolated sub-sample lag.
    pub interpolated_lag_samples: f64,
    /// Lag in milliseconds (`interpolated_lag_samples / sample_rate * 1000`).
    pub lag_ms: f64,
    /// Normalized peak correlation in `[-1.0, 1.0]`.
    pub normalized_peak: f64,
    /// Polarity of the best correlation (`1` = same, `-1` = inverted).
    pub polarity: i8,
}

/// FFT cross-correlation finding the lag of `b` relative to `a` (within optional `max_lag_samples`).
pub fn cross_correlate(
    a: &[f64],
    b: &[f64],
    sample_rate: f64,
    max_lag_samples: Option<usize>,
) -> Result<CrossCorrelationResult> {
    if a.is_empty() || b.is_empty() {
        return Err(DspError::InvalidInput("cross_correlate inputs must be non-empty".into()));
    }
    if !(sample_rate > 0.0 && sample_rate.is_finite()) {
        return Err(DspError::InvalidInput("sample_rate must be positive".into()));
    }
    let len = a.len() + b.len() - 1;
    let n = next_power_of_two(len.max(2));
    let sa = rfft(a, n)?;
    let sb = rfft(b, n)?;
    // R_ab[lag] = sum_t a[t] * b[t + lag]  =>  IFFT(conj(A) * B)
    let xspec: Vec<Complex64> = sa.into_iter().zip(sb).map(|(ca, cb)| ca.conj() * cb).collect();
    let corr = irfft(&xspec, n)?;

    let energy_a: f64 = a.iter().map(|x| x * x).sum();
    let energy_b: f64 = b.iter().map(|x| x * x).sum();
    let norm = (energy_a * energy_b).sqrt().max(DB_FLOOR_AMPLITUDE);

    let max_lag = max_lag_samples.unwrap_or(n / 2 - 1).min(n / 2 - 1) as isize;
    let sample_at = |lag: isize| -> f64 {
        let idx = lag.rem_euclid(n as isize) as usize;
        corr[idx]
    };

    let mut best_lag = 0isize;
    let mut best_val = sample_at(0);
    for lag in -max_lag..=max_lag {
        let v = sample_at(lag);
        if v.abs() > best_val.abs() {
            best_val = v;
            best_lag = lag;
        }
    }

    // Sub-sample parabolic refinement around best_lag using signed correlation aligned to peak polarity.
    let sign = if best_val >= 0.0 { 1.0 } else { -1.0 };
    let y0 = sample_at(best_lag - 1) * sign;
    let y1 = best_val * sign;
    let y2 = sample_at(best_lag + 1) * sign;
    let denom = y0 - 2.0 * y1 + y2;
    let delta = if denom.abs() > 1e-18 { (0.5 * (y0 - y2) / denom).clamp(-0.5, 0.5) } else { 0.0 };
    let interp_lag = best_lag as f64 + delta;

    Ok(CrossCorrelationResult {
        lag_samples: best_lag,
        interpolated_lag_samples: interp_lag,
        lag_ms: (interp_lag / sample_rate) * 1000.0,
        normalized_peak: (best_val / norm).clamp(-1.0, 1.0),
        polarity: if best_val >= 0.0 { 1 } else { -1 },
    })
}

/// Cumulative step response of an impulse response, optionally normalized to peak magnitude `1.0`.
pub fn step_response(ir: &[f64], normalize: bool) -> Result<Vec<f64>> {
    if ir.is_empty() {
        return Err(DspError::InvalidInput("impulse response must not be empty".into()));
    }
    let mut out = Vec::with_capacity(ir.len());
    let mut acc = 0.0;
    let mut peak = 0.0_f64;
    for &x in ir {
        acc += x;
        peak = peak.max(acc.abs());
        out.push(acc);
    }
    if normalize && peak > DB_FLOOR_AMPLITUDE {
        for v in &mut out {
            *v /= peak;
        }
    }
    Ok(out)
}

/// Hilbert analytic envelope (`|ir + j * H(ir)|`).
pub fn hilbert_envelope(ir: &[f64]) -> Result<Vec<f64>> {
    if ir.is_empty() {
        return Err(DspError::InvalidInput("impulse response must not be empty".into()));
    }
    let n = next_power_of_two(ir.len().max(2));
    let mut buf: Vec<Complex64> = Vec::with_capacity(n);
    for &x in ir {
        buf.push(Complex64::new(x, 0.0));
    }
    buf.resize(n, Complex64::new(0.0, 0.0));
    fft_in_place(&mut buf)?;
    // Analytic signal multiplier: keep DC & Nyquist, double positive freqs, zero negative freqs.
    for item in buf.iter_mut().take(n / 2).skip(1) {
        *item *= 2.0;
    }
    for item in buf.iter_mut().skip(n / 2 + 1) {
        *item = Complex64::new(0.0, 0.0);
    }
    ifft_in_place(&mut buf)?;
    Ok(buf[..ir.len()].iter().map(|c| c.norm()).collect())
}

/// Energy Time Curve (ETC) in dB relative to the peak envelope (`0 dB` at peak).
pub fn etc_db(ir: &[f64]) -> Result<Vec<f64>> {
    let env = hilbert_envelope(ir)?;
    let peak = env.iter().copied().fold(0.0_f64, f64::max).max(DB_FLOOR_AMPLITUDE);
    Ok(env.into_iter().map(|v| amplitude_to_db(v / peak)).collect())
}

/// Schroeder reverse-integrated Energy Decay Curve (EDC) and RT60 decay estimates.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
pub struct SchroederDecay {
    pub edc_db: Vec<f64>,
    pub edt_s: Option<f64>,
    pub t20_s: Option<f64>,
    pub t30_s: Option<f64>,
}

/// Compute the Schroeder Energy Decay Curve (starting at the IR peak) and linear-fit EDT / T20 / T30.
pub fn schroeder_edc(ir: &[f64], sample_rate: f64) -> Result<SchroederDecay> {
    if ir.is_empty() {
        return Err(DspError::InvalidInput("impulse response must not be empty".into()));
    }
    if !(sample_rate > 0.0 && sample_rate.is_finite()) {
        return Err(DspError::InvalidInput("sample_rate must be positive".into()));
    }
    let pk = peak_index(ir)?;
    let tail = &ir[pk..];
    let mut rev_energy = vec![0.0_f64; tail.len()];
    let mut acc = 0.0;
    for i in (0..tail.len()).rev() {
        acc += tail[i] * tail[i];
        rev_energy[i] = acc;
    }
    let total = rev_energy[0].max(DB_FLOOR_AMPLITUDE * DB_FLOOR_AMPLITUDE);
    let edc_db: Vec<f64> = rev_energy.into_iter().map(|e| power_to_db(e / total)).collect();

    let fit_rt60 = |start_db: f64, end_db: f64| -> Option<f64> {
        let mut sx = 0.0;
        let mut sy = 0.0;
        let mut sxx = 0.0;
        let mut sxy = 0.0;
        let mut count = 0usize;
        for (i, &db) in edc_db.iter().enumerate() {
            if db <= start_db && db >= end_db {
                let t = i as f64 / sample_rate;
                sx += t;
                sy += db;
                sxx += t * t;
                sxy += t * db;
                count += 1;
            }
        }
        if count < 2 {
            return None;
        }
        let n = count as f64;
        let denom = n * sxx - sx * sx;
        if denom.abs() < 1e-18 {
            return None;
        }
        let slope = (n * sxy - sx * sy) / denom; // dB / sec (negative)
        if slope < -1e-6 { Some(-60.0 / slope) } else { None }
    };

    Ok(SchroederDecay {
        edt_s: fit_rt60(0.0, -10.0),
        t20_s: fit_rt60(-5.0, -25.0),
        t30_s: fit_rt60(-5.0, -35.0),
        edc_db,
    })
}

/// Unwrap wrapped phase in degrees (`(-180, 180]`) into a continuous phase curve.
pub fn unwrap_phase_deg(phase_deg: &[f64]) -> Vec<f64> {
    if phase_deg.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(phase_deg.len());
    out.push(phase_deg[0]);
    let mut offset = 0.0;
    for i in 1..phase_deg.len() {
        let mut diff = phase_deg[i] - phase_deg[i - 1];
        while diff > 180.0 {
            diff -= 360.0;
            offset -= 360.0;
        }
        while diff < -180.0 {
            diff += 360.0;
            offset += 360.0;
        }
        out.push(phase_deg[i] + offset);
    }
    out
}

/// Group delay in milliseconds (`-d(phase_rad) / d(2*pi*f) * 1000`) from `(freqs_hz, phase_deg)`.
pub fn group_delay_ms(freqs_hz: &[f64], phase_deg: &[f64]) -> Result<Vec<f64>> {
    if freqs_hz.len() != phase_deg.len() || freqs_hz.len() < 2 {
        return Err(DspError::InvalidInput("group_delay_ms requires at least 2 (freq, phase) points".into()));
    }
    let unwrapped = unwrap_phase_deg(phase_deg);
    let n = freqs_hz.len();
    let mut gd = Vec::with_capacity(n);
    for i in 0..n {
        let (df, dphi_deg) = if i == 0 {
            (freqs_hz[1] - freqs_hz[0], unwrapped[1] - unwrapped[0])
        } else if i == n - 1 {
            (freqs_hz[n - 1] - freqs_hz[n - 2], unwrapped[n - 1] - unwrapped[n - 2])
        } else {
            (freqs_hz[i + 1] - freqs_hz[i - 1], unwrapped[i + 1] - unwrapped[i - 1])
        };
        if df.abs() < 1e-12 {
            gd.push(0.0);
        } else {
            // tau_sec = -(dphi_rad / (2*pi*df)) = -(dphi_deg / (360 * df))
            gd.push(-(dphi_deg / (360.0 * df)) * 1000.0);
        }
    }
    Ok(gd)
}

/// Cumulative Spectral Decay (CSD / Waterfall) matrix.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
pub struct WaterfallResult {
    pub freqs_hz: Vec<f64>,
    pub slice_times_ms: Vec<f64>,
    /// `slices_db[slice_idx][freq_idx]` in dB.
    pub slices_db: Vec<Vec<f64>>,
}

/// Compute Cumulative Spectral Decay (CSD) slices by advancing a left-tapered window
/// across `slice_times_ms` after the impulse peak.
pub fn csd_waterfall(
    ir: &[f64],
    sample_rate: f64,
    slice_times_ms: &[f64],
    window_ms: f64,
    freqs_hz: &[f64],
) -> Result<WaterfallResult> {
    if ir.is_empty() || slice_times_ms.is_empty() || freqs_hz.is_empty() {
        return Err(DspError::InvalidInput("ir, slice_times_ms, and freqs_hz must be non-empty".into()));
    }
    if !(sample_rate > 0.0 && window_ms > 0.0) {
        return Err(DspError::InvalidInput("sample_rate and window_ms must be positive".into()));
    }
    let pk = peak_index(ir)?;
    let win_samples = ((window_ms * 1e-3 * sample_rate).round() as usize).max(16);
    let rise_samples = ((2.0e-3 * sample_rate).round() as usize).max(4).min(win_samples / 4);
    let fft_len = next_power_of_two(win_samples.max(2048));
    let bin_hz = sample_rate / fft_len as f64;
    let nyquist = sample_rate * 0.5;

    let mut slices_db = Vec::with_capacity(slice_times_ms.len());
    let mut buf = vec![0.0_f64; fft_len];

    for &t_ms in slice_times_ms {
        buf.fill(0.0);
        let start = (pk as isize + (t_ms * 1e-3 * sample_rate).round() as isize).max(0) as usize;
        for (i, slot) in buf.iter_mut().enumerate().take(win_samples) {
            let src = start + i;
            if src >= ir.len() {
                break;
            }
            let w_left = if i < rise_samples {
                taper_weight(WindowKind::Hann, i as f64 / rise_samples as f64)
            } else {
                1.0
            };
            let w_right = taper_weight(WindowKind::Tukey25, 1.0 - (i as f64 / (win_samples - 1) as f64));
            *slot = ir[src] * w_left * w_right;
        }
        let spec = rfft(&buf, fft_len)?;
        let last = spec.len() - 1;
        let mut row = Vec::with_capacity(freqs_hz.len());
        for &hz in freqs_hz {
            let pos = hz.clamp(0.0, nyquist) / bin_hz;
            let lo = (pos.floor() as usize).min(last);
            let hi = (lo + 1).min(last);
            let frac = pos - lo as f64;
            let c = spec[lo] * (1.0 - frac) + spec[hi] * frac;
            row.push(amplitude_to_db(c.norm()));
        }
        slices_db.push(row);
    }

    Ok(WaterfallResult {
        freqs_hz: freqs_hz.to_vec(),
        slice_times_ms: slice_times_ms.to_vec(),
        slices_db,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::{fractional_delay, wrap_degrees};

    #[test]
    fn cross_correlate_finds_sub_sample_lag_and_polarity() {
        let mut a = vec![0.0; 256];
        a[40] = 1.0;
        let mut b = fractional_delay(&a, 6.25).unwrap();
        for x in &mut b {
            *x = -*x;
        }
        let res = cross_correlate(&a, &b, 48000.0, Some(64)).unwrap();
        assert_eq!(res.polarity, -1);
        assert!((res.interpolated_lag_samples - 6.25).abs() < 0.15, "got {}", res.interpolated_lag_samples);
    }

    #[test]
    fn group_delay_recovers_pure_time_delay() {
        // Linear 10 Hz frequency steps: phase step for 2.5 ms is 9 deg (< 180 deg, no aliasing).
        let freqs: Vec<f64> = (1..=500).map(|k| k as f64 * 10.0).collect();
        let delay_ms = 2.5;
        let phase: Vec<f64> = freqs.iter().map(|&f| wrap_degrees(-360.0 * f * (delay_ms * 1e-3))).collect();
        let gd = group_delay_ms(&freqs, &phase).unwrap();
        for &v in &gd {
            assert!((v - delay_ms).abs() < 1e-6, "expected {delay_ms} ms, got {v}");
        }
    }

    #[test]
    fn schroeder_edc_estimates_known_exponential_rt60() {
        use std::f64::consts::PI;
        // An exponential envelope exp(-ln(1000) * t / rt60) decays 60 dB in rt60 seconds.
        let fs = 48000.0;
        let rt60_true = 0.4;
        let n = (fs * 0.6) as usize;
        let ir: Vec<f64> = (0..n)
            .map(|i| {
                let t = i as f64 / fs;
                (-6.907755278982137 * t / rt60_true).exp() * (2.0 * PI * 500.0 * t).cos()
            })
            .collect();
        let dec = schroeder_edc(&ir, fs).unwrap();
        let t20 = dec.t20_s.unwrap();
        assert!((t20 - rt60_true).abs() < 0.03, "expected ~{rt60_true}s, got {t20}s");
    }
}
