//! DSP building blocks, mirroring the SciPy calls of the audyssy Python.
//!
//! - Butterworth band-pass design and zero-phase filtering: `sci-rs`
//!   (`butter(..., output="sos")` and `sosfiltfilt`, odd padding, 3*ntaps edge).
//! - FFT correlation, FFT convolution and the Hilbert envelope: `realfft` /
//!   `rustfft`, using the same definitions as `scipy.signal.correlate`,
//!   `fftconvolve` and `hilbert`.

use realfft::RealFftPlanner;
use rustfft::FftPlanner;
use rustfft::num_complex::Complex;
use sci_rs::signal::filter::design::{
    DigitalFilter, FilterBandType, FilterOutputType, Sos, butter_dyn,
};
use sci_rs::signal::filter::sosfiltfilt_dyn;

use super::error::{AnalysisError, Result};

/// Butterworth band-pass in second-order sections: `butter(order, [low, high],
/// fs=fs, btype="bandpass", output="sos")`. Rows are `[b0, b1, b2, a0, a1, a2]`.
pub fn butter_bandpass_sos(order: usize, low_hz: f64, high_hz: f64, fs: f64) -> Result<Vec<[f64; 6]>> {
    if !(order > 0 && fs.is_finite() && fs > 0.0 && low_hz > 0.0 && low_hz < high_hz && high_hz < fs / 2.0) {
        return Err(AnalysisError::InvalidInput(format!(
            "band-pass {low_hz}..{high_hz} Hz of order {order} is not realisable at {fs} Hz"
        )));
    }
    match butter_dyn::<f64>(
        order,
        vec![low_hz, high_hz],
        Some(FilterBandType::Bandpass),
        Some(false),
        Some(FilterOutputType::Sos),
        Some(fs),
    ) {
        DigitalFilter::Sos(s) => Ok(s
            .sos
            .iter()
            .map(|s| [s.b[0], s.b[1], s.b[2], s.a[0], s.a[1], s.a[2]])
            .collect()),
        _ => Err(AnalysisError::InvalidInput("sci-rs butter did not return SOS".into())),
    }
}

/// Zero-phase forward-backward filtering, as `scipy.signal.sosfiltfilt` with
/// its defaults (odd extension, `padlen = 3 * (2 * n_sections + 1)`).
pub fn sosfiltfilt(sos: &[[f64; 6]], x: &[f64]) -> Result<Vec<f64>> {
    let ntaps = 2 * sos.len() + 1;
    if x.len() <= 3 * ntaps {
        return Err(AnalysisError::InvalidInput(format!(
            "sosfiltfilt needs more than {} samples, got {}",
            3 * ntaps,
            x.len()
        )));
    }
    let sections: Vec<Sos<f64>> = sos
        .iter()
        .map(|r| Sos::new([r[0], r[1], r[2]], [r[3], r[4], r[5]]))
        .collect();
    Ok(sosfiltfilt_dyn(x.iter(), &sections))
}

/// Order-4 Butterworth band-pass applied zero-phase, the one filter the
/// audyssy analysis uses.
pub fn bandpass_zero_phase(x: &[f64], fs: f64, low_hz: f64, high_hz: f64) -> Result<Vec<f64>> {
    let sos = butter_bandpass_sos(4, low_hz, high_hz, fs)?;
    sosfiltfilt(&sos, x)
}

/// `scipy.signal.correlate(segment, template, mode="valid")`:
/// `out[k] = sum_j segment[k + j] * template[j]`, `k in 0..=len(segment)-len(template)`.
pub fn correlate_valid(segment: &[f64], template: &[f64]) -> Vec<f64> {
    let (n, m) = (segment.len(), template.len());
    assert!(m > 0 && n >= m, "correlate_valid needs a template no longer than the segment");
    // Circular convolution with the reversed template; with size >= n, outputs
    // m-1..n-1 never wrap.
    let size = n.next_power_of_two();
    let mut planner = RealFftPlanner::<f64>::new();
    let fwd = planner.plan_fft_forward(size);
    let inv = planner.plan_fft_inverse(size);
    let mut a = vec![0.0; size];
    a[..n].copy_from_slice(segment);
    let mut b = vec![0.0; size];
    for (j, &t) in template.iter().enumerate() {
        b[m - 1 - j] = t;
    }
    let mut fa = fwd.make_output_vec();
    let mut fb = fwd.make_output_vec();
    fwd.process(&mut a, &mut fa).expect("forward FFT");
    fwd.process(&mut b, &mut fb).expect("forward FFT");
    for (x, y) in fa.iter_mut().zip(&fb) {
        *x *= *y;
    }
    let mut out = vec![0.0; size];
    inv.process(&mut fa, &mut out).expect("inverse FFT");
    let scale = 1.0 / size as f64;
    out[m - 1..n].iter().map(|v| v * scale).collect()
}

/// `scipy.signal.fftconvolve(a, b)` (mode "full"), length `len(a) + len(b) - 1`.
pub fn fftconvolve_full(a: &[f64], b: &[f64]) -> Vec<f64> {
    assert!(!a.is_empty() && !b.is_empty(), "fftconvolve needs nonempty inputs");
    let len = a.len() + b.len() - 1;
    let size = len.next_power_of_two();
    let mut planner = RealFftPlanner::<f64>::new();
    let fwd = planner.plan_fft_forward(size);
    let inv = planner.plan_fft_inverse(size);
    let mut xa = vec![0.0; size];
    xa[..a.len()].copy_from_slice(a);
    let mut xb = vec![0.0; size];
    xb[..b.len()].copy_from_slice(b);
    let mut fa = fwd.make_output_vec();
    let mut fb = fwd.make_output_vec();
    fwd.process(&mut xa, &mut fa).expect("forward FFT");
    drop(xa);
    fwd.process(&mut xb, &mut fb).expect("forward FFT");
    drop(xb);
    for (x, y) in fa.iter_mut().zip(&fb) {
        *x *= *y;
    }
    drop(fb);
    let mut out = vec![0.0; size];
    inv.process(&mut fa, &mut out).expect("inverse FFT");
    out.truncate(len);
    let scale = 1.0 / size as f64;
    out.iter_mut().for_each(|v| *v *= scale);
    out
}

/// `numpy.abs(scipy.signal.hilbert(x))`: magnitude of the analytic signal,
/// computed with an FFT of exactly `len(x)` points like SciPy.
pub fn hilbert_envelope(x: &[f64]) -> Vec<f64> {
    let n = x.len();
    assert!(n > 0, "hilbert of an empty signal");
    let mut planner = FftPlanner::<f64>::new();
    let fwd = planner.plan_fft_forward(n);
    let inv = planner.plan_fft_inverse(n);
    let mut buf: Vec<Complex<f64>> = x.iter().map(|&v| Complex::new(v, 0.0)).collect();
    fwd.process(&mut buf);
    // h = [1, 2, ..., 2, (1 if n even), 0, ..., 0]
    let half = n / 2;
    for (k, v) in buf.iter_mut().enumerate() {
        let h = if k == 0 || (n.is_multiple_of(2) && k == half) {
            1.0
        } else if k < n.div_ceil(2) {
            2.0
        } else {
            0.0
        };
        *v *= h;
    }
    inv.process(&mut buf);
    let scale = 1.0 / n as f64;
    buf.iter().map(|c| c.norm() * scale).collect()
}

/// Index of the first maximum (`numpy.argmax`). `values` must be nonempty.
pub fn argmax(values: &[f64]) -> usize {
    let mut best = 0;
    for (i, &v) in values.iter().enumerate() {
        if v > values[best] {
            best = i;
        }
    }
    best
}

/// Python `round()` on a float: round half to even.
pub fn round_half_even(x: f64) -> f64 {
    x.round_ties_even()
}

/// Truncation toward zero, as Python `int()` on a float.
pub fn py_int(x: f64) -> i64 {
    x.trunc() as i64
}
