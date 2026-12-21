//! WASAPI capture (Windows). Exclusive mode by default, like audyssy's
//! PortAudio `WasapiSettings(exclusive=True)`: no Windows mixer, no sample-rate
//! conversion. Each packet's device frame index, timestamp and discontinuity
//! flag are passed to the recorder for integrity checks.

use super::{Backend, Block, CaptureConfig, CaptureError, StreamInfo};
use std::collections::VecDeque;
use std::time::Duration;
use wasapi::{
    DeviceEnumerator, Direction, Handle, SampleType, StreamMode, WaveFormat, calculate_period_100ns, initialize_mta,
};

fn err(context: &str, e: impl std::fmt::Display) -> CaptureError {
    CaptureError::Backend(format!("{context}: {e}"))
}

/// (friendly name, endpoint id) of every active capture device.
pub fn list_devices() -> Result<Vec<(String, String)>, CaptureError> {
    let _ = initialize_mta();
    let enumerator = DeviceEnumerator::new().map_err(|e| err("device enumerator", e))?;
    let collection = enumerator.get_device_collection(Direction::Capture).map_err(|e| err("device list", e))?;
    let mut out = Vec::new();
    for device in &collection {
        let device = device.map_err(|e| err("device", e))?;
        let name = device.get_friendlyname().unwrap_or_default();
        let id = device.get_id().unwrap_or_default();
        out.push((name, id));
    }
    Ok(out)
}

#[derive(Clone, Copy, Debug)]
enum Format {
    F32,
    I32,
    I24Packed,
    I16,
}

impl Format {
    fn bytes(self) -> usize {
        match self {
            Format::F32 | Format::I32 => 4,
            Format::I24Packed => 3,
            Format::I16 => 2,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Format::F32 => "f32",
            Format::I32 => "i32 (24 valid bits or more)",
            Format::I24Packed => "i24 packed",
            Format::I16 => "i16",
        }
    }

    fn decode(self, b: &[u8]) -> f32 {
        match self {
            Format::F32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            Format::I32 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2147483648.0,
            Format::I24Packed => (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8388608.0,
            Format::I16 => i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0,
        }
    }
}

pub struct WasapiBackend {
    // Field order matters for drop: stop the stream before releasing clients.
    capture: wasapi::AudioCaptureClient,
    client: wasapi::AudioClient,
    event: Handle,
    format: Format,
    device_channels: usize,
    channel: usize,
    info: StreamInfo,
    bytes: VecDeque<u8>,
}

impl Drop for WasapiBackend {
    fn drop(&mut self) {
        let _ = self.client.stop_stream();
    }
}

impl WasapiBackend {
    pub fn open(config: &CaptureConfig) -> Result<Self, CaptureError> {
        let _ = initialize_mta();
        let enumerator = DeviceEnumerator::new().map_err(|e| err("device enumerator", e))?;
        let collection = enumerator.get_device_collection(Direction::Capture).map_err(|e| err("device list", e))?;
        let wanted = config.device.to_lowercase();
        let mut matches = Vec::new();
        for device in &collection {
            let device = device.map_err(|e| err("device", e))?;
            let name = device.get_friendlyname().unwrap_or_default();
            let id = device.get_id().unwrap_or_default();
            if name.to_lowercase().contains(&wanted) || id.to_lowercase() == wanted {
                matches.push((name, device));
            }
        }
        let (name, device) = match matches.len() {
            0 => return Err(CaptureError::NoDevice(config.device.clone())),
            1 => matches.pop().unwrap(),
            _ => {
                let names: Vec<_> = matches.iter().map(|(n, _)| n.clone()).collect();
                return Err(CaptureError::NoDevice(format!("{:?} matches several devices: {names:?}", config.device)));
            }
        };
        let mut client = device.get_iaudioclient().map_err(|e| err("audio client", e))?;
        let channel = config.channel as usize;
        if channel == 0 {
            return Err(CaptureError::Backend("channel is 1-based".into()));
        }
        let rate = config.rate as usize;

        // Pick a format the device accepts, preferring float, then the
        // widest integer. Mono or stereo containers (the UMIK-1 reports 2).
        let candidates = [
            (32, 32, SampleType::Float, Format::F32),
            (32, 24, SampleType::Int, Format::I32),
            (32, 32, SampleType::Int, Format::I32),
            (24, 24, SampleType::Int, Format::I24Packed),
            (16, 16, SampleType::Int, Format::I16),
        ];
        let mut chosen = None;
        'outer: for channels in [channel.max(1), 2, 1] {
            if channel > channels {
                continue;
            }
            for (store, valid, st, f) in candidates {
                let want = WaveFormat::new(store, valid, st, rate, channels, None);
                let ok = if config.exclusive {
                    client.is_supported_exclusive_with_quirks(&want).ok()
                } else {
                    client.is_supported(&want, wasapi::ShareMode::Shared).ok().map(|alt| alt.unwrap_or(want.clone()))
                };
                if let Some(fmt) = ok {
                    if fmt.get_samplespersec() as usize == rate && fmt.get_nchannels() as usize == channels {
                        chosen = Some((fmt, f, channels));
                        break 'outer;
                    }
                }
            }
        }
        let (fmt, format, device_channels) = chosen.ok_or_else(|| {
            CaptureError::Backend(format!(
                "{name}: no {} format at {rate} Hz (float or 16-32 bit integer); try exclusive={}",
                if config.exclusive { "exclusive" } else { "shared" },
                !config.exclusive
            ))
        })?;

        let (_default, min_period) = client.get_device_period().map_err(|e| err("device period", e))?;
        let mode = if config.exclusive {
            let period = client
                .calculate_aligned_period_near(min_period.max(100_000), Some(128), &fmt)
                .map_err(|e| err("period", e))?;
            StreamMode::EventsExclusive { period_hns: period }
        } else {
            StreamMode::EventsShared { autoconvert: false, buffer_duration_hns: 200_000 }
        };
        if let Err(e) = client.initialize_client(&fmt, Direction::Capture, mode, None) {
            // AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED: retry with the aligned size (documented recovery).
            let aligned = matches!(&e, wasapi::WasapiError::Windows(w) if w.code().0 as u32 == 0x8889_0019);
            if !(aligned && config.exclusive) {
                return Err(err(&format!("{name}: initialize ({})", if config.exclusive { "exclusive" } else { "shared" }), e));
            }
            let frames = client.get_buffer_size().map_err(|e| err("aligned buffer size", e))?;
            let period = calculate_period_100ns(frames as i64, rate as i64);
            client = device.get_iaudioclient().map_err(|e| err("audio client", e))?;
            client
                .initialize_client(&fmt, Direction::Capture, StreamMode::EventsExclusive { period_hns: period }, None)
                .map_err(|e| err(&format!("{name}: initialize (aligned retry)"), e))?;
        }
        let event = client.set_get_eventhandle().map_err(|e| err("event handle", e))?;
        let capture = client.get_audiocaptureclient().map_err(|e| err("capture client", e))?;
        client.start_stream().map_err(|e| err("start stream", e))?;
        let info = StreamInfo {
            device: name,
            rate: config.rate,
            device_channels: device_channels as u16,
            channel: config.channel,
            sample_format: format.name().into(),
            exclusive: config.exclusive,
        };
        Ok(Self { capture, client, event, format, device_channels, channel, info, bytes: VecDeque::new() })
    }
}

impl Backend for WasapiBackend {
    fn describe(&self) -> StreamInfo {
        self.info.clone()
    }

    fn next_block(&mut self, timeout: Duration) -> Result<Option<Block>, CaptureError> {
        if self.event.wait_for_event(timeout.as_millis() as u32).is_err() {
            return Ok(None);
        }
        // One packet per call; the event may cover several, so drain them all
        // into one block only if they are contiguous (checked by the index).
        let frame_bytes = self.format.bytes() * self.device_channels;
        let mut first: Option<wasapi::BufferInfo> = None;
        let mut next_index = 0u64;
        let mut discontinuity = false;
        let mut jumped = false;
        loop {
            let before = self.bytes.len();
            let info = self.capture.read_from_device_to_deque(&mut self.bytes).map_err(|e| err("read", e))?;
            let frames = (self.bytes.len() - before) / frame_bytes;
            if frames == 0 {
                break;
            }
            // timestamp_error only marks the timestamp as unreliable; the audio is intact.
            discontinuity |= info.flags.data_discontinuity;
            match &first {
                None => {
                    next_index = info.index + frames as u64;
                    first = Some(info);
                }
                Some(_) => {
                    if info.index != next_index {
                        discontinuity = true;
                        jumped = true;
                    }
                    next_index = info.index + frames as u64;
                }
            }
        }
        let Some(first) = first else { return Ok(None) };
        let raw: Vec<u8> = self.bytes.drain(..).collect();
        let offset = (self.channel - 1) * self.format.bytes();
        let samples = raw
            .chunks_exact(frame_bytes)
            .map(|frame| self.format.decode(&frame[offset..offset + self.format.bytes()]))
            .collect();
        Ok(Some(Block {
            samples,
            // A jump between this block's own packets is a loss: withhold the
            // index so the recorder fails on the flag.
            device_index: (!jumped).then_some(first.index),
            device_timestamp_100ns: Some(first.timestamp),
            discontinuity,
        }))
    }
}
