//! Clock drift from the deconvolved first-speaker impulse and its repeat, on
//! synthetic captures with a known drift, room reflections and noise.

use avrcal_measurement_dsp::{
    AnalysisConfig, AnalysisError, CaptureInput, DriftConfig, ResamplerConfig, Speaker, SweepInfo, analyze, correct_clock,
    deconvolve, exponential_sweep, impulse_drift,
};

const RATE: u32 = 48000;

fn sweep() -> SweepInfo {
    // 1 s sweep, 0.1 s gap: fast tests, same structure as the receiver's.
    SweepInfo { samplerate: 48000.0, start_freq: 20.0, end_freq: 20000.0, length: 48000, silence: 4800 }
}

/// Deterministic noise in [-1, 1).
fn noise(n: usize, seed: u64) -> Vec<f64> {
    let mut s = seed;
    (0..n)
        .map(|_| {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((s >> 11) as f64 / (1u64 << 53) as f64) * 2.0 - 1.0
        })
        .collect()
}

/// `slots` sweeps one stride apart, each through a small room (direct sound
/// plus two reflections), starting `latency` frames after the trigger at 0;
/// then recorded with a clock `drift_ppm` fast (capture[n] = ideal[n / (1 + d)])
/// and noise `noise_db` below the sweep.
fn capture(slots: usize, drift_ppm: f64, noise_db: f64) -> Vec<f32> {
    let s = sweep();
    let x = exponential_sweep(&s, RATE).unwrap();
    let stride = (s.length + s.silence) as usize;
    let latency = (0.6 * RATE as f64) as usize;
    let room = [(0usize, 1.0), (311, 0.45), (947, -0.25)];
    let mut ideal = vec![0.0f64; latency + slots * stride + RATE as usize];
    for k in 0..slots {
        let start = latency + k * stride;
        for &(d, g) in &room {
            for (i, v) in x.iter().enumerate() {
                ideal[start + d + i] += 0.25 * g * v;
            }
        }
    }
    let d = drift_ppm / 1e6;
    let p = (1.0 / (1.0 + d) - 1.0) * 1e6;
    let mut y = if drift_ppm == 0.0 { ideal } else { correct_clock(&ideal, RATE, p, &ResamplerConfig::default()).unwrap().samples };
    let a = 0.25 * 10f64.powf(noise_db / 20.0);
    let nz = noise(y.len(), 7);
    for (v, n) in y.iter_mut().zip(nz) {
        *v += a * n;
    }
    y.into_iter().map(|v| v as f32).collect()
}

#[test]
fn impulse_drift_recovers_the_clock_drift() {
    for d in [0.0, 9.7, -250.0, 600.0] {
        let y: Vec<f64> = capture(3, d, -50.0).into_iter().map(f64::from).collect();
        let dec = deconvolve(&y, RATE, &sweep()).unwrap();
        let r = impulse_drift(&dec, 0.0, &sweep(), 3, &DriftConfig::default()).unwrap();
        assert!((r.drift_ppm - d).abs() < 0.3, "drift {d}: estimated {:.4} ppm", r.drift_ppm);
        assert!(r.correlation > 0.99, "drift {d}: correlation {}", r.correlation);
        assert!(r.impulse_snr_db > 40.0, "drift {d}: SNR {}", r.impulse_snr_db);
        assert!(r.spectral_mismatch_db < 0.5, "drift {d}: mismatch {}", r.spectral_mismatch_db);
    }
}

#[test]
fn silence_has_no_impulse() {
    let y: Vec<f64> = noise(4 * RATE as usize, 3).into_iter().map(|v| v * 1e-4).collect();
    let dec = deconvolve(&y, RATE, &sweep()).unwrap();
    let err = impulse_drift(&dec, 0.0, &sweep(), 3, &DriftConfig::default()).unwrap_err();
    assert!(matches!(err, AnalysisError::WeakCorrelation { .. } | AnalysisError::WindowOutsideRecording { .. }), "{err}");
}

#[test]
fn the_analysis_aligns_a_drifting_capture() {
    let samples = capture(3, 9.7, -50.0);
    let input = CaptureInput {
        samples,
        sample_rate: RATE,
        trigger_frame: 0,
        sweep: sweep(),
        speakers: vec![Speaker { name: "Front Left".into() }, Speaker { name: "Center".into() }],
        stimulus_gains_db: vec![],
    };
    let a = analyze(&input, &AnalysisConfig::default()).unwrap();
    assert!((a.report.drift.drift_ppm - 9.7).abs() < 0.3, "{:?}", a.report.drift);
    let resid = a.report.corrected_drift.measured_gap_frames - a.report.corrected_drift.nominal_gap_frames;
    assert!(resid.abs() < 0.25, "after correction the repeat lands {resid} samples off");
    assert_eq!(a.report.impulse_responses.len(), 3);
}

#[test]
fn slot_peaks_follow_each_slot_found_in_the_data() {
    use avrcal_measurement_dsp::slot_peaks;
    // Three slots at gains 1, 0.25 (-12 dB), 1, with a 0.6 s start latency.
    let s = sweep();
    let x = exponential_sweep(&s, RATE).unwrap();
    let stride = (s.length + s.silence) as usize;
    let latency = (0.6 * RATE as f64) as usize;
    let mut y = vec![0.0f32; latency + 3 * stride + RATE as usize];
    for (k, g) in [1.0f64, 0.25, 1.0].iter().enumerate() {
        for (i, v) in x.iter().enumerate() {
            y[latency + k * stride + i] += (0.5 * g * v) as f32;
        }
    }
    let peaks = slot_peaks(&y, RATE, 0.0, &s, 3, &DriftConfig::default()).unwrap();
    assert_eq!(peaks.len(), 3);
    assert!((peaks[0] - 20.0 * 0.5f64.log10()).abs() < 0.1, "{peaks:?}");
    assert!((peaks[1] - peaks[0] + 12.04).abs() < 0.2, "{peaks:?}");
    assert!((peaks[2] - peaks[0]).abs() < 0.1, "{peaks:?}");
}

#[test]
fn a_turned_down_test_signal_is_added_back_in_the_impulse_response() {
    // The same capture analysed twice: once as played, once told slot 1 was
    // played 8 dB down. Slot 1's response is 8 dB louder; the others unchanged.
    let input = |gains: Vec<(i32, f64)>| CaptureInput {
        samples: capture(3, 0.0, -50.0),
        sample_rate: RATE,
        trigger_frame: 0,
        sweep: sweep(),
        speakers: vec![Speaker { name: "Front Left".into() }, Speaker { name: "Center".into() }],
        stimulus_gains_db: gains,
    };
    let plain = analyze(&input(vec![]), &AnalysisConfig::default()).unwrap().report;
    let added = analyze(&input(vec![(1, -8.0)]), &AnalysisConfig::default()).unwrap().report;
    let peak = |ir: &avrcal_measurement_dsp::ImpulseResponse| ir.samples.iter().fold(0.0f32, |m, v| m.max(v.abs())) as f64;
    let db = |k: usize| 20.0 * (peak(&added.impulse_responses[k]) / peak(&plain.impulse_responses[k])).log10();
    assert!((db(1) - 8.0).abs() < 1e-3, "slot 1: {} dB", db(1));
    assert!(db(0).abs() < 1e-6 && db(2).abs() < 1e-6, "FL and its repeat unchanged: {} {}", db(0), db(2));
    assert_eq!(added.impulse_responses[1].stimulus_gain_db, -8.0);
    assert_eq!(added.impulse_responses[0].stimulus_gain_db, 0.0);
    // One capture keeps one scale: building a set requires it.
    assert!(added.impulse_responses.iter().all(|ir| ir.scale == added.impulse_responses[0].scale));
}

#[test]
fn analyze_with_known_drift_handles_two_slot_solo_capture_without_repeat() {
    use avrcal_measurement_dsp::analyze_with_known_drift;

    let samples = capture(2, 33.1, -50.0);
    let input = CaptureInput {
        samples,
        sample_rate: RATE,
        trigger_frame: 0,
        sweep: sweep(),
        speakers: vec![Speaker { name: "Front Left".into() }, Speaker { name: "Custom:SW1".into() }],
        stimulus_gains_db: vec![(0, -12.0), (1, -22.0)],
    };
    let a = analyze_with_known_drift(&input, 33.1, &AnalysisConfig::default()).unwrap();
    assert_eq!(a.report.impulse_responses.len(), 2);
    assert_eq!(a.report.impulse_responses[0].name, "Front Left");
    assert_eq!(a.report.impulse_responses[1].name, "Custom:SW1");
    assert!((a.report.drift.drift_ppm - 33.1).abs() < 1e-9);
    assert!(a.report.drift.impulse_snr_db > 35.0);
    assert_eq!(a.report.impulse_responses[1].stimulus_gain_db, -22.0);
    // Relative delay between slot 0 and slot 1 should stay sub-sample (~0 ms) on the known drift.
    let delay_ms = a.report.channel_timing.bands[0].channels[1].relative_peak_delay_ms;
    assert!(delay_ms.abs() < 0.25, "expected ~0 ms relative delay, got {delay_ms} ms");
}

#[test]
fn analyze_with_known_drift_rejects_pure_noise() {
    use avrcal_measurement_dsp::analyze_with_known_drift;

    let samples: Vec<f32> = noise(4 * RATE as usize, 9).into_iter().map(|v| (v * 1e-4) as f32).collect();
    let input = CaptureInput {
        samples,
        sample_rate: RATE,
        trigger_frame: RATE as u64,
        sweep: sweep(),
        speakers: vec![Speaker { name: "Front Left".into() }, Speaker { name: "Custom:SW1".into() }],
        stimulus_gains_db: vec![],
    };
    let err = analyze_with_known_drift(&input, 33.0, &AnalysisConfig::default()).unwrap_err();
    assert!(matches!(err, AnalysisError::CorrectedCheckFailed { .. }), "got {err}");
}
