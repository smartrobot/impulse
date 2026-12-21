//! Error types for `avrcal-dsp`.

use thiserror::Error;

/// Errors returned by DSP primitives when given invalid inputs or parameters.
#[derive(Debug, Error, Clone, PartialEq)]
pub enum DspError {
    #[error("invalid input: {0}")]
    InvalidInput(String),
}

pub type Result<T> = std::result::Result<T, DspError>;
