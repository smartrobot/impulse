//! Self-contained linearity and superposition tests for the 4-layer multirate model
//! using the symmetric 39-tap quarter-band resampler.
use avrcal_dirac_filters::design::RESAMPLER_39;
use avrcal_dirac_filters::model::process;

#[test]
fn multirate_model_obeys_superposition_and_preserves_dc() {
    let n = 2048usize;
    let x1: Vec<f64> = (0..n).map(|i| ((i as f64) * 0.03).sin()).collect();
    let x2: Vec<f64> = (0..n).map(|i| ((i as f64) * 0.11).cos()).collect();
    let x_sum: Vec<f64> = x1.iter().zip(&x2).map(|(a, b)| a + b).collect();

    let l0 = [0.4, -0.15, 0.05];
    let l1 = [0.25, 0.1];
    let l2 = [0.2];
    let l3 = [0.15];
    let layers: [&[f64]; 4] = [&l0, &l1, &l2, &l3];
    let delays = [5, 3, 2, 1];

    let y1 = process(&x1, layers, delays, &RESAMPLER_39);
    let y2 = process(&x2, layers, delays, &RESAMPLER_39);
    let y_sum = process(&x_sum, layers, delays, &RESAMPLER_39);
    for (i, ((&a, &b), &ab)) in y1.iter().zip(&y2).zip(&y_sum).enumerate() {
        assert!((a + b - ab).abs() < 1e-12, "superposition failed at {i}: {} vs {ab}", a + b);
    }

    // Constant DC input settles to sum of all layer taps with unit-DC resampler.
    let dc = vec![1.0; n];
    let y_dc = process(&dc, layers, [0; 4], &RESAMPLER_39);
    let expected_dc: f64 = l0.iter().chain(&l1).chain(&l2).chain(&l3).sum();
    assert!((y_dc[n - 1] - expected_dc).abs() < 1e-3, "DC {} vs {}", y_dc[n - 1], expected_dc);
}
