//! Synthetic checks: resampler time mapping over the full drift range, and
//! explicit errors.

use avrcal_measurement_dsp::{
    AnalysisError, IrWindow, ReferenceConfig, ResamplerConfig, SweepInfo, assumed_reference_separation_seconds,
    check_reference, correct_clock, exponential_sweep, inverse_filter,
};

/// Bandlimited multi-tone, evaluable at any real position.
fn tones(pos: f64) -> f64 {
    [(0.0021, 0.3), (0.0213, 1.0), (0.093, 0.5), (0.207, 0.25), (0.41, 0.125)]
        .iter()
        .map(|(f, a)| a * (2.0 * std::f64::consts::PI * f * pos + f * 100.0).sin())
        .sum()
}

#[test]
fn corrected_frame_n_samples_raw_position_n_times_scale() {
    for ppm in [-1999.0, -350.0, -0.4, 0.0, 0.05, 9.1878, 137.0, 1500.0] {
        let n = 96_000;
        let x: Vec<f64> = (0..n).map(|i| tones(i as f64)).collect();
        let c = correct_clock(&x, 48000, ppm, &ResamplerConfig::default()).unwrap();
        let scale = 1.0 + ppm / 1e6;
        assert_eq!(c.samples.len(), (n as f64 / scale).round() as usize);
        let d = c.info.timebase_offset_samples;
        let (mut err, mut err0): (f64, f64) = (0.0, 0.0);
        for (k, &y) in c.samples.iter().enumerate().take(c.samples.len() - 2000).skip(2000) {
            err = err.max((y - tones(k as f64 * scale + d)).abs());
            err0 = err0.max((y - tones(k as f64 * scale)).abs());
        }
        eprintln!(
            "ppm {ppm:>9}: max error {err:.2e} at the measured offset {d:+.2e} samples, {err0:.2e} at zero offset"
        );
        // Interpolation quality at the measured mapping, up to the 0.41
        // cycles/sample (19.7 kHz) tone. Signal peak ~2.2: 1e-6 is -127 dB
        // (measured ~1e-8).
        assert!(err < 1e-6, "ppm {ppm}: max error {err}");
        // Residual offset: at most half a skip step |scale - 1| / 2; when no
        // skip fits (|scale - 1| < 1 / 480000), 1/oversampling plus
        // sinc_len/2 * |scale - 1|. Plus 1e-6 for the tone fit.
        let eps = ppm.abs() * 1e-6;
        assert!(d.abs() <= (eps / 2.0).max(1.0 / 1024.0 + 128.0 * eps) + 1e-6, "offset {d}");
    }
}

#[test]
fn drift_beyond_bound_is_an_error() {
    let x = vec![0.1; 1000];
    assert!(matches!(
        correct_clock(&x, 48000, 2000.5, &ResamplerConfig::default()),
        Err(AnalysisError::DriftOutOfBounds { .. })
    ));
}

fn sweep() -> SweepInfo {
    SweepInfo { samplerate: 48000.0, start_freq: 10.0, end_freq: 24000.0, length: 240000, silence: 24000 }
}

#[test]
fn separation_follows_session_formula() {
    assert_eq!(assumed_reference_separation_seconds(&sweep(), 6), 33.0);
}

#[test]
fn reference_window_outside_recording_is_an_error() {
    // 20 s of audio cannot contain a repeat 33 s after the trigger.
    let x: Vec<f64> = (0..20 * 48000).map(|i| tones(i as f64) * 1e-3).collect();
    let e = check_reference(&x, 48000, 48000, 33.0, &ReferenceConfig::default()).unwrap_err();
    assert!(matches!(e, AnalysisError::WindowOutsideRecording { .. }), "{e}");
}

#[test]
fn silence_has_no_reference() {
    // Repeat window fits, but there is nothing to find: noise-like content.
    let mut state = 0x1234_5678_u64;
    let x: Vec<f64> = (0..40 * 48000)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state as f64 / u64::MAX as f64 - 0.5) * 1e-3
        })
        .collect();
    match check_reference(&x, 48000, 48000, 33.0, &ReferenceConfig::default()) {
        Err(AnalysisError::ReferenceNotFound { strong, matches, .. }) => {
            assert_eq!(strong, 0);
            assert_eq!(matches.len(), 10);
        }
        other => panic!("expected ReferenceNotFound, got {other:?}"),
    }
}

#[test]
fn sweep_and_inverse_filter_deconvolve_to_an_impulse() {
    let s = SweepInfo { samplerate: 48000.0, start_freq: 20.0, end_freq: 20000.0, length: 24000, silence: 2400 };
    let x = exponential_sweep(&s, 48000).unwrap();
    let inv = inverse_filter(&s, 48000).unwrap();
    assert_eq!(x.len(), 24000);
    let r = avrcal_measurement_dsp::dsp::fftconvolve_full(&x, &inv);
    let peak = avrcal_measurement_dsp::dsp::argmax(&r.iter().map(|v| v.abs()).collect::<Vec<_>>());
    // A sweep starting at frame 0 deconvolves to an impulse at index len - 1.
    assert_eq!(peak, x.len() - 1);
    let _ = IrWindow::default();
}
