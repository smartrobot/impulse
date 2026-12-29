//! Parametric EQ and crossover biquad synthesis in **MiniDSP sign convention**.
//!
//! MiniDSP hardware (2x4 HD, Flex, DDRC-24) evaluates:
//! `y[n] = b0*x[n] + b1*x[n-1] + b2*x[n-2] + a1*y[n-1] + a2*y[n-2]`
//! so `a1` and `a2` are negated relative to the standard RBJ Audio EQ Cookbook.
//!
//! Always pass the target MiniDSP's **internal DSP sample rate** (e.g. `96_000.0`
//! on 2x4 HD / non-Dirac Flex, `48_000.0` on DDRC-24 / Flex HT).

use crate::types::Biquad;
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

/// High-level parametric filter specification convertible to a MiniDSP [`Biquad`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PeqFilter {
    Peaking { freq_hz: f64, gain_db: f64, q: f64 },
    LowShelf { freq_hz: f64, gain_db: f64, q: f64 },
    HighShelf { freq_hz: f64, gain_db: f64, q: f64 },
    LowPass { freq_hz: f64, q: f64 },
    HighPass { freq_hz: f64, q: f64 },
    AllPass { freq_hz: f64, q: f64 },
    Bypass,
}

impl PeqFilter {
    /// Synthesize MiniDSP-convention biquad coefficients at `dsp_rate_hz`.
    pub fn to_biquad(&self, dsp_rate_hz: f64, index: Option<u16>) -> Result<Biquad, String> {
        if !(dsp_rate_hz.is_finite() && dsp_rate_hz >= 8_000.0) {
            return Err(format!("invalid MiniDSP sample rate {dsp_rate_hz} Hz"));
        }
        let nyquist = dsp_rate_hz * 0.5;
        let check_fq = |f: f64, q: f64| -> Result<(), String> {
            if !(f.is_finite() && f > 0.5 && f < nyquist * 0.99) {
                return Err(format!("filter frequency {f} Hz out of range for {dsp_rate_hz} Hz DSP"));
            }
            if !(q.is_finite() && q > 0.05 && q <= 50.0) {
                return Err(format!("filter Q {q} out of range (0.05..=50)"));
            }
            Ok(())
        };

        let (b0, b1, b2, a0, a1_rbj, a2_rbj) = match *self {
            Self::Bypass => return Ok(Biquad::bypass(index)),
            Self::Peaking { freq_hz, gain_db, q } => {
                check_fq(freq_hz, q)?;
                let a = 10f64.powf(gain_db / 40.0);
                let w0 = 2.0 * PI * freq_hz / dsp_rate_hz;
                let (sin_w, cos_w) = w0.sin_cos();
                let alpha = sin_w / (2.0 * q);
                (1.0 + alpha * a, -2.0 * cos_w, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * cos_w, 1.0 - alpha / a)
            }
            Self::LowShelf { freq_hz, gain_db, q } => {
                check_fq(freq_hz, q)?;
                let a = 10f64.powf(gain_db / 40.0);
                let w0 = 2.0 * PI * freq_hz / dsp_rate_hz;
                let (sin_w, cos_w) = w0.sin_cos();
                let alpha = sin_w / (2.0 * q);
                let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) - (a - 1.0) * cos_w + two_sqrt_a_alpha),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w),
                    a * ((a + 1.0) - (a - 1.0) * cos_w - two_sqrt_a_alpha),
                    (a + 1.0) + (a - 1.0) * cos_w + two_sqrt_a_alpha,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cos_w),
                    (a + 1.0) + (a - 1.0) * cos_w - two_sqrt_a_alpha,
                )
            }
            Self::HighShelf { freq_hz, gain_db, q } => {
                check_fq(freq_hz, q)?;
                let a = 10f64.powf(gain_db / 40.0);
                let w0 = 2.0 * PI * freq_hz / dsp_rate_hz;
                let (sin_w, cos_w) = w0.sin_cos();
                let alpha = sin_w / (2.0 * q);
                let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) + (a - 1.0) * cos_w + two_sqrt_a_alpha),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w),
                    a * ((a + 1.0) + (a - 1.0) * cos_w - two_sqrt_a_alpha),
                    (a + 1.0) - (a - 1.0) * cos_w + two_sqrt_a_alpha,
                    2.0 * ((a - 1.0) - (a + 1.0) * cos_w),
                    (a + 1.0) - (a - 1.0) * cos_w - two_sqrt_a_alpha,
                )
            }
            Self::LowPass { freq_hz, q } => {
                check_fq(freq_hz, q)?;
                let w0 = 2.0 * PI * freq_hz / dsp_rate_hz;
                let (sin_w, cos_w) = w0.sin_cos();
                let alpha = sin_w / (2.0 * q);
                ((1.0 - cos_w) * 0.5, 1.0 - cos_w, (1.0 - cos_w) * 0.5, 1.0 + alpha, -2.0 * cos_w, 1.0 - alpha)
            }
            Self::HighPass { freq_hz, q } => {
                check_fq(freq_hz, q)?;
                let w0 = 2.0 * PI * freq_hz / dsp_rate_hz;
                let (sin_w, cos_w) = w0.sin_cos();
                let alpha = sin_w / (2.0 * q);
                ((1.0 + cos_w) * 0.5, -(1.0 + cos_w), (1.0 + cos_w) * 0.5, 1.0 + alpha, -2.0 * cos_w, 1.0 - alpha)
            }
            Self::AllPass { freq_hz, q } => {
                check_fq(freq_hz, q)?;
                let w0 = 2.0 * PI * freq_hz / dsp_rate_hz;
                let (sin_w, cos_w) = w0.sin_cos();
                let alpha = sin_w / (2.0 * q);
                (1.0 - alpha, -2.0 * cos_w, 1.0 + alpha, 1.0 + alpha, -2.0 * cos_w, 1.0 - alpha)
            }
        };

        // MiniDSP convention: negate a1 and a2 after normalizing by a0.
        Ok(Biquad {
            index,
            b0: (b0 / a0) as f32,
            b1: (b1 / a0) as f32,
            b2: (b2 / a0) as f32,
            a1: (-a1_rbj / a0) as f32,
            a2: (-a2_rbj / a0) as f32,
        })
    }
}

/// Evaluate the magnitude (dB) of a MiniDSP-convention [`Biquad`] at `freq_hz`.
pub fn biquad_mag_db(b: &Biquad, freq_hz: f64, dsp_rate_hz: f64) -> f64 {
    let w = 2.0 * PI * freq_hz / dsp_rate_hz;
    let c1 = w.cos();
    let s1 = -w.sin();
    let c2 = (2.0 * w).cos();
    let s2 = -(2.0 * w).sin();
    let num_re = b.b0 as f64 + (b.b1 as f64) * c1 + (b.b2 as f64) * c2;
    let num_im = (b.b1 as f64) * s1 + (b.b2 as f64) * s2;
    // MiniDSP uses y = b*x + a1*y[-1] + a2*y[-2], so H(z) denominator is 1 - a1*z^-1 - a2*z^-2.
    let den_re = 1.0 - (b.a1 as f64) * c1 - (b.a2 as f64) * c2;
    let den_im = -(b.a1 as f64) * s1 - (b.a2 as f64) * s2;
    let mag2 = (num_re * num_re + num_im * num_im) / (den_re * den_re + den_im * den_im).max(1e-30);
    10.0 * mag2.max(1e-30).log10()
}
