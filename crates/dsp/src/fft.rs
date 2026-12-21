//! Real and complex FFT primitives in `f64`.

use crate::error::{DspError, Result};
use realfft::RealFftPlanner;
use rustfft::FftPlanner;
use rustfft::num_complex::Complex64;

/// Smallest power of two greater than or equal to `n` (at least 1).
pub fn next_power_of_two(n: usize) -> usize {
    if n <= 1 { 1 } else { n.next_power_of_two() }
}

/// Forward real FFT returning the non-negative half-spectrum of length `fft_len / 2 + 1`.
///
/// Zero-pads or truncates `samples` to `fft_len`. `fft_len` must be non-zero and even.
pub fn rfft(samples: &[f64], fft_len: usize) -> Result<Vec<Complex64>> {
    if fft_len == 0 || !fft_len.is_multiple_of(2) {
        return Err(DspError::InvalidInput(format!("rfft length must be a positive even integer, got {fft_len}")));
    }
    let mut planner = RealFftPlanner::<f64>::new();
    let plan = planner.plan_fft_forward(fft_len);
    let mut input = vec![0.0_f64; fft_len];
    let copy_len = samples.len().min(fft_len);
    input[..copy_len].copy_from_slice(&samples[..copy_len]);
    let mut output = plan.make_output_vec();
    let mut scratch = plan.make_scratch_vec();
    plan.process_with_scratch(&mut input, &mut output, &mut scratch)
        .map_err(|e| DspError::InvalidInput(format!("rfft failed: {e}")))?;
    Ok(output)
}

/// Inverse real FFT from the non-negative half-spectrum (length `fft_len / 2 + 1`),
/// normalized by `1 / fft_len`.
pub fn irfft(spectrum: &[Complex64], fft_len: usize) -> Result<Vec<f64>> {
    if fft_len == 0 || !fft_len.is_multiple_of(2) {
        return Err(DspError::InvalidInput(format!("irfft length must be a positive even integer, got {fft_len}")));
    }
    let expected = fft_len / 2 + 1;
    if spectrum.len() != expected {
        return Err(DspError::InvalidInput(format!(
            "irfft spectrum length {} does not match fft_len / 2 + 1 = {expected}",
            spectrum.len()
        )));
    }
    let mut planner = RealFftPlanner::<f64>::new();
    let plan = planner.plan_fft_inverse(fft_len);
    let mut input = spectrum.to_vec();
    // RealFFT requires DC and Nyquist imaginary components to be zero.
    input[0].im = 0.0;
    input[expected - 1].im = 0.0;
    let mut output = plan.make_output_vec();
    let mut scratch = plan.make_scratch_vec();
    plan.process_with_scratch(&mut input, &mut output, &mut scratch)
        .map_err(|e| DspError::InvalidInput(format!("irfft failed: {e}")))?;
    let scale = 1.0 / fft_len as f64;
    for x in &mut output {
        *x *= scale;
    }
    Ok(output)
}

/// In-place forward complex FFT.
pub fn fft_in_place(buffer: &mut [Complex64]) -> Result<()> {
    if buffer.is_empty() {
        return Err(DspError::InvalidInput("fft buffer must not be empty".into()));
    }
    let mut planner = FftPlanner::<f64>::new();
    let plan = planner.plan_fft_forward(buffer.len());
    plan.process(buffer);
    Ok(())
}

/// In-place inverse complex FFT, normalized by `1 / buffer.len()`.
pub fn ifft_in_place(buffer: &mut [Complex64]) -> Result<()> {
    if buffer.is_empty() {
        return Err(DspError::InvalidInput("ifft buffer must not be empty".into()));
    }
    let len = buffer.len();
    let mut planner = FftPlanner::<f64>::new();
    let plan = planner.plan_fft_inverse(len);
    plan.process(buffer);
    let scale = 1.0 / len as f64;
    for c in buffer {
        *c *= scale;
    }
    Ok(())
}

/// Linear frequency-response evaluation of an impulse response on its FFT bins.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, ts_rs::TS)]
pub struct FrequencyResponse {
    pub freqs_hz: Vec<f64>,
    pub mag_db: Vec<f64>,
    pub phase_deg: Vec<f64>,
}

/// Compute magnitude (dB) and wrapped phase (degrees) from an impulse response,
/// optionally resampled onto a logarithmic frequency grid.
pub fn impulse_frequency_response(
    ir: &[f64],
    sample_rate: f64,
    fft_len: Option<usize>,
    log_grid: Option<(f64, f64, f64)>,
) -> Result<FrequencyResponse> {
    if ir.is_empty() {
        return Err(DspError::InvalidInput("impulse response must not be empty".into()));
    }
    if !(sample_rate > 0.0 && sample_rate.is_finite()) {
        return Err(DspError::InvalidInput("sample_rate must be positive and finite".into()));
    }
    let n = fft_len.unwrap_or_else(|| next_power_of_two(ir.len().max(1024)));
    let spec = rfft(ir, n)?;
    let bin_hz = sample_rate / n as f64;

    if let Some((start_hz, end_hz, ppo)) = log_grid {
        let query = crate::grid::log_frequency_grid(start_hz, end_hz, ppo)?;
        let nyquist = sample_rate * 0.5;
        let last_bin = spec.len() - 1;
        let mut mag_db = Vec::with_capacity(query.len());
        let mut phase_deg = Vec::with_capacity(query.len());
        for &hz in &query {
            let clamped = hz.clamp(0.0, nyquist);
            let pos = clamped / bin_hz;
            let lo = (pos.floor() as usize).min(last_bin);
            let hi = (lo + 1).min(last_bin);
            let frac = pos - lo as f64;
            let c = spec[lo] * (1.0 - frac) + spec[hi] * frac;
            mag_db.push(crate::grid::amplitude_to_db(c.norm()));
            phase_deg.push(crate::grid::wrap_degrees(c.arg().to_degrees()));
        }
        Ok(FrequencyResponse { freqs_hz: query, mag_db, phase_deg })
    } else {
        let mut freqs_hz = Vec::with_capacity(spec.len());
        let mut mag_db = Vec::with_capacity(spec.len());
        let mut phase_deg = Vec::with_capacity(spec.len());
        for (k, c) in spec.iter().enumerate() {
            freqs_hz.push(k as f64 * bin_hz);
            mag_db.push(crate::grid::amplitude_to_db(c.norm()));
            phase_deg.push(crate::grid::wrap_degrees(c.arg().to_degrees()));
        }
        Ok(FrequencyResponse { freqs_hz, mag_db, phase_deg })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfft_irfft_roundtrip() {
        let ir: Vec<f64> = (0..256).map(|i| (i as f64 * 0.13).sin() * (-0.02 * i as f64).exp()).collect();
        let spec = rfft(&ir, 512).unwrap();
        let back = irfft(&spec, 512).unwrap();
        for (a, b) in ir.iter().zip(back.iter()) {
            assert!((a - b).abs() < 1e-12, "mismatch {a} vs {b}");
        }
    }

    #[test]
    fn unit_impulse_is_flat_zero_db_zero_phase() {
        let mut ir = vec![0.0; 1024];
        ir[0] = 1.0;
        let fr = impulse_frequency_response(&ir, 48000.0, Some(1024), Some((20.0, 20000.0, 24.0))).unwrap();
        for &m in &fr.mag_db {
            assert!(m.abs() < 1e-12, "expected 0 dB, got {m}");
        }
        for &p in &fr.phase_deg {
            assert!(p.abs() < 1e-12, "expected 0 deg, got {p}");
        }
    }
}
