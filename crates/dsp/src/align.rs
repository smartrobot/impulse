//! Speaker/subwoofer crossover live summation and delay/polarity alignment search.

use crate::biquad::{CrossoverShape, crossover_sections, section_response};
use crate::error::{DspError, Result};
use crate::grid::{amplitude_to_db, db_to_amplitude, power_to_db, wrap_degrees};
use crate::trace::ComplexCurve;
use rustfft::num_complex::Complex64;
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

/// Apply a high-pass crossover to `speaker`, a low-pass crossover + time delay + optional polarity
/// inversion to `sub`, and compute their coherent complex acoustic sum.
#[allow(clippy::too_many_arguments)]
pub fn xo_live_sum(
    freqs_hz: &[f64],
    speaker: &ComplexCurve,
    sub: &ComplexCurve,
    xo_hz: f64,
    shape: CrossoverShape,
    hp_order: usize,
    lp_order: usize,
    sub_delay_ms: f64,
    invert_sub: bool,
    sample_rate: f64,
) -> Result<ComplexCurve> {
    let n = freqs_hz.len();
    if speaker.mag_db.len() != n
        || speaker.phase_deg.len() != n
        || sub.mag_db.len() != n
        || sub.phase_deg.len() != n
    {
        return Err(DspError::InvalidInput("freqs_hz, speaker, and sub curves must have equal length".into()));
    }
    let hp = crossover_sections(shape, true, hp_order, xo_hz, sample_rate)?;
    let lp = crossover_sections(shape, false, lp_order, xo_hz, sample_rate)?;
    let delay_sec = sub_delay_ms * 1e-3;
    let sign = if invert_sub { -1.0 } else { 1.0 };

    let mut mag_db = Vec::with_capacity(n);
    let mut phase_deg = Vec::with_capacity(n);
    for (i, &hz) in freqs_hz.iter().enumerate() {
        let mut h_hp = Complex64::new(1.0, 0.0);
        for &s in &hp {
            h_hp *= section_response(s, hz, sample_rate);
        }
        let mut h_lp = Complex64::new(1.0, 0.0);
        for &s in &lp {
            h_lp *= section_response(s, hz, sample_rate);
        }
        let spk_amp = db_to_amplitude(speaker.mag_db[i]);
        let spk_rad = speaker.phase_deg[i].to_radians();
        let c_spk = Complex64::new(spk_amp * spk_rad.cos(), spk_amp * spk_rad.sin()) * h_hp;

        let sub_amp = db_to_amplitude(sub.mag_db[i]);
        let sub_rad = sub.phase_deg[i].to_radians() - 2.0 * PI * hz * delay_sec;
        let c_sub = Complex64::new(sub_amp * sub_rad.cos(), sub_amp * sub_rad.sin()) * h_lp * sign;

        let sum = c_spk + c_sub;
        mag_db.push(amplitude_to_db(sum.norm()));
        phase_deg.push(wrap_degrees(sum.arg().to_degrees()));
    }
    Ok(ComplexCurve { mag_db, phase_deg })
}

/// Optimal delay & polarity result from a band-limited alignment search.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ts_rs::TS)]
pub struct DelayPolarityResult {
    pub delay_ms: f64,
    pub inverted: bool,
    pub mean_level_db: f64,
}

/// Search over `[min_delay_ms, max_delay_ms]` in `step_ms` increments (and both polarities)
/// to maximize coherent mean acoustic power of `reference + delayed(candidate)` within `[low_hz, high_hz]`.
#[allow(clippy::too_many_arguments)]
pub fn search_delay_and_polarity(
    freqs_hz: &[f64],
    reference: &ComplexCurve,
    candidate: &ComplexCurve,
    low_hz: f64,
    high_hz: f64,
    min_delay_ms: f64,
    max_delay_ms: f64,
    step_ms: f64,
    allow_invert: bool,
) -> Result<DelayPolarityResult> {
    let n = freqs_hz.len();
    if reference.mag_db.len() != n
        || reference.phase_deg.len() != n
        || candidate.mag_db.len() != n
        || candidate.phase_deg.len() != n
    {
        return Err(DspError::InvalidInput("all input curves must have equal length".into()));
    }
    if !(step_ms > 0.0 && max_delay_ms >= min_delay_ms) {
        return Err(DspError::InvalidInput("invalid delay search range or step".into()));
    }
    let indices: Vec<usize> = freqs_hz
        .iter()
        .enumerate()
        .filter_map(|(i, &hz)| (hz >= low_hz && hz <= high_hz).then_some(i))
        .collect();
    if indices.is_empty() {
        return Err(DspError::InvalidInput("no frequency points inside alignment band".into()));
    }

    let ref_c: Vec<Complex64> = indices
        .iter()
        .map(|&i| {
            let a = db_to_amplitude(reference.mag_db[i]);
            let r = reference.phase_deg[i].to_radians();
            Complex64::new(a * r.cos(), a * r.sin())
        })
        .collect();
    let cand_c: Vec<Complex64> = indices
        .iter()
        .map(|&i| {
            let a = db_to_amplitude(candidate.mag_db[i]);
            let r = candidate.phase_deg[i].to_radians();
            Complex64::new(a * r.cos(), a * r.sin())
        })
        .collect();
    let band_hz: Vec<f64> = indices.iter().map(|&i| freqs_hz[i]).collect();

    let steps = ((max_delay_ms - min_delay_ms) / step_ms).round() as usize;
    let polarities: &[bool] = if allow_invert { &[false, true] } else { &[false] };
    let mut best = DelayPolarityResult { delay_ms: min_delay_ms, inverted: false, mean_level_db: f64::NEG_INFINITY };

    for &inv in polarities {
        let sign = if inv { -1.0 } else { 1.0 };
        for s in 0..=steps {
            let delay_ms = (min_delay_ms + s as f64 * step_ms).min(max_delay_ms);
            let delay_sec = delay_ms * 1e-3;
            let mut power_sum = 0.0;
            for j in 0..band_hz.len() {
                let rot = -2.0 * PI * band_hz[j] * delay_sec;
                let shifted = cand_c[j] * Complex64::new(rot.cos(), rot.sin()) * sign;
                power_sum += (ref_c[j] + shifted).norm_sqr();
            }
            let level_db = power_to_db(power_sum / band_hz.len() as f64);
            if level_db > best.mean_level_db {
                best = DelayPolarityResult { delay_ms, inverted: inv, mean_level_db: level_db };
            }
        }
    }
    Ok(best)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::log_frequency_grid;

    #[test]
    fn delay_search_recovers_known_delay_and_polarity_inversion() {
        let freqs = log_frequency_grid(30.0, 160.0, 24.0).unwrap();
        let reference = ComplexCurve { mag_db: vec![0.0; freqs.len()], phase_deg: vec![0.0; freqs.len()] };
        // Candidate arrives 4.2 ms EARLY (phase lead +2*pi*f*0.0042) and is inverted (+180 deg),
        // so adding +4.2 ms delay and inverting polarity aligns it perfectly!
        let true_delay_ms = 4.2;
        let phase_deg: Vec<f64> = freqs
            .iter()
            .map(|&hz| wrap_degrees((2.0 * PI * hz * (true_delay_ms * 1e-3)).to_degrees() + 180.0))
            .collect();
        let candidate = ComplexCurve { mag_db: vec![0.0; freqs.len()], phase_deg };

        let found = search_delay_and_polarity(&freqs, &reference, &candidate, 40.0, 120.0, 0.0, 10.0, 0.1, true).unwrap();
        assert!(found.inverted, "expected polarity inversion to be detected");
        assert!((found.delay_ms - true_delay_ms).abs() <= 0.11, "got {} ms", found.delay_ms);
        assert!((found.mean_level_db - 6.0206).abs() < 0.05, "expected +6 dB coherent sum, got {}", found.mean_level_db);
    }
}
