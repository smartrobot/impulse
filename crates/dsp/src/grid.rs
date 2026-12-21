//! Frequency grids, dB/phase conversions, interpolation, and fractional delay.

use crate::error::{DspError, Result};
use crate::fft::{irfft, next_power_of_two, rfft};
use rustfft::num_complex::Complex64;
use std::f64::consts::PI;

/// Floor used when converting near-zero amplitude/power to dB.
pub const DB_FLOOR_AMPLITUDE: f64 = 1e-15;

/// Convert linear amplitude to decibels (`20 * log10(a)`), floored safely.
#[inline]
pub fn amplitude_to_db(amp: f64) -> f64 {
    20.0 * amp.abs().max(DB_FLOOR_AMPLITUDE).log10()
}

/// Convert linear power (`|H|^2`) to decibels (`10 * log10(p)`), floored safely.
#[inline]
pub fn power_to_db(power: f64) -> f64 {
    10.0 * power.max(DB_FLOOR_AMPLITUDE * DB_FLOOR_AMPLITUDE).log10()
}

/// Convert decibels to linear amplitude (`10^(db / 20)`).
#[inline]
pub fn db_to_amplitude(db: f64) -> f64 {
    10.0_f64.powf(db / 20.0)
}

/// Convert decibels to linear power (`10^(db / 10)`).
#[inline]
pub fn db_to_power(db: f64) -> f64 {
    10.0_f64.powf(db / 10.0)
}

/// Wrap an angle in degrees into `(-180, 180]`.
#[inline]
pub fn wrap_degrees(deg: f64) -> f64 {
    let mut w = (deg + 180.0).rem_euclid(360.0) - 180.0;
    if w <= -180.0 {
        w += 360.0;
    }
    w
}

/// Frequency at index `index` on a logarithmic grid starting at `start_hz` with `ppo` points per octave.
#[inline]
pub fn log_grid_frequency(start_hz: f64, ppo: f64, index: usize) -> f64 {
    start_hz * 2.0_f64.powf(index as f64 / ppo)
}

/// Generate a logarithmic frequency grid from `start_hz` up to `end_hz` (inclusive ceiling)
/// with `ppo` points per octave.
pub fn log_frequency_grid(start_hz: f64, end_hz: f64, ppo: f64) -> Result<Vec<f64>> {
    if !(start_hz > 0.0 && end_hz >= start_hz && ppo > 0.0 && start_hz.is_finite() && end_hz.is_finite() && ppo.is_finite()) {
        return Err(DspError::InvalidInput(format!(
            "invalid log grid: start={start_hz}, end={end_hz}, ppo={ppo}"
        )));
    }
    let octaves = (end_hz / start_hz).log2();
    let count = (octaves * ppo).floor() as usize + 1;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        out.push(log_grid_frequency(start_hz, ppo, i));
    }
    Ok(out)
}

/// Log-frequency linear interpolation of `(freqs, values)` evaluated at `query_freqs`.
///
/// Values outside the input frequency range are clamped to the endpoints.
pub fn interpolate_log_freq(freqs: &[f64], values: &[f64], query_freqs: &[f64]) -> Result<Vec<f64>> {
    if freqs.len() != values.len() || freqs.is_empty() {
        return Err(DspError::InvalidInput("freqs and values must be non-empty and have equal length".into()));
    }
    if freqs.windows(2).any(|w| !(w[0] > 0.0 && w[1] > w[0])) || !freqs[0].is_finite() || freqs[0] <= 0.0 {
        return Err(DspError::InvalidInput("freqs must be strictly positive and ascending".into()));
    }
    let log_x: Vec<f64> = freqs.iter().map(|f| f.log2()).collect();
    let mut out = Vec::with_capacity(query_freqs.len());
    for &q in query_freqs {
        if !(q > 0.0 && q.is_finite()) {
            return Err(DspError::InvalidInput(format!("query frequency must be positive, got {q}")));
        }
        if q <= freqs[0] {
            out.push(values[0]);
            continue;
        }
        let last = freqs.len() - 1;
        if q >= freqs[last] {
            out.push(values[last]);
            continue;
        }
        let lq = q.log2();
        let hi = match log_x.binary_search_by(|v| v.total_cmp(&lq)) {
            Ok(idx) => {
                out.push(values[idx]);
                continue;
            }
            Err(idx) => idx,
        };
        let lo = hi - 1;
        let t = (lq - log_x[lo]) / (log_x[hi] - log_x[lo]);
        out.push(values[lo] + t * (values[hi] - values[lo]));
    }
    Ok(out)
}

/// Monotone cubic Hermite (Fritsch-Carlson PCHIP) interpolation in log-frequency space.
///
/// Produces smooth curves with zero overshoot between control points; clamps outside `[freqs[0], freqs[last]]`.
pub fn interpolate_pchip_log_freq(freqs: &[f64], values: &[f64], query_freqs: &[f64]) -> Result<Vec<f64>> {
    if freqs.len() != values.len() || freqs.is_empty() {
        return Err(DspError::InvalidInput("freqs and values must be non-empty and have equal length".into()));
    }
    if freqs.len() <= 2 {
        return interpolate_log_freq(freqs, values, query_freqs);
    }
    if freqs.windows(2).any(|w| !(w[0] > 0.0 && w[1] > w[0])) || !freqs[0].is_finite() || freqs[0] <= 0.0 {
        return Err(DspError::InvalidInput("freqs must be strictly positive and ascending".into()));
    }

    let n = freqs.len();
    let x: Vec<f64> = freqs.iter().map(|f| f.log2()).collect();
    let mut h = Vec::with_capacity(n - 1);
    let mut delta = Vec::with_capacity(n - 1);
    for i in 0..(n - 1) {
        let hi = x[i + 1] - x[i];
        h.push(hi);
        delta.push((values[i + 1] - values[i]) / hi);
    }

    let mut d = vec![0.0_f64; n];
    for i in 1..(n - 1) {
        if delta[i - 1] * delta[i] > 0.0 {
            let w1 = 2.0 * h[i] + h[i - 1];
            let w2 = h[i] + 2.0 * h[i - 1];
            d[i] = (w1 + w2) / (w1 / delta[i - 1] + w2 / delta[i]);
        }
    }
    // One-sided shape-preserving endpoint slopes.
    let endpoint = |h0: f64, h1: f64, d0: f64, d1: f64| -> f64 {
        let mut slope = ((2.0 * h0 + h1) * d0 - h0 * d1) / (h0 + h1);
        if slope.signum() != d0.signum() {
            slope = 0.0;
        } else if d0.signum() != d1.signum() && slope.abs() > 3.0 * d0.abs() {
            slope = 3.0 * d0;
        }
        slope
    };
    d[0] = endpoint(h[0], h[1], delta[0], delta[1]);
    d[n - 1] = endpoint(h[n - 2], h[n - 3], delta[n - 2], delta[n - 3]);

    let mut out = Vec::with_capacity(query_freqs.len());
    for &q in query_freqs {
        if !(q > 0.0 && q.is_finite()) {
            return Err(DspError::InvalidInput(format!("query frequency must be positive, got {q}")));
        }
        if q <= freqs[0] {
            out.push(values[0]);
            continue;
        }
        if q >= freqs[n - 1] {
            out.push(values[n - 1]);
            continue;
        }
        let lq = q.log2();
        let hi_idx = match x.binary_search_by(|v| v.total_cmp(&lq)) {
            Ok(idx) => {
                out.push(values[idx]);
                continue;
            }
            Err(idx) => idx,
        };
        let i = hi_idx - 1;
        let hi_len = h[i];
        let t = (lq - x[i]) / hi_len;
        let t2 = t * t;
        let t3 = t2 * t;
        let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
        let h10 = t3 - 2.0 * t2 + t;
        let h01 = -2.0 * t3 + 3.0 * t2;
        let h11 = t3 - t2;
        out.push(h00 * values[i] + h10 * hi_len * d[i] + h01 * values[i + 1] + h11 * hi_len * d[i + 1]);
    }
    Ok(out)
}

/// Apply a fractional-sample time delay (positive delays shift right / later in time)
/// via a frequency-domain linear phase ramp.
pub fn fractional_delay(samples: &[f64], delay_samples: f64) -> Result<Vec<f64>> {
    if samples.is_empty() {
        return Ok(Vec::new());
    }
    if !delay_samples.is_finite() {
        return Err(DspError::InvalidInput("delay_samples must be finite".into()));
    }
    let n = next_power_of_two(samples.len().max(2));
    let mut spec = rfft(samples, n)?;
    let factor = -2.0 * PI * delay_samples / n as f64;
    for (k, bin) in spec.iter_mut().enumerate() {
        if k == 0 {
            continue;
        }
        if k == n / 2 {
            // Real-valued Nyquist projection of e^{-j * pi * delay_samples}.
            *bin = Complex64::new(bin.re * (PI * delay_samples).cos(), 0.0);
            continue;
        }
        let angle = factor * k as f64;
        *bin *= Complex64::new(angle.cos(), angle.sin());
    }
    let mut delayed = irfft(&spec, n)?;
    delayed.truncate(samples.len());
    Ok(delayed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractional_delay_shifts_impulse_accurately() {
        let mut ir = vec![0.0; 256];
        ir[64] = 1.0;
        let shifted = fractional_delay(&ir, 3.5).unwrap();
        // Peak energy should sit symmetrically at samples 67 and 68.
        assert!((shifted[67] - shifted[68]).abs() < 1e-10);
        assert!(shifted[67] > 0.6);
    }

    #[test]
    fn log_interpolation_is_exact_on_log_linear_slope() {
        let freqs: [f64; 4] = [20.0, 200.0, 2000.0, 20000.0];
        // -1 dB per octave relative to 20 Hz
        let vals: Vec<f64> = freqs.iter().map(|f| -(f / 20.0).log2()).collect();
        let query = [40.0, 80.0, 1000.0];
        let got = interpolate_log_freq(&freqs, &vals, &query).unwrap();
        for (&q, &v) in query.iter().zip(got.iter()) {
            let expected = -(q / 20.0).log2();
            assert!((v - expected).abs() < 1e-12);
        }
    }

    #[test]
    fn pchip_interpolates_without_overshoot() {
        let freqs: [f64; 5] = [20.0, 60.0, 100.0, 500.0, 20000.0];
        let vals = [6.0, 6.0, 0.0, 0.0, 0.0];
        let query = log_frequency_grid(20.0, 20000.0, 24.0).unwrap();
        let got = interpolate_pchip_log_freq(&freqs, &vals, &query).unwrap();
        assert!(got.iter().all(|&v| (-1e-12..=6.0 + 1e-12).contains(&v)), "overshoot detected");
    }
}
