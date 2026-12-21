//! The saved capture of one receiver-sweep measurement and the steps from it
//! to a measurement set.
//!
//! A capture folder (summary version 2) holds `audio.wav` (the whole mic
//! recording), `audio-blocks.jsonl`, `events.jsonl` (the session log, with
//! the recorder frame of each event) and `summary.json` (receiver, level,
//! outcome with the receiver snapshot, capture summary). Analysis adds
//! `analysis.json`, the clock-corrected WAV and the impulse responses, or
//! `analysis-error.json`. Older folders (version 1) load through
//! [`super::folder::load_capture_folder`].

use super::folder::{load_capture_folder, read_wav_mono};
use super::session::{EventLog, Outcome};
use super::set::measurement_set;
use avrcal_capture::Recording;
use avrcal_measurement::MeasurementSet;
use avrcal_measurement::manifest::{Manifest, Mic, Receiver, Scale};
use avrcal_measurement::umik::{CalFile, apply};
use avrcal_measurement_dsp::{
    AnalysisConfig, AnalysisReport, CaptureAnalysis, CaptureInput, Speaker, SweepInfo, analyze, write_analysis,
};
use serde_json::{Value, json};
use std::path::Path;

/// Who and what was measured, for `summary.json`.
#[derive(Debug, Clone)]
pub struct CaptureMeta {
    pub host: String,
    pub dirac_address: String,
    pub name: Option<String>,
    pub model: Option<String>,
    pub level_db: f64,
    /// Written as `summary.tool`, e.g. "avrcal-measure 0.1.0".
    pub tool: String,
}

/// The sweep ran to completion and every sample arrived.
pub fn usable(outcome: &Outcome, recording: &Recording) -> bool {
    outcome.status == "captured" && recording.summary.sample_integrity_ok
}

fn io(e: impl std::fmt::Display) -> std::io::Error {
    std::io::Error::other(e.to_string())
}

/// Write the capture folder (also for failed or cancelled sessions) and
/// return the summary.
pub fn write_capture_folder(
    folder: &Path,
    meta: &CaptureMeta,
    outcome: &Outcome,
    log: &EventLog,
    recording: &Recording,
) -> std::io::Result<Value> {
    std::fs::create_dir_all(folder)?;
    recording.write_wav(&folder.join("audio.wav")).map_err(io)?;
    let blocks: String = recording.blocks.iter().map(|b| serde_json::to_string(b).unwrap() + "\n").collect();
    std::fs::write(folder.join("audio-blocks.jsonl"), blocks)?;
    std::fs::write(folder.join("events.jsonl"), log.to_jsonl())?;
    let summary = json!({
        "version": 2,
        "tool": meta.tool,
        "receiver": {"host": meta.host, "dirac_address": meta.dirac_address, "name": meta.name, "model": meta.model},
        "requested_level_db": meta.level_db,
        "outcome": outcome,
        "capture": recording.summary,
        "usable_for_alignment_review": usable(outcome, recording),
        "notes": [
            "Event capture_frame values are recorder frame counts at the time each event was logged.",
            "The receiver may sweep every channel and repeat Front Left regardless of the requested speaker.",
            "No filters, slots or licences are touched."
        ]
    });
    std::fs::write(folder.join("summary.json"), serde_json::to_string_pretty(&summary).map_err(io)?)?;
    Ok(summary)
}

fn sweep_of(snapshot_sweep: &super::session::SweepInfo) -> SweepInfo {
    SweepInfo {
        samplerate: snapshot_sweep.samplerate as f64,
        start_freq: snapshot_sweep.start_freq as f64,
        end_freq: snapshot_sweep.end_freq as f64,
        length: snapshot_sweep.length as u64,
        silence: snapshot_sweep.silence as u64,
    }
}

/// The analysis input of a session that just ran. Refuses captures that
/// failed their acquisition checks.
pub fn capture_input(outcome: &Outcome, log: &EventLog, recording: &Recording) -> Result<CaptureInput, String> {
    if !usable(outcome, recording) {
        return Err("capture failed its acquisition checks; not analysing".into());
    }
    let snap = outcome.snapshot.as_ref().ok_or("captured session has no receiver snapshot")?;
    let trigger = log
        .events
        .iter()
        .find(|e| e.event == "playback_requested")
        .map(|e| e.capture_frame)
        .ok_or("no playback_requested event")?;
    Ok(CaptureInput {
        samples: recording.samples.clone(),
        sample_rate: recording.summary.stream.rate,
        trigger_frame: trigger,
        sweep: sweep_of(&snap.sweep),
        speakers: snap.speakers.iter().map(|n| Speaker { name: n.clone() }).collect(),
        stimulus_gains_db: log.events.iter().find(|e| e.event == "stimulus_gain_set").map(|e| stimulus_gains_of(&e.data)).unwrap_or_default(),
    })
}

/// The `gains` of a `stimulus_gain_set` event: `[[index, dB], ...]`.
pub fn stimulus_gains_of(event: &Value) -> Vec<(i32, f64)> {
    event["gains"]
        .as_array()
        .map(|a| a.iter().filter_map(|g| Some((g[0].as_i64()? as i32, g[1].as_f64()?))).collect())
        .unwrap_or_default()
}

/// The analysis input of a saved capture folder (version 2, or version 1
/// through [`load_capture_folder`]).
pub fn load_capture_input(folder: &Path) -> Result<CaptureInput, String> {
    let summary: Value = serde_json::from_str(
        &std::fs::read_to_string(folder.join("summary.json")).map_err(|e| format!("summary.json: {e}"))?,
    )
    .map_err(|e| format!("summary.json: {e}"))?;
    if summary["version"] != 2 {
        return load_capture_folder(folder).map_err(|e| e.to_string());
    }
    if summary["usable_for_alignment_review"] != true {
        return Err("capture failed its acquisition checks; not analysing".into());
    }
    let events = std::fs::read_to_string(folder.join("events.jsonl")).map_err(|e| format!("events.jsonl: {e}"))?;
    let trigger = events
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|e| e["event"] == "playback_requested")
        .and_then(|e| e["capture_frame"].as_u64())
        .ok_or("no playback_requested event")?;
    let snap = &summary["outcome"]["snapshot"];
    let sweep = &snap["sweep"];
    let f = |v: &Value| v.as_f64().ok_or("bad sweep metadata".to_string());
    let (samples, rate) = read_wav_mono(&folder.join("audio.wav")).map_err(|e| e.to_string())?;
    Ok(CaptureInput {
        samples,
        sample_rate: rate,
        trigger_frame: trigger,
        sweep: SweepInfo {
            samplerate: f(&sweep["samplerate"])?,
            start_freq: f(&sweep["start_freq"])?,
            end_freq: f(&sweep["end_freq"])?,
            length: f(&sweep["length"])? as u64,
            silence: f(&sweep["silence"])? as u64,
        },
        speakers: snap["speakers"]
            .as_array()
            .ok_or("no speakers in snapshot")?
            .iter()
            .map(|n| Speaker { name: n.as_str().unwrap_or("?").to_string() })
            .collect(),
        stimulus_gains_db: events
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find(|e| e["event"] == "stimulus_gain_set")
            .map(|e| stimulus_gains_of(&e))
            .unwrap_or_default(),
    })
}

/// Analyse and write the analysis files into `folder`; on an analysis
/// failure write `analysis-error.json`. Returns the analysis and the number
/// of files written.
pub fn analyse_into(folder: &Path, input: &CaptureInput) -> Result<(CaptureAnalysis, usize), String> {
    match analyze(input, &AnalysisConfig::default()) {
        Ok(result) => {
            let files = write_analysis(folder, &result).map_err(|e| format!("writing analysis: {e}"))?;
            Ok((result, files.len()))
        }
        Err(e) => {
            let _ = std::fs::write(
                folder.join("analysis-error.json"),
                serde_json::to_string_pretty(&json!({"error": e.to_string()})).unwrap(),
            );
            Err(e.to_string())
        }
    }
}

/// A measurement set from analysed captures, `(position, report)`, with the
/// UMIK calibration applied when given. `extra` becomes `manifest.extra`.
pub fn build_measurement_set(
    reports: &[(u32, &AnalysisReport)],
    calibration: Option<&Path>,
    cal_taps: usize,
    extra: Value,
) -> Result<MeasurementSet, String> {
    let (mic, filter) = match calibration {
        Some(path) => {
            let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
            let c = CalFile::parse(&text).map_err(|e| e.to_string())?;
            let h = c.correction_filter(48000, cal_taps);
            let mic = Mic::Umik {
                serial: c.serial.clone(),
                sens_factor_db: c.sens_factor_db,
                cal_file: path.file_name().map(|n| n.to_string_lossy().into_owned()),
                cal_file_sha256: None,
                correction_applied: true,
            };
            (mic, Some(h))
        }
        None => (
            Mic::Umik { serial: None, sens_factor_db: None, cal_file: None, cal_file_sha256: None, correction_applied: false },
            None,
        ),
    };
    let mut manifest =
        Manifest::new(Receiver { model: None, host: None, firmware: None }, mic, 0, Scale { factor: 0.0, basis: String::new() });
    manifest.extra = extra;
    let mut set = measurement_set(reports, manifest).map_err(|e| e.to_string())?;
    if let Some(h) = filter {
        if set.manifest.sample_rate != 48000 {
            return Err(format!("calibration filter built for 48 kHz; set is {} Hz", set.manifest.sample_rate));
        }
        for r in &mut set.responses {
            r.samples = apply(&r.samples, &h);
        }
    }
    Ok(set)
}
