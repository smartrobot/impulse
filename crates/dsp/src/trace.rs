//! Complex trace arithmetic, spatial averaging, weighted loudness, and rolloff-edge detection.

use crate::error::{DspError, Result};
use crate::grid::{DB_FLOOR_AMPLITUDE, amplitude_to_db, db_to_amplitude, db_to_power, power_to_db, wrap_degrees};
use rustfft::num_complex::Complex64;
use serde::{Deserialize, Serialize};

/// Complex frequency-domain trace represented as magnitude (dB) + phase (deg).
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
pub struct ComplexCurve {
    pub mag_db: Vec<f64>,
    pub phase_deg: Vec<f64>,
}

/// Binary and unary arithmetic operations on frequency responses.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum TraceOp {
    /// Complex sum `A + B`.
    Add,
    /// Complex difference `A - B`.
    Sub,
    /// Complex product `A * B`.
    Mul,
    /// Regularized complex quotient `A / B` (`reg_db` floor on `|B|`).
    Div {
        #[ts(optional)]
        reg_db: Option<f64>,
    },
    /// Magnitude-only product `|A| * |B|` (dB addition, preserves A's phase).
    AbsMul,
    /// Magnitude-only quotient `|A| / |B|` (dB subtraction, preserves A's phase).
    AbsDiv,
    /// Magnitude-only dB addition (`A_db + B_db`).
    DbAdd,
    /// Magnitude-only dB subtraction (`A_db - B_db`).
    DbSub,
    /// Pointwise minimum magnitude `min(A_db, B_db)`.
    Min,
    /// Pointwise maximum magnitude `max(A_db, B_db)`.
    Max,
    /// Regularized complex inverse `1 / A` (`b` is ignored).
    OneOverA {
        #[ts(optional)]
        reg_db: Option<f64>,
    },
}

/// Spatial averaging mode across multiple curves on the same frequency grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum AverageMode {
    /// Power / RMS average (phase-insensitive energy average).
    RmsPower,
    /// Arithmetic mean of linear amplitudes (`|H|`).
    RmsMagnitude,
    /// Complex vector average (coherent magnitude + phase average).
    Vector,
    /// Arithmetic mean of dB magnitudes.
    DbMean,
    /// Pointwise minimum across curves (envelope floor).
    Min,
    /// Pointwise maximum across curves (envelope ceiling).
    Max,
}

/// Frequency weighting curve for band level measurements.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum LevelWeighting {
    Flat,
    AWeight,
    CWeight,
    Pink,
}

#[inline]
fn to_complex(mag_db: f64, phase_deg: f64) -> Complex64 {
    let a = db_to_amplitude(mag_db);
    let r = phase_deg.to_radians();
    Complex64::new(a * r.cos(), a * r.sin())
}

/// Perform arithmetic between two aligned responses (for `OneOverA`, `b` may be empty or equal length).
pub fn trace_arithmetic(a: &ComplexCurve, b: &ComplexCurve, op: TraceOp) -> Result<ComplexCurve> {
    let n = a.mag_db.len();
    if n != a.phase_deg.len() {
        return Err(DspError::InvalidInput("trace `a` mag_db and phase_deg must have equal length".into()));
    }
    if !matches!(op, TraceOp::OneOverA { .. }) && (n != b.mag_db.len() || n != b.phase_deg.len()) {
        return Err(DspError::InvalidInput("all trace arrays must have equal length".into()));
    }
    let mut mag_db = Vec::with_capacity(n);
    let mut phase_deg = Vec::with_capacity(n);
    for i in 0..n {
        match op {
            TraceOp::Add | TraceOp::Sub | TraceOp::Mul | TraceOp::Div { .. } => {
                let ca = to_complex(a.mag_db[i], a.phase_deg[i]);
                let cb = to_complex(b.mag_db[i], b.phase_deg[i]);
                let out = match op {
                    TraceOp::Add => ca + cb,
                    TraceOp::Sub => ca - cb,
                    TraceOp::Mul => ca * cb,
                    TraceOp::Div { reg_db } => {
                        let reg_sq = reg_db.map(db_to_power).unwrap_or(DB_FLOOR_AMPLITUDE * DB_FLOOR_AMPLITUDE);
                        let denom = cb.norm_sqr() + reg_sq;
                        (ca * cb.conj()) / denom
                    }
                    _ => unreachable!(),
                };
                mag_db.push(amplitude_to_db(out.norm()));
                phase_deg.push(wrap_degrees(out.arg().to_degrees()));
            }
            TraceOp::OneOverA { reg_db } => {
                let ca = to_complex(a.mag_db[i], a.phase_deg[i]);
                let reg_sq = reg_db.map(db_to_power).unwrap_or(DB_FLOOR_AMPLITUDE * DB_FLOOR_AMPLITUDE);
                let out = ca.conj() / (ca.norm_sqr() + reg_sq);
                mag_db.push(amplitude_to_db(out.norm()));
                phase_deg.push(wrap_degrees(out.arg().to_degrees()));
            }
            TraceOp::AbsMul | TraceOp::DbAdd => {
                mag_db.push(a.mag_db[i] + b.mag_db[i]);
                phase_deg.push(a.phase_deg[i]);
            }
            TraceOp::AbsDiv | TraceOp::DbSub => {
                mag_db.push(a.mag_db[i] - b.mag_db[i]);
                phase_deg.push(a.phase_deg[i]);
            }
            TraceOp::Min => {
                if a.mag_db[i] <= b.mag_db[i] {
                    mag_db.push(a.mag_db[i]);
                    phase_deg.push(a.phase_deg[i]);
                } else {
                    mag_db.push(b.mag_db[i]);
                    phase_deg.push(b.phase_deg[i]);
                }
            }
            TraceOp::Max => {
                if a.mag_db[i] >= b.mag_db[i] {
                    mag_db.push(a.mag_db[i]);
                    phase_deg.push(a.phase_deg[i]);
                } else {
                    mag_db.push(b.mag_db[i]);
                    phase_deg.push(b.phase_deg[i]);
                }
            }
        }
    }
    Ok(ComplexCurve { mag_db, phase_deg })
}

/// Average multiple aligned complex curves using the chosen averaging mode.
pub fn average_responses(curves: &[ComplexCurve], mode: AverageMode) -> Result<ComplexCurve> {
    if curves.is_empty() {
        return Err(DspError::InvalidInput("at least one curve is required for averaging".into()));
    }
    let n = curves[0].mag_db.len();
    for c in curves {
        if c.mag_db.len() != n || c.phase_deg.len() != n {
            return Err(DspError::InvalidInput("all curves must have equal length".into()));
        }
    }
    let k = curves.len() as f64;
    let mut mag_db = Vec::with_capacity(n);
    let mut phase_deg = Vec::with_capacity(n);

    for i in 0..n {
        match mode {
            AverageMode::RmsPower => {
                let p_sum: f64 = curves.iter().map(|c| db_to_power(c.mag_db[i])).sum();
                mag_db.push(power_to_db(p_sum / k));
                phase_deg.push(0.0);
            }
            AverageMode::RmsMagnitude => {
                let a_sum: f64 = curves.iter().map(|c| db_to_amplitude(c.mag_db[i])).sum();
                mag_db.push(amplitude_to_db(a_sum / k));
                phase_deg.push(0.0);
            }
            AverageMode::DbMean => {
                let d_sum: f64 = curves.iter().map(|c| c.mag_db[i]).sum();
                mag_db.push(d_sum / k);
                phase_deg.push(0.0);
            }
            AverageMode::Min => {
                let best = curves.iter().map(|c| c.mag_db[i]).fold(f64::INFINITY, f64::min);
                mag_db.push(best);
                phase_deg.push(0.0);
            }
            AverageMode::Max => {
                let best = curves.iter().map(|c| c.mag_db[i]).fold(f64::NEG_INFINITY, f64::max);
                mag_db.push(best);
                phase_deg.push(0.0);
            }
            AverageMode::Vector => {
                let mut acc = Complex64::new(0.0, 0.0);
                for c in curves {
                    acc += to_complex(c.mag_db[i], c.phase_deg[i]);
                }
                acc /= k;
                mag_db.push(amplitude_to_db(acc.norm()));
                phase_deg.push(wrap_degrees(acc.arg().to_degrees()));
            }
        }
    }
    Ok(ComplexCurve { mag_db, phase_deg })
}

/// Interpolate a calibration curve `(cal_freqs_hz, cal_db[, cal_phase_deg])` onto `freqs_hz`
/// and apply (or subtract, when `invert = true`, e.g. removing mic sensitivity) it to `curve`.
pub fn apply_calibration(
    freqs_hz: &[f64],
    curve: &ComplexCurve,
    cal_freqs_hz: &[f64],
    cal_db: &[f64],
    cal_phase_deg: Option<&[f64]>,
    invert: bool,
) -> Result<ComplexCurve> {
    if freqs_hz.len() != curve.mag_db.len() || freqs_hz.len() != curve.phase_deg.len() {
        return Err(DspError::InvalidInput("freqs_hz and curve arrays must have equal length".into()));
    }
    let cal_m = crate::grid::interpolate_log_freq(cal_freqs_hz, cal_db, freqs_hz)?;
    let cal_p = match cal_phase_deg {
        Some(p) => crate::grid::interpolate_log_freq(cal_freqs_hz, p, freqs_hz)?,
        None => vec![0.0; freqs_hz.len()],
    };
    let sign = if invert { -1.0 } else { 1.0 };
    let mag_db: Vec<f64> = curve.mag_db.iter().zip(cal_m).map(|(&m, c)| m + sign * c).collect();
    let phase_deg: Vec<f64> = curve.phase_deg.iter().zip(cal_p).map(|(&p, c)| wrap_degrees(p + sign * c)).collect();
    Ok(ComplexCurve { mag_db, phase_deg })
}

/// Power weighting factor at `hz` for `LevelWeighting`.
#[inline]
pub fn level_weight_power(hz: f64, weighting: LevelWeighting) -> f64 {
    let f = hz.max(1e-6);
    match weighting {
        LevelWeighting::Flat => 1.0,
        LevelWeighting::Pink => 1.0 / f,
        LevelWeighting::AWeight => {
            let f2 = f * f;
            let num = 12194.0_f64.powi(2) * f2 * f2;
            let den = (f2 + 20.6_f64.powi(2))
                * ((f2 + 107.7_f64.powi(2)) * (f2 + 737.9_f64.powi(2))).sqrt()
                * (f2 + 12194.0_f64.powi(2));
            let amp = (num / den) * 1.2589254; // IEC 61672 ~0 dB at 1 kHz (+2.0 dB offset)
            amp * amp
        }
        LevelWeighting::CWeight => {
            let f2 = f * f;
            let num = 12194.0_f64.powi(2) * f2;
            let den = (f2 + 20.6_f64.powi(2)) * (f2 + 12194.0_f64.powi(2));
            let amp = (num / den) * 1.0072; // normalized ~0 dB at 1 kHz
            amp * amp
        }
    }
}

/// Compute weighted mean power level (in dB) across `[low_hz, high_hz]`.
pub fn weighted_level_db(
    freqs_hz: &[f64],
    mag_db: &[f64],
    low_hz: f64,
    high_hz: f64,
    weighting: LevelWeighting,
) -> Result<f64> {
    if freqs_hz.len() != mag_db.len() || freqs_hz.is_empty() {
        return Err(DspError::InvalidInput("freqs_hz and mag_db must be non-empty and equal length".into()));
    }
    if !(low_hz > 0.0 && high_hz >= low_hz) {
        return Err(DspError::InvalidInput("invalid frequency band".into()));
    }
    let mut num = 0.0;
    let mut den = 0.0;
    for (&hz, &db) in freqs_hz.iter().zip(mag_db.iter()) {
        if hz >= low_hz && hz <= high_hz && db.is_finite() {
            let w = level_weight_power(hz, weighting);
            num += w * db_to_power(db);
            den += w;
        }
    }
    if den <= 0.0 {
        return Err(DspError::InvalidInput("no frequency points inside the requested band".into()));
    }
    Ok(power_to_db(num / den))
}

/// Detected speaker/subwoofer bandwidth rolloff edges.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ts_rs::TS)]
pub struct RolloffEdges {
    pub reference_db: f64,
    pub low_hz: f64,
    pub high_hz: f64,
}

/// Find low and high frequency rolloff edges where response stays above `reference_db + threshold_db`
/// (e.g., `threshold_db = -3.0` or `-6.0`) inside `[search_low_hz, search_high_hz]`.
pub fn rolloff_edges_hz(
    freqs_hz: &[f64],
    mag_db: &[f64],
    ref_low_hz: f64,
    ref_high_hz: f64,
    search_low_hz: f64,
    search_high_hz: f64,
    threshold_db: f64,
) -> Result<RolloffEdges> {
    let reference_db = weighted_level_db(freqs_hz, mag_db, ref_low_hz, ref_high_hz, LevelWeighting::Flat)?;
    let cutoff = reference_db + threshold_db;
    let mut first = None;
    let mut last = None;
    for (&hz, &db) in freqs_hz.iter().zip(mag_db.iter()) {
        if hz >= search_low_hz && hz <= search_high_hz && db.is_finite() && db >= cutoff {
            if first.is_none() {
                first = Some(hz);
            }
            last = Some(hz);
        }
    }
    Ok(RolloffEdges {
        reference_db,
        low_hz: first.unwrap_or(search_high_hz),
        high_hz: last.unwrap_or(search_low_hz),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vector_average_cancels_inverted_phase_while_rms_preserves_level() {
        let a = ComplexCurve { mag_db: vec![0.0; 4], phase_deg: vec![0.0; 4] };
        let b = ComplexCurve { mag_db: vec![0.0; 4], phase_deg: vec![180.0; 4] };
        let rms = average_responses(&[a.clone(), b.clone()], AverageMode::RmsPower).unwrap();
        let vec = average_responses(&[a, b], AverageMode::Vector).unwrap();
        assert!(rms.mag_db[0].abs() < 1e-12);
        assert!(vec.mag_db[0] < -100.0);
    }
}
