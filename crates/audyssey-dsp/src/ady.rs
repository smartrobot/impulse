//! `.ady` calibration files: the parts the DSP takes as input.
//!
//! An `.ady` file is the JSON calibration file: file-level settings and, per
//! channel, its id, flags, roll-off, custom target points, speaker settings and
//! measured impulse responses. [`AdyBuilder`] builds one in code.

use crate::Error;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

/// One custom target-curve knot: frequency in Hz and gain in dB.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CurvePoint {
    pub freq: f32,
    pub gain: f32,
}

/// One entry of `detectedChannels`.
#[derive(Clone, Debug, PartialEq)]
pub struct AdyChannel {
    /// `commandId`, e.g. `FL`, `C`, `SW1`.
    pub command_id: String,
    /// `isSkipMeasurement`, if present.
    pub skip_measurement: Option<bool>,
    /// `midrangeCompensation`, if present.
    pub midrange_compensation: Option<bool>,
    /// `frequencyRangeRolloff` in Hz, if present.
    pub rolloff: Option<f64>,
    /// `customTargetCurvePoints`, parsed.
    pub custom_target_points: Vec<CurvePoint>,
    /// `responseData` keyed by position number, ordered by position.
    pub responses: BTreeMap<u32, Vec<f32>>,
    /// `customLevel`: channel level in dB.
    pub custom_level_db: Option<f32>,
    /// `customDistance`: speaker distance in metres.
    pub custom_distance_m: Option<f32>,
    /// `customCrossover`: crossover frequency in Hz.
    pub custom_crossover_hz: Option<u32>,
    /// `customSpeakerType`, e.g. `S` (small) or `L` (large).
    pub custom_speaker_type: Option<String>,
    /// `channelReport.enSpeakerConnect`.
    pub speaker_connect: Option<i64>,
}

impl AdyChannel {
    /// Whether this channel is a subwoofer (`SW1` is the only one supported).
    pub fn is_subwoofer(&self) -> bool {
        self.command_id.starts_with("SW")
    }

    /// Responses in position order.
    pub fn responses_in_order(&self) -> Vec<Vec<f32>> {
        self.responses.values().cloned().collect()
    }
}

/// A parsed `.ady` file.
#[derive(Clone, Debug, PartialEq)]
pub struct AdyFile {
    pub multeq_type: Option<i64>,
    pub target_curve_type: Option<i64>,
    pub target_model_name: Option<String>,
    pub interface_version: Option<String>,
    pub amp_assign_info: Option<String>,
    pub subwoofer_num: Option<i64>,
    pub dynamic_eq: Option<bool>,
    pub dynamic_volume: Option<bool>,
    pub lfc: Option<bool>,
    pub channels: Vec<AdyChannel>,
}

/// Supported channels, in app channel order.
pub const CHANNEL_ORDER: [&str; 6] = ["FL", "C", "FR", "SLA", "SRA", "SW1"];

fn invalid(message: impl Into<String>) -> Error {
    Error::Ady(message.into())
}

/// Decimal text to float32 in one correctly rounded step, ties to even.
/// Rust's `f32::from_str` rounds the exact decimal value directly to binary32
/// with ties to even: overflow gives infinity, underflow a signed zero.
/// `inf`/`nan` spellings and anything else outside plain decimal notation are
/// rejected.
pub fn parse_decimal_f32(text: &str) -> Result<f32, Error> {
    let trimmed = text.trim();
    let decimal_notation = trimmed.bytes().any(|b| b.is_ascii_digit())
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.' | b'e' | b'E'));
    match trimmed.parse::<f32>() {
        Ok(v) if decimal_notation => Ok(v),
        _ => Err(invalid(format!(
            "expected a finite decimal float string: {text:?}"
        ))),
    }
}

/// A response sample: decimal string (or JSON number) -> f64 -> f32.
fn parse_sample(value: &Value) -> Result<f32, Error> {
    let wide = match value {
        Value::String(s) => s
            .trim()
            .parse::<f64>()
            .map_err(|_| invalid(format!("invalid response sample {s:?}")))?,
        Value::Number(n) => n
            .as_f64()
            .ok_or_else(|| invalid("invalid response sample"))?,
        _ => return Err(invalid("response samples must be strings or numbers")),
    };
    Ok(wide as f32)
}

/// `{freq, gain}` as matched by `\{([^,]+),\s*([^}]+)\}`.
fn parse_point(text: &str) -> Result<CurvePoint, Error> {
    let bad = || invalid(format!("invalid custom target point: {text:?}"));
    let inner = text
        .strip_prefix('{')
        .and_then(|t| t.strip_suffix('}'))
        .ok_or_else(bad)?;
    let (freq, gain) = inner.split_once(',').ok_or_else(bad)?;
    let gain = gain.trim_start();
    if freq.is_empty() || gain.is_empty() || gain.contains('}') {
        return Err(bad());
    }
    Ok(CurvePoint {
        freq: parse_decimal_f32(freq)?,
        gain: parse_decimal_f32(gain)?,
    })
}

fn parse_channel(value: &Value) -> Result<AdyChannel, Error> {
    let obj = value
        .as_object()
        .ok_or_else(|| invalid("each channel must be an object"))?;
    let command_id = obj
        .get("commandId")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("channel without commandId"))?
        .to_string();
    let mut custom_target_points = Vec::new();
    match obj.get("customTargetCurvePoints") {
        None => {}
        Some(Value::Array(points)) => {
            for p in points {
                let s = p
                    .as_str()
                    .ok_or_else(|| invalid("custom target points must be strings"))?;
                custom_target_points.push(parse_point(s)?);
            }
        }
        Some(_) => return Err(invalid("customTargetCurvePoints must be a list")),
    }
    let mut responses = BTreeMap::new();
    if let Some(data) = obj.get("responseData") {
        let data = data
            .as_object()
            .ok_or_else(|| invalid("responseData must be an object"))?;
        for (key, samples) in data {
            let position: u32 = key
                .parse()
                .map_err(|_| invalid(format!("{command_id}: bad position {key:?}")))?;
            let samples = samples
                .as_array()
                .ok_or_else(|| invalid("response must be a list"))?;
            let parsed = samples
                .iter()
                .map(parse_sample)
                .collect::<Result<Vec<f32>, Error>>()?;
            responses.insert(position, parsed);
        }
    }
    Ok(AdyChannel {
        command_id,
        skip_measurement: obj.get("isSkipMeasurement").and_then(Value::as_bool),
        midrange_compensation: obj.get("midrangeCompensation").and_then(Value::as_bool),
        rolloff: obj.get("frequencyRangeRolloff").and_then(Value::as_f64),
        custom_target_points,
        responses,
        custom_level_db: obj.get("customLevel").and_then(Value::as_f64).map(|v| v as f32),
        custom_distance_m: obj.get("customDistance").and_then(Value::as_f64).map(|v| v as f32),
        custom_crossover_hz: obj
            .get("customCrossover")
            .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok())))
            .map(|v| {
                let n = v as u32;
                if n > 0 && n < 40 { n * 10 } else { n }
            }),
        custom_speaker_type: obj.get("customSpeakerType").and_then(Value::as_str).map(str::to_string),
        speaker_connect: obj.get("channelReport").and_then(|r| r.get("enSpeakerConnect")).and_then(Value::as_i64),
    })
}

impl AdyFile {
    /// Parse `.ady` JSON text.
    pub fn parse(text: &str) -> Result<AdyFile, Error> {
        let root: Value = serde_json::from_str(text).map_err(|e| invalid(format!("JSON: {e}")))?;
        let obj = root
            .as_object()
            .ok_or_else(|| invalid("ADY root must be an object"))?;
        let string = |k: &str| obj.get(k).and_then(Value::as_str).map(str::to_string);
        let channels = obj
            .get("detectedChannels")
            .and_then(Value::as_array)
            .ok_or_else(|| invalid("ADY contains no detectedChannels list"))?
            .iter()
            .map(parse_channel)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(AdyFile {
            multeq_type: obj.get("enMultEQType").and_then(Value::as_i64),
            target_curve_type: obj.get("enTargetCurveType").and_then(Value::as_i64),
            target_model_name: string("targetModelName"),
            interface_version: string("interfaceVersion"),
            amp_assign_info: string("ampAssignInfo"),
            subwoofer_num: obj.get("subwooferNum").and_then(Value::as_i64),
            dynamic_eq: obj.get("dynamicEq").and_then(Value::as_bool),
            dynamic_volume: obj.get("dynamicVolume").and_then(Value::as_bool),
            lfc: obj.get("lfc").and_then(Value::as_bool),
            channels,
        })
    }

    /// Read and parse a `.ady` file.
    pub fn read(path: impl AsRef<Path>) -> Result<AdyFile, Error> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path)
            .map_err(|e| invalid(format!("cannot read {}: {e}", path.display())))?;
        AdyFile::parse(&text)
    }

    /// `.ady` JSON text for this file; [`AdyFile::parse`] reads it back unchanged.
    pub fn to_json(&self) -> String {
        use serde_json::{Map, json};
        fn put<T: Into<Value>>(m: &mut Map<String, Value>, k: &str, v: Option<T>) {
            if let Some(v) = v {
                m.insert(k.into(), v.into());
            }
        }
        let channels: Vec<Value> = self
            .channels
            .iter()
            .map(|c| {
                let mut m = Map::new();
                m.insert("commandId".into(), json!(c.command_id));
                put(&mut m, "isSkipMeasurement", c.skip_measurement);
                put(&mut m, "midrangeCompensation", c.midrange_compensation);
                put(&mut m, "frequencyRangeRolloff", c.rolloff);
                let points: Vec<String> =
                    c.custom_target_points.iter().map(|p| format!("{{{}, {}}}", p.freq, p.gain)).collect();
                m.insert("customTargetCurvePoints".into(), json!(points));
                let responses: Map<String, Value> = c
                    .responses
                    .iter()
                    .map(|(k, v)| (k.to_string(), json!(v.iter().map(|s| (*s as f64).to_string()).collect::<Vec<_>>())))
                    .collect();
                m.insert("responseData".into(), Value::Object(responses));
                put(&mut m, "customLevel", c.custom_level_db.map(f64::from));
                put(&mut m, "customDistance", c.custom_distance_m.map(f64::from));
                put(&mut m, "customCrossover", c.custom_crossover_hz);
                put(&mut m, "customSpeakerType", c.custom_speaker_type.clone());
                if let Some(sc) = c.speaker_connect {
                    m.insert("channelReport".into(), json!({ "enSpeakerConnect": sc }));
                }
                Value::Object(m)
            })
            .collect();
        let mut m = Map::new();
        put(&mut m, "enMultEQType", self.multeq_type);
        put(&mut m, "enTargetCurveType", self.target_curve_type);
        put(&mut m, "targetModelName", self.target_model_name.clone());
        put(&mut m, "interfaceVersion", self.interface_version.clone());
        put(&mut m, "ampAssignInfo", self.amp_assign_info.clone());
        put(&mut m, "subwooferNum", self.subwoofer_num);
        put(&mut m, "dynamicEq", self.dynamic_eq);
        put(&mut m, "dynamicVolume", self.dynamic_volume);
        put(&mut m, "lfc", self.lfc);
        m.insert("detectedChannels".into(), Value::Array(channels));
        Value::Object(m).to_string()
    }

    /// The channel with this `commandId`.
    pub fn channel(&self, command_id: &str) -> Option<&AdyChannel> {
        self.channels.iter().find(|c| c.command_id == command_id)
    }
}

/// Builds an [`AdyFile`] in code.
#[derive(Clone, Debug)]
pub struct AdyBuilder {
    file: AdyFile,
}

/// Builds one channel of an [`AdyBuilder`]; [`ChannelBuilder::done`] returns to the file.
#[derive(Clone, Debug)]
pub struct ChannelBuilder {
    parent: AdyBuilder,
    channel: AdyChannel,
}

impl Default for AdyBuilder {
    fn default() -> Self {
        AdyBuilder::new()
    }
}

impl AdyBuilder {
    /// An XT32 file (`enMultEQType` 2, HFRO1 target) with no channels.
    pub fn new() -> Self {
        AdyBuilder {
            file: AdyFile {
                multeq_type: Some(2),
                target_curve_type: Some(1),
                target_model_name: Some("AVR".into()),
                interface_version: Some("00.08".into()),
                amp_assign_info: Some("Zone2".into()),
                subwoofer_num: Some(0),
                dynamic_eq: None,
                dynamic_volume: None,
                lfc: None,
                channels: Vec::new(),
            },
        }
    }

    pub fn dynamic_eq(mut self, v: bool) -> Self {
        self.file.dynamic_eq = Some(v);
        self
    }

    pub fn dynamic_volume(mut self, v: bool) -> Self {
        self.file.dynamic_volume = Some(v);
        self
    }

    pub fn lfc(mut self, v: bool) -> Self {
        self.file.lfc = Some(v);
        self
    }

    /// Start a channel with these impulse responses (positions 0, 1, ...).
    /// The channel is measured (`isSkipMeasurement` false); a satellite gets
    /// roll-off 20000 Hz, a subwoofer 250 Hz; midrange compensation is off.
    pub fn channel(self, command_id: &str, responses: Vec<Vec<f32>>) -> ChannelBuilder {
        let sub = command_id.starts_with("SW");
        ChannelBuilder {
            parent: self,
            channel: AdyChannel {
                command_id: command_id.into(),
                skip_measurement: Some(false),
                midrange_compensation: Some(false),
                rolloff: Some(if sub { 250.0 } else { 20000.0 }),
                custom_target_points: Vec::new(),
                responses: responses.into_iter().enumerate().map(|(i, r)| (i as u32, r)).collect(),
                custom_level_db: None,
                custom_distance_m: None,
                custom_crossover_hz: None,
                custom_speaker_type: None,
                speaker_connect: None,
            },
        }
    }

    pub fn build(self) -> AdyFile {
        let mut f = self.file;
        f.subwoofer_num = Some(f.channels.iter().filter(|c| c.is_subwoofer()).count() as i64);
        f
    }
}

impl ChannelBuilder {
    pub fn skip_measurement(mut self, v: bool) -> Self {
        self.channel.skip_measurement = Some(v);
        self
    }

    pub fn midrange_compensation(mut self, v: bool) -> Self {
        self.channel.midrange_compensation = Some(v);
        self
    }

    pub fn rolloff(mut self, hz: f64) -> Self {
        self.channel.rolloff = Some(hz);
        self
    }

    pub fn custom_target_points(mut self, points: Vec<CurvePoint>) -> Self {
        self.channel.custom_target_points = points;
        self
    }

    pub fn custom_level_db(mut self, v: f32) -> Self {
        self.channel.custom_level_db = Some(v);
        self
    }

    pub fn custom_distance_m(mut self, v: f32) -> Self {
        self.channel.custom_distance_m = Some(v);
        self
    }

    pub fn custom_crossover_hz(mut self, v: u32) -> Self {
        self.channel.custom_crossover_hz = Some(v);
        self
    }

    pub fn custom_speaker_type(mut self, v: &str) -> Self {
        self.channel.custom_speaker_type = Some(v.into());
        self
    }

    pub fn speaker_connect(mut self, v: i64) -> Self {
        self.channel.speaker_connect = Some(v);
        self
    }

    /// Finish the channel and return to the file.
    pub fn done(mut self) -> AdyBuilder {
        self.parent.file.channels.push(self.channel);
        self.parent
    }
}


#[cfg(test)]
mod builder_tests {
    use super::*;

    fn sample_file() -> AdyFile {
        AdyBuilder::new()
            .dynamic_eq(false)
            .channel("FL", vec![vec![1.0, 0.5], vec![0.25, 0.0]])
            .rolloff(20000.0)
            .midrange_compensation(false)
            .custom_level_db(-6.5)
            .custom_distance_m(4.11)
            .custom_crossover_hz(60)
            .custom_speaker_type("S")
            .done()
            .channel("SW1", vec![vec![1.0, 0.0]])
            .speaker_connect(3)
            .custom_level_db(3.0)
            .custom_distance_m(6.32)
            .done()
            .build()
    }

    #[test]
    fn builder_round_trips_through_json() {
        let f = sample_file();
        assert_eq!(AdyFile::parse(&f.to_json()).unwrap(), f);
    }

    #[test]
    fn custom_fields_parse() {
        let f = AdyFile::parse(
            r#"{"detectedChannels":[{"commandId":"FL","customLevel":-6.5,"customDistance":4.11,"customCrossover":60,"customSpeakerType":"S","channelReport":{"enSpeakerConnect":1}}],"dynamicEq":true}"#,
        )
        .unwrap();
        let c = &f.channels[0];
        assert_eq!(c.custom_level_db, Some(-6.5));
        assert_eq!(c.custom_distance_m, Some(4.11));
        assert_eq!(c.custom_crossover_hz, Some(60));
        assert_eq!(c.custom_speaker_type.as_deref(), Some("S"));
        assert_eq!(c.speaker_connect, Some(1));
        assert_eq!(f.dynamic_eq, Some(true));
    }

    #[test]
    fn missing_custom_fields_are_none() {
        let f = AdyFile::parse(r#"{"detectedChannels":[{"commandId":"FL"}]}"#).unwrap();
        let c = &f.channels[0];
        assert_eq!((c.custom_level_db, c.custom_distance_m, c.custom_crossover_hz), (None, None, None));
        assert!(c.custom_speaker_type.is_none() && c.speaker_connect.is_none());
        assert_eq!((f.dynamic_eq, f.dynamic_volume, f.lfc), (None, None, None));
    }
}
