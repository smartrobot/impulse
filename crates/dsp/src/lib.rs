//! Receiver-agnostic acoustic DSP primitives in `f64`.
//!
//! Designed to serve as the shared numerical engine for `avrcal` (native Rust crates,
//! Python bindings, and the local HTTP Toolkit API for user-built HTML/JS apps).

pub mod align;
pub mod analysis;
pub mod biquad;
pub mod diagnostics;
pub mod error;
pub mod fdw;
pub mod fft;
pub mod fir;
pub mod grid;
pub mod phase;
pub mod smoothing;
pub mod target;
pub mod trace;
pub mod window;

pub use error::{DspError, Result};
