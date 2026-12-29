//! Analysis of a continuous capture (ported from audyssy reference_check.py,
//! audyssy/alignment.py, audyssy/correction.py, audyssy/channel_timing.py).
//!
//! Stages, each an explicit error when it does not pass:
//! 1. [`check_reference`]: repeated front-left template matches, clock drift.
//! 2. [`correct_clock`]: one bandlimited resampling of the whole capture.
//! 3. [`recheck_corrected`]: held-out templates at exactly the assumed separation.
//! 4. [`deconvolve`] + [`channel_timing`]: relative envelope-peak delays per band.
//! 5. [`extract_impulse_responses`]: per-slot windows on the common grid.
//!
//! [`analyze`] chains them for a sequential sweep schedule (every slot in
//! turn, then a repeat of the first); [`write_analysis`] is the file helper.
//! See `docs/measurement-dsp-analysis.md`.

pub mod clock;
pub mod drift;
pub mod dsp;
pub mod error;
pub mod export;
pub mod impulse;
pub mod pipeline;
pub mod reference;
pub mod timing;

pub use clock::{
    ClockCorrection, CorrectedCapture, CorrectedCheck, CorrectedReferenceCheck, RecheckConfig, ResamplerConfig,
    correct_clock, recheck_corrected,
};
pub use drift::{DriftConfig, ImpulseDrift, first_impulse, impulse_drift, slot_peaks};
pub use error::{AnalysisError, Result};
pub use export::{write_analysis, write_wav_f32};
pub use impulse::{ImpulseResponse, IrWindow, extract_impulse_responses};
pub use pipeline::{AnalysisConfig, AnalysisReport, CaptureAnalysis, CaptureInput, analyze, analyze_with_known_drift};
pub use reference::{
    Match, ReferenceCheck, ReferenceConfig, ReferenceMatch, SweepInfo, assumed_reference_separation_seconds,
    check_reference, find_repeated_reference,
};
pub use timing::{
    ONSET_BELOW_PEAK_DB, onset_position,
    BandTiming, ChannelPeak, ChannelTiming, Deconvolution, Speaker, TimingConfig, channel_timing,
    channel_timing_with_repeat, deconvolve, exponential_sweep, inverse_filter, peak_position, slot_names,
};
