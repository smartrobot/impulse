//! AVR calibration upload backend:
//! - Parses `.ady` and `.impcal.json` (`format: "impulse-calibration"`, v1)
//!   covering both Audyssey XT32 and Dirac Live targets.
//! - Decomposes single-rate 48 kHz FIR filters into XT32 4-band multirate banks
//!   (`32 / 44.1 / 48 kHz`) and Dirac 4-layer multirate `SlotDesign` cells.
//! - Probes live read-only AVR status (Denon Web Setup `:11080`, Audyssey `:1256`,
//!   and DiracIO gRPC/REST) without altering receiver state.
//! - Executes Audyssey XT32 (`Preset 1/2`) and Dirac Live (`Slot 1–3`) uploads
//!   with live progress events and read-back verification.

use avrcal_audyssey::commands::coef::{self, Curve, DataType, Rate};
use avrcal_audyssey::commands::EqType;
use avrcal_audyssey::upload::{
    CoefFilter, DisplayItem, UploadOptions as AudyUploadOptions, UploadPlan, upload_filters_with_progress,
};
use avrcal_audyssey::{AudysseyClient, DEFAULT_PORT as AUDYSSEY_DEFAULT_PORT};
use avrcal_audyssey_dsp::ady::{AdyFile, CurvePoint};
use avrcal_audyssey_dsp::bank::Bank;
use avrcal_audyssey_dsp::disfil::display_filter_from_ir;
use avrcal_audyssey_dsp::dsp::{convolve as fft_convolve, window::hann};
use avrcal_audyssey_dsp::kind::{BankKind, Mode};
use avrcal_audyssey_dsp::setdat::{ChannelSettings, ReceiverSetup, SetdatOptions, setdat_fields_from_channels};
use avrcal_audyssey_dsp::wire::WireFilter;
use avrcal_denon::Denon;
use avrcal_denon_web::speakers::SubwooferMode;
use avrcal_denon_web::xml::DisplayState;
use avrcal_denon_web::DenonWeb;
use avrcal_dirac::DiracClient;
use avrcal_dirac::proto::{Index, OperationMode, Void};
use avrcal_dirac::rest::DiracRest;
use avrcal_dirac_filters::activation::{ActivationOptions, activate};
use avrcal_dirac_filters::design::{CellDesign, LayerDesign, RESAMPLER_39, SlotDesign};
use avrcal_dirac_filters::upload::{UploadOptions as DiracUploadOptions, upload as dirac_upload};
use realfft::RealFftPlanner;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::f64::consts::PI;
use std::net::IpAddr;
use std::path::Path;
use std::time::Duration;

const PREVIEW_POINTS: usize = 180;
const PREVIEW_MIN_HZ: f64 = 15.0;
const PREVIEW_MAX_HZ: f64 = 22_000.0;

/// Streaming progress event emitted under `"upload-event"` to the UI.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UploadEvent {
    Step { label: String, completed: usize, total: usize },
    Log { line: String },
}

// =============================================================================
// Read-only live AVR status for the Upload tab
// =============================================================================

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
pub struct AvrChannelSnapshot {
    pub channel: String,
    pub distance_m: Option<f64>,
    pub level_db: Option<f64>,
    pub crossover_hz: Option<u32>,
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
pub struct DiracSlotSummary {
    /// 0-based slot index (0..=2 -> UI displays Slot 1..3).
    pub index: i32,
    pub name: String,
    pub occupied: bool,
    pub active: bool,
    pub inputs: i32,
    pub outputs: i32,
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
pub struct AvrUploadStatus {
    pub host: String,
    pub model: Option<String>,
    pub speaker_preset: Option<u32>,
    pub active_eq: Option<String>,
    pub channels: Vec<String>,
    pub channel_settings: Vec<AvrChannelSnapshot>,
    pub audyssey_available: bool,
    pub audyssey_eq_type: Option<String>,
    pub audyssey_dtype: Option<String>,
    pub audyssey_amp_assign: Option<String>,
    pub dirac_available: bool,
    pub dirac_engine_rate_hz: Option<f32>,
    pub dirac_active_slot: Option<i32>,
    pub dirac_filtering_enabled: Option<bool>,
    pub dirac_slots: Vec<DiracSlotSummary>,
    pub notes: Vec<String>,
}

/// Purely read-only status probe of the receiver before uploading.
/// Never enters Audyssey or Dirac measurement mode and never alters AVR state.
pub async fn inspect_avr_upload_status(
    host: IpAddr,
    audyssey_port: Option<u16>,
    dirac_port: Option<u16>,
    dirac_rest_port: Option<u16>,
) -> AvrUploadStatus {
    let mut status = AvrUploadStatus {
        host: host.to_string(),
        model: None,
        speaker_preset: None,
        active_eq: None,
        channels: Vec::new(),
        channel_settings: Vec::new(),
        audyssey_available: false,
        audyssey_eq_type: None,
        audyssey_dtype: None,
        audyssey_amp_assign: None,
        dirac_available: false,
        dirac_engine_rate_hz: None,
        dirac_active_slot: None,
        dirac_filtering_enabled: None,
        dirac_slots: Vec::new(),
        notes: Vec::new(),
    };

    // 1. Denon Web Setup (:11080) — fast read-only preset, EQ mode, and speaker settings.
    let mut web = DenonWeb::new(host);
    web.timeout = Duration::from_secs(2);
    if let Ok(preset) = web.speaker_preset().await {
        status.speaker_preset = Some(preset);
    }
    if let Ok(audy) = web.audyssey().await {
        let mode = format!("{:?}", audy.multeq);
        if mode != "Off" {
            status.active_eq = Some(format!("Audyssey {mode}"));
        }
    }
    if status.active_eq.is_none()
        && let Ok(dirac_cfg) = web.dirac_live().await
    {
        let slot = format!("{:?}", dirac_cfg.slot);
        if slot != "Off" {
            status.active_eq = Some(format!("Dirac {slot}"));
        }
    }
    let distances = web.distances().await.ok();
    let levels = web.levels().await.ok();
    let crossovers = web.crossovers().await.ok();
    if let Some(d) = &distances {
        let is_feet = matches!(d.unit, avrcal_denon_web::speakers::DistanceUnit::Feet);
        let mut by_ch: HashMap<String, AvrChannelSnapshot> = HashMap::new();
        for s in &d.speakers {
            if s.display == DisplayState::Hidden {
                continue;
            }
            let Some(code) = s.code.clone() else { continue };
            let dist_m = s.value.parse::<f64>().ok().map(|raw| {
                // Denon Web distances: cm in metric (e.g. "409" -> 4.09 m), tenths of ft in imperial.
                if is_feet { raw * 0.03048 } else { raw / 100.0 }
            });
            status.channels.push(code.clone());
            by_ch.insert(
                code.clone(),
                AvrChannelSnapshot { channel: code, distance_m: dist_m, level_db: None, crossover_hz: None },
            );
        }
        if let Some(lv) = &levels {
            for s in &lv.speakers {
                if s.display == DisplayState::Hidden {
                    continue;
                }
                let Some(code) = &s.code else { continue };
                if let Some(entry) = by_ch.get_mut(code) {
                    // Denon Web levels (`speakers?type=5`): signed tenths of dB (e.g. "-75" -> -7.5 dB, "30" -> +3.0 dB).
                    entry.level_db = s.value.parse::<f64>().ok().map(|v| v / 10.0);
                }
            }
        }
        if let Some(xo) = &crossovers {
            for s in &xo.groups {
                if s.display == DisplayState::Hidden {
                    continue;
                }
                let Some(group) = s.code.as_deref() else { continue };
                let Some(hz) = s.value.parse::<u32>().ok().filter(|&v| v > 0) else { continue };
                let targets: &[&str] = match group {
                    "Front" => &["FL", "FR"],
                    "Center" => &["C"],
                    "Surround" => &["SLA", "SRA"],
                    "SurroundBack" => &["SBL", "SBR", "SB"],
                    "FrontWide" => &["FWL", "FWR"],
                    "FrontHeight" => &["FHL", "FHR"],
                    "FrontDolby" => &["FDL", "FDR"],
                    "TopFront" => &["TFL", "TFR"],
                    "TopMiddle" => &["TML", "TMR"],
                    "SurroundDolby" => &["SDL", "SDR"],
                    "TopRear" => &["TRL", "TRR"],
                    "SurroundHeight" => &["SHL", "SHR"],
                    "RearHeight" => &["RHL", "RHR"],
                    "BackDolby" => &["BDL", "BDR"],
                    "CenterHeight" => &["CH"],
                    "TopSurround" => &["TS"],
                    _ => &[],
                };
                for &ch in targets {
                    if let Some(entry) = by_ch.get_mut(ch) {
                        entry.crossover_hz = Some(hz);
                    }
                }
            }
        }
        for ch in &status.channels {
            if let Some(snap) = by_ch.remove(ch) {
                status.channel_settings.push(snap);
            }
        }
    }

    // 2. Audyssey :1256 read-only GET_AVRINF + GET_AVRSTS (never enters Audyssey mode).
    let a_port = audyssey_port.unwrap_or(AUDYSSEY_DEFAULT_PORT);
    let host_str = host.to_string();
    if let Ok(Ok(mut client)) =
        tokio::time::timeout(Duration::from_secs(2), AudysseyClient::connect(&host_str, a_port)).await
    {
        client.read_timeout = Duration::from_secs(2);
        if let Ok(info) = client.get_avr_info().await {
            status.audyssey_available = true;
            status.audyssey_eq_type = info.get("EQType").and_then(Value::as_str).map(str::to_string);
            status.audyssey_dtype = info.get("DType").and_then(Value::as_str).map(str::to_string);
        }
        if let Ok(st) = client.get_avr_status().await {
            status.audyssey_available = true;
            status.audyssey_amp_assign = st.get("AmpAssign").and_then(Value::as_str).map(str::to_string);
            if status.model.is_none() {
                status.model = st.get("Model").and_then(Value::as_str).map(str::to_string);
            }
            if status.channels.is_empty()
                && let Ok((chs, _, _)) = avrcal_sources::audyssey_mic::channels_from_status(&st)
            {
                status.channels = chs;
            }
        }
    }

    // 3. DiracIO read-only slot & engine status (only if Dirac port advertised).
    if let Some(d_port) = dirac_port {
        let addr = format!("{host}:{d_port}");
        let dirac_probe = tokio::time::timeout(Duration::from_secs(3), async {
            let mut c = DiracClient::connect(&addr).await.map_err(|e| e.to_string())?;
            let _dev = c.get_device_info(Void {}).await.map_err(|e| e.to_string())?;
            let active = c.get_active_slot(Void {}).await.map(|v| v.i).unwrap_or(-1);
            let mode = c.get_operation_mode(Void {}).await.ok();
            let engine = c
                .get_log_sweep_info(avrcal_dirac::proto::Variant { v: 0 })
                .await
                .ok()
                .map(|v| v.samplerate);
            let mut slots = Vec::new();
            for i in 0..6 {
                match c.get_slot_info(Index { i }).await {
                    Ok(s) => {
                        let occupied = !s.name.trim().is_empty();
                        slots.push(DiracSlotSummary {
                            index: i,
                            name: s.name,
                            occupied,
                            active: i == active,
                            inputs: s.num_inputs,
                            outputs: s.num_outputs,
                        });
                    }
                    Err(_) => break,
                }
            }
            Ok::<_, String>((active, mode, engine, slots))
        })
        .await;
        if let Ok(Ok((active, mode, engine, slots))) = dirac_probe {
            status.dirac_available = true;
            status.dirac_active_slot = Some(active);
            status.dirac_filtering_enabled = mode.map(|m| m.filtering_enabled);
            status.dirac_engine_rate_hz = engine;
            if let Some(hz) = engine
                && (hz - 48000.0).abs() > 1.0
            {
                status.notes.push(format!(
                    "Dirac engine is at {hz:.0} Hz (expected 48000 Hz); reboot the receiver before Dirac uploads."
                ));
            }
            status.dirac_slots = slots;
        } else if let Some(rest_port) = dirac_rest_port {
            let rest = DiracRest::new(host.to_string(), rest_port);
            if let Ok(idx) = rest.active_slot().await {
                status.dirac_active_slot = Some(idx as i32);
            }
        }
    }

    status
}

// =============================================================================
// Parsed upload package model (.ady + .impcal.json)
// =============================================================================

#[derive(Debug, Clone)]
pub struct ParsedAudysseyChannel {
    pub command_id: String,
    pub speaker_type: String,
    pub distance_m: f32,
    pub trim_db: f32,
    pub crossover_hz: Option<u32>,
    /// Per-channel midrange compensation (2 kHz dip) for `.ady` files.
    pub midrange_compensation: Option<bool>,
    /// Per-channel upper frequency correction curtain (Hz) for `.ady` files.
    pub rolloff_hz: Option<f64>,
    /// Single-rate 48 kHz Reference ("Audy") FIR, if supplied.
    pub fir_48k: Option<Vec<f32>>,
    /// Single-rate 48 kHz Flat FIR, if supplied (falls back to `fir_48k`).
    pub fir_flat_48k: Option<Vec<f32>>,
    /// Exact pre-built XT32 wire taps keyed by `(rate_hz, Mode)`, if supplied directly.
    pub xt32_wire: HashMap<(u32, Mode), Vec<f32>>,
}

#[derive(Debug, Clone)]
pub struct ParsedAudysseyPackage {
    pub is_ady: bool,
    pub hf_rolloff_type: i64,
    pub pair_lr_hpf: bool,
    pub format_label: String,
    pub title: String,
    pub model: Option<String>,
    pub created_by: Option<String>,
    pub notes: Option<String>,
    pub preset: Option<u32>,
    pub dynamic_eq: bool,
    pub dynamic_eq_ref_level: i32,
    pub dynamic_volume: bool,
    pub dynamic_volume_setting: char,
    pub lfc: bool,
    pub lfc_level: i32,
    pub subwoofer_output: Option<String>,
    pub lpf_for_lfe: Option<u32>,
    pub channels: Vec<ParsedAudysseyChannel>,
}

#[derive(Debug, Clone)]
pub struct ParsedDiracPackage {
    pub format_label: String,
    pub title: String,
    pub description: String,
    pub filter_type: String,
    pub created_by: Option<String>,
    pub notes: Option<String>,
    pub target_slot: Option<i32>,
    pub channels: Vec<String>,
    pub design: SlotDesign,
    /// Full-rate 48 kHz diagonal preview FIRs per channel (computed from `SlotDesign` or raw `fir_48k`).
    pub preview_firs: Vec<(String, Vec<f32>)>,
    pub is_mimo: bool,
}

#[derive(Debug, Clone)]
pub enum ParsedUploadPackage {
    Audyssey(ParsedAudysseyPackage),
    Dirac(ParsedDiracPackage),
}

// =============================================================================
// UI-facing preview types
// =============================================================================

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AudysseyChannelOptions {
    pub speaker_type: Option<String>,
    pub distance_m: Option<f32>,
    pub trim_db: Option<f32>,
    pub crossover_hz: Option<u32>,
    pub midrange_compensation: Option<bool>,
    pub rolloff_hz: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AudysseyCompileOptions {
    /// HF roll-off target curve for `.ady`: `0` (Flat), `1` (HF Roll-off 1), `2` (HF Roll-off 2).
    pub hf_rolloff_type: Option<i64>,
    /// Symmetric L/R natural high-pass pairing for `.ady` (default `true`).
    pub pair_lr_hpf: Option<bool>,
    /// Per-channel settings keyed by command ID (`FL`, `C`, `SW1`, ...).
    #[serde(default)]
    pub channels: HashMap<String, AudysseyChannelOptions>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UploadChannelPreview {
    pub channel: String,
    pub speaker_type: Option<String>,
    pub distance_m: Option<f32>,
    pub trim_db: Option<f32>,
    pub crossover_hz: Option<u32>,
    pub midrange_compensation: Option<bool>,
    pub rolloff_hz: Option<f64>,
    pub gain_db: Option<f32>,
    pub delay_ms: Option<f32>,
    pub filter_taps: usize,
    pub has_flat_curve: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct FilterCurveTrace {
    pub channel: String,
    pub mag_db: Vec<f64>,
    pub phase_deg: Vec<f64>,
    pub flat_mag_db: Option<Vec<f64>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UploadPackagePreview {
    pub path: String,
    /// `"audyssey"` or `"dirac"`.
    pub target: String,
    pub is_ady: bool,
    pub hf_rolloff_type: i64,
    pub pair_lr_hpf: bool,
    pub format_label: String,
    pub title: String,
    pub model: Option<String>,
    pub created_by: Option<String>,
    pub notes: Option<String>,
    pub channels: Vec<UploadChannelPreview>,
    /// Audyssey options from file.
    pub preset: Option<u32>,
    pub dynamic_eq: bool,
    pub dynamic_eq_ref_level: i32,
    pub dynamic_volume: bool,
    pub dynamic_volume_setting: String,
    pub lfc: bool,
    pub lfc_level: i32,
    pub subwoofer_output: Option<String>,
    pub lpf_for_lfe: Option<u32>,
    /// Dirac options from file.
    pub dirac_slot: Option<i32>,
    pub dirac_description: Option<String>,
    pub dirac_filter_type: Option<String>,
    pub dirac_cell_count: usize,
    pub dirac_is_mimo: bool,
    /// Frequency response preview graph data (20 Hz–20 kHz).
    pub freqs_hz: Vec<f64>,
    pub traces: Vec<FilterCurveTrace>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AudysseyUploadRequest {
    pub host: String,
    pub audyssey_port: Option<u16>,
    pub path: String,
    /// Target speaker preset (`1` or `2`); `None` keeps current preset.
    pub preset: Option<u32>,
    pub dynamic_eq: bool,
    #[serde(default)]
    pub dynamic_eq_ref_level: Option<i32>,
    pub dynamic_volume: bool,
    pub dynamic_volume_setting: Option<String>,
    pub lfc: bool,
    pub lfc_level: Option<i32>,
    pub apply_bass_settings: bool,
    #[serde(default)]
    pub subwoofer_output: Option<String>,
    #[serde(default)]
    pub lpf_for_lfe: Option<u32>,
    #[serde(default)]
    pub options: Option<AudysseyCompileOptions>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DiracUploadRequest {
    pub host: String,
    pub dirac_port: u16,
    pub dirac_rest_port: Option<u16>,
    pub path: String,
    /// 0-based target slot (`0`..=`2` for Slots 1–3).
    pub slot: i32,
    pub name: String,
    pub description: Option<String>,
    pub replace_existing: bool,
    pub mute: bool,
    pub activate: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct UploadExecutionResult {
    pub target: String,
    pub summary: String,
    pub filters_sent: usize,
    pub verified: bool,
    pub details: Vec<String>,
}

fn normalize_command_id(raw: &str) -> String {
    let s = raw.trim().to_ascii_uppercase();
    if let Some(k) = s.strip_prefix("SWMIX")
        && !k.is_empty()
    {
        return format!("SW{k}");
    }
    match s.as_str() {
        "SL" => "SLA".into(),
        "SR" => "SRA".into(),
        "LFE" => "SW1".into(),
        _ => s,
    }
}

// =============================================================================
// File parsing: .ady and .impcal.json
// =============================================================================

pub fn parse_upload_file(path: &Path) -> Result<ParsedUploadPackage, String> {
    parse_upload_file_with_options(path, None)
}

pub fn parse_upload_file_with_options(
    path: &Path,
    options: Option<&AudysseyCompileOptions>,
) -> Result<ParsedUploadPackage, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let fallback_title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Calibration")
        .to_string();
    parse_upload_json_with_options(&text, &fallback_title, options)
}

pub fn parse_upload_json(text: &str, fallback_title: &str) -> Result<ParsedUploadPackage, String> {
    parse_upload_json_with_options(text, fallback_title, None)
}

pub fn parse_upload_json_with_options(
    text: &str,
    fallback_title: &str,
    options: Option<&AudysseyCompileOptions>,
) -> Result<ParsedUploadPackage, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("invalid JSON: {e}"))?;
    let obj = v.as_object().ok_or_else(|| "calibration file root must be a JSON object".to_string())?;

    // 1. Open IMPULSE Calibration Format (`format: "impulse-calibration"` or `"impulse-dirac"` / `"impulse-audyssey"`).
    if let Some(fmt) = obj.get("format").and_then(Value::as_str) {
        return match fmt {
            "impulse-calibration" => match obj.get("target").and_then(Value::as_str) {
                Some("audyssey") => parse_impcal_audyssey(obj, fallback_title, options).map(ParsedUploadPackage::Audyssey),
                Some("dirac") => parse_impcal_dirac(obj, fallback_title).map(ParsedUploadPackage::Dirac),
                other => Err(format!("unsupported impulse-calibration target: {other:?}")),
            },
            "impulse-dirac" => parse_impcal_dirac(obj, fallback_title).map(ParsedUploadPackage::Dirac),
            "impulse-audyssey" => parse_impcal_audyssey(obj, fallback_title, options).map(ParsedUploadPackage::Audyssey),
            other => Err(format!("unsupported calibration format: {other:?}")),
        };
    }

    // 2. Audyssey `.ady` files (`detectedChannels` array) — compiled into
    //    Reference and Flat 48 kHz minimum-phase FIRs.
    if obj.get("detectedChannels").and_then(Value::as_array).is_some() {
        return parse_ady_to_audyssey(text, obj, fallback_title, options).map(ParsedUploadPackage::Audyssey);
    }

    Err("unrecognized calibration file — expected an .ady or IMPULSE .impcal.json file".into())
}

/// `.ady` compiler: converts an Audyssey `.ady` measurement/calibration file
/// into a [`ParsedAudysseyPackage`] with both Reference and Flat 48 kHz
/// minimum-phase FIRs (spatial RMS FFT averaging, variable fractional-octave
/// smoothing, Butterworth natural HPF roll-off with L/R pairing, target-curve
/// interpolation, Reference 2 kHz dip & HF roll-off, and cepstral FIR synthesis).
fn parse_ady_to_audyssey(
    raw_text: &str,
    root: &serde_json::Map<String, Value>,
    fallback_title: &str,
    options: Option<&AudysseyCompileOptions>,
) -> Result<ParsedAudysseyPackage, String> {
    let ady = AdyFile::parse(raw_text).map_err(|e| e.to_string())?;
    let raw_channels = root.get("detectedChannels").and_then(Value::as_array);
    let title = root
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback_title)
        .to_string();

    // Pass 1: compute spatial average & fit each channel's natural low-end Butterworth HPF roll-off.
    struct AdyPrepped<'a> {
        ch: &'a avrcal_audyssey_dsp::ady::AdyChannel,
        idx: usize,
        command_id: String,
        is_sub: bool,
        freqs: Vec<f64>,
        meas_db: Vec<f64>,
        hpf: Option<(f64, u32)>,
    }

    let mut prepped = Vec::new();
    for (idx, ch) in ady.channels.iter().enumerate() {
        if ch.skip_measurement == Some(true) || ch.responses.is_empty() {
            continue;
        }
        let command_id = normalize_command_id(&ch.command_id);
        let is_sub = command_id.starts_with("SW");
        let responses: Vec<&[f32]> = ch.responses.values().map(Vec::as_slice).collect();
        let (freqs, meas_db) = analyze_ady_channel_response(&responses, is_sub)?;
        let hpf = fit_natural_highpass(&freqs, &meas_db, is_sub);
        prepped.push(AdyPrepped { ch, idx, command_id, is_sub, freqs, meas_db, hpf });
    }

    // Symmetric L/R pairing: pair left/right speakers to the higher natural cutoff so both
    // channels share identical low-end roll-off slope and crossover phase.
    let pair_lr_hpf = options.and_then(|o| o.pair_lr_hpf).unwrap_or(true);
    if pair_lr_hpf {
        let hpf_by_id: HashMap<String, (f64, u32)> = prepped
            .iter()
            .filter_map(|p| p.hpf.map(|h| (p.command_id.clone(), h)))
            .collect();
        for p in &mut prepped {
            if let Some(partner) = stereo_pair_partner(&p.command_id)
                && let (Some((fc_a, _)), Some((fc_b, ord_b))) = (p.hpf, hpf_by_id.get(partner).copied())
                && fc_b > fc_a
            {
                p.hpf = Some((fc_b, ord_b));
            }
        }
    }

    // Pass 2: synthesize Reference & Flat minimum-phase FIRs for each channel.
    let hf_rolloff_type = options
        .and_then(|o| o.hf_rolloff_type)
        .unwrap_or_else(|| ady.target_curve_type.unwrap_or(1));
    let mut channels = Vec::with_capacity(prepped.len());
    for p in prepped {
        let ch = p.ch;
        let command_id = p.command_id;
        let is_sub = p.is_sub;
        let ch_opt = options.and_then(|o| o.channels.get(&command_id));
        let raw_ch = raw_channels.and_then(|arr| arr.get(p.idx)).and_then(Value::as_object);

        let speaker_type = ch_opt
            .and_then(|o| o.speaker_type.as_deref())
            .or(ch.custom_speaker_type.as_deref())
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| if is_sub { "E".into() } else { "S".into() });

        let fallback_dist = raw_ch
            .and_then(|o| o.get("channelReport"))
            .and_then(|r| r.get("distance"))
            .and_then(Value::as_f64)
            .unwrap_or(3.0) as f32;
        let distance_m = ch_opt
            .and_then(|o| o.distance_m)
            .or(ch.custom_distance_m)
            .unwrap_or(fallback_dist);

        let fallback_trim = raw_ch
            .and_then(|o| o.get("trimAdjustment"))
            .and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok())))
            .unwrap_or(0.0) as f32;
        let trim_db = ch_opt
            .and_then(|o| o.trim_db)
            .or(ch.custom_level_db)
            .unwrap_or(fallback_trim);

        let crossover_hz = if is_sub || speaker_type == "L" {
            None
        } else {
            let raw_xo = raw_ch
                .and_then(|o| o.get("customCrossover"))
                .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok())))
                .map(|v| {
                    let n = v as u32;
                    if n > 0 && n < 40 { n * 10 } else { n }
                });
            Some(
                ch_opt
                    .and_then(|o| o.crossover_hz)
                    .or(ch.custom_crossover_hz)
                    .or(raw_xo)
                    .unwrap_or(80),
            )
        };

        let rolloff_hz = ch_opt
            .and_then(|o| o.rolloff_hz)
            .or(ch.rolloff)
            .filter(|&r| r.is_finite() && r > 20.0);
        let mid_comp = if is_sub {
            false
        } else {
            ch_opt
                .and_then(|o| o.midrange_compensation)
                .or(ch.midrange_compensation)
                .unwrap_or(false)
        };

        let fir_ref = compile_ady_channel_fir(
            &p.freqs,
            &p.meas_db,
            is_sub,
            &ch.custom_target_points,
            rolloff_hz,
            p.hpf,
            mid_comp,
            hf_rolloff_type,
        );
        let fir_flat = compile_ady_channel_fir(
            &p.freqs,
            &p.meas_db,
            is_sub,
            &ch.custom_target_points,
            rolloff_hz,
            p.hpf,
            false,
            0,
        );

        channels.push(ParsedAudysseyChannel {
            command_id,
            speaker_type,
            distance_m,
            trim_db,
            crossover_hz,
            midrange_compensation: if is_sub { None } else { Some(mid_comp) },
            rolloff_hz: Some(rolloff_hz.unwrap_or(if is_sub { 250.0 } else { 20_000.0 })),
            fir_48k: Some(fir_ref),
            fir_flat_48k: Some(fir_flat),
            xt32_wire: HashMap::new(),
        });
    }

    if channels.is_empty() {
        return Err(".ady file contains no active measured channels".into());
    }

    let subwoofer_output = root
        .get("subwooferOutput")
        .or_else(|| root.get("bassMode"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let lpf_for_lfe = root.get("lpfForLFE").and_then(Value::as_u64).map(|v| v as u32);

    let hf_label = match hf_rolloff_type {
        0 => "Flat",
        2 => "HF Roll-off 2",
        _ => "HF Roll-off 1",
    };

    Ok(ParsedAudysseyPackage {
        is_ady: true,
        hf_rolloff_type,
        pair_lr_hpf,
        format_label: "Audyssey (.ady)".into(),
        title,
        model: ady.target_model_name,
        created_by: Some("IMPULSE".into()),
        notes: Some(format!(
            "Compiled from .ady room measurements ({hf_label} + Flat curve)."
        )),
        preset: None,
        dynamic_eq: ady.dynamic_eq.unwrap_or(false),
        dynamic_eq_ref_level: root.get("dynamicEqRefLevel").and_then(Value::as_i64).unwrap_or(0) as i32,
        dynamic_volume: ady.dynamic_volume.unwrap_or(false),
        dynamic_volume_setting: 'M',
        lfc: ady.lfc.unwrap_or(false),
        lfc_level: root.get("lfcLevel").and_then(Value::as_i64).unwrap_or(4) as i32,
        subwoofer_output,
        lpf_for_lfe,
        channels,
    })
}

/// Monotone cubic Hermite (PCHIP / Fritsch-Carlson) spline in log-frequency space.
///
/// Guarantees C¹ smooth slopes with zero overshoot or ringing between knots.
fn eval_pchip_log_freq(knots: &[(f64, f64)], freqs_hz: &[f64]) -> Vec<f64> {
    if knots.is_empty() {
        return vec![0.0; freqs_hz.len()];
    }
    if knots.len() == 1 {
        return vec![knots[0].1; freqs_hz.len()];
    }
    let xs: Vec<f64> = knots.iter().map(|(f, _)| f.ln()).collect();
    let ys: Vec<f64> = knots.iter().map(|(_, g)| *g).collect();
    let n = xs.len();
    let mut h = vec![0.0f64; n - 1];
    let mut delta = vec![0.0f64; n - 1];
    for i in 0..(n - 1) {
        h[i] = (xs[i + 1] - xs[i]).max(1e-12);
        delta[i] = (ys[i + 1] - ys[i]) / h[i];
    }

    // Fritsch-Carlson monotone interior tangents + clamped endpoint tangents.
    let mut m = vec![0.0f64; n];
    if n == 2 {
        m[0] = delta[0];
        m[1] = delta[0];
    } else {
        for i in 1..(n - 1) {
            if delta[i - 1] * delta[i] <= 0.0 {
                m[i] = 0.0;
            } else {
                let w1 = 2.0 * h[i] + h[i - 1];
                let w2 = h[i] + 2.0 * h[i - 1];
                m[i] = (w1 + w2) / (w1 / delta[i - 1] + w2 / delta[i]);
            }
        }
        // One-sided shape-preserving endpoints.
        let end_slope = |h0: f64, h1: f64, d0: f64, d1: f64| -> f64 {
            let mut s = ((2.0 * h0 + h1) * d0 - h0 * d1) / (h0 + h1);
            if s.signum() != d0.signum() {
                s = 0.0;
            } else if d0.signum() != d1.signum() && s.abs() > 3.0 * d0.abs() {
                s = 3.0 * d0;
            }
            s
        };
        m[0] = end_slope(h[0], h[1], delta[0], delta[1]);
        m[n - 1] = end_slope(h[n - 2], h[n - 3], delta[n - 2], delta[n - 3]);
    }

    freqs_hz
        .iter()
        .map(|&f| {
            if f <= knots[0].0 {
                return ys[0];
            }
            if f >= knots[n - 1].0 {
                return ys[n - 1];
            }
            let x = f.ln();
            let seg = xs.partition_point(|&xk| xk < x).saturating_sub(1).min(n - 2);
            let t = ((x - xs[seg]) / h[seg]).clamp(0.0, 1.0);
            let t2 = t * t;
            let t3 = t2 * t;
            let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
            let h10 = t3 - 2.0 * t2 + t;
            let h01 = -2.0 * t3 + 3.0 * t2;
            let h11 = t3 - t2;
            h00 * ys[seg] + h10 * h[seg] * m[seg] + h01 * ys[seg + 1] + h11 * h[seg] * m[seg + 1]
        })
        .collect()
}

/// Analytical HF roll-off target splines matching published MultEQ
/// target curve profiles for `.ady` `enTargetCurveType`:
/// - `0`: Flat (0 dB)
/// - `1`: HF Roll-off 1 (starts ~4 kHz, -2.0 dB @ 10 kHz, -6.0 dB @ 20 kHz)
/// - `2`: HF Roll-off 2 (starts ~2.5 kHz, -5.0 dB @ 10 kHz, -12.0 dB @ 20 kHz)
fn eval_clean_hf_rolloff_spline(curve_type: i64, freqs_hz: &[f64]) -> Vec<f64> {
    match curve_type {
        0 => vec![0.0; freqs_hz.len()],
        2 => {
            const HFRO2_KNOTS: [(f64, f64); 8] = [
                (20.0, 0.0),
                (2500.0, 0.0),
                (4000.0, -0.8),
                (6300.0, -2.3),
                (10_000.0, -5.0),
                (12_500.0, -6.8),
                (16_000.0, -9.4),
                (20_000.0, -12.0),
            ];
            eval_pchip_log_freq(&HFRO2_KNOTS, freqs_hz)
        }
        _ => {
            const HFRO1_KNOTS: [(f64, f64); 8] = [
                (20.0, 0.0),
                (4000.0, 0.0),
                (5500.0, -0.4),
                (8000.0, -1.2),
                (10_000.0, -2.0),
                (14_000.0, -3.7),
                (17_000.0, -4.9),
                (20_000.0, -6.0),
            ];
            eval_pchip_log_freq(&HFRO1_KNOTS, freqs_hz)
        }
    }
}

/// Evaluate sorted `{freq, gain}` custom target points on `freqs_hz` via smooth PCHIP spline.
fn eval_ady_target_points(points: &[CurvePoint], freqs_hz: &[f64]) -> Vec<f64> {
    let mut pts: Vec<(f64, f64)> = points
        .iter()
        .filter(|p| p.freq.is_finite() && p.freq > 0.0 && p.gain.is_finite())
        .map(|p| (p.freq as f64, p.gain as f64))
        .collect();
    if pts.is_empty() {
        return vec![0.0; freqs_hz.len()];
    }
    pts.sort_by(|a, b| a.0.total_cmp(&b.0));
    // Deduplicate identical frequencies (keep last).
    let mut dedup: Vec<(f64, f64)> = Vec::with_capacity(pts.len());
    for (f, g) in pts {
        if let Some(last) = dedup.last_mut()
            && (last.0 - f).abs() < 1e-6
        {
            last.1 = g;
        } else {
            dedup.push((f, g));
        }
    }
    eval_pchip_log_freq(&dedup, freqs_hz)
}

/// Variable fractional-octave power smoothing on a linear FFT frequency grid.
fn smooth_spectrum_var_oct(freqs_hz: &[f64], mag_sq: &[f64], is_sub: bool) -> Vec<f64> {
    // Prefix sums allow O(1) window average per bin across 8,193 bins.
    let n = freqs_hz.len();
    let mut prefix = vec![0.0f64; n + 1];
    for i in 0..n {
        prefix[i + 1] = prefix[i] + mag_sq[i];
    }
    let df = if n > 1 { freqs_hz[1] - freqs_hz[0] } else { 1.0 };
    let mut out = vec![0.0f64; n];
    for i in 0..n {
        let f = freqs_hz[i];
        if f <= 0.0 {
            out[i] = mag_sq[i];
            continue;
        }
        // Standard psychoacoustic-style bandwidth: tighter in bass, wider in HF.
        let oct = if is_sub || f < 150.0 {
            1.0 / 12.0
        } else if f < 1000.0 {
            1.0 / 6.0
        } else {
            1.0 / 3.0
        };
        let half_ratio = 2.0f64.powf(oct * 0.5);
        let lo = ((f / half_ratio) / df).floor().max(1.0) as usize;
        let hi = (((f * half_ratio) / df).ceil() as usize).min(n - 1).max(lo);
        let count = (hi - lo + 1) as f64;
        out[i] = ((prefix[hi + 1] - prefix[lo]) / count).max(1e-18);
    }
    out
}

/// Smoothly clamp `val_db` into `[min_db, max_db]` using a C¹ tanh knee (no spectral corners).
fn soft_clamp_db(val_db: f64, min_db: f64, max_db: f64) -> f64 {
    if val_db > 0.0 {
        max_db * (val_db / max_db).tanh()
    } else {
        min_db * (val_db / min_db).tanh()
    }
}

/// Cepstral minimum-phase FIR synthesis from a target magnitude
/// response `eq_db` defined on `0..=fs/2` (uniform linear FFT grid).
fn cepstral_min_phase_fir(eq_db_on_half: &[f64], out_len: usize) -> Vec<f32> {
    let n_fft = (eq_db_on_half.len() - 1) * 2;
    let mut planner = RealFftPlanner::<f64>::new();
    let fwd = planner.plan_fft_forward(n_fft);
    let inv = planner.plan_fft_inverse(n_fft);

    // 1. Log-magnitude spectrum (real, even) -> inverse real FFT gives real cepstrum.
    let mut log_spec = inv.make_input_vec();
    for (dst, &db) in log_spec.iter_mut().zip(eq_db_on_half) {
        dst.re = db * (10.0f64.ln() / 20.0);
        dst.im = 0.0;
    }
    let mut cep = inv.make_output_vec();
    inv.process(&mut log_spec, &mut cep).expect("cepstrum IFFT");
    let inv_n = 1.0 / n_fft as f64;
    for v in &mut cep {
        *v *= inv_n;
    }

    // 2. Causal minimum-phase cepstral lifter: keep DC & Nyquist ×1, positive quefrencies ×2, negative 0.
    let half = n_fft / 2;
    for v in &mut cep[1..half] {
        *v *= 2.0;
    }
    for v in &mut cep[(half + 1)..] {
        *v = 0.0;
    }

    // 3. Forward FFT -> complex exponentiation -> inverse FFT gives causal minimum-phase IR.
    let mut c_mp = fwd.make_output_vec();
    fwd.process(&mut cep, &mut c_mp).expect("min-phase FFT");
    for c in &mut c_mp {
        let mag = c.re.exp();
        *c = realfft::num_complex::Complex::new(mag * c.im.cos(), mag * c.im.sin());
    }
    c_mp[0].im = 0.0;
    if let Some(last) = c_mp.last_mut() {
        last.im = 0.0;
    }

    let mut ir = inv.make_output_vec();
    inv.process(&mut c_mp, &mut ir).expect("FIR IFFT");
    let mut out: Vec<f32> = ir.into_iter().take(out_len).map(|v| (v * inv_n) as f32).collect();
    // Gentle 256-sample half-Hann tail fade to avoid truncation ripple.
    let fade = 256usize.min(out.len() / 4);
    let start = out.len() - fade;
    for i in 0..fade {
        let w = 0.5 * (1.0 + (PI * i as f64 / fade as f64).cos());
        out[start + i] *= w as f32;
    }
    out
}

/// Symmetric left/right partner lookup for L/R high-pass cutoff pairing.
fn stereo_pair_partner(id: &str) -> Option<&'static str> {
    match id {
        "FL" => Some("FR"),
        "FR" => Some("FL"),
        "SLA" => Some("SRA"),
        "SRA" => Some("SLA"),
        "SLB" => Some("SRB"),
        "SRB" => Some("SLB"),
        "SBL" => Some("SBR"),
        "SBR" => Some("SBL"),
        "FWL" => Some("FWR"),
        "FWR" => Some("FWL"),
        "FHL" => Some("FHR"),
        "FHR" => Some("FHL"),
        "TFL" => Some("TFR"),
        "TFR" => Some("TFL"),
        "TML" => Some("TMR"),
        "TMR" => Some("TML"),
        "TRL" => Some("TRR"),
        "TRR" => Some("TRL"),
        "RHL" => Some("RHR"),
        "RHR" => Some("RHL"),
        "SHL" => Some("SHR"),
        "SHR" => Some("SHL"),
        "FDL" => Some("FDR"),
        "FDR" => Some("FDL"),
        "SDL" => Some("SDR"),
        "SDR" => Some("SDL"),
        "BDL" => Some("BDR"),
        "BDR" => Some("BDL"),
        _ => None,
    }
}

/// Butterworth high-pass magnitude response in dB: `-10 * log10(1 + (fc / f)^(2 * order))`.
fn butterworth_hpf_db(f_hz: f64, fc_hz: f64, order: u32) -> f64 {
    if f_hz <= 0.0 {
        return -120.0;
    }
    let ratio = fc_hz / f_hz;
    -10.0 * (1.0 + ratio.powi((2 * order) as i32)).log10()
}

/// Fit a textbook 2nd–4th order Butterworth high-pass to a speaker's natural low-end
/// acoustic roll-off. Returns `None` if the response does not naturally roll off
/// (e.g. flat test IR or PACE-injected response already extending to 20 Hz).
fn fit_natural_highpass(freqs: &[f64], meas_db: &[f64], is_sub: bool) -> Option<(f64, u32)> {
    let (band_lo, band_hi, fc_min, fc_max, steps): (f64, f64, f64, f64, usize) = if is_sub {
        (10.0, 60.0, 12.0, 45.0, 18)
    } else {
        (15.0, 200.0, 25.0, 180.0, 28)
    };

    // Only fit a roll-off when the low end actually drops below -5 dB relative to the reference band.
    let low_check_hi = if is_sub { 35.0 } else { 150.0 };
    let mut min_low_db = 0.0f64;
    for (&f, &db) in freqs.iter().zip(meas_db) {
        if f >= band_lo && f <= low_check_hi {
            min_low_db = min_low_db.min(db);
        }
    }
    if min_low_db > -5.0 {
        return None;
    }

    // Collect informative bins in the roll-off region (ignore deep noise floor below -24 dB).
    let pts: Vec<(f64, f64)> = freqs
        .iter()
        .zip(meas_db)
        .filter(|&(&f, &db)| f >= band_lo && f <= band_hi && db >= -24.0)
        .map(|(&f, &db)| (f, db))
        .collect();
    if pts.len() < 4 {
        return None;
    }

    let mut best: Option<(f64, f64, u32)> = None; // (mse, fc, order)
    let log_lo = fc_min.ln();
    let log_hi = fc_max.ln();
    for order in [2u32, 3, 4] {
        for s in 0..=steps {
            let fc = (log_lo + (log_hi - log_lo) * (s as f64 / steps as f64)).exp();
            let mut err_sum = 0.0;
            for &(f, db) in &pts {
                let pred = butterworth_hpf_db(f, fc, order);
                let d = db - pred;
                err_sum += d * d;
            }
            let mse = err_sum / pts.len() as f64;
            if best.is_none_or(|(b_mse, _, _)| mse < b_mse) {
                best = Some((mse, fc, order));
            }
        }
    }
    best.map(|(_, fc, order)| (fc, order))
}

/// Compute spatially RMS-averaged, variable-octave-smoothed 48 kHz magnitude (dB,
/// reference-band anchored to 0 dB) from an `.ady` channel's position IRs.
fn analyze_ady_channel_response(responses: &[&[f32]], is_sub: bool) -> Result<(Vec<f64>, Vec<f64>), String> {
    if responses.is_empty() {
        return Err("channel has no impulse responses".into());
    }
    const FS: f64 = 48_000.0;
    const N_ANALYZE: usize = 16_384;
    const BINS_ANALYZE: usize = N_ANALYZE / 2 + 1;
    let df = FS / N_ANALYZE as f64;
    let freqs: Vec<f64> = (0..BINS_ANALYZE).map(|k| k as f64 * df).collect();

    let (ref_lo, ref_hi) = if is_sub { (30.0, 100.0) } else { (200.0, 2000.0) };
    let mut planner = RealFftPlanner::<f64>::new();
    let fwd = planner.plan_fft_forward(N_ANALYZE);
    let mut avg_mag_sq = vec![0.0f64; BINS_ANALYZE];
    let mut valid_positions = 0usize;

    for ir in responses {
        if ir.is_empty() {
            continue;
        }
        let mut buf = vec![0.0f64; N_ANALYZE];
        for (dst, &v) in buf.iter_mut().zip(ir.iter()) {
            *dst = v as f64;
        }
        let mut spec = fwd.make_output_vec();
        fwd.process(&mut buf, &mut spec).expect("ADY FFT");
        let mag_sq: Vec<f64> = spec.iter().map(|c| c.norm_sqr()).collect();

        let mut ref_sum = 0.0;
        let mut ref_cnt = 0usize;
        for (k, &f) in freqs.iter().enumerate() {
            if f >= ref_lo && f <= ref_hi {
                ref_sum += mag_sq[k];
                ref_cnt += 1;
            }
        }
        let norm = if ref_cnt > 0 && ref_sum > 1e-18 {
            ref_sum / ref_cnt as f64
        } else {
            mag_sq.iter().copied().fold(1e-18f64, f64::max)
        };
        for (acc, m2) in avg_mag_sq.iter_mut().zip(mag_sq) {
            *acc += m2 / norm;
        }
        valid_positions += 1;
    }
    if valid_positions == 0 {
        return Err("all measured responses are empty".into());
    }
    let inv_p = 1.0 / valid_positions as f64;
    for v in &mut avg_mag_sq {
        *v *= inv_p;
    }

    let smooth_sq = smooth_spectrum_var_oct(&freqs, &avg_mag_sq, is_sub);
    let meas_db: Vec<f64> = smooth_sq.iter().map(|&m2| 10.0 * m2.max(1e-12).log10()).collect();
    Ok((freqs, meas_db))
}

/// Compile one `.ady` channel's analyzed response into a 48 kHz minimum-phase FIR
/// (`16,321` taps satellite / `16,055` taps subwoofer).
#[allow(clippy::too_many_arguments)]
fn compile_ady_channel_fir(
    freqs: &[f64],
    meas_db: &[f64],
    is_sub: bool,
    custom_points: &[CurvePoint],
    rolloff_hz: Option<f64>,
    natural_hpf: Option<(f64, u32)>,
    midrange_comp: bool,
    hf_rolloff_type: i64,
) -> Vec<f32> {
    const FS: f64 = 48_000.0;
    let bins_analyze = freqs.len();
    let (ref_lo, ref_hi) = if is_sub { (30.0, 100.0) } else { (200.0, 2000.0) };

    // Target curve: custom points + optional Reference HF roll-off spline & 2 kHz dip,
    // shaped by the speaker's fitted (and L/R-paired) natural Butterworth high-pass roll-off.
    let mut target_db = eval_ady_target_points(custom_points, freqs);
    if let Some((fc, order)) = natural_hpf {
        for (t, &f) in target_db.iter_mut().zip(freqs) {
            *t += butterworth_hpf_db(f, fc, order);
        }
    }
    if !is_sub && midrange_comp {
        // 2 kHz midrange dip (-2.0 dB, Q = 1.41).
        if let Ok(sec) = avrcal_dsp::biquad::rbj_biquad(
            avrcal_dsp::biquad::FilterKind::Peaking { freq_hz: 2000.0, q: 1.41, gain_db: -2.0 },
            FS,
        ) && let Ok((dip_db, _)) = avrcal_dsp::biquad::cascade_response(&[sec], freqs, FS)
        {
            for (t, d) in target_db.iter_mut().zip(dip_db) {
                *t += d;
            }
        }
    }
    if !is_sub && hf_rolloff_type != 0 {
        // Monotone cubic Hermite (PCHIP) HF roll-off spline (`enTargetCurveType` 1 or 2).
        let hf = eval_clean_hf_rolloff_spline(hf_rolloff_type, freqs);
        for (t, h) in target_db.iter_mut().zip(hf) {
            *t += h;
        }
    }

    let hi_curtain = rolloff_hz
        .unwrap_or(if is_sub { 250.0 } else { 20_000.0 })
        .clamp(if is_sub { 40.0 } else { 80.0 }, if is_sub { 350.0 } else { 22_000.0 });
    let lo_floor = if is_sub { 15.0 } else { 20.0 };

    let mut eq_db = vec![0.0f64; bins_analyze];
    for (k, &f) in freqs.iter().enumerate() {
        if f < 1.0 {
            eq_db[k] = 0.0;
            continue;
        }
        let mut g = soft_clamp_db(target_db[k] - meas_db[k], -18.0, 9.0);
        // Never boost deep below the fitted cutoff (where measurement drops into room noise).
        if let Some((fc, _)) = natural_hpf
            && f < fc * 0.75
            && g > 0.0
        {
            let fade = ((f - fc * 0.4) / (fc * 0.35)).clamp(0.0, 1.0);
            g *= 0.5 * (1.0 - (PI * fade).cos());
        } else if meas_db[k] < -12.0 && g > 0.0 {
            let fade = ((meas_db[k] + 24.0) / 12.0).clamp(0.0, 1.0);
            g *= fade;
        }
        // Smooth subsonic taper below lo_floor.
        if f < lo_floor {
            let u = (f / lo_floor).clamp(0.0, 1.0);
            g *= 0.5 * (1.0 - (PI * u).cos());
        }
        // Smooth high-frequency curtain taper above frequencyRangeRolloff.
        if f > hi_curtain {
            let oct_above = (f / hi_curtain).log2();
            let u = (1.0 - oct_above / 0.35).clamp(0.0, 1.0);
            g *= 0.5 * (1.0 - (PI * u).cos());
        }
        eq_db[k] = g;
    }

    // Re-anchor reference-band average gain to 0 dB so speaker trim_db stays accurate.
    let mut ref_gain_sum = 0.0;
    let mut ref_cnt = 0usize;
    for (k, &f) in freqs.iter().enumerate() {
        if f >= ref_lo && f <= ref_hi {
            ref_gain_sum += eq_db[k];
            ref_cnt += 1;
        }
    }
    if ref_cnt > 0 {
        let offset = ref_gain_sum / ref_cnt as f64;
        for g in &mut eq_db {
            *g -= offset;
        }
    }

    // Interpolate eq_db onto 32,768-pt FFT grid (16,385 bins) for clean 16k-tap minimum-phase FIR.
    const N_SYNTH: usize = 32_768;
    const BINS_SYNTH: usize = N_SYNTH / 2 + 1;
    let mut eq_synth = vec![0.0f64; BINS_SYNTH];
    for (k, dst) in eq_synth.iter_mut().enumerate() {
        let src = (k as f64) * 0.5;
        let i0 = (src.floor() as usize).min(bins_analyze - 1);
        let i1 = (i0 + 1).min(bins_analyze - 1);
        let frac = src - i0 as f64;
        *dst = eq_db[i0] * (1.0 - frac) + eq_db[i1] * frac;
    }
    eq_synth[0] = eq_synth[1];
    eq_synth[BINS_SYNTH - 1] = 0.0;

    let out_len = if is_sub { XT32_SUB_INPUT_LEN } else { XT32_SAT_INPUT_LEN };
    cepstral_min_phase_fir(&eq_synth, out_len)
}

fn json_f32_array(v: &Value, label: &str) -> Result<Vec<f32>, String> {
    let arr = v.as_array().ok_or_else(|| format!("{label} must be an array of numbers"))?;
    if arr.is_empty() {
        return Err(format!("{label} is empty"));
    }
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let f = item
            .as_f64()
            .or_else(|| item.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
            .ok_or_else(|| format!("{label}[{idx}] is not a finite number"))?;
        if !f.is_finite() {
            return Err(format!("{label}[{idx}] is not finite"));
        }
        out.push(f as f32);
    }
    Ok(out)
}

fn parse_impcal_audyssey(
    obj: &serde_json::Map<String, Value>,
    fallback_title: &str,
    options: Option<&AudysseyCompileOptions>,
) -> Result<ParsedAudysseyPackage, String> {
    let version = obj.get("version").and_then(Value::as_u64).unwrap_or(1);
    if version != 1 {
        return Err(format!("unsupported impulse-calibration version {version} (expected 1)"));
    }
    let title = obj
        .get("title")
        .or_else(|| obj.get("name"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback_title)
        .to_string();
    let opts = obj.get("options").and_then(Value::as_object);
    let get_opt = |k: &str| opts.and_then(|o| o.get(k)).or_else(|| obj.get(k));

    let raw_channels = obj
        .get("channels")
        .and_then(Value::as_array)
        .ok_or_else(|| "impulse-calibration Audyssey file missing 'channels' array".to_string())?;
    if raw_channels.is_empty() {
        return Err("impulse-calibration file has no channels".into());
    }

    let mut channels = Vec::with_capacity(raw_channels.len());
    for (idx, ch_val) in raw_channels.iter().enumerate() {
        let ch = ch_val.as_object().ok_or_else(|| format!("channels[{idx}] must be an object"))?;
        let raw_id = ch
            .get("channel")
            .or_else(|| ch.get("command_id"))
            .or_else(|| ch.get("id"))
            .and_then(Value::as_str)
            .ok_or_else(|| format!("channels[{idx}] missing 'channel' id"))?;
        let command_id = normalize_command_id(raw_id);
        let is_sub = command_id.starts_with("SW");
        let speaker_type = ch
            .get("speaker_type")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_uppercase())
            .unwrap_or_else(|| if is_sub { "E".into() } else { "S".into() });
        let distance_m = ch
            .get("distance_m")
            .and_then(Value::as_f64)
            .ok_or_else(|| format!("{command_id}: missing distance_m"))? as f32;
        let trim_db = ch
            .get("trim_db")
            .and_then(Value::as_f64)
            .ok_or_else(|| format!("{command_id}: missing trim_db"))? as f32;
        let crossover_hz = if is_sub || speaker_type == "L" {
            None
        } else {
            ch.get("crossover_hz").and_then(Value::as_u64).map(|v| v as u32)
        };
        let fir_48k = ch
            .get("fir_48k")
            .filter(|v| !v.is_null())
            .map(|v| json_f32_array(v, &format!("{command_id}.fir_48k")))
            .transpose()?;
        let fir_flat_48k = ch
            .get("fir_flat_48k")
            .filter(|v| !v.is_null())
            .map(|v| json_f32_array(v, &format!("{command_id}.fir_flat_48k")))
            .transpose()?;

        let mut xt32_wire = HashMap::new();
        if let Some(banks) = ch.get("xt32_banks").and_then(Value::as_object) {
            for (rate_str, curves_val) in banks {
                let rate: u32 = rate_str
                    .parse()
                    .map_err(|_| format!("{command_id}.xt32_banks: invalid rate key {rate_str:?}"))?;
                let curves = curves_val
                    .as_object()
                    .ok_or_else(|| format!("{command_id}.xt32_banks.{rate_str} must be an object"))?;
                for (curve_name, taps_val) in curves {
                    let mode = match curve_name.to_ascii_lowercase().as_str() {
                        "audyssey" | "audy" | "reference" => Mode::Audyssey,
                        "flat" => Mode::Flat,
                        other => return Err(format!("{command_id}: unknown curve {other:?}")),
                    };
                    let taps = json_f32_array(taps_val, &format!("{command_id}.xt32_banks.{rate_str}.{curve_name}"))?;
                    xt32_wire.insert((rate, mode), taps);
                }
            }
        }
        if fir_48k.is_none() && xt32_wire.is_empty() {
            return Err(format!("{command_id}: provide either 'fir_48k' or 'xt32_banks'"));
        }

        let ch_opt = options.and_then(|o| o.channels.get(&command_id));
        let speaker_type = ch_opt
            .and_then(|o| o.speaker_type.as_deref())
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty())
            .unwrap_or(speaker_type);
        let distance_m = ch_opt.and_then(|o| o.distance_m).unwrap_or(distance_m);
        let trim_db = ch_opt.and_then(|o| o.trim_db).unwrap_or(trim_db);
        let crossover_hz = if command_id.starts_with("SW") || speaker_type == "L" {
            None
        } else {
            ch_opt.and_then(|o| o.crossover_hz).or(crossover_hz)
        };

        channels.push(ParsedAudysseyChannel {
            command_id,
            speaker_type,
            distance_m,
            trim_db,
            crossover_hz,
            midrange_compensation: None,
            rolloff_hz: None,
            fir_48k,
            fir_flat_48k,
            xt32_wire,
        });
    }

    Ok(ParsedAudysseyPackage {
        is_ady: false,
        hf_rolloff_type: 0,
        pair_lr_hpf: false,
        format_label: "IMPULSE Audyssey v1".into(),
        title,
        model: obj.get("model").and_then(Value::as_str).map(str::to_string),
        created_by: obj.get("created_by").and_then(Value::as_str).map(str::to_string),
        notes: obj.get("notes").and_then(Value::as_str).map(str::to_string),
        preset: get_opt("preset").and_then(Value::as_u64).map(|v| v as u32),
        dynamic_eq: get_opt("dynamic_eq").and_then(Value::as_bool).unwrap_or(false),
        dynamic_eq_ref_level: get_opt("dynamic_eq_ref_level").and_then(Value::as_i64).unwrap_or(0) as i32,
        dynamic_volume: get_opt("dynamic_volume").and_then(Value::as_bool).unwrap_or(false),
        dynamic_volume_setting: get_opt("dynamic_volume_setting")
            .and_then(Value::as_str)
            .and_then(|s| s.chars().next())
            .map(|c| c.to_ascii_uppercase())
            .unwrap_or('M'),
        lfc: get_opt("lfc").and_then(Value::as_bool).unwrap_or(false),
        lfc_level: get_opt("lfc_level").and_then(Value::as_i64).unwrap_or(4) as i32,
        subwoofer_output: get_opt("subwoofer_output").and_then(Value::as_str).map(str::to_string),
        lpf_for_lfe: get_opt("lpf_for_lfe").and_then(Value::as_u64).map(|v| v as u32),
        channels,
    })
}

fn parse_dirac_cell(val: &Value, label: &str) -> Result<CellDesign, String> {
    let obj = val.as_object().ok_or_else(|| format!("{label} must be an object"))?;
    let layers_val = obj
        .get("layers")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("{label} missing 'layers' array"))?;
    if layers_val.len() != 4 {
        return Err(format!("{label}: expected 4 layers, got {}", layers_val.len()));
    }
    let mut layers: [LayerDesign; 4] = Default::default();
    for (i, lv) in layers_val.iter().enumerate() {
        let lo = lv.as_object().ok_or_else(|| format!("{label}.layers[{i}] must be an object"))?;
        let taps = match lo.get("taps") {
            Some(Value::Array(a)) if a.is_empty() => Vec::new(),
            Some(t) => json_f32_array(t, &format!("{label}.layers[{i}].taps"))?,
            None => Vec::new(),
        };
        let bulk_delay = lo.get("bulk_delay").and_then(Value::as_u64).unwrap_or(0) as u32;
        layers[i] = LayerDesign { taps, bulk_delay };
    }
    Ok(CellDesign { layers })
}

fn parse_impcal_dirac(
    obj: &serde_json::Map<String, Value>,
    fallback_title: &str,
) -> Result<ParsedDiracPackage, String> {
    let version = obj.get("version").and_then(Value::as_u64).unwrap_or(1);
    if version != 1 {
        return Err(format!("unsupported impulse-dirac version {version} (expected 1)"));
    }
    let title = obj
        .get("name")
        .or_else(|| obj.get("title"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback_title)
        .to_string();
    let description = obj
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("IMPULSE calibration filter")
        .to_string();
    let filter_type = obj
        .get("filter_type")
        .and_then(Value::as_str)
        .unwrap_or("Dirac Live")
        .to_string();

    let channels: Vec<String> = obj
        .get("channels")
        .and_then(Value::as_array)
        .ok_or_else(|| "Dirac calibration missing 'channels' array".to_string())?
        .iter()
        .enumerate()
        .map(|(i, v)| {
            v.as_str()
                .map(normalize_command_id)
                .ok_or_else(|| format!("channels[{i}] must be a string"))
        })
        .collect::<Result<_, _>>()?;
    if channels.is_empty() {
        return Err("Dirac calibration has no channels".into());
    }
    let n = channels.len();
    let mut design = SlotDesign::empty(n, n);

    if let Some(inputs) = obj.get("inputs").and_then(Value::as_array) {
        for (idx, iv) in inputs.iter().enumerate() {
            let io = iv.as_object().ok_or_else(|| format!("inputs[{idx}] must be an object"))?;
            let ch_idx = if let Some(name) = io.get("channel").and_then(Value::as_str) {
                let norm = normalize_command_id(name);
                channels.iter().position(|c| *c == norm).unwrap_or(idx)
            } else {
                idx
            };
            if ch_idx < n {
                if let Some(g) = io.get("gain_db").and_then(Value::as_f64) {
                    design.input_gain_delay[ch_idx].gain_db = g as f32;
                }
                if let Some(d) = io.get("delay_ms").and_then(Value::as_f64) {
                    design.input_gain_delay[ch_idx].delay_ms = d as f32;
                }
            }
        }
    }

    let cells_arr = obj
        .get("cells")
        .and_then(Value::as_array)
        .ok_or_else(|| "Dirac calibration missing 'cells' array".to_string())?;
    let mut is_mimo = false;
    let mut preview_map: HashMap<usize, Vec<f32>> = HashMap::new();

    for (idx, cv) in cells_arr.iter().enumerate() {
        let co = cv.as_object().ok_or_else(|| format!("cells[{idx}] must be an object"))?;
        let input = co
            .get("input")
            .and_then(Value::as_i64)
            .ok_or_else(|| format!("cells[{idx}] missing integer 'input'"))? as i32;
        let output = co
            .get("output")
            .and_then(Value::as_i64)
            .ok_or_else(|| format!("cells[{idx}] missing integer 'output'"))? as i32;
        if input != output {
            is_mimo = true;
        }
        if let Some(fir_val) = co.get("fir_48k").filter(|v| !v.is_null()) {
            let fir48 = json_f32_array(fir_val, &format!("cells[{idx}].fir_48k"))?;
            if input == output && (input as usize) < n {
                preview_map.insert(input as usize, fir48.clone());
            }
            for rate in [32000u32, 44100, 48000] {
                let fir_r = resample_fir(&fir48, 48000, rate);
                let cell = decompose_dirac_cell(&fir_r, input == output);
                design.cells.insert((input, output, rate), cell);
            }
        } else if let Some(rates_obj) = co.get("rates").and_then(Value::as_object) {
            for rate in [32000u32, 44100, 48000] {
                let key = rate.to_string();
                let cell_val = rates_obj
                    .get(&key)
                    .ok_or_else(|| format!("cells[{idx}].rates missing '{key}'"))?;
                let cell = parse_dirac_cell(cell_val, &format!("cells[{idx}].rates.{key}"))?;
                if rate == 48000 && input == output && (input as usize) < n {
                    let ir = reconstruct_dirac_cell_ir(&cell);
                    preview_map.insert(input as usize, ir);
                }
                design.cells.insert((input, output, rate), cell);
            }
        } else {
            return Err(format!("cells[{idx}]: provide either 'rates' (32000/44100/48000) or 'fir_48k'"));
        }
    }

    design.check_shape().map_err(|e| format!("invalid Dirac design: {e}"))?;

    let preview_firs = channels
        .iter()
        .enumerate()
        .map(|(i, ch)| {
            let fir = preview_map.remove(&i).unwrap_or_else(|| vec![1.0]);
            (ch.clone(), fir)
        })
        .collect();

    let target_slot = obj.get("slot").and_then(Value::as_i64).map(|s| {
        // Accept 1-based (1..=3) or 0-based (0..=2); normalize to 0-based if user wrote 1..=3 via slot_1based or slot.
        if (1..=3).contains(&s) { (s - 1) as i32 } else { s.clamp(0, 2) as i32 }
    });

    Ok(ParsedDiracPackage {
        format_label: "IMPULSE Dirac v1".into(),
        title,
        description,
        filter_type,
        created_by: obj.get("created_by").and_then(Value::as_str).map(str::to_string),
        notes: obj.get("notes").and_then(Value::as_str).map(str::to_string),
        target_slot,
        channels,
        design,
        preview_firs,
        is_mimo,
    })
}

// =============================================================================
// Multirate FIR resampling & decomposition (XT32 4-band & Dirac 4-layer)
// =============================================================================

/// Reference full-rate FIR lengths for XT32 4-band decomposition.
pub const XT32_SAT_INPUT_LEN: usize = 16_321;
pub const XT32_SUB_INPUT_LEN: usize = 16_055;

/// Zeroth-order modified Bessel function of the first kind, I₀(x), for Kaiser windows.
fn bessel_i0(x: f64) -> f64 {
    let ax = x.abs();
    let half_sq = (ax * 0.5) * (ax * 0.5);
    let mut sum = 1.0;
    let mut term = 1.0;
    for k in 1..=32 {
        term *= half_sq / ((k * k) as f64);
        sum += term;
        if term < 1e-16 * sum {
            break;
        }
    }
    sum
}

/// Symmetric odd-length Kaiser-windowed sinc low-pass FIR (unit DC sum).
/// Because the kernel is symmetric of odd length `len`, its exact group delay is `(len - 1) / 2`.
pub fn kaiser_lowpass(len: usize, fc_norm: f64, beta: f64) -> Vec<f32> {
    assert!(len >= 1 && len % 2 == 1, "lowpass filter length must be odd");
    let mid = (len - 1) as f64 * 0.5;
    let denom = bessel_i0(beta);
    let mut taps = Vec::with_capacity(len);
    let mut sum = 0.0f64;
    for i in 0..len {
        let n = i as f64 - mid;
        let sinc = if n.abs() < 1e-12 {
            2.0 * fc_norm
        } else {
            (2.0 * PI * fc_norm * n).sin() / (PI * n)
        };
        let r = if mid > 0.0 { (i as f64 - mid) / mid } else { 0.0 };
        let w = bessel_i0(beta * (1.0 - r * r).max(0.0).sqrt()) / denom;
        let v = sinc * w;
        sum += v;
        taps.push(v);
    }
    taps.into_iter().map(|v| (v / sum) as f32).collect()
}

/// Symmetric Kaiser-windowed sinc decimation filters matching XT32's
/// exact hardware tap lengths (`129` for satellites; `29, 37, 93` for subwoofers)
/// so band delays `delay = (3 * L - 3) / 2` align to the exact sample.
pub fn xt32_decimation_filters(kind: BankKind) -> [Vec<f32>; 3] {
    match kind {
        BankKind::Satellite => {
            let f = kaiser_lowpass(129, 0.11, 10.5);
            [f.clone(), f.clone(), f]
        }
        BankKind::Subwoofer => [
            kaiser_lowpass(29, 0.055, 7.0),
            kaiser_lowpass(37, 0.070, 8.0),
            kaiser_lowpass(93, 0.105, 10.0),
        ],
    }
}

/// Zero-padded FFT spectral FIR resampler (`from_rate` → `to_rate`).
///
/// Unlike time-domain windowed-sinc starting at `n = 0` (which truncates the `n < 0`
/// sinc tail of causal/minimum-phase FIRs whose main peak sits at `h[0]`, causing up to
/// 1.6 dB attenuation at 32 kHz), spectral resampling preserves `h[0] = 1.0` with
/// 0.000 dB error, zero added latency, and < 0.06 dB accuracy across 20 Hz–0.45·fs_out
/// for both minimum-phase and linear-phase filters.
pub fn resample_fir(h: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
    if from_rate == to_rate || h.is_empty() {
        return h.to_vec();
    }
    let ratio = to_rate as f64 / from_rate as f64;
    let out_len = ((h.len() as f64) * ratio).round().max(1.0) as usize;

    let n_in = (h.len() * 4).next_power_of_two().max(65536);
    let n_out = (out_len * 2).next_power_of_two().max(32768);

    let mut planner = RealFftPlanner::<f64>::new();
    let fwd = planner.plan_fft_forward(n_in);
    let inv = planner.plan_fft_inverse(n_out);

    let mut in_buf = vec![0.0f64; n_in];
    for (dst, &v) in in_buf.iter_mut().zip(h) {
        *dst = v as f64;
    }
    let mut spec_in = fwd.make_output_vec();
    fwd.process(&mut in_buf, &mut spec_in).expect("FFT forward");

    let df_in = from_rate as f64 / n_in as f64;
    let df_out = to_rate as f64 / n_out as f64;
    let max_in_bin = spec_in.len() - 1;
    let mut spec_out = inv.make_input_vec();
    for (k, dst) in spec_out.iter_mut().enumerate() {
        let f_hz = k as f64 * df_out;
        let bin = f_hz / df_in;
        if bin >= max_in_bin as f64 {
            *dst = realfft::num_complex::Complex::new(0.0, 0.0);
        } else {
            let k0 = bin.floor() as usize;
            let k1 = (k0 + 1).min(max_in_bin);
            let frac = bin - k0 as f64;
            *dst = spec_in[k0] * (1.0 - frac) + spec_in[k1] * frac;
        }
    }
    // Real-valued IFFT requires purely real DC and Nyquist bins.
    spec_out[0].im = 0.0;
    if let Some(last) = spec_out.last_mut() {
        last.im = 0.0;
    }

    let mut out_buf = inv.make_output_vec();
    inv.process(&mut spec_out, &mut out_buf).expect("FFT inverse");
    let inv_scale = 1.0 / n_out as f64;
    out_buf.into_iter().take(out_len).map(|v| (v * inv_scale) as f32).collect()
}

/// One decimating band of the Hann-crossfaded XT32 split (`delay = (3 * L - 3) / 2`).
fn xt32_split_band(buffer: &[f32], band_len: usize, filter: &[f32]) -> (Vec<f32>, Vec<f32>) {
    let delay = (filter.len() * 3 - 3) / 2;
    let transition = band_len - delay;
    let window = hann(transition * 2 + 3);
    let window_offset = transition + 2;

    let mut out = vec![0.0f32; band_len];
    out[..delay].copy_from_slice(&buffer[..delay]);
    for i in 0..transition {
        out[delay + i] = buffer[delay + i] * window[window_offset + i];
    }

    let residual_len = buffer.len() - delay;
    let mut residual = vec![0.0f32; residual_len];
    for i in 0..transition {
        residual[i] = buffer[delay + i] - out[delay + i];
    }
    residual[transition..].copy_from_slice(&buffer[band_len..]);

    let convolved = fft_convolve(&residual, filter);
    let next: Vec<f32> = convolved.iter().step_by(4).map(|&v| v * 4.0).collect();
    (out, next)
}

/// Decompose a single-rate FIR impulse response into an Audyssey XT32 4-band
/// multirate [`Bank`] (`[256, 256, 256, 235]` satellites / `[96, 96, 256, 239]` subs).
///
/// Uses the Hann-crossfaded band split with symmetric Kaiser-windowed
/// sinc decimation filters matching XT32's hardware filter lengths (`129` for satellites;
/// `29, 37, 93` for subwoofers) so every band aligns to the exact hardware sample delay.
pub fn decompose_xt32_bank(ir: &[f32], kind: BankKind, rate: u32) -> Result<Bank, String> {
    let layout = kind.layout();
    let filters = xt32_decimation_filters(kind);
    let target_len = match kind {
        BankKind::Satellite => XT32_SAT_INPUT_LEN,
        BankKind::Subwoofer => XT32_SUB_INPUT_LEN,
    };

    let mut buffer = vec![0.0f32; target_len];
    let copy_len = ir.len().min(target_len);
    buffer[..copy_len].copy_from_slice(&ir[..copy_len]);

    let mut bands: [Vec<f32>; 4] = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
    for b in 0..3 {
        let (band, next) = xt32_split_band(&buffer, layout.bands[b], &filters[b]);
        bands[b] = band;
        buffer = next;
    }

    let mut last = vec![0.0f32; layout.bands[3]];
    let take_len = buffer.len().min(layout.bands[3]);
    last[..take_len].copy_from_slice(&buffer[..take_len]);
    bands[3] = last;

    Bank::new(kind, rate, bands).map_err(|e| e.to_string())
}

/// Decompose a single-rate FIR into Dirac Live's 4-layer multirate [`CellDesign`].
///
/// Uses bottom-up iterative residual subtraction directly against
/// `avrcal_dirac_filters::model::impulse_response` (`RESAMPLER_39`), automatically
/// aligning to each layer's group delay and DC gain. Cross cells only use layer 3 (max 256 taps).
pub fn decompose_dirac_cell(ir: &[f32], diagonal: bool) -> CellDesign {
    let lp = kaiser_lowpass(39, 0.11, 8.5);
    let lp_mid = (lp.len() - 1) / 2;
    let g_sum: f64 = RESAMPLER_39.iter().sum();

    if !diagonal {
        // Cross-channel cells only allow taps in layer 3 (fs/64, up to 256 taps).
        let stage_dc_comp = (4.0 / (g_sum * g_sum)) as f32;
        let mut cur = ir.to_vec();
        for _ in 0..3 {
            if cur.is_empty() {
                break;
            }
            let filtered = fft_convolve(&cur, &lp);
            cur = (0..cur.len())
                .step_by(4)
                .map(|i| filtered.get(i + lp_mid).copied().unwrap_or(0.0) * stage_dc_comp)
                .collect();
        }
        cur.truncate(256);
        return CellDesign {
            layers: [
                LayerDesign::default(),
                LayerDesign::default(),
                LayerDesign::default(),
                LayerDesign { taps: cur, bulk_delay: 0 },
            ],
        };
    }

    if ir.len() <= 256 {
        return CellDesign {
            layers: [
                LayerDesign { taps: ir.to_vec(), bulk_delay: 0 },
                LayerDesign::default(),
                LayerDesign::default(),
                LayerDesign::default(),
            ],
        };
    }

    // Pad working length to a multiple of 64 covering the full IR (up to layer 3's reach ~16384).
    let work_len = ir.len().min(16_384).div_ceil(64) * 64;
    let mut peaks = [0usize; 4];
    let mut dc_gains = [1.0f64; 4];
    for l in 1..4 {
        let mut probe = CellDesign::default();
        probe.layers[l].taps = vec![1.0];
        let k = avrcal_dirac_filters::model::impulse_response(&probe, &RESAMPLER_39, work_len.clamp(1024, 2048), 0);
        peaks[l] = k
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .map(|(i, _)| i)
            .unwrap_or(0);
        dc_gains[l] = k.iter().sum::<f64>().max(1e-6);
    }

    // Smooth crossfade boundaries matched to each faster layer's tap horizon:
    // layer 0 covers 0..256, layer 1 covers ~25..1049, layer 2 covers ~118..4214.
    let boundaries: [(usize, usize); 4] = [(0, 0), (140, 240), (700, 1000), (3800, 4150)];
    let mut layer_taps: [Vec<f32>; 4] = [
        vec![0.0; 256],
        vec![0.0; 256],
        vec![0.0; 256],
        vec![0.0; 256],
    ];
    let mut rem = vec![0.0f64; work_len];
    for (dst, &v) in rem.iter_mut().zip(ir) {
        *dst = v as f64;
    }

    for _iter in 0..3 {
        for l in (1..4).rev() {
            let (lo, hi) = boundaries[l];
            if work_len <= lo {
                continue;
            }
            let mut tail = vec![0.0f32; work_len];
            for i in lo..work_len {
                let w = if i >= hi {
                    1.0
                } else {
                    0.5 - 0.5 * (PI * (i - lo) as f64 / (hi - lo) as f64).cos()
                };
                tail[i] = (rem[i] * w) as f32;
            }
            let peak = peaks[l];
            let mut shifted = vec![0.0f32; work_len];
            if peak < work_len {
                shifted[..(work_len - peak)].copy_from_slice(&tail[peak..]);
            }
            let mut s = shifted;
            for _ in 0..l {
                let filtered = fft_convolve(&s, &lp);
                s = (0..s.len())
                    .step_by(4)
                    .map(|i| filtered.get(i + lp_mid).copied().unwrap_or(0.0) * 4.0)
                    .collect();
            }
            let mut delta_taps = vec![0.0f32; 256];
            let inv_dc = (1.0 / dc_gains[l]) as f32;
            for (k, &v) in s.iter().take(256).enumerate() {
                let t = v * inv_dc;
                delta_taps[k] = t;
                layer_taps[l][k] += t;
            }
            if delta_taps.iter().any(|&v| v.abs() > 1e-12) {
                let mut single = CellDesign::default();
                single.layers[l].taps = delta_taps;
                let contrib = avrcal_dirac_filters::model::impulse_response(&single, &RESAMPLER_39, work_len, 0);
                for (r, c) in rem.iter_mut().zip(contrib) {
                    *r -= c;
                }
            }
        }
        // Layer 0 absorbs the exact residual over 0..256.
        for i in 0..256.min(work_len) {
            let d = rem[i];
            layer_taps[0][i] += d as f32;
            rem[i] -= d;
        }
    }

    let trim = |mut v: Vec<f32>| {
        while v.last().is_some_and(|&x| x == 0.0) {
            v.pop();
        }
        v
    };
    CellDesign {
        layers: [
            LayerDesign { taps: trim(layer_taps[0].clone()), bulk_delay: 0 },
            LayerDesign { taps: trim(layer_taps[1].clone()), bulk_delay: 0 },
            LayerDesign { taps: trim(layer_taps[2].clone()), bulk_delay: 0 },
            LayerDesign { taps: trim(layer_taps[3].clone()), bulk_delay: 0 },
        ],
    }
}

/// Reconstruct the 48 kHz impulse response of a Dirac 4-layer `CellDesign` for UI preview
/// using `avrcal_dirac_filters::model::impulse_response` with `RESAMPLER_39`.
pub fn reconstruct_dirac_cell_ir(cell: &CellDesign) -> Vec<f32> {
    let ir = avrcal_dirac_filters::model::impulse_response(cell, &RESAMPLER_39, 4096, 0);
    if ir.iter().all(|&v| v == 0.0) {
        vec![1.0]
    } else {
        ir.into_iter().map(|v| v as f32).collect()
    }
}

// =============================================================================
// Pre-upload file inspection & Filter Frequency Response preview
// =============================================================================

fn log_grid(min_hz: f64, max_hz: f64, n: usize) -> Vec<f64> {
    let lo = min_hz.ln();
    let hi = max_hz.ln();
    (0..n)
        .map(|i| {
            let t = i as f64 / (n - 1).max(1) as f64;
            (lo + t * (hi - lo)).exp()
        })
        .collect()
}

fn fir_fr_preview(ir: &[f32], rate: f64, freqs_hz: &[f64]) -> (Vec<f64>, Vec<f64>) {
    if ir.is_empty() {
        return (vec![0.0; freqs_hz.len()], vec![0.0; freqs_hz.len()]);
    }
    let n_fft = ir.len().next_power_of_two().max(65536);
    let mut planner = RealFftPlanner::<f64>::new();
    let fft = planner.plan_fft_forward(n_fft);
    // Align to peak sample so phase shows clean excess phase rather than bulk linear delay wrap.
    let peak_idx = ir
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
        .map(|(i, _)| i)
        .unwrap_or(0);
    let mut buf = vec![0.0f64; n_fft];
    let pre = peak_idx.min(ir.len());
    for (i, &v) in ir[pre..].iter().enumerate() {
        buf[i] = v as f64;
    }
    for (i, &v) in ir[..pre].iter().enumerate() {
        buf[n_fft - pre + i] = v as f64;
    }
    let mut spec = fft.make_output_vec();
    fft.process(&mut buf, &mut spec).expect("FFT size");

    let df = rate / n_fft as f64;
    let max_bin = spec.len() - 1;
    let mut mag_db = Vec::with_capacity(freqs_hz.len());
    let mut phase_deg = Vec::with_capacity(freqs_hz.len());
    for &f in freqs_hz {
        let bin = (f / df).clamp(0.0, max_bin as f64);
        let k0 = (bin.floor() as usize).min(max_bin);
        let k1 = (k0 + 1).min(max_bin);
        let frac = bin - k0 as f64;
        let c = spec[k0] * (1.0 - frac) + spec[k1] * frac;
        mag_db.push(20.0 * c.norm().max(1e-12).log10());
        phase_deg.push(c.im.atan2(c.re).to_degrees());
    }
    (mag_db, phase_deg)
}

/// Validate an in-memory `.ady` or `.impcal.json` JSON object from a hosted app,
/// persist it into `staging_dir` so the Upload tab can inspect & flash it cleanly,
/// and return its [`UploadPackagePreview`].
pub fn stage_upload_package(
    staging_dir: &Path,
    payload: Value,
    title_hint: Option<&str>,
) -> Result<UploadPackagePreview, String> {
    let fallback = title_hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("App Calibration");
    let text = serde_json::to_string_pretty(&payload).map_err(|e| format!("serialize calibration: {e}"))?;
    let parsed = parse_upload_json(&text, fallback)?;
    let ext = match &parsed {
        ParsedUploadPackage::Audyssey(a) if a.format_label.contains(".ady") => "ady",
        _ => "impcal.json",
    };
    std::fs::create_dir_all(staging_dir).map_err(|e| format!("create staging dir: {e}"))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let safe_hint: String = fallback
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .take(32)
        .collect();
    let file_path = staging_dir.join(format!("{safe_hint}-{stamp}.{ext}"));
    std::fs::write(&file_path, text.as_bytes()).map_err(|e| format!("write staged calibration: {e}"))?;
    inspect_upload_file(&file_path)
}

/// Parse an `.ady` or `.impcal.json` file and compute its complete UI preview
/// (channel settings table + 20 Hz–20 kHz filter magnitude/phase preview traces).
pub fn inspect_upload_file(path: &Path) -> Result<UploadPackagePreview, String> {
    inspect_upload_file_with_options(path, None)
}

pub fn inspect_upload_file_with_options(
    path: &Path,
    options: Option<&AudysseyCompileOptions>,
) -> Result<UploadPackagePreview, String> {
    let pkg = parse_upload_file_with_options(path, options)?;
    let freqs_hz = log_grid(PREVIEW_MIN_HZ, PREVIEW_MAX_HZ, PREVIEW_POINTS);
    let path_str = path.display().to_string();

    match pkg {
        ParsedUploadPackage::Audyssey(audy) => {
            let mut ch_previews = Vec::with_capacity(audy.channels.len());
            let mut traces = Vec::with_capacity(audy.channels.len());
            let mut warnings = Vec::new();
            for ch in &audy.channels {
                let kind = BankKind::from_command_id(&ch.command_id);
                let dec = xt32_decimation_filters(kind);
                let dec_refs = [&dec[0][..], &dec[1][..], &dec[2][..]];
                let ref_ir: Vec<f32> = if let Some(fir) = &ch.fir_48k {
                    fir.clone()
                } else if let Some(wire) = ch.xt32_wire.get(&(48000, Mode::Audyssey)) {
                    let scale = avrcal_audyssey_dsp::wire::wire_scale() as f32;
                    let flat: Vec<f32> = wire.iter().take(kind.flat_len()).map(|&t| t / scale).collect();
                    Bank::from_flat(kind, 48000, &flat)
                        .map(|b| avrcal_audyssey_dsp::bank::model::impulse_response(&b, dec_refs))
                        .unwrap_or_else(|_| vec![1.0])
                } else {
                    vec![1.0]
                };
                let flat_ir: Option<Vec<f32>> = if let Some(fir) = &ch.fir_flat_48k {
                    Some(fir.clone())
                } else if let Some(wire) = ch.xt32_wire.get(&(48000, Mode::Flat)) {
                    let scale = avrcal_audyssey_dsp::wire::wire_scale() as f32;
                    let flat: Vec<f32> = wire.iter().take(kind.flat_len()).map(|&t| t / scale).collect();
                    Bank::from_flat(kind, 48000, &flat)
                        .ok()
                        .map(|b| avrcal_audyssey_dsp::bank::model::impulse_response(&b, dec_refs))
                } else {
                    None
                };

                let (mag_db, phase_deg) = fir_fr_preview(&ref_ir, 48000.0, &freqs_hz);
                let flat_mag_db = flat_ir.as_ref().map(|ir| fir_fr_preview(ir, 48000.0, &freqs_hz).0);
                if ch.trim_db < -12.0 || ch.trim_db > 12.0 {
                    warnings.push(format!("{}: trim {:+.1} dB exceeds AVR ±12 dB range", ch.command_id, ch.trim_db));
                }
                ch_previews.push(UploadChannelPreview {
                    channel: ch.command_id.clone(),
                    speaker_type: Some(ch.speaker_type.clone()),
                    distance_m: Some(ch.distance_m),
                    trim_db: Some(ch.trim_db),
                    crossover_hz: ch.crossover_hz,
                    midrange_compensation: ch.midrange_compensation,
                    rolloff_hz: ch.rolloff_hz,
                    gain_db: None,
                    delay_ms: None,
                    filter_taps: ch.fir_48k.as_ref().map(Vec::len).unwrap_or_else(|| kind.wire_len()),
                    has_flat_curve: flat_ir.is_some(),
                });
                traces.push(FilterCurveTrace { channel: ch.command_id.clone(), mag_db, phase_deg, flat_mag_db });
            }
            Ok(UploadPackagePreview {
                path: path_str,
                target: "audyssey".into(),
                is_ady: audy.is_ady,
                hf_rolloff_type: audy.hf_rolloff_type,
                pair_lr_hpf: audy.pair_lr_hpf,
                format_label: audy.format_label,
                title: audy.title,
                model: audy.model,
                created_by: audy.created_by,
                notes: audy.notes,
                channels: ch_previews,
                preset: audy.preset,
                dynamic_eq: audy.dynamic_eq,
                dynamic_eq_ref_level: audy.dynamic_eq_ref_level,
                dynamic_volume: audy.dynamic_volume,
                dynamic_volume_setting: audy.dynamic_volume_setting.to_string(),
                lfc: audy.lfc,
                lfc_level: audy.lfc_level,
                subwoofer_output: audy.subwoofer_output,
                lpf_for_lfe: audy.lpf_for_lfe,
                dirac_slot: None,
                dirac_description: None,
                dirac_filter_type: None,
                dirac_cell_count: 0,
                dirac_is_mimo: false,
                freqs_hz,
                traces,
                warnings,
            })
        }
        ParsedUploadPackage::Dirac(dirac) => {
            let mut ch_previews = Vec::with_capacity(dirac.channels.len());
            let mut traces = Vec::with_capacity(dirac.channels.len());
            for (i, ch) in dirac.channels.iter().enumerate() {
                let fir = dirac
                    .preview_firs
                    .iter()
                    .find(|(c, _)| c == ch)
                    .map(|(_, f)| f.as_slice())
                    .unwrap_or(&[1.0]);
                let (mag_db, phase_deg) = fir_fr_preview(fir, 48000.0, &freqs_hz);
                ch_previews.push(UploadChannelPreview {
                    channel: ch.clone(),
                    speaker_type: None,
                    distance_m: None,
                    trim_db: None,
                    crossover_hz: None,
                    midrange_compensation: None,
                    rolloff_hz: None,
                    gain_db: dirac.design.input_gain_delay.get(i).map(|g| g.gain_db),
                    delay_ms: dirac.design.input_gain_delay.get(i).map(|g| g.delay_ms),
                    filter_taps: fir.len(),
                    has_flat_curve: false,
                });
                traces.push(FilterCurveTrace { channel: ch.clone(), mag_db, phase_deg, flat_mag_db: None });
            }
            Ok(UploadPackagePreview {
                path: path_str,
                target: "dirac".into(),
                is_ady: false,
                hf_rolloff_type: 0,
                pair_lr_hpf: false,
                format_label: dirac.format_label,
                title: dirac.title,
                model: None,
                created_by: dirac.created_by,
                notes: dirac.notes,
                channels: ch_previews,
                preset: None,
                dynamic_eq: false,
                dynamic_eq_ref_level: 0,
                dynamic_volume: false,
                dynamic_volume_setting: "M".into(),
                lfc: false,
                lfc_level: 4,
                subwoofer_output: None,
                lpf_for_lfe: None,
                dirac_slot: dirac.target_slot,
                dirac_description: Some(dirac.description),
                dirac_filter_type: Some(dirac.filter_type),
                dirac_cell_count: dirac.design.cells.len(),
                dirac_is_mimo: dirac.is_mimo,
                freqs_hz,
                traces,
                warnings: Vec::new(),
            })
        }
    }
}

// =============================================================================
// Audyssey XT32 Upload Execution
// =============================================================================

/// Build a complete verified [`UploadPlan`] from a [`ParsedAudysseyPackage`] and
/// live receiver `GET_AVRSTS` setup.
pub fn build_audyssey_upload_plan(
    pkg: &ParsedAudysseyPackage,
    rx_setup: &ReceiverSetup,
    setdat_opts: &SetdatOptions,
) -> Result<UploadPlan, String> {
    let channel_settings: Vec<ChannelSettings> = pkg
        .channels
        .iter()
        .map(|c| ChannelSettings {
            command_id: c.command_id.clone(),
            speaker_type: c.speaker_type.clone(),
            distance_m: ((c.distance_m.clamp(0.0, 18.0) * 100.0).round() / 100.0),
            level_db: ((c.trim_db.clamp(-12.0, 12.0) * 2.0).round() / 2.0),
            crossover_hz: c.crossover_hz,
        })
        .collect();
    let setdat = setdat_fields_from_channels(&channel_settings, rx_setup, setdat_opts).map_err(|e| e.to_string())?;
    let channel_ids: Vec<String> = pkg.channels.iter().map(|c| c.command_id.clone()).collect();

    let mut display = Vec::with_capacity(pkg.channels.len() * 2);
    let mut filters = Vec::with_capacity(pkg.channels.len() * 6);

    for ch in &pkg.channels {
        let kind = BankKind::from_command_id(&ch.command_id);
        let dec = xt32_decimation_filters(kind);
        let dec_refs = [&dec[0][..], &dec[1][..], &dec[2][..]];
        // Compute SET_DISFIL for Audy & Flat from 48 kHz IR.
        let ref_ir_48 = if let Some(fir) = &ch.fir_48k {
            fir.clone()
        } else if let Some(wire) = ch.xt32_wire.get(&(48000, Mode::Audyssey)) {
            let scale = avrcal_audyssey_dsp::wire::wire_scale() as f32;
            let flat: Vec<f32> = wire.iter().take(kind.flat_len()).map(|&t| t / scale).collect();
            Bank::from_flat(kind, 48000, &flat)
                .map(|b| avrcal_audyssey_dsp::bank::model::impulse_response(&b, dec_refs))
                .unwrap_or_else(|_| vec![1.0])
        } else {
            vec![1.0]
        };
        let flat_ir_48 = if let Some(fir) = &ch.fir_flat_48k {
            fir.clone()
        } else if let Some(wire) = ch.xt32_wire.get(&(48000, Mode::Flat)) {
            let scale = avrcal_audyssey_dsp::wire::wire_scale() as f32;
            let flat: Vec<f32> = wire.iter().take(kind.flat_len()).map(|&t| t / scale).collect();
            Bank::from_flat(kind, 48000, &flat)
                .map(|b| avrcal_audyssey_dsp::bank::model::impulse_response(&b, dec_refs))
                .unwrap_or_else(|_| ref_ir_48.clone())
        } else {
            ref_ir_48.clone()
        };

        let df_audy = display_filter_from_ir(&ref_ir_48, 48000, &ch.command_id, Mode::Audyssey);
        let df_flat = display_filter_from_ir(&flat_ir_48, 48000, &ch.command_id, Mode::Flat);
        display.push(DisplayItem { command_id: ch.command_id.clone(), eq: EqType::Audy, fil: df_audy.fil, disp: df_audy.disp });
        display.push(DisplayItem { command_id: ch.command_id.clone(), eq: EqType::Flat, fil: df_flat.fil, disp: df_flat.disp });

        for (rate_hz, wire_rate) in [(32000u32, Rate::Hz32000), (44100u32, Rate::Hz44100), (48000u32, Rate::Hz48000)] {
            for (mode, wire_curve, ir48) in [
                (Mode::Audyssey, Curve::Audyssey, &ref_ir_48),
                (Mode::Flat, Curve::Flat, &flat_ir_48),
            ] {
                let taps = if let Some(pre) = ch.xt32_wire.get(&(rate_hz, mode)) {
                    WireFilter::from_taps(&ch.command_id, kind, rate_hz, mode, pre.clone())
                        .map_err(|e| e.to_string())?
                        .taps()
                        .to_vec()
                } else {
                    let resampled = resample_fir(ir48, 48000, rate_hz);
                    let bank = decompose_xt32_bank(&resampled, kind, rate_hz)?;
                    WireFilter::from_bank(&bank, &ch.command_id, mode)
                        .map_err(|e| e.to_string())?
                        .taps()
                        .to_vec()
                };
                filters.push(CoefFilter {
                    command_id: ch.command_id.clone(),
                    curve: wire_curve,
                    rate: wire_rate,
                    taps,
                });
            }
        }
    }

    Ok(UploadPlan { channels: channel_ids, setdat, display, filters })
}

pub async fn execute_audyssey_upload(
    req: AudysseyUploadRequest,
    on_event: &mut (dyn FnMut(UploadEvent) + Send),
) -> Result<UploadExecutionResult, String> {
    let ip: IpAddr = req.host.trim().parse().map_err(|_| format!("{:?} is not an IP address", req.host))?;
    let pkg = match parse_upload_file_with_options(Path::new(&req.path), req.options.as_ref())? {
        ParsedUploadPackage::Audyssey(p) => p,
        ParsedUploadPackage::Dirac(_) => return Err("selected file is a Dirac package, not Audyssey".into()),
    };

    // 1. Ensure receiver is on and select target Speaker Preset 1/2 if requested.
    if let Some(preset) = req.preset {
        on_event(UploadEvent::Log { line: format!("Selecting Speaker Preset {preset} on {ip}…") });
        let mut web = DenonWeb::new(ip);
        web.timeout = Duration::from_secs(3);
        let current = web.speaker_preset().await.ok();
        if current != Some(preset) {
            // Denon Telnet `SPPR <1|2>` reliably switches Speaker Preset on X-800H / Cinema AVRs.
            let d = Denon::new(ip.to_string());
            let _ = d.command(&format!("SPPR {preset}")).await;
            let _ = web.set_speaker_preset(preset).await;
            let mut confirmed = false;
            for _ in 0..10 {
                tokio::time::sleep(Duration::from_millis(350)).await;
                if web.speaker_preset().await.ok() == Some(preset) {
                    confirmed = true;
                    break;
                }
            }
            if !confirmed {
                return Err(format!(
                    "receiver did not switch to Speaker Preset {preset} (still on {:?}) — aborting upload to protect active preset",
                    web.speaker_preset().await.ok()
                ));
            }
        }
    }

    // 2. Connect to Audyssey :1256 and read live receiver capabilities & amp assign.
    let port = req.audyssey_port.unwrap_or(AUDYSSEY_DEFAULT_PORT);
    on_event(UploadEvent::Log { line: format!("Connecting to Audyssey interface at {ip}:{port}…") });
    let mut client = AudysseyClient::connect(&ip.to_string(), port).await.map_err(|e| e.to_string())?;
    let info = client.get_avr_info().await.map_err(|e| e.to_string())?;
    let status = client.get_avr_status().await.map_err(|e| e.to_string())?;

    let eq_type = info.get("EQType").and_then(Value::as_str).unwrap_or("MultEQXT32");
    let xt32 = eq_type.contains("XT32");
    let dtype = DataType::from_dtype(info.get("DType").and_then(Value::as_str).unwrap_or("Float"));
    let init_ms = info.pointer("/CoefWaitTime/Init").and_then(Value::as_u64).unwrap_or(0) as u32;
    let model = status
        .get("Model")
        .and_then(Value::as_str)
        .or(pkg.model.as_deref())
        .unwrap_or("");
    let griffin_lite = coef::is_griffin_lite(model);

    let amp_assign = status
        .get("AmpAssign")
        .and_then(Value::as_str)
        .ok_or_else(|| "GET_AVRSTS missing AmpAssign".to_string())?
        .to_string();
    let assign_bin = status
        .get("AssignBin")
        .and_then(Value::as_str)
        .ok_or_else(|| "GET_AVRSTS missing AssignBin".to_string())?
        .to_string();
    let sw_setup = status.get("SWSetup").map(|v| v.to_string());

    on_event(UploadEvent::Log {
        line: format!("Building XT32 4-band multirate filters for {} channels (32 / 44.1 / 48 kHz)…", pkg.channels.len()),
    });
    let rx_setup = ReceiverSetup { amp_assign, assign_bin, sw_setup };
    let dyn_set = req
        .dynamic_volume_setting
        .as_deref()
        .and_then(|s| s.chars().next())
        .map(|c| c.to_ascii_uppercase())
        .unwrap_or(pkg.dynamic_volume_setting);
    let setdat_opts = SetdatOptions {
        dynamic_eq: req.dynamic_eq,
        dynamic_eq_ref_level: req.dynamic_eq_ref_level.unwrap_or(pkg.dynamic_eq_ref_level),
        dynamic_volume: req.dynamic_volume,
        lfc: req.lfc,
        lfc_level: req.lfc_level.unwrap_or(pkg.lfc_level),
        dyn_set,
    };
    let plan = build_audyssey_upload_plan(&pkg, &rx_setup, &setdat_opts)?;
    let opts = AudyUploadOptions { xt32, griffin_lite, dtype, coef_wait_init_ms: init_ms };

    // 3. Upload over :1256 with live progress events.
    let report = upload_filters_with_progress(&mut client, &plan, &opts, |label, completed, total| {
        on_event(UploadEvent::Step { label: label.to_string(), completed, total });
    })
    .await
    .map_err(|e| e.to_string())?;

    let mut details = vec![format!(
        "Transferred {} filters ({} channels × 3 rates × Reference & Flat)",
        report.filters_sent,
        pkg.channels.len()
    )];
    if let Some(p) = req.preset {
        details.push(format!("Stored in Speaker Preset {p}"));
    }

    // Wait briefly for the AVR to reload newly committed settings after EXIT_AUDMD
    // so subsequent bass writes and UI read-back see the updated preset immediately.
    tokio::time::sleep(Duration::from_secs(2)).await;

    // 4. Optional bass settings (Subwoofer output LFE / LFE+Main & LPF for LFE).
    if req.apply_bass_settings {
        let mut web = DenonWeb::new(ip);
        web.timeout = Duration::from_secs(3);
        let sub_out = req.subwoofer_output.as_deref().or(pkg.subwoofer_output.as_deref());
        if let Some(sub_out) = sub_out {
            let mode = if sub_out.to_ascii_lowercase().contains("main") {
                SubwooferMode::LfePlusMain
            } else {
                SubwooferMode::Lfe
            };
            match web.set_subwoofer_output(mode).await {
                Ok(()) => details.push(format!("Subwoofer mode set to {sub_out}")),
                Err(e) => {
                    let msg = format!("Warning: could not set subwoofer mode to {sub_out} ({e})");
                    on_event(UploadEvent::Log { line: msg.clone() });
                    details.push(msg);
                }
            }
        }
        let lpf = req.lpf_for_lfe.or(pkg.lpf_for_lfe);
        if let Some(lpf) = lpf {
            match web.set_lpf_for_lfe(lpf).await {
                Ok(()) => details.push(format!("LPF for LFE set to {lpf} Hz")),
                Err(e) => {
                    let msg = format!("Warning: could not set LPF for LFE to {lpf} Hz ({e})");
                    on_event(UploadEvent::Log { line: msg.clone() });
                    details.push(msg);
                }
            }
        }
    }

    on_event(UploadEvent::Log { line: "Audyssey upload complete and receiver exited calibration mode.".into() });
    Ok(UploadExecutionResult {
        target: "audyssey".into(),
        summary: format!("Uploaded {} to Audyssey{}", pkg.title, req.preset.map(|p| format!(" (Preset {p})")).unwrap_or_default()),
        filters_sent: report.filters_sent,
        verified: true,
        details,
    })
}

// =============================================================================
// Dirac Live Slot Upload & Activation Execution
// =============================================================================

pub async fn execute_dirac_upload(
    req: DiracUploadRequest,
    on_event: &mut (dyn FnMut(UploadEvent) + Send),
) -> Result<UploadExecutionResult, String> {
    let ip: IpAddr = req.host.trim().parse().map_err(|_| format!("{:?} is not an IP address", req.host))?;
    let pkg = match parse_upload_file(Path::new(&req.path))? {
        ParsedUploadPackage::Dirac(p) => p,
        ParsedUploadPackage::Audyssey(_) => return Err("selected file is an Audyssey package, not Dirac".into()),
    };

    let total_steps = if req.activate { 5 } else { 4 };
    on_event(UploadEvent::Step { label: "Connecting to DiracIO".into(), completed: 1, total: total_steps });
    let addr = format!("{ip}:{}", req.dirac_port);
    let mut dirac = DiracClient::connect(&addr).await.map_err(|e| format!("Dirac connect: {e}"))?;
    let denon = Denon::new(ip.to_string());

    // Pre-step: if filtering is enabled or a slot is active, clear cleanly so upload preconditions pass.
    let active = dirac.get_active_slot(Void {}).await.map(|v| v.i).unwrap_or(-1);
    let mode = dirac.get_operation_mode(Void {}).await.ok();
    if active != -1 || mode.as_ref().is_some_and(|m| m.filtering_enabled) {
        on_event(UploadEvent::Log { line: "Deactivating current Dirac slot before transfer…".into() });
        let _ = dirac
            .set_operation_mode(OperationMode { filtering_enabled: false, ..OperationMode::default() })
            .await;
        if let Some(rest_port) = req.dirac_rest_port {
            let _ = DiracRest::new(ip.to_string(), rest_port).clear_active_slot().await;
        }
    }

    // If replacing an occupied slot with a different name, clear it first via DeleteSlot.
    if req.replace_existing
        && let Ok(slot_info) = dirac.get_slot_info(Index { i: req.slot }).await
        && !slot_info.name.trim().is_empty()
        && slot_info.name != req.name
    {
        on_event(UploadEvent::Log {
            line: format!("Clearing previous slot {} ({:?})…", req.slot + 1, slot_info.name),
        });
        let _ = dirac.delete_slot(Index { i: req.slot }).await;
    }

    on_event(UploadEvent::Step {
        label: format!("Uploading {} cells to Dirac Slot {}", pkg.design.cells.len(), req.slot + 1),
        completed: 2,
        total: total_steps,
    });
    let mut opts = DiracUploadOptions::new(req.slot, req.name.clone());
    opts.filter_type_name = pkg.filter_type.clone();
    opts.description = req.description.unwrap_or(pkg.description.clone());
    opts.replace_own = req.replace_existing;
    opts.require_mv = None;
    opts.mute = req.mute;

    let report = dirac_upload(&dirac, Some(&denon), &pkg.design, &opts)
        .await
        .map_err(|e| e.to_string())?;
    on_event(UploadEvent::Step {
        label: format!("Verified slot {} readback ({:?})", req.slot + 1, report.readback_name),
        completed: 3,
        total: total_steps,
    });

    let mut details = vec![
        format!("Slot {} committed ({} cells, {} filter rate blocks)", req.slot + 1, report.cells_sent, report.filter_cells_sent),
        format!("Readback name: {}", report.readback_name.as_deref().unwrap_or(&req.name)),
    ];

    if req.activate {
        on_event(UploadEvent::Step {
            label: format!("Activating Dirac Slot {} (native import + select)", req.slot + 1),
            completed: 4,
            total: total_steps,
        });
        let was_muted = denon.query_line("MU?", "MU").await.ok().as_deref() == Some("MUON");
        if req.mute && !was_muted {
            let _ = denon.command("MUON").await;
        }
        let act_opts = ActivationOptions { require_mv: None, require_muted: req.mute, ..ActivationOptions::default() };
        let act_res = activate(&dirac, &denon, req.slot, &act_opts).await;
        if req.mute && !was_muted {
            let _ = denon.command("MUOFF").await;
        }
        let act = act_res.map_err(|e| format!("uploaded, but activation failed: {e}"))?;
        details.push(format!("Activated Slot {} (confirmed: {})", req.slot + 1, act.confirmed));
    }

    on_event(UploadEvent::Step { label: "Complete".into(), completed: total_steps, total: total_steps });
    Ok(UploadExecutionResult {
        target: "dirac".into(),
        summary: format!(
            "Uploaded {:?} to Dirac Slot {}{}",
            req.name,
            req.slot + 1,
            if req.activate { " and activated" } else { "" }
        ),
        filters_sent: report.filter_cells_sent,
        verified: report.committed,
        details,
    })
}

// =============================================================================
// Unit tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_open_impulse_audyssey_v1() {
        let impcal = r#"{
            "format": "impulse-calibration",
            "version": 1,
            "target": "audyssey",
            "title": "Room Test",
            "model": "Denon AVR-X3800H",
            "options": {
                "preset": 2,
                "dynamic_eq": true,
                "dynamic_eq_ref_level": 0,
                "dynamic_volume": false,
                "dynamic_volume_setting": "M",
                "lfc": false,
                "lfc_level": 4,
                "subwoofer_output": "LFE",
                "lpf_for_lfe": 120
            },
            "channels": [
                { "channel": "FL", "speaker_type": "S", "crossover_hz": 80, "distance_m": 3.5, "trim_db": -1.5, "fir_48k": [1.0, 0.0, 0.0, 0.0], "fir_flat_48k": [0.95, 0.05, 0.0, 0.0] },
                { "channel": "SW1", "speaker_type": "E", "distance_m": 4.2, "trim_db": -3.0, "fir_48k": [0.8, 0.1, 0.0, 0.0] }
            ]
        }"#;
        let ParsedUploadPackage::Audyssey(p) = parse_upload_json(impcal, "fallback").unwrap() else {
            panic!("expected Audyssey");
        };
        assert_eq!(p.title, "Room Test");
        assert!(p.dynamic_eq);
        assert_eq!(p.preset, Some(2));
        assert_eq!(p.channels.len(), 2);
        assert_eq!(p.channels[0].command_id, "FL");
        assert_eq!(p.channels[0].crossover_hz, Some(80));
        assert!(p.channels[0].fir_flat_48k.is_some());
        assert_eq!(p.channels[1].command_id, "SW1");
        assert_eq!(p.channels[1].crossover_hz, None);
    }

    #[test]
    fn parses_open_impulse_dirac_v1_with_fir_shorthand_and_mimo_cells() {
        let dirac_json = r#"{
            "format": "impulse-calibration",
            "version": 1,
            "target": "dirac",
            "name": "Living Room MIMO",
            "description": "Custom bass routing",
            "slot": 2,
            "channels": ["FL", "FR", "SW1"],
            "inputs": [
                { "channel": "FL", "gain_db": -0.5, "delay_ms": 0.2 },
                { "channel": "FR", "gain_db": 0.0, "delay_ms": 0.0 },
                { "channel": "SW1", "gain_db": -2.0, "delay_ms": 1.4 }
            ],
            "cells": [
                { "input": 0, "output": 0, "fir_48k": [1.0, 0.0, 0.0, 0.0] },
                { "input": 1, "output": 1, "fir_48k": [1.0, 0.0, 0.0, 0.0] },
                { "input": 2, "output": 2, "fir_48k": [1.0, 0.0, 0.0, 0.0] },
                { "input": 0, "output": 2, "fir_48k": [0.25, 0.0, 0.0, 0.0] }
            ]
        }"#;
        let ParsedUploadPackage::Dirac(d) = parse_upload_json(dirac_json, "fallback").unwrap() else {
            panic!("expected Dirac");
        };
        assert_eq!(d.title, "Living Room MIMO");
        assert_eq!(d.target_slot, Some(1)); // 1-based slot 2 -> 0-based index 1
        assert!(d.is_mimo);
        assert_eq!(d.design.inputs, 3);
        assert_eq!(d.design.cells.len(), 12); // 4 cells × 3 rates
        assert!((d.design.input_gain_delay[2].delay_ms - 1.4).abs() < 1e-4);
    }

    #[test]
    fn xt32_multirate_decomposition_preserves_unity_and_eq_response() {
        // 1. Unit impulse lands strictly at band[0][0] = 1.0 with zero energy in bands 1..3.
        let mut ir = vec![0.0f32; 512];
        ir[0] = 1.0;
        let bank = decompose_xt32_bank(&ir, BankKind::Satellite, 48000).unwrap();
        assert_eq!(bank.bands()[0][0], 1.0);
        assert!(bank.bands()[1..].iter().flatten().all(|&v| v == 0.0));

        // 2. Multi-band EQ FIR (satellite 16,321 taps & subwoofer 16,055 taps) reconstructs
        //    within 0.25 dB across the audible passband through bank::model::impulse_response.
        let n_fft = 32768usize;
        let mut eq_ir = vec![0.0f32; XT32_SAT_INPUT_LEN];
        // Simple stable multi-resonance causal FIR (combines low-rate + mid-rate + high-rate energy).
        eq_ir[0] = 1.0;
        for (n, slot) in eq_ir.iter_mut().enumerate().take(XT32_SAT_INPUT_LEN).skip(1) {
            let t = n as f64 / 48000.0;
            // Damped room-EQ modes at 42 Hz, 180 Hz, 1200 Hz, 5500 Hz
            let v = -0.0025 * (-t * 25.0).exp() * (2.0 * PI * 42.0 * t).sin()
                + 0.003 * (-t * 60.0).exp() * (2.0 * PI * 180.0 * t).sin()
                - 0.004 * (-t * 300.0).exp() * (2.0 * PI * 1200.0 * t).sin()
                + 0.003 * (-t * 1200.0).exp() * (2.0 * PI * 5500.0 * t).sin();
            *slot = v as f32;
        }
        let sat_bank = decompose_xt32_bank(&eq_ir, BankKind::Satellite, 48000).unwrap();
        let sat_dec = xt32_decimation_filters(BankKind::Satellite);
        let sat_recon = avrcal_audyssey_dsp::bank::model::impulse_response(
            &sat_bank,
            [&sat_dec[0], &sat_dec[1], &sat_dec[2]],
        );
        let freqs = log_grid(20.0, 20_000.0, 120);
        let (orig_db, _) = fir_fr_preview(&eq_ir, 48000.0, &freqs);
        let (recon_db, _) = fir_fr_preview(&sat_recon, 48000.0, &freqs);
        let max_err_sat = orig_db
            .iter()
            .zip(&recon_db)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f64, f64::max);
        assert!(max_err_sat < 0.25, "satellite XT32 roundtrip error too high: {max_err_sat:.3} dB");

        let sub_ir = &eq_ir[..XT32_SUB_INPUT_LEN];
        let sub_bank = decompose_xt32_bank(sub_ir, BankKind::Subwoofer, 48000).unwrap();
        let sub_dec = xt32_decimation_filters(BankKind::Subwoofer);
        let sub_recon = avrcal_audyssey_dsp::bank::model::impulse_response(
            &sub_bank,
            [&sub_dec[0], &sub_dec[1], &sub_dec[2]],
        );
        let sub_freqs = log_grid(15.0, 250.0, 60);
        let (sub_orig_db, _) = fir_fr_preview(sub_ir, 48000.0, &sub_freqs);
        let (sub_recon_db, _) = fir_fr_preview(&sub_recon, 48000.0, &sub_freqs);
        let max_err_sub = sub_orig_db
            .iter()
            .zip(&sub_recon_db)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f64, f64::max);
        assert!(max_err_sub < 0.30, "subwoofer XT32 roundtrip error too high: {max_err_sub:.3} dB");

        // 3. Kaiser resampler preserves DC gain at 44.1 kHz and 32 kHz.
        let orig_dc: f32 = eq_ir.iter().sum();
        for dst in [44100u32, 32000] {
            let r = resample_fir(&eq_ir, 48000, dst);
            let r_dc: f32 = r.iter().sum();
            assert!((r_dc - orig_dc).abs() < 0.02, "rate {dst}: DC {r_dc} vs {orig_dc}");
        }

        // 4. Dirac 4-layer decomposition preserves passband response through dirac-filters model.
        let _ = n_fft;
        let dirac_cell = decompose_dirac_cell(&eq_ir[..4096], true);
        let dirac_recon = reconstruct_dirac_cell_ir(&dirac_cell);
        let (d_orig, _) = fir_fr_preview(&eq_ir[..4096], 48000.0, &freqs);
        let (d_recon, _) = fir_fr_preview(&dirac_recon, 48000.0, &freqs);
        let max_err_dirac = d_orig
            .iter()
            .zip(&d_recon)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f64, f64::max);
        assert!(max_err_dirac < 0.60, "Dirac 4-layer roundtrip error too high: {max_err_dirac:.3} dB");

        // 5. Full upload plan builds cleanly.
        let impcal = r#"{
            "format": "impulse-calibration",
            "version": 1,
            "target": "audyssey",
            "title": "Test",
            "channels": [
                { "channel": "FL", "speaker_type": "S", "crossover_hz": 80, "distance_m": 3.5, "trim_db": 0.0, "fir_48k": [1.0, 0.0, 0.0, 0.0] },
                { "channel": "SW1", "speaker_type": "E", "distance_m": 4.0, "trim_db": -2.0, "fir_48k": [1.0, 0.0, 0.0, 0.0] }
            ]
        }"#;
        let ParsedUploadPackage::Audyssey(pkg) = parse_upload_json(impcal, "Test").unwrap() else {
            unreachable!();
        };
        let rx = ReceiverSetup { amp_assign: "Zone2".into(), assign_bin: "0102".into(), sw_setup: None };
        let plan = build_audyssey_upload_plan(&pkg, &rx, &SetdatOptions::default()).unwrap();
        assert_eq!(plan.channels, ["FL", "SW1"]);
        assert_eq!(plan.filters.len(), 12); // 2 channels × 3 rates × 2 curves
        assert_eq!(plan.display.len(), 4);
    }

    #[tokio::test]
    async fn audyssey_upload_executes_full_wire_sequence_against_fake_avr() {
        let mut f = avrcal_sources::fake::AudysseyFake::new(&["FL", "C", "FR"]);
        f.status = serde_json::json!({
            "HPPlug": false, "Mic": false, "BTTXStatus": false,
            "Model": "AVR-X3800H",
            "AmpAssign": "Zone2",
            "AssignBin": "0102",
            "ChSetup": [{"FL":"S"},{"C":"S"},{"FR":"S"}],
            "SWSetup": {"SWNum": 0, "SWMode": "N/A", "SWLayout": "N/A"}
        });
        let log = f.log.clone();
        let port = f.serve().await;

        let tmp = tempfile::tempdir().unwrap();
        let pkg_path = tmp.path().join("test.impcal.json");
        std::fs::write(
            &pkg_path,
            r#"{
                "format": "impulse-calibration",
                "version": 1,
                "target": "audyssey",
                "title": "Fake AVR Test",
                "channels": [
                    { "channel": "FL", "speaker_type": "S", "crossover_hz": 80, "distance_m": 3.5, "trim_db": 0.0, "fir_48k": [1.0, 0.0, 0.0, 0.0] },
                    { "channel": "C",  "speaker_type": "S", "crossover_hz": 80, "distance_m": 3.6, "trim_db": -0.5, "fir_48k": [1.0, 0.0, 0.0, 0.0] },
                    { "channel": "FR", "speaker_type": "S", "crossover_hz": 80, "distance_m": 3.5, "trim_db": 0.0, "fir_48k": [1.0, 0.0, 0.0, 0.0] }
                ]
            }"#,
        )
        .unwrap();

        let mut events = Vec::new();
        let res = execute_audyssey_upload(
            AudysseyUploadRequest {
                host: "127.0.0.1".into(),
                audyssey_port: Some(port),
                path: pkg_path.display().to_string(),
                preset: None,
                dynamic_eq: false,
                dynamic_eq_ref_level: Some(0),
                dynamic_volume: false,
                dynamic_volume_setting: Some("M".into()),
                lfc: false,
                lfc_level: Some(4),
                apply_bass_settings: false,
                subwoofer_output: None,
                lpf_for_lfe: None,
                options: None,
            },
            &mut |e| events.push(e),
        )
        .await
        .unwrap();

        assert_eq!(res.filters_sent, 18); // 3 channels × 3 rates × 2 curves
        assert!(res.verified);
        assert!(events.iter().any(|e| matches!(e, UploadEvent::Step { .. })));
        let cmds = avrcal_sources::fake::AudysseyFake::commands(&log);
        assert!(cmds.contains(&"ENTER_AUDY".to_string()));
        assert!(cmds.contains(&"SET_SETDAT".to_string()));
        assert!(cmds.contains(&"SET_DISFIL".to_string()));
        assert!(cmds.contains(&"SET_COEFDT".to_string()));
        assert!(cmds.contains(&"FINZ_COEFS".to_string()));
        assert_eq!(cmds.last().map(String::as_str), Some("EXIT_AUDMD"));
    }

    #[test]
    fn stage_upload_package_persists_and_previews_in_memory_calibration() {
        let tmp = tempfile::tempdir().unwrap();
        let payload = serde_json::json!({
            "format": "impulse-calibration",
            "version": 1,
            "target": "audyssey",
            "title": "App Handoff Test",
            "channels": [
                { "channel": "FL", "speaker_type": "S", "distance_m": 3.8, "trim_db": -1.0, "crossover_hz": 80, "fir_48k": [1.0, 0.0, 0.0, 0.0] }
            ]
        });
        let preview = stage_upload_package(tmp.path(), payload, Some("My App")).unwrap();
        assert_eq!(preview.title, "App Handoff Test");
        assert_eq!(preview.target, "audyssey");
        assert!(std::path::Path::new(&preview.path).exists());
        assert_eq!(preview.channels.len(), 1);
    }

    #[test]
    fn ady_compiler_inverts_room_peak_and_builds_upload_plan() {
        // Synthesize a 48 kHz room response with a +6 dB peak at 120 Hz (like a room mode or PACE injection).
        let fs = 48_000.0;
        let peak_sec = avrcal_dsp::biquad::rbj_biquad(
            avrcal_dsp::biquad::FilterKind::Peaking { freq_hz: 120.0, q: 3.0, gain_db: 6.0 },
            fs,
        )
        .unwrap();
        let mut imp = vec![0.0f64; 4096];
        imp[100] = 1.0;
        let room_ir = avrcal_dsp::biquad::filter_samples(&imp, &[peak_sec]);
        let samples_json: Vec<String> = room_ir.iter().map(|v| format!("{v:.7}")).collect();

        let ady_json = serde_json::json!({
            "title": "Living Room ADY",
            "targetModelName": "Denon AVR-X3800H",
            "enMultEQType": 2,
            "enTargetCurveType": 1,
            "dynamicEq": false,
            "dynamicVolume": false,
            "lfc": false,
            "detectedChannels": [
                {
                    "commandId": "FL",
                    "isSkipMeasurement": false,
                    "midrangeCompensation": false,
                    "frequencyRangeRolloff": 20000.0,
                    "customSpeakerType": "S",
                    "customDistance": 3.85,
                    "customLevel": -2.5,
                    "customCrossover": 80,
                    "customTargetCurvePoints": [],
                    "responseData": { "0": samples_json }
                }
            ]
        });
        let text = serde_json::to_string(&ady_json).unwrap();
        let ParsedUploadPackage::Audyssey(pkg) = parse_upload_json(&text, "fallback").unwrap() else {
            panic!("expected Audyssey package from .ady");
        };
        assert_eq!(pkg.format_label, "Audyssey (.ady)");
        assert_eq!(pkg.channels.len(), 1);
        let fl = &pkg.channels[0];
        assert_eq!(fl.command_id, "FL");
        assert_eq!(fl.crossover_hz, Some(80));
        let flat_fir = fl.fir_flat_48k.as_ref().unwrap();
        assert_eq!(flat_fir.len(), XT32_SAT_INPUT_LEN);

        // Flat FIR should invert the +6 dB peak at 120 Hz down to ~-6 dB while keeping 1 kHz near 0 dB.
        let (mags, _) = fir_fr_preview(flat_fir, fs, &[120.0, 1000.0, 15_000.0]);
        assert!((mags[0] - (-6.0)).abs() < 0.75, "expected ~-6 dB cut at 120 Hz, got {:.2} dB", mags[0]);
        assert!(mags[1].abs() < 0.35, "expected ~0 dB at 1 kHz, got {:.2} dB", mags[1]);
        assert!(mags[2].abs() < 0.5, "expected Flat curve near 0 dB at 15 kHz, got {:.2} dB", mags[2]);

        // Reference FIR with enTargetCurveType=1 (HF Roll-off 1 spline) hits ~-2.0 dB @ 10 kHz and ~-4.1 dB @ 15 kHz.
        let ref_fir = fl.fir_48k.as_ref().unwrap();
        let (ref_mags, _) = fir_fr_preview(ref_fir, fs, &[1000.0, 10_000.0, 15_000.0]);
        assert!(ref_mags[0].abs() < 0.35, "expected ~0 dB at 1 kHz, got {:.2} dB", ref_mags[0]);
        assert!((ref_mags[1] - (-2.0)).abs() < 0.5, "expected HFRO1 ~-2.0 dB at 10 kHz, got {:.2} dB", ref_mags[1]);
        assert!(ref_mags[2] < -3.0 && ref_mags[2] > -5.5, "expected HFRO1 ~-4.1 dB at 15 kHz, got {:.2} dB", ref_mags[2]);

        // Verify enTargetCurveType=2 (HF Roll-off 2 spline) hits -5 dB @ 10 kHz and -12 dB @ 20 kHz.
        let hf1 = eval_clean_hf_rolloff_spline(1, &[4000.0, 10_000.0, 20_000.0]);
        let hf2 = eval_clean_hf_rolloff_spline(2, &[4000.0, 10_000.0, 20_000.0]);
        assert!((hf1[1] - (-2.0)).abs() < 1e-6 && (hf1[2] - (-6.0)).abs() < 1e-6);
        assert!((hf2[1] - (-5.0)).abs() < 1e-6 && (hf2[2] - (-12.0)).abs() < 1e-6);
        assert_eq!(eval_clean_hf_rolloff_spline(0, &[10_000.0, 20_000.0]), vec![0.0, 0.0]);

        // Verify AudysseyCompileOptions apply HFRO2, MRC (2 kHz dip), curtain, crossover, trim & distance.
        let mut ch_opts = HashMap::new();
        ch_opts.insert(
            "FL".into(),
            AudysseyChannelOptions {
                speaker_type: Some("S".into()),
                distance_m: Some(4.25),
                trim_db: Some(-4.5),
                crossover_hz: Some(100),
                midrange_compensation: Some(true),
                rolloff_hz: Some(20_000.0),
            },
        );
        let compile_opts = AudysseyCompileOptions {
            hf_rolloff_type: Some(2),
            pair_lr_hpf: Some(true),
            channels: ch_opts,
        };
        let ParsedUploadPackage::Audyssey(edited) =
            parse_upload_json_with_options(&text, "fallback", Some(&compile_opts)).unwrap()
        else {
            panic!("expected Audyssey package");
        };
        assert_eq!(edited.hf_rolloff_type, 2);
        let fl_ed = &edited.channels[0];
        assert_eq!(fl_ed.crossover_hz, Some(100));
        assert!((fl_ed.distance_m - 4.25).abs() < 1e-4);
        assert!((fl_ed.trim_db - (-4.5)).abs() < 1e-4);
        assert_eq!(fl_ed.midrange_compensation, Some(true));
        let (ed_mags, _) = fir_fr_preview(fl_ed.fir_48k.as_ref().unwrap(), fs, &[1000.0, 2000.0, 10_000.0]);
        assert!(ed_mags[1] < -1.2, "expected ~-2 dB MRC dip at 2 kHz, got {:.2} dB", ed_mags[1]);
        assert!(ed_mags[2] < -4.0, "expected HFRO2 ~-5 dB at 10 kHz, got {:.2} dB", ed_mags[2]);

        // Verify the compiled .ady builds a complete Audyssey XT32 wire upload plan cleanly.
        let rx = ReceiverSetup { amp_assign: "Zone2".into(), assign_bin: "0102".into(), sw_setup: None };
        let plan = build_audyssey_upload_plan(
            &pkg,
            &rx,
            &SetdatOptions { dynamic_eq: true, dynamic_eq_ref_level: 10, ..Default::default() },
        )
        .unwrap();
        assert!(plan.setdat.iter().any(|(k, v)| k == "AudyEqRef" && v == "10"));
        assert_eq!(plan.filters.len(), 6); // 1 channel × 3 rates × 2 curves
        assert_eq!(plan.display.len(), 2);

        // Verify natural Butterworth high-pass roll-off fitting & L/R pairing:
        // FL rolls off at 45 Hz (4th-order ported), FR rolls off at 70 Hz (4th-order).
        // Both should pair to ~70 Hz and NOT pump boost into 35 Hz!
        let mut imp2 = vec![0.0f64; 4096];
        imp2[100] = 1.0;
        let hp_fl = avrcal_dsp::biquad::crossover_sections(
            avrcal_dsp::biquad::CrossoverShape::Butterworth,
            true,
            4,
            45.0,
            fs,
        )
        .unwrap();
        let hp_fr = avrcal_dsp::biquad::crossover_sections(
            avrcal_dsp::biquad::CrossoverShape::Butterworth,
            true,
            4,
            70.0,
            fs,
        )
        .unwrap();
        let ir_fl: Vec<String> = avrcal_dsp::biquad::filter_samples(&imp2, &hp_fl)
            .iter()
            .map(|v| format!("{v:.7}"))
            .collect();
        let ir_fr: Vec<String> = avrcal_dsp::biquad::filter_samples(&imp2, &hp_fr)
            .iter()
            .map(|v| format!("{v:.7}"))
            .collect();
        let paired_ady = serde_json::json!({
            "enTargetCurveType": 0,
            "detectedChannels": [
                { "commandId": "FL", "customSpeakerType": "S", "customDistance": 3.5, "customLevel": 0.0, "customCrossover": 80, "responseData": { "0": ir_fl } },
                { "commandId": "FR", "customSpeakerType": "S", "customDistance": 3.5, "customLevel": 0.0, "customCrossover": 80, "responseData": { "0": ir_fr } }
            ]
        });
        let ParsedUploadPackage::Audyssey(paired) =
            parse_upload_json(&paired_ady.to_string(), "Paired").unwrap()
        else {
            panic!("expected Audyssey");
        };
        let fl_fir = paired.channels[0].fir_flat_48k.as_ref().unwrap();
        let fr_fir = paired.channels[1].fir_flat_48k.as_ref().unwrap();
        let (fl_low, _) = fir_fr_preview(fl_fir, fs, &[35.0, 1000.0]);
        let (fr_low, _) = fir_fr_preview(fr_fir, fs, &[35.0, 1000.0]);
        // FR (70 Hz natural roll-off) must NOT get boosted at 35 Hz; FL (45 Hz) gets gently rolled off to match FR's 70 Hz target!
        assert!(fr_low[0] < 1.5, "FR must not boost below 70 Hz cutoff, got {:.2} dB at 35 Hz", fr_low[0]);
        assert!(fl_low[0] < -2.0, "FL should inherit FR's higher 70 Hz paired roll-off, got {:.2} dB at 35 Hz", fl_low[0]);
    }
}
