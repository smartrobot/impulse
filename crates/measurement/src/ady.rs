//! `.ady` export: a template `.ady` from the receiver's MultEQ app with its
//! `responseData` replaced by a measurement set, following the `.ady`
//! conventions (see docs/measurement-bridge.md):
//!
//! * keys `"0".."N-1"` per channel, `"0"` = main listening position, N equal
//!   for every channel; 16384 samples at 48 kHz, as decimal strings;
//! * index `systemDelay` is emission time: each position is shifted so the
//!   front-left arrival (its response peak) lands at
//!   `systemDelay + d_FL / c`, every channel of the position by the same
//!   amount, so relative arrivals survive;
//! * one amplitude factor for the whole set, explicit or matched to the
//!   template's own front-left MLP measurement in 500-2000 Hz.

use crate::set::MeasurementSet;
use crate::{Error, Result};
use realfft::RealFftPlanner;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

pub const ADY_RATE: u32 = 48000;
pub const ADY_LENGTH: usize = 16384;

#[derive(Debug, Clone)]
pub enum AdyLevel {
    /// Multiply every response by this factor.
    Factor(f64),
    /// Choose the factor so the front-left MLP level in 500-2000 Hz equals
    /// the template's own front-left MLP measurement (same room and mic
    /// position assumed).
    MatchTemplate,
}

#[derive(Debug, Clone)]
pub struct AdyExportOptions {
    /// Set channel name -> `.ady` commandId, for names that differ.
    pub channel_map: BTreeMap<String, String>,
    /// Front-left channel (set name).
    pub front_left: String,
    /// Front-left distance in metres; default: the template's FL
    /// `customDistance`, else `channelReport.distance`.
    pub fl_distance_m: Option<f64>,
    pub speed_of_sound: f64,
    pub level: AdyLevel,
}

impl Default for AdyExportOptions {
    fn default() -> Self {
        Self { channel_map: BTreeMap::new(), front_left: "FL".into(), fl_distance_m: None, speed_of_sound: 343.0, level: AdyLevel::MatchTemplate }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AdyExportReport {
    pub system_delay: usize,
    pub fl_distance_m: f64,
    pub factor: f64,
    /// Samples each position was shifted by (positive = later).
    pub shifts: BTreeMap<u32, i64>,
    /// (position, commandId, fraction of energy outside the exported window).
    pub energy_lost: Vec<(u32, String, f64)>,
}

fn invalid(msg: impl Into<String>) -> Error {
    Error::Invalid(msg.into())
}

fn num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// Mean power of |H|^2 between `lo` and `hi` Hz (0 if empty), on a fixed
/// 2^17-point grid (longer inputs use the next power of two), so responses of
/// different lengths are compared at the same frequencies.
pub fn band_power(x: &[f32], rate: u32, lo: f64, hi: f64) -> f64 {
    let n = x.len().next_power_of_two().max(1 << 17);
    let fft = RealFftPlanner::<f64>::new().plan_fft_forward(n);
    let mut buf: Vec<f64> = x.iter().map(|&v| v as f64).chain(std::iter::repeat(0.0)).take(n).collect();
    let mut spec = fft.make_output_vec();
    fft.process(&mut buf, &mut spec).expect("fft");
    let (mut sum, mut count) = (0.0, 0usize);
    for (k, z) in spec.iter().enumerate() {
        let f = k as f64 * rate as f64 / n as f64;
        if f >= lo && f <= hi {
            sum += z.norm_sqr();
            count += 1;
        }
    }
    if count == 0 { 0.0 } else { sum / count as f64 }
}

fn peak_index(x: &[f32]) -> usize {
    x.iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).map(|(i, _)| i).unwrap_or(0)
}

/// Replace the template's `responseData` with `set`. Returns the new `.ady`
/// text (template field order kept) and what was done.
pub fn export_ady(set: &MeasurementSet, template: &str, opts: &AdyExportOptions) -> Result<(String, AdyExportReport)> {
    set.validate()?;
    if set.manifest.sample_rate != ADY_RATE {
        return Err(invalid(format!(".ady responses are 48 kHz; the set is {} Hz", set.manifest.sample_rate)));
    }
    let mut ady: Value = serde_json::from_str(template)?;
    let system_delay = ady.get("systemDelay").and_then(num).ok_or_else(|| invalid("template has no systemDelay"))?;
    if !(system_delay >= 0.0 && system_delay < ADY_LENGTH as f64 && system_delay.fract() == 0.0) {
        return Err(invalid(format!("template systemDelay {system_delay} is not a sample index")));
    }
    let system_delay = system_delay as usize;
    let to_ady = |ch: &str| opts.channel_map.get(ch).cloned().unwrap_or_else(|| ch.to_string());
    let fl_id = to_ady(&opts.front_left);

    let channels = ady.get_mut("detectedChannels").and_then(Value::as_array_mut).ok_or_else(|| invalid("template has no detectedChannels"))?;
    let ids: Vec<String> = channels.iter().map(|c| c.get("commandId").and_then(Value::as_str).unwrap_or("").to_string()).collect();
    // Every template channel needs a response at every position, and every
    // set channel must exist in the template.
    let positions = set.positions();
    let set_ids: Vec<String> = set.channels().iter().map(|c| to_ady(c)).collect();
    let unknown: Vec<&String> = set_ids.iter().filter(|c| !ids.contains(c)).collect();
    if !unknown.is_empty() {
        return Err(invalid(format!("set channels {unknown:?} are not in the template ({ids:?}); use channel_map")));
    }
    for id in &ids {
        for &p in &positions {
            if !set.responses.iter().any(|r| r.position == p && to_ady(&r.channel) == *id) {
                return Err(invalid(format!("no response for {id} at position {p}")));
            }
        }
    }
    let fl_index = ids.iter().position(|c| *c == fl_id).ok_or_else(|| invalid(format!("template has no {fl_id}")))?;
    let fl_distance_m = match opts.fl_distance_m {
        Some(d) => d,
        None => {
            let c = &channels[fl_index];
            c.get("customDistance").and_then(num).or_else(|| c.get("channelReport").and_then(|r| r.get("distance")).and_then(num)).ok_or_else(|| invalid(format!("template {fl_id} has no distance; pass fl_distance_m")))?
        }
    };
    let arrival = system_delay as i64 + (fl_distance_m / opts.speed_of_sound * ADY_RATE as f64).round() as i64;
    if arrival >= ADY_LENGTH as i64 {
        return Err(invalid(format!("FL arrival {arrival} is past the {ADY_LENGTH}-sample window")));
    }

    let factor = match opts.level {
        AdyLevel::Factor(f) => f,
        AdyLevel::MatchTemplate => {
            let tmpl: Vec<f32> = channels[fl_index]
                .get("responseData")
                .and_then(|r| r.get("0"))
                .and_then(Value::as_array)
                .ok_or_else(|| invalid(format!("template {fl_id} has no responseData \"0\" to match")))?
                .iter()
                .map(|v| num(v).map(|x| x as f32).ok_or_else(|| invalid("template responseData value is not a number")))
                .collect::<Result<_>>()?;
            let fl0 = set.responses.iter().find(|r| r.position == positions[0] && to_ady(&r.channel) == fl_id).expect("checked above");
            let ours = band_power(&fl0.samples, ADY_RATE, 500.0, 2000.0);
            let theirs = band_power(&tmpl, ADY_RATE, 500.0, 2000.0);
            if ours <= 0.0 || theirs <= 0.0 {
                return Err(invalid("front-left has no energy in 500-2000 Hz; cannot match levels"));
            }
            (theirs / ours).sqrt()
        }
    };
    if !(factor.is_finite() && factor > 0.0) {
        return Err(invalid(format!("level factor {factor} is not positive")));
    }

    let mut report = AdyExportReport { system_delay, fl_distance_m, factor, shifts: BTreeMap::new(), energy_lost: Vec::new() };
    let mut data: BTreeMap<String, serde_json::Map<String, Value>> = BTreeMap::new();
    for (key, &p) in positions.iter().enumerate() {
        let fl = set.responses.iter().find(|r| r.position == p && to_ady(&r.channel) == fl_id).expect("checked above");
        let shift = arrival - peak_index(&fl.samples) as i64;
        report.shifts.insert(p, shift);
        for r in set.responses.iter().filter(|r| r.position == p) {
            let id = to_ady(&r.channel);
            let total: f64 = r.samples.iter().map(|&v| (v as f64).powi(2)).sum();
            let mut kept = 0.0;
            let out: Vec<Value> = (0..ADY_LENGTH as i64)
                .map(|i| {
                    let src = i - shift;
                    let v = if src >= 0 && (src as usize) < r.samples.len() { r.samples[src as usize] as f64 * factor } else { 0.0 };
                    kept += (v / factor).powi(2);
                    Value::String(format!("{}", v as f32))
                })
                .collect();
            report.energy_lost.push((p, id.clone(), if total > 0.0 { (1.0 - kept / total).max(0.0) } else { 0.0 }));
            data.entry(id).or_default().insert(key.to_string(), Value::Array(out));
        }
    }
    for (c, id) in channels.iter_mut().zip(&ids) {
        let obj = c.as_object_mut().ok_or_else(|| invalid("channel is not an object"))?;
        obj.insert("responseData".into(), Value::Object(data.remove(id).unwrap_or_default()));
    }
    Ok((serde_json::to_string(&ady)?, report))
}

/// Impulse response as plain text: a short header, then one sample per
/// line (the header line is the one tools reading these files expect). `start_index` is the
/// sample at t = 0 (start time = -start_index / rate).
pub fn impulse_text(samples: &[f32], rate: u32, start_index: usize, data_offset_db: f64) -> String {
    let interval = 1.0 / rate as f64;
    let mut s = String::with_capacity(samples.len() * 14 + 200);
    s.push_str("* Impulse Response data saved by REW\n");
    s.push_str(&format!("{} // Response length\n", samples.len()));
    s.push_str(&format!("{interval:e} // Sample interval (seconds)\n"));
    s.push_str(&format!("{:e} // Start time (seconds)\n", -(start_index as f64) * interval));
    s.push_str(&format!("{data_offset_db} // Data offset (dB)\n"));
    s.push_str("* Data start\n");
    for v in samples {
        s.push_str(&format!("{v}\n"));
    }
    s
}

/// One impulse text file per response, `{channel}{position}.txt`, with t = 0 at
/// the position's reference index.
pub fn write_impulse_texts(set: &MeasurementSet, dir: &std::path::Path, data_offset_db: f64) -> Result<Vec<std::path::PathBuf>> {
    set.validate()?;
    std::fs::create_dir_all(dir)?;
    let mut out = Vec::new();
    for r in &set.responses {
        let path = dir.join(format!("{}{}.txt", r.channel, r.position));
        std::fs::write(&path, impulse_text(&r.samples, set.manifest.sample_rate, r.reference_index, data_offset_db))?;
        out.push(path);
    }
    Ok(out)
}
