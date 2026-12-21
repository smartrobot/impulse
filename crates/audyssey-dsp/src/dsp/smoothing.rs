//! Variable-width fractional-octave smoothing.

use crate::dsp::{divide, round_to_int, sum};
use crate::dsp::weighting::set_pink;

pub use crate::dsp::interp::linear;

/// Element-wise `max(a, b)` for a finite `b`: NaN in `a` propagates.
fn np_maximum(a: f32, b: f32) -> f32 {
    if a.is_nan() || a >= b { a } else { b }
}

/// Variable-width octave smoothing from one frequency grid onto another.
///
/// 1. Output bins at 0 Hz copy `mag_in[0]`.
/// 2. `weighted = mag_in * pink(freqs_in)`.
/// 3. For each other output bin at `f` with octave width `w`: the input range
///    `f / m .. f * m` with `m = 2^(w/2)`, as bin indices clamped to `[1, n-1]`.
/// 4. Per distinct range: the geometric mean of `weighted` over the range
///    divided by the geometric mean of `pink` (the numerator alone if that is
///    not positive), placed at the range's log-centre frequency.
/// 5. The output is [`linear`] interpolation of those values over log frequency.
///
/// Panics on fewer than two input bins, mismatched lengths or non-finite values.
pub fn smooth_n_octave(
    freqs_in: &[f32],
    mag_in: &[f32],
    octave_widths: &[f32],
    freqs_out: &[f32],
) -> Vec<f32> {
    let n_in = freqs_in.len();
    let n_out = freqs_out.len();
    assert_eq!(mag_in.len(), n_in, "smooth_n_octave: magnitude length");
    assert_eq!(octave_widths.len(), n_out, "smooth_n_octave: width length");
    assert!(n_in >= 2, "smooth_n_octave: needs at least two input bins");
    assert!(
        n_in - 1 < 1 << 24,
        "smooth_n_octave: n_in - 1 must be exact in f32"
    );
    assert!(
        freqs_in
            .iter()
            .chain(mag_in)
            .chain(octave_widths)
            .chain(freqs_out)
            .all(|v| v.is_finite()),
        "smooth_n_octave: non-finite input"
    );

    let mut result = vec![0.0f32; n_out];
    let mut out_start = 0;
    while out_start < n_out && freqs_out[out_start] == 0.0 {
        result[out_start] = mag_in[0];
        out_start += 1;
    }
    if out_start >= n_out {
        return result;
    }

    let pink = set_pink(freqs_in);
    let weighted: Vec<f32> = mag_in.iter().zip(&pink).map(|(m, p)| m * p).collect();

    let freq_step = freqs_in[n_in - 1] / (n_in - 1) as f32;
    let inv_freq_step = 1.0f32 / freq_step;

    let active_freqs = &freqs_out[out_start..];
    let half_ln2 = 0.3465736_f32;
    let multipliers: Vec<f32> = octave_widths[out_start..]
        .iter()
        .map(|&w| (w * half_ln2).exp())
        .collect();
    let scaled: Vec<f32> = active_freqs.iter().map(|&f| f * inv_freq_step).collect();

    let max_idx = (n_in - 1) as i64;
    let to_index = |v: f32| -> usize {
        assert!(
            v.abs() < 2_147_483_000.0,
            "smooth_n_octave: index outside int32"
        );
        (round_to_int(v) as i64).clamp(1, max_idx) as usize
    };
    let low: Vec<usize> = divide(&scaled, &multipliers)
        .into_iter()
        .map(to_index)
        .collect();
    let high: Vec<usize> = scaled
        .iter()
        .zip(&multipliers)
        .map(|(&s, &m)| to_index(s * m))
        .collect();

    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for (&lo, &hi) in low.iter().zip(&high) {
        if ranges.last() != Some(&(lo, hi)) {
            ranges.push((lo, hi));
        }
    }

    let log_weighted: Vec<f32> = weighted.iter().map(|&v| v.ln()).collect();
    let log_pink: Vec<f32> = pink.iter().map(|&v| v.ln()).collect();
    let log_average = |logs: &[f32]| -> f32 {
        // `hi >= lo` always holds here, so the span is non-empty.
        (sum(logs) / logs.len() as f32).exp()
    };
    let squared_step = freq_step * freq_step;
    let mut values = Vec::with_capacity(ranges.len());
    let mut centers = Vec::with_capacity(ranges.len());
    for &(lo, hi) in &ranges {
        assert!(hi >= lo, "smooth_n_octave: empty range");
        let weighted_avg = log_average(&log_weighted[lo..=hi]);
        let pink_avg = log_average(&log_pink[lo..=hi]);
        values.push(if pink_avg > 0.0 {
            weighted_avg / pink_avg
        } else {
            weighted_avg
        });
        let product = lo as f32 * hi as f32;
        centers.push(0.5f32 * (product * squared_step).ln());
    }

    let floor = 1e-10_f32;
    let log_freqs_out: Vec<f32> = active_freqs
        .iter()
        .map(|&f| (np_maximum(f, floor)).ln())
        .collect();
    let smoothed = linear(&log_freqs_out, &centers, &values);
    result[out_start..].copy_from_slice(&smoothed);
    result
}
