//! Impulse response windowing, peak detection, and time/polarity operations.

use crate::error::{DspError, Result};
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

/// Window taper shape for asymmetric acoustic IR windowing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum WindowKind {
    Rectangular,
    Hann,
    Blackman,
    Tukey25,
}

/// Index of the sample with the largest absolute amplitude.
pub fn peak_index(ir: &[f64]) -> Result<usize> {
    if ir.is_empty() {
        return Err(DspError::InvalidInput("impulse response must not be empty".into()));
    }
    let mut best = 0usize;
    let mut best_abs = ir[0].abs();
    for (i, &v) in ir.iter().enumerate().skip(1) {
        let a = v.abs();
        if a > best_abs {
            best_abs = a;
            best = i;
        }
    }
    Ok(best)
}

/// Parabolically interpolated sub-sample peak index around `peak_index(ir)`.
pub fn interpolated_peak(ir: &[f64]) -> Result<f64> {
    let idx = peak_index(ir)?;
    if idx == 0 || idx + 1 >= ir.len() {
        return Ok(idx as f64);
    }
    let y0 = ir[idx - 1].abs();
    let y1 = ir[idx].abs();
    let y2 = ir[idx + 1].abs();
    let denom = y0 - 2.0 * y1 + y2;
    if denom.abs() < 1e-18 {
        return Ok(idx as f64);
    }
    let delta = 0.5 * (y0 - y2) / denom;
    Ok(idx as f64 + delta.clamp(-0.5, 0.5))
}

/// Taper weight at normalized position `u` in `[0.0, 1.0]` (0 = outer edge, 1 = peak/passband).
#[inline]
pub fn taper_weight(kind: WindowKind, u: f64) -> f64 {
    let u = u.clamp(0.0, 1.0);
    match kind {
        WindowKind::Rectangular => 1.0,
        WindowKind::Hann => 0.5 * (1.0 - (PI * u).cos()),
        WindowKind::Blackman => 0.42 - 0.5 * (PI * u).cos() + 0.08 * (2.0 * PI * u).cos(),
        WindowKind::Tukey25 => {
            let alpha = 0.25;
            if u >= alpha { 1.0 } else { 0.5 * (1.0 - (PI * u / alpha).cos()) }
        }
    }
}

/// Configuration for asymmetric acoustic IR windowing around a reference sample.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ts_rs::TS)]
pub struct IrWindowConfig {
    pub left_ms: f64,
    pub right_ms: f64,
    pub left_kind: WindowKind,
    pub right_kind: WindowKind,
    /// Optional reference index; defaults to `peak_index(ir)`.
    pub ref_index: Option<usize>,
}

impl Default for IrWindowConfig {
    fn default() -> Self {
        Self {
            left_ms: 125.0,
            right_ms: 500.0,
            left_kind: WindowKind::Tukey25,
            right_kind: WindowKind::Tukey25,
            ref_index: None,
        }
    }
}

/// Apply an asymmetric left/right acoustic window around the impulse peak (or `ref_index`).
pub fn apply_ir_window(ir: &[f64], sample_rate: f64, cfg: IrWindowConfig) -> Result<Vec<f64>> {
    if ir.is_empty() {
        return Err(DspError::InvalidInput("impulse response must not be empty".into()));
    }
    if !(sample_rate > 0.0 && sample_rate.is_finite()) {
        return Err(DspError::InvalidInput("sample_rate must be positive".into()));
    }
    if !(cfg.left_ms >= 0.0 && cfg.right_ms >= 0.0) {
        return Err(DspError::InvalidInput("window durations must be non-negative".into()));
    }
    let center = match cfg.ref_index {
        Some(idx) if idx < ir.len() => idx,
        Some(idx) => {
            return Err(DspError::InvalidInput(format!("ref_index {idx} out of bounds for length {}", ir.len())));
        }
        None => peak_index(ir)?,
    };
    let left_samples = (cfg.left_ms * 1e-3 * sample_rate).round() as usize;
    let right_samples = (cfg.right_ms * 1e-3 * sample_rate).round() as usize;
    let mut out = vec![0.0_f64; ir.len()];

    for (i, slot) in out.iter_mut().enumerate() {
        if i == center {
            *slot = ir[i];
        } else if i < center {
            let dist = center - i;
            if dist <= left_samples && left_samples > 0 {
                let u = 1.0 - (dist as f64 / left_samples as f64);
                *slot = ir[i] * taper_weight(cfg.left_kind, u);
            }
        } else {
            let dist = i - center;
            if dist <= right_samples && right_samples > 0 {
                let u = 1.0 - (dist as f64 / right_samples as f64);
                *slot = ir[i] * taper_weight(cfg.right_kind, u);
            }
        }
    }
    Ok(out)
}

/// Shift time zero by circularly rotating `ir` so `new_zero_index` moves to index `0`.
pub fn offset_time_zero(ir: &[f64], new_zero_index: isize) -> Vec<f64> {
    if ir.is_empty() {
        return Vec::new();
    }
    let n = ir.len() as isize;
    let shift = new_zero_index.rem_euclid(n) as usize;
    let mut out = Vec::with_capacity(ir.len());
    out.extend_from_slice(&ir[shift..]);
    out.extend_from_slice(&ir[..shift]);
    out
}

/// Invert the polarity of an impulse response.
pub fn invert_polarity(ir: &[f64]) -> Vec<f64> {
    ir.iter().map(|&x| -x).collect()
}

/// Apply an SPL/gain offset in dB to an impulse response.
pub fn add_spl_offset(ir: &[f64], offset_db: f64) -> Vec<f64> {
    let gain = crate::grid::db_to_amplitude(offset_db);
    ir.iter().map(|&x| x * gain).collect()
}

/// First significant peak at or above `threshold_fraction` of the global peak amplitude.
pub fn first_significant_peak(ir: &[f64], start_index: usize, threshold_fraction: f64) -> Result<usize> {
    if ir.is_empty() {
        return Err(DspError::InvalidInput("impulse response must not be empty".into()));
    }
    let global_idx = peak_index(ir)?;
    let threshold = ir[global_idx].abs() * threshold_fraction.clamp(0.0, 1.0);
    let start = start_index.min(ir.len().saturating_sub(1));
    for i in start..ir.len() {
        let a = ir[i].abs();
        if a >= threshold {
            let prev = if i > 0 { ir[i - 1].abs() } else { 0.0 };
            let next = if i + 1 < ir.len() { ir[i + 1].abs() } else { 0.0 };
            if a >= prev && a >= next {
                return Ok(i);
            }
        }
    }
    Ok(global_idx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ir_window_zeros_late_reflection_and_keeps_peak() {
        let mut ir = vec![0.0; 4800];
        ir[500] = 1.0;
        ir[2000] = 0.5; // ~31.25 ms after peak
        let cfg = IrWindowConfig {
            left_ms: 5.0,
            right_ms: 10.0,
            left_kind: WindowKind::Hann,
            right_kind: WindowKind::Hann,
            ref_index: None,
        };
        let w = apply_ir_window(&ir, 48000.0, cfg).unwrap();
        assert!((w[500] - 1.0).abs() < 1e-12);
        assert_eq!(w[2000], 0.0);
    }

    #[test]
    fn first_significant_peak_finds_early_arrival_before_larger_reflection() {
        let mut ir = vec![0.0; 100];
        ir[20] = 0.6;
        ir[50] = 1.0;
        assert_eq!(first_significant_peak(&ir, 0, 0.5).unwrap(), 20);
    }
}
