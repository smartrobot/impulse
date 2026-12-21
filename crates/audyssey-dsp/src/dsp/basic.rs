//! Small numeric helpers and the real FFT.

use realfft::RealFftPlanner;

/// One-sided spectrum of a real signal: bins `0..=n/2`.
#[derive(Clone, Debug, PartialEq)]
pub struct HalfSpectrum {
    pub re: Vec<f32>,
    pub im: Vec<f32>,
}

/// Forward real FFT of `signal` zero-padded to `length` (`X_k = sum x_n e^{-2 pi i k n / N}`).
pub fn rfft(signal: &[f32], length: usize) -> HalfSpectrum {
    assert!(signal.len() <= length, "FFT input must fit the FFT length");
    let fft = RealFftPlanner::<f32>::new().plan_fft_forward(length);
    let mut input = fft.make_input_vec();
    input[..signal.len()].copy_from_slice(signal);
    let mut out = fft.make_output_vec();
    fft.process(&mut input, &mut out).expect("FFT lengths match");
    HalfSpectrum { re: out.iter().map(|c| c.re).collect(), im: out.iter().map(|c| c.im).collect() }
}

/// Inverse of [`rfft`], scaled by `1/N`; `N = 2 * (bins - 1)`.
pub fn irfft(spectrum: &HalfSpectrum) -> Vec<f32> {
    let bins = spectrum.re.len();
    assert!(bins >= 2 && spectrum.im.len() == bins, "IFFT input must be a half spectrum");
    let n = 2 * (bins - 1);
    let fft = RealFftPlanner::<f32>::new().plan_fft_inverse(n);
    let mut input: Vec<_> = spectrum.re.iter().zip(&spectrum.im).map(|(&re, &im)| realfft::num_complex::Complex::new(re, im)).collect();
    input[0].im = 0.0;
    input[bins - 1].im = 0.0;
    let mut out = fft.make_output_vec();
    fft.process(&mut input, &mut out).expect("FFT lengths match");
    let scale = 1.0 / n as f32;
    out.iter().map(|v| v * scale).collect()
}

/// Root mean square.
pub fn rms(values: &[f32]) -> f32 {
    (values.iter().map(|v| v * v).sum::<f32>() / values.len() as f32).sqrt()
}

/// Dot product.
pub fn dot(a: &[f32], b: &[f32]) -> f32 {
    assert_eq!(a.len(), b.len(), "dot length mismatch");
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// `sqrt(re^2 + im^2)` per bin.
pub fn magnitude(re: &[f32], im: &[f32]) -> Vec<f32> {
    assert_eq!(re.len(), im.len(), "magnitude length mismatch");
    re.iter().zip(im).map(|(r, i)| r.hypot(*i)).collect()
}

/// Arithmetic mean.
pub fn mean(values: &[f32]) -> f32 {
    assert!(!values.is_empty(), "mean of an empty slice");
    sum(values) / values.len() as f32
}

/// dB to linear amplitude: `10^(db / 20)`.
pub fn db_to_linear(db: &[f32]) -> Vec<f32> {
    db.iter().map(|&x| 10f32.powf(x / 20.0)).collect()
}

/// Bin index of `freq` on a grid of `freq_count` bins from 0 to `sample_rate / 2`
/// (nearest bin, ties to even).
pub fn frequency_to_index(freq: f64, freq_count: usize, sample_rate: f64) -> usize {
    let index = (freq * (freq_count - 1) as f64 / (sample_rate / 2.0)).round_ties_even();
    assert!(index >= 0.0, "negative frequency index");
    index as usize
}

/// Element-wise `a / b`.
pub fn divide(a: &[f32], b: &[f32]) -> Vec<f32> {
    assert_eq!(a.len(), b.len(), "divide length mismatch");
    a.iter().zip(b).map(|(x, y)| x / y).collect()
}

/// Element-wise `scalar / v`.
pub fn scalar_divide(values: &[f32], scalar: f32) -> Vec<f32> {
    values.iter().map(|v| scalar / v).collect()
}

/// Element-wise `1 / v`.
pub fn inverse(values: &[f32]) -> Vec<f32> {
    values.iter().map(|v| 1.0 / v).collect()
}

/// Element-wise square root.
pub fn square_root(values: &[f32]) -> Vec<f32> {
    values.iter().map(|v| v.sqrt()).collect()
}

/// `1 / sqrt(v)`.
pub fn sqrt_inverse(value: f32) -> f32 {
    1.0 / value.sqrt()
}

/// Sum, left to right.
pub fn sum(values: &[f32]) -> f32 {
    values.iter().sum()
}

/// Round half away from zero.
pub fn round_to_int(value: f32) -> i32 {
    value.round() as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn irfft_inverts_rfft() {
        let x: Vec<f32> = (0..512).map(|i| ((i * 37 % 101) as f32 / 50.0) - 1.0).collect();
        let back = irfft(&rfft(&x, 512));
        assert!(x.iter().zip(&back).all(|(a, b)| (a - b).abs() < 1e-5));
    }

    #[test]
    fn rfft_of_impulse_is_flat() {
        let s = rfft(&[1.0], 64);
        assert_eq!(s.re.len(), 33);
        assert!(s.re.iter().all(|v| (v - 1.0).abs() < 1e-6) && s.im.iter().all(|v| v.abs() < 1e-6));
    }


    #[test]
    fn frequency_to_index_rounds_to_nearest_bin() {
        assert_eq!(frequency_to_index(11.72, 8193, 48000.0), 4);
        assert_eq!(frequency_to_index(2000.0, 8193, 48000.0), 683);
        assert_eq!(frequency_to_index(2.5, 3, 4.0), 2);
    }

    #[test]
    fn db_to_linear_of_20_db_is_10() {
        assert!((db_to_linear(&[20.0])[0] - 10.0).abs() < 1e-5);
    }

    #[test]
    fn round_half_away_from_zero() {
        assert_eq!((round_to_int(2.5), round_to_int(-2.5)), (3, -3));
    }
}
