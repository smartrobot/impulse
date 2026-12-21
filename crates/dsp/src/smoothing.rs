//! Fractional-octave, Variable (`var`), and Psychoacoustic (`psy`) spectral smoothing.

use crate::error::{DspError, Result};
use crate::grid::{amplitude_to_db, db_to_amplitude, db_to_power, power_to_db, wrap_degrees};
use serde::{Deserialize, Serialize};

/// Acoustic smoothing mode.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SmoothingKind {
    None,
    /// Fixed fractional-octave smoothing with denominator `fraction` (e.g. `6.0` for 1/6 octave).
    Octave { fraction: f64 },
    /// Variable smoothing: 1/48 oct below 100 Hz smoothly widening to 1/3 oct above 10 kHz.
    Variable,
    /// Psychoacoustic smoothing: asymmetric peak-biased weighting with variable width.
    Psychoacoustic,
}

/// Fraction denominator (1/N octave) at `hz` for Variable smoothing.
pub fn variable_fraction_at(hz: f64) -> f64 {
    if hz <= 100.0 {
        48.0
    } else if hz >= 10000.0 {
        3.0
    } else {
        // Log-linear interpolation of octave width between 1/48 @ 100 Hz and 1/3 @ 10 kHz.
        let t = (hz / 100.0).log10() / (10000.0_f64 / 100.0).log10();
        let width = (1.0 / 48.0) * (1.0 - t) + (1.0 / 3.0) * t;
        1.0 / width
    }
}

/// Fraction denominator (1/N octave) at `hz` for Psychoacoustic smoothing.
pub fn psy_fraction_at(hz: f64) -> f64 {
    if hz <= 100.0 {
        3.0
    } else if hz >= 1000.0 {
        6.0
    } else {
        let t = (hz / 100.0).log10();
        3.0 + 3.0 * t
    }
}

/// Smooth a magnitude response (in dB) on an arbitrary ascending positive frequency axis.
pub fn smooth_magnitude_db(freqs_hz: &[f64], mag_db: &[f64], kind: SmoothingKind) -> Result<Vec<f64>> {
    if freqs_hz.len() != mag_db.len() {
        return Err(DspError::InvalidInput("freqs_hz and mag_db must have equal length".into()));
    }
    if freqs_hz.is_empty() {
        return Ok(Vec::new());
    }
    if matches!(kind, SmoothingKind::None) {
        return Ok(mag_db.to_vec());
    }
    if let SmoothingKind::Octave { fraction } = kind
        && !(fraction > 0.0 && fraction.is_finite())
    {
        return Err(DspError::InvalidInput(format!("octave smoothing fraction must be > 0, got {fraction}")));
    }

    let log_f: Vec<f64> = freqs_hz.iter().map(|&f| f.max(1e-6).log2()).collect();
    let powers: Vec<f64> = mag_db.iter().map(|&d| db_to_power(d)).collect();
    let n = freqs_hz.len();
    let mut out = vec![0.0_f64; n];

    // Gaussian sigma in octaves corresponding to 1/N octave bandwidth (FWHM = 1/N => sigma = 1 / (2.3548 * N)).
    const FWHM_TO_SIGMA: f64 = 1.0 / 2.3548200450309493;

    match kind {
        SmoothingKind::None => unreachable!(),
        SmoothingKind::Octave { .. } | SmoothingKind::Variable => {
            for i in 0..n {
                let frac = match kind {
                    SmoothingKind::Octave { fraction } => fraction,
                    SmoothingKind::Variable => variable_fraction_at(freqs_hz[i]),
                    _ => unreachable!(),
                };
                let sigma = FWHM_TO_SIGMA / frac;
                let reach = 3.0 * sigma;
                let center = log_f[i];
                let mut num = 0.0;
                let mut den = 0.0;
                // Walk left
                let mut j = i;
                loop {
                    let dx = center - log_f[j];
                    if dx > reach {
                        break;
                    }
                    let w = (-0.5 * (dx / sigma).powi(2)).exp();
                    num += w * powers[j];
                    den += w;
                    if j == 0 {
                        break;
                    }
                    j -= 1;
                }
                // Walk right
                for j in (i + 1)..n {
                    let dx = log_f[j] - center;
                    if dx > reach {
                        break;
                    }
                    let w = (-0.5 * (dx / sigma).powi(2)).exp();
                    num += w * powers[j];
                    den += w;
                }
                out[i] = if den > 0.0 { power_to_db(num / den) } else { mag_db[i] };
            }
        }
        SmoothingKind::Psychoacoustic => {
            // Peak-biased cubic power mean (matches perceptual masking of narrow dips while tracking peaks).
            let cubes: Vec<f64> = powers.iter().map(|&p| p.powi(3)).collect();
            for i in 0..n {
                let frac = psy_fraction_at(freqs_hz[i]);
                let sigma = FWHM_TO_SIGMA / frac;
                let reach = 3.0 * sigma;
                let center = log_f[i];
                let mut num = 0.0;
                let mut den = 0.0;
                let mut j = i;
                loop {
                    let dx = center - log_f[j];
                    if dx > reach {
                        break;
                    }
                    let w = (-0.5 * (dx / sigma).powi(2)).exp();
                    num += w * cubes[j];
                    den += w;
                    if j == 0 {
                        break;
                    }
                    j -= 1;
                }
                for j in (i + 1)..n {
                    let dx = log_f[j] - center;
                    if dx > reach {
                        break;
                    }
                    let w = (-0.5 * (dx / sigma).powi(2)).exp();
                    num += w * cubes[j];
                    den += w;
                }
                out[i] = if den > 0.0 { power_to_db((num / den).cbrt()) } else { mag_db[i] };
            }
        }
    }

    Ok(out)
}

/// Smooth complex frequency response (magnitude dB + wrapped phase degrees) in the complex plane
/// so phase wrapping across ±180° never produces artifacts.
pub fn smooth_complex(
    freqs_hz: &[f64],
    mag_db: &[f64],
    phase_deg: &[f64],
    kind: SmoothingKind,
) -> Result<(Vec<f64>, Vec<f64>)> {
    if freqs_hz.len() != mag_db.len() || freqs_hz.len() != phase_deg.len() {
        return Err(DspError::InvalidInput("freqs_hz, mag_db, and phase_deg must have equal length".into()));
    }
    let smoothed_mag = smooth_magnitude_db(freqs_hz, mag_db, kind)?;
    if matches!(kind, SmoothingKind::None) || freqs_hz.is_empty() {
        return Ok((smoothed_mag, phase_deg.to_vec()));
    }
    let log_f: Vec<f64> = freqs_hz.iter().map(|&f| f.max(1e-6).log2()).collect();
    let cos_p: Vec<f64> = phase_deg.iter().zip(mag_db.iter()).map(|(&d, &m)| db_to_amplitude(m) * d.to_radians().cos()).collect();
    let sin_p: Vec<f64> = phase_deg.iter().zip(mag_db.iter()).map(|(&d, &m)| db_to_amplitude(m) * d.to_radians().sin()).collect();

    const FWHM_TO_SIGMA: f64 = 1.0 / 2.3548200450309493;
    let n = freqs_hz.len();
    let mut out_phase = vec![0.0_f64; n];
    for i in 0..n {
        let frac = match kind {
            SmoothingKind::None => unreachable!(),
            SmoothingKind::Octave { fraction } => fraction,
            SmoothingKind::Variable => variable_fraction_at(freqs_hz[i]),
            SmoothingKind::Psychoacoustic => psy_fraction_at(freqs_hz[i]),
        };
        let sigma = FWHM_TO_SIGMA / frac;
        let reach = 3.0 * sigma;
        let center = log_f[i];
        let mut re = 0.0;
        let mut im = 0.0;
        let mut j = i;
        loop {
            let dx = center - log_f[j];
            if dx > reach {
                break;
            }
            let w = (-0.5 * (dx / sigma).powi(2)).exp();
            re += w * cos_p[j];
            im += w * sin_p[j];
            if j == 0 {
                break;
            }
            j -= 1;
        }
        for j in (i + 1)..n {
            let dx = log_f[j] - center;
            if dx > reach {
                break;
            }
            let w = (-0.5 * (dx / sigma).powi(2)).exp();
            re += w * cos_p[j];
            im += w * sin_p[j];
        }
        let _ = amplitude_to_db(re.hypot(im));
        out_phase[i] = wrap_degrees(im.atan2(re).to_degrees());
    }
    Ok((smoothed_mag, out_phase))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::log_frequency_grid;

    #[test]
    fn smoothing_preserves_flat_response() {
        let freqs = log_frequency_grid(20.0, 20000.0, 48.0).unwrap();
        let flat = vec![75.0; freqs.len()];
        for kind in [
            SmoothingKind::Octave { fraction: 6.0 },
            SmoothingKind::Variable,
            SmoothingKind::Psychoacoustic,
        ] {
            let s = smooth_magnitude_db(&freqs, &flat, kind).unwrap();
            for &v in &s {
                assert!((v - 75.0).abs() < 1e-9, "kind={kind:?}, got {v}");
            }
        }
    }

    #[test]
    fn psychoacoustic_masks_narrow_dip_more_than_standard_octave_smoothing() {
        let freqs = log_frequency_grid(20.0, 20000.0, 48.0).unwrap();
        let mut curve = vec![0.0; freqs.len()];
        let dip_idx = freqs.iter().position(|&f| f >= 500.0).unwrap();
        curve[dip_idx] = -20.0;
        let oct = smooth_magnitude_db(&freqs, &curve, SmoothingKind::Octave { fraction: 6.0 }).unwrap();
        let psy = smooth_magnitude_db(&freqs, &curve, SmoothingKind::Psychoacoustic).unwrap();
        assert!(psy[dip_idx] > oct[dip_idx]);
    }
}
