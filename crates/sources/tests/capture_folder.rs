//! The capture folder written by the library loads back to the same analysis
//! input, and failed captures are saved but never analysed.

use avrcal_capture::synthetic::{Faults, Synthetic};
use avrcal_capture::{Backend, Recorder, Recording};
use avrcal_sources::receiver_sweep::capture_folder::{CaptureMeta, capture_input, load_capture_input, write_capture_folder};
use avrcal_sources::receiver_sweep::session::{EventLog, Outcome, Snapshot, SweepInfo};
use serde_json::json;
use std::time::Duration;

fn recording() -> Recording {
    let r = Recorder::start_with(|| Ok(Box::new(Synthetic::new(48000, 480, Faults::default())) as Box<dyn Backend>)).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    r.stop()
}

fn outcome(status: &str) -> Outcome {
    Outcome {
        status: status.into(),
        error: None,
        receiver_restored: Some(true),
        restoration_error: None,
        snapshot: Some(Snapshot {
            device: "AVR".into(),
            manufacturer: "x".into(),
            num_speakers: 2,
            speakers: vec!["Front Left".into(), "Center".into()],
            mode: String::new(),
            speaker_gain_db: 0.0,
            gain_limits: (0.0, 0.0, 0.0),
            physical_mv: None,
            sweep: SweepInfo {
                variant: 0,
                samplerate: 48000.0,
                start_freq: 10.0,
                end_freq: 24000.0,
                length: 240000,
                silence: 48000,
                num_periods: 1,
            },
        }),
        final_progress: 1.0,
        probe_windows: Vec::new(),
    }
}

fn meta() -> CaptureMeta {
    CaptureMeta {
        host: "192.0.2.1".into(),
        dirac_address: "http://192.0.2.1:1".into(),
        name: None,
        model: None,
        level_db: -60.0,
        tool: "test".into(),
    }
}

fn log() -> EventLog {
    let mut log = EventLog::new();
    log.push("playback_requested", 4800, json!({}));
    log
}

fn tempdir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("avrcal-capture-folder-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

#[test]
fn capture_folder_round_trip() {
    let rec = recording();
    let (out, log) = (outcome("captured"), log());
    let direct = capture_input(&out, &log, &rec).unwrap();
    let dir = tempdir("rt");
    write_capture_folder(&dir, &meta(), &out, &log, &rec).unwrap();
    let loaded = load_capture_input(&dir).unwrap();
    assert_eq!(loaded.trigger_frame, 4800);
    assert_eq!(loaded.sample_rate, 48000);
    assert_eq!(loaded.sweep.length, 240000);
    assert_eq!(loaded.speakers.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["Front Left", "Center"]);
    assert_eq!(loaded.samples, direct.samples);
    assert_eq!(loaded.sweep, direct.sweep);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn unusable_capture_is_not_analysed() {
    let rec = recording();
    let (out, log) = (outcome("failed"), log());
    let err = capture_input(&out, &log, &rec).unwrap_err();
    assert!(err.contains("acquisition"), "{err}");
    let dir = tempdir("bad");
    let summary = write_capture_folder(&dir, &meta(), &out, &log, &rec).unwrap();
    assert_eq!(summary["usable_for_alignment_review"], false);
    assert!(dir.join("summary.json").exists() && dir.join("audio.wav").exists());
    assert!(load_capture_input(&dir).unwrap_err().contains("acquisition"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_capture_that_cannot_be_saved_still_reports_an_unrestored_receiver() {
    let rec = recording();
    let mut out = outcome("captured");
    out.receiver_restored = Some(false);
    out.restoration_error = Some("gain read-back".into());
    let dir = tempdir("unwritable");
    std::fs::create_dir_all(&dir).unwrap();
    let blocker = dir.join("file");
    std::fs::write(&blocker, "").unwrap();
    let folder = blocker.join("pos0"); // under a regular file: cannot be created
    let (report, analysis) = avrcal_sources::receiver_sweep::finish_position(0, &folder, &meta(), &out, &log(), &rec);
    assert!(analysis.is_none());
    assert_eq!(report.receiver_restored, Some(false));
    assert_eq!(report.peak_dbfs, Some(rec.summary.peak_dbfs), "the mic's peak during the sweeps is reported");
    assert!(report.failed.as_deref().unwrap_or("").contains("saving the capture"), "{report:?}");
    assert!(report.warnings.iter().any(|w| w.contains("gain read-back")));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn sweep_level_may_go_up_to_minus_10_db_in_half_steps() {
    use avrcal_sources::receiver_sweep::{MAX_LEVEL_DB, check_level};
    assert_eq!(MAX_LEVEL_DB, -10.0);
    assert!(check_level(-28.0).is_ok(), "a normal listening level");
    assert!(check_level(-10.0).is_ok());
    assert!(check_level(-9.5).is_err());
    assert!(check_level(-80.5).is_err());
    assert!(check_level(-27.3).is_err(), "0.5 dB steps");
}

#[test]
fn the_logged_stimulus_gains_are_read_back() {
    use avrcal_sources::receiver_sweep::capture_folder::stimulus_gains_of;
    let line = r#"{"event":"stimulus_gain_set","elapsed_seconds":3.1,"capture_frame":148000,"gains":[[5,-8.0]],"saved":[[0,0.0],[5,0.0]]}"#;
    let e: serde_json::Value = serde_json::from_str(line).unwrap();
    assert_eq!(stimulus_gains_of(&e), [(5, -8.0)]);
    assert!(stimulus_gains_of(&serde_json::json!({"event": "x"})).is_empty());
}
