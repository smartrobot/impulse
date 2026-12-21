//! Audyssey MultEQ XT32 filter bank layout, wire encoding, `SET_SETDAT` /
//! `SET_DISFIL` builders, `.ady` parsing, and general DSP primitives.

pub mod ady;
pub mod bank;
pub mod disfil;
pub mod dsp;
pub mod kind;
pub mod setdat;
pub mod wire;

/// Errors from parsing inputs and invalid values.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid .ady input: {0}")]
    Ady(String),
    #[error("invalid input: {0}")]
    Input(String),
}
