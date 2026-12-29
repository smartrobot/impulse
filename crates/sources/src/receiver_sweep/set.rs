//! Analysed captures to a [`MeasurementSet`] (one capture per position).
//!
//! Channels are named with the receiver's Audyssey channel codes (the
//! `.ady` `commandId`s: FL, C, FR, SLA, SRA, SW1, ...), mapped from the
//! Dirac speaker names. The front-left repeat slot is a timing check, not a
//! speaker, and is left out. Every response of a capture shares the
//! capture's slot grid, so `grid_index_in_window` is the position's shared
//! time reference. The amplitude scale (`1 / unit_gain_peak` of the
//! reconstructed sweep) depends only on the sweep, so captures of different
//! positions share it as long as they used the same sweep.

use avrcal_measurement_dsp::{AnalysisError, AnalysisReport, Result};
use avrcal_measurement::manifest::{Manifest, Scale};
use avrcal_measurement::{MeasurementSet, Response};

/// Audyssey channel code for a Dirac speaker name ("Front Left" -> "FL").
/// Also accepts `"Custom:<label>"` for user-mapped external DSP outputs (e.g. MiniDSP).
pub fn channel_code(dirac_name: &str) -> Option<String> {
    if let Some(custom) = dirac_name.trim().strip_prefix("Custom:") {
        let label = custom.trim();
        return (!label.is_empty()).then(|| label.to_string());
    }
    let n = dirac_name.trim().to_ascii_lowercase();
    let fixed = match n.as_str() {
        "front left" => "FL",
        "front right" => "FR",
        "center" | "centre" | "front center" => "C",
        "surround left" => "SLA",
        "surround right" => "SRA",
        "surround back left" => "SBL",
        "surround back right" => "SBR",
        "surround back" => "SB",
        "front height left" => "FHL",
        "front height right" => "FHR",
        "front wide left" => "FWL",
        "front wide right" => "FWR",
        "top front left" => "TFL",
        "top front right" => "TFR",
        "top middle left" => "TML",
        "top middle right" => "TMR",
        "top rear left" => "TRL",
        "top rear right" => "TRR",
        "rear height left" => "RHL",
        "rear height right" => "RHR",
        _ => "",
    };
    if !fixed.is_empty() {
        return Some(fixed.to_string());
    }
    let sub = n.strip_prefix("subwoofer")?.trim();
    match sub {
        "" => Some("SW1".into()),
        d if d.chars().all(|c| c.is_ascii_digit()) => Some(format!("SW{d}")),
        _ => None,
    }
}

/// Build a set from `(position, report)` pairs. `manifest` supplies the
/// session metadata; its scale is replaced by the captures' common scale.
pub fn measurement_set(captures: &[(u32, &AnalysisReport)], mut manifest: Manifest) -> Result<MeasurementSet> {
    let bad = |m: String| AnalysisError::InvalidInput(m);
    let first = captures.first().ok_or_else(|| bad("no captures".into()))?;
    let first_ir = first.1.impulse_responses.first().ok_or_else(|| bad("capture has no impulse responses".into()))?;
    let (scale, rate) = (first_ir.scale, first_ir.sample_rate);
    manifest.sample_rate = rate;
    manifest.scale = Scale { factor: scale, basis: "1 / unit-gain peak of the reconstructed sweep (a full-scale unit-gain path reads 1.0)".into() };
    let mut set = MeasurementSet::new(manifest);
    let speakers = first.1.impulse_responses.len().saturating_sub(1);
    for (position, report) in captures {
        let irs = &report.impulse_responses;
        if irs.len() != speakers + 1 {
            return Err(bad(format!("position {position}: {} slots, the first capture has {}", irs.len(), speakers + 1)));
        }
        for ir in &irs[..speakers] {
            if ir.scale != scale || ir.sample_rate != rate {
                return Err(bad(format!("position {position}: scale or rate differs from the first capture (different sweep?)")));
            }
            let code = channel_code(&ir.name).ok_or_else(|| bad(format!("no channel code for Dirac speaker {:?}", ir.name)))?;
            set.responses.push(Response { position: *position, channel: code, reference_index: ir.grid_index_in_window, samples: ir.samples.clone() });
        }
        if !irs[speakers].name.ends_with(" repeat") {
            return Err(bad(format!("position {position}: last slot {:?} is not the front-left repeat", irs[speakers].name)));
        }
    }
    set.validate().map_err(|e| bad(e.to_string()))?;
    Ok(set)
}
