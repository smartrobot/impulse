//! UMIK-1 style calibration files, and correcting responses with them.
//!
//! Format (as miniDSP ships it): quoted header lines, the first carrying
//! `Sens Factor =<dB>dB, SERNO: <serial>`, then one `frequency<ws>dB` pair
//! per line (an optional third column, phase, is ignored). The dB values are
//! the mic's deviation from flat, so the correction is their negation.
//!
//! Correction is a minimum-phase FIR built from the inverted magnitude
//! (cepstral method), so it changes timing only by the mic's own small
//! minimum-phase group delay and keeps the response causal. Applying it is
//! optional: uncorrected responses remain valid, and the manifest records
//! whether it was applied.

use crate::{Error, Result};
use realfft::RealFftPlanner;
use realfft::num_complex::Complex;

#[derive(Debug, Clone, PartialEq)]
pub struct CalFile {
    pub serial: Option<String>,
    pub sens_factor_db: Option<f64>,
    /// (frequency Hz, deviation dB), ascending frequency.
    pub points: Vec<(f64, f64)>,
}

impl CalFile {
    pub fn parse(text: &str) -> Result<Self> {
        let mut serial = None;
        let mut sens = None;
        let mut points: Vec<(f64, f64)> = Vec::new();
        for (n, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('*') {
                continue;
            }
            if line.starts_with('"') {
                let inner = line.trim_matches('"');
                for part in inner.split(',') {
                    let part = part.trim();
                    if let Some(v) = part.strip_prefix("Sens Factor") {
                        let v = v.trim_start_matches([' ', '=']).trim_end_matches("dB").trim();
                        sens = v.parse().ok();
                    } else if let Some(v) = part.strip_prefix("SERNO:") {
                        serial = Some(v.trim().to_string());
                    }
                }
                continue;
            }
            let mut cols = line.split_whitespace();
            let (Some(f), Some(db)) = (cols.next(), cols.next()) else {
                return Err(Error::CalFile(format!("line {}: expected frequency and dB: {line:?}", n + 1)));
            };
            let (f, db): (f64, f64) = match (f.parse(), db.parse()) {
                (Ok(f), Ok(db)) => (f, db),
                _ => return Err(Error::CalFile(format!("line {}: not numbers: {line:?}", n + 1))),
            };
            if !(f > 0.0 && f.is_finite() && db.is_finite()) {
                return Err(Error::CalFile(format!("line {}: invalid point {f} Hz {db} dB", n + 1)));
            }
            if points.last().is_some_and(|&(prev, _)| f <= prev) {
                return Err(Error::CalFile(format!("line {}: frequencies must ascend", n + 1)));
            }
            points.push((f, db));
        }
        if points.len() < 2 {
            return Err(Error::CalFile("fewer than two calibration points".into()));
        }
        Ok(Self { serial, sens_factor_db: sens, points })
    }

    /// Mic deviation (dB) at `freq`: linear in log-frequency between points,
    /// held constant beyond the first and last point.
    pub fn deviation_db(&self, freq: f64) -> f64 {
        let p = &self.points;
        if freq <= p[0].0 {
            return p[0].1;
        }
        if freq >= p[p.len() - 1].0 {
            return p[p.len() - 1].1;
        }
        let i = p.partition_point(|&(f, _)| f <= freq);
        let (f0, d0) = p[i - 1];
        let (f1, d1) = p[i];
        let t = (freq.ln() - f0.ln()) / (f1.ln() - f0.ln());
        d0 + t * (d1 - d0)
    }

    /// Minimum-phase FIR of `taps` samples whose magnitude is the inverse of
    /// the mic deviation (unity at frequencies where the deviation is 0 dB).
    pub fn correction_filter(&self, sample_rate: u32, taps: usize) -> Vec<f32> {
        let n = (taps * 8).next_power_of_two().max(1 << 16);
        let bins = n / 2 + 1;
        let mut planner = RealFftPlanner::<f64>::new();
        // log|H| on the FFT grid (DC takes the lowest point's value).
        let mut log_mag: Vec<Complex<f64>> = (0..bins)
            .map(|k| {
                let f = (k as f64 * sample_rate as f64 / n as f64).max(self.points[0].0);
                Complex::new(-self.deviation_db(f) / 20.0 * std::f64::consts::LN_10, 0.0)
            })
            .collect();
        // Real cepstrum.
        let mut cep = vec![0.0; n];
        planner.plan_fft_inverse(n).process(&mut log_mag, &mut cep).expect("cepstrum ifft");
        for c in &mut cep {
            *c /= n as f64;
        }
        // Fold to the causal (minimum-phase) cepstrum.
        for k in 1..n / 2 {
            cep[k] *= 2.0;
            cep[n - k] = 0.0;
        }
        let mut spec = vec![Complex::new(0.0, 0.0); bins];
        planner.plan_fft_forward(n).process(&mut cep, &mut spec).expect("cepstrum fft");
        let mut min_phase: Vec<Complex<f64>> = spec.iter().map(|z| z.exp()).collect();
        let mut h = vec![0.0; n];
        planner.plan_fft_inverse(n).process(&mut min_phase, &mut h).expect("filter ifft");
        // Truncate with a half-Hann fade over the last eighth.
        let fade = (taps / 8).max(1);
        (0..taps)
            .map(|i| {
                let w = if i + fade >= taps {
                    let x = (taps - i) as f64 / fade as f64;
                    0.5 - 0.5 * (std::f64::consts::PI * x).cos()
                } else {
                    1.0
                };
                (h[i] / n as f64 * w) as f32
            })
            .collect()
    }
}

/// Convolve `response` with `filter`, keeping the response's length and time
/// axis (the filter is causal, so sample 0 stays sample 0).
pub fn apply(response: &[f32], filter: &[f32]) -> Vec<f32> {
    let n = (response.len() + filter.len()).next_power_of_two();
    let mut planner = RealFftPlanner::<f64>::new();
    let fwd = planner.plan_fft_forward(n);
    let mut a: Vec<f64> = response.iter().map(|&x| x as f64).chain(std::iter::repeat(0.0)).take(n).collect();
    let mut b: Vec<f64> = filter.iter().map(|&x| x as f64).chain(std::iter::repeat(0.0)).take(n).collect();
    let mut fa = fwd.make_output_vec();
    let mut fb = fwd.make_output_vec();
    fwd.process(&mut a, &mut fa).expect("fft");
    fwd.process(&mut b, &mut fb).expect("fft");
    let mut prod: Vec<Complex<f64>> = fa.iter().zip(&fb).map(|(x, y)| x * y).collect();
    let mut out = vec![0.0; n];
    planner.plan_fft_inverse(n).process(&mut prod, &mut out).expect("ifft");
    out.truncate(response.len());
    out.into_iter().map(|x| (x / n as f64) as f32).collect()
}
