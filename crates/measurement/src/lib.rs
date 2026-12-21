//! Measurement sets: the interface between measuring and filter design.
//!
//! A [`MeasurementSet`] is one session's impulse responses (one per channel
//! per position) plus a [`Manifest`] describing how they were taken. Both mic
//! flows produce one (UMIK-1 through the Dirac sweep engine, the receiver's
//! own Audyssey mic through the Audyssey protocol); exporters turn it into
//! the formats calibration tools read.
//!
//! On disk a set is a folder:
//!
//! ```text
//! manifest.json
//! ir/P0_FL.wav   32-bit float, mono, manifest sample rate
//! ir/P0_C.wav    ...
//! ```
//!
//! Scale and timing rules, which every producer must keep:
//!
//! * All responses of a set share one amplitude scale (no per-channel
//!   normalization), so relative levels between channels and positions are
//!   meaningful. [`Manifest::scale`] records how that scale relates to the
//!   capture.
//! * Within a position, all responses share one time axis:
//!   [`ResponseMeta::reference_index`] is the same sample instant for every
//!   channel of the position, so relative arrival times survive.

pub mod ady;
pub mod export;
pub mod manifest;
pub mod set;
pub mod umik;

pub use manifest::{EqState, Manifest, MeasurementRole, Mic, Position, ResponseMeta, Scale};
pub use set::{MeasurementSet, Response};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("wav: {0}")]
    Wav(#[from] hound::Error),
    #[error("invalid measurement set: {0}")]
    Invalid(String),
    #[error("invalid calibration file: {0}")]
    CalFile(String),
}

pub type Result<T> = std::result::Result<T, Error>;
