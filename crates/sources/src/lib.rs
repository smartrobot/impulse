//! Measurement sources: ways of measuring a room, each composed from the
//! primitives (`avrcal-capture`, `avrcal-measurement-dsp`,
//! `avrcal-measurement`) and a receiver protocol.
//!
//! - [`audyssey_mic`]: the receiver plays and records with its own mic and
//!   returns impulse responses.
//! - [`receiver_sweep`]: the receiver plays its log sweeps (started through
//!   DiracIO, restored afterwards); a USB mic records; the primitives turn the
//!   capture into impulse responses.
//! - [`coreelec_sweep`]: CoreELEC / Kodi plays a lossless multichannel PCM log
//!   sweep over HDMI without altering AVR state (post-EQ verification); a USB
//!   mic records; the same primitives turn the capture into impulse responses.

pub mod audyssey_mic;
pub mod avr_control;
pub mod avr_raw;
pub mod coreelec_sweep;
#[cfg(feature = "fake")]
pub mod fake;
pub mod receiver_sweep;

use avrcal_measurement::MeasurementSet;
use serde::Serialize;
use std::future::Future;

/// Set to `true` to cancel. A source that changed the receiver restores it
/// before returning.
pub type Cancel = tokio::sync::watch::Receiver<bool>;

/// Live information while a position is measured.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    /// A channel is playing; `step` counts the receiver's progress reports.
    Progress { channel: String, step: usize },
    /// Current microphone peak (PC-side capture only).
    Level { peak_dbfs: f64 },
    Log { line: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, ts_rs::TS)]
pub struct ChannelStatus {
    /// Channel code ("FL", "C", "SW1", ...).
    pub id: String,
    /// A response for this channel is in the set.
    pub measured: bool,
    /// What the source reported about it (e.g. the receiver's speaker-connect code).
    pub note: Option<String>,
}

/// The result of one position.
#[derive(Debug, Clone, PartialEq, Serialize, ts_rs::TS)]
pub struct PositionReport {
    /// 0-based; 0 is the main listening position.
    pub position: u32,
    pub channels: Vec<ChannelStatus>,
    /// Checks that failed but do not stop the measurement.
    pub warnings: Vec<String>,
    /// Why this position produced no usable responses.
    pub failed: Option<String>,
    /// For sources that change receiver state: whether it was restored
    /// (`None`: never changed).
    pub receiver_restored: Option<bool>,
    /// PC-side capture: the mic's peak during the sweeps (dBFS), to judge the
    /// measurement volume. `None` when the receiver records.
    pub peak_dbfs: Option<f64>,
}

#[derive(Debug, thiserror::Error)]
pub enum SourceError {
    #[error("cancelled")]
    Cancelled,
    #[error("the source has ended; start a new one")]
    Ended,
    #[error("not ready: {0}")]
    NotReady(String),
    #[error("{0}")]
    Failed(String),
}

/// A way of measuring, one position at a time.
pub trait Source {
    /// Measure one position. Re-measuring a position replaces it.
    fn measure_position(
        &mut self,
        position: u32,
        on_event: &mut (dyn FnMut(Event) + Send),
        cancel: Cancel,
    ) -> impl Future<Output = Result<PositionReport, SourceError>> + Send;

    /// The usable positions measured so far, also after the source ended.
    fn measurement_set(&self) -> Result<MeasurementSet, SourceError>;

    /// Finish and leave the receiver as it was.
    fn close(self) -> impl Future<Output = Result<(), SourceError>> + Send
    where
        Self: Sized;
}

/// Resolves once `cancel` reads `true` (never if the sender is gone).
pub(crate) async fn cancelled(cancel: &mut Cancel) {
    loop {
        if *cancel.borrow_and_update() {
            return;
        }
        if cancel.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}
