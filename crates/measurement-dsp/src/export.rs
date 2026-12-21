//! Export: float32 WAV files and JSON reports.

use std::fs;
use std::path::{Path, PathBuf};

use super::error::Result;
use super::pipeline::CaptureAnalysis;

/// Write mono float32 WAV.
pub fn write_wav_f32(path: &Path, samples: &[f32], sample_rate: u32) -> Result<()> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec)?;
    for &s in samples {
        writer.write_sample(s)?;
    }
    writer.finalize()?;
    Ok(())
}

/// File-name-safe form of a slot name.
fn slug(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

/// Write `analysis.json`, `audio-clock-corrected.wav` and one
/// `ir-<slot>-<name>.wav` per slot into `dir` (created if missing). Returns
/// the paths written. Uses names distinct from the reference analysis outputs only for the
/// JSON report, so a Rust run never overwrites `reference-analysis.json` & co.
pub fn write_analysis(dir: &Path, analysis: &CaptureAnalysis) -> Result<Vec<PathBuf>> {
    fs::create_dir_all(dir)?;
    let mut written = Vec::new();
    let report = dir.join("analysis.json");
    fs::write(&report, serde_json::to_string_pretty(&analysis.report)? + "\n")?;
    written.push(report);
    let rate = analysis.report.clock_correction.sample_rate;
    let corrected = dir.join("audio-clock-corrected.wav");
    write_wav_f32(&corrected, &analysis.corrected, rate)?;
    written.push(corrected);
    for ir in &analysis.report.impulse_responses {
        let path = dir.join(format!("ir-{}-{}.wav", ir.slot, slug(&ir.name)));
        write_wav_f32(&path, &ir.samples, ir.sample_rate)?;
        written.push(path);
    }
    Ok(written)
}
