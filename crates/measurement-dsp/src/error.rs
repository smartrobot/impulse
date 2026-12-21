//! Explicit analysis failures. No stage returns a silently weak result.

use super::clock::CorrectedReferenceCheck;
use super::reference::ReferenceMatch;

/// Every way the analysis can refuse to produce a result.
#[derive(Debug, thiserror::Error)]
pub enum AnalysisError {
    /// Arguments that cannot describe a valid capture (empty audio, non-finite
    /// samples, zero sample rate, inconsistent speaker count, ...).
    #[error("invalid input: {0}")]
    InvalidInput(String),

    /// A window the analysis needs lies (partly) outside the recording.
    #[error("{what}: window {start}..{end} lies outside the recording of {len} samples")]
    WindowOutsideRecording {
        what: String,
        start: i64,
        end: i64,
        len: usize,
    },

    /// The reference template carries no energy.
    #[error("{what}: reference template is silent")]
    SilentTemplate { what: String },

    /// A correlation that must pass a floor did not.
    #[error("{what}: correlation {correlation:.4} is below the required {minimum}")]
    WeakCorrelation {
        what: String,
        correlation: f64,
        minimum: f64,
    },

    /// Too few template matches reached the strong-correlation threshold: the
    /// repeated front-left reference was not found.
    #[error(
        "reference not found: too few strong matches ({strong} of {} reach correlation {threshold}, \
         {required} required; best correlation {best_correlation:.4})",
        matches.len()
    )]
    ReferenceNotFound {
        strong: usize,
        required: usize,
        threshold: f64,
        best_correlation: f64,
        matches: Vec<ReferenceMatch>,
    },

    /// Strong matches disagree on the reference separation by more than the limit.
    #[error(
        "reference timing inconsistent: strong matches disagree by {residual_samples:.3} samples \
         (limit {limit_samples})"
    )]
    InconsistentReference {
        residual_samples: f64,
        limit_samples: f64,
        matches: Vec<ReferenceMatch>,
    },

    /// Estimated clock drift beyond the configured bound.
    #[error("clock drift {drift_ppm:.3} ppm exceeds the {limit_ppm} ppm bound")]
    DriftOutOfBounds { drift_ppm: f64, limit_ppm: f64 },

    /// The held-out re-check on the corrected capture did not pass.
    #[error("corrected reference check failed: {reason}")]
    CorrectedCheckFailed {
        reason: String,
        checks: Vec<CorrectedReferenceCheck>,
    },

    /// The resampler refused or could not be time-calibrated.
    #[error("resampler: {0}")]
    Resampler(String),

    /// The capture folder is missing data or failed its acquisition checks.
    #[error("capture folder: {0}")]
    CaptureFolder(String),

    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error(transparent)]
    Wav(#[from] hound::Error),

    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, AnalysisError>;
