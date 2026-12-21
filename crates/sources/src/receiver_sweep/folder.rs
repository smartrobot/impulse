//! Thin loaders for a capture folder: `audio.wav`, `events.jsonl`,
//! `summary.json`. The core analysis functions never touch files.

use std::fs;
use std::path::Path;

use serde::Deserialize;

use avrcal_measurement_dsp::{AnalysisError, CaptureInput, Result, Speaker, SweepInfo};

/// Read a mono WAV (float or integer PCM) as `f32` samples and its rate.
pub fn read_wav_mono(path: &Path) -> Result<(Vec<f32>, u32)> {
    let mut reader = hound::WavReader::open(path)?;
    let spec = reader.spec();
    if spec.channels != 1 {
        return Err(AnalysisError::CaptureFolder(format!(
            "{} has {} channels, mono expected",
            path.display(),
            spec.channels
        )));
    }
    let samples = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().collect::<std::result::Result<Vec<_>, _>>()?,
        hound::SampleFormat::Int => {
            let full = (1u64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|s| s.map(|v| v as f32 / full))
                .collect::<std::result::Result<Vec<_>, _>>()?
        }
    };
    Ok((samples, spec.sample_rate))
}

/// `capture_frame_snapshot` of the first `playback_requested` event.
pub fn trigger_frame_from_events(events_jsonl: &str) -> Result<u64> {
    for (n, line) in events_jsonl.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let v: serde_json::Value = serde_json::from_str(line)
            .map_err(|e| AnalysisError::CaptureFolder(format!("events.jsonl line {}: {e}", n + 1)))?;
        if v.get("event").and_then(|e| e.as_str()) == Some("playback_requested") {
            return v
                .get("capture_frame_snapshot")
                .and_then(|f| f.as_u64())
                .ok_or_else(|| AnalysisError::CaptureFolder("playback_requested has no capture_frame_snapshot".into()));
        }
    }
    Err(AnalysisError::CaptureFolder("events.jsonl has no playback_requested event".into()))
}

#[derive(Deserialize)]
struct Summary {
    #[serde(default)]
    usable_for_alignment_review: bool,
    sweep: SweepInfo,
    receiver: Receiver,
    speakers: Vec<Speaker>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Receiver {
    num_speakers: usize,
}

/// Load a capture folder into a [`CaptureInput`]. Refuses captures
/// whose acquisition checks failed (`usable_for_alignment_review` false), as
/// the reference analysis does, and a speaker list that disagrees with `numSpeakers`.
pub fn load_capture_folder(folder: &Path) -> Result<CaptureInput> {
    let summary: Summary = serde_json::from_str(&fs::read_to_string(folder.join("summary.json"))?)?;
    if !summary.usable_for_alignment_review {
        return Err(AnalysisError::CaptureFolder(format!(
            "{} failed its acquisition checks (usable_for_alignment_review is false)",
            folder.display()
        )));
    }
    if summary.receiver.num_speakers != summary.speakers.len() {
        return Err(AnalysisError::CaptureFolder(format!(
            "receiver.numSpeakers is {} but {} speakers are listed",
            summary.receiver.num_speakers,
            summary.speakers.len()
        )));
    }
    let trigger_frame = trigger_frame_from_events(&fs::read_to_string(folder.join("events.jsonl"))?)?;
    let (samples, sample_rate) = read_wav_mono(&folder.join("audio.wav"))?;
    Ok(CaptureInput { samples, sample_rate, trigger_frame, sweep: summary.sweep, speakers: summary.speakers, stimulus_gains_db: Vec::new() })
}
