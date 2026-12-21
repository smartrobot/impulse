//! Linear convolution.


use realfft::RealFftPlanner;

/// Full linear convolution (length `signal.len() + kernel.len() - 1`), by FFT.
pub fn convolve(signal: &[f32], kernel: &[f32]) -> Vec<f32> {
    assert!(!signal.is_empty() && !kernel.is_empty(), "convolution inputs must not be empty");
    let len = signal.len() + kernel.len() - 1;
    let n = len.next_power_of_two();
    let mut planner = RealFftPlanner::<f32>::new();
    let (fwd, inv) = (planner.plan_fft_forward(n), planner.plan_fft_inverse(n));
    let spectrum = |x: &[f32]| {
        let mut input = fwd.make_input_vec();
        input[..x.len()].copy_from_slice(x);
        let mut out = fwd.make_output_vec();
        fwd.process(&mut input, &mut out).expect("FFT lengths match");
        out
    };
    let (a, b) = (spectrum(signal), spectrum(kernel));
    let mut product: Vec<_> = a.iter().zip(&b).map(|(x, y)| x * y).collect();
    let mut out = inv.make_output_vec();
    inv.process(&mut product, &mut out).expect("FFT lengths match");
    out.truncate(len);
    let scale = 1.0 / n as f32;
    out.iter_mut().for_each(|v| *v *= scale);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_textbook_convolution() {
        let y = convolve(&[1.0, 2.0, 3.0], &[1.0, -1.0]);
        let want = [1.0, 1.0, 1.0, -3.0];
        assert_eq!(y.len(), 4);
        assert!(y.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-6), "{y:?}");
    }
}
