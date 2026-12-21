//! The client's multirate FIR signal flow.
//!
//! 1. Layer 0 is the base-rate input. Each lower layer filters the layer
//!    above with the resampler `g`, keeps phase-zero samples (every 4th), and
//!    multiplies by 4.
//! 2. Each layer is delayed by its bulk delay (layer-rate samples) and
//!    filtered by its FIR. Empty taps contribute zero.
//! 3. From layer 3 up: insert three zeros between samples, filter with `g`,
//!    and add the next higher layer's output.
//!
//! This is the client's model, not verified AVR firmware behaviour: absolute
//! latency, block phase and internal precision are unmeasured. The system is
//! periodically time-varying, so an impulse response depends on input phase.

use crate::design::CellDesign;

/// Causal FIR, output truncated to the input length (SciPy `lfilter(h, [1], x)`).
fn fir(h: &[f64], x: &[f64]) -> Vec<f64> {
    let mut y = vec![0.0; x.len()];
    for (n, out) in y.iter_mut().enumerate() {
        let mut acc = 0.0;
        for (k, &hk) in h.iter().enumerate().take(n + 1) {
            acc += hk * x[n - k];
        }
        *out = acc;
    }
    y
}

/// Process `signal` (length divisible by 64) through four layers.
pub fn process(signal: &[f64], layers: [&[f64]; 4], bulk_delays: [usize; 4], resampler: &[f64]) -> Vec<f64> {
    assert!(!signal.is_empty() && signal.len().is_multiple_of(64), "input length must be a nonzero multiple of 64");
    assert!(!resampler.is_empty(), "resampler must be nonempty");
    let mut bands = vec![signal.to_vec()];
    for _ in 0..3 {
        let filtered = fir(resampler, bands.last().unwrap());
        bands.push(filtered.iter().step_by(4).map(|v| 4.0 * v).collect());
    }
    let filtered: Vec<Vec<f64>> = bands
        .iter()
        .zip(layers)
        .zip(bulk_delays)
        .map(|((band, taps), delay)| {
            let y = if taps.is_empty() { vec![0.0; band.len()] } else { fir(taps, band) };
            let mut shifted = vec![0.0; y.len()];
            if delay < y.len() {
                shifted[delay..].copy_from_slice(&y[..y.len() - delay]);
            }
            shifted
        })
        .collect();
    let mut result = filtered[3].clone();
    for layer in [2, 1, 0] {
        let mut expanded = vec![0.0; filtered[layer].len()];
        for (i, v) in result.iter().enumerate() {
            expanded[4 * i] = *v;
        }
        let up = fir(resampler, &expanded);
        result = filtered[layer].iter().zip(&up).map(|(a, b)| a + b).collect();
    }
    result
}

/// Response of a cell design to a unit impulse at base-rate sample `phase`
/// (0..64), over `len` samples (multiple of 64).
pub fn impulse_response(design: &CellDesign, resampler: &[f64], len: usize, phase: usize) -> Vec<f64> {
    let mut x = vec![0.0; len];
    x[phase] = 1.0;
    let taps: Vec<Vec<f64>> = design.layers.iter().map(|l| l.taps.iter().map(|&t| t as f64).collect()).collect();
    let delays = [0, 1, 2, 3].map(|i| design.layers[i].bulk_delay as usize);
    process(&x, [&taps[0], &taps[1], &taps[2], &taps[3]], delays, resampler)
}

/// A unit tap at index 0 of one layer, seen at the base rate.
#[derive(Debug, Clone)]
pub struct LayerKernel {
    /// Base-rate response averaged over input phases (the time-invariant
    /// part of the layer's path). A tap at index `n` of this layer is this
    /// kernel delayed by `n * 4^layer` base-rate samples.
    pub kernel: Vec<f64>,
    /// Energy of the phase-dependent part relative to the kernel's energy
    /// (aliasing of the decimate/interpolate chain; 0 for layer 0).
    pub time_varying_ratio: f64,
}

/// Phase-averaged kernels of the four layers over `len` base-rate samples
/// (a multiple of 64). The cell system is periodically time-varying with
/// period `4^layer`; averaging the impulse response over that many input
/// phases (each aligned to its input instant) gives the linear time-invariant
/// part used for least-squares design.
pub fn layer_kernels(resampler: &[f64], len: usize) -> [LayerKernel; 4] {
    assert!(len > 0 && len.is_multiple_of(64), "length must be a nonzero multiple of 64");
    std::array::from_fn(|layer| {
        let period = 4usize.pow(layer as u32);
        let mut taps: [&[f64]; 4] = [&[], &[], &[], &[]];
        let one = [1.0];
        taps[layer] = &one;
        // Responses to an impulse at each phase, re-aligned to the impulse.
        let responses: Vec<Vec<f64>> = (0..period)
            .map(|phase| {
                let mut x = vec![0.0; len + 64];
                x[phase] = 1.0;
                let y = process(&x, taps, [0; 4], resampler);
                y[phase..phase + len].to_vec()
            })
            .collect();
        let mut kernel = vec![0.0; len];
        for r in &responses {
            for (k, v) in kernel.iter_mut().zip(r) {
                *k += v / period as f64;
            }
        }
        let energy: f64 = kernel.iter().map(|v| v * v).sum();
        let varying: f64 = responses.iter().map(|r| r.iter().zip(&kernel).map(|(a, b)| (a - b).powi(2)).sum::<f64>()).sum::<f64>() / period as f64;
        LayerKernel { kernel, time_varying_ratio: if energy > 0.0 { varying / energy } else { 0.0 } }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::design::DIVISORS;

    // The four reference cases.

    #[test]
    fn layer_kernels_are_unit_gain_in_band_and_layer0_is_exact() {
        use crate::design::RESAMPLER_39;
        let k = layer_kernels(&RESAMPLER_39, 4096);
        assert_eq!(k[0].kernel[0], 1.0);
        assert!(k[0].kernel[1..].iter().all(|v| *v == 0.0) && k[0].time_varying_ratio == 0.0);
        // DC gain of each lower layer path: (sum g)^(2*layer) for a unit tap
        // (down: x4 * sum g, up: sum g / 4 ... per stage), close to 1.
        for (layer, lk) in k.iter().enumerate().skip(1) {
            let dc: f64 = lk.kernel.iter().sum();
            let want = RESAMPLER_39.iter().sum::<f64>().powi(2 * layer as i32);
            assert!((dc - want).abs() < 1e-9, "layer {layer}: dc {dc} want {want}");
            assert!(lk.time_varying_ratio < 0.05, "layer {layer}: time-varying {:.4}", lk.time_varying_ratio);
        }
    }

    #[test]
    fn a_tap_at_index_n_is_the_kernel_delayed_by_n_layer_samples_on_average() {
        use crate::design::RESAMPLER_39;
        let len = 4096;
        let k = layer_kernels(&RESAMPLER_39, len);
        // Average response of a layer-2 tap at index 3 over the 16 phases.
        let tap = [0.0, 0.0, 0.0, 1.0];
        let mut avg = vec![0.0; len];
        for phase in 0..16 {
            let mut x = vec![0.0; len + 64];
            x[phase] = 1.0;
            let y = process(&x, [&[], &[], &tap, &[]], [0; 4], &RESAMPLER_39);
            for (a, v) in avg.iter_mut().zip(&y[phase..phase + len]) {
                *a += v / 16.0;
            }
        }
        for n in 0..len - 48 {
            assert!((avg[n + 48] - k[2].kernel[n]).abs() < 1e-12, "sample {n}");
        }
    }

    #[test]
    fn direct_layer_is_ordinary_delayed_fir() {
        let x: Vec<f64> = (0..512).map(|i| ((i * 7919) % 97) as f64 / 97.0 - 0.5).collect();
        let h = [0.25, -0.125, 0.0625];
        let full = fir(&h, &x);
        let mut expected = vec![0.0; 512];
        expected[7..].copy_from_slice(&full[..505]);
        let got = process(&x, [&h, &[], &[], &[]], [7, 0, 0, 0], &[0.1, 0.4, 0.4, 0.1]);
        for (a, b) in got.iter().zip(&expected) {
            assert!((a - b).abs() < 1e-14);
        }
    }

    #[test]
    fn layer_delay_and_gain_in_base_rate_samples() {
        let mut x = vec![0.0; 1024];
        x[0] = 1.0;
        for (layer, divisor) in DIVISORS.iter().enumerate() {
            let tap = [0.0, 0.0, 1.0];
            let mut taps: [&[f64]; 4] = [&[], &[], &[], &[]];
            taps[layer] = &tap;
            let mut delays = [0; 4];
            delays[layer] = 3;
            let mut expected = vec![0.0; 1024];
            expected[5 * *divisor as usize] = *divisor as f64;
            assert_eq!(process(&x, taps, delays, &[1.0]), expected, "layer {layer}");
        }
    }

    #[test]
    fn interpolation_gain_compensates_zero_insertion() {
        let x = vec![1.0; 1024];
        let got = process(&x, [&[], &[], &[], &[1.0]], [0; 4], &[0.25; 4]);
        assert!(got[128..].iter().all(|v| (v - 1.0).abs() < 1e-14));
    }

    #[test]
    fn cross_term_has_only_lowest_rate_branch() {
        let mut x = vec![0.0; 512];
        x[1] = 1.0;
        // A delta resampler makes decimation phase explicit: phase 1 is discarded.
        assert_eq!(process(&x, [&[], &[], &[], &[1.0]], [0; 4], &[1.0]), vec![0.0; 512]);
    }

    #[test]
    fn identity_gain_design_is_a_scaled_delta() {
        let d = CellDesign::gain(0.5);
        let r = impulse_response(&d, &crate::design::RESAMPLER_39, 1024, 0);
        assert_eq!(r[0], 0.5);
        assert!(r[1..].iter().all(|v| *v == 0.0));
    }
}
