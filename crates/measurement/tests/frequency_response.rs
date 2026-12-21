//! Frequency-response text: the spectrum of each impulse response, with
//! t = 0 at the position's reference index.

use avrcal_measurement::export::{frequency_response_text, write_frequency_responses};
use avrcal_measurement::manifest::Receiver;
use avrcal_measurement::{Manifest, MeasurementSet, Mic, Response, Scale};

fn rows(text: &str) -> Vec<(f64, f64, f64)> {
    text.lines()
        .filter(|l| !l.starts_with('*') && !l.trim().is_empty())
        .map(|l| {
            let v: Vec<f64> = l.split_whitespace().map(|x| x.parse().unwrap()).collect();
            (v[0], v[1], v[2])
        })
        .collect()
}

#[test]
fn an_impulse_at_the_reference_is_flat_with_zero_phase() {
    let mut x = vec![0.0f32; 1024];
    x[100] = 1.0;
    let r = rows(&frequency_response_text(&x, 48000, 100));
    assert_eq!(r.len(), 513, "0 Hz to Nyquist");
    assert_eq!(r[0].0, 0.0);
    assert!((r[512].0 - 24000.0).abs() < 1e-9);
    for (f, db, ph) in &r {
        assert!(db.abs() < 1e-6, "{f} Hz: {db} dB");
        assert!(ph.abs() < 1e-6, "{f} Hz: {ph}°");
    }
}

#[test]
fn a_late_impulse_has_linear_phase_and_half_gain_is_minus_6_db() {
    let mut x = vec![0.0f32; 1024];
    x[110] = 0.5; // 10 samples after the reference
    let r = rows(&frequency_response_text(&x, 48000, 100));
    let (f, db, ph) = r[8]; // 375 Hz
    assert!((db - 20.0 * 0.5f64.log10()).abs() < 1e-6, "{db}");
    let expected = -360.0 * f * 10.0 / 48000.0; // -28.125°
    assert!((ph - expected).abs() < 1e-6, "{ph} vs {expected}");
}

#[test]
fn one_file_per_response_named_channel_position() {
    let m = Manifest::new(Receiver { model: None, host: None, firmware: None }, Mic::Audyssey { correction_applied: false }, 48000, Scale { factor: 1.0, basis: "t".into() });
    let mut set = MeasurementSet::new(m);
    for (p, ch) in [(0, "FL"), (1, "C")] {
        let mut x = vec![0.0f32; 256];
        x[10] = 1.0;
        set.responses.push(Response { position: p, channel: ch.into(), reference_index: 10, samples: x });
    }
    let dir = tempfile::tempdir().unwrap();
    let files = write_frequency_responses(&set, dir.path()).unwrap();
    assert_eq!(files.len(), 2);
    assert!(dir.path().join("FL0.txt").exists() && dir.path().join("C1.txt").exists());
}
