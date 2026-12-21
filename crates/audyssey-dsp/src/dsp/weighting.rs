//! Frequency weighting and level helpers: pink and C weighting,
//! Butterworth-style high-pass and low-pass magnitudes, normalized bandpass
//! weighting, and weighted RMS level.

use crate::dsp::{
    divide, rms, scalar_divide, sqrt_inverse, square_root,
};

/// The 48 kHz reference grid: 8193 bins from 0 to 24000 Hz.
pub const REFERENCE_FREQ_COUNT: usize = 0x2001;

/// The 8193-bin reference grid: 0 to 24000 Hz.
pub fn reference_frequencies() -> Vec<f32> {
    crate::dsp::linspace_from_zero(24000.0, REFERENCE_FREQ_COUNT)
}

/// `values / c`.
pub fn div_scalar(values: &[f32], c: f32) -> Vec<f32> {
    let reciprocal = 1.0f32 / c;
    values.iter().map(|v| v * reciprocal).collect()
}

/// Element-wise product.
pub fn mul(a: &[f32], b: &[f32]) -> Vec<f32> {
    assert_eq!(a.len(), b.len(), "mul length mismatch");
    a.iter().zip(b).map(|(x, y)| x * y).collect()
}

/// Square plus scalar: `a.mul_add(a, c)`.
pub fn sqr_add_scalar(values: &[f32], c: f32) -> Vec<f32> {
    values
        .iter()
        .map(|&v| v.mul_add(v, c))
        .collect()
}

/// Low-pass magnitude `gain * fc^n / sqrt(f^(2n) + fc^(2n))`, evaluated as
/// `scalar_divide(sqrt(sqr_add_scalar(f^n, fc^(2n))), fc^n * gain)`.
pub fn set_lowpass(
    freqs: &[f32],
    cutoff: f32,
    order: u32,
    gain: f32,
) -> Vec<f32> {
    let f_pow: Vec<f32> = freqs.iter().map(|&f| f.powi((order) as i32)).collect();
    let c_pow = cutoff.powi((order) as i32);
    let c_2pow = cutoff.powi((order * 2) as i32);
    let denom = square_root(&sqr_add_scalar(&f_pow, c_2pow));
    scalar_divide(&denom, c_pow * gain)
}

/// High-pass magnitude `(f/fc)^n / sqrt((f/fc)^(2n) + 1)` with `f/fc`
/// computed by [`div_scalar`].
pub fn set_highpass(
    freqs: &[f32],
    cutoff: f32,
    order: u32,
) -> Vec<f32> {
    let f_pow: Vec<f32> = div_scalar(freqs, cutoff)
        .iter()
        .map(|&x| x.powi((order) as i32))
        .collect();
    let denom = square_root(&sqr_add_scalar(&f_pow, 1.0));
    divide(&f_pow, &denom)
}

/// Pink weighting `1/sqrt(f)`. A DC bin takes the value of the next bin.
pub fn set_pink(freqs: &[f32]) -> Vec<f32> {
    match freqs {
        [] => Vec::new(),
        [f] if *f == 0.0 => vec![1.0],
        [first, rest @ ..] if *first == 0.0 => {
            let mut result = Vec::with_capacity(freqs.len());
            result.push(sqrt_inverse(rest[0]));
            result.extend(rest.iter().map(|&f| sqrt_inverse(f)));
            result
        }
        _ => freqs.iter().map(|&f| sqrt_inverse(f)).collect(),
    }
}

/// C weighting: `scalar_divide(f2.mul_add(f2 + c1, c2), c3) * f2` with
/// `f2 = f*f`.
pub fn set_c_weight(freqs: &[f32]) -> Vec<f32> {
    const C1: f32 = 1.4884043e+08_f32;
    const C2: f32 = 6.316174e+10_f32;
    const C3: f32 = 1.4884e+08_f32;
    let f2: Vec<f32> = freqs.iter().map(|f| f * f).collect();
    let temp2: Vec<f32> = f2
        .iter()
        .map(|&x| x.mul_add(x + C1, C2))
        .collect();
    let temp3 = scalar_divide(&temp2, C3);
    mul(&temp3, &f2)
}

/// Combined level weighting normalized to RMS 1: pink * C, then 3rd-order
/// high-pass and low-pass, then [`div_scalar`] by the RMS.
pub fn set_weighting(
    freqs: &[f32],
    highpass_cutoff: f32,
    lowpass_cutoff: f32,
) -> Vec<f32> {
    let combined = mul(&set_pink(freqs), &set_c_weight(freqs));
    let combined = mul(&combined, &set_highpass(freqs, highpass_cutoff, 3));
    let combined = mul(
        &combined,
        &set_lowpass(freqs, lowpass_cutoff, 3, 1.0),
    );
    let level = rms(&combined);
    if level > 0.0 {
        div_scalar(&combined, level)
    } else {
        combined
    }
}

/// Subwoofer weighting (30 Hz high-pass, 80 Hz low-pass).
pub fn set_sub_weighting(freqs: &[f32]) -> Vec<f32> {
    set_weighting(freqs, 30.0, 80.0)
}

/// Satellite weighting (500 Hz high-pass, 2000 Hz low-pass).
pub fn set_sat_weighting(freqs: &[f32]) -> Vec<f32> {
    set_weighting(freqs, 500.0, 2000.0)
}

/// The weighting for a channel type.
pub fn channel_weighting(
    freqs: &[f32],
    is_subwoofer: bool,
) -> Vec<f32> {
    if is_subwoofer {
        set_sub_weighting(freqs)
    } else {
        set_sat_weighting(freqs)
    }
}

/// Weighted RMS level: the product is rounded, then [`rms`] with offset 0.
pub fn compute_level(magnitude: &[f32], weighting: &[f32]) -> f32 {
    rms(&mul(magnitude, weighting))
}
