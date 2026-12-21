//! Continuous USB-microphone recording with sample-integrity checks.
//!
//! Backends: WASAPI on Windows ([`wasapi_backend`]); cpal elsewhere
//! (CoreAudio on macOS, ALSA on Linux: [`cpal_backend`]); a synthetic one for
//! tests ([`synthetic`]).
//!
//! A backend thread delivers blocks of mono `f32` samples; the recorder
//! appends them and fails loudly on anything that would make the timeline
//! untrustworthy: a gap in the device frame index, a discontinuity reported
//! by the backend (WASAPI's flag; cpal overruns and capture-time gaps),
//! non-finite samples, clipping, or a stalled stream. Every block's
//! frame range, device index and timestamp is kept for the session log.

#[cfg(windows)]
pub mod wasapi_backend;
#[cfg(not(windows))]
pub mod cpal_backend;
#[cfg_attr(windows, allow(dead_code))] // used by the cpal backend; tested everywhere
mod gap;

use serde::Serialize;
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq)]
pub enum CaptureError {
    #[error("no matching input device: {0}")]
    NoDevice(String),
    #[error("audio backend: {0}")]
    Backend(String),
    #[error("microphone opened but delivered no samples within {0:?}")]
    NoSamples(Duration),
    #[error("capture failed: {0}")]
    Failed(String),
    #[error("capture is not available on this platform ({0})")]
    Unsupported(String),
}

/// What to record.
#[derive(Debug, Clone)]
pub struct CaptureConfig {
    /// Case-insensitive substring of the device name (default "umik"), or a
    /// device id as [`list_devices`] gives it.
    pub device: String,
    /// Sample rate in Hz (the receiver's sweeps are 48 kHz).
    pub rate: u32,
    /// 1-based input channel.
    pub channel: u16,
    /// Direct device access: WASAPI exclusive mode on Windows, an ALSA `hw:`
    /// device on Linux when one matches; no effect on macOS. The rate is
    /// never converted on any platform.
    pub exclusive: bool,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self { device: "umik".into(), rate: 48000, channel: 1, exclusive: true }
    }
}

/// One block from a backend.
#[derive(Debug, Clone)]
pub struct Block {
    /// Mono samples of the selected channel.
    pub samples: Vec<f32>,
    /// Device frame position of the first sample, if the backend reports it.
    pub device_index: Option<u64>,
    /// Device timestamp of the first sample in 100 ns units, if reported.
    pub device_timestamp_100ns: Option<u64>,
    /// The backend reported a discontinuity before this block. With a device
    /// frame index the index decides whether samples were lost; without one
    /// the flag fails the recording.
    pub discontinuity: bool,
}

/// A source of blocks, driven on the recorder thread.
/// Not `Send`: a backend is built and used on the recorder thread only.
pub trait Backend {
    /// Describe the opened stream (device name, negotiated format).
    fn describe(&self) -> StreamInfo;
    /// Wait up to `timeout` for the next block; `Ok(None)` on timeout.
    fn next_block(&mut self, timeout: Duration) -> Result<Option<Block>, CaptureError>;
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct StreamInfo {
    pub device: String,
    pub rate: u32,
    pub device_channels: u16,
    pub channel: u16,
    pub sample_format: String,
    pub exclusive: bool,
}

/// Per-block record kept for the session log.
#[derive(Debug, Clone, Serialize)]
pub struct BlockRecord {
    pub first_frame: u64,
    pub frames: usize,
    pub device_index: Option<u64>,
    pub device_timestamp_100ns: Option<u64>,
    pub received_since_start_s: f64,
    pub peak: f32,
    /// The backend flagged a discontinuity before this block.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub discontinuity: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct CaptureSummary {
    pub stream: StreamInfo,
    pub frames: u64,
    pub peak_dbfs: f64,
    pub clipped_samples: u64,
    /// Blocks the backend flagged as discontinuous while the device frame
    /// index stayed continuous (no samples lost; WASAPI raises the flag on
    /// its own).
    pub flagged_discontinuities: u64,
    pub errors: Vec<String>,
    pub sample_integrity_ok: bool,
}

/// The finished recording.
#[derive(Debug, Clone)]
pub struct Recording {
    pub samples: Vec<f32>,
    pub blocks: Vec<BlockRecord>,
    pub summary: CaptureSummary,
}

impl Recording {
    /// Write the samples as mono IEEE float32 WAV (unnormalised).
    pub fn write_wav(&self, path: &std::path::Path) -> Result<(), CaptureError> {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: self.summary.stream.rate,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut w = hound::WavWriter::create(path, spec).map_err(|e| CaptureError::Failed(e.to_string()))?;
        for &s in &self.samples {
            w.write_sample(s).map_err(|e| CaptureError::Failed(e.to_string()))?;
        }
        w.finalize().map_err(|e| CaptureError::Failed(e.to_string()))
    }
}

/// Samples at or above this magnitude count as clipped (as audyssy).
pub const CLIP_LEVEL: f32 = 0.999;
/// A running stream that delivers nothing for this long has stalled.
pub const STALL: Duration = Duration::from_secs(2);

#[derive(Default)]
struct State {
    samples: Vec<f32>,
    blocks: Vec<BlockRecord>,
    peak: f32,
    clipped: u64,
    errors: Vec<String>,
    next_device_index: Option<u64>,
    flagged: u64,
}

impl State {
    fn fail(&mut self, reason: impl Into<String>) {
        let reason = reason.into();
        if !self.errors.contains(&reason) {
            self.errors.push(reason);
        }
    }

    fn accept(&mut self, block: Block, started: Instant) {
        let first_frame = self.samples.len() as u64;
        if block.discontinuity && first_frame > 0 {
            if block.device_index.is_some() {
                // The index check below catches a real loss.
                self.flagged += 1;
            } else {
                self.fail("device reported a data discontinuity; samples were lost");
            }
        }
        if let (Some(expected), Some(got)) = (self.next_device_index, block.device_index) {
            if got != expected {
                self.fail(format!("device frame index jumped from {expected} to {got}; samples were lost"));
            }
        }
        if let Some(i) = block.device_index {
            self.next_device_index = Some(i + block.samples.len() as u64);
        }
        if block.samples.iter().any(|s| !s.is_finite()) {
            self.fail("non-finite input samples");
        }
        let peak = block.samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        let clipped = block.samples.iter().filter(|s| s.abs() >= CLIP_LEVEL).count() as u64;
        if clipped > 0 {
            self.fail("microphone input clipped");
        }
        self.peak = self.peak.max(peak);
        self.clipped += clipped;
        self.blocks.push(BlockRecord {
            first_frame,
            frames: block.samples.len(),
            device_index: block.device_index,
            device_timestamp_100ns: block.device_timestamp_100ns,
            received_since_start_s: started.elapsed().as_secs_f64(),
            peak,
            discontinuity: block.discontinuity,
        });
        self.samples.extend_from_slice(&block.samples);
    }
}

/// A running recording. Dropping it stops the stream.
pub struct Recorder {
    state: Arc<Mutex<State>>,
    stream: StreamInfo,
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Recorder {
    /// Open the configured device and start recording. Returns only once
    /// samples are flowing (or fails), so a sweep is never started while the
    /// microphone is silent.
    pub fn start(config: &CaptureConfig) -> Result<Self, CaptureError> {
        let config = config.clone();
        Self::start_with(move || open_backend(&config))
    }

    /// Start with a backend built on the recorder thread (COM objects such
    /// as WASAPI clients must stay on the thread that created them).
    pub fn start_with<F>(make: F) -> Result<Self, CaptureError>
    where
        F: FnOnce() -> Result<Box<dyn Backend>, CaptureError> + Send + 'static,
    {
        let state = Arc::new(Mutex::new(State::default()));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (ready_tx, ready_rx) = mpsc::channel::<Result<StreamInfo, CaptureError>>();
        let (st, sp) = (state.clone(), stop.clone());
        let thread = std::thread::Builder::new()
            .name("avrcal-capture".into())
            .spawn(move || run(make, st, sp, ready_tx))
            .map_err(|e| CaptureError::Backend(e.to_string()))?;
        let stream = match ready_rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(info)) => info,
            Ok(Err(e)) => {
                let _ = thread.join();
                return Err(e);
            }
            Err(_) => return Err(CaptureError::Backend("audio backend did not open within 10 s".into())),
        };
        let rec = Recorder { state, stream, stop, thread: Some(thread) };
        let wait = Duration::from_secs(5);
        let t0 = Instant::now();
        while rec.frames() == 0 {
            rec.check()?;
            if t0.elapsed() > wait {
                return Err(CaptureError::NoSamples(wait));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        rec.check()?;
        Ok(rec)
    }

    pub fn stream(&self) -> &StreamInfo {
        &self.stream
    }

    /// Frames recorded so far (the capture clock for event snapshots).
    pub fn frames(&self) -> u64 {
        self.state.lock().unwrap().samples.len() as u64
    }

    pub fn peak_dbfs(&self) -> f64 {
        20.0 * (self.state.lock().unwrap().peak.max(1e-12) as f64).log10()
    }

    /// Fail if the recording has become untrustworthy or stopped.
    pub fn check(&self) -> Result<(), CaptureError> {
        let s = self.state.lock().unwrap();
        if !s.errors.is_empty() {
            return Err(CaptureError::Failed(s.errors.join("; ")));
        }
        if self.thread.as_ref().is_some_and(|t| t.is_finished()) {
            return Err(CaptureError::Failed("capture thread stopped unexpectedly".into()));
        }
        Ok(())
    }

    /// Stop and return everything recorded. Integrity errors are reported in
    /// the summary (and `sample_integrity_ok`), not as an `Err`, so a failed
    /// capture is still saved for inspection.
    pub fn stop(mut self) -> Recording {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        let s = std::mem::take(&mut *self.state.lock().unwrap());
        let summary = CaptureSummary {
            stream: self.stream.clone(),
            frames: s.samples.len() as u64,
            peak_dbfs: 20.0 * (s.peak.max(1e-12) as f64).log10(),
            clipped_samples: s.clipped,
            flagged_discontinuities: s.flagged,
            sample_integrity_ok: s.errors.is_empty() && !s.samples.is_empty(),
            errors: s.errors,
        };
        Recording { samples: s.samples, blocks: s.blocks, summary }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn run<F>(
    make: F,
    state: Arc<Mutex<State>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    ready: mpsc::Sender<Result<StreamInfo, CaptureError>>,
) where
    F: FnOnce() -> Result<Box<dyn Backend>, CaptureError>,
{
    let mut backend = match make() {
        Ok(b) => b,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    let _ = ready.send(Ok(backend.describe()));
    let started = Instant::now();
    let mut last = Instant::now();
    while !stop.load(std::sync::atomic::Ordering::SeqCst) {
        match backend.next_block(Duration::from_millis(200)) {
            Ok(Some(block)) => {
                last = Instant::now();
                state.lock().unwrap().accept(block, started);
            }
            Ok(None) => {
                if last.elapsed() > STALL {
                    state.lock().unwrap().fail(format!("microphone stream stalled (no samples for {STALL:?})"));
                    return;
                }
            }
            Err(e) => {
                state.lock().unwrap().fail(e.to_string());
                return;
            }
        }
    }
}

/// Open the platform backend for `config`.
pub fn open_backend(config: &CaptureConfig) -> Result<Box<dyn Backend>, CaptureError> {
    #[cfg(windows)]
    {
        Ok(Box::new(wasapi_backend::WasapiBackend::open(config)?))
    }
    #[cfg(not(windows))]
    {
        Ok(Box::new(cpal_backend::CpalBackend::open(config)?))
    }
}

/// Input devices visible to the platform backend: (name, id).
pub fn list_devices() -> Result<Vec<(String, String)>, CaptureError> {
    #[cfg(windows)]
    {
        wasapi_backend::list_devices()
    }
    #[cfg(not(windows))]
    {
        cpal_backend::list_devices()
    }
}

/// A synthetic backend for tests and dry runs: a quiet tone delivered in
/// real time, with optional injected faults.
pub mod synthetic {
    use super::*;

    #[derive(Debug, Clone, Default)]
    pub struct Faults {
        /// Skip this many device frames after the given block number.
        pub gap_after_block: Option<(usize, u64)>,
        /// Emit a clipped sample in this block.
        pub clip_in_block: Option<usize>,
        /// Stop delivering after this many blocks.
        pub stall_after_block: Option<usize>,
        /// Flag a discontinuity on this block (frames still contiguous).
        pub discontinuity_in_block: Option<usize>,
        /// Report no device frame index.
        pub no_device_index: bool,
    }

    pub struct Synthetic {
        rate: u32,
        block: usize,
        n: usize,
        index: u64,
        next_due: Instant,
        faults: Faults,
    }

    impl Synthetic {
        pub fn new(rate: u32, block: usize, faults: Faults) -> Self {
            Self { rate, block, n: 0, index: 0, next_due: Instant::now(), faults }
        }
    }

    impl Backend for Synthetic {
        fn describe(&self) -> StreamInfo {
            StreamInfo {
                device: "synthetic".into(),
                rate: self.rate,
                device_channels: 1,
                channel: 1,
                sample_format: "f32".into(),
                exclusive: false,
            }
        }

        fn next_block(&mut self, timeout: Duration) -> Result<Option<Block>, CaptureError> {
            if self.faults.stall_after_block.is_some_and(|k| self.n >= k) {
                std::thread::sleep(timeout);
                return Ok(None);
            }
            let now = Instant::now();
            if now < self.next_due {
                let wait = (self.next_due - now).min(timeout);
                std::thread::sleep(wait);
                if Instant::now() < self.next_due {
                    return Ok(None);
                }
            }
            self.next_due += Duration::from_secs_f64(self.block as f64 / self.rate as f64);
            let mut samples: Vec<f32> = (0..self.block)
                .map(|i| {
                    let t = (self.index + i as u64) as f64 / self.rate as f64;
                    (0.01 * (2.0 * std::f64::consts::PI * 1000.0 * t).sin()) as f32
                })
                .collect();
            if self.faults.clip_in_block == Some(self.n) {
                samples[0] = 1.0;
            }
            let block = Block {
                samples,
                device_index: (!self.faults.no_device_index).then_some(self.index),
                device_timestamp_100ns: None,
                discontinuity: self.faults.discontinuity_in_block == Some(self.n),
            };
            self.index += self.block as u64;
            if let Some((k, skip)) = self.faults.gap_after_block {
                if self.n == k {
                    self.index += skip;
                }
            }
            self.n += 1;
            Ok(Some(block))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::synthetic::{Faults, Synthetic};
    use super::*;

    fn start(faults: Faults) -> Recorder {
        Recorder::start_with(move || Ok(Box::new(Synthetic::new(48000, 480, faults)) as Box<dyn Backend>)).unwrap()
    }

    #[test]
    fn a_flagged_discontinuity_with_a_continuous_device_index_loses_nothing() {
        // WASAPI raises the flag without losing frames; the device frame index is the authority.
        let r = start(Faults { discontinuity_in_block: Some(5), ..Faults::default() });
        std::thread::sleep(Duration::from_millis(200));
        let rec = r.stop();
        assert!(rec.summary.sample_integrity_ok, "{:?}", rec.summary.errors);
        assert_eq!(rec.summary.flagged_discontinuities, 1);
        assert_eq!(rec.blocks.iter().filter(|b| b.discontinuity).count(), 1);
    }

    #[test]
    fn a_flagged_discontinuity_without_a_device_index_fails() {
        let r = start(Faults { discontinuity_in_block: Some(5), no_device_index: true, ..Faults::default() });
        std::thread::sleep(Duration::from_millis(200));
        let rec = r.stop();
        assert!(!rec.summary.sample_integrity_ok);
        assert!(rec.summary.errors.iter().any(|e| e.contains("discontinuity")), "{:?}", rec.summary.errors);
    }

    #[test]
    fn clean_recording_is_contiguous() {
        let r = start(Faults::default());
        std::thread::sleep(Duration::from_millis(200));
        r.check().unwrap();
        let rec = r.stop();
        assert!(rec.summary.sample_integrity_ok, "{:?}", rec.summary.errors);
        assert!(rec.samples.len() >= 4800);
        assert_eq!(rec.blocks.iter().map(|b| b.frames as u64).sum::<u64>(), rec.summary.frames);
        for w in rec.blocks.windows(2) {
            assert_eq!(w[1].first_frame, w[0].first_frame + w[0].frames as u64);
        }
    }

    #[test]
    fn gap_in_device_index_fails() {
        let r = start(Faults { gap_after_block: Some((3, 100)), ..Faults::default() });
        std::thread::sleep(Duration::from_millis(150));
        assert!(r.check().unwrap_err().to_string().contains("jumped"));
        assert!(!r.stop().summary.sample_integrity_ok);
    }

    #[test]
    fn clipping_fails() {
        let r = start(Faults { clip_in_block: Some(2), ..Faults::default() });
        std::thread::sleep(Duration::from_millis(100));
        assert!(r.check().unwrap_err().to_string().contains("clipped"));
    }

    #[test]
    fn stall_fails() {
        let r = start(Faults { stall_after_block: Some(3), ..Faults::default() });
        std::thread::sleep(STALL + Duration::from_millis(600));
        assert!(r.check().is_err());
    }

    #[test]
    fn open_failure_is_reported() {
        let r = Recorder::start_with(|| Err(CaptureError::NoDevice("umik".into())));
        assert!(matches!(r, Err(CaptureError::NoDevice(_))));
    }

    #[test]
    fn wav_roundtrip() {
        let r = start(Faults::default());
        std::thread::sleep(Duration::from_millis(50));
        let rec = r.stop();
        let path = std::env::temp_dir().join(format!("avrcal-capture-test-{}.wav", std::process::id()));
        rec.write_wav(&path).unwrap();
        let mut rd = hound::WavReader::open(&path).unwrap();
        let back: Vec<f32> = rd.samples::<f32>().map(|s| s.unwrap()).collect();
        assert_eq!(back, rec.samples);
        let _ = std::fs::remove_file(path);
    }
}
