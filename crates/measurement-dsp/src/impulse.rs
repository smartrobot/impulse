//! Per-channel impulse responses on the corrected common timebase (new; not in
//! the audyssy Python).
//!
//! Every slot's window starts at the same offset from that slot's position on
//! the emission grid, which is anchored at the front-left reference response
//! (`first_response_index`) and advances by exactly one slot stride per slot.
//! Speakers are never peak-aligned independently: an impulse that arrives
//! later than the front-left reference sits later in its window by exactly
//! that propagation difference.

use serde::{Deserialize, Serialize};

use super::error::{AnalysisError, Result};
use super::timing::{ChannelTiming, Deconvolution};

/// Window around each slot's grid position.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IrWindow {
    /// Seconds kept before the grid position (covers negative relative delays).
    pub pre_seconds: f64,
    /// Seconds kept after the grid position.
    pub post_seconds: f64,
}

impl Default for IrWindow {
    fn default() -> Self {
        Self { pre_seconds: 0.1, post_seconds: 0.5 }
    }
}

/// One slot's impulse response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImpulseResponse {
    pub slot: usize,
    pub name: String,
    pub sample_rate: u32,
    /// Index into the deconvolved response of the window's first sample.
    pub window_start_index: usize,
    /// Sample index within the window of this slot's grid position (the same
    /// for all slots): the front-left reference arrival, shifted by whole slots.
    pub grid_index_in_window: usize,
    /// Scale applied to the deconvolved response (the same for all slots):
    /// `1 / unit_gain_peak` (the same for all slots of a capture).
    pub scale: f64,
    /// The receiver stimulus gain this slot was played with (dB), taken back
    /// out of `samples` (`scale` is unchanged).
    #[serde(default)]
    pub stimulus_gain_db: f64,
    #[serde(skip)]
    pub samples: Vec<f32>,
}

/// Cut one window per slot out of the deconvolved response.
pub fn extract_impulse_responses(
    deconvolution: &Deconvolution,
    timing: &ChannelTiming,
    window: &IrWindow,
) -> Result<Vec<ImpulseResponse>> {
    let rate = deconvolution.sample_rate as f64;
    let stride = timing.assumed_slot_stride_seconds * rate;
    if (stride - stride.round()).abs() > 1e-9 {
        return Err(AnalysisError::InvalidInput(format!(
            "slot stride is {stride} capture samples; fractional-sample slot grids are not supported"
        )));
    }
    if !(window.pre_seconds >= 0.0 && window.post_seconds > 0.0) {
        return Err(AnalysisError::InvalidInput(format!("impulse-response window {window:?}")));
    }
    let stride = stride.round() as usize;
    let pre = (window.pre_seconds * rate).round() as usize;
    let post = (window.post_seconds * rate).round() as usize;
    let scale = if deconvolution.unit_gain_peak > 0.0 { 1.0 / deconvolution.unit_gain_peak } else {
        return Err(AnalysisError::InvalidInput("deconvolution unit-gain peak is zero".into()));
    };
    let names: Vec<String> = timing
        .bands
        .first()
        .map(|b| b.channels.iter().map(|c| c.name.clone()).collect())
        .ok_or_else(|| AnalysisError::InvalidInput("channel timing has no bands".into()))?;
    let response = &deconvolution.response;
    names
        .into_iter()
        .enumerate()
        .map(|(slot, name)| {
            let grid = timing.first_response_index + slot * stride;
            if grid < pre || grid + post > response.len() {
                return Err(AnalysisError::WindowOutsideRecording {
                    what: format!("impulse-response window of slot {slot} ({name})"),
                    start: grid as i64 - pre as i64,
                    end: (grid + post) as i64,
                    len: response.len(),
                });
            }
            let start = grid - pre;
            Ok(ImpulseResponse {
                slot,
                name,
                sample_rate: deconvolution.sample_rate,
                window_start_index: start,
                grid_index_in_window: pre,
                scale,
                stimulus_gain_db: 0.0,
                samples: response[start..grid + post].iter().map(|&v| (v * scale) as f32).collect(),
            })
        })
        .collect()
}
