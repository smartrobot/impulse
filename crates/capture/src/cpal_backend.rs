//! cpal capture (macOS: CoreAudio; Linux: ALSA, which also reaches PipeWire
//! and PulseAudio through their ALSA plugins).
//!
//! cpal gives no device frame counter, so lost input is found two ways:
//! cpal's own overrun reports (`ErrorKind::Xrun`), and [`GapCheck`] on the
//! capture timestamp of every callback. Either marks the next block as a
//! discontinuity, which fails the recording.
//!
//! The stream runs at exactly the requested rate or not at all: no
//! resampling. On Linux, an ALSA `hw:` device is direct hardware access (the
//! equivalent of WASAPI exclusive mode); `exclusive` prefers one and
//! [`StreamInfo::exclusive`] says whether one was opened.

use super::gap::GapCheck;
use super::{Backend, Block, CaptureConfig, CaptureError, StreamInfo};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, StreamInstant};
use std::sync::mpsc;
use std::time::Duration;

fn err(context: &str, e: impl std::fmt::Display) -> CaptureError {
    CaptureError::Backend(format!("{context}: {e}"))
}

enum Msg {
    Data { samples: Vec<f32>, capture: Duration },
    Xrun,
    Error(String),
}

fn device_id(d: &cpal::Device) -> String {
    d.id().map(|id| id.id().to_string()).unwrap_or_default()
}

/// Direct hardware access: an ALSA `hw:` device.
fn is_direct(id: &str) -> bool {
    id.starts_with("hw:")
}

/// (name, id) of every input device of the default host.
pub fn list_devices() -> Result<Vec<(String, String)>, CaptureError> {
    let host = cpal::default_host();
    let devices = host.input_devices().map_err(|e| err("device list", e))?;
    Ok(devices.map(|d| (d.to_string(), device_id(&d))).collect())
}

/// Preference among sample formats: lossless to f32 first.
fn format_rank(f: SampleFormat) -> Option<u8> {
    match f {
        SampleFormat::F32 => Some(0),
        SampleFormat::I32 => Some(1),
        SampleFormat::I24 => Some(2),
        SampleFormat::I16 => Some(3),
        _ => None,
    }
}

pub struct CpalBackend {
    _stream: cpal::Stream,
    rx: mpsc::Receiver<Msg>,
    info: StreamInfo,
    gaps: GapCheck,
    pending_discontinuity: bool,
}

impl CpalBackend {
    pub fn open(config: &CaptureConfig) -> Result<Self, CaptureError> {
        let host = cpal::default_host();
        let wanted = config.device.to_lowercase();
        let all: Vec<cpal::Device> = host.input_devices().map_err(|e| err("device list", e))?.collect();
        // An exact id (as list_devices gives it) wins over substring matches.
        let exact: Vec<cpal::Device> = all.iter().filter(|d| device_id(d).to_lowercase() == wanted).cloned().collect();
        let matching: Vec<cpal::Device> = if exact.is_empty() {
            all.into_iter()
                .filter(|d| d.to_string().to_lowercase().contains(&wanted) || device_id(d).to_lowercase().contains(&wanted))
                .collect()
        } else {
            exact
        };
        if matching.is_empty() {
            let names: Vec<String> = list_devices()?.into_iter().map(|(n, id)| format!("{n} [{id}]")).collect();
            return Err(CaptureError::Backend(format!(
                "no input device matches {:?}; available: {}",
                config.device,
                names.join(", ")
            )));
        }
        let device = if config.exclusive {
            matching.iter().find(|d| is_direct(&device_id(d))).unwrap_or(&matching[0])
        } else {
            matching.iter().find(|d| !is_direct(&device_id(d))).unwrap_or(&matching[0])
        };
        let name = device.to_string();
        let channel = config.channel.max(1);
        let supported = device
            .supported_input_configs()
            .map_err(|e| err(&name, e))?
            .filter(|c| c.channels() >= channel && (c.min_sample_rate()..=c.max_sample_rate()).contains(&config.rate))
            .filter_map(|c| format_rank(c.sample_format()).map(|r| (r, c.channels(), c)))
            .min_by_key(|(r, ch, _)| (*r, *ch))
            .map(|(_, _, c)| c.with_sample_rate(config.rate))
            .ok_or_else(|| {
                CaptureError::Backend(format!(
                    "{name} has no input format at {} Hz with channel {channel} (no resampling is done)",
                    config.rate
                ))
            })?;
        let stream_config: cpal::StreamConfig = supported.config();
        let format = supported.sample_format();
        let (tx, rx) = mpsc::channel();
        let stream = match format {
            SampleFormat::F32 => build::<f32>(device, &stream_config, channel, tx),
            SampleFormat::I32 => build::<i32>(device, &stream_config, channel, tx),
            SampleFormat::I24 => build::<cpal::I24>(device, &stream_config, channel, tx),
            SampleFormat::I16 => build::<i16>(device, &stream_config, channel, tx),
            other => return Err(CaptureError::Backend(format!("{name}: unsupported sample format {other}"))),
        }
        .map_err(|e| err(&name, e))?;
        stream.play().map_err(|e| err(&name, e))?;
        let info = StreamInfo {
            device: name,
            rate: config.rate,
            device_channels: stream_config.channels,
            channel,
            sample_format: format.to_string(),
            exclusive: is_direct(&device_id(device)),
        };
        Ok(Self { _stream: stream, rx, gaps: GapCheck::new(config.rate), info, pending_discontinuity: false })
    }
}

fn build<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    channel: u16,
    tx: mpsc::Sender<Msg>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let stride = config.channels as usize;
    let index = channel as usize - 1;
    let mut first: Option<StreamInstant> = None;
    let data_tx = tx.clone();
    device.build_input_stream::<T, _, _>(
        *config,
        move |data: &[T], info: &cpal::InputCallbackInfo| {
            let capture = info.timestamp().capture;
            let start = *first.get_or_insert(capture);
            let since = capture.checked_duration_since(start).unwrap_or_default();
            let samples: Vec<f32> = data.chunks_exact(stride).map(|frame| <f32 as FromSample<T>>::from_sample_(frame[index])).collect();
            let _ = data_tx.send(Msg::Data { samples, capture: since });
        },
        move |e: cpal::Error| {
            let _ = tx.send(if e.kind() == cpal::ErrorKind::Xrun { Msg::Xrun } else { Msg::Error(e.to_string()) });
        },
        None,
    )
}

impl Backend for CpalBackend {
    fn describe(&self) -> StreamInfo {
        self.info.clone()
    }

    fn next_block(&mut self, timeout: Duration) -> Result<Option<Block>, CaptureError> {
        loop {
            match self.rx.recv_timeout(timeout) {
                Ok(Msg::Data { samples, capture }) => {
                    let gap = self.gaps.push(capture.as_secs_f64(), samples.len()).is_some();
                    let discontinuity = std::mem::take(&mut self.pending_discontinuity) || gap;
                    return Ok(Some(Block {
                        samples,
                        device_index: None,
                        device_timestamp_100ns: Some((capture.as_nanos() / 100) as u64),
                        discontinuity,
                    }));
                }
                Ok(Msg::Xrun) => self.pending_discontinuity = true,
                Ok(Msg::Error(e)) => return Err(CaptureError::Backend(e)),
                Err(mpsc::RecvTimeoutError::Timeout) => return Ok(None),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(CaptureError::Backend("audio stream closed".into()));
                }
            }
        }
    }
}
