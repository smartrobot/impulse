//! Exponential-sweep deconvolution and relative envelope-peak timing per band.
//!
//! The sweep is reconstructed from `GetLogSweepInfo` metadata; its exact
//! implementation in the receiver is unverified, so these are diagnostics, not
//! calibrated impulse responses or speaker-delay settings.

use serde::{Deserialize, Serialize};

use super::dsp::{argmax, bandpass_zero_phase, fftconvolve_full, hilbert_envelope, py_int};
use super::error::{AnalysisError, Result};
use super::reference::SweepInfo;

/// A configured speaker. Only the name is needed by the analysis.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Speaker {
    pub name: String,
}

/// Reconstructed exponential sweep `sin(2 pi f0 k expm1(t / k))`, sampled at
/// `sample_rate`, with `k = duration / ln(f1 / f0)`.
pub fn exponential_sweep(sweep: &SweepInfo, sample_rate: u32) -> Result<Vec<f64>> {
    sweep.validate()?;
    let rate = sample_rate as f64;
    let duration = sweep.duration_seconds();
    let k = duration / (sweep.end_freq / sweep.start_freq).ln();
    let n = (duration * rate).round_ties_even() as usize;
    Ok((0..n)
        .map(|i| {
            let t = i as f64 / rate;
            (2.0 * std::f64::consts::PI * sweep.start_freq * k * (t / k).exp_m1()).sin()
        })
        .collect())
}

/// Farina inverse filter: the time-reversed sweep weighted by `exp(-t / k)`.
pub fn inverse_filter(sweep: &SweepInfo, sample_rate: u32) -> Result<Vec<f64>> {
    let excitation = exponential_sweep(sweep, sample_rate)?;
    let rate = sample_rate as f64;
    let k = sweep.duration_seconds() / (sweep.end_freq / sweep.start_freq).ln();
    let n = excitation.len();
    Ok((0..n).map(|i| excitation[n - 1 - i] * (-(i as f64 / rate) / k).exp()).collect())
}

/// Full deconvolution of a (clock-corrected) capture.
#[derive(Debug, Clone)]
pub struct Deconvolution {
    /// `fftconvolve(audio, inverse)`: length `len(audio) + sweep_len - 1`.
    /// Index `i` corresponds to an impulse arriving at audio frame
    /// `i - (sweep_len - 1)` for a sweep starting at that frame.
    pub response: Vec<f64>,
    pub sweep_len: usize,
    /// Peak of `|excitation * inverse|`: the response peak a unit-gain system
    /// gives for a full-scale sweep. Dividing by it calibrates the IR scale.
    pub unit_gain_peak: f64,
    pub sample_rate: u32,
}

pub fn deconvolve(corrected: &[f64], sample_rate: u32, sweep: &SweepInfo) -> Result<Deconvolution> {
    if corrected.is_empty() || sample_rate == 0 {
        return Err(AnalysisError::InvalidInput("empty audio or zero sample rate".into()));
    }
    let excitation = exponential_sweep(sweep, sample_rate)?;
    let inverse = inverse_filter(sweep, sample_rate)?;
    let unit = fftconvolve_full(&excitation, &inverse);
    let unit_gain_peak = unit.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    Ok(Deconvolution {
        response: fftconvolve_full(corrected, &inverse),
        sweep_len: inverse.len(),
        unit_gain_peak,
        sample_rate,
    })
}

/// Bands of the timing diagnostics; `Default` matches the reference analysis.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimingConfig {
    pub bands_hz: Vec<(f64, f64)>,
    /// First-response search window relative to trigger + sweep duration, seconds.
    pub first_search_seconds: (f64, f64),
    /// Envelope-peak search radius around each slot's grid position, seconds.
    pub peak_radius_seconds: f64,
}

impl Default for TimingConfig {
    fn default() -> Self {
        Self {
            bands_hz: vec![(1000.0, 10000.0), (200.0, 2000.0), (30.0, 200.0)],
            first_search_seconds: (-0.5, 3.0),
            peak_radius_seconds: 0.1,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChannelPeak {
    pub slot: usize,
    pub name: String,
    /// Fractional index into the deconvolved response.
    pub peak_frame: f64,
    /// `(peak - peak_slot0 - slot * stride) / rate * 1000`.
    pub relative_peak_delay_ms: f64,
    /// Fractional index of the onset: the first rise to within
    /// [`ONSET_BELOW_PEAK_DB`] of the band's envelope peak.
    pub onset_frame: f64,
    /// The arrival: `(onset - onset_slot0 - slot * stride) / rate * 1000`.
    /// Unlike the peak, a reflection louder than the direct sound does not move it.
    pub relative_onset_delay_ms: f64,
}

/// The onset is the first rise of the band envelope to this many dB below its peak.
pub const ONSET_BELOW_PEAK_DB: f64 = 10.0;

/// First crossing of `peak - ONSET_BELOW_PEAK_DB` at or after `from`,
/// up to the peak, linearly interpolated.
pub fn onset_position(envelope: &[f64], from: f64, peak: f64) -> f64 {
    let p = peak.round() as usize;
    let threshold = envelope[p] * 10f64.powf(-ONSET_BELOW_PEAK_DB / 20.0);
    let lo = (from.max(1.0) as usize).min(p);
    let i = (lo..=p).find(|&i| envelope[i] > threshold).unwrap_or(p);
    if i == 0 || i == lo {
        return i as f64;
    }
    let (a, b) = (envelope[i - 1], envelope[i]);
    (i - 1) as f64 + (threshold - a) / (b - a)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BandTiming {
    pub band_hz: (f64, f64),
    pub channels: Vec<ChannelPeak>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChannelTiming {
    pub method: String,
    pub per_channel_peak_alignment_applied: bool,
    pub assumed_slot_stride_seconds: f64,
    /// Integer index of the strongest broadband response near the first slot:
    /// the common grid anchor (front-left reference) for all slots.
    pub first_response_index: usize,
    pub bands: Vec<BandTiming>,
}

/// Name of each slot: the configured speakers, then the front-left repeat.
pub fn slot_names(speakers: &[Speaker]) -> Vec<String> {
    let mut names: Vec<String> = speakers.iter().map(|s| s.name.clone()).collect();
    if let Some(first) = speakers.first() {
        names.push(format!("{} repeat", first.name));
    }
    names
}

/// `channel_timing.peak_position`: argmax in a window plus parabolic refinement.
pub fn peak_position(envelope: &[f64], center: f64, radius: f64) -> Result<f64> {
    let lo = py_int(center - radius).max(1);
    let hi = py_int(center + radius).min(envelope.len() as i64 - 1);
    if hi <= lo {
        return Err(AnalysisError::WindowOutsideRecording {
            what: "envelope peak search".into(),
            start: py_int(center - radius),
            end: py_int(center + radius),
            len: envelope.len(),
        });
    }
    let (lo, hi) = (lo as usize, hi as usize);
    let index = lo + argmax(&envelope[lo..hi]);
    let (a, b, c) = (envelope[index - 1], envelope[index], envelope[index + 1]);
    let den = a - 2.0 * b + c;
    let offset = if den < 0.0 { (0.5 * (a - c) / den).clamp(-0.5, 0.5) } else { 0.0 };
    Ok(index as f64 + offset)
}

/// Relative envelope-peak delays per band on the corrected timebase.
/// `trigger_frame_corrected` is the trigger divided by the correction scale.
pub fn channel_timing(
    deconvolution: &Deconvolution,
    trigger_frame_corrected: f64,
    sweep: &SweepInfo,
    speakers: &[Speaker],
    cfg: &TimingConfig,
) -> Result<ChannelTiming> {
    channel_timing_with_repeat(deconvolution, trigger_frame_corrected, sweep, speakers, cfg, true)
}

/// Same as [`channel_timing`], controlling whether a trailing repeat of slot 0
/// is present after `speakers`.
pub fn channel_timing_with_repeat(
    deconvolution: &Deconvolution,
    trigger_frame_corrected: f64,
    sweep: &SweepInfo,
    speakers: &[Speaker],
    cfg: &TimingConfig,
    include_repeat: bool,
) -> Result<ChannelTiming> {
    if speakers.is_empty() {
        return Err(AnalysisError::InvalidInput("no speakers configured".into()));
    }
    let rate = deconvolution.sample_rate as f64;
    let response = &deconvolution.response;
    let duration = sweep.duration_seconds();
    let stride = sweep.slot_stride_seconds();
    let names = if include_repeat {
        slot_names(speakers)
    } else {
        speakers.iter().map(|s| s.name.clone()).collect()
    };
    let radius = cfg.peak_radius_seconds * rate;
    let last_center = trigger_frame_corrected + duration * rate + (names.len() - 1) as f64 * stride * rate;
    if last_center + radius >= response.len() as f64 {
        return Err(AnalysisError::WindowOutsideRecording {
            what: format!("last slot ({}) of the deconvolved response", names[names.len() - 1]),
            start: py_int(last_center - radius),
            end: py_int(last_center + radius),
            len: response.len(),
        });
    }
    let envelope = hilbert_envelope(response);
    let lo = py_int(trigger_frame_corrected + (duration + cfg.first_search_seconds.0) * rate);
    // Never reach into the next slot, or a later speaker could be taken for the first.
    let hi = py_int(trigger_frame_corrected + (duration + cfg.first_search_seconds.1) * rate).min(lo + py_int(0.95 * stride * rate));
    if lo < 0 || hi as usize > envelope.len() || hi <= lo {
        return Err(AnalysisError::WindowOutsideRecording {
            what: "first-response search".into(),
            start: lo,
            end: hi,
            len: envelope.len(),
        });
    }
    let first = lo as usize + argmax(&envelope[lo as usize..hi as usize]);
    drop(envelope);
    let mut bands = Vec::with_capacity(cfg.bands_hz.len());
    for &(low, high) in &cfg.bands_hz {
        let filtered = bandpass_zero_phase(response, rate, low, high)?;
        let env = hilbert_envelope(&filtered);
        drop(filtered);
        let centers: Vec<f64> = (0..names.len()).map(|i| first as f64 + i as f64 * stride * rate).collect();
        let peaks = centers.iter().map(|&c| peak_position(&env, c, radius)).collect::<Result<Vec<f64>>>()?;
        let onsets: Vec<f64> = centers.iter().zip(&peaks).map(|(&c, &p)| onset_position(&env, c - radius, p)).collect();
        let channels = peaks
            .iter()
            .zip(&onsets)
            .enumerate()
            .map(|(i, (&p, &o))| ChannelPeak {
                slot: i,
                name: names[i].clone(),
                peak_frame: p,
                relative_peak_delay_ms: (p - peaks[0] - i as f64 * stride * rate) / rate * 1000.0,
                onset_frame: o,
                relative_onset_delay_ms: (o - onsets[0] - i as f64 * stride * rate) / rate * 1000.0,
            })
            .collect();
        bands.push(BandTiming { band_hz: (low, high), channels });
    }
    Ok(ChannelTiming {
        method: "Envelope onsets (first rise to 10 dB below the band peak) and peaks after exponential-sweep deconvolution".into(),
        per_channel_peak_alignment_applied: false,
        assumed_slot_stride_seconds: stride,
        first_response_index: first,
        bands,
    })
}
