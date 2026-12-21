//! RBJ biquads, Butterworth & Linkwitz-Riley crossover sections, complex evaluation, and IIR filtering.

use crate::error::{DspError, Result};
use crate::grid::{amplitude_to_db, wrap_degrees};
use rustfft::num_complex::Complex64;
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

/// Normalized biquad section `H(z) = (b0 + b1 z^-1 + b2 z^-2) / (1 + a1 z^-1 + a2 z^-2)`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct BiquadCoeffs {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

/// Parametric EQ / filter section descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FilterKind {
    Peaking { freq_hz: f64, q: f64, gain_db: f64 },
    LowShelf { freq_hz: f64, q: f64, gain_db: f64 },
    HighShelf { freq_hz: f64, q: f64, gain_db: f64 },
    LowPass { freq_hz: f64, q: f64 },
    HighPass { freq_hz: f64, q: f64 },
    BandPass { freq_hz: f64, q: f64 },
    Notch { freq_hz: f64, q: f64 },
    AllPass { freq_hz: f64, q: f64 },
}

/// Crossover prototype family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum CrossoverShape {
    Butterworth,
    LinkwitzRiley,
}

fn validate_freq_q(freq_hz: f64, q: f64, sample_rate: f64) -> Result<()> {
    if !(sample_rate > 0.0 && sample_rate.is_finite()) {
        return Err(DspError::InvalidInput("sample_rate must be positive".into()));
    }
    if !(freq_hz > 0.0 && freq_hz < sample_rate * 0.5 && freq_hz.is_finite()) {
        return Err(DspError::InvalidInput(format!("freq_hz {freq_hz} must be in (0, sample_rate/2)")));
    }
    if !(q > 0.0 && q.is_finite()) {
        return Err(DspError::InvalidInput(format!("Q must be positive, got {q}")));
    }
    Ok(())
}

/// Design a single RBJ audio EQ cookbook biquad section.
pub fn rbj_biquad(kind: FilterKind, sample_rate: f64) -> Result<BiquadCoeffs> {
    let (freq_hz, q) = match kind {
        FilterKind::Peaking { freq_hz, q, .. }
        | FilterKind::LowShelf { freq_hz, q, .. }
        | FilterKind::HighShelf { freq_hz, q, .. }
        | FilterKind::LowPass { freq_hz, q }
        | FilterKind::HighPass { freq_hz, q }
        | FilterKind::BandPass { freq_hz, q }
        | FilterKind::Notch { freq_hz, q }
        | FilterKind::AllPass { freq_hz, q } => (freq_hz, q),
    };
    validate_freq_q(freq_hz, q, sample_rate)?;

    let w0 = 2.0 * PI * freq_hz / sample_rate;
    let cos_w0 = w0.cos();
    let sin_w0 = w0.sin();
    let alpha = sin_w0 / (2.0 * q);

    let (b0, b1, b2, a0, a1, a2) = match kind {
        FilterKind::Peaking { gain_db, .. } => {
            let a = 10.0_f64.powf(gain_db / 40.0);
            (1.0 + alpha * a, -2.0 * cos_w0, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * cos_w0, 1.0 - alpha / a)
        }
        FilterKind::LowShelf { gain_db, .. } => {
            let a = 10.0_f64.powf(gain_db / 40.0);
            let beta = 2.0 * a.sqrt() * alpha;
            (
                a * ((a + 1.0) - (a - 1.0) * cos_w0 + beta),
                2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0),
                a * ((a + 1.0) - (a - 1.0) * cos_w0 - beta),
                (a + 1.0) + (a - 1.0) * cos_w0 + beta,
                -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0),
                (a + 1.0) + (a - 1.0) * cos_w0 - beta,
            )
        }
        FilterKind::HighShelf { gain_db, .. } => {
            let a = 10.0_f64.powf(gain_db / 40.0);
            let beta = 2.0 * a.sqrt() * alpha;
            (
                a * ((a + 1.0) + (a - 1.0) * cos_w0 + beta),
                -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0),
                a * ((a + 1.0) + (a - 1.0) * cos_w0 - beta),
                (a + 1.0) - (a - 1.0) * cos_w0 + beta,
                2.0 * ((a - 1.0) - (a + 1.0) * cos_w0),
                (a + 1.0) - (a - 1.0) * cos_w0 - beta,
            )
        }
        FilterKind::LowPass { .. } => {
            let c = 1.0 - cos_w0;
            (c * 0.5, c, c * 0.5, 1.0 + alpha, -2.0 * cos_w0, 1.0 - alpha)
        }
        FilterKind::HighPass { .. } => {
            let c = 1.0 + cos_w0;
            (c * 0.5, -c, c * 0.5, 1.0 + alpha, -2.0 * cos_w0, 1.0 - alpha)
        }
        FilterKind::BandPass { .. } => (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos_w0, 1.0 - alpha),
        FilterKind::Notch { .. } => (1.0, -2.0 * cos_w0, 1.0, 1.0 + alpha, -2.0 * cos_w0, 1.0 - alpha),
        FilterKind::AllPass { .. } => (1.0 - alpha, -2.0 * cos_w0, 1.0 + alpha, 1.0 + alpha, -2.0 * cos_w0, 1.0 - alpha),
    };

    Ok(BiquadCoeffs { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0 })
}

/// First-order low-pass or high-pass bilinear section stored as a biquad (`b2 = a2 = 0`).
pub fn first_order_section(is_highpass: bool, freq_hz: f64, sample_rate: f64) -> Result<BiquadCoeffs> {
    validate_freq_q(freq_hz, 1.0, sample_rate)?;
    let k = (PI * freq_hz / sample_rate).tan();
    let denom = 1.0 + k;
    if is_highpass {
        Ok(BiquadCoeffs { b0: 1.0 / denom, b1: -1.0 / denom, b2: 0.0, a1: (k - 1.0) / denom, a2: 0.0 })
    } else {
        Ok(BiquadCoeffs { b0: k / denom, b1: k / denom, b2: 0.0, a1: (k - 1.0) / denom, a2: 0.0 })
    }
}

/// Butterworth low-pass or high-pass cascade of order `order` (`1..=8`).
pub fn butterworth_sections(is_highpass: bool, order: usize, freq_hz: f64, sample_rate: f64) -> Result<Vec<BiquadCoeffs>> {
    if !(1..=8).contains(&order) {
        return Err(DspError::InvalidInput(format!("Butterworth order must be 1..=8, got {order}")));
    }
    let mut sections = Vec::with_capacity(order.div_ceil(2));
    if order % 2 == 1 {
        sections.push(first_order_section(is_highpass, freq_hz, sample_rate)?);
    }
    let pairs = order / 2;
    for k in 0..pairs {
        let angle = PI * (2 * k + 1) as f64 / (2 * order) as f64;
        let q = 1.0 / (2.0 * angle.sin());
        let kind = if is_highpass { FilterKind::HighPass { freq_hz, q } } else { FilterKind::LowPass { freq_hz, q } };
        sections.push(rbj_biquad(kind, sample_rate)?);
    }
    Ok(sections)
}

/// Linkwitz-Riley low-pass or high-pass cascade of even order `order` (`2, 4, 6, 8`).
pub fn linkwitz_riley_sections(is_highpass: bool, order: usize, freq_hz: f64, sample_rate: f64) -> Result<Vec<BiquadCoeffs>> {
    if !matches!(order, 2 | 4 | 6 | 8) {
        return Err(DspError::InvalidInput(format!("Linkwitz-Riley order must be 2, 4, 6, or 8, got {order}")));
    }
    let half = butterworth_sections(is_highpass, order / 2, freq_hz, sample_rate)?;
    let mut sections = Vec::with_capacity(half.len() * 2);
    sections.extend_from_slice(&half);
    sections.extend_from_slice(&half);
    Ok(sections)
}

/// Design a crossover cascade by prototype shape and order.
pub fn crossover_sections(
    shape: CrossoverShape,
    is_highpass: bool,
    order: usize,
    freq_hz: f64,
    sample_rate: f64,
) -> Result<Vec<BiquadCoeffs>> {
    match shape {
        CrossoverShape::Butterworth => butterworth_sections(is_highpass, order, freq_hz, sample_rate),
        CrossoverShape::LinkwitzRiley => linkwitz_riley_sections(is_highpass, order, freq_hz, sample_rate),
    }
}

/// Evaluate the complex frequency response `H(e^{j w})` of a single biquad section at `freq_hz`.
#[inline]
pub fn section_response(c: BiquadCoeffs, freq_hz: f64, sample_rate: f64) -> Complex64 {
    let w = 2.0 * PI * freq_hz / sample_rate;
    let z1 = Complex64::new(w.cos(), -w.sin());
    let z2 = z1 * z1;
    let num = Complex64::new(c.b0, 0.0) + z1 * c.b1 + z2 * c.b2;
    let den = Complex64::new(1.0, 0.0) + z1 * c.a1 + z2 * c.a2;
    num / den
}

/// Evaluate the combined magnitude (dB) and wrapped phase (deg) of a cascade of biquads.
pub fn cascade_response(sections: &[BiquadCoeffs], freqs_hz: &[f64], sample_rate: f64) -> Result<(Vec<f64>, Vec<f64>)> {
    if !(sample_rate > 0.0 && sample_rate.is_finite()) {
        return Err(DspError::InvalidInput("sample_rate must be positive".into()));
    }
    let mut mag_db = Vec::with_capacity(freqs_hz.len());
    let mut phase_deg = Vec::with_capacity(freqs_hz.len());
    for &hz in freqs_hz {
        let mut h = Complex64::new(1.0, 0.0);
        for &sec in sections {
            h *= section_response(sec, hz, sample_rate);
        }
        mag_db.push(amplitude_to_db(h.norm()));
        phase_deg.push(wrap_degrees(h.arg().to_degrees()));
    }
    Ok((mag_db, phase_deg))
}

/// Filter time-domain samples through a cascade of biquad sections (Direct Form II Transposed).
pub fn filter_samples(samples: &[f64], sections: &[BiquadCoeffs]) -> Vec<f64> {
    let mut buf = samples.to_vec();
    for &c in sections {
        let mut z1 = 0.0;
        let mut z2 = 0.0;
        for x in &mut buf {
            let y = c.b0 * *x + z1;
            z1 = c.b1 * *x - c.a1 * y + z2;
            z2 = c.b2 * *x - c.a2 * y;
            *x = y;
        }
    }
    buf
}

/// Zero-phase forward-backward IIR filtering (`filtfilt`) through a cascade of biquads.
///
/// Uses odd-symmetric edge reflection padding to reduce startup/end transients.
pub fn filtfilt_samples(samples: &[f64], sections: &[BiquadCoeffs]) -> Result<Vec<f64>> {
    if samples.is_empty() {
        return Ok(Vec::new());
    }
    if sections.is_empty() {
        return Ok(samples.to_vec());
    }
    let n = samples.len();
    let pad = (sections.len() * 6).min(n.saturating_sub(1));
    let mut extended = Vec::with_capacity(n + 2 * pad);
    let first = samples[0];
    let last = samples[n - 1];
    for i in (1..=pad).rev() {
        extended.push(2.0 * first - samples[i]);
    }
    extended.extend_from_slice(samples);
    for i in 1..=pad {
        extended.push(2.0 * last - samples[n - 1 - i]);
    }

    let mut fwd = filter_samples(&extended, sections);
    fwd.reverse();
    let mut bwd = filter_samples(&fwd, sections);
    bwd.reverse();
    Ok(bwd[pad..pad + n].to_vec())
}

/// Optimization bounds for a parametric biquad band.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ts_rs::TS)]
pub struct BiquadBounds {
    pub min_freq_hz: f64,
    pub max_freq_hz: f64,
    pub min_q: f64,
    pub max_q: f64,
    pub min_gain_db: f64,
    pub max_gain_db: f64,
}

/// Result of bounded nonlinear least-squares biquad optimization.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
pub struct OptimizeBiquadsResult {
    pub filters: Vec<FilterKind>,
    pub sections: Vec<BiquadCoeffs>,
    pub eq_mag_db: Vec<f64>,
    pub residual_rms_db: f64,
    pub iterations: usize,
}

fn filter_params(f: FilterKind) -> Option<(f64, f64, f64)> {
    match f {
        FilterKind::Peaking { freq_hz, q, gain_db }
        | FilterKind::LowShelf { freq_hz, q, gain_db }
        | FilterKind::HighShelf { freq_hz, q, gain_db } => Some((freq_hz, q, gain_db)),
        _ => None,
    }
}

fn with_params(template: FilterKind, freq_hz: f64, q: f64, gain_db: f64) -> FilterKind {
    match template {
        FilterKind::Peaking { .. } => FilterKind::Peaking { freq_hz, q, gain_db },
        FilterKind::LowShelf { .. } => FilterKind::LowShelf { freq_hz, q, gain_db },
        FilterKind::HighShelf { .. } => FilterKind::HighShelf { freq_hz, q, gain_db },
        other => other,
    }
}

/// Generic damped least-squares (Levenberg-Marquardt) optimizer that tunes a bank of
/// parametric biquads (`Peaking`, `LowShelf`, `HighShelf`) so `measured_db + eq_db`
/// best matches `target_db` under caller-supplied bounds and optional per-frequency weights.
#[allow(clippy::too_many_arguments)]
pub fn optimize_biquads(
    freqs_hz: &[f64],
    measured_db: &[f64],
    target_db: &[f64],
    initial_filters: &[FilterKind],
    bounds: &[BiquadBounds],
    weights: Option<&[f64]>,
    sample_rate: f64,
    max_iters: usize,
) -> Result<OptimizeBiquadsResult> {
    let m = freqs_hz.len();
    if m == 0 || measured_db.len() != m || target_db.len() != m {
        return Err(DspError::InvalidInput("freqs_hz, measured_db, and target_db must be non-empty and equal length".into()));
    }
    if initial_filters.is_empty() {
        return Err(DspError::InvalidInput("initial_filters must not be empty".into()));
    }
    if bounds.len() != initial_filters.len() {
        return Err(DspError::InvalidInput("bounds must match initial_filters length".into()));
    }
    if let Some(w) = weights
        && w.len() != m
    {
        return Err(DspError::InvalidInput("weights must match freqs_hz length".into()));
    }
    if !(sample_rate > 0.0 && sample_rate.is_finite()) {
        return Err(DspError::InvalidInput("sample_rate must be positive".into()));
    }

    let k = initial_filters.len();
    let p_dim = k * 3;
    let nyquist = sample_rate * 0.49;

    // Parameter vector per band: [log2(freq_hz), log2(q), gain_db]
    let mut params = Vec::with_capacity(p_dim);
    let mut lo = Vec::with_capacity(p_dim);
    let mut hi = Vec::with_capacity(p_dim);
    for (i, &f) in initial_filters.iter().enumerate() {
        let Some((hz, q, g)) = filter_params(f) else {
            return Err(DspError::InvalidInput("optimize_biquads supports peaking, low_shelf, and high_shelf filters".into()));
        };
        let b = bounds[i];
        let f_lo = b.min_freq_hz.clamp(1.0, nyquist);
        let f_hi = b.max_freq_hz.clamp(f_lo, nyquist);
        let q_lo = b.min_q.max(0.1);
        let q_hi = b.max_q.max(q_lo);
        let g_lo = b.min_gain_db;
        let g_hi = b.max_gain_db.max(g_lo);
        params.push(hz.clamp(f_lo, f_hi).log2());
        params.push(q.clamp(q_lo, q_hi).log2());
        params.push(g.clamp(g_lo, g_hi));
        lo.extend_from_slice(&[f_lo.log2(), q_lo.log2(), g_lo]);
        hi.extend_from_slice(&[f_hi.log2(), q_hi.log2(), g_hi]);
    }

    let sqrt_w: Vec<f64> = match weights {
        Some(w) => w.iter().map(|&v| v.max(0.0).sqrt()).collect(),
        None => vec![1.0; m],
    };
    let w_sum: f64 = sqrt_w.iter().map(|v| v * v).sum::<f64>().max(1e-12);
    let desired_eq: Vec<f64> = target_db.iter().zip(measured_db.iter()).map(|(&t, &me)| t - me).collect();

    let eval_eq = |p: &[f64]| -> Result<(Vec<FilterKind>, Vec<BiquadCoeffs>, Vec<f64>)> {
        let mut filts = Vec::with_capacity(k);
        let mut secs = Vec::with_capacity(k);
        for i in 0..k {
            let f = with_params(initial_filters[i], 2.0_f64.powf(p[3 * i]), 2.0_f64.powf(p[3 * i + 1]), p[3 * i + 2]);
            secs.push(rbj_biquad(f, sample_rate)?);
            filts.push(f);
        }
        let (mag, _) = cascade_response(&secs, freqs_hz, sample_rate)?;
        Ok((filts, secs, mag))
    };

    let cost_of = |eq_db: &[f64]| -> f64 {
        eq_db
            .iter()
            .enumerate()
            .map(|(i, &e)| {
                let r = sqrt_w[i] * (e - desired_eq[i]);
                r * r
            })
            .sum()
    };

    let (_, _, mut cur_eq) = eval_eq(&params)?;
    let mut cur_cost = cost_of(&cur_eq);
    let mut lambda = 1e-2_f64;
    let mut iters_done = 0usize;

    for iter in 0..max_iters.clamp(1, 200) {
        iters_done = iter + 1;
        // Build weighted Jacobian J (m x p_dim) via forward finite differences.
        let mut jac = vec![0.0_f64; m * p_dim];
        let mut res = vec![0.0_f64; m];
        for i in 0..m {
            res[i] = sqrt_w[i] * (cur_eq[i] - desired_eq[i]);
        }
        for j in 0..p_dim {
            let eps = if j % 3 == 2 { 1e-3 } else { 1e-4 };
            let mut p_pert = params.clone();
            let stepped = (p_pert[j] + eps).min(hi[j]);
            let actual_step = if (stepped - p_pert[j]).abs() < 1e-9 {
                let back = (p_pert[j] - eps).max(lo[j]);
                let d = back - p_pert[j];
                p_pert[j] = back;
                d
            } else {
                p_pert[j] = stepped;
                stepped - params[j]
            };
            if actual_step.abs() < 1e-12 {
                continue;
            }
            if let Ok((_, _, eq_p)) = eval_eq(&p_pert) {
                for i in 0..m {
                    jac[i * p_dim + j] = sqrt_w[i] * (eq_p[i] - cur_eq[i]) / actual_step;
                }
            }
        }

        // Normal equations: (J^T J + lambda * diag(J^T J + I)) * step = -J^T r
        let mut jtj = vec![0.0_f64; p_dim * p_dim];
        let mut g = vec![0.0_f64; p_dim];
        for i in 0..m {
            let row = &jac[i * p_dim..(i + 1) * p_dim];
            let ri = res[i];
            for a in 0..p_dim {
                g[a] -= row[a] * ri;
                for b in a..p_dim {
                    jtj[a * p_dim + b] += row[a] * row[b];
                }
            }
        }
        for a in 0..p_dim {
            for b in 0..a {
                jtj[a * p_dim + b] = jtj[b * p_dim + a];
            }
        }

        let mut accepted = false;
        for _ in 0..8 {
            let mut lhs = jtj.clone();
            for a in 0..p_dim {
                let diag = lhs[a * p_dim + a];
                lhs[a * p_dim + a] = diag + lambda * (diag + 1.0);
            }
            if let Some(step) = solve_linear_system(&mut lhs, &g, p_dim) {
                let mut cand = params.clone();
                for j in 0..p_dim {
                    cand[j] = (cand[j] + step[j]).clamp(lo[j], hi[j]);
                }
                if let Ok((_, _, cand_eq)) = eval_eq(&cand) {
                    let cand_cost = cost_of(&cand_eq);
                    if cand_cost < cur_cost {
                        let improvement = cur_cost - cand_cost;
                        params = cand;
                        cur_eq = cand_eq;
                        cur_cost = cand_cost;
                        lambda = (lambda * 0.3).max(1e-7);
                        accepted = true;
                        if improvement < 1e-6 * cur_cost.max(1.0) {
                            let (filters, sections, eq_mag_db) = eval_eq(&params)?;
                            return Ok(OptimizeBiquadsResult {
                                filters,
                                sections,
                                eq_mag_db,
                                residual_rms_db: (cur_cost / w_sum).sqrt(),
                                iterations: iters_done,
                            });
                        }
                        break;
                    }
                }
            }
            lambda = (lambda * 5.0).min(1e7);
        }
        if !accepted {
            break;
        }
    }

    let (filters, sections, eq_mag_db) = eval_eq(&params)?;
    Ok(OptimizeBiquadsResult {
        filters,
        sections,
        eq_mag_db,
        residual_rms_db: (cur_cost / w_sum).sqrt(),
        iterations: iters_done,
    })
}

/// Gaussian elimination with partial pivoting for small dense systems `A x = b`.
fn solve_linear_system(a: &mut [f64], b: &[f64], n: usize) -> Option<Vec<f64>> {
    let mut rhs = b.to_vec();
    for col in 0..n {
        let mut pivot = col;
        let mut best = a[col * n + col].abs();
        for row in (col + 1)..n {
            let v = a[row * n + col].abs();
            if v > best {
                best = v;
                pivot = row;
            }
        }
        if best < 1e-14 {
            return None;
        }
        if pivot != col {
            for k in col..n {
                a.swap(col * n + k, pivot * n + k);
            }
            rhs.swap(col, pivot);
        }
        let diag = a[col * n + col];
        for row in (col + 1)..n {
            let factor = a[row * n + col] / diag;
            a[row * n + col] = 0.0;
            for k in (col + 1)..n {
                a[row * n + k] -= factor * a[col * n + k];
            }
            rhs[row] -= factor * rhs[col];
        }
    }
    let mut x = vec![0.0_f64; n];
    for row in (0..n).rev() {
        let mut sum = rhs[row];
        for k in (row + 1)..n {
            sum -= a[row * n + k] * x[k];
        }
        x[row] = sum / a[row * n + row];
    }
    Some(x)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peaking_biquad_hits_exact_gain_at_center_freq() {
        let c = rbj_biquad(FilterKind::Peaking { freq_hz: 1000.0, q: 2.0, gain_db: -6.0 }, 48000.0).unwrap();
        let h = section_response(c, 1000.0, 48000.0);
        assert!((amplitude_to_db(h.norm()) - (-6.0)).abs() < 1e-9);
    }

    #[test]
    fn lr4_lowpass_and_highpass_sum_flat_at_crossover() {
        let lp = linkwitz_riley_sections(false, 4, 80.0, 48000.0).unwrap();
        let hp = linkwitz_riley_sections(true, 4, 80.0, 48000.0).unwrap();
        for hz in [20.0, 80.0, 200.0, 1000.0] {
            let mut h_lp = Complex64::new(1.0, 0.0);
            for &s in &lp {
                h_lp *= section_response(s, hz, 48000.0);
            }
            let mut h_hp = Complex64::new(1.0, 0.0);
            for &s in &hp {
                h_hp *= section_response(s, hz, 48000.0);
            }
            let sum_db = amplitude_to_db((h_lp + h_hp).norm());
            assert!(sum_db.abs() < 1e-4, "LR4 sum at {hz} Hz was {sum_db} dB");
        }
    }

    #[test]
    fn filtfilt_preserves_zero_phase_symmetry() {
        let mut ir = vec![0.0; 256];
        ir[128] = 1.0;
        let secs = butterworth_sections(false, 2, 4000.0, 48000.0).unwrap();
        let y = filtfilt_samples(&ir, &secs).unwrap();
        // Zero-phase impulse response must remain symmetric around sample 128.
        for offset in 1..20 {
            assert!(
                (y[128 - offset] - y[128 + offset]).abs() < 1e-9,
                "asymmetry at offset {offset}: {} vs {}",
                y[128 - offset],
                y[128 + offset]
            );
        }
    }

    #[test]
    fn optimize_biquads_recovers_known_peaking_notch() {
        let freqs = crate::grid::log_frequency_grid(20.0, 2000.0, 24.0).unwrap();
        let true_peak = rbj_biquad(FilterKind::Peaking { freq_hz: 120.0, q: 3.0, gain_db: 8.0 }, 48000.0).unwrap();
        let (measured_db, _) = cascade_response(&[true_peak], &freqs, 48000.0).unwrap();
        let target_db = vec![0.0; freqs.len()];

        let init = [FilterKind::Peaking { freq_hz: 100.0, q: 1.5, gain_db: -3.0 }];
        let bounds = [BiquadBounds {
            min_freq_hz: 40.0,
            max_freq_hz: 400.0,
            min_q: 0.5,
            max_q: 10.0,
            min_gain_db: -15.0,
            max_gain_db: 6.0,
        }];
        let res = optimize_biquads(&freqs, &measured_db, &target_db, &init, &bounds, None, 48000.0, 50).unwrap();
        assert!(res.residual_rms_db < 0.1, "expected tight fit, got {} dB RMS", res.residual_rms_db);
    }
}
