//! Cycle-based Frequency-Dependent Windowing (FDW).
//!
//! Evaluates each frequency `f` using a symmetric/asymmetric time window whose
//! right-hand duration scales inversely with frequency (`cycles / f` seconds),
//! preserving full room resolution in bass while gating late reflections at
//! higher frequencies.

use crate::error::{DspError, Result};
use crate::fft::FrequencyResponse;
use crate::grid::{amplitude_to_db, wrap_degrees};
use crate::window::{WindowKind, peak_index, taper_weight};
use rustfft::num_complex::Complex64;
use std::f64::consts::PI;

/// Compute the frequency-dependent windowed complex response of `ir` at `freqs_hz`.
///
/// - `cycles`: number of acoustic cycles included in the window at each frequency (e.g. `6.0` or `15.0`).
/// - `window_kind`: taper shape (defaults to `Hann`).
/// - `ref_index`: optional peak/t=0 sample index (defaults to `peak_index(ir)`).
pub fn fdw_response(
    ir: &[f64],
    sample_rate: f64,
    cycles: f64,
    freqs_hz: &[f64],
    window_kind: Option<WindowKind>,
    ref_index: Option<usize>,
) -> Result<FrequencyResponse> {
    if ir.is_empty() || freqs_hz.is_empty() {
        return Err(DspError::InvalidInput("ir and freqs_hz must be non-empty".into()));
    }
    if !(sample_rate > 0.0 && sample_rate.is_finite()) {
        return Err(DspError::InvalidInput("sample_rate must be positive".into()));
    }
    if !(cycles > 0.0 && cycles.is_finite()) {
        return Err(DspError::InvalidInput("cycles must be positive".into()));
    }

    let center = match ref_index {
        Some(idx) if idx < ir.len() => idx,
        Some(idx) => {
            return Err(DspError::InvalidInput(format!("ref_index {idx} out of bounds for length {}", ir.len())));
        }
        None => peak_index(ir)?,
    };
    let kind = window_kind.unwrap_or(WindowKind::Hann);

    let mut mag_db = Vec::with_capacity(freqs_hz.len());
    let mut phase_deg = Vec::with_capacity(freqs_hz.len());

    // Direct Goertzel/DFT evaluation per frequency with cycle-scaled window around `center`.
    // Phase is referenced to `center` (so a unit impulse at `center` yields 0 dB, 0 deg).
    for &hz in freqs_hz {
        if !(hz > 0.0 && hz.is_finite()) {
            return Err(DspError::InvalidInput(format!("frequency must be positive, got {hz}")));
        }
        // Half-window duration = (cycles / 2) / f on each side (total width = cycles / f).
        // Clamp left side to available pre-peak samples and right side to IR length.
        let half_samples = ((0.5 * cycles * sample_rate / hz).round() as usize).max(2);
        let lo = center.saturating_sub(half_samples);
        let hi = (center + half_samples).min(ir.len() - 1);
        let w_step = -2.0 * PI * hz / sample_rate;

        let mut re = 0.0;
        let mut im = 0.0;
        for (i, &sample) in ir.iter().enumerate().take(hi + 1).skip(lo) {
            let rel = i as isize - center as isize;
            let dist = rel.unsigned_abs() as f64 / half_samples as f64;
            let w = taper_weight(kind, 1.0 - dist);
            let angle = w_step * rel as f64;
            let x = sample * w;
            re += x * angle.cos();
            im += x * angle.sin();
        }
        let c = Complex64::new(re, im);
        mag_db.push(amplitude_to_db(c.norm()));
        phase_deg.push(wrap_degrees(c.arg().to_degrees()));
    }

    Ok(FrequencyResponse { freqs_hz: freqs_hz.to_vec(), mag_db, phase_deg })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::log_frequency_grid;

    #[test]
    fn fdw_gates_late_reflection_at_high_freq_while_keeping_it_at_low_freq() {
        let fs = 48000.0;
        let mut ir = vec![0.0; 8192];
        let pk = 1000;
        ir[pk] = 1.0;
        // Reflection 10 ms later (480 samples):
        // - At 50 Hz with 6 cycles, half-window = 60 ms => reflection included (comb filter)
        // - At 5000 Hz with 6 cycles, half-window = 0.6 ms => reflection completely gated out (~0 dB flat!)
        ir[pk + 480] = 0.5;

        let freqs = log_frequency_grid(50.0, 10000.0, 12.0).unwrap();
        let fr = fdw_response(&ir, fs, 6.0, &freqs, Some(WindowKind::Hann), Some(pk)).unwrap();

        let hi_idx = fr.freqs_hz.iter().position(|&f| f >= 5000.0).unwrap();
        assert!(fr.mag_db[hi_idx].abs() < 1e-6, "high freq should be reflection-free 0 dB, got {}", fr.mag_db[hi_idx]);

        // At 50 Hz (in-phase: 50 Hz * 0.01 s = 0.5 cycles => destructive interference!)
        assert!(fr.mag_db[0] < -2.0, "low freq should see reflection interference, got {}", fr.mag_db[0]);
    }
}
