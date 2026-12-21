use avrcal_measurement::export::{pcm_f32le, write_drc_pcm, write_wavs};
use avrcal_measurement::manifest::Receiver;
use avrcal_measurement::umik::{CalFile, apply};
use avrcal_measurement::{Manifest, MeasurementSet, Mic, Response, Scale};

const CAL: &str = "\"Sens Factor =2.048dB, SERNO: 7000001\"\r\n\"Auto-generated 90-degree calibration file\"\r\n10.0\t-4.0\r\n100.0\t0.0\r\n1000.0\t0.0\r\n10000.0\t3.0\r\n20000.0\t6.0\r\n";

fn set() -> MeasurementSet {
    let mic = Mic::Umik { serial: Some("7000001".into()), sens_factor_db: Some(2.048), cal_file: None, cal_file_sha256: None, correction_applied: false };
    let m = Manifest::new(Receiver { model: Some("AVR-X3800H".into()), host: None, firmware: None }, mic, 48000, Scale { factor: 0.5, basis: "test".into() });
    let mut s = MeasurementSet::new(m);
    for (p, ch, peak) in [(0, "FL", 10), (0, "C", 12), (1, "FL", 10)] {
        let mut x = vec![0.0f32; 64];
        x[peak] = 1.0;
        s.responses.push(Response { position: p, channel: ch.into(), reference_index: 5, samples: x });
    }
    s
}

#[test]
fn set_round_trips_through_its_folder() {
    let dir = tempfile::tempdir().unwrap();
    let s = set();
    s.write(dir.path()).unwrap();
    let back = MeasurementSet::read(dir.path()).unwrap();
    assert_eq!(back.responses, s.responses);
    assert_eq!(back.manifest.positions.iter().map(|p| p.index).collect::<Vec<_>>(), vec![0, 1]);
    assert_eq!(back.manifest.responses[1].file, "ir/P0_C.wav");
}

#[test]
fn validation_rejects_a_split_time_axis_and_duplicates() {
    let mut s = set();
    s.responses[1].reference_index = 6;
    assert!(s.validate().unwrap_err().to_string().contains("reference index"));
    let mut s = set();
    s.responses.push(s.responses[0].clone());
    assert!(s.validate().unwrap_err().to_string().contains("duplicate"));
}

#[test]
fn read_refuses_paths_outside_the_folder() {
    let dir = tempfile::tempdir().unwrap();
    set().write(dir.path()).unwrap();
    let p = dir.path().join("manifest.json");
    let text = std::fs::read_to_string(&p).unwrap().replace("ir/P0_FL.wav", "../escape.wav");
    std::fs::write(&p, text).unwrap();
    assert!(MeasurementSet::read(dir.path()).unwrap_err().to_string().contains("leaves the set folder"));
}

#[test]
fn drc_pcm_is_headerless_le_f32_and_wavs_use_channel_position_names() {
    assert_eq!(pcm_f32le(&[1.0, -0.5]), [0, 0, 128, 63, 0, 0, 0, 191]);
    let dir = tempfile::tempdir().unwrap();
    let pcm = write_drc_pcm(&set(), &dir.path().join("drc")).unwrap();
    assert_eq!(std::fs::metadata(&pcm[0]).unwrap().len(), 64 * 4);
    let wavs = write_wavs(&set(), &dir.path().join("wav")).unwrap();
    let names: Vec<_> = wavs.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert_eq!(names, ["FL0.wav", "C0.wav", "FL1.wav"]);
}

#[test]
fn cal_file_header_and_points_parse() {
    let c = CalFile::parse(CAL).unwrap();
    assert_eq!(c.serial.as_deref(), Some("7000001"));
    assert_eq!(c.sens_factor_db, Some(2.048));
    assert_eq!(c.points.len(), 5);
    assert!((c.deviation_db(5.0) + 4.0).abs() < 1e-12, "held below the first point");
    assert!((c.deviation_db(1000.0f64.sqrt() * 100.0f64.sqrt()) - 0.0).abs() < 1e-12);
    assert!((c.deviation_db((10000.0f64 * 20000.0).sqrt()) - 4.5).abs() < 1e-9, "log-frequency interpolation");
    assert!(CalFile::parse("\"Sens Factor =1dB\"\n100 1\n50 2\n").is_err(), "descending frequencies");
}

fn magnitude_db(h: &[f32], f: f64, fs: f64) -> f64 {
    let (mut re, mut im) = (0.0, 0.0);
    for (n, &x) in h.iter().enumerate() {
        let w = -2.0 * std::f64::consts::PI * f * n as f64 / fs;
        re += x as f64 * w.cos();
        im += x as f64 * w.sin();
    }
    20.0 * (re * re + im * im).sqrt().log10()
}

#[test]
fn correction_filter_inverts_the_mic_and_is_minimum_phase() {
    let c = CalFile::parse(CAL).unwrap();
    let h = c.correction_filter(48000, 8192);
    for f in [100.0, 1000.0, 5000.0, 10000.0, 15000.0] {
        let want = -c.deviation_db(f);
        let got = magnitude_db(&h, f, 48000.0);
        assert!((got - want).abs() < 0.1, "{f} Hz: {got:.3} dB, want {want:.3}");
    }
    // Minimum phase: energy concentrated at the start.
    let energy: f64 = h.iter().map(|&x| (x as f64).powi(2)).sum();
    let head: f64 = h[..64].iter().map(|&x| (x as f64).powi(2)).sum();
    assert!(head / energy > 0.95, "head energy {:.3}", head / energy);
}

#[test]
fn applying_the_correction_keeps_length_and_timing() {
    let c = CalFile::parse(CAL).unwrap();
    let h = c.correction_filter(48000, 4096);
    let mut x = vec![0.0f32; 20000];
    x[3000] = 1.0;
    let y = apply(&x, &h);
    assert_eq!(y.len(), x.len());
    let peak = y.iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap().0;
    assert!((3000..3010).contains(&peak), "peak moved to {peak}");
    assert!(y[..3000].iter().all(|v| v.abs() < 1e-6), "causal");
}

mod ady_export {
    use super::*;
    use avrcal_measurement::ady::{ADY_LENGTH, AdyExportOptions, AdyLevel, band_power, export_ady, impulse_text};
    use serde_json::Value;

    fn template(fl_resp: &[f32]) -> String {
        let resp: Vec<String> = fl_resp.iter().map(|v| v.to_string()).collect();
        serde_json::json!({
            "targetModelName": "AVR-X3800H",
            "systemDelay": 240,
            "detectedChannels": [
                {"commandId": "FL", "customDistance": 3.43, "responseData": {"0": resp, "1": resp, "2": resp}},
                {"commandId": "C", "channelReport": {"distance": 3.0}, "responseData": {}},
            ],
            "zz_last": true
        })
        .to_string()
    }

    fn impulse_set(fl_peak: usize, c_peak: usize, gain: f32) -> MeasurementSet {
        let mut s = set();
        s.responses.clear();
        for (p, ch, peak) in [(0, "FL", fl_peak), (0, "C", c_peak), (1, "FL", fl_peak + 7), (1, "C", c_peak + 7)] {
            let mut x = vec![0.0f32; 30000];
            x[peak] = gain;
            x[peak + 1] = -0.5 * gain;
            s.responses.push(Response { position: p, channel: ch.into(), reference_index: 100, samples: x });
        }
        s
    }

    fn arr(ady: &Value, ch: usize, key: &str) -> Vec<f32> {
        ady["detectedChannels"][ch]["responseData"][key].as_array().unwrap().iter().map(|v| v.as_str().unwrap().parse().unwrap()).collect()
    }

    #[test]
    fn places_fl_at_system_delay_plus_distance_and_keeps_relative_delay() {
        let s = impulse_set(5000, 5030, 1.0);
        let (text, rep) = export_ady(&s, &template(&[0.0; 16]), &AdyExportOptions { level: AdyLevel::Factor(2.0), ..Default::default() }).unwrap();
        let ady: Value = serde_json::from_str(&text).unwrap();
        // 3.43 m / 343 m/s = 10 ms = 480 samples after systemDelay 240.
        let fl = arr(&ady, 0, "0");
        let c = arr(&ady, 1, "0");
        assert_eq!(fl.len(), ADY_LENGTH);
        assert_eq!(fl[720], 2.0);
        assert_eq!(c[750], 2.0, "center keeps its 30-sample lag");
        assert_eq!(arr(&ady, 0, "1")[720], 2.0, "each position aligned on its own FL");
        assert_eq!(rep.shifts[&0], 720 - 5000);
        assert!(ady["detectedChannels"][0]["responseData"].get("2").is_none(), "template's extra position replaced");
        assert!(text.ends_with("\"zz_last\":true}"), "template field order kept");
    }

    #[test]
    fn matches_level_to_the_template_front_left() {
        let s = impulse_set(5000, 5030, 0.25);
        let mut tmpl = vec![0.0f32; ADY_LENGTH];
        tmpl[700] = 1.0;
        tmpl[701] = -0.5;
        let (text, rep) = export_ady(&s, &template(&tmpl), &AdyExportOptions::default()).unwrap();
        assert!((rep.factor - 4.0).abs() < 1e-6, "factor {}", rep.factor);
        let ady: Value = serde_json::from_str(&text).unwrap();
        let a = band_power(&arr(&ady, 0, "0"), 48000, 500.0, 2000.0);
        let b = band_power(&tmpl, 48000, 500.0, 2000.0);
        assert!((a / b - 1.0).abs() < 1e-6);
    }

    #[test]
    fn refuses_missing_channels_wrong_rate_and_reports_lost_energy() {
        let mut s = impulse_set(5000, 5030, 1.0);
        s.responses.retain(|r| !(r.position == 1 && r.channel == "C"));
        assert!(export_ady(&s, &template(&[0.0; 4]), &AdyExportOptions::default()).unwrap_err().to_string().contains("no response for C at position 1"));
        let mut s = impulse_set(5000, 5030, 1.0);
        s.manifest.sample_rate = 44100;
        assert!(export_ady(&s, &template(&[0.0; 4]), &AdyExportOptions::default()).is_err());
        let mut s = impulse_set(5000, 5030, 1.0);
        s.responses[1].samples[29000] = 1.0; // late energy beyond the window
        let (_, rep) = export_ady(&s, &template(&[0.0; 4]), &AdyExportOptions { level: AdyLevel::Factor(1.0), ..Default::default() }).unwrap();
        let lost = rep.energy_lost.iter().find(|e| e.0 == 0 && e.1 == "C").unwrap().2;
        assert!((lost - 1.0 / 2.25).abs() < 1e-6, "lost {lost}");
    }

    #[test]
    fn impulse_text_header() {
        let t = impulse_text(&[1.0, 0.5], 48000, 240, 78.0);
        let lines: Vec<&str> = t.lines().collect();
        assert_eq!(lines[0], "* Impulse Response data saved by REW");
        assert_eq!(lines[1], "2 // Response length");
        assert!(lines[2].starts_with("2.0833333333333333e-5 "), "{}", lines[2]);
        assert!(lines[3].starts_with("-5e-3 "), "{}", lines[3]);
        assert_eq!(lines[4], "78 // Data offset (dB)");
        assert_eq!(&lines[5..], ["* Data start", "1", "0.5"]);
    }
}
