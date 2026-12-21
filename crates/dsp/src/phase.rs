//! Minimum-phase and excess-phase decomposition via the real cepstrum / Hilbert transform.

use crate::error::{DspError, Result};
use crate::fft::{fft_in_place, ifft_in_place, irfft, next_power_of_two, rfft};
use crate::grid::{DB_FLOOR_AMPLITUDE, amplitude_to_db, wrap_degrees};
use rustfft::num_complex::Complex64;
use serde::{Deserialize, Serialize};

/// Compute the minimum-phase complex half-spectrum corresponding to a given linear magnitude
/// half-spectrum of length `fft_len / 2 + 1`.
pub fn minimum_phase_spectrum(magnitude_linear: &[f64], fft_len: usize) -> Result<Vec<Complex64>> {
    if fft_len < 2 || !fft_len.is_multiple_of(2) {
        return Err(DspError::InvalidInput(format!("fft_len must be an even integer >= 2, got {fft_len}")));
    }
    let half = fft_len / 2 + 1;
    if magnitude_linear.len() != half {
        return Err(DspError::InvalidInput(format!(
            "magnitude length {} does not match fft_len / 2 + 1 = {half}",
            magnitude_linear.len()
        )));
    }
    // Build even-symmetric log-magnitude spectrum of length fft_len.
    let mut log_mag = vec![Complex64::new(0.0, 0.0); fft_len];
    for k in 0..half {
        let ln_m = magnitude_linear[k].abs().max(DB_FLOOR_AMPLITUDE).ln();
        log_mag[k] = Complex64::new(ln_m, 0.0);
        if k > 0 && k < fft_len / 2 {
            log_mag[fft_len - k] = Complex64::new(ln_m, 0.0);
        }
    }
    // Inverse FFT gives the real cepstrum.
    ifft_in_place(&mut log_mag)?;
    // Apply causal minimum-phase lifter:
    // keep n=0 and n=N/2 unchanged, double 1..N/2, zero N/2+1..N.
    for item in log_mag.iter_mut().take(fft_len / 2).skip(1) {
        *item *= 2.0;
    }
    for item in log_mag.iter_mut().skip(fft_len / 2 + 1) {
        *item = Complex64::new(0.0, 0.0);
    }
    // Forward FFT gives ln|H(w)| + j * phi_min(w).
    fft_in_place(&mut log_mag)?;
    let mut out = Vec::with_capacity(half);
    for k in 0..half {
        let c = log_mag[k];
        // Reconstruct exact requested magnitude with derived minimum phase.
        let mag = magnitude_linear[k].abs();
        let phase = c.im;
        out.push(Complex64::new(mag * phase.cos(), mag * phase.sin()));
    }
    Ok(out)
}

/// Minimum-phase time-domain impulse response corresponding to `ir`.
pub fn minimum_phase_impulse(ir: &[f64], fft_len: Option<usize>) -> Result<Vec<f64>> {
    if ir.is_empty() {
        return Err(DspError::InvalidInput("impulse response must not be empty".into()));
    }
    let n = fft_len.unwrap_or_else(|| next_power_of_two(ir.len().max(1024)));
    let spec = rfft(ir, n)?;
    let mags: Vec<f64> = spec.iter().map(|c| c.norm()).collect();
    let mp_spec = minimum_phase_spectrum(&mags, n)?;
    irfft(&mp_spec, n)
}

/// Phase decomposition result on a frequency grid.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
pub struct PhaseDecomposition {
    pub freqs_hz: Vec<f64>,
    pub mag_db: Vec<f64>,
    pub total_phase_deg: Vec<f64>,
    pub min_phase_deg: Vec<f64>,
    pub excess_phase_deg: Vec<f64>,
}

/// Decompose an impulse response into magnitude, total phase, minimum phase, and excess phase.
pub fn decompose_phase(
    ir: &[f64],
    sample_rate: f64,
    fft_len: Option<usize>,
    log_grid: Option<(f64, f64, f64)>,
) -> Result<PhaseDecomposition> {
    if ir.is_empty() {
        return Err(DspError::InvalidInput("impulse response must not be empty".into()));
    }
    if !(sample_rate > 0.0 && sample_rate.is_finite()) {
        return Err(DspError::InvalidInput("sample_rate must be positive".into()));
    }
    let n = fft_len.unwrap_or_else(|| next_power_of_two(ir.len().max(1024)));
    let spec = rfft(ir, n)?;
    let mags: Vec<f64> = spec.iter().map(|c| c.norm()).collect();
    let mp_spec = minimum_phase_spectrum(&mags, n)?;
    let bin_hz = sample_rate / n as f64;

    let sample_at = |bin_pos: f64| -> (f64, f64, f64, f64) {
        let last = spec.len() - 1;
        let lo = (bin_pos.floor() as usize).min(last);
        let hi = (lo + 1).min(last);
        let frac = bin_pos - lo as f64;
        let total = spec[lo] * (1.0 - frac) + spec[hi] * frac;
        let mp = mp_spec[lo] * (1.0 - frac) + mp_spec[hi] * frac;
        let excess = if mp.norm() > DB_FLOOR_AMPLITUDE { total / mp } else { Complex64::new(1.0, 0.0) };
        (
            amplitude_to_db(total.norm()),
            wrap_degrees(total.arg().to_degrees()),
            wrap_degrees(mp.arg().to_degrees()),
            wrap_degrees(excess.arg().to_degrees()),
        )
    };

    if let Some((start_hz, end_hz, ppo)) = log_grid {
        let freqs_hz = crate::grid::log_frequency_grid(start_hz, end_hz, ppo)?;
        let nyquist = sample_rate * 0.5;
        let mut mag_db = Vec::with_capacity(freqs_hz.len());
        let mut total_phase_deg = Vec::with_capacity(freqs_hz.len());
        let mut min_phase_deg = Vec::with_capacity(freqs_hz.len());
        let mut excess_phase_deg = Vec::with_capacity(freqs_hz.len());
        for &hz in &freqs_hz {
            let (m, tp, mp, ep) = sample_at(hz.clamp(0.0, nyquist) / bin_hz);
            mag_db.push(m);
            total_phase_deg.push(tp);
            min_phase_deg.push(mp);
            excess_phase_deg.push(ep);
        }
        Ok(PhaseDecomposition { freqs_hz, mag_db, total_phase_deg, min_phase_deg, excess_phase_deg })
    } else {
        let mut freqs_hz = Vec::with_capacity(spec.len());
        let mut mag_db = Vec::with_capacity(spec.len());
        let mut total_phase_deg = Vec::with_capacity(spec.len());
        let mut min_phase_deg = Vec::with_capacity(spec.len());
        let mut excess_phase_deg = Vec::with_capacity(spec.len());
        for k in 0..spec.len() {
            let (m, tp, mp, ep) = sample_at(k as f64);
            freqs_hz.push(k as f64 * bin_hz);
            mag_db.push(m);
            total_phase_deg.push(tp);
            min_phase_deg.push(mp);
            excess_phase_deg.push(ep);
        }
        Ok(PhaseDecomposition { freqs_hz, mag_db, total_phase_deg, min_phase_deg, excess_phase_deg })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimum_phase_preserves_magnitude_and_concentrates_energy_early() {
        // Pure delayed impulse has zero minimum-phase shift and all excess phase from delay.
        let mut ir = vec![0.0; 512];
        ir[40] = 1.0;
        let mp = minimum_phase_impulse(&ir, Some(512)).unwrap();
        assert!((mp[0] - 1.0).abs() < 1e-6, "expected peak at sample 0, got {}", mp[0]);
        let orig_spec = rfft(&ir, 512).unwrap();
        let mp_spec = rfft(&mp, 512).unwrap();
        for (a, b) in orig_spec.iter().zip(mp_spec.iter()) {
            assert!((a.norm() - b.norm()).abs() < 1e-6);
        }
    }
}
