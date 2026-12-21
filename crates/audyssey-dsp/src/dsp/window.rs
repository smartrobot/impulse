//! Window functions.

/// Symmetric Hann window of `length` points: `0.5 - 0.5 cos(2 pi n / (length - 1))`.
pub fn hann(length: usize) -> Vec<f32> {
    let m = (length - 1) as f64;
    (0..length).map(|n| (0.5 - 0.5 * (2.0 * std::f64::consts::PI * n as f64 / m).cos()) as f32).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hann_is_symmetric_with_zero_ends_and_unit_peak() {
        let w = hann(131);
        assert_eq!((w[0], w[130]), (0.0, 0.0));
        assert!((w[65] - 1.0).abs() < 1e-7);
        assert!(w.iter().zip(w.iter().rev()).all(|(a, b)| (a - b).abs() < 1e-7));
    }
}
