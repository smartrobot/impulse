//! Repeated front-left reference check (port of `reference_check.analyze` and
//! `alignment.find_repeated_reference`).
//!
//! Parts of the first (front-left) sweep response are used as templates and
//! searched for in the final front-left repeat. The median template separation
//! against the separation assumed from the sweep metadata gives the clock drift.

use serde::{Deserialize, Serialize};

use super::dsp::{argmax, bandpass_zero_phase, correlate_valid, py_int};
use super::error::{AnalysisError, Result};

/// Sweep metadata as reported by `GetLogSweepInfo` (`summary.json` `sweep`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SweepInfo {
    pub samplerate: f64,
    pub start_freq: f64,
    pub end_freq: f64,
    /// Sweep length in samples at `samplerate`.
    pub length: u64,
    /// Silence after each sweep in samples at `samplerate`.
    pub silence: u64,
}

impl SweepInfo {
    /// Seconds from one slot's sweep start to the next.
    pub fn slot_stride_seconds(&self) -> f64 {
        (self.length + self.silence) as f64 / self.samplerate
    }

    /// Sweep duration in seconds.
    pub fn duration_seconds(&self) -> f64 {
        self.length as f64 / self.samplerate
    }

    pub(crate) fn validate(&self) -> Result<()> {
        let ok = self.samplerate.is_finite()
            && self.samplerate > 0.0
            && self.start_freq.is_finite()
            && self.end_freq.is_finite()
            && self.start_freq > 0.0
            && self.end_freq > self.start_freq
            && self.length > 0;
        if ok {
            Ok(())
        } else {
            Err(AnalysisError::InvalidInput(format!("unusable sweep metadata {self:?}")))
        }
    }
}

/// Separation between the first front-left sweep and its repeat that the
/// receiver's advertised schedule implies: `num_speakers * (length + silence) / samplerate`
/// (audyssy `session.check_capture_reference`). A hypothesis, not a timestamp.
pub fn assumed_reference_separation_seconds(sweep: &SweepInfo, num_speakers: usize) -> f64 {
    num_speakers as f64 * (sweep.length + sweep.silence) as f64 / sweep.samplerate
}

/// Thresholds and windows of the reference check. `Default` follows the
/// audyssy Python, except `strong_correlation` (0.95 instead of 0.98).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReferenceConfig {
    /// Template start offsets after the trigger, seconds (`np.arange(1, 6, .5)`).
    pub template_offsets_seconds: Vec<f64>,
    /// Template length, seconds (`rate // 2`).
    pub template_seconds: f64,
    /// Search starts this long before the assumed repeat position.
    pub search_before_seconds: f64,
    /// Search ends this long after the assumed repeat position.
    pub search_after_seconds: f64,
    /// Band used for matching only (the raw audio is never modified).
    pub band_hz: (f64, f64),
    /// Correlation at or above which a match counts as strong.
    pub strong_correlation: f64,
    /// Minimum number of strong matches.
    pub min_strong_matches: usize,
    /// Maximum deviation of a strong match from the median separation, samples.
    pub max_residual_samples: f64,
    /// Maximum accepted clock drift, ppm.
    pub max_drift_ppm: f64,
}

impl Default for ReferenceConfig {
    fn default() -> Self {
        Self {
            template_offsets_seconds: (0..10).map(|i| 1.0 + 0.5 * i as f64).collect(),
            template_seconds: 0.5,
            search_before_seconds: 0.5,
            search_after_seconds: 1.0,
            band_hz: (200.0, 10000.0),
            // 0.95, not the reference analysis's 0.98: a real UMIK-1 capture
            // (2026-12-19) matched consistently (6 templates within 1 sample,
            // 9.5 ppm) at 0.94-0.99. The 1-sample agreement check is what
            // rules out false matches.
            strong_correlation: 0.95,
            min_strong_matches: 3,
            max_residual_samples: 1.0,
            max_drift_ppm: 2000.0,
        }
    }
}

/// One bounded normalized-correlation match (`alignment.Match`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Match {
    /// Fractional capture frame of the template start in the searched signal.
    pub capture_frame: f64,
    /// |normalized correlation|, at most 1.
    pub normalized_correlation: f64,
    pub polarity: i8,
}

/// Find a repeated recorded reference within `search_start..search_stop`
/// (port of `alignment.find_repeated_reference`). Errors if the correlation is
/// below `minimum_correlation`.
pub fn find_repeated_reference(
    recording: &[f64],
    template: &[f64],
    search_start: usize,
    search_stop: usize,
    minimum_correlation: f64,
) -> Result<Match> {
    if template.len() < 8 {
        return Err(AnalysisError::InvalidInput(
            "reference template needs at least eight samples".into(),
        ));
    }
    if search_stop > recording.len() || search_stop < search_start || search_stop - search_start < template.len() {
        return Err(AnalysisError::WindowOutsideRecording {
            what: "reference search window does not contain a full template".into(),
            start: search_start as i64,
            end: search_stop as i64,
            len: recording.len(),
        });
    }
    if !recording[search_start..search_stop].iter().chain(template).all(|v| v.is_finite()) {
        return Err(AnalysisError::InvalidInput("audio must contain finite samples".into()));
    }
    let n = template.len();
    let mean = template.iter().sum::<f64>() / n as f64;
    let t: Vec<f64> = template.iter().map(|v| v - mean).collect();
    let te: f64 = t.iter().map(|v| v * v).sum();
    if te <= f64::EPSILON {
        return Err(AnalysisError::SilentTemplate { what: "reference match".into() });
    }
    let segment = &recording[search_start..search_stop];
    let mut sums = Vec::with_capacity(segment.len() + 1);
    let mut powers = Vec::with_capacity(segment.len() + 1);
    let (mut s, mut p) = (0.0, 0.0);
    sums.push(0.0);
    powers.push(0.0);
    for &v in segment {
        s += v;
        p += v * v;
        sums.push(s);
        powers.push(p);
    }
    let count = segment.len() - n + 1;
    let energy: Vec<f64> = (0..count)
        .map(|k| {
            let ds = sums[k + n] - sums[k];
            (powers[k + n] - powers[k] - ds * ds / n as f64).max(0.0)
        })
        .collect();
    let corr = correlate_valid(segment, &t);
    let emax = energy.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let floor = f64::EPSILON * emax.max(1.0);
    let score: Vec<f64> = corr
        .iter()
        .zip(&energy)
        .map(|(&c, &e)| if e > floor { c / (e * te).sqrt() } else { 0.0 })
        .collect();
    let abs: Vec<f64> = score.iter().map(|v| v.abs()).collect();
    let peak = argmax(&abs);
    let quality = abs[peak].min(1.0);
    if quality < minimum_correlation {
        return Err(AnalysisError::WeakCorrelation {
            what: "repeated reference".into(),
            correlation: quality,
            minimum: minimum_correlation,
        });
    }
    let mut offset = 0.0;
    if peak > 0 && peak < abs.len() - 1 {
        let (a, b, c) = (abs[peak - 1], abs[peak], abs[peak + 1]);
        let den = a - 2.0 * b + c;
        if den < -f64::EPSILON {
            offset = (0.5 * (a - c) / den).clamp(-0.5, 0.5);
        }
    }
    Ok(Match {
        capture_frame: (search_start + peak) as f64 + offset,
        normalized_correlation: quality,
        polarity: if score[peak] >= 0.0 { 1 } else { -1 },
    })
}

/// One template of the reference check (`reference-analysis.json` `matches`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ReferenceMatch {
    pub template_start_frame: u64,
    pub repeat_start_frame: f64,
    pub correlation: f64,
    pub separation_frames: f64,
    pub strong: bool,
}

/// Result of a passed reference check.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReferenceCheck {
    pub sample_rate: u32,
    pub trigger_frame: u64,
    pub matches: Vec<ReferenceMatch>,
    pub strong_match_count: usize,
    pub assumed_separation_seconds: f64,
    /// Median separation of the strong matches, capture frames.
    pub measured_separation_frames: f64,
    pub measured_separation_seconds: f64,
    /// `(measured / assumed - 1) * 1e6`.
    pub drift_ppm: f64,
    /// Largest deviation of a strong match from the median separation, samples.
    pub max_residual_samples: f64,
}

impl ReferenceCheck {
    /// Capture frames per corrected (playback-clock) frame: `1 + ppm / 1e6`.
    pub fn input_frames_per_output_frame(&self) -> f64 {
        1.0 + self.drift_ppm / 1e6
    }
}

/// Run the reference check on raw capture samples. `trigger_frame` is the
/// `capture_frame_snapshot` of the `playback_requested` event.
pub fn check_reference(
    samples: &[f64],
    sample_rate: u32,
    trigger_frame: u64,
    assumed_separation_seconds: f64,
    cfg: &ReferenceConfig,
) -> Result<ReferenceCheck> {
    if sample_rate == 0 || samples.is_empty() {
        return Err(AnalysisError::InvalidInput("empty audio or zero sample rate".into()));
    }
    if !(assumed_separation_seconds.is_finite() && assumed_separation_seconds > 0.0) {
        return Err(AnalysisError::InvalidInput(format!(
            "assumed reference separation {assumed_separation_seconds} s"
        )));
    }
    if !samples.iter().all(|v| v.is_finite()) {
        return Err(AnalysisError::InvalidInput("audio must contain finite samples".into()));
    }
    let rate = sample_rate as f64;
    let filtered = bandpass_zero_phase(samples, rate, cfg.band_hz.0, cfg.band_hz.1)?;
    let template_len = py_int(cfg.template_seconds * rate) as usize;
    let mut matches = Vec::with_capacity(cfg.template_offsets_seconds.len());
    for &offset in &cfg.template_offsets_seconds {
        let first = trigger_frame as i64 + py_int(offset * rate);
        let begin = first + py_int((assumed_separation_seconds - cfg.search_before_seconds) * rate);
        let end = (samples.len() as i64).min(first + py_int((assumed_separation_seconds + cfg.search_after_seconds) * rate));
        let template_end = first + template_len as i64;
        if first < 0 || template_end > samples.len() as i64 {
            return Err(AnalysisError::WindowOutsideRecording {
                what: format!("reference template at {offset} s after the trigger"),
                start: first,
                end: template_end,
                len: samples.len(),
            });
        }
        if begin < 0 || end - begin < template_len as i64 {
            return Err(AnalysisError::WindowOutsideRecording {
                what: format!("reference repeat search for the template at {offset} s"),
                start: begin,
                end: first + py_int((assumed_separation_seconds + cfg.search_after_seconds) * rate),
                len: samples.len(),
            });
        }
        let m = find_repeated_reference(
            &filtered,
            &filtered[first as usize..template_end as usize],
            begin as usize,
            end as usize,
            0.0,
        )?;
        matches.push(ReferenceMatch {
            template_start_frame: first as u64,
            repeat_start_frame: m.capture_frame,
            correlation: m.normalized_correlation,
            separation_frames: m.capture_frame - first as f64,
            strong: m.normalized_correlation >= cfg.strong_correlation,
        });
    }
    let strong: Vec<&ReferenceMatch> = matches.iter().filter(|m| m.strong).collect();
    if strong.len() < cfg.min_strong_matches {
        let best = matches.iter().map(|m| m.correlation).fold(0.0, f64::max);
        return Err(AnalysisError::ReferenceNotFound {
            strong: strong.len(),
            required: cfg.min_strong_matches,
            threshold: cfg.strong_correlation,
            best_correlation: best,
            matches,
        });
    }
    let separation = median(strong.iter().map(|m| m.separation_frames).collect());
    let residual = strong
        .iter()
        .map(|m| (m.separation_frames - separation).abs())
        .fold(0.0, f64::max);
    let strong_count = strong.len();
    if residual > cfg.max_residual_samples {
        return Err(AnalysisError::InconsistentReference {
            residual_samples: residual,
            limit_samples: cfg.max_residual_samples,
            matches,
        });
    }
    let drift_ppm = (separation / rate / assumed_separation_seconds - 1.0) * 1e6;
    if drift_ppm.is_nan() || drift_ppm.abs() > cfg.max_drift_ppm {
        return Err(AnalysisError::DriftOutOfBounds { drift_ppm, limit_ppm: cfg.max_drift_ppm });
    }
    Ok(ReferenceCheck {
        sample_rate,
        trigger_frame,
        matches,
        strong_match_count: strong_count,
        assumed_separation_seconds,
        measured_separation_frames: separation,
        measured_separation_seconds: separation / rate,
        drift_ppm,
        max_residual_samples: residual,
    })
}

/// `numpy.median`.
fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.total_cmp(b));
    let n = v.len();
    if n % 2 == 1 { v[n / 2] } else { 0.5 * (v[n / 2 - 1] + v[n / 2]) }
}
